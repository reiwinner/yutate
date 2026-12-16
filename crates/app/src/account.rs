//! Аккаунт Google (0.7): где взять OAuth-клиент, где хранить токены, общий сеанс.
//!
//! Клиент ищется так (первый найденный):
//! 1. `oauth.json` рядом с `yutate.exe` (владелец кладёт его в папку вручную, в релиз и git он не входит);
//! 2. `%LOCALAPPDATA%\Yutate\oauth.json` («свой client ID» для форков);
//! 3. `oauth.local.json` рядом с exe или выше по папкам (до 5 уровней) — разработка в репозитории.
//!
//! Токены — в `%LOCALAPPDATA%\Yutate\account.bin`, зашифрованы DPAPI под пользователя Windows.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use yt_core::auth::{AuthSession, ClientCredentials, SecretStore};

use crate::cli_tools::local_data_dir;

/// Файл токенов под DPAPI.
pub struct DpapiFileStore {
    path: PathBuf,
}

impl DpapiFileStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_path() -> PathBuf {
        local_data_dir().join("account.bin")
    }
}

impl SecretStore for DpapiFileStore {
    fn load(&self) -> Option<Vec<u8>> {
        let blob = fs::read(&self.path).ok()?;
        match platform::dpapi::unprotect(&blob) {
            Ok(plain) => Some(plain),
            Err(e) => {
                // Другой пользователь / другой компьютер / порча — просто «не вошли».
                platform::logging::warn(&format!("account: cannot decrypt token file: {e}"));
                None
            }
        }
    }

    fn save(&self, data: &[u8]) -> Result<(), String> {
        let blob = platform::dpapi::protect(data)?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("bin.tmp");
        fs::write(&tmp, blob).map_err(|e| e.to_string())?;
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Где искать файл клиента (по порядку).
pub fn credential_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let exe_dir = platform::paths::exe_dir();
    if let Some(d) = &exe_dir {
        out.push(d.join("oauth.json"));
    }
    out.push(local_data_dir().join("oauth.json"));
    let mut dir = exe_dir;
    for _ in 0..6 {
        let Some(d) = dir else { break };
        out.push(d.join("oauth.local.json"));
        dir = d.parent().map(PathBuf::from);
    }
    out
}

/// OAuth-клиент или `None`, если вход не настроен (тогда кнопку входа через Google не показываем).
pub fn load_client_credentials() -> Option<(ClientCredentials, String)> {
    for p in credential_candidates() {
        if let Ok(bytes) = fs::read(&p) {
            match ClientCredentials::from_json(&bytes) {
                Ok(c) => return Some((c, p.display().to_string())),
                Err(e) => platform::logging::warn(&format!("account: bad {}: {e}", p.display())),
            }
        }
    }
    None
}

static SESSION: OnceLock<Option<Arc<AuthSession>>> = OnceLock::new();

/// Общий сеанс приложения (`None` — вход через Google не настроен).
pub fn session() -> Option<Arc<AuthSession>> {
    SESSION
        .get_or_init(|| {
            load_client_credentials().map(|(creds, _)| {
                Arc::new(AuthSession::new(
                    creds,
                    Box::new(DpapiFileStore::new(DpapiFileStore::default_path())),
                ))
            })
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use yt_core::auth::{now_unix, Tokens, SCOPE_YOUTUBE};

    #[test]
    fn dpapi_file_store_persists_across_sessions_and_clears() {
        let dir = std::env::temp_dir().join(format!("yutate-dpapi-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("account.bin");
        let creds = ClientCredentials {
            client_id: "test-client-id".into(),
            client_secret: "test-secret".into(),
        };

        let s1 = AuthSession::new(creds.clone(), Box::new(DpapiFileStore::new(path.clone())));
        assert!(!s1.is_signed_in());
        s1.sign_in(Tokens {
            access_token: "test_access".into(),
            refresh_token: "test_refresh".into(),
            expires_at: now_unix() + 3600,
            scope: SCOPE_YOUTUBE.into(),
        })
        .expect("dpapi save");
        assert!(s1.is_signed_in());
        assert!(path.exists());
        // Сырые токены не должны лежать на диске открытым текстом.
        let raw = fs::read(&path).expect("read encrypted blob");
        assert!(!raw.windows(11).any(|w| w == b"test_access"));
        assert!(!raw.windows(12).any(|w| w == b"test_refresh"));

        // Имитация перезапуска: новый AuthSession читает тот же файл под DPAPI.
        let s2 = AuthSession::new(creds.clone(), Box::new(DpapiFileStore::new(path.clone())));
        assert!(s2.is_signed_in());

        // Очистка файла при выходе.
        DpapiFileStore::new(path.clone()).clear().expect("clear");
        assert!(!path.exists());
        let s3 = AuthSession::new(creds, Box::new(DpapiFileStore::new(path)));
        assert!(!s3.is_signed_in());

        let _ = fs::remove_dir_all(&dir);
    }
}

// ---- Вход через cookies (Фаза 3) ----

static COOKIES: OnceLock<std::sync::Mutex<Option<Arc<yt_core::cookies::CookieJar>>>> =
    OnceLock::new();

fn cookie_store() -> DpapiFileStore {
    DpapiFileStore::new(local_data_dir().join("cookies.bin"))
}

fn cookie_slot() -> &'static std::sync::Mutex<Option<Arc<yt_core::cookies::CookieJar>>> {
    COOKIES.get_or_init(|| {
        let jar = cookie_store()
            .load()
            .and_then(|b| serde_json::from_slice::<yt_core::cookies::CookieJar>(&b).ok())
            .filter(|j| j.check(yt_core::auth::now_unix()).is_ok())
            .map(Arc::new);
        std::sync::Mutex::new(jar)
    })
}

/// Cookies аккаунта, если вход через cookies выполнен и не истёк.
pub fn cookie_jar() -> Option<Arc<yt_core::cookies::CookieJar>> {
    cookie_slot().lock().ok()?.clone()
}

/// Импорт `cookies.txt`: проверить, сохранить под DPAPI. Исходный файл не трогаем —
/// интерфейс предложит удалить его (в нём сеанс браузера открытым текстом).
pub fn import_cookies(text: &str) -> Result<Arc<yt_core::cookies::CookieJar>, String> {
    let jar = yt_core::cookies::CookieJar::from_netscape(text, yt_core::auth::now_unix())
        .map_err(|e| e.l10n_key().to_string())?;
    let data = serde_json::to_vec(&jar).map_err(|e| e.to_string())?;
    cookie_store().save(&data)?;
    let jar = Arc::new(jar);
    if let Ok(mut g) = cookie_slot().lock() {
        *g = Some(jar.clone());
    }
    Ok(jar)
}

/// Забыть cookies.
pub fn forget_cookies() -> Result<(), String> {
    if let Ok(mut g) = cookie_slot().lock() {
        *g = None;
    }
    cookie_store().clear()
}
