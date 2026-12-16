//! DeArrow: названия без кликбейта (и кадры для превью) от сообщества.
//!
//! API: `GET /api/branding/<префикс sha256>` → `{ "<videoID>": { titles: [{title, original,
//! votes, locked}], thumbnails: [{timestamp, original, votes, locked}], videoDuration } }`.
//! Правило выбора как в расширении: первое по порядку сервера название с `locked` или
//! `votes >= 0`; если это «оригинал» — оставляем название YouTube.
//!
//! Превью-кадр DeArrow отдаёт сервер `dearrow-thumb.ajay.app` по `videoID` и времени.
//! Формат картинки на 8.1 нужно проверить вживую (WIC 8.1 не читает WebP) — до проверки
//! страница использует только названия, а `thumbnail_time` хранит выбранное время.

use serde_json::Value;

use super::{get_json, hash_prefix, ExtrasError, SPONSORBLOCK_API};

/// Сервер кадров DeArrow.
pub const DEARROW_THUMB_API: &str = "https://dearrow-thumb.ajay.app/api/v1/getThumbnail";

/// Что заменить у плитки / страницы видео.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Branding {
    /// Название от сообщества (`None` — оставить название YouTube).
    pub title: Option<String>,
    /// Время кадра для превью от сообщества (`None` — оставить превью YouTube).
    pub thumbnail_time: Option<f64>,
}

impl Branding {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.thumbnail_time.is_none()
    }
}

fn trusted(e: &Value) -> bool {
    e.get("locked").and_then(Value::as_bool).unwrap_or(false)
        || e.get("votes").and_then(Value::as_i64).unwrap_or(-1) >= 0
}

fn is_original(e: &Value) -> bool {
    e.get("original").and_then(Value::as_bool).unwrap_or(false)
}

/// Убрать служебный `>` (так в DeArrow помечают слова, которые нельзя переводить в другой регистр).
pub fn clean_title(t: &str) -> String {
    let joined = t
        .split(' ')
        .map(|w| w.strip_prefix('>').unwrap_or(w))
        .collect::<Vec<_>>()
        .join(" ");
    joined.trim().to_string()
}

/// Разбор ответа для одного видео.
pub fn parse_branding(v: &Value, video_id: &str) -> Branding {
    let Some(entry) = v.get(video_id) else {
        return Branding::default();
    };
    let title = entry
        .get("titles")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find(|t| trusted(t)))
        .filter(|t| !is_original(t))
        .and_then(|t| t.get("title")?.as_str())
        .map(clean_title)
        .filter(|t| !t.is_empty());
    let thumbnail_time = entry
        .get("thumbnails")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find(|t| trusted(t)))
        .filter(|t| !is_original(t))
        .and_then(|t| t.get("timestamp")?.as_f64())
        .filter(|t| t.is_finite() && *t >= 0.0);
    Branding {
        title,
        thumbnail_time,
    }
}

/// Запросить замены для видео (по хэш-префиксу).
pub async fn fetch_branding(
    http: &reqwest::Client,
    video_id: &str,
) -> Result<Branding, ExtrasError> {
    let url = format!(
        "{SPONSORBLOCK_API}/api/branding/{}",
        hash_prefix(video_id, 4)
    );
    Ok(get_json(http, &url)
        .await?
        .map(|v| parse_branding(&v, video_id))
        .unwrap_or_default())
}

/// Адрес кадра DeArrow для превью.
pub fn thumbnail_url(video_id: &str, time: f64) -> String {
    format!(
        "{DEARROW_THUMB_API}?videoID={}&time={time}",
        crate::innertube::url_encode(video_id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_first_trusted_non_original() {
        let v = json!({"vid": {
            "titles": [
                {"title": "Плохое", "original": false, "votes": -2, "locked": false},
                {"title": "Как >NASA запускает ракеты", "original": false, "votes": 3, "locked": false},
                {"title": "Оригинал", "original": true, "votes": 1, "locked": false}
            ],
            "thumbnails": [{"timestamp": 42.5, "original": false, "votes": 0, "locked": false}],
            "videoDuration": 600
        }});
        let b = parse_branding(&v, "vid");
        assert_eq!(b.title.as_deref(), Some("Как NASA запускает ракеты"));
        assert_eq!(b.thumbnail_time, Some(42.5));
        assert!(parse_branding(&v, "other").is_empty());
    }

    #[test]
    fn original_wins_keeps_youtube_title() {
        let v = json!({"vid": {
            "titles": [{"title": "Оригинал", "original": true, "votes": 5, "locked": true}],
            "thumbnails": [{"original": true, "votes": 2, "locked": false}]
        }});
        assert!(parse_branding(&v, "vid").is_empty());
    }

    #[test]
    fn locked_beats_negative_votes() {
        let v = json!({"vid": {"titles": [{"title": "Закреплено", "original": false, "votes": -1, "locked": true}]}});
        assert_eq!(
            parse_branding(&v, "vid").title.as_deref(),
            Some("Закреплено")
        );
    }

    #[test]
    fn thumb_url() {
        assert_eq!(
            thumbnail_url("dQw4w9WgXcQ", 12.5),
            "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=dQw4w9WgXcQ&time=12.5"
        );
    }
}
