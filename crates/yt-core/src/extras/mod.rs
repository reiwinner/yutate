//! Дополнения сообщества (Фаза 5): SponsorBlock, DeArrow, Return YouTube Dislike.
//!
//! Все три сервиса — открытые API без ключей. Ради приватности SponsorBlock и DeArrow
//! спрашиваются по 4-символьному префиксу SHA-256 от id видео: сервер не узнаёт, какое
//! именно видео смотрят. Return YouTube Dislike такого режима не имеет — запрос по id,
//! поэтому в настройках он выключаемый отдельно.
//!
//! Ошибки сервисов никогда не мешают просмотру: страница видео показывает данные, если они
//! пришли, и молча обходится без них, если нет (`ExtrasError` только для лога).

pub mod dearrow;
pub mod ryd;
pub mod sponsorblock;

use std::fmt;

use crate::net::read_capped;

pub const SPONSORBLOCK_API: &str = "https://sponsor.ajay.app";
pub const RYD_API: &str = "https://returnyoutubedislikeapi.com";
const MAX_EXTRAS_JSON: usize = 512 * 1024;

/// Ошибка сервиса дополнений (только для лога).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtrasError {
    Network(String),
    Http(u16),
    Parse(String),
}

impl fmt::Display for ExtrasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(e) => write!(f, "network: {e}"),
            Self::Http(c) => write!(f, "http {c}"),
            Self::Parse(e) => write!(f, "parse: {e}"),
        }
    }
}

impl std::error::Error for ExtrasError {}

/// Префикс SHA-256 от id видео (нижний регистр, `len` символов; SponsorBlock советует 4).
pub fn hash_prefix(video_id: &str, len: usize) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, video_id.as_bytes());
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    hex[..len.clamp(4, 64)].to_string()
}

/// GET с ограничением размера. `Ok(None)` — 404 (у сервиса нет данных о видео).
pub(crate) async fn get_json(
    http: &reqwest::Client,
    url: &str,
) -> Result<Option<serde_json::Value>, ExtrasError> {
    let resp = http
        .get(url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| ExtrasError::Network(e.to_string()))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(ExtrasError::Http(status));
    }
    let bytes = read_capped(resp, MAX_EXTRAS_JSON)
        .await
        .map_err(ExtrasError::Network)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| ExtrasError::Parse(e.to_string()))
}

/// Процентное кодирование JSON-массива строк для параметров `categories=[...]`.
pub(crate) fn json_list_param(items: &[&str]) -> String {
    let json = serde_json::to_string(items).unwrap_or_else(|_| "[]".into());
    crate::innertube::url_encode(&json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_prefix_matches_sha256() {
        // sha256("dQw4w9WgXcQ") = 5f6b… (проверено hashlib.sha256).
        let p = hash_prefix("dQw4w9WgXcQ", 4);
        assert_eq!(p, "5f6b");
        assert!(p
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(hash_prefix("dQw4w9WgXcQ", 64).len(), 64);
        assert_eq!(&hash_prefix("dQw4w9WgXcQ", 64)[..4], p);
        assert_eq!(hash_prefix("x", 1).len(), 4);
    }

    #[test]
    fn list_param_is_encoded() {
        let p = json_list_param(&["sponsor", "selfpromo"]);
        assert!(!p.contains('"') && !p.contains('['));
        assert!(p.contains("sponsor"));
    }
}
