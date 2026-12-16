//! Вход через cookies браузера (Фаза 3, второй способ входа рядом с OAuth).
//!
//! Пользователь экспортирует cookies YouTube в файл `cookies.txt` (формат Netscape — так его
//! пишут расширения «Get cookies.txt» и yt-dlp `--cookies-from-browser`), программа берёт
//! из него только cookies `youtube.com`, проверяет, что вход действительно есть (`SAPISID`
//! / `__Secure-3PAPISID`), и хранит их под DPAPI. Запросы InnerTube от имени аккаунта
//! подписываются заголовком `SAPISIDHASH` — так делает сам сайт.
//!
//! Cookies дают то, чего нет в Data API: главную с рекомендациями, историю YouTube,
//! «Смотреть позже». Значения cookies никогда не пишутся в лог (`Debug` скрывает).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Одна cookie из `cookies.txt`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub secure: bool,
    /// Секунды Unix; 0 — cookie сеанса.
    pub expires: u64,
    pub name: String,
    pub value: String,
}

impl fmt::Debug for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cookie")
            .field("domain", &self.domain)
            .field("name", &self.name)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// Почему файл не подходит.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CookiesError {
    /// В файле нет ни одной строки формата Netscape.
    NotNetscape,
    /// Нет cookies youtube.com.
    NoYoutube,
    /// Cookies YouTube есть, но входа нет (нет `SAPISID`) — экспортировали без входа в аккаунт.
    NotSignedIn,
    /// Все нужные cookies истекли.
    Expired,
}

impl CookiesError {
    pub fn l10n_key(&self) -> &'static str {
        match self {
            Self::NotNetscape => "error_cookies_format",
            Self::NoYoutube => "error_cookies_no_youtube",
            Self::NotSignedIn => "error_cookies_not_signed_in",
            Self::Expired => "error_cookies_expired",
        }
    }
}

impl fmt::Display for CookiesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotNetscape => "not a Netscape cookies.txt file",
            Self::NoYoutube => "no youtube.com cookies",
            Self::NotSignedIn => "no SAPISID cookie (not signed in)",
            Self::Expired => "login cookies are expired",
        })
    }
}

impl std::error::Error for CookiesError {}

/// Разобрать `cookies.txt` (Netscape): 7 полей через табуляцию, `#HttpOnly_` перед доменом.
pub fn parse_netscape(text: &str) -> Vec<Cookie> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines()
        .filter_map(|raw| {
            let line = raw.trim_end_matches(['\r', '\n']);
            let line = match line.strip_prefix("#HttpOnly_") {
                Some(rest) => rest,
                None if line.starts_with('#') || line.trim().is_empty() => return None,
                None => line,
            };
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 7 {
                return None;
            }
            Some(Cookie {
                domain: f[0].trim().to_ascii_lowercase(),
                path: f[2].to_string(),
                secure: f[3].eq_ignore_ascii_case("TRUE"),
                expires: f[4]
                    .trim()
                    .parse::<f64>()
                    .map(|x| x.max(0.0) as u64)
                    .unwrap_or(0),
                name: f[5].to_string(),
                value: f[6..].join("\t"),
            })
        })
        .collect()
}

fn is_youtube_domain(d: &str) -> bool {
    let d = d.trim_start_matches('.');
    d == "youtube.com" || d.ends_with(".youtube.com")
}

/// Cookies аккаунта YouTube.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieJar {
    pub cookies: Vec<Cookie>,
}

impl fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.cookies.iter().map(|c| c.name.as_str()).collect();
        f.debug_struct("CookieJar").field("names", &names).finish()
    }
}

const SIGN_IN_COOKIES: [&str; 3] = ["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"];

impl CookieJar {
    /// Взять из файла только cookies youtube.com и проверить, что вход есть и не истёк.
    pub fn from_netscape(text: &str, now: u64) -> Result<Self, CookiesError> {
        let all = parse_netscape(text);
        if all.is_empty() {
            return Err(CookiesError::NotNetscape);
        }
        let yt: Vec<Cookie> = all
            .into_iter()
            .filter(|c| is_youtube_domain(&c.domain))
            .collect();
        if yt.is_empty() {
            return Err(CookiesError::NoYoutube);
        }
        let jar = Self { cookies: yt };
        jar.check(now)?;
        Ok(jar)
    }

    /// Вход есть и не истёк.
    pub fn check(&self, now: u64) -> Result<(), CookiesError> {
        let login: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| SIGN_IN_COOKIES.contains(&c.name.as_str()))
            .collect();
        if login.is_empty() {
            return Err(CookiesError::NotSignedIn);
        }
        if login.iter().all(|c| c.expires != 0 && c.expires <= now) {
            return Err(CookiesError::Expired);
        }
        Ok(())
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.cookies
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.value.as_str())
    }

    /// Ближайший срок истечения cookies входа (для напоминания «войдите заново»).
    pub fn login_expires(&self) -> Option<u64> {
        self.cookies
            .iter()
            .filter(|c| SIGN_IN_COOKIES.contains(&c.name.as_str()) && c.expires != 0)
            .map(|c| c.expires)
            .min()
    }

    /// Заголовок `Cookie` для www.youtube.com (+ согласие с баннером ЕС, если его нет).
    pub fn cookie_header(&self) -> String {
        let mut parts: Vec<String> = self
            .cookies
            .iter()
            .filter(|c| !c.name.is_empty())
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        if self.get("SOCS").is_none() {
            parts.push("SOCS=CAISAiAD".into());
        }
        parts.join("; ")
    }

    /// Заголовок `Authorization` для InnerTube (`origin` — `https://www.youtube.com`).
    pub fn authorization(&self, origin: &str, now: u64) -> Option<String> {
        let mut out = Vec::new();
        let base = self
            .get("SAPISID")
            .or_else(|| self.get("__Secure-3PAPISID"))?;
        out.push(format!("SAPISIDHASH {}", sapisid_hash(base, origin, now)));
        if let Some(v) = self.get("__Secure-1PAPISID") {
            out.push(format!("SAPISID1PHASH {}", sapisid_hash(v, origin, now)));
        }
        if let Some(v) = self.get("__Secure-3PAPISID") {
            out.push(format!("SAPISID3PHASH {}", sapisid_hash(v, origin, now)));
        }
        Some(out.join(" "))
    }
}

/// `<ts>_<sha1(ts + " " + sapisid + " " + origin)>`.
pub fn sapisid_hash(sapisid: &str, origin: &str, ts: u64) -> String {
    let input = format!("{ts} {sapisid} {origin}");
    let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes());
    let hex: String = d.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("{ts}_{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# Netscape HTTP Cookie File\n\
# This is a generated file!\n\
.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSAPISID\tabc/DEF\n\
.youtube.com\tTRUE\t/\tTRUE\t1900000000\t__Secure-3PAPISID\tabc/DEF\n\
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\tLOGIN_INFO\tAFm:QU\n\
.youtube.com\tTRUE\t/\tFALSE\t0\tPREF\ttz=Europe.Kiev\n\
.google.com\tTRUE\t/\tTRUE\t1900000000\tSID\tgoogle-only\n\
broken line without tabs\n";

    #[test]
    fn parses_netscape_and_keeps_youtube_only() {
        let all = parse_netscape(FILE);
        assert_eq!(all.len(), 5);
        assert_eq!(all[2].name, "LOGIN_INFO");
        assert_eq!(all[3].expires, 0);
        let jar = CookieJar::from_netscape(FILE, 1_800_000_000).unwrap();
        assert_eq!(jar.cookies.len(), 4);
        assert!(!jar.cookie_header().contains("google-only"));
        assert!(jar.cookie_header().contains("SOCS=CAISAiAD"));
        let dbg = format!("{jar:?}");
        assert!(!dbg.contains("abc/DEF") && dbg.contains("SAPISID"));
        assert_eq!(jar.login_expires(), Some(1_900_000_000));
    }

    #[test]
    fn errors() {
        assert_eq!(
            CookieJar::from_netscape("just text", 0),
            Err(CookiesError::NotNetscape)
        );
        let google = ".google.com\tTRUE\t/\tTRUE\t1900000000\tSID\tx\n";
        assert_eq!(
            CookieJar::from_netscape(google, 0),
            Err(CookiesError::NoYoutube)
        );
        let anon = ".youtube.com\tTRUE\t/\tFALSE\t0\tPREF\tx\n";
        assert_eq!(
            CookieJar::from_netscape(anon, 0),
            Err(CookiesError::NotSignedIn)
        );
        assert_eq!(
            CookieJar::from_netscape(FILE, 2_000_000_000),
            Err(CookiesError::Expired)
        );
    }

    #[test]
    fn sapisidhash_matches_known_value() {
        // Эталон: sha1("1700000000 abc/DEF https://www.youtube.com") (python hashlib).
        assert_eq!(
            sapisid_hash("abc/DEF", "https://www.youtube.com", 1_700_000_000),
            "1700000000_5fd5d7d359feeca62c40f4787443c839988983b5"
        );
    }

    #[test]
    fn authorization_has_all_three() {
        let jar = CookieJar::from_netscape(FILE, 0).unwrap();
        let a = jar
            .authorization("https://www.youtube.com", 1_700_000_000)
            .unwrap();
        assert!(a.starts_with("SAPISIDHASH 1700000000_"));
        assert!(a.contains(" SAPISID3PHASH 1700000000_"));
        assert!(!a.contains("SAPISID1PHASH"));
    }
}
