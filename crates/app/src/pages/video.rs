//! Страница видео Yutate (задача 1.A3):
//! - слева: плеер 16:9 (`media::Player` на общем D3D11-устройстве через `VideoSurfaceHost`),
//!   под ним название, просмотры/дата, кнопка канала (→ `ChannelPage`) и раскрываемое описание;
//! - справа: колонка «Далее» (похожие видео из `DataRequest::Video`, `VerticalList` + `draw_compact_video_row`),
//!   при раскрытии описания — прокручиваемая панель полного описания без перекрытия видео;
//! - HUD поверх видео на базе `metro_ui::widgets::hud_logic` (`SeekBar`, `TapDetector`, `AutoHide`,
//!   `key_command`, `format_position`, `clamp_seek`): Play/Pause, дорожка перемотки ≥ 40 px с буфером,
//!   двойной тап по краям ±10 с, кнопка качества с кодеком и всплывающее меню, полный экран, автоскрытие 3 с;
//! - локальная история (`services::record_view` раз в ~10 с и при уходе) и продолжение с сохранённой
//!   позиции, если до конца ролика осталось больше 30 с;
//! - состояния загрузки («Готовлю видео…» + `ProgressRing`) и ошибки с одной кнопкой
//!   («Повторить» или «Обновить видеодвижок» → `services::maybe_update_engine(ctx, true)`).
//!
//! Без `unsafe`; UI-поток не блокируется никогда.

use std::sync::Arc;
use std::time::Instant;

use media::{
    BufferStatus, PlaybackMode, Player, PlayerErrorKind, PlayerEvent, PlayerState, QualityChoice,
};
use metro_ui::widgets::hud_logic::{
    clamp_seek, format_position, format_time, key_command, AutoHide, HudCommand, SeekBar,
    TapDetector,
};
use metro_ui::widgets::{
    draw_compact_video_row, Button, ButtonStyle, ListEvent, ProgressRing, VerticalList,
    VideoTileData,
};
use metro_ui::{
    AppMessage, Color, ImageKey, InputEvent, Key, Page, PageContext, Point, PointerButton,
    PointerKind, Rect, RenderContext, Size, TextAlign, TextStyle,
};
use yt_core::extract::{PlayableStreams, QualityOption};
use yt_core::extras::ryd::{self, Votes};
use yt_core::extras::sponsorblock::{Category, Segment, SkipAction, SkipMode, SkipTracker};
use yt_core::settings::Settings;
use yt_core::thumbs::{video_thumb, ThumbSize};
use yt_core::{Item, VideoCard, VideoDetails};

use crate::pages::dearrow_ui;
use crate::pages::settings::{rgb_u32_to_color, SettingsPage};
use crate::pages::{page_left_margin, ChannelPage, LiveSelftest, SelftestMode, SelftestStep};
use crate::services::{
    self, AccountMode, BrandingReady, DataRequest, DataResult, EngineUpdateReply,
};
use yt_core::dataapi::Rating;

/// Периодический таймер опроса плеера, `TapDetector`, `AutoHide` и сохранения истории (100 мс).
const HUD_TICK_TIMER_ID: u32 = 301;
/// Таймер драйвера автотестов (250 мс).
const SELFTEST_TIMER_ID: u32 = 205;
/// Интервал периодического сохранения позиции в историю (10 с).
const HISTORY_SAVE_INTERVAL_MS: u64 = 10_000;
/// Порог до конца видео (30 с): если осталось больше — продолжаем с сохранённой позиции.
pub const RESUME_END_MARGIN_SECS: f64 = 30.0;
/// Минимальная позиция для продолжения из истории (чтобы не дёргать seek на первой секунде).
pub const RESUME_MIN_POS_SECS: f64 = 1.0;
/// Длительность показа значка перемотки «±10 с» на экране (мс).
const SEEK_FEEDBACK_DURATION_MS: u64 = 900;
/// Длительность показа тоста автопропуска SponsorBlock с кнопкой «Вернуть» (5 с, карточка 5.1).
const SB_UNDO_TOAST_DURATION_MS: u64 = 5_000;
/// Порог долгого нажатия на заголовок видео для показа исходного названия DeArrow (мс).
const TITLE_LONG_PRESS_MS: u128 = 550;
/// Качество по умолчанию на Windows 8.1 / Atom (D-008: 720p H.264).
const DEFAULT_MAX_HEIGHT: u32 = 720;

/// Маркер пробуждения UI-потока от фоновых потоков Media Foundation / tokio внутри `media::Player`.
struct PlayerWakeup;

/// Вычисляет стартовую позицию при повторном входе в видео из истории:
/// продолжает с `saved_pos`, если до конца видео (`duration_secs`) осталось больше 30 с.
pub fn compute_resume_position(saved_pos: f64, duration_secs: f64) -> f64 {
    if !saved_pos.is_finite()
        || !duration_secs.is_finite()
        || saved_pos < RESUME_MIN_POS_SECS
        || duration_secs <= RESUME_END_MARGIN_SECS
    {
        return 0.0;
    }
    if duration_secs - saved_pos > RESUME_END_MARGIN_SECS {
        saved_pos.clamp(0.0, (duration_secs - 1.0).max(0.0))
    } else {
        0.0
    }
}

/// Переводит `metro_ui::Key` в имя клавиши для `metro_ui::widgets::hud_logic::key_command`.
pub fn key_to_hud_str(key: Key) -> Option<&'static str> {
    match key {
        Key::Space => Some(" "),
        Key::Left => Some("Left"),
        Key::Right => Some("Right"),
        Key::Escape => Some("Escape"),
        Key::F11 => Some("F11"),
        Key::AlphaNum('K') => Some("K"),
        Key::AlphaNum('J') => Some("J"),
        Key::AlphaNum('L') => Some("L"),
        Key::AlphaNum('F') => Some("F"),
        _ => None,
    }
}

/// Код языка интерфейса для выбора дорожек субтитров.
fn ui_lang_code(lang: metro_ui::Lang) -> &'static str {
    match lang {
        metro_ui::Lang::Ru => "ru",
        metro_ui::Lang::En => "en",
        metro_ui::Lang::Uk => "uk",
    }
}

/// Самоназвание языка для меню субтитров (иначе — английское имя от yt-dlp).
fn caption_lang_name(track: &yt_core::captions::CaptionTrack) -> String {
    let base = track.lang.split(['-', '_']).next().unwrap_or("");
    let native = match base {
        "ru" => "Русский",
        "en" => "English",
        "uk" => "Українська",
        "be" => "Беларуская",
        "kk" => "Қазақ",
        "de" => "Deutsch",
        "fr" => "Français",
        "es" => "Español",
        "it" => "Italiano",
        "pt" => "Português",
        "pl" => "Polski",
        "cs" => "Čeština",
        "tr" => "Türkçe",
        "nl" => "Nederlands",
        "ja" => "日本語",
        "ko" => "한국어",
        "zh" => "中文",
        _ => "",
    };
    if native.is_empty() {
        track.name.clone()
    } else {
        native.to_string()
    }
}

/// Громкость в движок: квадрат положения ползунка (на слух ровнее, чем линейно).
fn volume_to_engine(pos: f32) -> f64 {
    let p = f64::from(pos.clamp(0.0, 1.0));
    p * p
}

/// Треугольник «►» вертикальными линиями (у `RenderContext` нет заливки многоугольников,
/// а глиф `►` в Segoe UI на 8.1 мелкий).
fn draw_play_triangle(ctx: &mut RenderContext<'_>, c: Point, size: f32, color: Color) {
    let x0 = c.x - size * 0.42;
    let x1 = c.x + size * 0.58;
    let half = size * 0.55;
    let steps = ((x1 - x0) * 2.0).ceil().max(4.0) as i32;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = x0 + (x1 - x0) * t;
        let h = half * (1.0 - t);
        ctx.draw_line(Point::new(x, c.y - h), Point::new(x, c.y + h), color, 1.0);
    }
}

/// Значок динамика: корпус, раструб и «волны» по уровню; при нуле — крестик.
fn draw_speaker_icon(ctx: &mut RenderContext<'_>, c: Point, level: f32, color: Color) {
    let bx = c.x - 10.0;
    ctx.fill_rect(Rect::new(bx, c.y - 3.5, 4.0, 7.0), color);
    let (x0, x1) = (bx + 4.0, bx + 10.0);
    let steps = 12;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = x0 + (x1 - x0) * t;
        let h = 3.5 + 4.5 * t;
        ctx.draw_line(Point::new(x, c.y - h), Point::new(x, c.y + h), color, 1.0);
    }
    if level <= 0.001 {
        ctx.draw_line(
            Point::new(c.x + 3.0, c.y - 4.0),
            Point::new(c.x + 10.0, c.y + 4.0),
            color,
            1.8,
        );
        ctx.draw_line(
            Point::new(c.x + 3.0, c.y + 4.0),
            Point::new(c.x + 10.0, c.y - 4.0),
            color,
            1.8,
        );
        return;
    }
    ctx.push_clip(Rect::new(x1 + 1.0, c.y - 14.0, 16.0, 28.0));
    ctx.stroke_circle(Point::new(x1 - 2.0, c.y), 6.0, color, 1.6);
    if level > 0.5 {
        ctx.stroke_circle(Point::new(x1 - 2.0, c.y), 10.5, color, 1.6);
    }
    ctx.pop_clip();
}

/// Разбирает строку длительности YouTube («3:33», «12:04», «1:02:03») в секунды.
pub fn parse_duration_text(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<u32> = trimmed
        .split(':')
        .map(|p| p.trim().parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [m, s] => Some(m.saturating_mul(60).saturating_add(*s)),
        [h, m, s] => Some(
            h.saturating_mul(3600)
                .saturating_add(m.saturating_mul(60))
                .saturating_add(*s),
        ),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VideoErrorState {
    l10n_key: &'static str,
    suggest_engine_update: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SeekFeedback {
    delta_secs: f64,
    until_ms: u64,
}

#[derive(Debug, Clone)]
struct SkipUndoToast {
    category: Category,
    uuid: String,
    undo_to_secs: f64,
    until_ms: u64,
}

/// Целевая позиция ручного пропуска отрезка (как в `SkipTracker`: у самого конца оставляем 0.3 с).
pub fn compute_skip_target(seg_end: f64, duration: f64) -> f64 {
    if duration > 0.0 && seg_end >= duration - 0.5 {
        (duration - 0.3).max(0.0)
    } else {
        seg_end.max(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HudHit {
    PlayPause,
    Volume,
    Captions,
    Quality,
    Fullscreen,
    FsBack,
}

pub struct VideoPage {
    card: VideoCard,
    details: Option<VideoDetails>,
    details_ticket: Option<u64>,
    details_loaded: bool,
    streams_ticket: Option<u64>,
    streams: Option<PlayableStreams>,

    // Плеер и состояние воспроизведения.
    player: Option<Player>,
    player_state: PlayerState,
    playback_mode: PlaybackMode,
    active_quality: Option<QualityOption>,
    available_qualities: Vec<QualityOption>,
    position_secs: f64,
    duration_secs: f64,
    buffer_status: BufferStatus,
    swapchain_attached: bool,
    first_frame_ready: bool,
    playback_ever_started: bool,
    active: bool,
    auto_reextract_attempted: bool,

    // Ошибки и обновление видеодвижка.
    error: Option<VideoErrorState>,
    updating_engine: bool,
    engine_update_done: bool,

    // История и продолжение просмотра.
    initial_history_entry: Option<(f64, f64)>,
    pending_resume_secs: Option<f64>,
    resume_from_history_pending: bool,
    recorded_initial_history: bool,
    last_history_save_ms: u64,

    // Логика HUD (из `metro_ui::widgets::hud_logic`).
    page_epoch: Instant,
    seek_bar: SeekBar,
    tap_detector: TapDetector,
    auto_hide: AutoHide,
    seek_feedback: Option<SeekFeedback>,
    seek_bar_hovered: bool,
    hovered_hud_btn: Option<HudHit>,
    pressed_hud_btn: Option<(HudHit, u32)>,
    video_press: Option<(u32, Point)>,
    last_mouse_pos: Option<Point>,

    // Меню качества.
    quality_menu_open: bool,
    /// Всплывающее меню показывает субтитры (иначе — качество).
    popup_captions: bool,
    cc_btn_rect: Rect,
    /// Дорожки субтитров для меню (`captions::tracks_for_ui`).
    caption_menu: Vec<yt_core::captions::CaptionTrack>,
    caption_active: Option<usize>,
    caption_cues: Vec<yt_core::captions::Cue>,
    caption_ticket: Option<u64>,
    /// Текст субтитров на экране сейчас: при смене — перерисовка (HUD скрыт — иначе кадр не обновится).
    caption_shown: Option<String>,
    /// Дорожку выбрал пользователь (а не сохранённый язык): только тогда сообщаем об ошибке загрузки.
    caption_user_choice: bool,
    captions_for_video: String,
    chapters: Vec<yt_core::captions::Chapter>,
    quality_popup_rect: Rect,
    quality_item_rects: Vec<Rect>,
    hovered_quality_idx: Option<usize>,
    pressed_quality_idx: Option<(usize, u32)>,

    // Виджеты страницы (метаданные, канал, описание, «Далее», загрузка, ошибка).
    open_channel_btn: Button,
    desc_toggle_btn: Button,
    comments_btn: Button,
    /// «Подписаться / Вы подписаны» (подписки без входа, `services::local_subs`).
    subscribe_btn: Button,
    str_subscribe: String,
    str_subscribed: String,

    // Действия аккаунта (вход через cookies или Google): оценка и «Смотреть позже».
    account_mode: AccountMode,
    like_btn: Button,
    dislike_btn: Button,
    watch_later_btn: Button,
    my_rating: Rating,
    in_watch_later: bool,
    rate_ticket: Option<(u64, Rating)>,
    my_rating_ticket: Option<u64>,
    watch_later_ticket: Option<(u64, bool)>,
    account_sub_ticket: Option<u64>,
    desc_close_btn: Button,
    error_action_btn: Button,
    replay_btn: Button,
    loading_ring: ProgressRing,
    buffering_ring: ProgressRing,
    related_cards: Vec<VideoCard>,
    related_list: VerticalList<VideoTileData>,

    // Раскрываемое описание с прокруткой.
    description_expanded: bool,
    desc_scroll_y: f32,
    desc_max_scroll_y: f32,
    desc_drag: Option<(u32, f32, f32)>,

    // Геометрия раскладки (в логических DIP страницы).
    size: Size,
    is_fullscreen: bool,
    video_rect: Rect,
    hud_bar_rect: Rect,
    play_btn_rect: Rect,
    volume_btn_rect: Rect,
    volume_slider_rect: Rect,
    /// Открыть сразу в режиме «только звук» (флаг `--audio-only` для проверки).
    start_audio_only: bool,
    /// Положение ползунка громкости 0..1 (сохраняется в настройках).
    volume: f32,
    /// Громкость до «Без звука» (кнопка динамика возвращает её).
    volume_before_mute: f32,
    /// Перетаскивание ползунка громкости: id указателя.
    volume_drag: Option<u32>,
    time_rect: Rect,
    quality_btn_rect: Rect,
    fullscreen_btn_rect: Rect,
    fs_top_bar_rect: Rect,
    fs_back_btn_rect: Rect,
    title_rect: Rect,
    full_video_badge_rect: Rect,
    meta_rect: Rect,
    votes_rect: Rect,
    desc_preview_rect: Rect,
    right_panel_rect: Rect,
    desc_panel_body_rect: Rect,

    // Дополнения сообщества (Фаза 5, 5.1): SponsorBlock, Return YouTube Dislike, DeArrow.
    extras_settings: Settings,
    sponsor_ticket: Option<u64>,
    sponsor_fetched: bool,
    skip_tracker: SkipTracker,
    skip_undo_toast: Option<SkipUndoToast>,
    sb_toast_rect: Rect,
    sb_undo_btn: Button,
    active_skip_button: Option<Segment>,
    sb_skip_btn: Button,
    sb_muted_player: bool,
    votes_ticket: Option<u64>,
    votes_fetched: bool,
    votes: Option<Votes>,
    branding_ticket: Option<u64>,
    branding_fetched: bool,
    dearrow_title: Option<String>,
    title_hovered: bool,
    title_press: Option<(u32, Instant)>,
    title_long_press_fired: bool,
    related_dearrow_last_range: std::ops::Range<usize>,

    // Локализованные подписи (обновляются в `on_enter`).
    lang: metro_ui::Lang,
    str_preparing: String,
    str_buffering: String,
    str_updating_engine: String,
    str_update_engine_btn: String,
    str_retry_btn: String,
    str_error_heading: String,
    str_quality_heading: String,
    str_quality_auto: String,
    str_progressive_suffix: String,
    str_related_heading: String,
    str_related_loading: String,
    str_related_empty: String,
    str_description_heading: String,
    str_desc_more: String,
    str_desc_less: String,
    str_seek_sec_suffix: String,
    str_live_badge: String,
    str_resumed_notice: String,

    // Автотесты (в обычном режиме `None`).
    selftest: Option<LiveSelftest>,
    selftest_stage_logged_tick: Option<u32>,
    selftest_logged_play: bool,
    selftest_logged_seek: bool,
    selftest_logged_qmenu: bool,
    selftest_logged_qswitch: bool,
    selftest_logged_fs: bool,
    selftest_second_seeked: bool,
    selftest_logged_second: bool,
    selftest_logged_resume: bool,
    selftest_seek_target: Option<f64>,
    selftest_switch_before_pos: Option<f64>,
    selftest_target_quality: Option<String>,
    selftest_leak_recorded: bool,
    selftest_extras_logged_load: bool,
    selftest_extras_autoskip_logged: bool,
    selftest_extras_undo_logged: bool,
    selftest_extras_btn_logged: bool,
    selftest_extras_target_auto: Option<Segment>,
    selftest_extras_target_btn: Option<Segment>,
}

impl VideoPage {
    pub fn new(s: &metro_ui::Strings, card: VideoCard, selftest: Option<LiveSelftest>) -> Self {
        let ch_label = if card.channel.name.is_empty() {
            s.channel_open_button.to_string()
        } else {
            format!("{}: {}", s.channel_open_button, card.channel.name)
        };
        let mut open_channel_btn = Button::new(ch_label, ButtonStyle::Accent);
        open_channel_btn.enabled = !card.channel.id.is_empty();

        let desc_toggle_btn = Button::new(s.video_description_more, ButtonStyle::Standard);
        let desc_close_btn = Button::new("✕", ButtonStyle::Subtle);
        let error_action_btn = Button::new(s.retry_button, ButtonStyle::Accent);
        let replay_btn = Button::new(s.video_replay_button, ButtonStyle::Accent);
        let sb_undo_btn = Button::new(s.sb_undo_button, ButtonStyle::Standard);
        let sb_skip_btn = Button::new(s.sb_skip_button_prefix, ButtonStyle::Accent);
        let extras_settings = services::settings().clone();
        let initial_dearrow = if extras_settings.dearrow_titles {
            services::cached_dearrow_title(&card.id).flatten()
        } else {
            None
        };

        Self {
            card,
            details: None,
            details_ticket: None,
            details_loaded: false,
            streams_ticket: None,
            streams: None,

            player: None,
            player_state: PlayerState::Idle,
            playback_mode: PlaybackMode::None,
            active_quality: None,
            available_qualities: Vec::new(),
            position_secs: 0.0,
            duration_secs: 0.0,
            buffer_status: BufferStatus::default(),
            swapchain_attached: false,
            first_frame_ready: false,
            playback_ever_started: false,
            active: false,
            auto_reextract_attempted: false,

            error: None,
            updating_engine: false,
            engine_update_done: false,

            initial_history_entry: None,
            pending_resume_secs: None,
            resume_from_history_pending: false,
            recorded_initial_history: false,
            last_history_save_ms: 0,

            page_epoch: Instant::now(),
            seek_bar: SeekBar::new(0.0, 100.0, 0.0),
            tap_detector: TapDetector::default(),
            auto_hide: AutoHide::default(),
            seek_feedback: None,
            seek_bar_hovered: false,
            hovered_hud_btn: None,
            pressed_hud_btn: None,
            video_press: None,
            last_mouse_pos: None,

            quality_menu_open: false,
            popup_captions: false,
            cc_btn_rect: Rect::default(),
            caption_menu: Vec::new(),
            caption_active: None,
            caption_cues: Vec::new(),
            caption_ticket: None,
            caption_shown: None,
            caption_user_choice: false,
            captions_for_video: String::new(),
            chapters: Vec::new(),
            quality_popup_rect: Rect::default(),
            quality_item_rects: Vec::new(),
            hovered_quality_idx: None,
            pressed_quality_idx: None,

            open_channel_btn,
            desc_toggle_btn,
            comments_btn: Button::new(s.comments_button, ButtonStyle::Standard),
            subscribe_btn: Button::new(s.channel_subscribe, ButtonStyle::Accent),
            str_subscribe: s.channel_subscribe.to_string(),
            str_subscribed: s.channel_subscribed.to_string(),
            account_mode: AccountMode::None,
            like_btn: Button::new(s.account_like, ButtonStyle::Standard),
            dislike_btn: Button::new(s.account_dislike, ButtonStyle::Standard),
            watch_later_btn: Button::new(s.account_watch_later, ButtonStyle::Standard),
            my_rating: Rating::None,
            in_watch_later: false,
            rate_ticket: None,
            my_rating_ticket: None,
            watch_later_ticket: None,
            account_sub_ticket: None,
            desc_close_btn,
            error_action_btn,
            replay_btn,
            loading_ring: ProgressRing::new(true),
            buffering_ring: ProgressRing::new(false),
            related_cards: Vec::new(),
            related_list: VerticalList::new(84.0, 10.0),

            description_expanded: false,
            desc_scroll_y: 0.0,
            desc_max_scroll_y: 0.0,
            desc_drag: None,

            size: Size::default(),
            is_fullscreen: false,
            video_rect: Rect::default(),
            hud_bar_rect: Rect::default(),
            play_btn_rect: Rect::default(),
            volume_btn_rect: Rect::default(),
            start_audio_only: false,
            volume_slider_rect: Rect::default(),
            volume: services::settings().volume.clamp(0.0, 1.0),
            volume_before_mute: 1.0,
            volume_drag: None,
            time_rect: Rect::default(),
            quality_btn_rect: Rect::default(),
            fullscreen_btn_rect: Rect::default(),
            fs_top_bar_rect: Rect::default(),
            fs_back_btn_rect: Rect::default(),
            title_rect: Rect::default(),
            full_video_badge_rect: Rect::default(),
            meta_rect: Rect::default(),
            votes_rect: Rect::default(),
            desc_preview_rect: Rect::default(),
            right_panel_rect: Rect::default(),
            desc_panel_body_rect: Rect::default(),

            extras_settings,
            sponsor_ticket: None,
            sponsor_fetched: false,
            skip_tracker: SkipTracker::default(),
            skip_undo_toast: None,
            sb_toast_rect: Rect::default(),
            sb_undo_btn,
            active_skip_button: None,
            sb_skip_btn,
            sb_muted_player: false,
            votes_ticket: None,
            votes_fetched: false,
            votes: None,
            branding_ticket: None,
            branding_fetched: initial_dearrow.is_some(),
            dearrow_title: initial_dearrow,
            title_hovered: false,
            title_press: None,
            title_long_press_fired: false,
            related_dearrow_last_range: 0..0,

            lang: metro_ui::Lang::Ru,
            str_preparing: s.video_preparing.to_string(),
            str_buffering: s.player_buffering.to_string(),
            str_updating_engine: s.video_updating_engine.to_string(),
            str_update_engine_btn: s.video_update_engine_button.to_string(),
            str_retry_btn: s.retry_button.to_string(),
            str_error_heading: s.error_heading.to_string(),
            str_quality_heading: s.video_quality_heading.to_string(),
            str_quality_auto: s.video_quality_auto.to_string(),
            str_progressive_suffix: s.quality_progressive_suffix.to_string(),
            str_related_heading: s.video_related_heading.to_string(),
            str_related_loading: s.video_related_loading.to_string(),
            str_related_empty: s.video_related_empty.to_string(),
            str_description_heading: s.video_description_heading.to_string(),
            str_desc_more: s.video_description_more.to_string(),
            str_desc_less: s.video_description_less.to_string(),
            str_seek_sec_suffix: s.video_seek_seconds_suffix.to_string(),
            str_live_badge: s.live_badge.to_string(),
            str_resumed_notice: s.video_resumed_notice.to_string(),

            selftest,
            selftest_stage_logged_tick: None,
            selftest_logged_play: false,
            selftest_logged_seek: false,
            selftest_logged_qmenu: false,
            selftest_logged_qswitch: false,
            selftest_logged_fs: false,
            selftest_second_seeked: false,
            selftest_logged_second: false,
            selftest_logged_resume: false,
            selftest_seek_target: None,
            selftest_switch_before_pos: None,
            selftest_target_quality: None,
            selftest_leak_recorded: false,
            selftest_extras_logged_load: false,
            selftest_extras_autoskip_logged: false,
            selftest_extras_undo_logged: false,
            selftest_extras_btn_logged: false,
            selftest_extras_target_auto: None,
            selftest_extras_target_btn: None,
        }
    }

    fn now_ms(&self) -> u64 {
        self.page_epoch.elapsed().as_millis() as u64
    }

    fn sync_strings(&mut self, s: &metro_ui::Strings) {
        self.str_preparing = s.video_preparing.to_string();
        self.str_buffering = s.player_buffering.to_string();
        self.str_updating_engine = s.video_updating_engine.to_string();
        self.str_update_engine_btn = s.video_update_engine_button.to_string();
        self.str_retry_btn = s.retry_button.to_string();
        self.str_error_heading = s.error_heading.to_string();
        self.str_quality_heading = s.video_quality_heading.to_string();
        self.str_quality_auto = s.video_quality_auto.to_string();
        self.str_progressive_suffix = s.quality_progressive_suffix.to_string();
        self.str_related_heading = s.video_related_heading.to_string();
        self.str_related_loading = s.video_related_loading.to_string();
        self.str_related_empty = s.video_related_empty.to_string();
        self.str_description_heading = s.video_description_heading.to_string();
        self.str_desc_more = s.video_description_more.to_string();
        self.str_desc_less = s.video_description_less.to_string();
        self.comments_btn.set_label(s.comments_button);
        self.str_seek_sec_suffix = s.video_seek_seconds_suffix.to_string();
        self.str_live_badge = s.live_badge.to_string();
        self.str_resumed_notice = s.video_resumed_notice.to_string();
        self.replay_btn.set_label(s.video_replay_button);
        self.sb_undo_btn.set_label(s.sb_undo_button);
        if let Some(seg) = &self.active_skip_button {
            let cat = s.sponsor_category_name(seg.category.l10n_key());
            self.sb_skip_btn
                .set_label(format!("{} {cat}", s.sb_skip_button_prefix));
        }
        self.sync_desc_button_label();
        self.sync_error_button_label();
    }

    fn original_title(&self) -> &str {
        if let Some(d) = &self.details {
            if !d.title.is_empty() {
                return &d.title;
            }
        }
        &self.card.title
    }

    fn active_dearrow_title(&self) -> Option<&str> {
        if !self.extras_settings.dearrow_titles {
            return None;
        }
        let orig = self.original_title();
        self.dearrow_title
            .as_deref()
            .filter(|t| !t.is_empty() && *t != orig)
    }

    fn active_full_video_category(&self) -> Option<Category> {
        if !self.extras_settings.sponsorblock.enabled {
            return None;
        }
        self.skip_tracker
            .full_video_label()
            .filter(|&cat| self.extras_settings.sponsorblock.mode(cat) != SkipMode::Off)
    }

    fn has_visible_votes(&self) -> bool {
        self.extras_settings.show_dislikes && self.votes.is_some()
    }

    fn maybe_request_related_dearrow(&mut self, ctx: &PageContext<'_>) {
        if !self.extras_settings.dearrow_titles || self.related_list.is_empty() {
            return;
        }
        let range = self.related_list.visible_index_range();
        if range != self.related_dearrow_last_range && !range.is_empty() {
            self.related_dearrow_last_range = range;
            dearrow_ui::request_visible_list(ctx, &self.related_list);
        }
    }

    fn sync_sb_overlay_rects(&mut self) {
        let vr = self.video_rect;
        if vr.is_empty() {
            self.sb_toast_rect = Rect::default();
            self.sb_undo_btn.set_rect(Rect::default());
            self.sb_skip_btn.set_rect(Rect::default());
            return;
        }
        let bottom_anchor = if self.auto_hide.is_visible() && !self.hud_bar_rect.is_empty() {
            self.hud_bar_rect.y - 12.0
        } else {
            vr.bottom() - 16.0
        };

        // Кнопка ручного пропуска «Пропустить: <категория>» — справа над HUD.
        if self.active_skip_button.is_some() {
            let bw = (self.sb_skip_btn.label.chars().count() as f32 * 8.4 + 36.0)
                .clamp(168.0, (vr.width * 0.52).max(170.0));
            let bh = 42.0;
            self.sb_skip_btn.set_rect(Rect::new(
                vr.right() - bw - 16.0,
                (bottom_anchor - bh).max(vr.y + 12.0),
                bw,
                bh,
            ));
        } else {
            self.sb_skip_btn.set_rect(Rect::default());
        }

        // Тост автопропуска «Пропущено: <категория>» + кнопка «Вернуть» (5 с) — слева над HUD.
        if let Some(toast) = &self.skip_undo_toast {
            let s = metro_ui::strings(self.lang);
            let msg = format!(
                "{} {}",
                s.sb_skipped_prefix,
                s.sponsor_category_name(toast.category.l10n_key())
            );
            let undo_w = (s.sb_undo_button.chars().count() as f32 * 9.0 + 32.0).clamp(96.0, 148.0);
            let text_w = (msg.chars().count() as f32 * 8.2 + 24.0).max(160.0);
            let max_w = (vr.width - 32.0).max(240.0);
            let tw = (text_w + undo_w + 26.0).clamp(270.0, max_w.min(460.0));
            let th = 50.0;
            let tx = vr.x + 16.0;
            let ty = (bottom_anchor - th).max(vr.y + 12.0);
            self.sb_toast_rect = Rect::new(tx, ty, tw, th);
            self.sb_undo_btn.set_rect(Rect::new(
                self.sb_toast_rect.right() - undo_w - 6.0,
                ty + 5.0,
                undo_w,
                40.0,
            ));
        } else {
            self.sb_toast_rect = Rect::default();
            self.sb_undo_btn.set_rect(Rect::default());
        }
    }

    fn undo_last_autoskip(&mut self, ctx: &mut PageContext<'_>) {
        let Some(toast) = self.skip_undo_toast.take() else {
            return;
        };
        self.skip_tracker.undo(&toast.uuid);
        let target = clamp_seek(toast.undo_to_secs, 0.0, self.duration_secs);
        if let Some(player) = &mut self.player {
            let _ = player.seek(target);
            self.position_secs = target;
            self.poll_player(ctx);
        }
        platform::logging::info(&format!(
            "video_page sponsorblock_undo id={} cat={:?} to={:.2}",
            self.card.id, toast.category, target
        ));
        self.sync_sb_overlay_rects();
        ctx.request_redraw();
    }

    fn activate_skip_button(&mut self, ctx: &mut PageContext<'_>) {
        let Some(seg) = self.active_skip_button.take() else {
            return;
        };
        let to = compute_skip_target(seg.end, self.duration_secs);
        if let Some(player) = &mut self.player {
            let _ = player.seek(to);
            self.position_secs = to;
            self.poll_player(ctx);
        }
        platform::logging::info(&format!(
            "video_page sponsorblock_manual_skip id={} cat={:?} to={:.2}",
            self.card.id, seg.category, to
        ));
        self.sync_sb_overlay_rects();
        ctx.request_redraw();
    }

    fn tick_sponsorblock(&mut self, ctx: &mut PageContext<'_>, now_ms: u64) -> bool {
        let mut need_redraw = false;

        if let Some(toast) = &self.skip_undo_toast {
            if now_ms >= toast.until_ms {
                self.skip_undo_toast = None;
                self.sync_sb_overlay_rects();
                need_redraw = true;
            }
        }

        if !self.extras_settings.sponsorblock.enabled {
            if self.sb_muted_player {
                self.sb_muted_player = false;
                if let Some(p) = &mut self.player {
                    p.set_muted(false);
                }
                need_redraw = true;
            }
            if self.active_skip_button.is_some() {
                self.active_skip_button = None;
                self.sync_sb_overlay_rects();
                need_redraw = true;
            }
            return need_redraw;
        }

        if self.player.is_none()
            || !self.first_frame_ready
            || self.player_state != PlayerState::Playing
            || self.seek_bar.is_dragging()
            || self.duration_secs <= 0.0
        {
            return need_redraw;
        }

        let pos = self
            .player
            .as_ref()
            .map(Player::position)
            .unwrap_or(self.position_secs);
        let actions =
            self.skip_tracker
                .tick(pos, self.duration_secs, &self.extras_settings.sponsorblock);
        if actions.is_empty() {
            return need_redraw;
        }

        let s = metro_ui::strings(self.lang);
        for action in actions {
            match action {
                SkipAction::AutoSkip { to, segment } => {
                    if let Some(player) = &mut self.player {
                        let _ = player.seek(to);
                        self.position_secs = to;
                        self.poll_player(ctx);
                    }
                    services::report_sponsor_viewed(ctx, segment.uuid.clone());
                    platform::logging::info(&format!(
                        "video_page sponsorblock_autoskip id={} cat={:?} from={:.2} to={:.2}",
                        self.card.id, segment.category, pos, to
                    ));
                    self.skip_undo_toast = Some(SkipUndoToast {
                        category: segment.category,
                        uuid: segment.uuid,
                        undo_to_secs: segment.start,
                        until_ms: now_ms.saturating_add(SB_UNDO_TOAST_DURATION_MS),
                    });
                    self.sync_sb_overlay_rects();
                    need_redraw = true;
                }
                SkipAction::ShowButton(segment) => {
                    let cat_name = s.sponsor_category_name(segment.category.l10n_key());
                    self.sb_skip_btn
                        .set_label(format!("{} {cat_name}", s.sb_skip_button_prefix));
                    self.active_skip_button = Some(segment);
                    self.sync_sb_overlay_rects();
                    need_redraw = true;
                }
                SkipAction::HideButton => {
                    if self.active_skip_button.take().is_some() {
                        self.sync_sb_overlay_rects();
                        need_redraw = true;
                    }
                }
                SkipAction::Mute(should_mute) => {
                    self.sb_muted_player = should_mute;
                    if let Some(player) = &mut self.player {
                        player.set_muted(should_mute);
                    }
                    platform::logging::info(&format!(
                        "video_page sponsorblock_mute id={} muted={should_mute}",
                        self.card.id
                    ));
                    need_redraw = true;
                }
            }
        }
        need_redraw
    }

    fn reset_sponsorblock_for_replay(&mut self) {
        self.skip_undo_toast = None;
        self.active_skip_button = None;
        if self.sb_muted_player {
            self.sb_muted_player = false;
            if let Some(p) = &mut self.player {
                p.set_muted(false);
            }
        }
        let segs = self.skip_tracker.segments().to_vec();
        self.skip_tracker = SkipTracker::new(segs);
        self.sync_sb_overlay_rects();
    }

    fn sync_desc_button_label(&mut self) {
        let lbl = if self.description_expanded {
            format!("{} ▴", self.str_desc_less)
        } else {
            format!("{} ▾", self.str_desc_more)
        };
        self.desc_toggle_btn.set_label(lbl);
    }

    fn sync_error_button_label(&mut self) {
        let show_update = self
            .error
            .as_ref()
            .map(|e| e.suggest_engine_update && !self.engine_update_done)
            .unwrap_or(false);
        if show_update {
            self.error_action_btn
                .set_label(self.str_update_engine_btn.clone());
        } else {
            self.error_action_btn.set_label(self.str_retry_btn.clone());
        }
    }

    fn channel_id(&self) -> &str {
        if let Some(d) = &self.details {
            if !d.channel.id.is_empty() {
                return &d.channel.id;
            }
        }
        &self.card.channel.id
    }

    /// Канал видео для подписки без входа (только id вида `UC…`).
    fn subscribable_channel(&self) -> Option<yt_core::ChannelRef> {
        let id = self.channel_id();
        if !yt_core::local_subs::is_channel_id(id) {
            return None;
        }
        let avatar_url = self
            .details
            .as_ref()
            .and_then(|d| d.channel.avatar_url.clone())
            .or_else(|| self.card.channel.avatar_url.clone());
        Some(yt_core::ChannelRef {
            id: id.to_string(),
            name: self.channel_name().to_string(),
            avatar_url,
        })
    }

    /// Подписи и стиль кнопок аккаунта по текущему состоянию.
    fn sync_account_btns(&mut self) {
        let s = metro_ui::strings(self.lang);
        let mark = |on: bool, label: &str| {
            if on {
                format!("✓ {label}")
            } else {
                label.to_string()
            }
        };
        self.like_btn
            .set_label(mark(self.my_rating == Rating::Like, s.account_like));
        self.like_btn.style = if self.my_rating == Rating::Like {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Standard
        };
        self.dislike_btn
            .set_label(mark(self.my_rating == Rating::Dislike, s.account_dislike));
        self.dislike_btn.style = if self.my_rating == Rating::Dislike {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Standard
        };
        self.watch_later_btn
            .set_label(mark(self.in_watch_later, s.account_watch_later));
        self.watch_later_btn.style = if self.in_watch_later {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Standard
        };
        let busy_rate = self.rate_ticket.is_some();
        self.like_btn.enabled = !busy_rate;
        self.dislike_btn.enabled = !busy_rate;
        self.watch_later_btn.enabled = self.watch_later_ticket.is_none();
    }

    fn account_rate(&mut self, ctx: &mut PageContext<'_>, pressed: Rating) {
        if self.rate_ticket.is_some() || self.card.id.is_empty() {
            return;
        }
        let new = if self.my_rating == pressed {
            Rating::None
        } else {
            pressed
        };
        let prev = self.my_rating;
        self.my_rating = new;
        let t = services::request(ctx, DataRequest::AccountRate(self.card.id.clone(), new));
        self.rate_ticket = Some((t, prev));
        self.sync_account_btns();
        ctx.request_redraw();
    }

    fn account_watch_later(&mut self, ctx: &mut PageContext<'_>) {
        if self.watch_later_ticket.is_some() || self.card.id.is_empty() {
            return;
        }
        let add = !self.in_watch_later;
        self.in_watch_later = add;
        let t = services::request(ctx, DataRequest::WatchLaterEdit(self.card.id.clone(), add));
        self.watch_later_ticket = Some((t, add));
        self.sync_account_btns();
        ctx.request_redraw();
    }

    fn sync_subscribe_btn(&mut self) {
        let subscribed = self
            .subscribable_channel()
            .is_some_and(|c| services::local_subs().contains(&c.id));
        if subscribed {
            self.subscribe_btn
                .set_label(format!("✓ {}", self.str_subscribed));
            self.subscribe_btn.style = ButtonStyle::Standard;
        } else {
            self.subscribe_btn.set_label(self.str_subscribe.clone());
            self.subscribe_btn.style = ButtonStyle::Accent;
        }
    }

    fn channel_name(&self) -> &str {
        if let Some(d) = &self.details {
            if !d.channel.name.is_empty() {
                return &d.channel.name;
            }
        }
        &self.card.channel.name
    }

    fn description_text(&self) -> &str {
        self.details
            .as_ref()
            .map(|d| d.description.as_str())
            .unwrap_or("")
    }

    fn quality_button_label(&self) -> String {
        let base = self
            .active_quality
            .as_ref()
            .map(|q| {
                if q.is_audio_only() {
                    format!("♪ {}", metro_ui::strings(self.lang).quality_audio_only)
                } else {
                    q.label(&self.str_progressive_suffix)
                }
            })
            .unwrap_or_else(|| self.str_quality_auto.clone());
        if self.available_qualities.len() > 1 {
            format!("{base} ▴")
        } else {
            base
        }
    }

    fn is_shell_nav_selftest(&self) -> bool {
        self.selftest
            .as_ref()
            .map(|st| matches!(st.mode(), SelftestMode::ShellNav))
            .unwrap_or(false)
    }

    fn ensure_player(&mut self, ctx: &mut PageContext<'_>) -> bool {
        if self.player.is_some() {
            return true;
        }
        let sender = ctx.message_sender();
        let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = sender.send(AppMessage::custom(PlayerWakeup));
        });
        match Player::new(
            ctx.d3d_device().clone(),
            ctx.tokio_handle().clone(),
            ctx.http_client().clone(),
            wakeup,
        ) {
            Ok(mut p) => {
                services::set_extractor_caps(p.codec_caps().clone());
                p.set_volume(volume_to_engine(self.volume));
                self.player = Some(p);
                true
            }
            Err(e) => {
                platform::logging::error(&format!("video_page Player::new failed: {e}"));
                self.set_error(ctx, "player_error_generic", false);
                false
            }
        }
    }

    fn start_streams_extract(&mut self, ctx: &mut PageContext<'_>, full_stage: bool) {
        // Останавливаем и сбрасываем предыдущую сессию плеера, чтобы запоздалые ошибки
        // параллельной дорожки (например, второй HTTP 403) не перебили идущее переизвлечение.
        if let Some(player) = &mut self.player {
            player.close();
            let _ = player.poll();
        }
        self.error = None;
        self.first_frame_ready = false;
        self.swapchain_attached = false;
        self.player_state = PlayerState::Loading;
        self.loading_ring.set_active(true);
        self.buffering_ring.set_active(false);
        ctx.video_host().clear_swapchain();
        ctx.request_dcomp_commit();
        ctx.set_animating(true);

        let req = if full_stage {
            DataRequest::StreamsFull(self.card.id.clone())
        } else {
            DataRequest::Streams(self.card.id.clone())
        };
        let ticket = services::request(ctx, req);
        self.streams_ticket = Some(ticket);
        ctx.request_redraw();
    }

    fn open_streams_in_player(&mut self, ctx: &mut PageContext<'_>, streams: PlayableStreams) {
        if !self.ensure_player(ctx) {
            return;
        }

        // Обогащаем карточку для истории (длительность и канал, если их не было на входе).
        if self.card.title.is_empty() && !streams.title.is_empty() {
            self.card.title = streams.title.clone();
        }
        if self.card.channel.name.is_empty() && !streams.channel.is_empty() {
            self.card.channel.name = streams.channel.clone();
        }
        if self.card.channel.id.is_empty() && !streams.channel_id.is_empty() {
            self.card.channel.id = streams.channel_id.clone();
            self.open_channel_btn.enabled = true;
            if !self.card.channel.name.is_empty() {
                self.open_channel_btn.set_label(format!(
                    "{}: {}",
                    ctx.strings().channel_open_button,
                    self.card.channel.name
                ));
            }
        }
        if self.card.duration_text.is_empty() && streams.duration_secs > 0.0 {
            self.card.duration_text = format_time(streams.duration_secs);
        }

        let start_at = if let Some(explicit) = self.pending_resume_secs.take() {
            explicit
        } else if self.resume_from_history_pending {
            self.resume_from_history_pending = false;
            let saved_pos = self.initial_history_entry.map(|(p, _)| p).unwrap_or(0.0);
            let dur = if streams.duration_secs > 0.0 {
                streams.duration_secs
            } else {
                self.initial_history_entry.map(|(_, d)| d).unwrap_or(0.0)
            };
            let pos = compute_resume_position(saved_pos, dur);
            if pos > 0.0 {
                platform::logging::info(&format!(
                    "video_page resume_from_history id={} saved_pos={:.1} dur={:.1} resume_at={:.1}",
                    self.card.id, saved_pos, dur, pos
                ));
                if self.selftest.is_none() {
                    ctx.show_toast(format!("{} {}", self.str_resumed_notice, format_time(pos)));
                }
            }
            pos
        } else {
            0.0
        };

        if self.start_audio_only && self.active_quality.is_none() {
            self.active_quality = streams.audio_only_option();
        }
        let choice = self
            .active_quality
            .clone()
            .filter(|prev| {
                (prev.is_audio_only() && streams.audio_only_option().as_ref() == Some(prev))
                    || self
                        .player
                        .as_ref()
                        .map(|p| streams.quality_options(p.codec_caps()).contains(prev))
                        .unwrap_or(false)
            })
            .map(QualityChoice::Option)
            .unwrap_or(QualityChoice::Auto {
                max_height: DEFAULT_MAX_HEIGHT,
            });

        self.duration_secs = streams.duration_secs;
        self.position_secs = start_at;
        self.streams = Some(streams.clone());
        self.init_captions(ctx, &streams);

        let (pw, ph) = ctx.video_host().physical_size();
        let open_res = if let Some(player) = &mut self.player {
            if pw > 16 && ph > 16 {
                player.set_video_size(pw, ph);
            }
            let res = player.open_at(&streams, choice, start_at);
            self.available_qualities = player.available_qualities();
            res
        } else {
            return;
        };

        self.layout_hud_controls();

        match open_res {
            Ok(()) => {
                self.error = None;
                self.poll_player(ctx);
            }
            Err(err) => {
                platform::logging::warn(&format!(
                    "video_page Player::open_at failed id={}: {}",
                    self.card.id, err
                ));
                self.handle_player_error(ctx, err);
            }
        }
    }

    fn set_error(&mut self, ctx: &mut PageContext<'_>, l10n_key: &'static str, suggest_upd: bool) {
        self.error = Some(VideoErrorState {
            l10n_key,
            suggest_engine_update: suggest_upd,
        });
        self.player_state = PlayerState::Error;
        self.loading_ring.set_active(false);
        self.buffering_ring.set_active(false);
        self.quality_menu_open = false;
        self.swapchain_attached = false;
        self.sync_error_button_label();
        ctx.video_host().clear_swapchain();
        ctx.request_dcomp_commit();
        ctx.request_redraw();
    }

    fn handle_player_error(&mut self, ctx: &mut PageContext<'_>, err: media::PlayerError) {
        if err.needs_reextract() && !self.auto_reextract_attempted {
            self.auto_reextract_attempted = true;
            let resume_pos = if self.position_secs > 1.0 {
                self.position_secs
            } else {
                0.0
            };
            self.pending_resume_secs = Some(resume_pos);
            platform::logging::warn(&format!(
                "video_page auto_reextract id={} reason={:?} needs_prog={} resume_pos={:.1}",
                self.card.id, err.kind, err.needs_progressive_reextract, resume_pos
            ));
            services::invalidate_streams(&self.card.id);
            let use_full =
                err.needs_progressive_reextract || err.kind == PlayerErrorKind::Forbidden;
            self.start_streams_extract(ctx, use_full);
            return;
        }
        self.set_error(ctx, err.l10n_key(), false);
    }

    fn retry_playback(&mut self, ctx: &mut PageContext<'_>) {
        self.auto_reextract_attempted = false;
        if self.position_secs > 1.0 {
            self.pending_resume_secs = Some(self.position_secs);
        }
        services::invalidate_streams(&self.card.id);
        self.start_streams_extract(ctx, false);
    }

    fn poll_player(&mut self, ctx: &mut PageContext<'_>) {
        // Пока идёт извлечение/переизвлечение потоков, события старой сессии игнорируем.
        if self.streams_ticket.is_some() {
            if let Some(p) = &mut self.player {
                let _ = p.poll();
            }
            return;
        }
        let events = match &mut self.player {
            Some(p) => p.poll(),
            None => return,
        };
        if events.is_empty() {
            return;
        }

        let now_ms = self.now_ms();
        let mut need_redraw = false;

        for ev in events {
            match ev {
                PlayerEvent::SwapchainChanged(Some((nw, nh))) => {
                    if let Some(player) = &mut self.player {
                        if let Some(handle) = player.swapchain_handle() {
                            match ctx.video_host().set_swapchain_handle(handle) {
                                Ok(()) => {
                                    ctx.video_host().set_visible(true);
                                    let (pw, ph) = ctx.video_host().physical_size();
                                    player.set_video_size(pw, ph);
                                    self.swapchain_attached = true;
                                    ctx.request_dcomp_commit();
                                    need_redraw = true;
                                    platform::logging::info(&format!(
                                        "video_page swapchain_attached id={} native={}x{} phys={}x{}",
                                        self.card.id, nw, nh, pw, ph
                                    ));
                                }
                                Err(e) => {
                                    platform::logging::warn(&format!(
                                        "video_page set_swapchain_handle failed: {e}"
                                    ));
                                }
                            }
                        }
                    }
                }
                PlayerEvent::SwapchainChanged(None) => {
                    ctx.video_host().clear_swapchain();
                    self.swapchain_attached = false;
                    ctx.request_dcomp_commit();
                    need_redraw = true;
                }
                PlayerEvent::FirstFrameReady { elapsed_ms } => {
                    self.first_frame_ready = true;
                    self.playback_ever_started = true;
                    self.loading_ring.set_active(false);
                    self.auto_hide.activity(now_ms);
                    need_redraw = true;
                    let q_lbl = self
                        .active_quality
                        .as_ref()
                        .map(|q| q.label(&self.str_progressive_suffix))
                        .unwrap_or_default();
                    platform::logging::info(&format!(
                        "video_page first_frame id={} elapsed_ms={} quality=\"{}\" mode={:?}",
                        self.card.id, elapsed_ms, q_lbl, self.playback_mode
                    ));
                }
                PlayerEvent::StateChanged(st) => {
                    self.player_state = st;
                    self.buffering_ring.set_active(st == PlayerState::Buffering);
                    if matches!(st, PlayerState::Loading | PlayerState::Buffering) {
                        ctx.set_animating(true);
                    }
                    if matches!(st, PlayerState::Paused | PlayerState::Ended) {
                        self.auto_hide.activity(now_ms);
                        self.save_history_if_started(ctx);
                    }
                    need_redraw = true;
                }
                PlayerEvent::PositionChanged {
                    position_secs,
                    duration_secs,
                } => {
                    self.position_secs = position_secs;
                    if duration_secs.is_finite() && duration_secs > 0.0 {
                        self.duration_secs = duration_secs;
                    }
                    if position_secs > 0.1 {
                        self.playback_ever_started = true;
                    }
                    if self.auto_hide.is_visible() {
                        need_redraw = true;
                    }
                    if self.caption_active.is_some() {
                        let t_ms = (position_secs.max(0.0) * 1000.0) as u64;
                        let txt = yt_core::captions::active_text(&self.caption_cues, t_ms);
                        if txt != self.caption_shown {
                            self.caption_shown = txt;
                            need_redraw = true;
                        }
                    }
                }
                PlayerEvent::DurationChanged(d) => {
                    if d.is_finite() && d > 0.0 {
                        self.duration_secs = d;
                        if self.card.duration_text.is_empty() {
                            self.card.duration_text = format_time(d);
                        }
                        if self.auto_hide.is_visible() {
                            need_redraw = true;
                        }
                    }
                }
                PlayerEvent::BufferChanged(buf) => {
                    self.buffer_status = buf;
                    if self.auto_hide.is_visible() {
                        need_redraw = true;
                    }
                }
                PlayerEvent::QualityChanged {
                    quality,
                    mode,
                    fell_back,
                } => {
                    let lbl = quality.label(&self.str_progressive_suffix);
                    platform::logging::info(&format!(
                        "video_page quality_changed id={} label=\"{}\" mode={:?} fell_back={}",
                        self.card.id, lbl, mode, fell_back
                    ));
                    self.active_quality = Some(quality);
                    self.playback_mode = mode;
                    if let Some(p) = &self.player {
                        self.available_qualities = p.available_qualities();
                    }
                    self.layout_hud_controls();
                    need_redraw = true;
                }
                PlayerEvent::Seeked { position_secs } => {
                    self.position_secs = position_secs;
                    self.playback_ever_started = true;
                    self.save_history_if_started(ctx);
                    need_redraw = true;
                }
                PlayerEvent::Ended => {
                    self.player_state = PlayerState::Ended;
                    self.auto_hide.activity(now_ms);
                    if self.duration_secs > 0.0 {
                        self.position_secs = self.duration_secs;
                    }
                    self.save_history_if_started(ctx);
                    need_redraw = true;
                }
                PlayerEvent::Error(err) => {
                    platform::logging::warn(&format!(
                        "video_page player_error id={}: {}",
                        self.card.id, err
                    ));
                    self.handle_player_error(ctx, err);
                    return;
                }
            }
        }

        if need_redraw {
            ctx.request_redraw();
        }
    }

    fn save_history_if_started(&mut self, ctx: &PageContext<'_>) {
        if !self.playback_ever_started {
            return;
        }
        let pos = self
            .player
            .as_ref()
            .map(Player::position)
            .unwrap_or(self.position_secs);
        let dur = self
            .player
            .as_ref()
            .map(Player::duration)
            .unwrap_or(self.duration_secs);
        self.position_secs = pos;
        if dur > 0.0 {
            self.duration_secs = dur;
        }
        services::record_view(ctx, &self.card, pos, self.duration_secs);
        self.last_history_save_ms = self.now_ms();
    }

    fn select_quality(&mut self, ctx: &mut PageContext<'_>, opt: QualityOption) {
        self.quality_menu_open = false;
        self.hovered_quality_idx = None;
        self.pressed_quality_idx = None;
        self.auto_hide.activity(self.now_ms());

        let Some(player) = &mut self.player else {
            return;
        };
        if self.active_quality.as_ref() == Some(&opt) {
            ctx.request_redraw();
            return;
        }
        self.first_frame_ready = false;
        self.loading_ring.set_active(true);
        ctx.set_animating(true);
        if let Err(err) = player.set_quality(QualityChoice::Option(opt)) {
            platform::logging::warn(&format!(
                "video_page set_quality failed id={}: {}",
                self.card.id, err
            ));
            self.handle_player_error(ctx, err);
            return;
        }
        self.poll_player(ctx);
        ctx.request_redraw();
    }

    fn apply_hud_command(&mut self, ctx: &mut PageContext<'_>, cmd: HudCommand, now_ms: u64) {
        match cmd {
            HudCommand::TogglePlay => {
                self.auto_hide.activity(now_ms);
                if self.player.is_some() {
                    if self.player_state == PlayerState::Ended {
                        self.reset_sponsorblock_for_replay();
                        if let Some(player) = &mut self.player {
                            let _ = player.seek(0.0);
                            let _ = player.play();
                        }
                    } else if let Some(player) = &mut self.player {
                        let _ = player.toggle_play_pause();
                    }
                    self.poll_player(ctx);
                }
                ctx.request_redraw();
            }
            HudCommand::SeekBy(delta) => {
                self.auto_hide.activity(now_ms);
                let cur = self
                    .player
                    .as_ref()
                    .map(Player::position)
                    .unwrap_or(self.position_secs);
                let target = clamp_seek(cur, delta, self.duration_secs);
                if let Some(player) = &mut self.player {
                    let _ = player.seek(target);
                    self.position_secs = target;
                    self.playback_ever_started = true;
                    self.poll_player(ctx);
                }
                // Накапливаем серию быстрых тапов/нажатий в одном направлении.
                let next_delta = match self.seek_feedback {
                    Some(prev)
                        if now_ms < prev.until_ms && prev.delta_secs.signum() == delta.signum() =>
                    {
                        prev.delta_secs + delta
                    }
                    _ => delta,
                };
                self.seek_feedback = Some(SeekFeedback {
                    delta_secs: next_delta,
                    until_ms: now_ms.saturating_add(SEEK_FEEDBACK_DURATION_MS),
                });
                ctx.request_redraw();
            }
            HudCommand::SeekTo(target) => {
                self.auto_hide.activity(now_ms);
                let clamped = clamp_seek(target, 0.0, self.duration_secs);
                if let Some(player) = &mut self.player {
                    let _ = player.seek(clamped);
                    self.position_secs = clamped;
                    self.playback_ever_started = true;
                    self.poll_player(ctx);
                }
                ctx.request_redraw();
            }
            HudCommand::ToggleFullscreen => {
                self.auto_hide.activity(now_ms);
                self.quality_menu_open = false;
                ctx.toggle_fullscreen();
                ctx.request_redraw();
            }
            HudCommand::ExitFullscreenOrBack => {
                if self.quality_menu_open {
                    self.quality_menu_open = false;
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                } else if ctx.is_fullscreen() {
                    self.auto_hide.activity(now_ms);
                    ctx.set_fullscreen(false);
                } else if self.description_expanded {
                    self.description_expanded = false;
                    self.sync_desc_button_label();
                    ctx.request_redraw();
                } else {
                    ctx.go_back();
                }
            }
            HudCommand::ToggleHud => {
                if !self.quality_menu_open && !self.seek_bar.is_dragging() {
                    self.auto_hide.toggle(now_ms);
                    self.sync_sb_overlay_rects();
                    ctx.request_redraw();
                }
            }
        }
    }

    /// Начать воспроизведение со звука без видео (проверка `--audio-only`).
    pub fn with_audio_only(mut self) -> Self {
        self.start_audio_only = true;
        self
    }

    /// Субтитры и главы нового ролика; сохранённый язык включает дорожку сам.
    fn init_captions(
        &mut self,
        ctx: &mut PageContext<'_>,
        streams: &yt_core::extract::PlayableStreams,
    ) {
        if self.captions_for_video == streams.video_id {
            return;
        }
        self.captions_for_video = streams.video_id.clone();
        self.chapters = streams.chapters.clone();
        self.caption_menu =
            yt_core::captions::tracks_for_ui(&streams.captions, ui_lang_code(self.lang))
                .into_iter()
                .cloned()
                .collect();
        self.caption_active = None;
        self.caption_cues.clear();
        self.caption_ticket = None;
        platform::logging::info(&format!(
            "video_page captions id={} tracks={} chapters={}",
            streams.video_id,
            self.caption_menu.len(),
            self.chapters.len()
        ));
        let pref = services::settings().captions_lang.clone();
        if pref.is_empty() {
            return;
        }
        let refs: Vec<&yt_core::captions::CaptionTrack> = self.caption_menu.iter().collect();
        let idx = yt_core::captions::preferred_track(&refs, &pref)
            .and_then(|t| self.caption_menu.iter().position(|m| m == t));
        if let Some(idx) = idx {
            self.caption_user_choice = false;
            self.start_caption(ctx, idx);
        }
    }

    fn start_caption(&mut self, ctx: &mut PageContext<'_>, idx: usize) {
        let Some(track) = self.caption_menu.get(idx).cloned() else {
            return;
        };
        self.caption_active = Some(idx);
        self.caption_cues.clear();
        self.caption_ticket = Some(services::request(
            ctx,
            DataRequest::Captions(Box::new(track)),
        ));
        ctx.request_redraw();
    }

    /// Выбор в меню субтитров: 0 — «Выкл.», иначе дорожка `idx - 1`. Язык запоминается.
    fn select_caption(&mut self, ctx: &mut PageContext<'_>, menu_idx: usize) {
        self.quality_menu_open = false;
        let lang = if menu_idx == 0 {
            self.caption_active = None;
            self.caption_cues.clear();
            self.caption_ticket = None;
            String::new()
        } else {
            let idx = menu_idx - 1;
            let lang = self
                .caption_menu
                .get(idx)
                .map(|t| t.lang.clone())
                .unwrap_or_default();
            if self.caption_active != Some(idx) {
                self.caption_user_choice = true;
                self.start_caption(ctx, idx);
            }
            lang
        };
        let changed = {
            let mut st = services::settings();
            let changed = st.captions_lang != lang;
            st.captions_lang = lang;
            changed
        };
        if changed {
            services::save_settings_async(ctx);
        }
        ctx.request_redraw();
    }

    /// Клавиша C: выключить субтитры или включить сохранённый / первый язык.
    fn toggle_captions_key(&mut self, ctx: &mut PageContext<'_>) {
        if self.caption_menu.is_empty() {
            return;
        }
        if self.caption_active.is_some() {
            self.select_caption(ctx, 0);
            return;
        }
        let pref = services::settings().captions_lang.clone();
        let refs: Vec<&yt_core::captions::CaptionTrack> = self.caption_menu.iter().collect();
        let lang = if pref.is_empty() {
            ui_lang_code(self.lang).to_string()
        } else {
            pref
        };
        let idx = yt_core::captions::preferred_track(&refs, &lang)
            .and_then(|t| self.caption_menu.iter().position(|m| m == t))
            .unwrap_or(0);
        self.select_caption(ctx, idx + 1);
    }

    fn popup_len(&self) -> usize {
        if self.popup_captions {
            1 + self.caption_menu.len()
        } else {
            self.available_qualities.len()
        }
    }

    fn popup_item_label(&self, idx: usize) -> String {
        if !self.popup_captions {
            return self
                .available_qualities
                .get(idx)
                .map(|o| {
                    if o.is_audio_only() {
                        format!("♪ {}", metro_ui::strings(self.lang).quality_audio_only)
                    } else {
                        o.label(&self.str_progressive_suffix)
                    }
                })
                .unwrap_or_default();
        }
        let s = metro_ui::strings(self.lang);
        if idx == 0 {
            return s.captions_off.to_string();
        }
        let Some(t) = self.caption_menu.get(idx - 1) else {
            return String::new();
        };
        let name = caption_lang_name(t);
        match t.kind {
            yt_core::captions::CaptionKind::Manual => name,
            yt_core::captions::CaptionKind::Auto => format!("{name} ({})", s.captions_auto),
            yt_core::captions::CaptionKind::AutoTranslated => {
                format!("{name} ({})", s.captions_translated)
            }
        }
    }

    fn popup_item_active(&self, idx: usize) -> bool {
        if self.popup_captions {
            match self.caption_active {
                None => idx == 0,
                Some(a) => idx == a + 1,
            }
        } else {
            self.available_qualities
                .get(idx)
                .is_some_and(|o| self.active_quality.as_ref() == Some(o))
        }
    }

    /// «Только звук»: заставка видео (затемнённая) и подпись вместо картинки.
    fn render_audio_only_poster(&self, ctx: &mut RenderContext<'_>) {
        let vr = self.video_rect;
        if vr.is_empty() || self.card.id.is_empty() {
            return;
        }
        // hqdefault 4:3 с чёрными полосами: вписываем по высоте и обрезаем по краям видеообласти.
        let h = vr.height;
        let w = h * 4.0 / 3.0;
        let img = Rect::new(vr.x + (vr.width - w) * 0.5, vr.y, w, h);
        let url = yt_core::thumbs::video_thumb(&self.card.id, yt_core::thumbs::ThumbSize::High);
        let scale = ctx.dpi_scale();
        let key = ImageKey::new(url, (w * scale) as u32, (h * scale) as u32);
        ctx.push_clip(vr);
        ctx.draw_image(img, &key);
        ctx.pop_clip();
        ctx.fill_rect(vr, Color::from_rgba_u8(0, 0, 0, 150));
        let s = metro_ui::strings(self.lang);
        ctx.draw_text(
            &format!("♪  {}", s.quality_audio_only),
            Rect::new(vr.x, vr.y + vr.height * 0.36, vr.width, 40.0),
            TextStyle::SectionTitle,
            Color::WHITE,
            TextAlign::Center,
            false,
        );
    }

    /// Субтитры поверх видео: над панелью HUD, если она видна.
    fn render_captions(&self, ctx: &mut RenderContext<'_>) {
        if self.caption_active.is_none() || self.caption_cues.is_empty() {
            return;
        }
        let vr = self.video_rect;
        if vr.is_empty() {
            return;
        }
        let pos = self.seek_bar.display_time(self.position_secs);
        let t_ms = (pos.max(0.0) * 1000.0) as u64;
        let Some(text) = yt_core::captions::active_text(&self.caption_cues, t_ms) else {
            return;
        };
        let style = if self.is_fullscreen {
            TextStyle::Subheading
        } else {
            TextStyle::BodyStrong
        };
        let max_w = (vr.width * 0.86).max(120.0);
        let size = ctx.measure_text(&text, max_w, style, true);
        let pad_x = 12.0;
        let pad_y = 6.0;
        let box_w = (size.width + pad_x * 2.0).min(vr.width - 8.0);
        let box_h = size.height + pad_y * 2.0;
        let bottom = if self.auto_hide.is_visible() && !self.hud_bar_rect.is_empty() {
            self.hud_bar_rect.y - 8.0
        } else {
            vr.bottom() - vr.height * 0.06
        };
        let bx = vr.x + (vr.width - box_w) * 0.5;
        let by = (bottom - box_h).max(vr.y + 4.0);
        ctx.fill_rect(
            Rect::new(bx, by, box_w, box_h),
            Color::from_rgba_u8(8, 8, 8, 190),
        );
        ctx.draw_text(
            &text,
            Rect::new(
                bx + pad_x,
                by + pad_y,
                box_w - pad_x * 2.0,
                size.height + 2.0,
            ),
            style,
            Color::WHITE,
            TextAlign::Center,
            true,
        );
    }

    /// Новая громкость (положение ползунка): в плеер сразу, в настройки — `save_volume`.
    fn set_volume_pos(&mut self, ctx: &mut PageContext<'_>, pos: f32) {
        let v = pos.clamp(0.0, 1.0);
        if (v - self.volume).abs() < 0.001 {
            return;
        }
        self.volume = v;
        if let Some(p) = self.player.as_mut() {
            p.set_volume(volume_to_engine(v));
        }
        ctx.request_redraw();
    }

    fn set_volume_from_x(&mut self, ctx: &mut PageContext<'_>, x: f32) {
        let r = self.volume_slider_rect;
        let (x0, w) = (r.x + 8.0, (r.width - 16.0).max(1.0));
        self.set_volume_pos(ctx, (x - x0) / w);
    }

    fn save_volume(&mut self, ctx: &mut PageContext<'_>) {
        let changed = {
            let mut st = services::settings();
            let changed = (st.volume - self.volume).abs() >= 0.001;
            st.volume = self.volume;
            changed
        };
        if changed {
            services::save_settings_async(ctx);
            platform::logging::info(&format!("video_page volume={:.2}", self.volume));
        }
    }

    /// «Без звука» и обратно (кнопка динамика, клавиша M).
    fn toggle_mute(&mut self, ctx: &mut PageContext<'_>) {
        if self.volume > 0.001 {
            self.volume_before_mute = self.volume;
            self.set_volume_pos(ctx, 0.0);
        } else {
            let back = if self.volume_before_mute > 0.05 {
                self.volume_before_mute
            } else {
                0.6
            };
            self.set_volume_pos(ctx, back);
        }
        self.save_volume(ctx);
    }

    fn hud_hold_visible(&self) -> bool {
        self.volume_drag.is_some()
            || self.seek_bar.is_dragging()
            || self.quality_menu_open
            || self.error.is_some()
            || !self.first_frame_ready
            || matches!(
                self.player_state,
                PlayerState::Idle
                    | PlayerState::Loading
                    | PlayerState::Paused
                    | PlayerState::Ended
                    | PlayerState::Error
            )
    }

    fn open_channel(&self, ctx: &mut PageContext<'_>) {
        let id = self.channel_id().to_string();
        if id.is_empty() {
            return;
        }
        let name = self.channel_name().to_string();
        let s = ctx.strings();
        ctx.navigate(Box::new(ChannelPage::new(
            s,
            id,
            name,
            self.selftest.clone(),
        )));
    }

    fn layout_hud_controls(&mut self) {
        let vr = self.video_rect;
        if vr.is_empty() {
            return;
        }

        // Верхняя полоска в полноэкранном режиме (кнопка «←» и название).
        self.fs_top_bar_rect = Rect::new(vr.x, vr.y, vr.width, 60.0);
        self.fs_back_btn_rect = Rect::new(vr.x + 16.0, vr.y + 10.0, 42.0, 42.0);

        // Нижняя панель HUD (92 DIP: дорожка перемотки с зоной касания ≥ 40 px + ряд кнопок ≥ 42 px).
        let bar_h = 92.0f32.min(vr.height * 0.45).max(78.0);
        self.hud_bar_rect = Rect::new(vr.x, vr.bottom() - bar_h, vr.width, bar_h);

        let seek_pad = 20.0;
        let seek_y = self.hud_bar_rect.y + 20.0;
        self.seek_bar.set_geometry(
            vr.x + seek_pad,
            (vr.width - seek_pad * 2.0).max(40.0),
            seek_y,
        );

        let ctrl_y = self.hud_bar_rect.bottom() - 48.0;
        let btn_h = 42.0;

        self.play_btn_rect = Rect::new(vr.x + 14.0, ctrl_y, 44.0, btn_h);
        self.fullscreen_btn_rect = Rect::new(vr.right() - 14.0 - 44.0, ctrl_y, 44.0, btn_h);
        // Громкость: кнопка динамика («Без звука»); ползунок — ниже, если останется место под время.
        self.volume_btn_rect = Rect::new(self.play_btn_rect.right() + 4.0, ctrl_y, 44.0, btn_h);

        let q_label = self.quality_button_label();
        let q_w = (q_label.chars().count() as f32 * 8.2 + 28.0)
            .clamp(112.0, (vr.width * 0.42).max(120.0));
        self.quality_btn_rect =
            Rect::new(self.fullscreen_btn_rect.x - 10.0 - q_w, ctrl_y, q_w, btn_h);

        // Субтитры («CC»): только если у ролика есть дорожки.
        self.cc_btn_rect = if self.caption_menu.is_empty() {
            Rect::default()
        } else {
            Rect::new(self.quality_btn_rect.x - 8.0 - 48.0, ctrl_y, 48.0, btn_h)
        };
        let right_bound = if self.cc_btn_rect.is_empty() {
            self.quality_btn_rect.x
        } else {
            self.cc_btn_rect.x
        };

        // Ползунок громкости — только если после него останется ≥ 100 DIP под «0:00 / 0:00».
        let slider_w = 104.0;
        let room_with_slider = right_bound - (self.volume_btn_rect.right() + slider_w) - 22.0;
        self.volume_slider_rect = if room_with_slider >= 100.0 {
            Rect::new(self.volume_btn_rect.right(), ctrl_y, slider_w, btn_h)
        } else {
            Rect::default()
        };
        let controls_right = if self.volume_slider_rect.is_empty() {
            self.volume_btn_rect.right()
        } else {
            self.volume_slider_rect.right()
        };

        let time_x = controls_right + 12.0;
        let time_w = (right_bound - time_x - 10.0).max(60.0);
        self.time_rect = Rect::new(time_x, ctrl_y + 10.0, time_w, 22.0);

        // Индикаторы загрузки/буферизации и кнопки ошибки/повтора по центру видеообласти.
        let cx = vr.x + vr.width * 0.5;
        let cy = vr.y + vr.height * 0.5;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 42.0, 56.0, 56.0));
        self.buffering_ring
            .set_rect(Rect::new(cx - 26.0, cy - 36.0, 52.0, 52.0));

        let err_btn_w = 250.0f32.min((vr.width - 48.0).max(140.0));
        self.error_action_btn
            .set_rect(Rect::new(cx - err_btn_w * 0.5, cy + 44.0, err_btn_w, 44.0));
        let rep_w = 220.0f32.min((vr.width - 48.0).max(140.0));
        self.replay_btn
            .set_rect(Rect::new(cx - rep_w * 0.5, cy - 22.0, rep_w, 44.0));

        self.layout_quality_popup();
        self.sync_sb_overlay_rects();
    }

    fn layout_quality_popup(&mut self) {
        self.quality_item_rects.clear();
        let count = self.popup_len();
        let anchor = if self.popup_captions {
            self.cc_btn_rect
        } else {
            self.quality_btn_rect
        };
        if count == 0 || self.video_rect.is_empty() || anchor.is_empty() {
            self.quality_popup_rect = Rect::default();
            return;
        }
        let header_h = 34.0;
        let row_h = 40.0;
        let pad = 6.0;
        let max_rows_h = (self.hud_bar_rect.y - self.video_rect.y - header_h - 24.0).max(row_h);
        let visible_rows = ((max_rows_h / row_h).floor() as usize).clamp(1, count);
        let popup_h = header_h + visible_rows as f32 * row_h + pad;
        let min_w = if self.popup_captions { 280.0 } else { 220.0 };
        let popup_w = anchor.width.max(min_w).min(self.video_rect.width - 24.0);
        let popup_x = (anchor.right() - popup_w).clamp(
            self.video_rect.x + 12.0,
            (self.video_rect.right() - popup_w - 12.0).max(self.video_rect.x + 12.0),
        );
        let popup_y = (self.hud_bar_rect.y - popup_h - 6.0).max(self.video_rect.y + 8.0);
        self.quality_popup_rect = Rect::new(popup_x, popup_y, popup_w, popup_h);

        for i in 0..visible_rows {
            self.quality_item_rects.push(Rect::new(
                popup_x,
                popup_y + header_h + i as f32 * row_h,
                popup_w,
                row_h,
            ));
        }
    }

    fn hit_hud_button(&self, pos: Point) -> Option<HudHit> {
        if self.play_btn_rect.contains(pos) {
            Some(HudHit::PlayPause)
        } else if self.volume_btn_rect.contains(pos) {
            Some(HudHit::Volume)
        } else if self.cc_btn_rect.contains(pos) {
            Some(HudHit::Captions)
        } else if self.quality_btn_rect.contains(pos) {
            Some(HudHit::Quality)
        } else if self.fullscreen_btn_rect.contains(pos) {
            Some(HudHit::Fullscreen)
        } else if self.is_fullscreen && self.fs_back_btn_rect.contains(pos) {
            Some(HudHit::FsBack)
        } else {
            None
        }
    }

    fn execute_hud_button(&mut self, ctx: &mut PageContext<'_>, hit: HudHit, now_ms: u64) {
        self.auto_hide.activity(now_ms);
        match hit {
            HudHit::PlayPause => {
                self.apply_hud_command(ctx, HudCommand::TogglePlay, now_ms);
            }
            HudHit::Volume => {
                self.toggle_mute(ctx);
            }
            HudHit::Quality => {
                if !self.available_qualities.is_empty() {
                    self.quality_menu_open = !(self.quality_menu_open && !self.popup_captions);
                    self.popup_captions = false;
                    self.layout_quality_popup();
                    ctx.request_redraw();
                }
            }
            HudHit::Captions => {
                if !self.caption_menu.is_empty() {
                    self.quality_menu_open = !(self.quality_menu_open && self.popup_captions);
                    self.popup_captions = true;
                    self.layout_quality_popup();
                    ctx.request_redraw();
                }
            }
            HudHit::Fullscreen => {
                self.apply_hud_command(ctx, HudCommand::ToggleFullscreen, now_ms);
            }
            HudHit::FsBack => {
                self.apply_hud_command(ctx, HudCommand::ExitFullscreenOrBack, now_ms);
            }
        }
    }

    fn on_hud_timer(&mut self, ctx: &mut PageContext<'_>) {
        if !self.active {
            return;
        }
        self.poll_player(ctx);

        let now_ms = self.now_ms();
        let mut need_redraw = false;

        if let Some(cmd) = self.tap_detector.poll(now_ms) {
            self.apply_hud_command(ctx, cmd, now_ms);
            need_redraw = true;
        }

        if let Some(fb) = self.seek_feedback {
            if now_ms >= fb.until_ms {
                self.seek_feedback = None;
                need_redraw = true;
            }
        }

        if self.auto_hide.tick(now_ms, self.hud_hold_visible()) {
            self.sync_sb_overlay_rects();
            need_redraw = true;
        }

        // Долгое нажатие на заголовок видео → показать исходное название YouTube (DeArrow).
        if let Some((_, started)) = self.title_press {
            if !self.title_long_press_fired && started.elapsed().as_millis() >= TITLE_LONG_PRESS_MS
            {
                self.title_long_press_fired = true;
                if self.active_dearrow_title().is_some() {
                    let orig = self.original_title().to_string();
                    dearrow_ui::show_original_toast(ctx, &orig);
                }
            }
        }

        // SponsorBlock: автопропуск, кнопка пропуска, mute-отрезки и автоскрытие тоста «Вернуть» (5 с).
        if self.tick_sponsorblock(ctx, now_ms) {
            need_redraw = true;
        }

        // Раз в ~10 секунд сохраняем текущую позицию просмотра в локальную историю (в фоне).
        if self.player_state == PlayerState::Playing
            && self.playback_ever_started
            && now_ms.saturating_sub(self.last_history_save_ms) >= HISTORY_SAVE_INTERVAL_MS
        {
            self.save_history_if_started(ctx);
        }

        if need_redraw {
            ctx.request_redraw();
        }
    }

    fn render_hud_overlay(&self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let vr = self.video_rect;

        // 1. Значок перемотки «-10 с» / «+10 с» по краям (виден даже при скрытом HUD).
        if let Some(fb) = self.seek_feedback {
            let is_left = fb.delta_secs < 0.0;
            let cx = if is_left {
                vr.x + vr.width * 0.20
            } else {
                vr.x + vr.width * 0.80
            };
            let cy = vr.y + vr.height * 0.5;
            ctx.fill_circle(
                Point::new(cx, cy),
                42.0,
                Color::from_rgba_u8(12, 12, 12, 195),
            );
            ctx.stroke_circle(Point::new(cx, cy), 42.0, theme.accent, 2.0);
            let sign = if fb.delta_secs > 0.0 { "+" } else { "" };
            let txt = format!("{sign}{:.0} {}", fb.delta_secs, self.str_seek_sec_suffix);
            ctx.draw_text(
                &txt,
                Rect::new(cx - 38.0, cy - 11.0, 76.0, 22.0),
                TextStyle::BodyStrong,
                Color::WHITE,
                TextAlign::Center,
                false,
            );
        }

        // 1.5. Оверлеи SponsorBlock поверх видео (видны даже при скрытом HUD).
        let s = metro_ui::strings(self.lang);
        if self.sb_muted_player {
            let mw = (s.sb_muted_notice.chars().count() as f32 * 7.2 + 24.0)
                .clamp(160.0, (vr.width - 32.0).max(160.0));
            let mr = Rect::new(vr.right() - mw - 14.0, vr.y + 14.0, mw, 28.0);
            ctx.fill_rect(mr, Color::from_rgba_u8(16, 16, 16, 220));
            ctx.fill_rect(
                Rect::new(mr.x, mr.y, 4.0, mr.height),
                rgb_u32_to_color(Category::MusicOfftopic.color()),
            );
            ctx.draw_text(
                s.sb_muted_notice,
                Rect::new(mr.x + 10.0, mr.y + 5.0, (mr.width - 14.0).max(20.0), 18.0),
                TextStyle::Small,
                Color::WHITE,
                TextAlign::Leading,
                false,
            );
        }

        if let Some(seg) = &self.active_skip_button {
            if !self.sb_skip_btn.rect.is_empty() {
                let r = self.sb_skip_btn.rect;
                let bg = if self.sb_skip_btn.is_pressed() {
                    theme.accent
                } else if self.sb_skip_btn.is_hovered() {
                    Color::from_rgba_u8(36, 36, 36, 242)
                } else {
                    Color::from_rgba_u8(18, 18, 18, 232)
                };
                ctx.fill_rect(r, bg);
                ctx.fill_rect(
                    Rect::new(r.x, r.y, 5.0, r.height),
                    rgb_u32_to_color(seg.category.color()),
                );
                ctx.stroke_rect(
                    r,
                    if self.sb_skip_btn.is_hovered() || self.sb_skip_btn.is_pressed() {
                        theme.accent
                    } else {
                        Color::WHITE.with_alpha(0.45)
                    },
                    1.5,
                );
                ctx.draw_text(
                    &self.sb_skip_btn.label,
                    Rect::new(r.x + 12.0, r.y + 11.0, (r.width - 20.0).max(20.0), 20.0),
                    TextStyle::BodyStrong,
                    Color::WHITE,
                    TextAlign::Center,
                    false,
                );
            }
        }

        if let Some(toast) = &self.skip_undo_toast {
            if !self.sb_toast_rect.is_empty() {
                let tr = self.sb_toast_rect;
                ctx.fill_rect(tr, Color::from_rgba_u8(18, 18, 18, 240));
                ctx.fill_rect(
                    Rect::new(tr.x, tr.y, 5.0, tr.height),
                    rgb_u32_to_color(toast.category.color()),
                );
                ctx.stroke_rect(tr, Color::WHITE.with_alpha(0.35), 1.0);
                let msg = format!(
                    "{} {}",
                    s.sb_skipped_prefix,
                    s.sponsor_category_name(toast.category.l10n_key())
                );
                let text_w = (self.sb_undo_btn.rect.x - tr.x - 20.0).max(60.0);
                ctx.draw_text(
                    &msg,
                    Rect::new(tr.x + 14.0, tr.y + 15.0, text_w, 20.0),
                    TextStyle::Body,
                    Color::WHITE,
                    TextAlign::Leading,
                    false,
                );
                self.sb_undo_btn.render(ctx);
            }
        }

        self.render_captions(ctx);

        if !self.auto_hide.is_visible() {
            return;
        }

        // 2. В полноэкранном режиме — верхняя полупрозрачная полоса с «←» и названием ролика.
        if self.is_fullscreen {
            ctx.fill_rect(self.fs_top_bar_rect, Color::from_rgba_u8(10, 10, 10, 190));
            let back_hov = self.hovered_hud_btn == Some(HudHit::FsBack);
            let back_prs = matches!(self.pressed_hud_btn, Some((HudHit::FsBack, _)));
            let c = self.fs_back_btn_rect.center();
            let r = 19.0;
            if back_prs {
                ctx.fill_circle(c, r, Color::WHITE);
            } else if back_hov {
                ctx.fill_circle(c, r, Color::WHITE.with_alpha(0.18));
            }
            ctx.stroke_circle(c, r, Color::WHITE, 2.0);
            ctx.draw_text(
                "←",
                Rect::new(
                    self.fs_back_btn_rect.x,
                    self.fs_back_btn_rect.y + 9.0,
                    self.fs_back_btn_rect.width,
                    24.0,
                ),
                TextStyle::Subheading,
                if back_prs { Color::BLACK } else { Color::WHITE },
                TextAlign::Center,
                false,
            );
            let title_x = self.fs_back_btn_rect.right() + 14.0;
            ctx.draw_text(
                &self.title(),
                Rect::new(
                    title_x,
                    self.fs_top_bar_rect.y + 18.0,
                    (vr.right() - title_x - 20.0).max(80.0),
                    28.0,
                ),
                TextStyle::Subheading,
                Color::WHITE,
                TextAlign::Leading,
                false,
            );
        }

        // 3. Нижняя полоса управления поверх видео.
        let fade_rect = Rect::new(vr.x, self.hud_bar_rect.y - 24.0, vr.width, 24.0);
        ctx.fill_rect(fade_rect, Color::from_rgba_u8(10, 10, 10, 95));
        ctx.fill_rect(self.hud_bar_rect, Color::from_rgba_u8(10, 10, 10, 210));

        // 4. Дорожка перемотки (`SeekBar`).
        let display_pos = self.seek_bar.display_time(self.position_secs);
        let track_h = if self.seek_bar.is_dragging() || self.seek_bar_hovered {
            6.0
        } else {
            4.0
        };
        let track_y = self.seek_bar.center_y - track_h * 0.5;
        ctx.fill_rect(
            Rect::new(self.seek_bar.x, track_y, self.seek_bar.width, track_h),
            Color::WHITE.with_alpha(0.28),
        );
        if self.duration_secs > 0.0 {
            let buf_x = self
                .seek_bar
                .x_for(self.buffer_status.buffered_end_secs, self.duration_secs);
            let buf_w = (buf_x - self.seek_bar.x).max(0.0);
            if buf_w > 0.5 {
                ctx.fill_rect(
                    Rect::new(self.seek_bar.x, track_y, buf_w, track_h),
                    Color::WHITE.with_alpha(0.45),
                );
            }
            let cur_x = self.seek_bar.x_for(display_pos, self.duration_secs);
            let cur_w = (cur_x - self.seek_bar.x).max(0.0);
            if cur_w > 0.5 {
                ctx.fill_rect(
                    Rect::new(self.seek_bar.x, track_y, cur_w, track_h),
                    theme.accent,
                );
            }
            // Границы глав — тёмные зазоры на дорожке.
            for ch in self.chapters.iter().skip(1) {
                let cx = self.seek_bar.x_for(ch.start, self.duration_secs);
                ctx.fill_rect(
                    Rect::new(cx - 1.0, track_y - 1.0, 2.0, track_h + 2.0),
                    Color::from_rgba_u8(0, 0, 0, 200),
                );
            }
            // Отметки отрезков SponsorBlock на дорожке перемотки (`bar_marks`).
            for (seg_start, seg_end, rgb) in self
                .skip_tracker
                .bar_marks(&self.extras_settings.sponsorblock)
            {
                let sx0 = self.seek_bar.x_for(seg_start, self.duration_secs);
                let sx1 = self.seek_bar.x_for(seg_end, self.duration_secs);
                let max_w = (self.seek_bar.x + self.seek_bar.width - sx0).max(0.0);
                let sw = (sx1 - sx0).max(3.0).min(max_w);
                if sw > 0.5 {
                    ctx.fill_rect(
                        Rect::new(sx0, track_y, sw, track_h),
                        rgb_u32_to_color(rgb).with_alpha(0.92),
                    );
                }
            }
            // Точка «самое интересное» (SponsorBlock Highlight POI).
            if self.extras_settings.sponsorblock.enabled
                && self.extras_settings.sponsorblock.mode(Category::Highlight) != SkipMode::Off
            {
                if let Some(hl_secs) = self.skip_tracker.highlight() {
                    let hx = self.seek_bar.x_for(hl_secs, self.duration_secs);
                    let hl_col = rgb_u32_to_color(Category::Highlight.color());
                    ctx.fill_circle(Point::new(hx, self.seek_bar.center_y), 5.0, hl_col);
                    ctx.stroke_circle(
                        Point::new(hx, self.seek_bar.center_y),
                        5.0,
                        Color::WHITE,
                        1.5,
                    );
                }
            }
            let thumb_r = if self.seek_bar.is_dragging() {
                9.0
            } else if self.seek_bar_hovered {
                8.0
            } else {
                6.5
            };
            ctx.fill_circle(
                Point::new(cur_x, self.seek_bar.center_y),
                thumb_r,
                Color::WHITE,
            );
            ctx.stroke_circle(
                Point::new(cur_x, self.seek_bar.center_y),
                thumb_r,
                theme.accent,
                2.0,
            );

            // Подсказка целевого времени над ползунком при перетаскивании.
            if self.seek_bar.is_dragging() {
                let tip = format_time(display_pos);
                let tip_w = 68.0;
                let tip_h = 24.0;
                let tip_x = (cur_x - tip_w * 0.5)
                    .clamp(vr.x + 8.0, (vr.right() - tip_w - 8.0).max(vr.x + 8.0));
                let tip_y = self.seek_bar.center_y - 38.0;
                let tip_r = Rect::new(tip_x, tip_y, tip_w, tip_h);
                ctx.fill_rect(tip_r, Color::from_rgba_u8(16, 16, 16, 235));
                ctx.stroke_rect(tip_r, theme.accent, 1.0);
                ctx.draw_text(
                    &tip,
                    Rect::new(tip_x, tip_y + 3.0, tip_w, 18.0),
                    TextStyle::Small,
                    Color::WHITE,
                    TextAlign::Center,
                    false,
                );
            }
        }

        // 5. Кнопка Play / Pause (рисуем геометрически — гарантированно без «квадратиков» на Win 8.1).
        self.render_hud_button_bg(ctx, self.play_btn_rect, HudHit::PlayPause, false);
        let is_playing = matches!(
            self.player_state,
            PlayerState::Playing | PlayerState::Buffering
        );
        let pc = self.play_btn_rect.center();
        if is_playing {
            // Две вертикальные полоски паузы (стиль Windows 8.1).
            ctx.fill_rect(Rect::new(pc.x - 6.0, pc.y - 8.0, 4.0, 16.0), Color::WHITE);
            ctx.fill_rect(Rect::new(pc.x + 2.0, pc.y - 8.0, 4.0, 16.0), Color::WHITE);
        } else {
            draw_play_triangle(ctx, pc, 16.0, Color::WHITE);
        }

        // 5a. Громкость: динамик и ползунок.
        self.render_hud_button_bg(ctx, self.volume_btn_rect, HudHit::Volume, false);
        draw_speaker_icon(
            ctx,
            self.volume_btn_rect.center(),
            self.volume,
            Color::WHITE,
        );
        if !self.volume_slider_rect.is_empty() {
            let r = self.volume_slider_rect;
            let cy = r.center().y;
            let (x0, w) = (r.x + 8.0, r.width - 16.0);
            ctx.fill_rect(
                Rect::new(x0, cy - 2.0, w, 4.0),
                Color::WHITE.with_alpha(0.35),
            );
            ctx.fill_rect(Rect::new(x0, cy - 2.0, w * self.volume, 4.0), theme.accent);
            let knob_r = if self.volume_drag.is_some() { 9.0 } else { 7.0 };
            ctx.fill_circle(Point::new(x0 + w * self.volume, cy), knob_r, Color::WHITE);
        }

        // 6. Позиция / длительность (или бейдж эфира).
        let is_live = self
            .streams
            .as_ref()
            .map(|s| s.is_live)
            .unwrap_or(self.card.is_live);
        let mut time_label = if is_live && self.duration_secs <= 0.0 {
            format!("● {}  {}", self.str_live_badge, format_time(display_pos))
        } else {
            format_position(display_pos, self.duration_secs)
        };
        if let Some(ch) = yt_core::captions::chapter_at(&self.chapters, display_pos) {
            if !ch.title.is_empty() {
                time_label.push_str(" · ");
                time_label.push_str(&ch.title);
            }
        }
        // Время и название главы — строго в своей области (не наезжать на «CC» и качество).
        ctx.push_clip(self.time_rect);
        ctx.draw_text(
            &time_label,
            Rect::new(
                self.time_rect.x,
                self.time_rect.y,
                self.time_rect.width + 400.0,
                self.time_rect.height,
            ),
            TextStyle::Body,
            Color::WHITE,
            TextAlign::Leading,
            false,
        );
        ctx.pop_clip();

        // 6a. Кнопка субтитров «CC» (подсвечена, если субтитры включены).
        if !self.cc_btn_rect.is_empty() {
            let popup_cc = self.quality_menu_open && self.popup_captions;
            self.render_hud_button_bg(ctx, self.cc_btn_rect, HudHit::Captions, popup_cc);
            let r = self.cc_btn_rect;
            let badge = Rect::new(r.x + 8.0, r.y + 10.0, r.width - 16.0, r.height - 20.0);
            if self.caption_active.is_some() {
                ctx.fill_rect(badge, Color::WHITE);
            } else {
                ctx.stroke_rect(badge, Color::WHITE, 1.5);
            }
            ctx.draw_text(
                "CC",
                Rect::new(badge.x, badge.y + 2.0, badge.width, badge.height - 2.0),
                TextStyle::Badge,
                if self.caption_active.is_some() {
                    Color::BLACK
                } else {
                    Color::WHITE
                },
                TextAlign::Center,
                false,
            );
        }

        // 7. Кнопка качества с кодеком («720p · H.264 ▴»).
        self.render_hud_button_bg(
            ctx,
            self.quality_btn_rect,
            HudHit::Quality,
            self.quality_menu_open && !self.popup_captions,
        );
        let q_text = self.quality_button_label();
        ctx.draw_text(
            &q_text,
            Rect::new(
                self.quality_btn_rect.x + 8.0,
                self.quality_btn_rect.y + 11.0,
                (self.quality_btn_rect.width - 16.0).max(16.0),
                20.0,
            ),
            TextStyle::Small,
            Color::WHITE,
            TextAlign::Center,
            false,
        );

        // 8. Кнопка полного экрана (геометрические уголки — чётко на Windows 8.1 без зависимости от глифов шрифта).
        self.render_hud_button_bg(ctx, self.fullscreen_btn_rect, HudHit::Fullscreen, false);
        draw_fullscreen_icon(ctx, self.fullscreen_btn_rect.center(), self.is_fullscreen);

        // 9. Всплывающее меню выбора качества.
        if self.quality_menu_open && !self.quality_popup_rect.is_empty() {
            let pr = self.quality_popup_rect;
            ctx.fill_rect(pr, Color::from_rgba_u8(20, 20, 20, 245));
            ctx.stroke_rect(pr, theme.border_strong, 1.5);
            let heading = if self.popup_captions {
                metro_ui::strings(self.lang).captions_heading.to_string()
            } else {
                self.str_quality_heading.clone()
            };
            ctx.draw_text(
                &heading,
                Rect::new(pr.x + 14.0, pr.y + 8.0, pr.width - 28.0, 20.0),
                TextStyle::Small,
                theme.text_secondary,
                TextAlign::Leading,
                false,
            );
            ctx.draw_line(
                Point::new(pr.x, pr.y + 33.0),
                Point::new(pr.right(), pr.y + 33.0),
                theme.border,
                1.0,
            );

            for (idx, item_rect) in self.quality_item_rects.iter().enumerate() {
                if idx >= self.popup_len() {
                    break;
                }
                let is_active = self.popup_item_active(idx);
                let is_hov = self.hovered_quality_idx == Some(idx);
                let is_prs = matches!(self.pressed_quality_idx, Some((i, _)) if i == idx);
                if is_prs {
                    ctx.fill_rect(*item_rect, theme.accent.with_alpha(0.55));
                } else if is_hov {
                    ctx.fill_rect(*item_rect, Color::WHITE.with_alpha(0.14));
                } else if is_active {
                    ctx.fill_rect(*item_rect, theme.accent.with_alpha(0.22));
                }
                if is_active {
                    ctx.fill_rect(
                        Rect::new(item_rect.x, item_rect.y, 4.0, item_rect.height),
                        theme.accent,
                    );
                }
                let lbl = self.popup_item_label(idx);
                ctx.draw_text(
                    &lbl,
                    Rect::new(
                        item_rect.x + 14.0,
                        item_rect.y + 10.0,
                        (item_rect.width - 42.0).max(20.0),
                        20.0,
                    ),
                    if is_active {
                        TextStyle::BodyStrong
                    } else {
                        TextStyle::Body
                    },
                    Color::WHITE,
                    TextAlign::Leading,
                    false,
                );
                if is_active {
                    ctx.fill_circle(
                        Point::new(item_rect.right() - 16.0, item_rect.center().y),
                        4.5,
                        theme.accent,
                    );
                }
            }
        }
    }

    fn render_hud_button_bg(
        &self,
        ctx: &mut RenderContext<'_>,
        rect: Rect,
        hit: HudHit,
        selected: bool,
    ) {
        let theme = *ctx.theme();
        let hovered = self.hovered_hud_btn == Some(hit);
        let pressed = matches!(self.pressed_hud_btn, Some((h, _)) if h == hit);
        if pressed {
            ctx.fill_rect(rect, theme.accent);
        } else if selected {
            ctx.fill_rect(rect, theme.accent.with_alpha(0.65));
        } else if hovered {
            ctx.fill_rect(rect, Color::WHITE.with_alpha(0.18));
        }
        if hit == HudHit::Quality {
            ctx.stroke_rect(
                rect,
                if selected || hovered {
                    theme.accent
                } else {
                    Color::WHITE.with_alpha(0.32)
                },
                1.0,
            );
        }
    }

    fn render_video_state_overlays(&self, ctx: &mut RenderContext<'_>) {
        let vr = self.video_rect;

        // 1. Загрузка до первого кадра («Готовлю видео…» + ProgressRing поверх постера).
        if !self.first_frame_ready {
            if !self.swapchain_attached {
                let thumb_url = video_thumb(&self.card.id, ThumbSize::High);
                let key = ImageKey::new(
                    thumb_url,
                    (vr.width * ctx.dpi_scale()).round().max(160.0) as u32,
                    (vr.height * ctx.dpi_scale()).round().max(90.0) as u32,
                );
                if !ctx.draw_image(vr, &key) {
                    ctx.fill_rect(vr, Color::BLACK);
                }
            }
            ctx.fill_rect(vr, Color::from_rgba_u8(0, 0, 0, 155));
            self.loading_ring.render(ctx);
            ctx.draw_text(
                &self.str_preparing,
                Rect::new(
                    vr.x + 24.0,
                    self.loading_ring.rect.bottom() + 14.0,
                    (vr.width - 48.0).max(120.0),
                    26.0,
                ),
                TextStyle::Body,
                Color::WHITE,
                TextAlign::Center,
                false,
            );
            return;
        }

        // 3. Буферизация во время воспроизведения.
        if self.player_state == PlayerState::Buffering {
            let cx = vr.x + vr.width * 0.5;
            let cy = vr.y + vr.height * 0.5;
            ctx.fill_rect(
                Rect::new(cx - 96.0, cy - 48.0, 192.0, 96.0),
                Color::from_rgba_u8(12, 12, 12, 175),
            );
            self.buffering_ring.render(ctx);
            ctx.draw_text(
                &self.str_buffering,
                Rect::new(
                    cx - 90.0,
                    self.buffering_ring.rect.bottom() + 6.0,
                    180.0,
                    22.0,
                ),
                TextStyle::Small,
                Color::WHITE,
                TextAlign::Center,
                false,
            );
            return;
        }

        // 4. Видео завершено — кнопка «Посмотреть снова».
        if self.player_state == PlayerState::Ended {
            ctx.fill_rect(vr, Color::from_rgba_u8(0, 0, 0, 130));
            self.replay_btn.render(ctx);
        }
    }

    fn render_error_overlay(&self, ctx: &mut RenderContext<'_>, message: &str) {
        let theme = *ctx.theme();
        let vr = self.video_rect;
        ctx.fill_rect(vr, Color::from_rgba_u8(18, 18, 18, 245));
        ctx.stroke_rect(vr, theme.border, 1.0);
        let cx = vr.x + vr.width * 0.5;
        let cy = vr.y + vr.height * 0.5;
        if self.updating_engine {
            self.loading_ring.render(ctx);
            ctx.draw_text(
                &self.str_updating_engine,
                Rect::new(
                    vr.x + 24.0,
                    self.loading_ring.rect.bottom() + 14.0,
                    (vr.width - 48.0).max(120.0),
                    26.0,
                ),
                TextStyle::Body,
                Color::WHITE,
                TextAlign::Center,
                false,
            );
            return;
        }
        ctx.stroke_circle(Point::new(cx, cy - 82.0), 26.0, theme.danger, 2.0);
        ctx.draw_text(
            "!",
            Rect::new(cx - 24.0, cy - 97.0, 48.0, 30.0),
            TextStyle::SectionTitle,
            theme.danger,
            TextAlign::Center,
            false,
        );
        let max_w = (vr.width - 64.0).clamp(220.0, 560.0);
        let tx = cx - max_w * 0.5;
        ctx.draw_text(
            &self.str_error_heading,
            Rect::new(tx, cy - 46.0, max_w, 34.0),
            TextStyle::Subheading,
            Color::WHITE,
            TextAlign::Center,
            false,
        );
        ctx.draw_text(
            message,
            Rect::new(tx, cy - 8.0, max_w, 46.0),
            TextStyle::Body,
            theme.text_secondary,
            TextAlign::Center,
            true,
        );
        self.error_action_btn.render(ctx);
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        let now_ms = self.now_ms();
        let mem = platform::query_memory_stats();
        let ws_mib = mem.map(|m| m.working_set_mib()).unwrap_or(0.0);
        let peak_mib = mem.map(|m| m.peak_working_set_mib()).unwrap_or(0.0);
        let commit_mib = mem.map(|m| m.commit_mib()).unwrap_or(0.0);

        match step {
            // Совместимость со сквозным тестом навигации 1.B3 (`--shell-selftest`).
            SelftestStep::VideoToChannel => {
                let has_channel = !self.channel_id().is_empty();
                if (has_channel && ticks >= 4) || ticks >= 20 {
                    if has_channel {
                        platform::logging::info(&format!(
                            "selftest_stage=video_to_channel id={} channel={}",
                            self.card.id,
                            self.channel_id()
                        ));
                        st.set_step(SelftestStep::ChannelVideos);
                        self.open_channel(ctx);
                    } else {
                        st.set_step(SelftestStep::BackToSearch);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::BackToVideo if ticks >= 2 => {
                st.set_step(SelftestStep::BackToSearch);
                ctx.go_back();
            }

            // 1.A3 сценарий (`--video-selftest`): видео 1 → перемотка → качество → полный экран → назад → видео 2 → главная → повторный вход из истории → 10 переходов.
            SelftestStep::Video1Play => {
                if self.error.is_some() {
                    platform::logging::warn(&format!(
                        "selftest_stage=video_playing error={:?} id={}",
                        self.error, self.card.id
                    ));
                    st.set_step(SelftestStep::VideoBackToSearchForSecond);
                    ctx.go_back();
                    return;
                }
                if self.first_frame_ready && self.player_state == PlayerState::Playing {
                    if !self.selftest_logged_play {
                        self.selftest_logged_play = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        ctx.request_redraw();
                        let q = self
                            .active_quality
                            .as_ref()
                            .map(|o| o.label(&self.str_progressive_suffix))
                            .unwrap_or_default();
                        let height = self.active_quality.as_ref().map(|o| o.height).unwrap_or(0);
                        st.record_video1_play(height, ws_mib, peak_mib);
                        platform::logging::info(&format!(
                            "selftest_stage=video_playing id={} quality=\"{}\" mode={:?} pos={:.2} dur={:.1} ws_mib={:.2} peak_mib={:.2}",
                            self.card.id, q, self.playback_mode, self.position_secs, self.duration_secs, ws_mib, peak_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 10
                    {
                        // Перематываем примерно на 30% ролика (с запасом > 30 с до конца), чтобы
                        // проверить глубокую перемотку MSE, видимую полоску прогресса и продолжение из истории.
                        let dur = self.duration_secs;
                        let target = if dur >= 120.0 {
                            (dur * 0.30).clamp(45.0, dur - 40.0)
                        } else if dur > 50.0 {
                            (dur - 38.0).max(10.0)
                        } else {
                            (dur * 0.35).clamp(5.0, 20.0)
                        };
                        self.selftest_seek_target = Some(target);
                        self.selftest_stage_logged_tick = None;
                        self.apply_hud_command(ctx, HudCommand::SeekTo(target), now_ms);
                        st.set_step(SelftestStep::Video1Seek);
                    }
                } else if ticks >= 180 {
                    platform::logging::warn("selftest_stage=video_playing timeout");
                    st.set_step(SelftestStep::VideoBackToSearchForSecond);
                    ctx.go_back();
                }
            }
            SelftestStep::Video1Seek => {
                let target = self.selftest_seek_target.unwrap_or(30.0);
                let reached = self.position_secs >= (target - 6.0).max(0.0)
                    && self.player_state == PlayerState::Playing;
                if (reached || ticks >= 40) && !self.selftest_logged_seek {
                    self.selftest_logged_seek = true;
                    self.selftest_stage_logged_tick = Some(ticks);
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                    st.record_video1_seek(self.position_secs);
                    platform::logging::info(&format!(
                        "selftest_stage=video_seeked id={} target={:.1} pos={:.2} dur={:.1} ws_mib={:.2}",
                        self.card.id, target, self.position_secs, self.duration_secs, ws_mib
                    ));
                }
                if self.selftest_logged_seek
                    && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks)) >= 10
                {
                    self.auto_hide.activity(now_ms);
                    self.quality_menu_open = true;
                    self.popup_captions = false;
                    self.layout_quality_popup();
                    self.selftest_stage_logged_tick = None;
                    ctx.request_redraw();
                    st.set_step(SelftestStep::Video1QualityMenu);
                }
            }
            SelftestStep::Video1QualityMenu => {
                if !self.selftest_logged_qmenu && ticks >= 2 {
                    self.selftest_logged_qmenu = true;
                    self.selftest_stage_logged_tick = Some(ticks);
                    let cur = self
                        .active_quality
                        .as_ref()
                        .map(|o| o.label(&self.str_progressive_suffix))
                        .unwrap_or_default();
                    platform::logging::info(&format!(
                        "selftest_stage=video_quality_menu count={} current=\"{}\"",
                        self.available_qualities.len(),
                        cur
                    ));
                }
                if self.selftest_logged_qmenu
                    && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks)) >= 10
                {
                    self.selftest_stage_logged_tick = None;
                    let cur_h = self.active_quality.as_ref().map(|o| o.height).unwrap_or(0);
                    let target_opt = self
                        .available_qualities
                        .iter()
                        .find(|o| !o.progressive && o.height == 360 && o.height != cur_h)
                        .or_else(|| {
                            self.available_qualities
                                .iter()
                                .find(|o| !o.progressive && o.height != cur_h)
                        })
                        .or_else(|| {
                            self.available_qualities
                                .iter()
                                .find(|o| Some(*o) != self.active_quality.as_ref())
                        })
                        .cloned();
                    if let Some(opt) = target_opt {
                        self.selftest_switch_before_pos = Some(self.position_secs);
                        self.selftest_target_quality =
                            Some(opt.label(&self.str_progressive_suffix));
                        self.select_quality(ctx, opt);
                        st.set_step(SelftestStep::Video1QualitySwitch);
                    } else {
                        self.quality_menu_open = false;
                        self.apply_hud_command(ctx, HudCommand::ToggleFullscreen, now_ms);
                        st.set_step(SelftestStep::Video1Fullscreen);
                    }
                }
            }
            SelftestStep::Video1QualitySwitch => {
                let ready = self.first_frame_ready && self.player_state == PlayerState::Playing;
                if (ready || ticks >= 60) && !self.selftest_logged_qswitch {
                    self.selftest_logged_qswitch = true;
                    self.selftest_stage_logged_tick = Some(ticks);
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                    let before = self.selftest_switch_before_pos.unwrap_or(0.0);
                    let after = self.position_secs;
                    let q = self
                        .active_quality
                        .as_ref()
                        .map(|o| o.label(&self.str_progressive_suffix))
                        .unwrap_or_default();
                    st.record_video1_quality_switched(q.clone(), (after - before).abs());
                    platform::logging::info(&format!(
                        "selftest_stage=video_quality_switched id={} target=\"{}\" actual=\"{}\" before_pos={:.2} after_pos={:.2} drift={:+.2} ws_mib={:.2}",
                        self.card.id,
                        self.selftest_target_quality.as_deref().unwrap_or(""),
                        q,
                        before,
                        after,
                        after - before,
                        ws_mib
                    ));
                }
                if self.selftest_logged_qswitch
                    && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks)) >= 14
                {
                    self.selftest_stage_logged_tick = None;
                    self.apply_hud_command(ctx, HudCommand::ToggleFullscreen, now_ms);
                    st.set_step(SelftestStep::Video1Fullscreen);
                }
            }
            SelftestStep::Video1Fullscreen => {
                if ctx.is_fullscreen() && ticks >= 4 && !self.selftest_logged_fs {
                    self.selftest_logged_fs = true;
                    self.selftest_stage_logged_tick = Some(ticks);
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                    st.record_video1_fullscreen(true);
                    platform::logging::info(&format!(
                        "selftest_stage=video_fullscreen id={} size={}x{} pos={:.2} ws_mib={:.2}",
                        self.card.id,
                        self.size.width.round() as u32,
                        self.size.height.round() as u32,
                        self.position_secs,
                        ws_mib
                    ));
                }
                if (self.selftest_logged_fs
                    && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks)) >= 14)
                    || ticks >= 36
                {
                    self.selftest_stage_logged_tick = None;
                    self.apply_hud_command(ctx, HudCommand::ExitFullscreenOrBack, now_ms);
                    st.set_step(SelftestStep::Video1ExitFullscreen);
                }
            }
            SelftestStep::Video1ExitFullscreen => {
                if !ctx.is_fullscreen() && ticks >= 3 {
                    // Фиксируем позицию видео 1 для последующей проверки продолжения из истории.
                    self.save_history_if_started(ctx);
                    st.record_video1_saved_pos(
                        self.card.id.clone(),
                        self.position_secs,
                        self.duration_secs,
                    );
                    st.set_step(SelftestStep::VideoBackToSearchForSecond);
                    ctx.go_back();
                }
            }
            SelftestStep::Video2Play => {
                if self.error.is_some() || ticks >= 180 {
                    platform::logging::warn(&format!(
                        "selftest_stage=video_second failed_or_timeout id={} err={:?}",
                        self.card.id, self.error
                    ));
                    st.set_step(SelftestStep::VideoBackToSearchForHome);
                    ctx.go_back();
                    return;
                }
                if self.first_frame_ready && self.player_state == PlayerState::Playing {
                    if !self.selftest_second_seeked {
                        self.selftest_second_seeked = true;
                        if self.duration_secs > 90.0 && self.position_secs < 15.0 {
                            let target2 =
                                (self.duration_secs * 0.45).clamp(25.0, self.duration_secs - 40.0);
                            self.apply_hud_command(ctx, HudCommand::SeekTo(target2), now_ms);
                        }
                        self.selftest_stage_logged_tick = Some(ticks);
                    } else if !self.selftest_logged_second
                        && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                            >= 3
                    {
                        self.selftest_logged_second = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        ctx.request_redraw();
                        let q = self
                            .active_quality
                            .as_ref()
                            .map(|o| o.label(&self.str_progressive_suffix))
                            .unwrap_or_default();
                        st.record_video2_play(ws_mib, peak_mib);
                        platform::logging::info(&format!(
                            "selftest_stage=video_second id={} quality=\"{}\" pos={:.2} dur={:.1} ws_mib={:.2} peak_mib={:.2}",
                            self.card.id, q, self.position_secs, self.duration_secs, ws_mib, peak_mib
                        ));
                    } else if self.selftest_logged_second
                        && ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                            >= 10
                    {
                        self.save_history_if_started(ctx);
                        st.set_step(SelftestStep::VideoBackToSearchForHome);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::VideoResumeCheck => {
                if self.error.is_some() || ticks >= 120 {
                    platform::logging::warn(&format!(
                        "selftest_stage=video_resumed failed_or_timeout id={}",
                        self.card.id
                    ));
                    st.set_step(SelftestStep::VideoLeakEnterSearch);
                    ctx.go_back();
                    return;
                }
                if self.first_frame_ready && self.player_state == PlayerState::Playing {
                    if !self.selftest_logged_resume {
                        self.selftest_logged_resume = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        ctx.request_redraw();
                        let expected = st.video1_expected_resume_pos();
                        let actual = self.position_secs;
                        let ok = expected > 1.0
                            && actual >= (expected - 10.0).max(0.0)
                            && actual <= expected + 20.0;
                        st.record_resume_check(expected, actual, ok);
                        platform::logging::info(&format!(
                            "selftest_stage=video_resumed id={} expected_pos={:.2} actual_pos={:.2} ok={} ws_mib={:.2}",
                            self.card.id, expected, actual, ok, ws_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 10
                    {
                        st.set_step(SelftestStep::VideoLeakEnterSearch);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::VideoLeakInVideo => {
                if self.first_frame_ready && self.player_state == PlayerState::Playing {
                    self.selftest_stage_logged_tick.get_or_insert(ticks);
                }
                let played_enough = self
                    .selftest_stage_logged_tick
                    .map(|t0| ticks.saturating_sub(t0) >= 5)
                    .unwrap_or(false);
                let done = played_enough || self.error.is_some() || ticks >= 100;
                if done && !self.selftest_leak_recorded {
                    self.selftest_leak_recorded = true;
                    let cycle = st.leak_current_cycle();
                    let q = self
                        .active_quality
                        .as_ref()
                        .map(|o| o.label(&self.str_progressive_suffix))
                        .unwrap_or_default();
                    st.record_leak_video_sample(ws_mib, peak_mib, commit_mib);
                    platform::logging::info(&format!(
                        "video_leak_video cycle={} id={} quality=\"{}\" state={:?} ws_mib={:.2} commit_mib={:.2} peak_mib={:.2}",
                        cycle, self.card.id, q, self.player_state, ws_mib, commit_mib, peak_mib
                    ));
                    st.set_step(SelftestStep::VideoLeakOnSearch);
                    ctx.go_back();
                }
            }
            SelftestStep::ExtrasWaitVideo => {
                if self.error.is_some() || ticks >= 280 {
                    platform::logging::warn(&format!(
                        "selftest_stage=extras_video_loaded failed_or_timeout id={} err={:?}",
                        self.card.id, self.error
                    ));
                    st.finish_extras_flow(false);
                    ctx.request_exit();
                    return;
                }
                let extras_ready = self.sponsor_fetched
                    && self.votes_fetched
                    && (self.branding_fetched || !self.extras_settings.dearrow_titles);
                if self.first_frame_ready
                    && self.player_state == PlayerState::Playing
                    && extras_ready
                {
                    if !self.selftest_extras_logged_load {
                        self.selftest_extras_logged_load = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        self.sync_sb_overlay_rects();
                        ctx.request_redraw();
                        let marks = self
                            .skip_tracker
                            .bar_marks(&self.extras_settings.sponsorblock)
                            .len();
                        let ryd_ok = self.votes.is_some();
                        let dearrow_ok = self.active_dearrow_title().is_some();
                        st.record_extras_loaded(ryd_ok, dearrow_ok);
                        // Находим первый auto-отрезок (Sponsor) и первый button-отрезок (SelfPromo/Interaction).
                        self.selftest_extras_target_auto = self
                            .skip_tracker
                            .segments()
                            .iter()
                            .find(|s| {
                                s.action == yt_core::extras::sponsorblock::ActionType::Skip
                                    && self.extras_settings.sponsorblock.mode(s.category)
                                        == SkipMode::Auto
                                    && s.len() >= 2.0
                            })
                            .cloned();
                        self.selftest_extras_target_btn = self
                            .skip_tracker
                            .segments()
                            .iter()
                            .find(|s| {
                                s.action == yt_core::extras::sponsorblock::ActionType::Skip
                                    && self.extras_settings.sponsorblock.mode(s.category)
                                        == SkipMode::Button
                                    && s.len() >= 2.0
                            })
                            .cloned();
                        platform::logging::info(&format!(
                            "selftest_stage=extras_video_loaded id={} title=\"{}\" orig=\"{}\" dearrow={} votes={:?} segs={} bar_marks={} ws_mib={:.2}",
                            self.card.id,
                            self.title(),
                            self.original_title(),
                            dearrow_ok,
                            self.votes,
                            self.skip_tracker.segments().len(),
                            marks,
                            ws_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 10
                    {
                        self.selftest_stage_logged_tick = None;
                        if let Some(seg) = self.selftest_extras_target_auto.clone() {
                            let target = (seg.start + 1.0).min((seg.end - 0.5).max(seg.start));
                            self.apply_hud_command(ctx, HudCommand::SeekTo(target), now_ms);
                            st.set_step(SelftestStep::ExtrasAutoSkip);
                        } else if let Some(seg) = self.selftest_extras_target_btn.clone() {
                            let target = (seg.start + 1.0).min((seg.end - 0.5).max(seg.start));
                            self.apply_hud_command(ctx, HudCommand::SeekTo(target), now_ms);
                            st.set_step(SelftestStep::ExtrasSkipButton);
                        } else {
                            st.set_step(SelftestStep::ExtrasSettings);
                            let s = ctx.strings();
                            ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                        }
                    }
                }
            }
            SelftestStep::ExtrasAutoSkip => {
                if let Some(toast) = self.skip_undo_toast.clone() {
                    if !self.selftest_extras_autoskip_logged {
                        self.selftest_extras_autoskip_logged = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        self.sync_sb_overlay_rects();
                        ctx.request_redraw();
                        st.record_extras_autoskip(true);
                        platform::logging::info(&format!(
                            "selftest_stage=extras_autoskip id={} cat={:?} pos={:.2} undo_to={:.2} ws_mib={:.2}",
                            self.card.id, toast.category, self.position_secs, toast.undo_to_secs, ws_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 8
                    {
                        self.selftest_stage_logged_tick = None;
                        self.undo_last_autoskip(ctx);
                        st.set_step(SelftestStep::ExtrasUndo);
                    }
                } else if ticks >= 80 {
                    platform::logging::warn("selftest_stage=extras_autoskip timeout");
                    st.record_extras_autoskip(false);
                    st.set_step(SelftestStep::ExtrasSettings);
                    let s = ctx.strings();
                    ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                }
            }
            SelftestStep::ExtrasUndo => {
                let Some(seg) = self.selftest_extras_target_auto.clone() else {
                    st.set_step(SelftestStep::ExtrasSettings);
                    let s = ctx.strings();
                    ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                    return;
                };
                let back_inside = self.position_secs >= (seg.start - 3.0).max(0.0)
                    && self.position_secs < seg.end - 1.0
                    && self.skip_undo_toast.is_none();
                if (back_inside && ticks >= 8) || ticks >= 32 {
                    if !self.selftest_extras_undo_logged {
                        self.selftest_extras_undo_logged = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        self.sync_sb_overlay_rects();
                        ctx.request_redraw();
                        st.record_extras_undo(back_inside);
                        platform::logging::info(&format!(
                            "selftest_stage=extras_undo id={} pos={:.2} seg_start={:.2} ok={} ws_mib={:.2}",
                            self.card.id, self.position_secs, seg.start, back_inside, ws_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 6
                    {
                        self.selftest_stage_logged_tick = None;
                        if let Some(bseg) = self.selftest_extras_target_btn.clone() {
                            let target = (bseg.start + 1.0).min((bseg.end - 0.5).max(bseg.start));
                            self.apply_hud_command(ctx, HudCommand::SeekTo(target), now_ms);
                            st.set_step(SelftestStep::ExtrasSkipButton);
                        } else {
                            st.set_step(SelftestStep::ExtrasSettings);
                            let s = ctx.strings();
                            ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                        }
                    }
                }
            }
            SelftestStep::ExtrasSkipButton => {
                if let Some(seg) = self.active_skip_button.clone() {
                    if !self.selftest_extras_btn_logged {
                        self.selftest_extras_btn_logged = true;
                        self.selftest_stage_logged_tick = Some(ticks);
                        self.auto_hide.activity(now_ms);
                        self.sync_sb_overlay_rects();
                        ctx.request_redraw();
                        st.record_extras_skip_button(true);
                        platform::logging::info(&format!(
                            "selftest_stage=extras_skip_button id={} cat={:?} pos={:.2} label=\"{}\" ws_mib={:.2}",
                            self.card.id, seg.category, self.position_secs, self.sb_skip_btn.label, ws_mib
                        ));
                    } else if ticks.saturating_sub(self.selftest_stage_logged_tick.unwrap_or(ticks))
                        >= 8
                    {
                        self.selftest_stage_logged_tick = None;
                        self.activate_skip_button(ctx);
                        st.set_step(SelftestStep::ExtrasSettings);
                        let s = ctx.strings();
                        ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                    }
                } else if ticks >= 80 {
                    platform::logging::warn("selftest_stage=extras_skip_button timeout");
                    st.record_extras_skip_button(false);
                    st.set_step(SelftestStep::ExtrasSettings);
                    let s = ctx.strings();
                    ctx.navigate(Box::new(SettingsPage::with_selftest(s, Some(st))));
                }
            }
            _ => {}
        }
    }

    fn layout_below_video(&mut self) {
        if self.is_fullscreen || self.video_rect.is_empty() {
            return;
        }
        let left = page_left_margin(self.size.width);
        let right_pad = 40.0;
        let usable_w = (self.size.width - left - right_pad).max(460.0);
        let left_w = (usable_w * 0.63).clamp(360.0, 840.0);

        let mut y = self.video_rect.bottom() + 8.0;
        self.title_rect = Rect::new(left, y, left_w, 26.0);
        y = self.title_rect.bottom() + 4.0;

        if self.active_full_video_category().is_some() {
            self.full_video_badge_rect = Rect::new(left, y, left_w, 22.0);
            y = self.full_video_badge_rect.bottom() + 4.0;
        } else {
            self.full_video_badge_rect = Rect::default();
        }

        // «Подписаться» — справа от строки просмотров и оценок.
        let sub_w = if self.subscribable_channel().is_some() {
            190.0
        } else {
            0.0
        };
        let info_w = if sub_w > 0.0 {
            (left_w - sub_w - 12.0).max(160.0)
        } else {
            left_w
        };
        let meta_y = y;
        self.subscribe_btn.set_rect(if sub_w > 0.0 {
            Rect::new(left + left_w - sub_w, meta_y + 2.0, sub_w, 40.0)
        } else {
            Rect::default()
        });

        self.meta_rect = Rect::new(left, y, info_w, 20.0);
        y = self.meta_rect.bottom() + 6.0;

        if self.has_visible_votes() {
            self.votes_rect = Rect::new(left, y, info_w, 42.0);
            y = self.votes_rect.bottom() + 8.0;
        } else {
            self.votes_rect = Rect::default();
            y += 4.0;
        }
        if sub_w > 0.0 {
            y = y.max(meta_y + 50.0);
        }

        // Ряд действий аккаунта (оценка, «Смотреть позже») — только после входа.
        if self.account_mode != AccountMode::None {
            let w = ((left_w - 24.0) / 3.0).clamp(120.0, 200.0);
            self.like_btn.set_rect(Rect::new(left, y, w, 40.0));
            self.dislike_btn
                .set_rect(Rect::new(left + w + 12.0, y, w, 40.0));
            self.watch_later_btn
                .set_rect(if self.account_mode == AccountMode::Cookies {
                    Rect::new(left + (w + 12.0) * 2.0, y, w, 40.0)
                } else {
                    Rect::default()
                });
            y += 48.0;
        } else {
            self.like_btn.set_rect(Rect::default());
            self.dislike_btn.set_rect(Rect::default());
            self.watch_later_btn.set_rect(Rect::default());
        }

        // Ширина кнопок «Описание» и «Комментарии» — по длине подписи (оценка: в раскладке
        // нет измерения текста), канал получает остаток (длинное имя канала обрезается).
        let est = |t: &str| t.chars().count() as f32 * 8.6 + 40.0;
        let desc_w = est(&self.str_desc_more)
            .max(est(&self.str_desc_less))
            .clamp(120.0, 250.0);
        let cm_w = est(&self.comments_btn.label).clamp(120.0, 200.0);
        let ch_btn_w = (left_w - desc_w - cm_w - 24.0).clamp(150.0, 340.0);
        self.open_channel_btn
            .set_rect(Rect::new(left, y, ch_btn_w, 42.0));

        let desc_btn_x = self.open_channel_btn.rect.right() + 12.0;
        self.desc_toggle_btn
            .set_rect(Rect::new(desc_btn_x, y, desc_w, 42.0));
        // Комментарии (4.3): загружаются только по нажатию, на отдельной странице.
        self.comments_btn.set_rect(Rect::new(
            self.desc_toggle_btn.rect.right() + 12.0,
            y,
            cm_w,
            42.0,
        ));

        let prev_top = y + 48.0;
        let prev_h = (self.size.height - prev_top - 8.0).max(0.0);
        self.desc_preview_rect = Rect::new(left, prev_top, left_w, prev_h);
    }
}

impl Page for VideoPage {
    fn title(&self) -> String {
        self.active_dearrow_title()
            .unwrap_or_else(|| self.original_title())
            .to_string()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        self.active = true;
        self.is_fullscreen = ctx.is_fullscreen();
        self.lang = ctx.lang();
        let new_settings = services::settings().clone();
        if new_settings.sponsorblock != self.extras_settings.sponsorblock {
            // Если пользователь поменял категории SponsorBlock в «Настройках», перечитаем отрезки.
            self.sponsor_fetched = false;
        }
        self.extras_settings = new_settings;
        self.str_subscribe = ctx.strings().channel_subscribe.to_string();
        self.str_subscribed = ctx.strings().channel_subscribed.to_string();
        self.sync_subscribe_btn();
        let mode = services::account_mode();
        if mode != self.account_mode {
            self.account_mode = mode;
            // Через Google узнаём свою оценку (через cookies её не видно — считаем «нет»).
            if mode == AccountMode::OAuth && !self.card.id.is_empty() {
                self.my_rating_ticket = Some(services::request(
                    ctx,
                    DataRequest::Rating(self.card.id.clone()),
                ));
            }
            self.layout_below_video();
        }
        self.sync_account_btns();
        let s = ctx.strings();
        self.sync_strings(s);

        let now_ms = self.now_ms();
        self.auto_hide.activity(now_ms);
        self.last_history_save_ms = now_ms;

        // 1. Читаем предыдущую позицию из истории ДО записи текущего визита (чтобы не затереть прогресс!).
        if !self.recorded_initial_history {
            self.recorded_initial_history = true;
            if self.is_shell_nav_selftest() {
                // Для 1.B3 навигационного самотеста записываем тестовый прогресс 40% (как в VideoStubPage).
                services::record_view(ctx, &self.card, 240.0, 600.0);
            } else {
                let prev = services::history()
                    .get(&self.card.id)
                    .map(|e| (e.position_secs, e.duration_secs));
                self.initial_history_entry = prev;
                self.resume_from_history_pending = prev.is_some();
                let (pos, dur) = prev.unwrap_or((0.0, 0.0));
                if !self.card.title.is_empty() {
                    services::record_view(ctx, &self.card, pos, dur);
                }
            }
        }

        // 2. Запрашиваем метаданные и «Далее» (InnerTube), а также дополнения сообщества (5.1).
        if self.details.is_none() && self.details_ticket.is_none() {
            let ticket = services::request(ctx, DataRequest::Video(self.card.id.clone()));
            self.details_ticket = Some(ticket);
        }
        if self.extras_settings.sponsorblock.enabled
            && !self.sponsor_fetched
            && self.sponsor_ticket.is_none()
        {
            self.sponsor_ticket = Some(services::request(
                ctx,
                DataRequest::SponsorSegments(self.card.id.clone()),
            ));
        }
        if self.extras_settings.show_dislikes && !self.votes_fetched && self.votes_ticket.is_none()
        {
            self.votes_ticket = Some(services::request(
                ctx,
                DataRequest::Votes(self.card.id.clone()),
            ));
        }
        if self.extras_settings.dearrow_titles {
            if let Some(cached) = services::cached_dearrow_title(&self.card.id) {
                self.dearrow_title = cached;
                self.branding_fetched = true;
            } else if !self.branding_fetched && self.branding_ticket.is_none() {
                self.branding_ticket = Some(services::request(
                    ctx,
                    DataRequest::Branding(self.card.id.clone()),
                ));
            }
        }
        if !self.related_cards.is_empty() {
            self.related_dearrow_last_range = 0..0;
            let _ = dearrow_ui::sync_list_titles(ctx, &self.related_cards, &mut self.related_list);
        }

        // 3. Создаём плеер и запускаем извлечение потоков сразу при открытии (не дожидаясь Play).
        if !self.is_shell_nav_selftest() {
            ctx.schedule_timer(HUD_TICK_TIMER_ID, 100);
            if self.ensure_player(ctx) {
                if let Some(cached_streams) = self.streams.clone() {
                    self.open_streams_in_player(ctx, cached_streams);
                } else if self.streams_ticket.is_none() && self.error.is_none() {
                    self.start_streams_extract(ctx, false);
                }
            }
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.active = false;
        self.tap_detector.reset();
        self.seek_bar.cancel();
        self.quality_menu_open = false;
        self.video_press = None;
        self.pressed_hud_btn = None;
        self.pressed_quality_idx = None;
        self.desc_drag = None;
        self.title_hovered = false;
        self.title_press = None;
        self.title_long_press_fired = false;
        self.sb_muted_player = false;
        self.skip_undo_toast = None;
        self.active_skip_button = None;

        // Сохраняем текущую позицию просмотра в историю (если воспроизведение стартовало).
        self.save_history_if_started(ctx);
        if self.playback_ever_started && self.position_secs > 1.0 {
            self.pending_resume_secs = Some(self.position_secs);
        }

        // При уходе со страницы выходим из полного экрана, чтобы не оставлять другие экраны без шапки.
        if ctx.is_fullscreen() {
            ctx.set_fullscreen(false);
        }

        // Освобождаем плеер и swapchain немедленно (исключаем утечки памяти и COM-хэндлов).
        if let Some(mut player) = self.player.take() {
            player.close();
        }
        self.swapchain_attached = false;
        self.first_frame_ready = false;
        self.streams_ticket = None;
        ctx.video_host().clear_swapchain();
        ctx.request_dcomp_commit();
    }

    fn on_device_lost(&mut self, ctx: &mut PageContext<'_>) {
        self.swapchain_attached = false;
        ctx.video_host().clear_swapchain();
        if let Some(player) = &mut self.player {
            if let Err(err) = player.reset_device(ctx.d3d_device().clone()) {
                platform::logging::warn(&format!("video_page reset_device failed: {err}"));
                self.set_error(ctx, err.l10n_key(), false);
            } else {
                self.poll_player(ctx);
            }
        }
        ctx.request_dcomp_commit();
        ctx.request_redraw();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        self.is_fullscreen = ctx.is_fullscreen();

        if self.is_fullscreen {
            self.video_rect = Rect::new(0.0, 0.0, size.width.max(1.0), size.height.max(1.0));
            self.layout_hud_controls();
            if self.active {
                ctx.video_host().set_rect(self.video_rect);
                let (pw, ph) = ctx.video_host().physical_size();
                if let Some(player) = &mut self.player {
                    player.set_video_size(pw, ph);
                }
                ctx.request_dcomp_commit();
            }
            return;
        }

        // Обычный режим (1366×768, альбомная раскладка по docs/DESIGN.md):
        // слева видео 16:9 (~2/3 ширины), под ним название, просмотры/дата, канал и описание;
        // справа колонка «Далее» (~1/3 ширины).
        let left = page_left_margin(size.width);
        let right_pad = 40.0;
        let col_gap = 28.0;
        let usable_w = (size.width - left - right_pad).max(460.0);
        let left_w = (usable_w * 0.63).clamp(360.0, 840.0);

        let max_video_h = (size.height - 232.0).clamp(180.0, 456.0);
        let video_h = (left_w * 9.0 / 16.0).min(max_video_h);
        let video_w = (video_h * 16.0 / 9.0).min(left_w);
        self.video_rect = Rect::new(left, 6.0, video_w, video_h);

        self.layout_hud_controls();
        self.layout_below_video();

        // Правая колонка («Далее» либо раскрытое описание).
        let right_x = left + left_w + col_gap;
        let right_w = (size.width - right_x - right_pad).max(220.0);
        self.right_panel_rect = Rect::new(right_x, 6.0, right_w, (size.height - 16.0).max(180.0));
        self.desc_close_btn.set_rect(Rect::new(
            self.right_panel_rect.right() - 40.0,
            6.0,
            40.0,
            36.0,
        ));
        self.desc_panel_body_rect = Rect::new(
            right_x + 14.0,
            52.0,
            (right_w - 28.0).max(120.0),
            (self.right_panel_rect.height - 62.0).max(100.0),
        );
        self.related_list.set_bounds(Rect::new(
            right_x,
            44.0,
            right_w,
            (size.height - 54.0).max(180.0),
        ));
        self.maybe_request_related_dearrow(ctx);

        // Передаём прямоугольник видео в координатах окна (с учётом высоты шапки оболочки) в `VideoSurfaceHost`.
        if self.active {
            let win_video_rect = Rect::new(
                self.video_rect.x,
                self.video_rect.y + ctx.content_origin_y(),
                self.video_rect.width,
                self.video_rect.height,
            );
            ctx.video_host().set_rect(win_video_rect);
            let (pw, ph) = ctx.video_host().physical_size();
            if let Some(player) = &mut self.player {
                player.set_video_size(pw, ph);
            }
            ctx.request_dcomp_commit();
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();

        // 1. Область видео: когда swapchain активен, оставляем её прозрачной (видео лежит ниже в DirectComposition),
        //    поверх рисуем только состояния (загрузка / буферизация / ошибка / завершение) и HUD.
        if let Some(err) = self.error.clone() {
            let msg = metro_ui::strings(self.lang).error_text(err.l10n_key);
            self.render_error_overlay(ctx, msg);
        } else {
            if !self.swapchain_attached && self.first_frame_ready {
                ctx.fill_rect(self.video_rect, Color::BLACK);
            }
            if self.first_frame_ready
                && self
                    .active_quality
                    .as_ref()
                    .is_some_and(|q| q.is_audio_only())
            {
                self.render_audio_only_poster(ctx);
            }
            self.render_video_state_overlays(ctx);
            self.render_hud_overlay(ctx);
        }

        if !self.is_fullscreen {
            ctx.stroke_rect(self.video_rect, theme.border, 1.0);
        }

        if self.is_fullscreen {
            return;
        }

        // 2. Метаданные под видео: название (с учётом DeArrow), метка «Всё видео — …», просмотры и дата,
        //    дизлайки Return YouTube Dislike, кнопка канала и описание.
        let s = metro_ui::strings(self.lang);
        let dearrow_active = self.active_dearrow_title().is_some();
        let title_draw_rect = if dearrow_active {
            let badge_w = 64.0;
            let badge_rect = Rect::new(
                self.title_rect.right() - badge_w,
                self.title_rect.y + 4.0,
                badge_w,
                18.0,
            );
            ctx.fill_rect(badge_rect, theme.accent.with_alpha(0.22));
            ctx.stroke_rect(badge_rect, theme.accent.with_alpha(0.75), 1.0);
            ctx.draw_text(
                s.dearrow_badge,
                Rect::new(
                    badge_rect.x + 2.0,
                    badge_rect.y + 1.0,
                    badge_rect.width - 4.0,
                    16.0,
                ),
                TextStyle::Badge,
                theme.text_primary,
                TextAlign::Center,
                false,
            );
            Rect::new(
                self.title_rect.x,
                self.title_rect.y,
                (self.title_rect.width - badge_w - 8.0).max(80.0),
                self.title_rect.height,
            )
        } else {
            self.title_rect
        };
        ctx.draw_text(
            &self.title(),
            title_draw_rect,
            TextStyle::Subheading,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );

        // Метка «Всё видео — <категория>» (SponsorBlock ActionType::Full).
        if let Some(full_cat) = self.active_full_video_category() {
            if !self.full_video_badge_rect.is_empty() {
                let lbl = format!(
                    "{} {}",
                    s.sb_full_video_prefix,
                    s.sponsor_category_name(full_cat.l10n_key())
                );
                let col = rgb_u32_to_color(full_cat.color());
                let badge_w = (lbl.chars().count() as f32 * 7.6 + 22.0)
                    .clamp(140.0, self.full_video_badge_rect.width);
                let br = Rect::new(
                    self.full_video_badge_rect.x,
                    self.full_video_badge_rect.y,
                    badge_w,
                    self.full_video_badge_rect.height,
                );
                ctx.fill_rect(br, col.with_alpha(0.20));
                ctx.fill_rect(Rect::new(br.x, br.y, 4.0, br.height), col);
                ctx.draw_text(
                    &lbl,
                    Rect::new(br.x + 10.0, br.y + 2.0, (br.width - 14.0).max(40.0), 18.0),
                    TextStyle::Small,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );
            }
        }

        let meta = if let Some(d) = &self.details {
            [
                d.views_text.as_str(),
                d.date_text.as_str(),
                d.subscribers_text.as_str(),
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
        } else {
            [
                self.card.channel.name.as_str(),
                self.card.views_text.as_str(),
                self.card.published_text.as_str(),
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
        };
        ctx.draw_text(
            &meta,
            self.meta_rect,
            TextStyle::Body,
            theme.text_secondary,
            TextAlign::Leading,
            false,
        );

        // Лайки и дизлайки Return YouTube Dislike (геометрические значки без эмодзи + полоска `like_ratio`).
        if self.has_visible_votes() {
            if let Some(votes) = self.votes {
                let vr = self.votes_rect;
                let likes_txt = ryd::compact_count(votes.likes, s.count_thousand, s.count_million);
                let dislikes_txt =
                    ryd::compact_count(votes.dislikes, s.count_thousand, s.count_million);

                let icon_y = vr.y + 2.0;
                draw_thumb_icon(ctx, vr.x, icon_y, true, theme.text_primary);
                let likes_x = vr.x + 19.0;
                let likes_w = ctx
                    .measure_text(&likes_txt, 140.0, TextStyle::BodyStrong, false)
                    .width
                    .ceil()
                    .max(24.0);
                ctx.draw_text(
                    &likes_txt,
                    Rect::new(likes_x, vr.y, likes_w + 4.0, 20.0),
                    TextStyle::BodyStrong,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );

                let sep_x = likes_x + likes_w + 8.0;
                ctx.draw_text(
                    "·",
                    Rect::new(sep_x, vr.y, 12.0, 20.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );

                let down_icon_x = sep_x + 16.0;
                draw_thumb_icon(ctx, down_icon_x, icon_y + 1.0, false, theme.text_secondary);
                let dislikes_x = down_icon_x + 19.0;
                let dislikes_w = ctx
                    .measure_text(&dislikes_txt, 140.0, TextStyle::Body, false)
                    .width
                    .ceil()
                    .max(24.0);
                ctx.draw_text(
                    &dislikes_txt,
                    Rect::new(dislikes_x, vr.y, dislikes_w + 4.0, 20.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    false,
                );

                let counts_end_x = dislikes_x + dislikes_w + 6.0;
                let bar_w = (counts_end_x - vr.x).clamp(160.0, (vr.width * 0.45).max(160.0));
                let bar_y = vr.y + 21.0;
                ctx.fill_rect(Rect::new(vr.x, bar_y, bar_w, 3.5), theme.border);
                if let Some(ratio) = votes.like_ratio() {
                    let fill_w = (bar_w * ratio.clamp(0.0, 1.0)).max(2.0);
                    ctx.fill_rect(Rect::new(vr.x, bar_y, fill_w, 3.5), theme.accent);
                }

                ctx.draw_text(
                    s.ryd_source_note,
                    Rect::new(vr.x, vr.y + 26.0, vr.width, 16.0),
                    TextStyle::Small,
                    theme.text_secondary.with_alpha(0.85),
                    TextAlign::Leading,
                    false,
                );
            }
        }

        self.open_channel_btn.render(ctx);
        self.comments_btn.render(ctx);
        if !self.subscribe_btn.rect.is_empty() {
            self.subscribe_btn.render(ctx);
        }
        for b in [
            &mut self.like_btn,
            &mut self.dislike_btn,
            &mut self.watch_later_btn,
        ] {
            if !b.rect.is_empty() {
                b.render(ctx);
            }
        }

        let desc = self.description_text().to_string();
        if !desc.is_empty() {
            self.desc_toggle_btn.render(ctx);
            if !self.description_expanded && self.desc_preview_rect.height >= 24.0 {
                ctx.draw_text(
                    &desc,
                    self.desc_preview_rect,
                    TextStyle::Small,
                    theme.text_secondary,
                    TextAlign::Leading,
                    true,
                );
            }
        }

        // 3. Правая колонка: раскрытое описание (с прокруткой) либо «Далее».
        if self.description_expanded && !desc.is_empty() {
            ctx.fill_rect(self.right_panel_rect, theme.surface);
            ctx.stroke_rect(self.right_panel_rect, theme.border, 1.0);
            ctx.draw_text(
                &self.str_description_heading,
                Rect::new(
                    self.right_panel_rect.x + 14.0,
                    self.right_panel_rect.y + 8.0,
                    (self.right_panel_rect.width - 62.0).max(80.0),
                    30.0,
                ),
                TextStyle::SectionTitle,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
            self.desc_close_btn.render(ctx);
            ctx.draw_line(
                Point::new(self.right_panel_rect.x, self.right_panel_rect.y + 44.0),
                Point::new(
                    self.right_panel_rect.right(),
                    self.right_panel_rect.y + 44.0,
                ),
                theme.border,
                1.0,
            );

            let full_text = format!("{}\n\n{desc}", self.title());
            let measured = ctx.measure_text(
                &full_text,
                self.desc_panel_body_rect.width,
                TextStyle::Small,
                true,
            );
            self.desc_max_scroll_y =
                (measured.height - self.desc_panel_body_rect.height + 24.0).max(0.0);
            self.desc_scroll_y = self.desc_scroll_y.clamp(0.0, self.desc_max_scroll_y);

            ctx.push_clip(self.desc_panel_body_rect);
            ctx.draw_text(
                &full_text,
                Rect::new(
                    self.desc_panel_body_rect.x,
                    self.desc_panel_body_rect.y - self.desc_scroll_y,
                    self.desc_panel_body_rect.width,
                    measured.height.max(self.desc_panel_body_rect.height),
                ),
                TextStyle::Small,
                theme.text_primary,
                TextAlign::Leading,
                true,
            );
            ctx.pop_clip();

            // Индикатор прокрутки описания, если текст не помещается.
            if self.desc_max_scroll_y > 1.0 {
                let track_h = self.desc_panel_body_rect.height;
                let total_h = track_h + self.desc_max_scroll_y;
                let thumb_h = (track_h * (track_h / total_h)).clamp(24.0, track_h);
                let frac = self.desc_scroll_y / self.desc_max_scroll_y;
                let thumb_y = self.desc_panel_body_rect.y + frac * (track_h - thumb_h);
                ctx.fill_rect(
                    Rect::new(self.right_panel_rect.right() - 6.0, thumb_y, 3.0, thumb_h),
                    theme.accent,
                );
            }
        } else {
            let lb = self.related_list.bounds();
            ctx.draw_text(
                &self.str_related_heading,
                Rect::new(lb.x, 6.0, lb.width, 32.0),
                TextStyle::SectionTitle,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
            if self.related_list.is_empty() {
                let note = if self.details_loaded {
                    &self.str_related_empty
                } else {
                    &self.str_related_loading
                };
                ctx.draw_text(
                    note,
                    Rect::new(lb.x, lb.y + 8.0, lb.width, 28.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    false,
                );
            } else {
                self.related_list
                    .render(ctx, |rctx, _idx, item, rect, hov, prs| {
                        draw_compact_video_row(rctx, rect, item, hov, prs);
                    });
            }
        }

        // 4. Подсказка DeArrow с исходным названием YouTube по наведению на заголовок или строку «Далее».
        if self.title_hovered && dearrow_active {
            dearrow_ui::render_original_tooltip(
                ctx,
                self.title_rect,
                self.size,
                s.dearrow_original_prefix,
                self.original_title(),
            );
        } else if !self.description_expanded {
            if let Some(idx) = self.related_list.hovered_index() {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.related_cards,
                    self.related_list.items(),
                    idx,
                ) {
                    if let Some(row_r) = self.related_list.row_rect(idx) {
                        dearrow_ui::render_original_tooltip(
                            ctx,
                            row_r,
                            self.size,
                            s.dearrow_original_prefix,
                            orig,
                        );
                    }
                }
            }
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let now_ms = self.now_ms();

        // 1. Клавиатура страницы видео (`hud_logic::key_command`: пробел/K, J/L, ←/→, F, Esc).
        if let InputEvent::KeyDown {
            key,
            modifiers,
            repeat,
        } = ev
        {
            if !modifiers.ctrl && !modifiers.alt {
                // Громкость: ↑/↓ — по 10 %, M — «Без звука».
                let vol_step = match key {
                    Key::Up => Some(0.1),
                    Key::Down => Some(-0.1),
                    _ => None,
                };
                if let Some(step) = vol_step {
                    let v = (self.volume + step).clamp(0.0, 1.0);
                    self.set_volume_pos(ctx, v);
                    self.save_volume(ctx);
                    let was_vis = self.auto_hide.is_visible();
                    self.auto_hide.activity(now_ms);
                    if !was_vis {
                        self.sync_sb_overlay_rects();
                    }
                    ctx.request_redraw();
                    return true;
                }
                if *key == Key::AlphaNum('C') && !*repeat {
                    self.toggle_captions_key(ctx);
                    self.auto_hide.activity(now_ms);
                    return true;
                }
                if *key == Key::AlphaNum('M') && !*repeat {
                    self.toggle_mute(ctx);
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                    return true;
                }
                if let Some(kstr) = key_to_hud_str(*key) {
                    if let Some(cmd) = key_command(kstr) {
                        if *repeat && !matches!(cmd, HudCommand::SeekBy(_)) {
                            return true;
                        }
                        self.apply_hud_command(ctx, cmd, now_ms);
                        return true;
                    }
                }
            }
        }

        // 1a. Перетаскивание ползунка громкости.
        if let Some(pid) = self.volume_drag {
            match ev {
                InputEvent::PointerMove {
                    pos, pointer_id, ..
                } if *pointer_id == pid => {
                    self.set_volume_from_x(ctx, pos.x);
                    self.auto_hide.activity(now_ms);
                    return true;
                }
                InputEvent::PointerUp { pointer_id, .. }
                | InputEvent::PointerCancel { pointer_id }
                    if *pointer_id == pid =>
                {
                    self.volume_drag = None;
                    self.save_volume(ctx);
                    ctx.request_redraw();
                    return true;
                }
                _ => {}
            }
        }

        // 2. Активное перетаскивание дорожки перемотки (`SeekBar`).
        if self.seek_bar.is_dragging() {
            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    self.seek_bar.move_to(pos.x, self.duration_secs);
                    self.auto_hide.activity(now_ms);
                    ctx.request_redraw();
                    return true;
                }
                InputEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(cmd) = self.seek_bar.release() {
                        self.apply_hud_command(ctx, cmd, now_ms);
                    }
                    ctx.request_redraw();
                    return true;
                }
                InputEvent::PointerCancel { .. } => {
                    self.seek_bar.cancel();
                    ctx.request_redraw();
                    return true;
                }
                _ => return false,
            }
        }

        // 3. Открытое всплывающее меню качества.
        if self.quality_menu_open {
            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let hit = self
                        .quality_item_rects
                        .iter()
                        .position(|r| r.contains(*pos));
                    if hit != self.hovered_quality_idx {
                        self.hovered_quality_idx = hit;
                        ctx.request_redraw();
                    }
                    return self.quality_popup_rect.contains(*pos);
                }
                InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } => {
                    self.auto_hide.activity(now_ms);
                    if let Some(idx) = self
                        .quality_item_rects
                        .iter()
                        .position(|r| r.contains(*pos))
                    {
                        self.pressed_quality_idx = Some((idx, *pointer_id));
                        ctx.request_redraw();
                        return true;
                    }
                    if !self.quality_popup_rect.contains(*pos) {
                        self.quality_menu_open = false;
                        self.hovered_quality_idx = None;
                        self.pressed_quality_idx = None;
                        ctx.request_redraw();
                        return true;
                    }
                    return true;
                }
                InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } => {
                    if let Some((idx, pid)) = self.pressed_quality_idx.take() {
                        if pid == *pointer_id
                            && self
                                .quality_item_rects
                                .get(idx)
                                .map(|r| r.contains(*pos))
                                .unwrap_or(false)
                        {
                            if self.popup_captions {
                                self.select_caption(ctx, idx);
                                return true;
                            }
                            if let Some(opt) = self.available_qualities.get(idx).cloned() {
                                self.select_quality(ctx, opt);
                                return true;
                            }
                        }
                        ctx.request_redraw();
                        return true;
                    }
                    return self.quality_popup_rect.contains(*pos);
                }
                InputEvent::PointerCancel { .. } => {
                    self.pressed_quality_idx = None;
                    ctx.request_redraw();
                    return true;
                }
                _ => {}
            }
        }

        // 4. Экран ошибки или завершения внутри области видео.
        if self.error.is_some() && !self.updating_engine {
            let (dirty, clicked) = self.error_action_btn.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                let want_update = self
                    .error
                    .as_ref()
                    .map(|e| e.suggest_engine_update && !self.engine_update_done)
                    .unwrap_or(false);
                if want_update {
                    self.updating_engine = true;
                    self.loading_ring.set_active(true);
                    ctx.set_animating(true);
                    services::maybe_update_engine(ctx, true);
                    ctx.request_redraw();
                } else {
                    self.retry_playback(ctx);
                }
                return true;
            }
        } else if self.player_state == PlayerState::Ended {
            let (dirty, clicked) = self.replay_btn.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                self.reset_sponsorblock_for_replay();
                self.apply_hud_command(ctx, HudCommand::SeekTo(0.0), now_ms);
                if let Some(p) = &mut self.player {
                    let _ = p.play();
                }
                self.poll_player(ctx);
                return true;
            }
        }

        // 4.5. Кнопки SponsorBlock поверх видео («Вернуть» на тосте и «Пропустить: …» над HUD).
        if self.error.is_none() {
            if self.skip_undo_toast.is_some() && !self.sb_undo_btn.rect.is_empty() {
                let (dirty, clicked) = self.sb_undo_btn.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    self.undo_last_autoskip(ctx);
                    return true;
                }
                if let InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } = ev
                {
                    if self.sb_toast_rect.contains(*pos) {
                        return true;
                    }
                }
            }
            if self.active_skip_button.is_some() && !self.sb_skip_btn.rect.is_empty() {
                let (dirty, clicked) = self.sb_skip_btn.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    self.activate_skip_button(ctx);
                    return true;
                }
                if let InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } = ev
                {
                    if self.sb_skip_btn.rect.contains(*pos) {
                        return true;
                    }
                }
            }
        }

        // 5. Элементы управления HUD и тапы/перемотка внутри области видео.
        if self.error.is_none() {
            match ev {
                InputEvent::PointerMove { pos, kind, .. } => {
                    let inside_video = self.video_rect.contains(*pos);
                    if inside_video && *kind == PointerKind::Mouse {
                        let moved = self
                            .last_mouse_pos
                            .map(|prev| prev.distance_to(*pos) >= 2.0)
                            .unwrap_or(true);
                        if moved {
                            self.last_mouse_pos = Some(*pos);
                            let was_vis = self.auto_hide.is_visible();
                            self.auto_hide.activity(now_ms);
                            if !was_vis {
                                self.sync_sb_overlay_rects();
                                ctx.request_redraw();
                            }
                        }
                    }
                    let new_hov_btn = if self.auto_hide.is_visible() {
                        self.hit_hud_button(*pos)
                    } else {
                        None
                    };
                    let new_seek_hov =
                        self.auto_hide.is_visible() && self.seek_bar.hit(pos.x, pos.y);
                    if new_hov_btn != self.hovered_hud_btn || new_seek_hov != self.seek_bar_hovered
                    {
                        self.hovered_hud_btn = new_hov_btn;
                        self.seek_bar_hovered = new_seek_hov;
                        ctx.request_redraw();
                    }
                }
                InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } if self.video_rect.contains(*pos) => {
                    if self.auto_hide.is_visible() {
                        if self.volume_slider_rect.contains(*pos) {
                            self.volume_drag = Some(*pointer_id);
                            self.set_volume_from_x(ctx, pos.x);
                            self.auto_hide.activity(now_ms);
                            ctx.request_redraw();
                            return true;
                        }
                        if let Some(hit) = self.hit_hud_button(*pos) {
                            self.auto_hide.activity(now_ms);
                            self.pressed_hud_btn = Some((hit, *pointer_id));
                            ctx.request_redraw();
                            return true;
                        }
                        if self.seek_bar.press(pos.x, pos.y, self.duration_secs) {
                            self.auto_hide.activity(now_ms);
                            ctx.request_redraw();
                            return true;
                        }
                        // Клик по самой нижней панели HUD (между кнопками) — оставляем HUD видимым, не тапаем видео.
                        if self.hud_bar_rect.contains(*pos)
                            || (self.is_fullscreen && self.fs_top_bar_rect.contains(*pos))
                        {
                            self.auto_hide.activity(now_ms);
                            ctx.request_redraw();
                            return true;
                        }
                    }
                    self.video_press = Some((*pointer_id, *pos));
                    return true;
                }
                InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } => {
                    if let Some((hit, pid)) = self.pressed_hud_btn.take() {
                        if pid == *pointer_id && self.hit_hud_button(*pos) == Some(hit) {
                            self.execute_hud_button(ctx, hit, now_ms);
                        }
                        ctx.request_redraw();
                        return true;
                    }
                    if let Some((pid, down_pos)) = self.video_press.take() {
                        if pid == *pointer_id
                            && self.video_rect.contains(*pos)
                            && pos.distance_to(down_pos) <= 24.0
                        {
                            if let Some(cmd) = self.tap_detector.tap(
                                pos.x,
                                pos.y,
                                now_ms,
                                self.video_rect.x,
                                self.video_rect.width,
                            ) {
                                self.apply_hud_command(ctx, cmd, now_ms);
                            }
                        }
                        return true;
                    }
                }
                InputEvent::PointerCancel { pointer_id } => {
                    if matches!(self.pressed_hud_btn, Some((_, pid)) if pid == *pointer_id) {
                        self.pressed_hud_btn = None;
                        ctx.request_redraw();
                    }
                    if matches!(self.video_press, Some((pid, _)) if pid == *pointer_id) {
                        self.video_press = None;
                    }
                }
                _ => {}
            }
        }

        if self.is_fullscreen {
            return false;
        }

        // 5.5. Наведение и долгое нажатие на заголовок видео (подсказка исходного названия DeArrow).
        if self.active_dearrow_title().is_some() {
            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let inside = self.title_rect.contains(*pos);
                    if inside != self.title_hovered {
                        self.title_hovered = inside;
                        ctx.request_redraw();
                    }
                    if !inside {
                        self.title_press = None;
                    }
                }
                InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } if self.title_rect.contains(*pos) => {
                    self.title_press = Some((*pointer_id, Instant::now()));
                    self.title_long_press_fired = false;
                    return true;
                }
                InputEvent::PointerUp { pointer_id, .. }
                | InputEvent::PointerCancel { pointer_id } => {
                    if matches!(self.title_press, Some((pid, _)) if pid == *pointer_id) {
                        self.title_press = None;
                        self.title_long_press_fired = false;
                        return true;
                    }
                }
                _ => {}
            }
        } else if self.title_hovered {
            self.title_hovered = false;
            ctx.request_redraw();
        }

        // 5.8. Оценка и «Смотреть позже» (после входа).
        if self.account_mode != AccountMode::None {
            let (d1, like) = if self.like_btn.rect.is_empty() {
                (false, false)
            } else {
                self.like_btn.on_input(ev)
            };
            let (d2, dislike) = if self.dislike_btn.rect.is_empty() {
                (false, false)
            } else {
                self.dislike_btn.on_input(ev)
            };
            let (d3, wl) = if self.watch_later_btn.rect.is_empty() {
                (false, false)
            } else {
                self.watch_later_btn.on_input(ev)
            };
            if d1 || d2 || d3 {
                ctx.request_redraw();
            }
            if like {
                self.account_rate(ctx, Rating::Like);
                return true;
            }
            if dislike {
                self.account_rate(ctx, Rating::Dislike);
                return true;
            }
            if wl {
                self.account_watch_later(ctx);
                return true;
            }
        }

        // 5.9. «Подписаться / Вы подписаны».
        if !self.subscribe_btn.rect.is_empty() {
            let (sb_dirty, sb_clicked) = self.subscribe_btn.on_input(ev);
            if sb_dirty {
                ctx.request_redraw();
            }
            if sb_clicked {
                if let Some(ch) = self.subscribable_channel() {
                    let now = services::toggle_local_subscription(ctx, &ch);
                    self.sync_subscribe_btn();
                    // После входа подписываем и в аккаунте YouTube (локальная подписка остаётся).
                    if self.account_mode != AccountMode::None {
                        self.account_sub_ticket = Some(services::request(
                            ctx,
                            DataRequest::AccountSubscribe(ch.id.clone(), now),
                        ));
                    }
                    let s = ctx.strings();
                    ctx.show_toast(
                        if now {
                            s.channel_subscribed_toast
                        } else {
                            s.channel_unsubscribed_toast
                        }
                        .to_string(),
                    );
                }
                return true;
            }
        }

        // 6. Кнопка канала.
        let (ch_dirty, ch_clicked) = self.open_channel_btn.on_input(ev);
        if ch_dirty {
            ctx.request_redraw();
        }
        if ch_clicked {
            self.open_channel(ctx);
            return true;
        }

        // 6a. Комментарии (4.3).
        let (cm_dirty, cm_clicked) = self.comments_btn.on_input(ev);
        if cm_dirty {
            ctx.request_redraw();
        }
        if cm_clicked {
            let s = ctx.strings();
            let title = self.original_title().to_string();
            ctx.navigate(Box::new(crate::pages::CommentsPage::new(
                s,
                self.card.id.clone(),
                title,
            )));
            return true;
        }

        // 7. Кнопка раскрытия/сворачивания описания (и клик по превью описания).
        if !self.description_text().is_empty() {
            let (d_dirty, d_clicked) = self.desc_toggle_btn.on_input(ev);
            if d_dirty {
                ctx.request_redraw();
            }
            if d_clicked {
                self.description_expanded = !self.description_expanded;
                self.desc_scroll_y = 0.0;
                self.sync_desc_button_label();
                ctx.request_redraw();
                return true;
            }
            if !self.description_expanded {
                if let InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } = ev
                {
                    if self.desc_preview_rect.contains(*pos) {
                        self.description_expanded = true;
                        self.desc_scroll_y = 0.0;
                        self.sync_desc_button_label();
                        ctx.request_redraw();
                        return true;
                    }
                }
            }
        }

        // 8. Правая колонка: либо прокрутка раскрытого описания, либо список «Далее».
        if self.description_expanded && !self.description_text().is_empty() {
            let (c_dirty, c_clicked) = self.desc_close_btn.on_input(ev);
            if c_dirty {
                ctx.request_redraw();
            }
            if c_clicked {
                self.description_expanded = false;
                self.sync_desc_button_label();
                ctx.request_redraw();
                return true;
            }
            match ev {
                InputEvent::MouseWheel { pos, delta_y, .. }
                    if self.right_panel_rect.contains(*pos) =>
                {
                    let next =
                        (self.desc_scroll_y - delta_y * 48.0).clamp(0.0, self.desc_max_scroll_y);
                    if (next - self.desc_scroll_y).abs() > 0.5 {
                        self.desc_scroll_y = next;
                        ctx.request_redraw();
                    }
                    return true;
                }
                InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    pointer_id,
                    ..
                } if self.desc_panel_body_rect.contains(*pos) => {
                    self.desc_drag = Some((*pointer_id, pos.y, self.desc_scroll_y));
                    return true;
                }
                InputEvent::PointerMove {
                    pos, pointer_id, ..
                } => {
                    if let Some((pid, start_y, start_scroll)) = self.desc_drag {
                        if pid == *pointer_id {
                            let next = (start_scroll + (start_y - pos.y))
                                .clamp(0.0, self.desc_max_scroll_y);
                            if (next - self.desc_scroll_y).abs() > 0.5 {
                                self.desc_scroll_y = next;
                                ctx.request_redraw();
                            }
                            return true;
                        }
                    }
                }
                InputEvent::PointerUp { pointer_id, .. }
                | InputEvent::PointerCancel { pointer_id } => {
                    if matches!(self.desc_drag, Some((pid, _, _)) if pid == *pointer_id) {
                        self.desc_drag = None;
                        return true;
                    }
                }
                _ => {}
            }
            return false;
        }

        let (list_dirty, list_ev) = self.related_list.on_input(ev);
        if list_dirty {
            self.maybe_request_related_dearrow(ctx);
            ctx.request_redraw();
            if self.related_list.is_moving() {
                ctx.set_animating(true);
            }
        }
        match list_ev {
            ListEvent::Clicked(idx) => {
                if let Some(card) = self.related_cards.get(idx).cloned() {
                    let s = ctx.strings();
                    ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
                }
                return true;
            }
            ListEvent::LongPressed(idx) => {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.related_cards,
                    self.related_list.items(),
                    idx,
                ) {
                    let orig_owned = orig.to_string();
                    dearrow_ui::show_original_toast(ctx, &orig_owned);
                }
                return true;
            }
            ListEvent::LoadMore | ListEvent::None => {}
        }
        list_dirty
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(_) => {
                ctx.request_redraw();
            }
            AppMessage::Timer(HUD_TICK_TIMER_ID) => {
                self.on_hud_timer(ctx);
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                if other.downcast_ref::<PlayerWakeup>().is_some() {
                    self.poll_player(ctx);
                    return;
                }

                if let Some(ready) = other.downcast_ref::<BrandingReady>() {
                    if dearrow_ui::apply_to_list(&mut self.related_list, ready) {
                        ctx.request_redraw();
                    }
                    return;
                }

                if let Some(upd) = other.downcast_ref::<EngineUpdateReply>() {
                    if self.updating_engine {
                        self.updating_engine = false;
                        let s = ctx.strings();
                        match &upd.result {
                            Ok(updater::UpdateOutcome::Updated { to, .. }) => {
                                ctx.show_toast(format!("{} {to}", s.engine_updated_prefix));
                                self.retry_playback(ctx);
                            }
                            Ok(updater::UpdateOutcome::UpToDate(_))
                            | Ok(updater::UpdateOutcome::NotDue) => {
                                self.engine_update_done = true;
                                self.loading_ring.set_active(false);
                                self.sync_error_button_label();
                                ctx.show_toast(s.video_engine_up_to_date);
                                ctx.request_redraw();
                            }
                            Err(_) => {
                                self.engine_update_done = true;
                                self.loading_ring.set_active(false);
                                self.sync_error_button_label();
                                ctx.show_toast(s.video_engine_update_failed);
                                ctx.request_redraw();
                            }
                        }
                    }
                    return;
                }

                // Ответ `DataRequest::Video` (метаданные, канал, описание, похожие).
                if let Some(ticket) = self.details_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.details_ticket = None;
                        self.details_loaded = true;
                        match reply {
                            Ok(DataResult::Video(details)) => {
                                let s = ctx.strings();
                                let tiles =
                                    services::video_tiles(&details.related.items, s.live_badge);
                                self.related_cards = details
                                    .related
                                    .items
                                    .iter()
                                    .filter_map(|i| match i {
                                        Item::Video(v) => Some(v.clone()),
                                        _ => None,
                                    })
                                    .collect();
                                self.related_list.set_items(tiles, false);
                                self.related_dearrow_last_range = 0..0;
                                self.maybe_request_related_dearrow(ctx);

                                if !details.title.is_empty() {
                                    self.card.title = details.title.clone();
                                }
                                if !details.channel.id.is_empty() {
                                    self.card.channel = details.channel.clone();
                                    self.open_channel_btn.enabled = true;
                                    if !details.channel.name.is_empty() {
                                        self.open_channel_btn.set_label(format!(
                                            "{}: {}",
                                            s.channel_open_button, details.channel.name
                                        ));
                                    }
                                }
                                self.details = Some(*details);
                                self.sync_subscribe_btn();
                                self.layout_below_video();
                                ctx.request_redraw();
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "video details failed: {}",
                                    e.detail
                                ));
                                ctx.request_redraw();
                            }
                            _ => {}
                        }
                        return;
                    }
                }

                // Ответ `DataRequest::SponsorSegments`.
                if let Some(ticket) = self.sponsor_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.sponsor_ticket = None;
                        self.sponsor_fetched = true;
                        if let Ok(DataResult::SponsorSegments(segs)) = reply {
                            platform::logging::info(&format!(
                                "video_page sponsorblock id={} segments={}",
                                self.card.id,
                                segs.len()
                            ));
                            self.skip_tracker = SkipTracker::new(segs);
                            self.layout_below_video();
                            ctx.request_redraw();
                        }
                        return;
                    }
                }

                // Ответы действий аккаунта.
                if let Some(ticket) = self.my_rating_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.my_rating_ticket = None;
                        if let Ok(DataResult::Rating(r)) = reply {
                            if self.rate_ticket.is_none() {
                                self.my_rating = r;
                                self.sync_account_btns();
                                ctx.request_redraw();
                            }
                        }
                        return;
                    }
                }
                if let Some((ticket, prev)) = self.rate_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.rate_ticket = None;
                        if let Err(e) = reply {
                            platform::logging::warn(&format!(
                                "video_page account_rate failed: {}",
                                e.detail
                            ));
                            self.my_rating = prev;
                            ctx.show_toast(ctx.strings().account_action_failed.to_string());
                        }
                        self.sync_account_btns();
                        ctx.request_redraw();
                        return;
                    }
                }
                if let Some((ticket, add)) = self.watch_later_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.watch_later_ticket = None;
                        match reply {
                            Ok(_) => {
                                let s = ctx.strings();
                                ctx.show_toast(
                                    if add {
                                        s.account_watch_later_added
                                    } else {
                                        s.account_watch_later_removed
                                    }
                                    .to_string(),
                                );
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "video_page watch_later failed: {}",
                                    e.detail
                                ));
                                self.in_watch_later = !add;
                                ctx.show_toast(ctx.strings().account_action_failed.to_string());
                            }
                        }
                        self.sync_account_btns();
                        ctx.request_redraw();
                        return;
                    }
                }
                if let Some(ticket) = self.account_sub_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.account_sub_ticket = None;
                        if let Err(e) = reply {
                            platform::logging::warn(&format!(
                                "video_page account_subscribe failed: {}",
                                e.detail
                            ));
                            ctx.show_toast(ctx.strings().account_subscribe_failed.to_string());
                        }
                        return;
                    }
                }

                // Ответ `DataRequest::Captions`.
                if let Some(ticket) = self.caption_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.caption_ticket = None;
                        match reply {
                            Ok(DataResult::Captions(cues)) => {
                                platform::logging::info(&format!(
                                    "video_page captions_loaded id={} cues={}",
                                    self.card.id,
                                    cues.len()
                                ));
                                self.caption_cues = cues;
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "video_page captions failed id={} user_choice={}: {}",
                                    self.card.id, self.caption_user_choice, e.detail
                                ));
                                let translated = self
                                    .caption_active
                                    .and_then(|i| self.caption_menu.get(i))
                                    .is_some_and(|t| {
                                        t.kind == yt_core::captions::CaptionKind::AutoTranslated
                                    });
                                self.caption_active = None;
                                self.caption_shown = None;
                                if self.caption_user_choice {
                                    // Автоперевод YouTube ограничивает (HTTP 429) — честно говорим об этом.
                                    let s = ctx.strings();
                                    let msg = if translated && e.detail.contains("429") {
                                        s.captions_translate_unavailable
                                    } else {
                                        s.captions_failed
                                    };
                                    ctx.show_toast(msg.to_string());
                                }
                            }
                            _ => {}
                        }
                        ctx.request_redraw();
                        return;
                    }
                }

                // Ответ `DataRequest::Votes` (Return YouTube Dislike).
                if let Some(ticket) = self.votes_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.votes_ticket = None;
                        self.votes_fetched = true;
                        if let Ok(DataResult::Votes(votes)) = reply {
                            platform::logging::info(&format!(
                                "video_page ryd id={} votes={votes:?}",
                                self.card.id
                            ));
                            self.votes = votes;
                            self.layout_below_video();
                            ctx.request_redraw();
                        }
                        return;
                    }
                }

                // Ответ `DataRequest::Branding` (DeArrow).
                if let Some(ticket) = self.branding_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.branding_ticket = None;
                        self.branding_fetched = true;
                        if let Ok(DataResult::Branding(branding)) = reply {
                            platform::logging::info(&format!(
                                "video_page dearrow id={} title={:?}",
                                self.card.id, branding.title
                            ));
                            self.dearrow_title = branding.title;
                            ctx.request_redraw();
                        }
                        return;
                    }
                }

                // Ответ `DataRequest::Streams` / `DataRequest::StreamsFull`.
                if let Some(ticket) = self.streams_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.streams_ticket = None;
                        match reply {
                            Ok(DataResult::Streams(extracted)) => {
                                platform::logging::info(&format!(
                                    "video_page streams_ready id={} stage={:?} ms={} from_cache={} dur={:.1}",
                                    self.card.id,
                                    extracted.stage,
                                    extracted.elapsed.as_millis(),
                                    extracted.from_cache,
                                    extracted.streams.duration_secs
                                ));
                                self.open_streams_in_player(ctx, extracted.streams);
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "video_page streams_failed id={} key={} update_suggested={} detail={}",
                                    self.card.id, e.l10n_key, e.engine_update_suggested, e.detail
                                ));
                                self.set_error(ctx, e.l10n_key, e.engine_update_suggested);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let reduced = ctx.theme().reduced_motion;
        let mut anim = false;

        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.buffering_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if !self.is_fullscreen && !self.description_expanded {
            let (list_anim, list_ev) = self.related_list.tick(dt_sec);
            if list_anim {
                self.maybe_request_related_dearrow(ctx);
                ctx.request_redraw();
                anim = true;
            }
            if let ListEvent::LongPressed(idx) = list_ev {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.related_cards,
                    self.related_list.items(),
                    idx,
                ) {
                    let orig_owned = orig.to_string();
                    dearrow_ui::show_original_toast(ctx, &orig_owned);
                }
            }
        }
        anim
    }
}

/// Рисует чёткую геометрическую иконку «Нравится / Не нравится» (14×14 DIP) без зависимости от эмодзи-глифов Windows 8.1.
fn draw_thumb_icon(ctx: &mut RenderContext<'_>, x: f32, y: f32, up: bool, col: Color) {
    if up {
        // Манжета слева, ладонь и поднятый большой палец.
        ctx.fill_rect(Rect::new(x + 1.0, y + 6.0, 3.0, 7.0), col);
        ctx.fill_rect(Rect::new(x + 5.0, y + 6.0, 7.0, 7.0), col);
        ctx.fill_rect(Rect::new(x + 6.0, y + 2.5, 2.5, 4.0), col);
        ctx.fill_rect(Rect::new(x + 7.5, y + 1.0, 2.0, 3.0), col);
        ctx.fill_rect(Rect::new(x + 11.5, y + 7.0, 1.5, 5.0), col);
    } else {
        // Зеркально вниз: дизлайк.
        ctx.fill_rect(Rect::new(x + 1.0, y + 1.0, 3.0, 7.0), col);
        ctx.fill_rect(Rect::new(x + 5.0, y + 1.0, 7.0, 7.0), col);
        ctx.fill_rect(Rect::new(x + 6.0, y + 7.5, 2.5, 4.0), col);
        ctx.fill_rect(Rect::new(x + 7.5, y + 10.0, 2.0, 3.0), col);
        ctx.fill_rect(Rect::new(x + 11.5, y + 2.0, 1.5, 5.0), col);
    }
}

/// Рисует чёткую геометрическую иконку полного экрана (4 уголка наружу/внутрь) без зависимости от шрифта.
fn draw_fullscreen_icon(ctx: &mut RenderContext<'_>, c: Point, is_fullscreen: bool) {
    let h = 7.0;
    let arm = 4.5;
    let w = 1.8;
    let col = Color::WHITE;
    if !is_fullscreen {
        // Вход в полный экран: 4 внешних угла.
        ctx.draw_line(
            Point::new(c.x - h, c.y - h + arm),
            Point::new(c.x - h, c.y - h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h, c.y - h),
            Point::new(c.x - h + arm, c.y - h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h - arm, c.y - h),
            Point::new(c.x + h, c.y - h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h, c.y - h),
            Point::new(c.x + h, c.y - h + arm),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h, c.y + h - arm),
            Point::new(c.x - h, c.y + h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h, c.y + h),
            Point::new(c.x - h + arm, c.y + h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h - arm, c.y + h),
            Point::new(c.x + h, c.y + h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h, c.y + h),
            Point::new(c.x + h, c.y + h - arm),
            col,
            w,
        );
    } else {
        // Выход из полного экрана: 4 внутренних угла к центру.
        ctx.draw_line(
            Point::new(c.x - h, c.y - h + arm),
            Point::new(c.x - h + arm, c.y - h + arm),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h + arm, c.y - h + arm),
            Point::new(c.x - h + arm, c.y - h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h, c.y - h + arm),
            Point::new(c.x + h - arm, c.y - h + arm),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h - arm, c.y - h + arm),
            Point::new(c.x + h - arm, c.y - h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h, c.y + h - arm),
            Point::new(c.x - h + arm, c.y + h - arm),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x - h + arm, c.y + h - arm),
            Point::new(c.x - h + arm, c.y + h),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h, c.y + h - arm),
            Point::new(c.x + h - arm, c.y + h - arm),
            col,
            w,
        );
        ctx.draw_line(
            Point::new(c.x + h - arm, c.y + h - arm),
            Point::new(c.x + h - arm, c.y + h),
            col,
            w,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_position_respects_30s_end_margin() {
        // Больше 30 с до конца — продолжаем с сохранённой позиции.
        assert!((compute_resume_position(120.0, 600.0) - 120.0).abs() < 1e-6);
        assert!((compute_resume_position(45.0, 100.0) - 45.0).abs() < 1e-6);
        assert!((compute_resume_position(69.5, 100.0) - 69.5).abs() < 1e-6);

        // Ровно 30 с или меньше до конца — начинаем сначала.
        assert_eq!(compute_resume_position(70.0, 100.0), 0.0);
        assert_eq!(compute_resume_position(580.0, 600.0), 0.0);
        assert_eq!(compute_resume_position(600.0, 600.0), 0.0);

        // Короткие ролики (≤ 30 с), первая секунда и трансляции (duration=0) — с начала.
        assert_eq!(compute_resume_position(10.0, 25.0), 0.0);
        assert_eq!(compute_resume_position(0.4, 600.0), 0.0);
        assert_eq!(compute_resume_position(50.0, 0.0), 0.0);
        assert_eq!(compute_resume_position(f64::NAN, 600.0), 0.0);
    }

    #[test]
    fn key_mapping_matches_hud_logic() {
        assert_eq!(
            key_to_hud_str(Key::Space).and_then(key_command),
            Some(HudCommand::TogglePlay)
        );
        assert_eq!(
            key_to_hud_str(Key::AlphaNum('K')).and_then(key_command),
            Some(HudCommand::TogglePlay)
        );
        assert_eq!(
            key_to_hud_str(Key::AlphaNum('J')).and_then(key_command),
            Some(HudCommand::SeekBy(-10.0))
        );
        assert_eq!(
            key_to_hud_str(Key::AlphaNum('L')).and_then(key_command),
            Some(HudCommand::SeekBy(10.0))
        );
        assert_eq!(
            key_to_hud_str(Key::Left).and_then(key_command),
            Some(HudCommand::SeekBy(-5.0))
        );
        assert_eq!(
            key_to_hud_str(Key::Right).and_then(key_command),
            Some(HudCommand::SeekBy(5.0))
        );
        assert_eq!(
            key_to_hud_str(Key::AlphaNum('F')).and_then(key_command),
            Some(HudCommand::ToggleFullscreen)
        );
        assert_eq!(
            key_to_hud_str(Key::Escape).and_then(key_command),
            Some(HudCommand::ExitFullscreenOrBack)
        );
        assert_eq!(
            key_to_hud_str(Key::AlphaNum('Q')).and_then(key_command),
            None
        );
    }

    #[test]
    fn parses_youtube_duration_strings() {
        assert_eq!(parse_duration_text("3:33"), Some(213));
        assert_eq!(parse_duration_text("12:04"), Some(724));
        assert_eq!(parse_duration_text("1:02:03"), Some(3723));
        assert_eq!(parse_duration_text(""), None);
        assert_eq!(parse_duration_text("LIVE"), None);
    }

    #[test]
    fn skip_target_leaves_tail_near_end_of_video() {
        assert!((compute_skip_target(40.5, 600.0) - 40.5).abs() < 1e-6);
        assert!((compute_skip_target(100.0, 100.0) - 99.7).abs() < 1e-6);
        assert!((compute_skip_target(99.8, 100.0) - 99.7).abs() < 1e-6);
        assert_eq!(compute_skip_target(50.0, 0.0), 50.0);
    }
}
