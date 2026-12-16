//! Вход через Google по коду (OAuth 2.0 device flow, клиент «TVs and Limited Input devices»), 0.7.
//!
//! Схема: `start_device_flow` → на экране QR-код и короткий код (`DeviceCode`) → `poll_token`
//! раз в `interval` секунд, пока не придёт `PollOutcome::Granted` → токены сохраняются через
//! `SecretStore` (в приложении — DPAPI) → `AuthSession::access_token` сам обновляет токен доступа.
//!
//! Секреты (client secret, токены) никогда не пишутся в лог: `Debug` у них скрывает значения.

use std::fmt;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::innertube::url_encode;
use crate::net::read_capped;

pub const DEVICE_CODE_URL: &str = "https://oauth2.googleapis.com/device/code";
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";

/// Подписки, плейлисты, лайки (`videos.rate` требует полный `youtube`, а не `youtube.readonly`).
pub const SCOPE_YOUTUBE: &str = "https://www.googleapis.com/auth/youtube";

const MAX_AUTH_JSON: usize = 64 * 1024;
/// Обновляем токен доступа заранее, чтобы он не истёк посреди запроса.
const EXPIRY_MARGIN_SECS: u64 = 120;

/// Ошибка входа / токенов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// Нет `client_id` (не настроен OAuth-клиент).
    NotConfigured,
    Network(String),
    Http(u16, String),
    Parse(String),
    /// Пользователь нажал «Отмена» на странице Google.
    AccessDenied,
    /// Код устарел, пока его вводили.
    CodeExpired,
    /// Токен обновления отозван или истёк (в режиме Testing — через 7 дней): нужно войти заново.
    NeedsRelogin,
    /// Закончилась суточная квота Data API.
    QuotaExceeded,
    Storage(String),
}

impl AuthError {
    pub fn l10n_key(&self) -> &'static str {
        match self {
            Self::NotConfigured => "error_auth_not_configured",
            Self::Network(_) => "error_network",
            Self::AccessDenied => "error_auth_denied",
            Self::CodeExpired => "error_auth_code_expired",
            Self::NeedsRelogin => "error_auth_relogin",
            Self::QuotaExceeded => "error_quota_exceeded",
            Self::Http(..) | Self::Parse(_) | Self::Storage(_) => "error_youtube_failed",
        }
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => write!(f, "oauth client is not configured"),
            Self::Network(e) => write!(f, "network: {e}"),
            Self::Http(c, e) => write!(f, "http {c}: {e}"),
            Self::Parse(e) => write!(f, "parse: {e}"),
            Self::AccessDenied => write!(f, "access denied by user"),
            Self::CodeExpired => write!(f, "device code expired"),
            Self::NeedsRelogin => write!(f, "refresh token rejected, sign in again"),
            Self::QuotaExceeded => write!(f, "Data API quota exceeded"),
            Self::Storage(e) => write!(f, "token storage: {e}"),
        }
    }
}

impl std::error::Error for AuthError {}

/// OAuth-клиент из JSON, скачанного в Google Cloud (`installed` или `web`), либо из полей.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientCredentials {
    pub client_id: String,
    pub client_secret: String,
}

impl fmt::Debug for ClientCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCredentials")
            .field("client_id", &redact_tail(&self.client_id))
            .field("client_secret", &"<hidden>")
            .finish()
    }
}

impl ClientCredentials {
    /// Разобрать файл `client_secret_….json` / `oauth.local.json` (BOM допускается).
    pub fn from_json(bytes: &[u8]) -> Result<Self, AuthError> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let v: Value =
            serde_json::from_slice(bytes).map_err(|e| AuthError::Parse(e.to_string()))?;
        let obj = v.get("installed").or_else(|| v.get("web")).unwrap_or(&v);
        let field = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let c = Self {
            client_id: field("client_id"),
            client_secret: field("client_secret"),
        };
        if c.client_id.is_empty() {
            return Err(AuthError::NotConfigured);
        }
        Ok(c)
    }
}

/// Что показать пользователю на экране входа.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    /// Короткий код, например «ABCD-EFGH».
    pub user_code: String,
    /// Обычно `https://www.google.com/device`.
    pub verification_url: String,
    pub expires_in_secs: u64,
    pub interval_secs: u64,
}

impl fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_url", &self.verification_url)
            .field("expires_in_secs", &self.expires_in_secs)
            .field("interval_secs", &self.interval_secs)
            .finish_non_exhaustive()
    }
}

impl DeviceCode {
    /// Ссылка для QR-кода: Google подставит код сам, пользователю остаётся подтвердить.
    pub fn qr_url(&self) -> String {
        format!(
            "{}?user_code={}",
            self.verification_url,
            url_encode(&self.user_code)
        )
    }
}

/// Токены. Хранятся только в `SecretStore` (DPAPI), в лог не попадают.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    /// Момент истечения токена доступа (секунды Unix).
    pub expires_at: u64,
    #[serde(default)]
    pub scope: String,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("access_token", &"<hidden>")
            .field("refresh_token", &"<hidden>")
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

impl Tokens {
    pub fn is_fresh(&self, now: u64) -> bool {
        !self.access_token.is_empty() && now + EXPIRY_MARGIN_SECS < self.expires_at
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scope.split_whitespace().any(|s| s == scope)
    }
}

/// Результат одного опроса токена.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// Пользователь ещё не подтвердил — спросить снова через `interval`.
    Pending,
    /// Google просит опрашивать реже: новый интервал.
    SlowDown(u64),
    Granted(Tokens),
}

/// Хранилище секретов: в приложении — файл под DPAPI, в тестах — память.
pub trait SecretStore: Send + Sync {
    fn load(&self) -> Option<Vec<u8>>;
    fn save(&self, data: &[u8]) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// Хранилище в памяти (тесты, режим «не запоминать»).
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<Vec<u8>>>);

impl SecretStore for MemoryStore {
    fn load(&self) -> Option<Vec<u8>> {
        self.0.lock().ok()?.clone()
    }
    fn save(&self, data: &[u8]) -> Result<(), String> {
        *self.0.lock().map_err(|e| e.to_string())? = Some(data.to_vec());
        Ok(())
    }
    fn clear(&self) -> Result<(), String> {
        *self.0.lock().map_err(|e| e.to_string())? = None;
        Ok(())
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn redact_tail(s: &str) -> String {
    let n = s.chars().count();
    if n <= 12 {
        "<hidden>".into()
    } else {
        format!("…{}", s.chars().skip(n - 12).collect::<String>())
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_form(
    http: &reqwest::Client,
    url: &str,
    body: String,
) -> Result<(u16, Value), AuthError> {
    let resp = http
        .post(url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .await
        .map_err(|e| AuthError::Network(e.to_string()))?;
    let status = resp.status().as_u16();
    let bytes = read_capped(resp, MAX_AUTH_JSON)
        .await
        .map_err(AuthError::Network)?;
    let v = serde_json::from_slice(&bytes)
        .map_err(|e| AuthError::Parse(format!("http {status}: {e}")))?;
    Ok((status, v))
}

/// Разбор ответа `device/code`.
pub fn parse_device_code(status: u16, v: &Value) -> Result<DeviceCode, AuthError> {
    if status != 200 {
        return Err(oauth_error(status, v));
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let n = |k: &str, d: u64| v.get(k).and_then(Value::as_u64).unwrap_or(d);
    let dc = DeviceCode {
        device_code: s("device_code"),
        user_code: s("user_code"),
        verification_url: {
            let u = s("verification_url");
            if u.is_empty() {
                s("verification_uri")
            } else {
                u
            }
        },
        expires_in_secs: n("expires_in", 1800),
        interval_secs: n("interval", 5).max(1),
    };
    if dc.device_code.is_empty() || dc.user_code.is_empty() || dc.verification_url.is_empty() {
        return Err(AuthError::Parse(
            "device code response without fields".into(),
        ));
    }
    Ok(dc)
}

/// Разбор ответа `token` при опросе device flow.
pub fn parse_poll(
    status: u16,
    v: &Value,
    now: u64,
    interval: u64,
) -> Result<PollOutcome, AuthError> {
    if status == 200 {
        let t = parse_tokens(v, now, None)?;
        if t.refresh_token.is_empty() {
            return Err(AuthError::Parse("no refresh_token in grant".into()));
        }
        return Ok(PollOutcome::Granted(t));
    }
    match v.get("error").and_then(Value::as_str).unwrap_or("") {
        "authorization_pending" => Ok(PollOutcome::Pending),
        "slow_down" => Ok(PollOutcome::SlowDown(interval + 5)),
        "access_denied" => Err(AuthError::AccessDenied),
        "expired_token" => Err(AuthError::CodeExpired),
        _ => Err(oauth_error(status, v)),
    }
}

/// Разбор ответа с токенами. `keep_refresh` — старый refresh-токен (при обновлении Google его не присылает).
pub fn parse_tokens(v: &Value, now: u64, keep_refresh: Option<&str>) -> Result<Tokens, AuthError> {
    let access = v
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if access.is_empty() {
        return Err(AuthError::Parse("no access_token".into()));
    }
    let refresh = v
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| keep_refresh.map(str::to_string))
        .unwrap_or_default();
    Ok(Tokens {
        access_token: access,
        refresh_token: refresh,
        expires_at: now + v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600),
        scope: v
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

fn oauth_error(status: u16, v: &Value) -> AuthError {
    let code = v.get("error").and_then(Value::as_str).unwrap_or("");
    match code {
        "invalid_grant" => AuthError::NeedsRelogin,
        "invalid_client" | "unauthorized_client" => AuthError::NotConfigured,
        "access_denied" => AuthError::AccessDenied,
        _ => {
            let desc = v
                .get("error_description")
                .and_then(Value::as_str)
                .unwrap_or("");
            AuthError::Http(status, format!("{code} {desc}").trim().to_string())
        }
    }
}

/// Шаг 1: получить код для экрана входа.
pub async fn start_device_flow(
    http: &reqwest::Client,
    creds: &ClientCredentials,
    scope: &str,
) -> Result<DeviceCode, AuthError> {
    let body = form(&[("client_id", &creds.client_id), ("scope", scope)]);
    let (status, v) = post_form(http, DEVICE_CODE_URL, body).await?;
    parse_device_code(status, &v)
}

/// Шаг 2: один опрос. Вызывать не чаще `interval_secs`.
pub async fn poll_token(
    http: &reqwest::Client,
    creds: &ClientCredentials,
    code: &DeviceCode,
    interval: u64,
) -> Result<PollOutcome, AuthError> {
    let body = form(&[
        ("client_id", &creds.client_id),
        ("client_secret", &creds.client_secret),
        ("device_code", &code.device_code),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ]);
    let (status, v) = post_form(http, TOKEN_URL, body).await?;
    parse_poll(status, &v, now_unix(), interval)
}

/// Обновить токен доступа.
pub async fn refresh_tokens(
    http: &reqwest::Client,
    creds: &ClientCredentials,
    old: &Tokens,
) -> Result<Tokens, AuthError> {
    if old.refresh_token.is_empty() {
        return Err(AuthError::NeedsRelogin);
    }
    let body = form(&[
        ("client_id", &creds.client_id),
        ("client_secret", &creds.client_secret),
        ("refresh_token", &old.refresh_token),
        ("grant_type", "refresh_token"),
    ]);
    let (status, v) = post_form(http, TOKEN_URL, body).await?;
    if status != 200 {
        return Err(oauth_error(status, &v));
    }
    let mut t = parse_tokens(&v, now_unix(), Some(&old.refresh_token))?;
    if t.scope.is_empty() {
        t.scope = old.scope.clone();
    }
    Ok(t)
}

/// Сеанс: токены в памяти + хранилище + автообновление.
pub struct AuthSession {
    creds: ClientCredentials,
    store: Box<dyn SecretStore>,
    tokens: Mutex<Option<Tokens>>,
    /// Не даём двум запросам обновлять токен одновременно.
    refresh_lock: tokio::sync::Mutex<()>,
}

impl AuthSession {
    /// Прочитать сохранённые токены (если есть и читаются).
    pub fn new(creds: ClientCredentials, store: Box<dyn SecretStore>) -> Self {
        let tokens = store
            .load()
            .and_then(|b| serde_json::from_slice::<Tokens>(&b).ok())
            .filter(|t| !t.refresh_token.is_empty());
        Self {
            creds,
            store,
            tokens: Mutex::new(tokens),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn credentials(&self) -> &ClientCredentials {
        &self.creds
    }

    pub fn is_signed_in(&self) -> bool {
        self.tokens.lock().map(|t| t.is_some()).unwrap_or(false)
    }

    /// Сохранить токены после `PollOutcome::Granted`.
    pub fn sign_in(&self, tokens: Tokens) -> Result<(), AuthError> {
        let data = serde_json::to_vec(&tokens).map_err(|e| AuthError::Storage(e.to_string()))?;
        self.store.save(&data).map_err(AuthError::Storage)?;
        if let Ok(mut g) = self.tokens.lock() {
            *g = Some(tokens);
        }
        Ok(())
    }

    /// Выйти: забыть токены локально и попросить Google отозвать их (ошибка отзыва не мешает выходу).
    pub async fn sign_out(&self, http: &reqwest::Client) -> Result<(), AuthError> {
        let old = self.tokens.lock().ok().and_then(|mut g| g.take());
        self.store.clear().map_err(AuthError::Storage)?;
        if let Some(t) = old {
            let _ = post_form(http, REVOKE_URL, form(&[("token", &t.refresh_token)])).await;
        }
        Ok(())
    }

    /// Действующий токен доступа (обновляется при необходимости). `NeedsRelogin` — показать вход.
    pub async fn access_token(&self, http: &reqwest::Client) -> Result<String, AuthError> {
        if let Some(t) = self.current().filter(|t| t.is_fresh(now_unix())) {
            return Ok(t.access_token);
        }
        let _guard = self.refresh_lock.lock().await;
        // Пока ждали, токен мог обновить другой запрос.
        let cur = self.current().ok_or(AuthError::NeedsRelogin)?;
        if cur.is_fresh(now_unix()) {
            return Ok(cur.access_token);
        }
        match refresh_tokens(http, &self.creds, &cur).await {
            Ok(t) => {
                let token = t.access_token.clone();
                self.sign_in(t)?;
                Ok(token)
            }
            Err(AuthError::NeedsRelogin) => {
                if let Ok(mut g) = self.tokens.lock() {
                    *g = None;
                }
                let _ = self.store.clear();
                Err(AuthError::NeedsRelogin)
            }
            Err(e) => Err(e),
        }
    }

    /// Токен доступа устарел раньше срока (ответ 401) — забыть его, следующий запрос обновит.
    pub fn invalidate_access_token(&self) {
        if let Ok(mut g) = self.tokens.lock() {
            if let Some(t) = g.as_mut() {
                t.expires_at = 0;
            }
        }
    }

    fn current(&self) -> Option<Tokens> {
        self.tokens.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credentials_from_google_json() {
        let j = br#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","project_id":"p","client_secret":"GOCSPX-xyz","auth_uri":"https://accounts.google.com/o/oauth2/auth"}}"#;
        let c = ClientCredentials::from_json(j).unwrap();
        assert_eq!(c.client_id, "123-abc.apps.googleusercontent.com");
        assert_eq!(c.client_secret, "GOCSPX-xyz");
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("GOCSPX"), "secret leaked into Debug: {dbg}");
        let mut bom = b"\xEF\xBB\xBF".to_vec();
        bom.extend_from_slice(br#"{"client_id":"x"}"#);
        assert_eq!(ClientCredentials::from_json(&bom).unwrap().client_id, "x");
        assert_eq!(
            ClientCredentials::from_json(br#"{"installed":{}}"#),
            Err(AuthError::NotConfigured)
        );
    }

    #[test]
    fn device_code_and_qr() {
        let v = json!({"device_code":"DC","user_code":"ABCD-EFGH","expires_in":1800,"interval":5,"verification_url":"https://www.google.com/device"});
        let d = parse_device_code(200, &v).unwrap();
        assert_eq!(d.user_code, "ABCD-EFGH");
        assert_eq!(d.interval_secs, 5);
        assert_eq!(
            d.qr_url(),
            "https://www.google.com/device?user_code=ABCD-EFGH"
        );
        assert!(!format!("{d:?}").contains("DC\""));
        let bad =
            json!({"error":"invalid_client","error_description":"The OAuth client was not found."});
        assert_eq!(parse_device_code(401, &bad), Err(AuthError::NotConfigured));
        let scope = json!({"error":"invalid_scope"});
        assert!(matches!(
            parse_device_code(400, &scope),
            Err(AuthError::Http(400, _))
        ));
    }

    #[test]
    fn poll_outcomes() {
        let pending = json!({"error":"authorization_pending"});
        assert_eq!(parse_poll(428, &pending, 0, 5), Ok(PollOutcome::Pending));
        let slow = json!({"error":"slow_down"});
        assert_eq!(parse_poll(403, &slow, 0, 5), Ok(PollOutcome::SlowDown(10)));
        let denied = json!({"error":"access_denied"});
        assert_eq!(parse_poll(403, &denied, 0, 5), Err(AuthError::AccessDenied));
        let expired = json!({"error":"expired_token"});
        assert_eq!(parse_poll(400, &expired, 0, 5), Err(AuthError::CodeExpired));
        let ok = json!({"access_token":"AT","refresh_token":"RT","expires_in":3599,"scope":SCOPE_YOUTUBE,"token_type":"Bearer"});
        match parse_poll(200, &ok, 1000, 5).unwrap() {
            PollOutcome::Granted(t) => {
                assert_eq!(t.expires_at, 4599);
                assert!(t.has_scope(SCOPE_YOUTUBE));
                assert!(t.is_fresh(1000));
                assert!(!t.is_fresh(4599 - 60));
                let dbg = format!("{t:?}");
                assert!(!dbg.contains("AT\"") && !dbg.contains("RT\""));
            }
            other => panic!("{other:?}"),
        }
        let no_refresh = json!({"access_token":"AT","expires_in":3599});
        assert!(parse_poll(200, &no_refresh, 0, 5).is_err());
    }

    #[test]
    fn refresh_keeps_old_refresh_token() {
        let v = json!({"access_token":"AT2","expires_in":3599});
        let t = parse_tokens(&v, 10, Some("RT")).unwrap();
        assert_eq!(t.refresh_token, "RT");
        assert_eq!(
            oauth_error(400, &json!({"error":"invalid_grant"})),
            AuthError::NeedsRelogin
        );
    }

    #[test]
    fn session_loads_and_signs_in() {
        let creds = ClientCredentials {
            client_id: "id".into(),
            client_secret: "s".into(),
        };
        let store = MemoryStore::default();
        let s = AuthSession::new(creds.clone(), Box::new(store));
        assert!(!s.is_signed_in());
        let t = Tokens {
            access_token: "A".into(),
            refresh_token: "R".into(),
            expires_at: now_unix() + 3600,
            scope: SCOPE_YOUTUBE.into(),
        };
        s.sign_in(t.clone()).unwrap();
        assert!(s.is_signed_in());

        // Новый сеанс из того же хранилища видит токены.
        let store2 = MemoryStore::default();
        store2.save(&serde_json::to_vec(&t).unwrap()).unwrap();
        let s2 = AuthSession::new(creds.clone(), Box::new(store2));
        assert!(s2.is_signed_in());

        // Мусор в хранилище — не вошли, без паники.
        let store3 = MemoryStore::default();
        store3.save(b"garbage").unwrap();
        assert!(!AuthSession::new(creds, Box::new(store3)).is_signed_in());
    }

    #[test]
    fn fresh_token_is_returned_without_network() {
        let s = AuthSession::new(
            ClientCredentials {
                client_id: "id".into(),
                client_secret: "s".into(),
            },
            Box::new(MemoryStore::default()),
        );
        s.sign_in(Tokens {
            access_token: "A".into(),
            refresh_token: "R".into(),
            expires_at: now_unix() + 3600,
            scope: String::new(),
        })
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // Клиент без сети: если бы пошёл запрос, тест бы упал с Network.
        let http = reqwest::Client::new();
        assert_eq!(rt.block_on(s.access_token(&http)), Ok("A".to_string()));
        s.invalidate_access_token();
        assert!(s.current().map(|t| t.expires_at) == Some(0));
    }
}
