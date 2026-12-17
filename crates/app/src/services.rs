//! Сервисы данных для страниц (1.A3, 1.B3, 1.B4): InnerTube, извлечение потоков yt-dlp,
//! обновление движка, аккаунт Google (device flow) и подписки (Data API + RSS).
//!
//! Страница вызывает, например, `services::request(ctx, DataRequest::Search(q))`, запоминает
//! возвращённый номер и в `on_message` разбирает `AppMessage::Custom(DataReply)`:
//!
//! ```ignore
//! fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
//!     if let Some(reply) = services::take_reply(msg, self.pending) {
//!         match reply {
//!             Ok(DataResult::Feed(page)) => { /* плитки: services::video_tile(..) */ }
//!             Err(e) => { /* StatusView с текстом ctx.strings().error_text(e.l10n_key) */ }
//!             _ => {}
//!         }
//!     }
//! }
//! ```
//!
//! UI-поток не блокируется: InnerTube идёт в общем пуле `tokio`, yt-dlp — в `spawn_blocking`.
//!
//! Подключение к страницам — в 1.A3/1.B3 (главная вызывает `maybe_update_engine(ctx, false)` в `on_enter`).
#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use metro_ui::widgets::VideoTileData;
use metro_ui::{AppMessage, Lang, PageContext, Strings};
use yt_core::auth::{
    now_unix, poll_token, start_device_flow, AuthError, AuthSession, DeviceCode, PollOutcome,
    SCOPE_YOUTUBE,
};
use yt_core::dataapi::{DataApi, Rating};
use yt_core::extract::{CodecCaps, ExtractError, Extracted, Extractor};
use yt_core::history::History;
use yt_core::probe::RssEntry;
use yt_core::{
    ChannelCard, ChannelPage, ChannelRef, ChannelTab, InnerTubeClient, Item, Locale, Page,
    PlaylistPage, VideoCard, VideoDetails, YtError, YtErrorKind,
};

use crate::account;
use crate::cli_tools::{default_extractor_config, engine_layout};

/// Верхний предел числа страниц подписок Data API на сессию (20 × 50 = 1000 каналов, 20 ед. квоты).
const MAX_SUBSCRIPTION_PAGES: usize = 20;
/// Верхний предел числа каналов-подписок в кэше сессии (AGENTS.md, правило 4).
const MAX_SUBSCRIPTION_CHANNELS: usize = 1000;
/// Сколько RSS-лент каналов опрашивать одновременно (1.B4: по 4 параллельно, без квоты).
const MAX_RSS_CONCURRENCY: usize = 4;
/// Верхний предел числа каналов, для которых собирается RSS-лента за один проход.
const MAX_RSS_CHANNELS: usize = 250;
/// Таймаут на один RSS-запрос канала, чтобы один «подвисший» канал не держал всю ленту.
const RSS_CHANNEL_TIMEOUT: Duration = Duration::from_secs(8);
/// Сколько свежих видео оставлять в ленте подписок (1.B4: 60 последних по дате).
pub const SUBSCRIPTION_FEED_LIMIT: usize = 60;
/// Верхний предел кэша названий DeArrow на сессию (~64 КиБ, AGENTS.md правило 4).
pub const MAX_DEARROW_CACHE_ENTRIES: usize = 512;
/// Максимум одновременных запросов DeArrow для плиток (карточка 5.1: ≤ 4).
pub const MAX_DEARROW_CONCURRENCY: usize = 4;

/// Что запросить.
#[derive(Debug, Clone)]
pub enum DataRequest {
    Search(String),
    Suggest(String),
    Video(String),
    Channel(String, ChannelTab),
    Playlist(String),
    /// Следующая страница любой ленты (токен из `Page::continuation`).
    More(String),
    /// Потоки для плеера через yt-dlp (секунды — до минуты на слабом железе).
    Streams(String),
    /// Принудительно полная ступень yt-dlp (`Stage::Full` с QuickJS — для `itag 18` или после 403 на `visionos`).
    StreamsFull(String),
    /// Все подписки пользователя через Data API (все страницы, кэш на сессию).
    Subscriptions,
    /// Лента новых видео из подписок: каналы (кэш/Data API) + RSS (по 4 параллельно), 60 последних.
    SubscriptionFeed,
    /// Моя оценка видео через Data API (для 1.A3 после слияния).
    Rating(String),
    /// Поставить / снять оценку видео через Data API (для 1.A3 после слияния).
    Rate(String, Rating),
    /// Шаг 1 входа через Google (device flow): получить код и ссылку QR.
    StartDeviceFlow,
    /// Шаг 2 входа через Google: один опрос токена; при успехе сразу сохраняет токен под DPAPI.
    PollDeviceToken {
        code: DeviceCode,
        interval_secs: u64,
    },
    /// Выход из аккаунта: сброс токенов и кэша, отзыв токена у Google.
    SignOut,
    /// Отрезки SponsorBlock для видео (по настройкам из `settings()`; выключено — пустой список).
    SponsorSegments(String),
    /// Название DeArrow (выключено — пусто).
    Branding(String),
    /// Дизлайки Return YouTube Dislike (выключено — `None`).
    Votes(String),
    /// Ленты аккаунта через cookies (Фаза 3): `FEwhat_to_watch` — главная с рекомендациями,
    /// `FEsubscriptions`, `FEhistory`. Нет cookies — `NeedsRelogin`.
    CookieFeed(&'static str),
    /// «Смотреть позже» через cookies.
    WatchLater,
    /// Лента новых видео локальных подписок (без входа, через RSS).
    LocalSubscriptionFeed,
    /// Комментарии к видео (первая страница).
    Comments(String),
    /// Следующая страница комментариев, другая сортировка или ответы на ветку.
    CommentsMore(String),
    /// Следующая страница ленты аккаунта через cookies (токен из `Page::continuation`).
    CookieMore(String),
    /// Раздел «О канале» (описание, страна, дата регистрации, ссылки).
    ChannelAbout(String),
    /// Оценка видео в аккаунте: через cookies, иначе через Google (Data API).
    AccountRate(String, Rating),
    /// Подписка / отписка в аккаунте YouTube: через cookies, иначе через Google (Data API, 50 ед. квоты).
    AccountSubscribe(String, bool),
    /// Добавить / убрать видео в «Смотреть позже» (только cookies: Data API к `WL` доступа не даёт).
    WatchLaterEdit(String, bool),
    /// Реплики дорожки субтитров (ссылка из `PlayableStreams::captions`).
    Captions(Box<yt_core::captions::CaptionTrack>),
}

/// Результат одного опроса device flow для экрана входа (сырые токены в UI не передаются).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePollResult {
    Pending,
    SlowDown(u64),
    SignedIn,
}

/// Собранная лента подписок: сколько каналов всего и 60 последних видео по дате.
#[derive(Debug, Clone)]
pub struct SubscriptionFeedData {
    pub channels_count: usize,
    pub videos: Vec<VideoCard>,
    /// Нет сети — показана сохранённая лента (Unix-время сохранения).
    pub offline_since: Option<u64>,
}

/// Что пришло.
#[derive(Debug, Clone)]
pub enum DataResult {
    Feed(Page<Item>),
    Suggestions(Vec<String>),
    Video(Box<VideoDetails>),
    Channel(Box<ChannelPage>),
    Playlist(Box<PlaylistPage>),
    Streams(Box<Extracted>),
    Subscriptions(Vec<ChannelCard>),
    SubscriptionFeed(SubscriptionFeedData),
    Rating(Rating),
    Rated(Rating),
    DeviceCode(DeviceCode),
    DevicePoll(DevicePollResult),
    SignedOut,
    SponsorSegments(Vec<yt_core::extras::sponsorblock::Segment>),
    Comments(Box<yt_core::comments::CommentsPage>),
    Branding(yt_core::extras::dearrow::Branding),
    Votes(Option<yt_core::extras::ryd::Votes>),
    Captions(Vec<yt_core::captions::Cue>),
    ChannelAbout(Box<yt_core::ChannelAbout>),
    AccountSubscribed(bool),
    WatchLaterEdited(bool),
}

/// Ошибка для интерфейса: текст берётся из `ctx.strings().error_text(l10n_key)`.
#[derive(Debug, Clone)]
pub struct DataError {
    pub l10n_key: &'static str,
    /// Только для лога.
    pub detail: String,
    /// Показать кнопку «Обновить движок» (ошибка похожа на устаревший yt-dlp).
    pub engine_update_suggested: bool,
    /// Токен обновления недействителен — нужно снова открыть экран входа.
    pub needs_relogin: bool,
}

impl From<YtError> for DataError {
    fn from(e: YtError) -> Self {
        Self {
            l10n_key: e.l10n_key(),
            detail: format!("{:?}: {}", e.kind, e.detail),
            engine_update_suggested: false,
            needs_relogin: false,
        }
    }
}

impl From<ExtractError> for DataError {
    fn from(e: ExtractError) -> Self {
        Self {
            l10n_key: e.l10n_key(),
            engine_update_suggested: e.suggests_engine_update(),
            detail: format!("{:?}: {}", e.kind, e.detail),
            needs_relogin: false,
        }
    }
}

impl From<AuthError> for DataError {
    fn from(e: AuthError) -> Self {
        Self {
            l10n_key: e.l10n_key(),
            detail: e.to_string(),
            engine_update_suggested: false,
            needs_relogin: matches!(e, AuthError::NeedsRelogin),
        }
    }
}

/// Ответ на запрос; `ticket` — номер из `request`, чтобы отбрасывать устаревшие ответы.
#[derive(Debug)]
pub struct DataReply {
    pub ticket: u64,
    pub result: Result<DataResult, DataError>,
}

/// Итог фонового обновления yt-dlp (страницы могут показать тост или игнорировать).
#[derive(Debug, Clone)]
pub struct EngineUpdateReply {
    pub result: Result<updater::UpdateOutcome, String>,
}

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);
static EXTRACTOR: OnceLock<Arc<Extractor>> = OnceLock::new();
static EXTRACTOR_OVERRIDES: OnceLock<(Option<String>, Option<String>)> = OnceLock::new();
static UPDATE_STARTED: AtomicBool = AtomicBool::new(false);
static HISTORY: OnceLock<Mutex<History>> = OnceLock::new();
static ACCOUNT_CACHE: OnceLock<Mutex<AccountCache>> = OnceLock::new();
static SUBSCRIPTIONS_FETCH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

#[derive(Default)]
struct AccountCache {
    channels: Option<Vec<ChannelCard>>,
    feed: Option<SubscriptionFeedData>,
}

fn account_cache() -> MutexGuard<'static, AccountCache> {
    ACCOUNT_CACHE
        .get_or_init(|| Mutex::new(AccountCache::default()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn subscriptions_fetch_lock() -> &'static tokio::sync::Mutex<()> {
    SUBSCRIPTIONS_FETCH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Сбрасывает кэш подписок и их ленты на текущую сессию (при входе, выходе или ручном обновлении).
pub fn invalidate_subscriptions_cache() {
    let mut cache = account_cache();
    cache.channels = None;
    cache.feed = None;
}

/// Сбрасывает только кэш RSS-ленты подписок (список каналов в кэше сохраняется, без расхода квоты Data API).
pub fn invalidate_subscription_feed_cache() {
    account_cache().feed = None;
}

/// Кэшированный список каналов-подписок текущей сессии (без сетевых запросов).
pub fn cached_subscriptions() -> Option<Vec<ChannelCard>> {
    account_cache().channels.clone()
}

/// Кэшированная лента подписок текущей сессии (без сетевых запросов).
pub fn cached_subscription_feed() -> Option<SubscriptionFeedData> {
    account_cache().feed.clone()
}

/// Сообщение «история записана на диск» (страницы могут игнорировать).
#[derive(Debug)]
pub struct HistorySaved(pub Result<(), String>);

/// Локальная история (`<папка exe>\data\history.json`), читается при первом обращении.
pub fn history() -> MutexGuard<'static, History> {
    HISTORY
        .get_or_init(|| {
            Mutex::new(History::load(
                crate::cli_tools::local_data_dir().join("history.json"),
            ))
        })
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// Записать просмотр (A3 при старте видео и раз в ~10 с позицию) и сохранить на диск в фоне.
pub fn record_view(
    ctx: &PageContext<'_>,
    card: &VideoCard,
    position_secs: f64,
    duration_secs: f64,
) {
    history().record(card, position_secs, duration_secs);
    save_history_async(ctx);
}

/// Сохранить историю в фоне (диск планшета медленный — не в UI-потоке).
pub fn save_history_async(ctx: &PageContext<'_>) {
    ctx.spawn_blocking(|| {
        let res = history().save().map_err(|e| e.to_string());
        if let Err(e) = &res {
            platform::logging::warn(&format!("history save failed: {e}"));
        }
        AppMessage::custom(HistorySaved(res))
    });
}

/// Необязательное переопределение путей `yt-dlp` / `qjs` из флагов командной строки (для локальной отладки).
pub fn set_extractor_overrides(ytdlp: Option<String>, qjs: Option<String>) {
    if ytdlp.is_none() && qjs.is_none() {
        return;
    }
    let _ = EXTRACTOR_OVERRIDES.set((ytdlp.clone(), qjs.clone()));
    if let Some(ex) = EXTRACTOR.get() {
        ex.set_config(default_extractor_config(ytdlp, qjs));
    }
}

/// Синхронизирует список кодеков `Extractor` с реальными возможностями Media Foundation (`media::Player::codec_caps`).
pub fn set_extractor_caps(caps: CodecCaps) {
    extractor().set_caps(caps);
}

fn current_extractor_config() -> yt_core::extract::ExtractorConfig {
    let (ytdlp, qjs) = EXTRACTOR_OVERRIDES.get().cloned().unwrap_or((None, None));
    default_extractor_config(ytdlp, qjs)
}

fn extractor() -> Arc<Extractor> {
    EXTRACTOR
        .get_or_init(|| {
            Arc::new(Extractor::new(
                current_extractor_config(),
                CodecCaps::default(),
            ))
        })
        .clone()
}

/// Язык интерфейса → язык ответов YouTube. Регион оставляем по умолчанию (`Locale::default`).
pub fn locale_for(lang: Lang) -> Locale {
    let hl = match lang {
        Lang::Ru => "ru",
        Lang::En => "en",
        Lang::Uk => "uk",
    };
    Locale {
        hl: hl.into(),
        ..Locale::default()
    }
}

/// Запустить запрос в фоне. Возвращает номер; ответ придёт в `Page::on_message`.
pub fn request(ctx: &PageContext<'_>, req: DataRequest) -> u64 {
    let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
    if let DataRequest::Streams(id) | DataRequest::StreamsFull(id) = &req {
        let full = matches!(req, DataRequest::StreamsFull(_));
        let id = id.clone();
        let ex = extractor();
        ctx.spawn_blocking(move || {
            let result = if full {
                ex.extract_full(&id)
            } else {
                ex.extract(&id)
            }
            .map(|r| DataResult::Streams(Box::new(r)));
            note_engine_result(&ex, &result);
            AppMessage::custom(DataReply {
                ticket,
                result: result.map_err(DataError::from),
            })
        });
        return ticket;
    }
    let http = ctx.http_client().clone();
    let lang = ctx.lang();
    ctx.spawn(async move {
        let result = run_async(http, lang, req).await;
        AppMessage::custom(DataReply { ticket, result })
    });
    ticket
}

async fn run_async(
    http: reqwest::Client,
    lang: Lang,
    req: DataRequest,
) -> Result<DataResult, DataError> {
    match req {
        DataRequest::Search(q) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Feed(c.search(&q).await?))
        }
        DataRequest::Suggest(q) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Suggestions(c.suggest(&q).await?))
        }
        DataRequest::Video(id) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Video(Box::new(c.video(&id).await?)))
        }
        DataRequest::Channel(id, tab) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Channel(Box::new(c.channel(&id, tab).await?)))
        }
        DataRequest::Playlist(id) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Playlist(Box::new(c.playlist(&id).await?)))
        }
        DataRequest::More(token) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Feed(c.continuation(&token).await?))
        }
        DataRequest::Streams(_) | DataRequest::StreamsFull(_) => {
            unreachable!("Streams обрабатывается в request()")
        }
        DataRequest::Subscriptions => {
            // Без входа (или с истёкшим входом, но с локальными подписками) — только локальные.
            if !oauth_signed_in() && !local_subs().is_empty() {
                return Ok(DataResult::Subscriptions(local_subs().cards()));
            }
            let session = require_signed_in()?;
            let channels = fetch_all_subscriptions(&http, &session).await?;
            Ok(DataResult::Subscriptions(merge_local_channels(channels)))
        }
        DataRequest::Comments(id) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Comments(Box::new(c.comments(&id).await?)))
        }
        DataRequest::AccountRate(video_id, rating) => {
            if let Some(jar) = account::cookie_jar() {
                let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
                c.set_like(&video_id, rating)
                    .await
                    .map_err(map_cookie_yt_err)?;
            } else {
                let session = require_signed_in()?;
                let api = DataApi {
                    http: &http,
                    session: &session,
                };
                api.rate(&video_id, rating).await.map_err(handle_auth_err)?;
            }
            Ok(DataResult::Rated(rating))
        }
        DataRequest::AccountSubscribe(channel_id, subscribe) => {
            if let Some(jar) = account::cookie_jar() {
                let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
                c.set_subscribed(&channel_id, subscribe)
                    .await
                    .map_err(map_cookie_yt_err)?;
            } else {
                let session = require_signed_in()?;
                let api = DataApi {
                    http: &http,
                    session: &session,
                };
                if subscribe {
                    if api
                        .find_subscription(&channel_id)
                        .await
                        .map_err(handle_auth_err)?
                        .is_none()
                    {
                        api.subscribe(&channel_id).await.map_err(handle_auth_err)?;
                    }
                } else if let Some(sub_id) = api
                    .find_subscription(&channel_id)
                    .await
                    .map_err(handle_auth_err)?
                {
                    api.unsubscribe(&sub_id).await.map_err(handle_auth_err)?;
                }
                // Список подписок аккаунта изменился.
                invalidate_subscriptions_cache();
            }
            Ok(DataResult::AccountSubscribed(subscribe))
        }
        DataRequest::WatchLaterEdit(video_id, add) => {
            let jar = require_cookies()?;
            let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
            c.edit_playlist("WL", &video_id, add)
                .await
                .map_err(map_cookie_yt_err)?;
            Ok(DataResult::WatchLaterEdited(add))
        }
        DataRequest::ChannelAbout(id) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::ChannelAbout(Box::new(
                c.channel_about(&id).await?,
            )))
        }
        DataRequest::Captions(track) => {
            if let Some(cues) = cached_captions(&track.url) {
                return Ok(DataResult::Captions(cues));
            }
            let cues = yt_core::captions::fetch_cues(&http, &track)
                .await
                .map_err(|e| DataError {
                    l10n_key: "error_network",
                    detail: e,
                    engine_update_suggested: false,
                    needs_relogin: false,
                })?;
            store_captions(&track.url, &cues);
            Ok(DataResult::Captions(cues))
        }
        DataRequest::CommentsMore(token) => {
            let c = InnerTubeClient::new(http, locale_for(lang));
            Ok(DataResult::Comments(Box::new(
                c.comments_more(&token).await?,
            )))
        }
        DataRequest::LocalSubscriptionFeed => {
            if let Some(cached) = cached_subscription_feed() {
                return Ok(DataResult::SubscriptionFeed(cached));
            }
            let channels = local_subs().cards();
            let feed = match rss_feed_for_channels(&http, channels, lang).await {
                Ok(f) => f,
                Err(e) => return offline_feed_or(e).map(DataResult::SubscriptionFeed),
            };
            account_cache().feed = Some(feed.clone());
            remember_feed(&feed);
            Ok(DataResult::SubscriptionFeed(feed))
        }
        DataRequest::SubscriptionFeed => {
            let session = require_signed_in()?;
            let feed = match fetch_subscription_feed(&http, &session, lang).await {
                Ok(f) => f,
                Err(e) => return offline_feed_or(e).map(DataResult::SubscriptionFeed),
            };
            remember_feed(&feed);
            Ok(DataResult::SubscriptionFeed(feed))
        }
        DataRequest::Rating(video_id) => {
            let session = require_signed_in()?;
            let api = DataApi {
                http: &http,
                session: &session,
            };
            let rating = api.rating(&video_id).await.map_err(handle_auth_err)?;
            Ok(DataResult::Rating(rating))
        }
        DataRequest::Rate(video_id, rating) => {
            let session = require_signed_in()?;
            let api = DataApi {
                http: &http,
                session: &session,
            };
            api.rate(&video_id, rating).await.map_err(handle_auth_err)?;
            Ok(DataResult::Rated(rating))
        }
        DataRequest::StartDeviceFlow => {
            let session =
                account::session().ok_or_else(|| DataError::from(AuthError::NotConfigured))?;
            let code = start_device_flow(&http, session.credentials(), SCOPE_YOUTUBE).await?;
            Ok(DataResult::DeviceCode(code))
        }
        DataRequest::PollDeviceToken {
            code,
            interval_secs,
        } => {
            let session =
                account::session().ok_or_else(|| DataError::from(AuthError::NotConfigured))?;
            match poll_token(&http, session.credentials(), &code, interval_secs).await? {
                PollOutcome::Pending => Ok(DataResult::DevicePoll(DevicePollResult::Pending)),
                PollOutcome::SlowDown(next) => {
                    Ok(DataResult::DevicePoll(DevicePollResult::SlowDown(next)))
                }
                PollOutcome::Granted(tokens) => {
                    let sess_for_save = session.clone();
                    tokio::task::spawn_blocking(move || sess_for_save.sign_in(tokens))
                        .await
                        .map_err(|e| DataError::from(AuthError::Storage(e.to_string())))??;
                    invalidate_subscriptions_cache();
                    platform::logging::info("auth: device flow sign-in completed");
                    Ok(DataResult::DevicePoll(DevicePollResult::SignedIn))
                }
            }
        }
        DataRequest::SignOut => {
            let session =
                account::session().ok_or_else(|| DataError::from(AuthError::NotConfigured))?;
            session.sign_out(&http).await?;
            invalidate_subscriptions_cache();
            platform::logging::info("auth: signed out");
            Ok(DataResult::SignedOut)
        }
        // Дополнения сообщества: ошибки только в лог, страница обходится без данных.
        DataRequest::SponsorSegments(id) => {
            let sb = settings().sponsorblock.clone();
            let segs = yt_core::extras::sponsorblock::fetch_segments(&http, &id, &sb)
                .await
                .map_err(extras_err)?;
            Ok(DataResult::SponsorSegments(segs))
        }
        DataRequest::Branding(id) => {
            if !settings().dearrow_titles {
                return Ok(DataResult::Branding(Default::default()));
            }
            if let Some(cached_title) = cached_dearrow_title(&id) {
                return Ok(DataResult::Branding(yt_core::extras::dearrow::Branding {
                    title: cached_title,
                    thumbnail_time: None,
                }));
            }
            let _permit = dearrow_semaphore()
                .acquire()
                .await
                .map_err(|e| extras_err(yt_core::extras::ExtrasError::Network(e.to_string())))?;
            let b = yt_core::extras::dearrow::fetch_branding(&http, &id)
                .await
                .map_err(extras_err)?;
            dearrow_cache().insert(id, b.title.clone());
            Ok(DataResult::Branding(b))
        }
        DataRequest::CookieFeed(browse_id) => {
            let jar = require_cookies()?;
            let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
            Ok(DataResult::Feed(
                c.account_feed(browse_id).await.map_err(map_cookie_yt_err)?,
            ))
        }
        DataRequest::WatchLater => {
            let jar = require_cookies()?;
            let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
            Ok(DataResult::Playlist(Box::new(
                c.watch_later().await.map_err(map_cookie_yt_err)?,
            )))
        }
        DataRequest::CookieMore(token) => {
            let jar = require_cookies()?;
            let c = InnerTubeClient::new(http, locale_for(lang)).with_cookies(jar);
            Ok(DataResult::Feed(
                c.continuation(&token).await.map_err(map_cookie_yt_err)?,
            ))
        }
        DataRequest::Votes(id) => {
            if !settings().show_dislikes {
                return Ok(DataResult::Votes(None));
            }
            let v = yt_core::extras::ryd::fetch_votes(&http, &id)
                .await
                .map_err(extras_err)?;
            Ok(DataResult::Votes(v))
        }
    }
}

fn extras_err(e: yt_core::extras::ExtrasError) -> DataError {
    platform::logging::warn(&format!("extras: {e}"));
    DataError {
        l10n_key: "error_network",
        detail: e.to_string(),
        engine_update_suggested: false,
        needs_relogin: false,
    }
}

static SETTINGS: OnceLock<Mutex<yt_core::settings::Settings>> = OnceLock::new();

fn settings_path() -> std::path::PathBuf {
    crate::cli_tools::local_data_dir().join("settings.json")
}

/// Настройки пользователя (`<папка exe>\data\settings.json`), читаются при первом обращении.
pub fn settings() -> MutexGuard<'static, yt_core::settings::Settings> {
    SETTINGS
        .get_or_init(|| Mutex::new(yt_core::settings::Settings::load(&settings_path())))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// Сохранить настройки в фоне (после изменения на странице настроек).
pub fn save_settings_async(ctx: &PageContext<'_>) {
    ctx.spawn_blocking(|| {
        let snapshot = settings().clone();
        if let Err(e) = snapshot.save(&settings_path()) {
            platform::logging::warn(&format!("settings save failed: {e}"));
        }
        AppMessage::custom(SettingsSaved)
    });
}

/// Сообщение «настройки записаны» (страницы могут игнорировать).
#[derive(Debug)]
pub struct SettingsSaved;

/// Сообщение о полученном названии DeArrow для плитки в фоне.
#[derive(Debug, Clone)]
pub struct BrandingReady {
    pub video_id: String,
    pub title: String,
}

#[derive(Default)]
struct DeArrowCache {
    entries: HashMap<String, Option<String>>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
}

impl DeArrowCache {
    fn get(&self, id: &str) -> Option<Option<String>> {
        self.entries.get(id).cloned()
    }

    fn insert(&mut self, id: String, title: Option<String>) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.entries.entry(id.clone()) {
            e.insert(title);
            return;
        }
        while self.entries.len() >= MAX_DEARROW_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(id.clone());
        self.entries.insert(id, title);
    }

    fn begin_fetch(&mut self, id: &str) -> bool {
        if id.is_empty() || self.entries.contains_key(id) || self.in_flight.contains(id) {
            return false;
        }
        self.in_flight.insert(id.to_string());
        true
    }

    fn finish_fetch(&mut self, id: &str, title: Option<Option<String>>) {
        self.in_flight.remove(id);
        if let Some(t) = title {
            self.insert(id.to_string(), t);
        }
    }
}

static DEARROW_CACHE: OnceLock<Mutex<DeArrowCache>> = OnceLock::new();
static DEARROW_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

fn dearrow_cache() -> MutexGuard<'static, DeArrowCache> {
    DEARROW_CACHE
        .get_or_init(|| Mutex::new(DeArrowCache::default()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn dearrow_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    DEARROW_SEMAPHORE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_DEARROW_CONCURRENCY)))
}

/// Кэшированное за сессию название DeArrow (`Some(Some(t))` — есть замена, `Some(None)` — замены нет, `None` — ещё не запрашивали).
pub fn cached_dearrow_title(video_id: &str) -> Option<Option<String>> {
    dearrow_cache().get(video_id)
}

/// Возвращает отображаемое название видео с учётом настройки и кэша DeArrow (без сетевых запросов).
pub fn dearrow_display_title(video_id: &str, original: &str) -> String {
    if settings().dearrow_titles {
        if let Some(Some(t)) = cached_dearrow_title(video_id) {
            return t;
        }
    }
    original.to_string()
}

/// Запросить названия DeArrow для пачки видимых плиток: кэш на сессию, не более 4 запросов одновременно.
/// Уведомление `BrandingReady` приходит в `Page::on_message`, только если сообщество предложило замену.
pub fn request_dearrow_batch(ctx: &PageContext<'_>, video_ids: &[String]) {
    if !settings().dearrow_titles || video_ids.is_empty() {
        return;
    }
    let to_fetch: Vec<String> = {
        let mut cache = dearrow_cache();
        let mut out = Vec::new();
        for id in video_ids {
            if cache.begin_fetch(id) {
                out.push(id.clone());
            }
        }
        out
    };
    if to_fetch.is_empty() {
        return;
    }

    let http = ctx.http_client().clone();
    let sender = ctx.message_sender();
    let sem = Arc::clone(dearrow_semaphore());
    for id in to_fetch {
        let http = http.clone();
        let sender = sender.clone();
        let sem = Arc::clone(&sem);
        ctx.tokio_handle().spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                dearrow_cache().finish_fetch(&id, None);
                return;
            };
            if !settings().dearrow_titles {
                dearrow_cache().finish_fetch(&id, None);
                return;
            }
            match yt_core::extras::dearrow::fetch_branding(&http, &id).await {
                Ok(b) => {
                    dearrow_cache().finish_fetch(&id, Some(b.title.clone()));
                    if let Some(title) = b.title {
                        let _ = sender.send(AppMessage::custom(BrandingReady {
                            video_id: id,
                            title,
                        }));
                    }
                }
                Err(e) => {
                    dearrow_cache().finish_fetch(&id, None);
                    platform::logging::warn(&format!("extras dearrow: {e}"));
                }
            }
        });
    }
}

/// Сообщить SponsorBlock о сработавшем автопропуске в фоне (ошибки только в лог, UI не будит).
pub fn report_sponsor_viewed(ctx: &PageContext<'_>, uuid: String) {
    if uuid.is_empty() {
        return;
    }
    let http = ctx.http_client().clone();
    ctx.tokio_handle().spawn(async move {
        if let Err(e) = yt_core::extras::sponsorblock::report_viewed(&http, &uuid).await {
            platform::logging::warn(&format!("extras sponsorblock report_viewed: {e}"));
        }
    });
}

fn require_signed_in() -> Result<Arc<AuthSession>, DataError> {
    let session = account::session().ok_or_else(|| DataError::from(AuthError::NotConfigured))?;
    if !session.is_signed_in() {
        invalidate_subscriptions_cache();
        return Err(DataError::from(AuthError::NeedsRelogin));
    }
    Ok(session)
}

fn handle_auth_err(err: AuthError) -> DataError {
    if matches!(err, AuthError::NeedsRelogin) {
        invalidate_subscriptions_cache();
    }
    DataError::from(err)
}

fn require_cookies() -> Result<Arc<yt_core::cookies::CookieJar>, DataError> {
    let Some(jar) = account::cookie_jar() else {
        return Err(DataError {
            l10n_key: "error_cookies_relogin",
            detail: "cookies not imported".into(),
            engine_update_suggested: false,
            needs_relogin: true,
        });
    };
    if let Err(e) = jar.check(now_unix()) {
        return Err(DataError {
            l10n_key: e.l10n_key(),
            detail: e.to_string(),
            engine_update_suggested: false,
            needs_relogin: true,
        });
    }
    Ok(jar)
}

pub(crate) fn map_cookie_yt_err(e: YtError) -> DataError {
    if matches!(e.kind, YtErrorKind::Http(401 | 403)) {
        return DataError {
            l10n_key: "error_cookies_relogin",
            detail: format!("{:?}: {}", e.kind, e.detail),
            engine_update_suggested: false,
            needs_relogin: true,
        };
    }
    DataError::from(e)
}

/// Результат фонового удаления cookies (`account::forget_cookies`).
#[derive(Debug)]
pub struct ForgetCookiesReply(pub Result<(), String>);

/// Забыть cookies в фоне (диск не трогаем на UI-потоке).
pub fn forget_cookies_async(ctx: &PageContext<'_>) {
    ctx.spawn_blocking(|| {
        let res = account::forget_cookies();
        match &res {
            Ok(()) => platform::logging::info("cookies: forgotten"),
            Err(e) => platform::logging::warn(&format!("cookies forget failed: {e}")),
        }
        AppMessage::custom(ForgetCookiesReply(res))
    });
}

/// Загружает все страницы подписок через `DataApi::subscriptions` и кэширует их на сессию.
async fn fetch_all_subscriptions(
    http: &reqwest::Client,
    session: &Arc<AuthSession>,
) -> Result<Vec<ChannelCard>, DataError> {
    if let Some(cached) = cached_subscriptions() {
        return Ok(cached);
    }
    let _guard = subscriptions_fetch_lock().lock().await;
    if let Some(cached) = cached_subscriptions() {
        return Ok(cached);
    }

    let api = DataApi { http, session };
    let mut all = Vec::new();
    let mut seen = HashSet::new();
    let mut page_token: Option<String> = None;

    for _ in 0..MAX_SUBSCRIPTION_PAGES {
        let page = api
            .subscriptions(page_token.as_deref())
            .await
            .map_err(handle_auth_err)?;
        for mut ch in page.items {
            if all.len() >= MAX_SUBSCRIPTION_CHANNELS {
                break;
            }
            if !ch.channel.id.is_empty() && seen.insert(ch.channel.id.clone()) {
                // Гарантируем JPEG для WIC на Windows 8.1 (PLAN §4.4).
                ch.channel.avatar_url = ch
                    .channel
                    .avatar_url
                    .as_deref()
                    .map(|u| yt_core::thumbs::avatar_jpeg(u, 112));
                all.push(ch);
            }
        }
        if all.len() >= MAX_SUBSCRIPTION_CHANNELS {
            break;
        }
        match page.continuation {
            Some(next) if !next.is_empty() => page_token = Some(next),
            _ => break,
        }
    }

    platform::logging::info(&format!(
        "subscriptions: loaded {} channels via Data API",
        all.len()
    ));
    account_cache().channels = Some(all.clone());
    Ok(all)
}

/// Собирает ленту новых видео подписок через RSS каналов (по 4 параллельно, без квоты),
/// сливает по дате и оставляет `SUBSCRIPTION_FEED_LIMIT` (60) последних.
async fn fetch_subscription_feed(
    http: &reqwest::Client,
    session: &Arc<AuthSession>,
    lang: Lang,
) -> Result<SubscriptionFeedData, DataError> {
    if let Some(cached) = cached_subscription_feed() {
        return Ok(cached);
    }

    let channels = merge_local_channels(fetch_all_subscriptions(http, session).await?);
    let data = rss_feed_for_channels(http, channels, lang).await?;
    account_cache().feed = Some(data.clone());
    Ok(data)
}

/// Лента новых видео по списку каналов через RSS (по 4 параллельно, без квоты и без входа):
/// подписки аккаунта (Data API) и локальные подписки (`yt_core::local_subs`).
async fn rss_feed_for_channels(
    http: &reqwest::Client,
    channels: Vec<ChannelCard>,
    lang: Lang,
) -> Result<SubscriptionFeedData, DataError> {
    let channels_count = channels.len();
    if channels.is_empty() {
        return Ok(SubscriptionFeedData {
            channels_count: 0,
            videos: Vec::new(),
            offline_since: None,
        });
    }

    let queue = Arc::new(Mutex::new(
        channels
            .into_iter()
            .take(MAX_RSS_CHANNELS)
            .collect::<VecDeque<_>>(),
    ));
    let collected: Arc<Mutex<Vec<RssMergedItem>>> = Arc::new(Mutex::new(Vec::new()));
    let succeeded = Arc::new(AtomicUsize::new(0));
    let last_net_error: Arc<Mutex<Option<YtError>>> = Arc::new(Mutex::new(None));

    let worker_count = {
        let qlen = queue.lock().map(|q| q.len()).unwrap_or(0);
        MAX_RSS_CONCURRENCY.min(qlen).max(1)
    };
    let now_secs = now_unix() as i64;
    let strings = metro_ui::strings(lang);
    let locale = locale_for(lang);

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let queue = Arc::clone(&queue);
        let collected = Arc::clone(&collected);
        let succeeded = Arc::clone(&succeeded);
        let last_net_error = Arc::clone(&last_net_error);
        let client = InnerTubeClient::new(http.clone(), locale.clone());

        handles.push(tokio::spawn(async move {
            loop {
                let next_ch = {
                    let Ok(mut q) = queue.lock() else { break };
                    q.pop_front()
                };
                let Some(ch) = next_ch else { break };

                let rss_res =
                    tokio::time::timeout(RSS_CHANNEL_TIMEOUT, client.rss(&ch.channel.id)).await;

                match rss_res {
                    Ok(Ok(feed)) => {
                        succeeded.fetch_add(1, Ordering::Relaxed);
                        let channel_name = if !ch.channel.name.is_empty() {
                            ch.channel.name.clone()
                        } else {
                            feed.channel_title
                        };
                        let channel_ref = ChannelRef {
                            id: ch.channel.id.clone(),
                            name: channel_name,
                            avatar_url: ch.channel.avatar_url.clone(),
                        };
                        let mut batch = Vec::with_capacity(feed.entries.len());
                        for entry in feed.entries {
                            batch.push(rss_entry_to_merged(entry, &channel_ref, now_secs, strings));
                        }
                        if let Ok(mut out) = collected.lock() {
                            out.extend(batch);
                        }
                    }
                    Ok(Err(e)) => {
                        if matches!(e.kind, YtErrorKind::Network) {
                            if let Ok(mut slot) = last_net_error.lock() {
                                *slot = Some(e);
                            }
                        }
                    }
                    Err(_elapsed) => {
                        if let Ok(mut slot) = last_net_error.lock() {
                            slot.get_or_insert_with(|| {
                                YtError::new(YtErrorKind::Network, "rss request timed out")
                            });
                        }
                    }
                }
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    let ok_channels = succeeded.load(Ordering::Relaxed);
    if ok_channels == 0 {
        if let Some(err) = last_net_error.lock().ok().and_then(|mut g| g.take()) {
            return Err(DataError::from(err));
        }
    }

    let raw_items = collected
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    let videos = merge_rss_entries(raw_items, SUBSCRIPTION_FEED_LIMIT);
    platform::logging::info(&format!(
        "subscriptions_feed: channels={channels_count} rss_ok={ok_channels} videos={}",
        videos.len()
    ));

    Ok(SubscriptionFeedData {
        channels_count,
        videos,
        offline_since: None,
    })
}

#[derive(Debug, Clone)]
struct RssMergedItem {
    published_unix: i64,
    published_raw: String,
    card: VideoCard,
}

fn rss_entry_to_merged(
    entry: RssEntry,
    channel: &ChannelRef,
    now_secs: i64,
    s: &Strings,
) -> RssMergedItem {
    let ts = parse_rfc3339_unix(&entry.published).unwrap_or(0);
    let views_text = entry
        .views
        .map(|v| format_rss_views(v, s))
        .unwrap_or_default();
    let published_text = format_rss_published(ts, &entry.published, now_secs, s);
    RssMergedItem {
        published_unix: ts,
        published_raw: entry.published,
        card: VideoCard {
            id: entry.video_id,
            title: entry.title,
            channel: channel.clone(),
            duration_text: String::new(),
            views_text,
            published_text,
            is_live: false,
        },
    }
}

/// Сливает RSS-записи разных каналов по дате публикации (от новых к старым), убирает дубли по id и обрезает до `limit`.
fn merge_rss_entries(items: Vec<RssMergedItem>, limit: usize) -> Vec<VideoCard> {
    let mut by_id: HashMap<String, RssMergedItem> = HashMap::with_capacity(items.len());
    for item in items {
        if item.card.id.is_empty() {
            continue;
        }
        match by_id.get(&item.card.id) {
            Some(existing) if existing.published_unix >= item.published_unix => {}
            _ => {
                by_id.insert(item.card.id.clone(), item);
            }
        }
    }
    let mut merged: Vec<RssMergedItem> = by_id.into_values().collect();
    merged.sort_by(|a, b| {
        b.published_unix
            .cmp(&a.published_unix)
            .then_with(|| b.published_raw.cmp(&a.published_raw))
            .then_with(|| a.card.id.cmp(&b.card.id))
    });
    merged.truncate(limit);
    merged.into_iter().map(|i| i.card).collect()
}

/// Разбор RFC 3339 / ISO 8601 (`2026-12-15T18:30:05+00:00` или `Z`) в Unix-секунды UTC без сторонних крейтов.
fn parse_rfc3339_unix(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    // Пропускаем необязательные дробные секунды `.123456`.
    let mut tz_part = &s[19..];
    if let Some(rest) = tz_part.strip_prefix('.') {
        let digits = rest.bytes().take_while(|c| c.is_ascii_digit()).count();
        tz_part = &rest[digits..];
    }

    let tz_offset_secs: i64 = if tz_part.eq_ignore_ascii_case("Z") {
        0
    } else if tz_part.len() >= 6 && (tz_part.starts_with('+') || tz_part.starts_with('-')) {
        let sign: i64 = if tz_part.starts_with('+') { 1 } else { -1 };
        if tz_part.as_bytes()[3] != b':' {
            return None;
        }
        let tz_h: i64 = tz_part[1..3].parse().ok()?;
        let tz_m: i64 = tz_part[4..6].parse().ok()?;
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset_secs)
}

/// Алгоритм Ховарда Хиннанта: григорианская дата -> число дней от 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn format_rss_views(views: u64, s: &Strings) -> String {
    if views == 0 {
        return String::new();
    }
    if views >= 1_000_000 {
        let m = views as f64 / 1_000_000.0;
        if m >= 10.0 {
            format!("{:.0} {} {}", m, s.count_million, s.views_suffix)
        } else {
            format!("{:.1} {} {}", m, s.count_million, s.views_suffix)
        }
    } else if views >= 1_000 {
        let k = views as f64 / 1_000.0;
        if k >= 10.0 {
            format!("{:.0} {} {}", k, s.count_thousand, s.views_suffix)
        } else {
            format!("{:.1} {} {}", k, s.count_thousand, s.views_suffix)
        }
    } else {
        format!("{views} {}", s.views_suffix)
    }
}

fn format_rss_published(published_unix: i64, raw: &str, now_secs: i64, s: &Strings) -> String {
    if published_unix > 0 && now_secs >= published_unix {
        let diff = now_secs - published_unix;
        if diff < 60 {
            return s.time_just_now.to_string();
        }
        if diff < 3600 {
            return format!("{} {}", diff / 60, s.time_min_ago);
        }
        if diff < 86_400 {
            return format!("{} {}", diff / 3600, s.time_hour_ago);
        }
        if diff < 30 * 86_400 {
            return format!("{} {}", diff / 86_400, s.time_day_ago);
        }
    }
    // Для более старых видео показываем дату `DD.MM.YYYY` из `YYYY-MM-DD…`.
    if raw.len() >= 10 && raw.as_bytes()[4] == b'-' && raw.as_bytes()[7] == b'-' {
        return format!("{}.{}.{}", &raw[8..10], &raw[5..7], &raw[0..4]);
    }
    String::new()
}

/// Учёт успехов/сбоев движка: после 3 сбоев подряд — откат на предыдущий yt-dlp (D-020).
fn note_engine_result(ex: &Extractor, result: &Result<DataResult, ExtractError>) {
    let layout = engine_layout();
    let rolled_back = match result {
        Ok(_) => layout.report_extraction(true),
        Err(e) if e.suggests_engine_update() => layout.report_extraction(false),
        Err(_) => false,
    };
    if rolled_back {
        platform::logging::warn(&format!(
            "engine: rolled back to {}",
            layout.active().version
        ));
        ex.set_config(current_extractor_config());
    }
}

/// Достать ответ из сообщения, если он наш и не устарел.
/// Чужие сообщения и ответы на старые номера возвращают `None` (устаревшие просто отбрасываются).
pub fn take_reply(msg: &AppMessage, ticket: u64) -> Option<Result<DataResult, DataError>> {
    let r = msg.downcast_ref::<DataReply>()?;
    (r.ticket == ticket).then(|| r.result.clone())
}

/// Сбросить кэш потоков видео (например, после ошибки 403 у ссылки).
pub fn invalidate_streams(video_id: &str) {
    extractor().invalidate(video_id);
}

/// Раз в сутки (или `force`) проверить nightly yt-dlp в фоне. Повторные вызовы без `force` ничего не делают.
pub fn maybe_update_engine(ctx: &PageContext<'_>, force: bool) {
    if !force && UPDATE_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let layout = engine_layout();
    if !layout.update_due(force) {
        return;
    }
    let http = ctx.http_client().clone();
    let work = platform::paths::tmp_dir();
    ctx.spawn(async move {
        let result = layout
            .check_and_update(&http, force, move |exe| {
                updater::self_test_version(exe, &work, Duration::from_secs(90))
            })
            .await;
        match &result {
            Ok(outcome) => {
                platform::logging::info(&format!("engine update: {outcome:?}"));
                if matches!(outcome, updater::UpdateOutcome::Updated { .. }) {
                    extractor().set_config(current_extractor_config());
                }
            }
            Err(e) => platform::logging::warn(&format!("engine update failed: {e}")),
        }
        AppMessage::custom(EngineUpdateReply { result })
    });
}

/// Вторая строка плитки: «1,2 млн просмотров · 3 года назад» (у трансляций — метка эфира).
pub fn meta_line(v: &VideoCard, live_badge: &str) -> String {
    if v.is_live {
        return [live_badge, v.views_text.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ");
    }
    [v.views_text.as_str(), v.published_text.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Модель `yt-core` → данные плитки `metro-ui` (подставляет кэшированное название DeArrow, если включено).
pub fn video_tile(v: &VideoCard, live_badge: &str) -> VideoTileData {
    VideoTileData {
        id: v.id.clone(),
        title: dearrow_display_title(&v.id, &v.title),
        channel: v.channel.name.clone(),
        meta_line: meta_line(v, live_badge),
        duration: v.duration_text.clone(),
        thumbnail_url: v.thumbnail_url(),
        progress: None,
    }
}

/// Запись локальной истории → плитка с полоской прогресса (`entry.progress()`).
pub fn history_tile(entry: &yt_core::history::HistoryEntry, live_badge: &str) -> VideoTileData {
    video_tile(&entry.to_card(), live_badge).with_progress(entry.progress())
}

/// Только видео из ленты (плейлисты и каналы в Фазе 1 показываем отдельными строками или пропускаем).
pub fn video_tiles(items: &[Item], live_badge: &str) -> Vec<VideoTileData> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Video(v) => Some(video_tile(v, live_badge)),
            _ => None,
        })
        .collect()
}

/// Итог проверки / загрузки обновления клиента.
#[derive(Debug, Clone)]
pub enum AppUpdateReply {
    /// Новее нет.
    UpToDate,
    /// Найдена и уже скачана/распакована версия — можно предлагать «Перезапустить».
    Ready(updater::app_update::ReleaseInfo),
    /// Ошибка (только для лога; страницы молчат; для ручной проверки в настройках `"read_only"` означает папку только для чтения).
    Failed(String),
}

/// Итог установки обновления и перезапуска (`app_update::apply_and_relaunch` в фоне).
#[derive(Debug, Clone)]
pub struct AppUpdateApplyReply(pub Result<String, String>);

static APP_UPDATE_STARTED: AtomicBool = AtomicBool::new(false);
static APP_UPDATE_LAST_CHECK: AtomicU64 = AtomicU64::new(0);
static READY_APP_UPDATE: OnceLock<Mutex<Option<updater::app_update::ReleaseInfo>>> =
    OnceLock::new();

fn ready_app_update_slot() -> MutexGuard<'static, Option<updater::app_update::ReleaseInfo>> {
    READY_APP_UPDATE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// Уже подготовленное обновление клиента текущей сессии (без дискового I/O на UI-потоке).
pub fn ready_app_update() -> Option<updater::app_update::ReleaseInfo> {
    ready_app_update_slot().clone()
}

fn release_from_staged(
    up: &updater::app_update::AppUpdater,
    current: &str,
) -> Option<updater::app_update::ReleaseInfo> {
    let staged = up.staged()?;
    if !updater::version_newer(&staged.version, current) {
        return None;
    }
    Some(updater::app_update::ReleaseInfo {
        tag: format!("v{}", staged.version),
        version: staged.version,
        prerelease: false,
        zip_name: String::new(),
        zip_url: String::new(),
        sums_url: String::new(),
        notes: crate::app_update::load_staged_notes(up),
    })
}

/// Установить подготовленное обновление и запустить новую версию на фоновом потоке (UI не блокируется).
pub fn apply_app_update_async(ctx: &PageContext<'_>) {
    ctx.spawn_blocking(|| {
        let res = crate::app_update::apply_and_relaunch();
        if let Err(e) = &res {
            platform::logging::warn(&format!("app update apply failed: {e}"));
        }
        AppMessage::custom(AppUpdateApplyReply(res))
    });
}

/// Раз в сутки (или `force`) проверить релизы GitHub и подготовить обновление в фоне.
/// Ответ — `AppMessage::Custom(AppUpdateReply)`.
pub fn maybe_check_app_update(ctx: &PageContext<'_>, force: bool) {
    if !force {
        if !settings().auto_update || APP_UPDATE_STARTED.swap(true, Ordering::Relaxed) {
            return;
        }
        let last = APP_UPDATE_LAST_CHECK.load(Ordering::Relaxed);
        if now_unix().saturating_sub(last) < 24 * 3600 && last != 0 {
            return;
        }
    }
    APP_UPDATE_LAST_CHECK.store(now_unix(), Ordering::Relaxed);
    let http = ctx.http_client().clone();
    let channel = crate::app_update::channel();
    let current = env!("YUTATE_VERSION").to_string();
    let sender = ctx.message_sender();
    ctx.tokio_handle().spawn(async move {
        let Some(up) = crate::app_update::updater() else {
            if force {
                let _ = sender.send(AppMessage::custom(AppUpdateReply::Failed(
                    "no_exe_dir".into(),
                )));
            }
            return;
        };
        let install_dir = up.install_dir.clone();
        let work_dir = up.work_dir.clone();
        let writable = tokio::task::spawn_blocking(move || {
            updater::app_update::AppUpdater::new(install_dir, work_dir).install_dir_writable()
        })
        .await
        .unwrap_or(false);
        if !writable {
            platform::logging::info("app update: program folder is read-only, skipping");
            if force {
                let _ = sender.send(AppMessage::custom(AppUpdateReply::Failed(
                    "read_only".into(),
                )));
            }
            return;
        }

        let reply = match updater::app_update::check_latest(&http, &current, channel).await {
            Ok(None) => match release_from_staged(&up, &current) {
                Some(rel) => AppUpdateReply::Ready(rel),
                None => AppUpdateReply::UpToDate,
            },
            Ok(Some(rel)) => {
                if up.staged().map(|s| s.version) == Some(rel.version.clone()) {
                    crate::app_update::save_staged_notes(&up, &rel.notes);
                    AppUpdateReply::Ready(rel)
                } else {
                    match up.download_and_stage(&http, &rel).await {
                        Ok(_) => {
                            crate::app_update::save_staged_notes(&up, &rel.notes);
                            AppUpdateReply::Ready(rel)
                        }
                        Err(e) => AppUpdateReply::Failed(e),
                    }
                }
            }
            Err(e) => match release_from_staged(&up, &current) {
                Some(rel) => AppUpdateReply::Ready(rel),
                None => AppUpdateReply::Failed(e),
            },
        };
        match &reply {
            AppUpdateReply::Ready(r) => {
                *ready_app_update_slot() = Some(r.clone());
                platform::logging::info(&format!("app update: {} ready", r.version));
            }
            AppUpdateReply::Failed(e) => platform::logging::warn(&format!("app update: {e}")),
            AppUpdateReply::UpToDate => {
                platform::logging::info("app update: up to date");
            }
        }
        let _ = sender.send(AppMessage::custom(reply));
    });
}

static LOCAL_SUBS: OnceLock<Mutex<yt_core::local_subs::LocalSubs>> = OnceLock::new();

/// Подписки без входа (`<папка exe>\data\subscriptions.json`), читаются при первом обращении.
pub fn local_subs() -> MutexGuard<'static, yt_core::local_subs::LocalSubs> {
    LOCAL_SUBS
        .get_or_init(|| {
            Mutex::new(yt_core::local_subs::LocalSubs::load(
                crate::cli_tools::local_data_dir().join("subscriptions.json"),
            ))
        })
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// Последние загруженные дорожки субтитров (ключ — ссылка): повторное открытие видео
/// или переключение языков туда-обратно не дёргает YouTube (автоперевод быстро упирается в 429).
type CaptionsCache = VecDeque<(String, Vec<yt_core::captions::Cue>)>;
static CAPTIONS_CACHE: OnceLock<Mutex<CaptionsCache>> = OnceLock::new();
const CAPTIONS_CACHE_LEN: usize = 8;

fn captions_cache() -> MutexGuard<'static, CaptionsCache> {
    CAPTIONS_CACHE
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn cached_captions(url: &str) -> Option<Vec<yt_core::captions::Cue>> {
    captions_cache()
        .iter()
        .find(|(u, _)| u == url)
        .map(|(_, c)| c.clone())
}

fn store_captions(url: &str, cues: &[yt_core::captions::Cue]) {
    let mut cache = captions_cache();
    cache.retain(|(u, _)| u != url);
    cache.push_back((url.to_string(), cues.to_vec()));
    while cache.len() > CAPTIONS_CACHE_LEN {
        cache.pop_front();
    }
}

fn subs_feed_cache_path() -> std::path::PathBuf {
    platform::paths::temp_root()
        .join("cache")
        .join("subs_feed.json")
}

/// Сохранить ленту подписок на случай, если в следующий раз не будет сети.
fn remember_feed(feed: &SubscriptionFeedData) {
    if feed.videos.is_empty() || feed.offline_since.is_some() {
        return;
    }
    let saved = yt_core::offline::SavedFeed {
        channels_count: feed.channels_count,
        videos: feed.videos.clone(),
        saved_at: yt_core::auth::now_unix(),
    };
    if let Err(e) = yt_core::offline::save_feed(&subs_feed_cache_path(), &saved) {
        platform::logging::warn(&format!("subs feed cache save failed: {e}"));
    }
}

/// Нет сети — отдать сохранённую ленту (с пометкой), иначе исходную ошибку.
fn offline_feed_or(err: DataError) -> Result<SubscriptionFeedData, DataError> {
    if err.l10n_key == "error_network" {
        if let Some(saved) = yt_core::offline::load_feed(&subs_feed_cache_path()) {
            if !saved.videos.is_empty() {
                platform::logging::info(&format!(
                    "subscriptions_feed offline: showing saved feed videos={} saved_at={}",
                    saved.videos.len(),
                    saved.saved_at
                ));
                return Ok(SubscriptionFeedData {
                    channels_count: saved.channels_count,
                    videos: saved.videos,
                    offline_since: Some(saved.saved_at),
                });
            }
        }
    }
    Err(err)
}

/// Как выполнять действия с аккаунтом (лайк, подписка, «Смотреть позже»).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountMode {
    /// Не вошли: подписки только локальные, оценки и «Смотреть позже» недоступны.
    None,
    /// Вход через cookies браузера: всё доступно.
    Cookies,
    /// Вход через Google (OAuth): оценки и подписки, без «Смотреть позже».
    OAuth,
}

pub fn account_mode() -> AccountMode {
    if account::cookie_jar().is_some() {
        AccountMode::Cookies
    } else if oauth_signed_in() {
        AccountMode::OAuth
    } else {
        AccountMode::None
    }
}

/// Вход через Google (OAuth) есть и действует.
pub fn oauth_signed_in() -> bool {
    account::session().is_some_and(|s| s.is_signed_in())
}

/// Подписки аккаунта плюс локальные (без повторов): лента и «Все подписки» показывают обе.
pub fn merge_local_channels(mut channels: Vec<ChannelCard>) -> Vec<ChannelCard> {
    let mut seen: HashSet<String> = channels.iter().map(|c| c.channel.id.clone()).collect();
    for c in local_subs().cards() {
        if seen.insert(c.channel.id.clone()) {
            channels.push(c);
        }
    }
    channels
}

/// Локальная подписка на канал / отписка: сохранить в фоне и сбросить кэш ленты подписок.
/// Возвращает новое состояние «подписан».
pub fn toggle_local_subscription(ctx: &PageContext<'_>, channel: &yt_core::ChannelRef) -> bool {
    let now = {
        let mut subs = local_subs();
        if subs.contains(&channel.id) {
            subs.unsubscribe(&channel.id);
        } else {
            subs.subscribe(channel, yt_core::auth::now_unix());
        }
        subs.contains(&channel.id)
    };
    invalidate_subscription_feed_cache();
    save_local_subs_async(ctx);
    platform::logging::info(&format!(
        "local subscription: channel={} subscribed={now}",
        channel.id
    ));
    now
}

/// Сохранить локальные подписки в фоне (после «Подписаться» / «Отписаться» / импорта).
pub fn save_local_subs_async(ctx: &PageContext<'_>) {
    ctx.spawn_blocking(|| {
        let res = local_subs().save().map_err(|e| e.to_string());
        if let Err(e) = &res {
            platform::logging::warn(&format!("local subscriptions save failed: {e}"));
        }
        AppMessage::custom(LocalSubsSaved(res))
    });
}

/// Сообщение «локальные подписки записаны» (страницы могут игнорировать).
#[derive(Debug)]
pub struct LocalSubsSaved(pub Result<(), String>);

#[cfg(test)]
mod tests {
    use super::*;

    fn card(live: bool) -> VideoCard {
        VideoCard {
            id: "dQw4w9WgXcQ".into(),
            title: "t".into(),
            views_text: "1 млн просмотров".into(),
            published_text: "3 года назад".into(),
            duration_text: if live { String::new() } else { "3:33".into() },
            is_live: live,
            ..Default::default()
        }
    }

    #[test]
    fn meta_line_joins_views_and_date() {
        assert_eq!(
            meta_line(&card(false), "LIVE"),
            "1 млн просмотров · 3 года назад"
        );
        assert_eq!(meta_line(&card(true), "LIVE"), "LIVE · 1 млн просмотров");
    }

    #[test]
    fn tile_uses_jpeg_thumb() {
        let t = video_tile(&card(false), "LIVE");
        assert!(t.thumbnail_url.ends_with("/vi/dQw4w9WgXcQ/mqdefault.jpg"));
        assert_eq!(t.duration, "3:33");
        assert_eq!(t.progress, None);
    }

    #[test]
    fn history_tile_carries_progress_bar_fraction() {
        let entry = yt_core::history::HistoryEntry {
            id: "dQw4w9WgXcQ".into(),
            title: "Rick".into(),
            channel_id: "UC1".into(),
            channel_name: "Channel".into(),
            duration_text: "3:33".into(),
            watched_at: 100,
            position_secs: 60.0,
            duration_secs: 200.0,
        };
        let t = history_tile(&entry, "LIVE");
        assert!((t.progress.unwrap() - 0.3).abs() < 1e-5);
        assert!(t.thumbnail_url.ends_with("/vi/dQw4w9WgXcQ/mqdefault.jpg"));
    }

    #[test]
    fn locale_follows_ui_language() {
        assert_eq!(locale_for(Lang::Uk).hl, "uk");
        assert_eq!(locale_for(Lang::En).hl, "en");
    }

    #[test]
    fn stale_replies_are_dropped() {
        let msg = AppMessage::custom(DataReply {
            ticket: 5,
            result: Ok(DataResult::Suggestions(vec!["a".into()])),
        });
        assert!(take_reply(&msg, 4).is_none());
        assert!(take_reply(&msg, 5).is_some());
    }

    #[test]
    fn parses_rfc3339_timestamps_with_timezones() {
        assert_eq!(parse_rfc3339_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_unix("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(
            parse_rfc3339_unix("2026-12-16T12:00:00+02:00"),
            parse_rfc3339_unix("2026-12-16T10:00:00Z")
        );
        assert_eq!(
            parse_rfc3339_unix("2026-12-16T05:00:00-05:00"),
            parse_rfc3339_unix("2026-12-16T10:00:00.500Z")
        );
        assert_eq!(parse_rfc3339_unix("not-a-date"), None);
    }

    #[test]
    fn merges_rss_entries_sorted_deduped_and_capped_at_60() {
        let s = metro_ui::strings(Lang::Ru);
        let ch = ChannelRef {
            id: "UC1".into(),
            name: "Channel".into(),
            avatar_url: None,
        };
        let mut items = Vec::new();
        for i in 0..80u32 {
            let day = (i % 28) + 1;
            let hour = (i / 28) % 24;
            let raw = format!("2026-12-{day:02}T{hour:02}:00:00+00:00");
            items.push(rss_entry_to_merged(
                RssEntry {
                    video_id: format!("vid_{i:03}"),
                    title: format!("Video {i}"),
                    published: raw,
                    thumbnail_url: String::new(),
                    views: Some(1500),
                    likes: None,
                },
                &ch,
                parse_rfc3339_unix("2026-12-29T00:00:00Z").unwrap(),
                s,
            ));
        }
        // Добавляем дубль с более свежей датой.
        items.push(rss_entry_to_merged(
            RssEntry {
                video_id: "vid_000".into(),
                title: "Video 0 newer".into(),
                published: "2026-12-30T10:00:00Z".into(),
                thumbnail_url: String::new(),
                views: Some(2_500_000),
                likes: None,
            },
            &ch,
            parse_rfc3339_unix("2026-12-30T11:00:00Z").unwrap(),
            s,
        ));

        let merged = merge_rss_entries(items, SUBSCRIPTION_FEED_LIMIT);
        assert_eq!(merged.len(), 60);
        assert_eq!(merged[0].id, "vid_000");
        assert_eq!(merged[0].title, "Video 0 newer");
        assert!(merged[0].views_text.contains(s.count_million));
        assert!(merged[0].published_text.contains(s.time_hour_ago));
        // Дубли не должны попадать повторно.
        assert_eq!(merged.iter().filter(|v| v.id == "vid_000").count(), 1);
    }

    #[test]
    fn auth_error_maps_needs_relogin_flag() {
        let e = DataError::from(AuthError::NeedsRelogin);
        assert!(e.needs_relogin);
        assert_eq!(e.l10n_key, "error_auth_relogin");

        let q = DataError::from(AuthError::QuotaExceeded);
        assert!(!q.needs_relogin);
        assert_eq!(q.l10n_key, "error_quota_exceeded");
    }

    #[test]
    fn cookie_http_401_and_403_map_to_needs_relogin() {
        let e401 = map_cookie_yt_err(YtError::new(YtErrorKind::Http(401), "browse HTTP 401"));
        assert!(e401.needs_relogin);
        assert_eq!(e401.l10n_key, "error_cookies_relogin");

        let e403 = map_cookie_yt_err(YtError::new(YtErrorKind::Http(403), "browse HTTP 403"));
        assert!(e403.needs_relogin);
        assert_eq!(e403.l10n_key, "error_cookies_relogin");

        let e500 = map_cookie_yt_err(YtError::new(YtErrorKind::Http(500), "browse HTTP 500"));
        assert!(!e500.needs_relogin);
        assert_eq!(e500.l10n_key, "error_youtube_failed");
    }

    #[test]
    fn dearrow_cache_dedups_and_enforces_limit() {
        let mut cache = DeArrowCache::default();
        assert!(cache.begin_fetch("vidA"));
        assert!(!cache.begin_fetch("vidA")); // уже в полёте
        cache.finish_fetch("vidA", Some(Some("Clean Title".into())));
        assert!(!cache.begin_fetch("vidA")); // уже в кэше
        assert_eq!(cache.get("vidA"), Some(Some("Clean Title".into())));

        // При переполнении вытесняются самые старые записи.
        for i in 0..(MAX_DEARROW_CACHE_ENTRIES + 10) {
            cache.insert(format!("v{i}"), None);
        }
        assert_eq!(cache.entries.len(), MAX_DEARROW_CACHE_ENTRIES);
        assert_eq!(cache.get("vidA"), None);
    }
}
