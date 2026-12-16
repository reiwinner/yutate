//! Сервисы данных для страниц (1.A3, 1.B3): InnerTube, извлечение потоков yt-dlp, обновление движка.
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

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use metro_ui::widgets::VideoTileData;
use metro_ui::{AppMessage, Lang, PageContext};
use yt_core::extract::{CodecCaps, ExtractError, Extracted, Extractor};
use yt_core::history::History;
use yt_core::{
    ChannelPage, ChannelTab, InnerTubeClient, Item, Locale, Page, PlaylistPage, VideoCard,
    VideoDetails, YtError,
};

use crate::cli_tools::{default_extractor_config, engine_layout};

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
}

/// Ошибка для интерфейса: текст берётся из `ctx.strings().error_text(l10n_key)`.
#[derive(Debug, Clone)]
pub struct DataError {
    pub l10n_key: &'static str,
    /// Только для лога.
    pub detail: String,
    /// Показать кнопку «Обновить движок» (ошибка похожа на устаревший yt-dlp).
    pub engine_update_suggested: bool,
}

impl From<YtError> for DataError {
    fn from(e: YtError) -> Self {
        Self {
            l10n_key: e.l10n_key(),
            detail: format!("{:?}: {}", e.kind, e.detail),
            engine_update_suggested: false,
        }
    }
}

impl From<ExtractError> for DataError {
    fn from(e: ExtractError) -> Self {
        Self {
            l10n_key: e.l10n_key(),
            engine_update_suggested: e.suggests_engine_update(),
            detail: format!("{:?}: {}", e.kind, e.detail),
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

/// Сообщение «история записана на диск» (страницы могут игнорировать).
#[derive(Debug)]
pub struct HistorySaved(pub Result<(), String>);

/// Локальная история (`%LOCALAPPDATA%\Yutate\history.json`), читается при первом обращении.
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
    match req {
        DataRequest::Streams(id) => {
            let ex = extractor();
            ctx.spawn_blocking(move || {
                let result = ex.extract(&id).map(|r| DataResult::Streams(Box::new(r)));
                note_engine_result(&ex, &result);
                AppMessage::custom(DataReply {
                    ticket,
                    result: result.map_err(DataError::from),
                })
            });
            ticket
        }
        DataRequest::StreamsFull(id) => {
            let ex = extractor();
            ctx.spawn_blocking(move || {
                let result = ex
                    .extract_full(&id)
                    .map(|r| DataResult::Streams(Box::new(r)));
                note_engine_result(&ex, &result);
                AppMessage::custom(DataReply {
                    ticket,
                    result: result.map_err(DataError::from),
                })
            });
            ticket
        }
        other => {
            let client = InnerTubeClient::new(ctx.http_client().clone(), locale_for(ctx.lang()));
            ctx.spawn(async move {
                let result = run(&client, other).await.map_err(DataError::from);
                AppMessage::custom(DataReply { ticket, result })
            });
            ticket
        }
    }
}

async fn run(c: &InnerTubeClient, req: DataRequest) -> Result<DataResult, YtError> {
    Ok(match req {
        DataRequest::Search(q) => DataResult::Feed(c.search(&q).await?),
        DataRequest::Suggest(q) => DataResult::Suggestions(c.suggest(&q).await?),
        DataRequest::Video(id) => DataResult::Video(Box::new(c.video(&id).await?)),
        DataRequest::Channel(id, tab) => DataResult::Channel(Box::new(c.channel(&id, tab).await?)),
        DataRequest::Playlist(id) => DataResult::Playlist(Box::new(c.playlist(&id).await?)),
        DataRequest::More(token) => DataResult::Feed(c.continuation(&token).await?),
        DataRequest::Streams(_) | DataRequest::StreamsFull(_) => {
            unreachable!("Streams обрабатывается в request()")
        }
    })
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
    let work = crate::cli_tools::local_data_dir().join("tmp");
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

/// Модель `yt-core` → данные плитки `metro-ui`.
pub fn video_tile(v: &VideoCard, live_badge: &str) -> VideoTileData {
    VideoTileData {
        id: v.id.clone(),
        title: v.title.clone(),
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
}
