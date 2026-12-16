//! Return YouTube Dislike: оценка числа дизлайков (YouTube их скрывает с 2021 года).
//!
//! API: `GET /votes?videoId=<id>` → `{id, likes, dislikes, rating, viewCount, deleted}`.
//! Числа — оценка сервиса по архивам и данным пользователей расширения, а не официальные.
//! Запрос идёт по id видео (без хэш-префикса), поэтому в настройках это отдельный переключатель.

use serde_json::Value;

use super::{get_json, ExtrasError, RYD_API};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Votes {
    pub likes: u64,
    pub dislikes: u64,
    /// Рейтинг 1..5, как его считает сервис.
    pub rating: f64,
}

impl Votes {
    /// Доля лайков 0..1 для полоски под кнопками; `None`, если голосов нет.
    pub fn like_ratio(&self) -> Option<f32> {
        let total = self.likes + self.dislikes;
        (total > 0).then_some(self.likes as f32 / total.max(1) as f32)
    }
}

pub fn parse_votes(v: &Value) -> Option<Votes> {
    if v.get("deleted").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let n = |k: &str| v.get(k).and_then(Value::as_u64);
    Some(Votes {
        likes: n("likes").unwrap_or(0),
        dislikes: n("dislikes")?,
        rating: v.get("rating").and_then(Value::as_f64).unwrap_or(0.0),
    })
}

/// Запросить оценки. `Ok(None)` — сервис не знает видео.
pub async fn fetch_votes(
    http: &reqwest::Client,
    video_id: &str,
) -> Result<Option<Votes>, ExtrasError> {
    let url = format!(
        "{RYD_API}/votes?videoId={}",
        crate::innertube::url_encode(video_id)
    );
    Ok(get_json(http, &url).await?.as_ref().and_then(parse_votes))
}

/// Короткая запись числа: 950, 1,2 тыс., 3,4 млн (`thousand`/`million` — из строк интерфейса).
pub fn compact_count(n: u64, thousand: &str, million: &str) -> String {
    fn one_decimal(x: f64) -> String {
        let r = (x * 10.0).round() / 10.0;
        if r.fract() == 0.0 {
            format!("{}", r as u64)
        } else {
            format!("{r:.1}").replace('.', ",")
        }
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{} {thousand}", one_decimal(n as f64 / 1e3)),
        _ => format!("{} {million}", one_decimal(n as f64 / 1e6)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_votes() {
        let v = json!({"id": "x", "likes": 900, "dislikes": 100, "rating": 4.6, "viewCount": 5000, "deleted": false});
        let votes = parse_votes(&v).unwrap();
        assert_eq!(votes.dislikes, 100);
        assert!((votes.like_ratio().unwrap() - 0.9).abs() < 1e-6);
        assert!(parse_votes(&json!({"deleted": true, "dislikes": 1})).is_none());
        assert!(parse_votes(&json!({"likes": 1})).is_none());
        assert_eq!(
            Votes {
                likes: 0,
                dislikes: 0,
                rating: 0.0
            }
            .like_ratio(),
            None
        );
    }

    #[test]
    fn compact() {
        assert_eq!(compact_count(950, "тыс.", "млн"), "950");
        assert_eq!(compact_count(1_000, "тыс.", "млн"), "1 тыс.");
        assert_eq!(compact_count(1_234, "тыс.", "млн"), "1,2 тыс.");
        assert_eq!(compact_count(3_450_000, "тыс.", "млн"), "3,5 млн");
        assert_eq!(compact_count(12_000_000, "K", "M"), "12 M");
    }
}
