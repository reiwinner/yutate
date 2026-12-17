//! Своя минимальная реализация InnerTube (D-021) + RSS каналов.

pub mod parse;

use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};

use crate::error::{YtError, YtErrorKind, YtResult};
use crate::models::{
    ChannelAbout, ChannelPage, ChannelTab, Item, Page, PlaylistPage, VideoDetails,
};
use crate::net::read_capped;

const BASE: &str = "https://www.youtube.com/youtubei/v1";
const ORIGIN: &str = "https://www.youtube.com";
const CLIENT_NAME: &str = "WEB";
const CLIENT_VERSION: &str = "2.20261201.00.00";
const WEB_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SMALL_BYTES: usize = 512 * 1024;

const CHANNEL_VIDEOS_PARAMS: &str = "EgZ2aWRlb3PyBgQKAjoA";
const CHANNEL_PLAYLISTS_PARAMS: &str = "EglwbGF5bGlzdHPyBgQKAkIA";
/// Фильтр поиска «только видео, каналы и плейлисты, без Shorts» не используем: Shorts
/// отфильтровываются при разборе, а фильтр ломает выдачу каналов.
const SEARCH_PARAMS: Option<&str> = None;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = YtResult<T>> + Send + 'a>>;

/// Источник данных YouTube для интерфейса. Реализация — [`InnerTubeClient`]; в тестах — заглушки.
pub trait YtBackend: Send + Sync {
    fn search<'a>(&'a self, query: &'a str) -> BoxFut<'a, Page<Item>>;
    fn suggest<'a>(&'a self, query: &'a str) -> BoxFut<'a, Vec<String>>;
    fn video<'a>(&'a self, video_id: &'a str) -> BoxFut<'a, VideoDetails>;
    fn channel<'a>(&'a self, channel_id: &'a str, tab: ChannelTab) -> BoxFut<'a, ChannelPage>;
    fn playlist<'a>(&'a self, playlist_id: &'a str) -> BoxFut<'a, PlaylistPage>;
    /// Следующая страница любой ленты (поиск, похожие, видео канала, плейлист).
    fn continuation<'a>(&'a self, token: &'a str) -> BoxFut<'a, Page<Item>>;
}

/// Язык и регион, в которых YouTube отдаёт тексты («1,2 млн просмотров»).
#[derive(Debug, Clone)]
pub struct Locale {
    pub hl: String,
    pub gl: String,
}

impl Default for Locale {
    fn default() -> Self {
        Self {
            hl: "ru".into(),
            gl: "UA".into(),
        }
    }
}

pub struct InnerTubeClient {
    http: reqwest::Client,
    locale: Locale,
    /// Cookies аккаунта: запросы от имени пользователя (главная, история, «Смотреть позже»).
    cookies: Option<std::sync::Arc<crate::cookies::CookieJar>>,
}

impl InnerTubeClient {
    pub fn new(http: reqwest::Client, locale: Locale) -> Self {
        Self {
            http,
            locale,
            cookies: None,
        }
    }

    /// Запросы от имени аккаунта (cookies из `cookies.txt`).
    pub fn with_cookies(mut self, jar: std::sync::Arc<crate::cookies::CookieJar>) -> Self {
        self.cookies = Some(jar);
        self
    }

    pub fn is_signed_in(&self) -> bool {
        self.cookies.is_some()
    }

    fn context(&self) -> Value {
        json!({
            "client": {
                "clientName": CLIENT_NAME,
                "clientVersion": CLIENT_VERSION,
                "hl": self.locale.hl,
                "gl": self.locale.gl,
                "platform": "DESKTOP"
            }
        })
    }

    /// POST `youtubei/v1/<endpoint>`; возвращает разобранный JSON.
    pub async fn post(&self, endpoint: &str, mut payload: Value) -> YtResult<Value> {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("context".into(), self.context());
        }
        let body = serde_json::to_vec(&payload)
            .map_err(|e| YtError::new(YtErrorKind::Parse, e.to_string()))?;
        let mut req = self
            .http
            .post(format!("{BASE}/{endpoint}?prettyPrint=false"))
            .header(reqwest::header::USER_AGENT, WEB_UA)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ORIGIN, ORIGIN)
            .header(reqwest::header::REFERER, "https://www.youtube.com/");
        req = match &self.cookies {
            Some(jar) => {
                let now = crate::auth::now_unix();
                let mut r = req
                    .header(reqwest::header::COOKIE, jar.cookie_header())
                    .header("X-Origin", ORIGIN)
                    .header("X-Goog-AuthUser", "0")
                    .header("X-Youtube-Bootstrap-Logged-In", "true");
                if let Some(a) = jar.authorization(ORIGIN, now) {
                    r = r.header(reqwest::header::AUTHORIZATION, a);
                }
                r
            }
            // Согласие с cookie-баннером ЕС, иначе вместо данных приходит страница согласия.
            None => req.header(reqwest::header::COOKIE, "SOCS=CAISAiAD"),
        };
        let resp = req
            .body(body)
            .send()
            .await
            .map_err(|e| YtError::new(YtErrorKind::Network, format!("{endpoint}: {e}")))?;
        let status = resp.status();
        let bytes = read_capped(resp, MAX_JSON_BYTES)
            .await
            .map_err(|e| YtError::new(YtErrorKind::TooLarge, e))?;
        if !status.is_success() {
            return Err(YtError::new(
                YtErrorKind::Http(status.as_u16()),
                format!("{endpoint} HTTP {status}"),
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| YtError::new(YtErrorKind::Parse, format!("{endpoint}: {e}")))
    }

    async fn get_bytes(&self, url: &str, cap: usize) -> YtResult<Vec<u8>> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| YtError::new(YtErrorKind::Network, e.to_string()))?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Err(YtError::new(YtErrorKind::NotFound, url.to_string()));
        }
        if !status.is_success() {
            return Err(YtError::new(
                YtErrorKind::Http(status.as_u16()),
                url.to_string(),
            ));
        }
        read_capped(resp, cap)
            .await
            .map_err(|e| YtError::new(YtErrorKind::TooLarge, e))
    }

    pub async fn search(&self, query: &str) -> YtResult<Page<Item>> {
        let mut payload = json!({ "query": query });
        if let Some(p) = SEARCH_PARAMS {
            payload["params"] = json!(p);
        }
        let v = self.post("search", payload).await?;
        Ok(parse::parse_feed(&v))
    }

    pub async fn suggest(&self, query: &str) -> YtResult<Vec<String>> {
        // Без `ie=utf-8&oe=utf-8` для `hl=ru`/`hl=uk` YouTube отдаёт ответ в windows-1251.
        let url = format!(
            "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&ds=yt&xhr=t&ie=utf-8&oe=utf-8&hl={}&gl={}&q={}",
            self.locale.hl,
            self.locale.gl,
            url_encode(query)
        );
        let bytes = self.get_bytes(&url, MAX_SMALL_BYTES).await?;
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|e| YtError::new(YtErrorKind::Parse, e.to_string()))?;
        Ok(parse::parse_suggestions(&v))
    }

    pub async fn video(&self, video_id: &str) -> YtResult<VideoDetails> {
        let v = self.post("next", json!({ "videoId": video_id })).await?;
        let d = parse::parse_video_details(video_id, &v);
        if d.title.is_empty() {
            return Err(YtError::new(
                YtErrorKind::NotFound,
                format!("video {video_id}"),
            ));
        }
        Ok(d)
    }

    pub async fn channel(&self, channel_id: &str, tab: ChannelTab) -> YtResult<ChannelPage> {
        let params = match tab {
            ChannelTab::Videos => CHANNEL_VIDEOS_PARAMS,
            ChannelTab::Playlists => CHANNEL_PLAYLISTS_PARAMS,
        };
        let v = self
            .post(
                "browse",
                json!({ "browseId": channel_id, "params": params }),
            )
            .await?;
        let page = parse::parse_channel_page(&v);
        if page.header.channel.name.is_empty() && page.items.items.is_empty() {
            return Err(YtError::new(
                YtErrorKind::NotFound,
                format!("channel {channel_id}"),
            ));
        }
        Ok(page)
    }

    /// Раздел «О канале»: шапка канала → токен панели описания → продолжение с `aboutChannelViewModel`.
    pub async fn channel_about(&self, channel_id: &str) -> YtResult<ChannelAbout> {
        let head = self
            .post("browse", json!({ "browseId": channel_id }))
            .await?;
        let token = parse::find_about_token(&head).ok_or_else(|| {
            YtError::new(YtErrorKind::NotFound, format!("about token {channel_id}"))
        })?;
        let v = self
            .post("browse", json!({ "continuation": token }))
            .await?;
        parse::parse_channel_about(&v)
            .ok_or_else(|| YtError::new(YtErrorKind::Parse, format!("about {channel_id}")))
    }

    /// Лента аккаунта по `browseId` (нужны cookies): `FEwhat_to_watch` — главная с рекомендациями,
    /// `FEsubscriptions` — подписки, `FEhistory` — история YouTube.
    pub async fn account_feed(&self, browse_id: &str) -> YtResult<Page<Item>> {
        if self.cookies.is_none() {
            return Err(YtError::new(
                YtErrorKind::Http(401),
                format!("{browse_id}: нужен вход через cookies"),
            ));
        }
        let v = self
            .post("browse", json!({ "browseId": browse_id }))
            .await?;
        Ok(parse::parse_feed(&v))
    }

    pub async fn home_feed(&self) -> YtResult<Page<Item>> {
        self.account_feed("FEwhat_to_watch").await
    }

    /// «Смотреть позже» (плейлист `WL`, нужны cookies).
    pub async fn watch_later(&self) -> YtResult<PlaylistPage> {
        if self.cookies.is_none() {
            return Err(YtError::new(
                YtErrorKind::Http(401),
                "WL: нужен вход через cookies",
            ));
        }
        self.playlist("WL").await
    }

    fn require_cookies(&self, what: &str) -> YtResult<()> {
        if self.cookies.is_none() {
            return Err(YtError::new(
                YtErrorKind::Http(401),
                format!("{what}: нужен вход через cookies"),
            ));
        }
        Ok(())
    }

    /// Лайк / дизлайк / снять оценку от имени аккаунта (cookies).
    pub async fn set_like(&self, video_id: &str, rating: crate::dataapi::Rating) -> YtResult<()> {
        self.require_cookies("like")?;
        let endpoint = match rating {
            crate::dataapi::Rating::Like => "like/like",
            crate::dataapi::Rating::Dislike => "like/dislike",
            crate::dataapi::Rating::None => "like/removelike",
        };
        self.post(endpoint, json!({ "target": { "videoId": video_id } }))
            .await
            .map(|_| ())
    }

    /// Подписаться / отписаться от канала от имени аккаунта (cookies).
    pub async fn set_subscribed(&self, channel_id: &str, subscribed: bool) -> YtResult<()> {
        self.require_cookies("subscription")?;
        let endpoint = if subscribed {
            "subscription/subscribe"
        } else {
            "subscription/unsubscribe"
        };
        self.post(endpoint, json!({ "channelIds": [channel_id] }))
            .await
            .map(|_| ())
    }

    /// Добавить / убрать видео в «Смотреть позже» (или другой свой плейлист) через cookies.
    pub async fn edit_playlist(
        &self,
        playlist_id: &str,
        video_id: &str,
        add: bool,
    ) -> YtResult<()> {
        self.require_cookies("edit_playlist")?;
        let action = if add {
            json!({ "addedVideoId": video_id, "action": "ACTION_ADD_VIDEO" })
        } else {
            json!({ "removedVideoId": video_id, "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID" })
        };
        self.post(
            "browse/edit_playlist",
            json!({ "playlistId": playlist_id, "actions": [action] }),
        )
        .await
        .map(|_| ())
    }

    /// Первая страница комментариев (сортировка YouTube по умолчанию — «Популярные»).
    pub async fn comments(&self, video_id: &str) -> YtResult<crate::comments::CommentsPage> {
        let next = self.post("next", json!({ "videoId": video_id })).await?;
        let Some(token) = crate::comments::find_comments_token(&next) else {
            return Ok(crate::comments::CommentsPage {
                disabled: crate::comments::comments_disabled(&next),
                ..Default::default()
            });
        };
        self.comments_more(&token).await
    }

    /// Следующая страница, другая сортировка (`SortOption::token`) или ответы (`Comment::replies_token`).
    pub async fn comments_more(&self, token: &str) -> YtResult<crate::comments::CommentsPage> {
        let v = self.post("next", json!({ "continuation": token })).await?;
        Ok(crate::comments::parse_comments(&v))
    }

    pub async fn playlist(&self, playlist_id: &str) -> YtResult<PlaylistPage> {
        let browse_id = if playlist_id.starts_with("VL") {
            playlist_id.to_string()
        } else {
            format!("VL{playlist_id}")
        };
        let v = self
            .post("browse", json!({ "browseId": browse_id }))
            .await?;
        Ok(parse::parse_playlist_page(playlist_id, &v))
    }

    /// Продолжение. YouTube принимает его на `browse` для каналов/плейлистов, на `search` — для
    /// поиска и на `next` — для похожих; сначала пробуем `browse`, затем `search`, затем `next`.
    pub async fn continuation(&self, token: &str) -> YtResult<Page<Item>> {
        let mut last_err = None;
        let mut got_empty_ok = false;
        for endpoint in ["browse", "search", "next"] {
            match self.post(endpoint, json!({ "continuation": token })).await {
                Ok(v) => {
                    let page = parse::parse_feed(&v);
                    if !page.items.is_empty() || page.continuation.is_some() {
                        return Ok(page);
                    }
                    // YouTube иногда отдаёт HTTP 200 с пустым ответом на хвостовом токене плейлиста.
                    got_empty_ok = true;
                }
                Err(e) => last_err = Some(e),
            }
        }
        if got_empty_ok {
            return Ok(Page::default());
        }
        Err(last_err.unwrap_or_else(|| YtError::new(YtErrorKind::NotFound, "empty continuation")))
    }

    /// Продолжение с известным эндпоинтом — без лишних запросов.
    pub async fn continuation_at(
        &self,
        endpoint: ContinuationKind,
        token: &str,
    ) -> YtResult<Page<Item>> {
        let v = self
            .post(endpoint.endpoint(), json!({ "continuation": token }))
            .await?;
        Ok(parse::parse_feed(&v))
    }

    /// Последние ~15 видео канала из RSS (без квоты, без входа).
    pub async fn rss(&self, channel_id: &str) -> YtResult<crate::probe::RssFeed> {
        let url = format!("https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}");
        let bytes = self.get_bytes(&url, MAX_SMALL_BYTES * 4).await?;
        let xml = String::from_utf8_lossy(&bytes);
        crate::probe::parse_youtube_rss(&xml).map_err(|e| YtError::new(YtErrorKind::Parse, e))
    }
}

/// Где запрашивать продолжение ленты.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinuationKind {
    Search,
    Related,
    Browse,
}

impl ContinuationKind {
    fn endpoint(self) -> &'static str {
        match self {
            ContinuationKind::Search => "search",
            ContinuationKind::Related => "next",
            ContinuationKind::Browse => "browse",
        }
    }
}

impl YtBackend for InnerTubeClient {
    fn search<'a>(&'a self, query: &'a str) -> BoxFut<'a, Page<Item>> {
        Box::pin(InnerTubeClient::search(self, query))
    }
    fn suggest<'a>(&'a self, query: &'a str) -> BoxFut<'a, Vec<String>> {
        Box::pin(InnerTubeClient::suggest(self, query))
    }
    fn video<'a>(&'a self, video_id: &'a str) -> BoxFut<'a, VideoDetails> {
        Box::pin(InnerTubeClient::video(self, video_id))
    }
    fn channel<'a>(&'a self, channel_id: &'a str, tab: ChannelTab) -> BoxFut<'a, ChannelPage> {
        Box::pin(InnerTubeClient::channel(self, channel_id, tab))
    }
    fn playlist<'a>(&'a self, playlist_id: &'a str) -> BoxFut<'a, PlaylistPage> {
        Box::pin(InnerTubeClient::playlist(self, playlist_id))
    }
    fn continuation<'a>(&'a self, token: &'a str) -> BoxFut<'a, Page<Item>> {
        Box::pin(InnerTubeClient::continuation(self, token))
    }
}

/// Процентное кодирование для query-строки (без зависимостей).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_cyrillic_query() {
        assert_eq!(url_encode("кот a&b"), "%D0%BA%D0%BE%D1%82+a%26b");
    }

    #[test]
    fn backend_is_object_safe() {
        fn takes(_: &dyn YtBackend) {}
        let http = crate::net::build_http_client("test").unwrap();
        takes(&InnerTubeClient::new(http, Locale::default()));
    }
}
