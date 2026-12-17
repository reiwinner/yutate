//! YouTube Data API v3 для функций аккаунта (0.7): подписки, свои плейлисты, лайк.
//!
//! Квота проекта — 10 000 единиц в сутки на всех пользователей клиента. Цены методов:
//! `subscriptions.list`, `playlists.list`, `playlistItems.list`, `videos.list`,
//! `videos.getRating` — 1 единица за страницу; `videos.rate`, `subscriptions.insert`,
//! `subscriptions.delete`, `playlistItems.insert` — 50 единиц.
//! Типичный день одного пользователя — см. `typical_day_quota` (≈ 300 единиц), то есть
//! одного проекта хватает примерно на 30 активных пользователей в сутки.

use serde_json::Value;

use crate::auth::{AuthError, AuthSession};
use crate::innertube::url_encode;
use crate::models::{ChannelCard, ChannelRef, Page, PlaylistCard};
use crate::net::read_capped;

pub const API_BASE: &str = "https://www.googleapis.com/youtube/v3";
const MAX_API_JSON: usize = 2 * 1024 * 1024;

/// Оценка лайка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rating {
    Like,
    Dislike,
    None,
}

impl Rating {
    pub fn as_str(self) -> &'static str {
        match self {
            Rating::Like => "like",
            Rating::Dislike => "dislike",
            Rating::None => "none",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "like" => Rating::Like,
            "dislike" => Rating::Dislike,
            _ => Rating::None,
        }
    }
}

/// Цена методов в единицах квоты.
pub mod cost {
    pub const LIST: u32 = 1;
    pub const RATE: u32 = 50;
    pub const SUBSCRIBE: u32 = 50;
}

/// Расход квоты за «типичный день» одного пользователя (для отчёта 0.7):
/// 5 открытий ленты подписок по 4 страницы (каналы, 50 на страницу) = 20,
/// 30 проверок лайка у открытых видео = 30, 2 раза свои плейлисты = 2,
/// 4 лайка = 200, 1 подписка = 50. Итого 302.
pub const fn typical_day_quota() -> u32 {
    5 * 4 * cost::LIST + 30 * cost::LIST + 2 * cost::LIST + 4 * cost::RATE + cost::SUBSCRIBE
}

/// Клиент Data API поверх `AuthSession`.
pub struct DataApi<'a> {
    pub http: &'a reqwest::Client,
    pub session: &'a AuthSession,
}

impl DataApi<'_> {
    async fn call(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
    ) -> Result<Option<Value>, AuthError> {
        self.call_with_body(method, path_and_query, None).await
    }

    async fn call_with_body(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>, AuthError> {
        let mut retried = false;
        loop {
            let token = self.session.access_token(self.http).await?;
            let req = self
                .http
                .request(method.clone(), format!("{API_BASE}/{path_and_query}"))
                .bearer_auth(&token);
            let req = match body {
                Some(b) => req
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(b.to_string()),
                None => req.header(reqwest::header::CONTENT_LENGTH, "0"),
            };
            let resp = req
                .send()
                .await
                .map_err(|e| AuthError::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            let bytes = read_capped(resp, MAX_API_JSON)
                .await
                .map_err(AuthError::Network)?;
            if status == 401 && !retried {
                self.session.invalidate_access_token();
                retried = true;
                continue;
            }
            if status == 204 || (status == 200 && bytes.is_empty()) {
                return Ok(None);
            }
            let v: Value = serde_json::from_slice(&bytes)
                .map_err(|e| AuthError::Parse(format!("http {status}: {e}")))?;
            if !(200..300).contains(&status) {
                return Err(api_error(status, &v));
            }
            return Ok(Some(v));
        }
    }

    async fn get(&self, path_and_query: &str) -> Result<Value, AuthError> {
        self.call(reqwest::Method::GET, path_and_query)
            .await?
            .ok_or_else(|| AuthError::Parse("empty body".into()))
    }

    /// Мои подписки, по 50 каналов (1 единица квоты за страницу).
    pub async fn subscriptions(
        &self,
        page_token: Option<&str>,
    ) -> Result<Page<ChannelCard>, AuthError> {
        let mut q =
            "subscriptions?part=snippet&mine=true&maxResults=50&order=alphabetical".to_string();
        if let Some(t) = page_token {
            q.push_str("&pageToken=");
            q.push_str(&url_encode(t));
        }
        Ok(parse_subscriptions(&self.get(&q).await?))
    }

    /// Мои плейлисты (1 единица за страницу).
    pub async fn my_playlists(
        &self,
        page_token: Option<&str>,
    ) -> Result<Page<PlaylistCard>, AuthError> {
        let mut q = "playlists?part=snippet,contentDetails&mine=true&maxResults=50".to_string();
        if let Some(t) = page_token {
            q.push_str("&pageToken=");
            q.push_str(&url_encode(t));
        }
        match self.get(&q).await {
            Ok(v) => Ok(parse_playlists(&v)),
            // У аккаунта без канала YouTube своих плейлистов нет — это не ошибка.
            Err(e) if is_no_channel(&e) => Ok(Page::default()),
            Err(e) => Err(e),
        }
    }

    /// Моя оценка видео (1 единица).
    pub async fn rating(&self, video_id: &str) -> Result<Rating, AuthError> {
        let v = self
            .get(&format!("videos/getRating?id={}", url_encode(video_id)))
            .await?;
        Ok(parse_rating(&v, video_id))
    }

    /// Поставить / снять лайк (50 единиц).
    pub async fn rate(&self, video_id: &str, rating: Rating) -> Result<(), AuthError> {
        self.call(
            reqwest::Method::POST,
            &format!(
                "videos/rate?id={}&rating={}",
                url_encode(video_id),
                rating.as_str()
            ),
        )
        .await
        .map(|_| ())
    }

    /// Id моей подписки на канал (`None` — не подписан). 1 единица.
    pub async fn find_subscription(&self, channel_id: &str) -> Result<Option<String>, AuthError> {
        let v = self
            .get(&format!(
                "subscriptions?part=id&mine=true&forChannelId={}",
                url_encode(channel_id)
            ))
            .await?;
        Ok(first_item_id(&v))
    }

    /// Подписаться на канал → id подписки. 50 единиц.
    pub async fn subscribe(&self, channel_id: &str) -> Result<String, AuthError> {
        let body = serde_json::json!({"snippet": {"resourceId": {"kind": "youtube#channel", "channelId": channel_id}}});
        let v = self
            .call_with_body(
                reqwest::Method::POST,
                "subscriptions?part=snippet",
                Some(&body),
            )
            .await?
            .ok_or_else(|| AuthError::Parse("empty body".into()))?;
        v.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| AuthError::Parse("no subscription id".into()))
    }

    /// Отписаться (id из `find_subscription` / `subscribe`). 50 единиц.
    pub async fn unsubscribe(&self, subscription_id: &str) -> Result<(), AuthError> {
        self.call(
            reqwest::Method::DELETE,
            &format!("subscriptions?id={}", url_encode(subscription_id)),
        )
        .await
        .map(|_| ())
    }

    /// Добавить видео в свой плейлист. 50 единиц.
    pub async fn add_to_playlist(
        &self,
        playlist_id: &str,
        video_id: &str,
    ) -> Result<(), AuthError> {
        let body = serde_json::json!({"snippet": {"playlistId": playlist_id, "resourceId": {"kind": "youtube#video", "videoId": video_id}}});
        self.call_with_body(
            reqwest::Method::POST,
            "playlistItems?part=snippet",
            Some(&body),
        )
        .await
        .map(|_| ())
    }

    /// Создать плейлист (`private` — только для себя) → id. 50 единиц.
    pub async fn create_playlist(&self, title: &str, private: bool) -> Result<String, AuthError> {
        let body = serde_json::json!({
            "snippet": {"title": title},
            "status": {"privacyStatus": if private { "private" } else { "unlisted" }}
        });
        let v = self
            .call_with_body(
                reqwest::Method::POST,
                "playlists?part=snippet,status",
                Some(&body),
            )
            .await?
            .ok_or_else(|| AuthError::Parse("empty body".into()))?;
        v.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| AuthError::Parse("no playlist id".into()))
    }
}

fn first_item_id(v: &Value) -> Option<String> {
    v.get("items")?
        .as_array()?
        .first()?
        .get("id")?
        .as_str()
        .map(str::to_string)
}

fn api_error(status: u16, v: &Value) -> AuthError {
    let err = v.get("error");
    let reason = err
        .and_then(|e| e.get("errors"))
        .and_then(|e| e.get(0))
        .and_then(|e| e.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let msg = err
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match (status, reason) {
        (403, "quotaExceeded" | "dailyLimitExceeded" | "rateLimitExceeded") => {
            AuthError::QuotaExceeded
        }
        (401, _) => AuthError::NeedsRelogin,
        _ => AuthError::Http(status, format!("{reason} {msg}").trim().to_string()),
    }
}

/// Аккаунт Google без созданного канала YouTube (`channelNotFound` на `mine=true`).
pub fn is_no_channel(e: &AuthError) -> bool {
    matches!(e, AuthError::Http(404, m) if m.contains("channelNotFound"))
}

fn best_thumb(snippet: &Value) -> Option<String> {
    let t = snippet.get("thumbnails")?;
    ["medium", "default", "high"]
        .iter()
        .find_map(|k| t.get(k)?.get("url")?.as_str())
        .map(str::to_string)
}

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = v;
    for k in path {
        match cur.get(k) {
            Some(n) => cur = n,
            None => return "",
        }
    }
    cur.as_str().unwrap_or("")
}

/// `subscriptions.list` → плитки каналов.
pub fn parse_subscriptions(v: &Value) -> Page<ChannelCard> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|it| {
                    let sn = it.get("snippet")?;
                    let id = s(sn, &["resourceId", "channelId"]);
                    if id.is_empty() {
                        return None;
                    }
                    Some(ChannelCard {
                        channel: ChannelRef {
                            id: id.to_string(),
                            name: s(sn, &["title"]).to_string(),
                            avatar_url: best_thumb(sn),
                        },
                        subscribers_text: String::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Page {
        items,
        continuation: next_page(v),
    }
}

/// `playlists.list` → плитки плейлистов.
pub fn parse_playlists(v: &Value) -> Page<PlaylistCard> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|it| {
                    let id = it.get("id")?.as_str()?;
                    let sn = it.get("snippet")?;
                    let count = it
                        .get("contentDetails")
                        .and_then(|c| c.get("itemCount"))
                        .and_then(Value::as_u64);
                    let thumb_vid = best_thumb(sn).and_then(|u| video_id_from_thumb(&u));
                    Some(PlaylistCard {
                        id: id.to_string(),
                        title: s(sn, &["title"]).to_string(),
                        channel: ChannelRef {
                            id: s(sn, &["channelId"]).to_string(),
                            name: s(sn, &["channelTitle"]).to_string(),
                            avatar_url: None,
                        },
                        video_count_text: count.map(|c| c.to_string()).unwrap_or_default(),
                        thumbnail_video_id: thumb_vid,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Page {
        items,
        continuation: next_page(v),
    }
}

/// `videos.getRating` → оценка нужного видео.
pub fn parse_rating(v: &Value, video_id: &str) -> Rating {
    v.get("items")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|i| i.get("videoId").and_then(Value::as_str) == Some(video_id))
        })
        .and_then(|i| i.get("rating"))
        .and_then(Value::as_str)
        .map(Rating::parse)
        .unwrap_or(Rating::None)
}

fn next_page(v: &Value) -> Option<String> {
    v.get("nextPageToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// `https://i.ytimg.com/vi/<id>/mqdefault.jpg` → `<id>` (чтобы плитку рисовать нашим `thumbs`).
fn video_id_from_thumb(url: &str) -> Option<String> {
    let rest = url.split("/vi/").nth(1)?;
    let id = rest.split('/').next()?;
    (id.len() == 11).then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscriptions_page() {
        let v = json!({
            "nextPageToken": "CDIQAA",
            "items": [
                {"snippet": {"title": "Канал", "resourceId": {"kind": "youtube#channel", "channelId": "UCabc"},
                    "thumbnails": {"default": {"url": "https://yt3.ggpht.com/a=s88"}, "medium": {"url": "https://yt3.ggpht.com/a=s240"}}}},
                {"snippet": {"title": "без id"}}
            ]
        });
        let p = parse_subscriptions(&v);
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].channel.id, "UCabc");
        assert_eq!(
            p.items[0].channel.avatar_url.as_deref(),
            Some("https://yt3.ggpht.com/a=s240")
        );
        assert_eq!(p.continuation.as_deref(), Some("CDIQAA"));
        assert_eq!(
            parse_subscriptions(&json!({"items": []})).continuation,
            None
        );
    }

    #[test]
    fn playlists_page() {
        let v = json!({"items": [{"id": "PL1", "snippet": {"title": "Любимое", "channelId": "UC1", "channelTitle": "Я",
            "thumbnails": {"medium": {"url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"}}},
            "contentDetails": {"itemCount": 12}}]});
        let p = parse_playlists(&v);
        assert_eq!(p.items[0].id, "PL1");
        assert_eq!(p.items[0].video_count_text, "12");
        assert_eq!(
            p.items[0].thumbnail_video_id.as_deref(),
            Some("dQw4w9WgXcQ")
        );
    }

    #[test]
    fn rating_and_errors() {
        let v = json!({"items": [{"videoId": "a", "rating": "like"}, {"videoId": "b", "rating": "none"}]});
        assert_eq!(parse_rating(&v, "a"), Rating::Like);
        assert_eq!(parse_rating(&v, "b"), Rating::None);
        assert_eq!(parse_rating(&v, "c"), Rating::None);
        let q = json!({"error": {"code": 403, "message": "quota", "errors": [{"reason": "quotaExceeded"}]}});
        assert_eq!(api_error(403, &q), AuthError::QuotaExceeded);
        let other = json!({"error": {"code": 404, "message": "Video not found", "errors": [{"reason": "videoNotFound"}]}});
        assert!(
            matches!(api_error(404, &other), AuthError::Http(404, m) if m.contains("videoNotFound"))
        );
    }

    #[test]
    fn subscription_lookup() {
        assert_eq!(
            first_item_id(&json!({"items": [{"kind": "youtube#subscription", "id": "SUB1"}]}))
                .as_deref(),
            Some("SUB1")
        );
        assert_eq!(first_item_id(&json!({"items": []})), None);
    }

    #[test]
    fn typical_day_fits_quota() {
        assert_eq!(typical_day_quota(), 302);
        assert!(typical_day_quota() * 30 <= 10_000);
    }
}
