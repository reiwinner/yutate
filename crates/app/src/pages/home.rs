//! Главная страница (хаб) Yutate (задачи 1.B3, 1.B4, 3.1, 4.1):
//! - крупная строка поиска с подсказками;
//! - без входа: секция «Недавно просмотренные» (локальная история с полоской прогресса) или «Найдите что-нибудь»;
//! - при входе через OAuth: вкладки «Подписки» (до 60 последних видео из RSS каналов) и «Недавно просмотренные»,
//!   кнопка «Все подписки ›» → `SubscriptionsPage`;
//! - при входе через cookies (3.1): вкладки «Рекомендации» (`FEwhat_to_watch`), «Подписки» (`FEsubscriptions`),
//!   «История YouTube» (`FEhistory`), «Смотреть позже» (`WL`) и «На устройстве» с подгрузкой `CookieMore`,
//!   напоминание об истечении за 7 дней до `login_expires`, экран «Войдите заново» при 401/403,
//!   пункт «Забыть вход через браузер» в панели команд;
//! - самообновление клиента (4.1): в `on_enter` вызывается `maybe_check_app_update(ctx, false)`,
//!   при `Ready` — полоса «Доступна новая версия» с «Что нового» и «Перезапустить» (только на главной),
//!   после `--after-update` — тост «Обновлено до <версия>».

use metro_ui::widgets::{
    Button, ButtonStyle, HorizontalTileGrid, ProgressRing, StatusView, TileGridEvent, VideoTileData,
};
use metro_ui::{
    AppMessage, Color, CommandAction, InputEvent, Key, Modifiers, Page, PageContext, PointerButton,
    Rect, RenderContext, Size, Strings, TextAlign, TextStyle,
};
use updater::app_update::ReleaseInfo;
use yt_core::feed::{FeedState, FeedStatus};
use yt_core::{Item, VideoCard};

use crate::account;
use crate::app_update::format_release_notes_plain;
use crate::pages::dearrow_ui;
use crate::pages::search_bar::{extract_youtube_video_id, SearchBar, SearchBarAction};
use crate::pages::{
    page_left_margin, ChannelPage, CookieLoginPage, LiveSelftest, LoginPage, SearchPage,
    SelftestMode, SelftestStep, SettingsPage, SubscriptionsPage, VideoPage,
};
use crate::services::{
    self, AppUpdateApplyReply, AppUpdateReply, BrandingReady, DataRequest, DataResult,
    EngineUpdateReply, ForgetCookiesReply, SubscriptionFeedData,
};

const RECENT_LIMIT: usize = 60;
/// Лимит видео в памяти на одну вкладку cookies (400 × ~300 Б ≈ 120 КиБ, AGENTS.md правило 4).
const COOKIE_FEED_MAX_ITEMS: usize = 400;
/// Предупреждать об истечении cookies за 7 суток до `login_expires`.
pub const COOKIES_EXPIRY_WARN_SECS: u64 = 7 * 24 * 3600;
const SELFTEST_TIMER_ID: u32 = 201;
/// `--subs-selftest`: пауза на главной с лентой подписок перед выходом (для снимка экрана).
const SUBS_SELFTEST_TIMER_ID: u32 = 205;
/// Канал для `--subs-selftest` (тот же, что в `--probe-yt`).
const SUBS_SELFTEST_CHANNEL: &str = "UCHnyfMqiRRG1u-2MsSQLbXA";

const CMD_CLEAR_HISTORY: &str = "home:clear_history";
const CMD_SIGN_IN: &str = "home:sign_in";
const CMD_SIGN_OUT: &str = "home:sign_out";
const CMD_SIGN_IN_COOKIES: &str = "home:sign_in_cookies";
const CMD_FORGET_COOKIES: &str = "home:forget_cookies";
const CMD_REFRESH_SUBS: &str = "home:refresh_subs";

const PIVOT_ROW_Y: f32 = 68.0;
const PIVOT_ROW_H: f32 = 42.0;

/// Возвращает `Some(days_left)` (0..=7), если срок cookies истекает в ближайшие 7 дней.
pub fn cookie_expiry_warning_days(login_expires: Option<u64>, now_unix: u64) -> Option<u64> {
    let exp = login_expires?;
    let remaining = exp.saturating_sub(now_unix);
    if remaining <= COOKIES_EXPIRY_WARN_SECS {
        Some(remaining.div_ceil(86_400))
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeTab {
    Recommended,
    Subscriptions,
    YoutubeHistory,
    WatchLater,
    LocalHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CookieFeedKind {
    Recommended,
    Subscriptions,
    YoutubeHistory,
    WatchLater,
}

impl CookieFeedKind {
    const ALL: [Self; 4] = [
        Self::Recommended,
        Self::Subscriptions,
        Self::YoutubeHistory,
        Self::WatchLater,
    ];

    fn from_tab(tab: HomeTab) -> Option<Self> {
        match tab {
            HomeTab::Recommended => Some(Self::Recommended),
            HomeTab::Subscriptions => Some(Self::Subscriptions),
            HomeTab::YoutubeHistory => Some(Self::YoutubeHistory),
            HomeTab::WatchLater => Some(Self::WatchLater),
            HomeTab::LocalHistory => None,
        }
    }

    fn idx(self) -> usize {
        match self {
            Self::Recommended => 0,
            Self::Subscriptions => 1,
            Self::YoutubeHistory => 2,
            Self::WatchLater => 3,
        }
    }

    fn request(self) -> DataRequest {
        match self {
            Self::Recommended => DataRequest::CookieFeed("FEwhat_to_watch"),
            Self::Subscriptions => DataRequest::CookieFeed("FEsubscriptions"),
            Self::YoutubeHistory => DataRequest::CookieFeed("FEhistory"),
            Self::WatchLater => DataRequest::WatchLater,
        }
    }
}

struct CookieTabFeed {
    feed: FeedState<Item>,
    videos: Vec<VideoCard>,
    tiles: Vec<VideoTileData>,
    needs_relogin: bool,
    failed_more_text: String,
}

impl Default for CookieTabFeed {
    fn default() -> Self {
        let mut feed = FeedState::default();
        feed.max_items = COOKIE_FEED_MAX_ITEMS;
        Self {
            feed,
            videos: Vec::new(),
            tiles: Vec::new(),
            needs_relogin: false,
            failed_more_text: String::new(),
        }
    }
}

impl CookieTabFeed {
    fn clear(&mut self) {
        self.feed = FeedState::default();
        self.feed.max_items = COOKIE_FEED_MAX_ITEMS;
        self.videos.clear();
        self.tiles.clear();
        self.needs_relogin = false;
        self.failed_more_text.clear();
    }

    fn show_grid(&self) -> bool {
        !self.videos.is_empty()
            && matches!(
                self.feed.status(),
                FeedStatus::Ready
                    | FeedStatus::LoadingMore
                    | FeedStatus::End
                    | FeedStatus::FailedMore(_)
            )
    }
}

enum SubFeedState {
    Idle,
    Loading {
        ticket: u64,
    },
    Ready,
    Error {
        l10n_key: &'static str,
        needs_relogin: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeModal {
    None,
    SignOutOAuth,
    ForgetCookies,
    WhatsNew,
}

pub struct HomePage {
    title: String,
    section_recent_heading: String,
    section_subs_heading: String,
    tab_recommended_label: String,
    tab_yt_history_label: String,
    tab_watch_later_label: String,
    tab_local_history_label: String,
    all_subs_label: String,
    subs_loading_label: String,
    loading_label: String,
    loading_more_label: String,
    sign_out_title: String,
    sign_out_message: String,
    forget_cookies_title: String,
    forget_cookies_message: String,

    // Локализованные строки 4.1 (обновление) и 3.1 (напоминание об истечении).
    str_update_available_prefix: String,
    str_update_whats_new_title_prefix: String,
    str_update_notes_empty: String,
    str_update_applying: String,
    str_cookies_expiring_prefix: String,
    str_cookies_expiring_days_suffix: String,
    str_cookies_expiring_today: String,

    search: SearchBar,
    oauth_signed_in: bool,
    /// Подписки без входа (`services::local_subs`): вкладки «Подписки» (RSS) и «Недавно просмотренные».
    local_subs_mode: bool,
    /// `--subs-selftest`: 1 — открыть канал, 2 — ждать ленту подписок, 3 — готово.
    subs_selftest: u8,
    cookies_signed_in: bool,
    cookie_expiry_warn_days: Option<u64>,
    expiry_banner_rect: Rect,
    expiry_update_btn: Button,

    active_tab: HomeTab,
    hovered_tab: Option<HomeTab>,
    tab_rects: Vec<(HomeTab, Rect)>,
    all_subs_btn: Button,
    more_ring: ProgressRing,
    retry_more_btn: Button,

    // Локальная история.
    recent_cards: Vec<VideoCard>,
    recent_tiles: Vec<VideoTileData>,

    // Подписки OAuth (при входе без cookies).
    sub_state: SubFeedState,
    sub_channels_count: Option<usize>,
    sub_videos: Vec<VideoCard>,
    sub_tiles: Vec<VideoTileData>,
    relogin_prompted: bool,

    // 4 ленты cookies (3.1): Рекомендации, Подписки, История YouTube, Смотреть позже.
    cookie_feeds: [CookieTabFeed; 4],

    // Единая retained-сетка (показывает активную вкладку — экономит видеопамять на планшете).
    grid: HorizontalTileGrid,
    loading_ring: ProgressRing,
    status_view: StatusView,

    // Самообновление клиента (4.1): полоса внизу главной и окно «Что нового».
    after_update_toast_pending: bool,
    update_ready: Option<ReleaseInfo>,
    update_banner_dismissed: bool,
    update_applying: bool,
    update_banner_rect: Rect,
    update_whats_new_btn: Button,
    update_restart_btn: Button,
    update_dismiss_btn: Button,
    whats_new_scroll_y: f32,
    whats_new_restart_btn: Button,
    whats_new_close_btn: Button,

    // Модальный оверлей (выход OAuth / забыть cookies / Что нового).
    active_modal: HomeModal,
    sign_out_ticket: Option<u64>,
    forgetting_cookies: bool,
    dialog_band_rect: Rect,
    confirm_sign_out_btn: Button,
    cancel_sign_out_btn: Button,

    size: Size,
    open_login_once: bool,
    open_cookies_login_once: bool,
    open_subscriptions_once: bool,
    open_settings_once: bool,
    str_dearrow_orig_prefix: String,
    last_dearrow_range: std::ops::Range<usize>,
    last_hovered_tile: Option<usize>,
    selftest: Option<LiveSelftest>,
    selftest_typed: bool,
    selftest_logged_suggest: bool,
    selftest_logged_video_history: bool,
    selftest_history_logged_tick: Option<u32>,
    selftest_cookies_forget_sent: bool,
    selftest_update_action_sent: bool,
}

impl HomePage {
    pub fn new(s: &Strings, selftest: Option<LiveSelftest>) -> Self {
        Self {
            title: s.app_title.to_string(),
            section_recent_heading: s.home_recent_heading.to_string(),
            section_subs_heading: s.home_subscriptions_heading.to_string(),
            tab_recommended_label: s.home_tab_recommended.to_string(),
            tab_yt_history_label: s.home_tab_yt_history.to_string(),
            tab_watch_later_label: s.home_tab_watch_later.to_string(),
            tab_local_history_label: s.home_tab_local_history.to_string(),
            all_subs_label: s.home_all_subscriptions.to_string(),
            subs_loading_label: s.subs_loading.to_string(),
            loading_label: s.loading_label.to_string(),
            loading_more_label: s.loading_more_label.to_string(),
            sign_out_title: s.account_sign_out_title.to_string(),
            sign_out_message: s.account_sign_out_message.to_string(),
            forget_cookies_title: s.cookies_forget_title.to_string(),
            forget_cookies_message: s.cookies_forget_message.to_string(),
            str_update_available_prefix: s.update_available_prefix.to_string(),
            str_update_whats_new_title_prefix: s.update_whats_new_title_prefix.to_string(),
            str_update_notes_empty: s.update_notes_empty.to_string(),
            str_update_applying: s.update_applying_label.to_string(),
            str_cookies_expiring_prefix: s.cookies_expiring_prefix.to_string(),
            str_cookies_expiring_days_suffix: s.cookies_expiring_days_suffix.to_string(),
            str_cookies_expiring_today: s.cookies_expiring_today.to_string(),
            search: SearchBar::new(s.search_placeholder, s.search_button),
            oauth_signed_in: false,
            local_subs_mode: false,
            subs_selftest: 0,
            cookies_signed_in: false,
            cookie_expiry_warn_days: None,
            expiry_banner_rect: Rect::default(),
            expiry_update_btn: Button::new(s.cookies_update_login_button, ButtonStyle::Standard),
            active_tab: HomeTab::LocalHistory,
            hovered_tab: None,
            tab_rects: Vec::new(),
            all_subs_btn: Button::new(
                format!("{} ›", s.home_all_subscriptions),
                ButtonStyle::Standard,
            ),
            more_ring: ProgressRing::new(false),
            retry_more_btn: Button::new(s.retry_button, ButtonStyle::Standard),
            recent_cards: Vec::new(),
            recent_tiles: Vec::new(),
            sub_state: SubFeedState::Idle,
            sub_channels_count: None,
            sub_videos: Vec::new(),
            sub_tiles: Vec::new(),
            relogin_prompted: false,
            cookie_feeds: Default::default(),
            grid: HorizontalTileGrid::new(),
            loading_ring: ProgressRing::new(false),
            status_view: StatusView::new(
                "⌕",
                s.home_empty_title,
                s.home_empty_message,
                Some(s.home_empty_action),
            ),
            after_update_toast_pending: false,
            update_ready: None,
            update_banner_dismissed: false,
            update_applying: false,
            update_banner_rect: Rect::default(),
            update_whats_new_btn: Button::new(s.update_whats_new_button, ButtonStyle::Standard),
            update_restart_btn: Button::new(s.update_restart_button, ButtonStyle::Accent),
            update_dismiss_btn: Button::new("✕", ButtonStyle::Subtle),
            whats_new_scroll_y: 0.0,
            whats_new_restart_btn: Button::new(s.update_restart_button, ButtonStyle::Accent),
            whats_new_close_btn: Button::new(s.update_close_button, ButtonStyle::Standard),
            active_modal: HomeModal::None,
            sign_out_ticket: None,
            forgetting_cookies: false,
            dialog_band_rect: Rect::default(),
            confirm_sign_out_btn: Button::new(s.account_sign_out, ButtonStyle::Accent),
            cancel_sign_out_btn: Button::new(s.cancel_button, ButtonStyle::Standard),
            size: Size::default(),
            open_login_once: false,
            open_cookies_login_once: false,
            open_subscriptions_once: false,
            open_settings_once: false,
            str_dearrow_orig_prefix: s.dearrow_original_prefix.to_string(),
            last_dearrow_range: 0..0,
            last_hovered_tile: None,
            selftest,
            selftest_typed: false,
            selftest_logged_suggest: false,
            selftest_logged_video_history: false,
            selftest_history_logged_tick: None,
            selftest_cookies_forget_sent: false,
            selftest_update_action_sent: false,
        }
    }

    /// Показать тост «Обновлено до <версия>» после старта с `--after-update` (4.1).
    pub fn with_after_update(mut self) -> Self {
        self.after_update_toast_pending = true;
        self
    }

    /// Открыть экран входа сразу при первом показе главной (флаг `--open-login` для проверки).
    pub fn with_open_login(mut self) -> Self {
        self.open_login_once = true;
        self
    }

    /// Открыть мастер входа через браузер сразу при первом показе главной (флаг `--open-cookies-login`).
    pub fn with_open_cookies_login(mut self) -> Self {
        self.open_cookies_login_once = true;
        self
    }

    /// Открыть страницу «Все подписки» сразу при первом показе главной (если пользователь вошёл).
    pub fn with_open_subscriptions(mut self) -> Self {
        self.open_subscriptions_once = true;
        self
    }

    /// Автопроверка подписок без входа: канал → «Подписаться» → назад → вкладка «Подписки» с RSS-лентой.
    pub fn with_subs_selftest(mut self) -> Self {
        self.subs_selftest = 1;
        self
    }

    fn subs_selftest_feed_done(&mut self, ctx: &mut PageContext<'_>) {
        if self.subs_selftest != 2 {
            return;
        }
        self.subs_selftest = 3;
        platform::logging::info(&format!(
            "selftest_stage=subs_feed local_mode={} tab_subs={} channels={:?} videos={}",
            self.local_subs_mode,
            self.active_tab == HomeTab::Subscriptions,
            self.sub_channels_count,
            self.sub_videos.len()
        ));
        ctx.schedule_timer(SUBS_SELFTEST_TIMER_ID, 4000);
    }

    fn subs_selftest_finish(&mut self, ctx: &mut PageContext<'_>) {
        ctx.cancel_timer(SUBS_SELFTEST_TIMER_ID);
        let pass = self.local_subs_mode
            && self.active_tab == HomeTab::Subscriptions
            && self.sub_channels_count.unwrap_or(0) >= 1
            && !self.sub_videos.is_empty();
        // Убрать за собой подписку, сделанную автопроверкой.
        {
            let mut subs = services::local_subs();
            subs.unsubscribe(SUBS_SELFTEST_CHANNEL);
            if let Err(e) = subs.save() {
                platform::logging::warn(&format!("subs selftest cleanup: {e}"));
            }
        }
        services::invalidate_subscription_feed_cache();
        platform::logging::info(if pass {
            "selftest_status=PASS"
        } else {
            "selftest_status=FAIL"
        });
        ctx.request_exit();
    }

    /// Открыть страницу «Настройки» сразу при первом показе главной (флаг `--open-settings` для проверки).
    pub fn with_open_settings(mut self) -> Self {
        self.open_settings_once = true;
        self
    }

    /// Вкладка «Подписки» строится из RSS каналов: подписки аккаунта Google (+ локальные) или только локальные.
    fn rss_subs(&self) -> bool {
        self.oauth_signed_in || self.local_subs_mode
    }

    /// Подписки без входа: вкладки появляются, когда есть хоть одна локальная подписка
    /// и нет входа ни через Google, ни через браузер.
    fn sync_local_subs_mode(&mut self, ctx: &mut PageContext<'_>) {
        let want =
            !self.cookies_signed_in && !self.oauth_signed_in && !services::local_subs().is_empty();
        if want {
            if !self.local_subs_mode {
                self.local_subs_mode = true;
                self.active_tab = HomeTab::Subscriptions;
            }
            let loading = matches!(self.sub_state, SubFeedState::Loading { .. });
            if !loading
                && (services::cached_subscription_feed().is_none()
                    || matches!(
                        self.sub_state,
                        SubFeedState::Idle | SubFeedState::Error { .. }
                    ))
            {
                self.start_subscriptions_load(ctx, false);
            }
        } else if self.local_subs_mode {
            self.local_subs_mode = false;
            if !self.oauth_signed_in {
                self.clear_subscriptions_ui();
            }
            if !self.cookies_signed_in && !self.oauth_signed_in {
                self.active_tab = HomeTab::LocalHistory;
            }
        }
    }

    fn has_tabs(&self) -> bool {
        self.cookies_signed_in || self.rss_subs()
    }

    fn visible_tabs(&self) -> Vec<HomeTab> {
        if self.cookies_signed_in {
            vec![
                HomeTab::Recommended,
                HomeTab::Subscriptions,
                HomeTab::YoutubeHistory,
                HomeTab::WatchLater,
                HomeTab::LocalHistory,
            ]
        } else if self.rss_subs() {
            vec![HomeTab::Subscriptions, HomeTab::LocalHistory]
        } else {
            Vec::new()
        }
    }

    fn active_cookie_kind(&self) -> Option<CookieFeedKind> {
        if !self.cookies_signed_in {
            return None;
        }
        CookieFeedKind::from_tab(self.active_tab)
    }

    fn active_cards(&self) -> &[VideoCard] {
        if let Some(kind) = self.active_cookie_kind() {
            return &self.cookie_feeds[kind.idx()].videos;
        }
        if self.rss_subs() && self.active_tab == HomeTab::Subscriptions {
            &self.sub_videos
        } else {
            &self.recent_cards
        }
    }

    fn show_update_banner(&self) -> bool {
        self.update_ready.is_some()
            && !self.update_banner_dismissed
            && self.active_modal == HomeModal::None
    }

    fn maybe_request_visible_dearrow(&mut self, ctx: &PageContext<'_>) {
        if !self.show_grid() {
            return;
        }
        let range = self.grid.visible_index_range();
        if range != self.last_dearrow_range && !range.is_empty() {
            self.last_dearrow_range = range;
            dearrow_ui::request_visible_grid(ctx, &self.grid);
        }
    }

    fn update_all_subs_button_label(&mut self) {
        let label = match self.sub_channels_count {
            Some(n) if n > 0 => format!("{} ({n}) ›", self.all_subs_label),
            _ => format!("{} ›", self.all_subs_label),
        };
        self.all_subs_btn.set_label(label);
    }

    fn reload_history_data(&mut self, ctx: &PageContext<'_>) {
        let s = ctx.strings();
        let hist = services::history();
        let recent = hist.recent(RECENT_LIMIT);
        self.recent_cards = recent.iter().map(|e| e.to_card()).collect();
        self.recent_tiles = recent
            .iter()
            .map(|e| services::history_tile(e, s.live_badge))
            .collect();
    }

    fn clear_subscriptions_ui(&mut self) {
        self.sub_state = SubFeedState::Idle;
        self.sub_channels_count = None;
        self.sub_videos.clear();
        self.sub_tiles.clear();
        self.loading_ring.set_active(false);
        self.update_all_subs_button_label();
    }

    fn clear_cookie_feeds_ui(&mut self) {
        for cf in &mut self.cookie_feeds {
            cf.clear();
        }
        self.cookie_expiry_warn_days = None;
        self.more_ring.set_active(false);
    }

    fn start_subscriptions_load(&mut self, ctx: &mut PageContext<'_>, force_refresh: bool) {
        if force_refresh {
            services::invalidate_subscriptions_cache();
        } else if let Some(cached) = services::cached_subscription_feed() {
            self.apply_subscription_feed(ctx, cached);
            return;
        }

        self.sub_videos.clear();
        self.sub_tiles.clear();
        let req = if self.oauth_signed_in {
            DataRequest::SubscriptionFeed
        } else {
            DataRequest::LocalSubscriptionFeed
        };
        let ticket = services::request(ctx, req);
        self.sub_state = SubFeedState::Loading { ticket };
        self.loading_ring.set_active(true);
        if self.active_tab == HomeTab::Subscriptions {
            self.grid.hide(ctx);
        }
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn start_cookie_feed_load(&mut self, ctx: &mut PageContext<'_>, kind: CookieFeedKind) {
        let cf = &mut self.cookie_feeds[kind.idx()];
        cf.clear();
        let ticket = services::request(ctx, kind.request());
        cf.feed.start(ticket);
        if self.active_cookie_kind() == Some(kind) {
            self.loading_ring.set_active(true);
            self.more_ring.set_active(false);
            self.grid.set_items(Vec::new(), false);
            self.grid.hide(ctx);
        }
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn trigger_cookie_load_more(&mut self, ctx: &mut PageContext<'_>) {
        let Some(kind) = self.active_cookie_kind() else {
            self.grid.set_loading_more(false);
            return;
        };
        let cf = &mut self.cookie_feeds[kind.idx()];
        let Some(token) = cf.feed.next_token().map(str::to_owned) else {
            self.grid.set_loading_more(false);
            return;
        };
        let ticket = services::request(ctx, DataRequest::CookieMore(token));
        if cf.feed.start_more(ticket) {
            self.more_ring.set_active(true);
            ctx.set_animating(true);
            ctx.request_redraw();
        } else {
            self.grid.set_loading_more(false);
        }
    }

    fn apply_subscription_feed(&mut self, ctx: &mut PageContext<'_>, feed: SubscriptionFeedData) {
        let s = ctx.strings();
        if feed.offline_since.is_some() {
            ctx.show_toast(s.offline_feed_toast.to_string());
        }
        self.loading_ring.set_active(false);
        self.relogin_prompted = false;
        self.sub_channels_count = Some(feed.channels_count);
        self.sub_tiles = feed
            .videos
            .iter()
            .map(|v| services::video_tile(v, s.live_badge))
            .collect();
        self.sub_videos = feed.videos;
        self.sub_state = SubFeedState::Ready;
        self.update_all_subs_button_label();
        self.sync_active_view(ctx);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn show_grid(&self) -> bool {
        if let Some(kind) = self.active_cookie_kind() {
            return self.cookie_feeds[kind.idx()].show_grid();
        }
        if !self.rss_subs() || self.active_tab == HomeTab::LocalHistory {
            !self.recent_cards.is_empty()
        } else {
            matches!(self.sub_state, SubFeedState::Ready) && !self.sub_videos.is_empty()
        }
    }

    fn sync_active_view(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();

        // 1. Активна одна из 4 вкладок cookies (3.1).
        if let Some(kind) = self.active_cookie_kind() {
            let cf = &self.cookie_feeds[kind.idx()];
            match cf.feed.status() {
                FeedStatus::Idle | FeedStatus::LoadingFirst => {
                    self.grid.set_items(Vec::new(), false);
                    self.grid.hide(ctx);
                    self.loading_ring.set_active(true);
                    self.more_ring.set_active(false);
                }
                FeedStatus::Empty => {
                    self.loading_ring.set_active(false);
                    self.more_ring.set_active(false);
                    self.grid.set_items(Vec::new(), false);
                    self.grid.hide(ctx);
                    self.status_view = StatusView::new(
                        "★",
                        s.cookies_feed_empty_title,
                        s.cookies_feed_empty_message,
                        Some(s.subs_refresh),
                    );
                }
                FeedStatus::FailedFirst(key) => {
                    self.loading_ring.set_active(false);
                    self.more_ring.set_active(false);
                    self.grid.set_items(Vec::new(), false);
                    self.grid.hide(ctx);
                    if cf.needs_relogin {
                        self.status_view = StatusView::new(
                            "!",
                            s.cookies_relogin_title,
                            s.error_text(key),
                            Some(s.cookies_relogin_button),
                        );
                    } else {
                        self.status_view = StatusView::new(
                            "!",
                            s.error_heading,
                            s.error_text(key),
                            Some(s.retry_button),
                        );
                    }
                }
                FeedStatus::Ready
                | FeedStatus::LoadingMore
                | FeedStatus::End
                | FeedStatus::FailedMore(_) => {
                    self.loading_ring.set_active(false);
                    self.more_ring
                        .set_active(matches!(cf.feed.status(), FeedStatus::LoadingMore));
                    if cf.tiles.is_empty() {
                        self.grid.set_items(Vec::new(), false);
                        self.grid.hide(ctx);
                        self.status_view = StatusView::new(
                            "★",
                            s.cookies_feed_empty_title,
                            s.cookies_feed_empty_message,
                            Some(s.subs_refresh),
                        );
                    } else {
                        let has_more = cf.feed.next_token().is_some();
                        self.grid.set_items(cf.tiles.clone(), has_more);
                        self.last_dearrow_range = 0..0;
                        dearrow_ui::sync_grid_titles(ctx, &cf.videos, &mut self.grid);
                    }
                }
            }
            return;
        }

        // 2. Локальная история.
        self.more_ring.set_active(false);
        if !self.rss_subs() || self.active_tab == HomeTab::LocalHistory {
            self.loading_ring.set_active(false);
            if self.recent_tiles.is_empty() {
                self.grid.set_items(Vec::new(), false);
                self.grid.hide(ctx);
                self.status_view = StatusView::new(
                    "⌕",
                    s.home_empty_title,
                    s.home_empty_message,
                    Some(s.home_empty_action),
                );
            } else {
                self.grid.set_items(self.recent_tiles.clone(), false);
                self.last_dearrow_range = 0..0;
                dearrow_ui::sync_grid_titles(ctx, &self.recent_cards, &mut self.grid);
            }
            return;
        }

        // 3. Активна вкладка «Подписки» (OAuth + RSS).
        match &self.sub_state {
            SubFeedState::Idle | SubFeedState::Loading { .. } => {
                self.grid.set_items(Vec::new(), false);
                self.grid.hide(ctx);
                self.loading_ring.set_active(true);
            }
            SubFeedState::Ready => {
                self.loading_ring.set_active(false);
                if self.sub_tiles.is_empty() {
                    self.grid.set_items(Vec::new(), false);
                    self.grid.hide(ctx);
                    if self.sub_channels_count.unwrap_or(0) == 0 {
                        self.status_view = StatusView::new(
                            "★",
                            s.subs_empty_channels_title,
                            s.subs_empty_channels_message,
                            Some(s.home_empty_action),
                        );
                    } else {
                        self.status_view = StatusView::new(
                            "★",
                            s.subs_empty_feed_title,
                            s.subs_empty_feed_message,
                            Some(s.home_all_subscriptions),
                        );
                    }
                } else {
                    self.grid.set_items(self.sub_tiles.clone(), false);
                    self.last_dearrow_range = 0..0;
                    dearrow_ui::sync_grid_titles(ctx, &self.sub_videos, &mut self.grid);
                }
            }
            SubFeedState::Error {
                l10n_key,
                needs_relogin,
            } => {
                self.loading_ring.set_active(false);
                self.grid.set_items(Vec::new(), false);
                self.grid.hide(ctx);
                let btn = if *needs_relogin {
                    Some(s.subs_relogin_button)
                } else {
                    Some(s.retry_button)
                };
                self.status_view =
                    StatusView::new("!", s.error_heading, s.error_text(l10n_key), btn);
            }
        }
    }

    fn switch_tab(&mut self, ctx: &mut PageContext<'_>, tab: HomeTab) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        if let Some(kind) = self.active_cookie_kind() {
            if matches!(
                self.cookie_feeds[kind.idx()].feed.status(),
                FeedStatus::Idle
            ) {
                self.start_cookie_feed_load(ctx, kind);
            }
        } else if self.rss_subs()
            && tab == HomeTab::Subscriptions
            && matches!(self.sub_state, SubFeedState::Idle)
        {
            self.start_subscriptions_load(ctx, false);
        }
        self.sync_active_view(ctx);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn tab_label(&self, tab: HomeTab) -> String {
        match tab {
            HomeTab::Recommended => self.tab_recommended_label.clone(),
            HomeTab::Subscriptions => {
                if !self.cookies_signed_in
                    && matches!(self.sub_state, SubFeedState::Ready)
                    && !self.sub_videos.is_empty()
                {
                    format!("{} ({})", self.section_subs_heading, self.sub_videos.len())
                } else {
                    self.section_subs_heading.clone()
                }
            }
            HomeTab::YoutubeHistory => self.tab_yt_history_label.clone(),
            HomeTab::WatchLater => self.tab_watch_later_label.clone(),
            HomeTab::LocalHistory => {
                let base = if self.cookies_signed_in {
                    &self.tab_local_history_label
                } else {
                    &self.section_recent_heading
                };
                if self.recent_cards.is_empty() {
                    base.clone()
                } else {
                    format!("{base} ({})", self.recent_cards.len())
                }
            }
        }
    }

    fn open_search(&self, ctx: &mut PageContext<'_>, query: String) {
        let s = ctx.strings();
        if let Some(video_id) = extract_youtube_video_id(&query) {
            let card = VideoCard {
                id: video_id,
                title: String::new(),
                channel: yt_core::ChannelRef::default(),
                duration_text: String::new(),
                views_text: String::new(),
                published_text: String::new(),
                is_live: false,
            };
            ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
            return;
        }
        ctx.navigate(Box::new(SearchPage::new(s, query, self.selftest.clone())));
    }

    fn open_login(&self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        ctx.navigate(Box::new(LoginPage::new(s)));
    }

    fn open_cookies_login(&self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        ctx.navigate(Box::new(CookieLoginPage::with_selftest(
            s,
            self.selftest.clone(),
        )));
    }

    fn open_all_subscriptions(&self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        ctx.navigate(Box::new(SubscriptionsPage::new(s)));
    }

    fn trigger_apply_update(&mut self, ctx: &mut PageContext<'_>) {
        if self.update_applying || self.update_ready.is_none() {
            return;
        }
        self.update_applying = true;
        self.update_restart_btn.enabled = false;
        self.update_restart_btn
            .set_label(self.str_update_applying.clone());
        self.whats_new_restart_btn.enabled = false;
        self.whats_new_restart_btn
            .set_label(self.str_update_applying.clone());
        services::apply_app_update_async(ctx);
        ctx.request_redraw();
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        match step {
            SelftestStep::HomeEmpty => {
                if ticks == 3 {
                    platform::logging::info(&format!(
                        "selftest_stage=home_empty history={}",
                        self.recent_cards.len()
                    ));
                }
                if ticks >= 10 && !self.selftest_typed {
                    self.selftest_typed = true;
                    st.set_step(SelftestStep::HomeSuggest);
                    self.search.focus(ctx);
                    let _ = self
                        .search
                        .on_input(ctx, &InputEvent::TextInput("космос".to_string()));
                }
            }
            SelftestStep::HomeSuggest => {
                let count = self.search.suggestions().len();
                if count > 0 && !self.selftest_logged_suggest {
                    self.selftest_logged_suggest = true;
                    let first = self
                        .search
                        .suggestions()
                        .first()
                        .cloned()
                        .unwrap_or_default();
                    st.record_suggestions(count);
                    platform::logging::info(&format!(
                        "selftest_stage=suggest count={count} first=\"{first}\""
                    ));
                }
                if (self.selftest_logged_suggest && ticks >= 10) || ticks >= 22 {
                    if !self.selftest_logged_suggest {
                        st.record_suggestions(count);
                        platform::logging::info(&format!("selftest_stage=suggest count={count}"));
                    }
                    st.set_step(SelftestStep::SearchFirst);
                    let (_, action) = self.search.on_input(
                        ctx,
                        &InputEvent::KeyDown {
                            key: Key::Enter,
                            modifiers: Modifiers::default(),
                            repeat: false,
                        },
                    );
                    let query = match action {
                        SearchBarAction::Submit(q) => q,
                        SearchBarAction::None => "космос".to_string(),
                    };
                    self.open_search(ctx, query);
                }
            }
            SelftestStep::BackToHomeHistory => {
                if ticks == 5 {
                    platform::logging::info(&format!(
                        "selftest_stage=home_history count={}",
                        self.recent_cards.len()
                    ));
                    st.finish(self.recent_cards.len());
                } else if ticks >= 12 {
                    ctx.request_exit();
                }
            }
            SelftestStep::VideoSearchSubmit if ticks >= 3 => {
                st.set_step(SelftestStep::VideoSearchLoaded);
                self.open_search(ctx, "космос".to_string());
            }
            SelftestStep::VideoHomeHistory => {
                if ticks >= 5 && !self.selftest_logged_video_history {
                    self.selftest_logged_video_history = true;
                    self.selftest_history_logged_tick = Some(ticks);
                    let ws_mib = platform::query_memory_stats()
                        .map(|m| m.working_set_mib())
                        .unwrap_or(0.0);
                    let v1_id = st.video1_card().map(|c| c.id).unwrap_or_default();
                    let v2_id = st.video2_card().map(|c| c.id).unwrap_or_default();
                    let (v1_pos, v1_dur, v1_prog, v2_pos, v2_dur, v2_prog) = {
                        let hist = services::history();
                        let e1 = hist.get(&v1_id);
                        let e2 = hist.get(&v2_id);
                        (
                            e1.map(|e| e.position_secs).unwrap_or(0.0),
                            e1.map(|e| e.duration_secs).unwrap_or(0.0),
                            e1.map(|e| e.progress()).unwrap_or(0.0),
                            e2.map(|e| e.position_secs).unwrap_or(0.0),
                            e2.map(|e| e.duration_secs).unwrap_or(0.0),
                            e2.map(|e| e.progress()).unwrap_or(0.0),
                        )
                    };
                    let ok = self.recent_cards.len() >= 2 && v1_prog > 0.0 && v2_prog > 0.0;
                    st.record_history_progress_ok(ok);
                    platform::logging::info(&format!(
                        "selftest_stage=video_home_history count={} v1={}({:.1}/{:.1} {:.0}%) v2={}({:.1}/{:.1} {:.0}%) ok={} ws_mib={:.2}",
                        self.recent_cards.len(),
                        v1_id,
                        v1_pos,
                        v1_dur,
                        v1_prog * 100.0,
                        v2_id,
                        v2_pos,
                        v2_dur,
                        v2_prog * 100.0,
                        ok,
                        ws_mib
                    ));
                }
                if self.selftest_logged_video_history
                    && ticks.saturating_sub(self.selftest_history_logged_tick.unwrap_or(ticks)) >= 6
                {
                    let v1_id = st.video1_card().map(|c| c.id).unwrap_or_default();
                    let resume_card = self
                        .recent_cards
                        .iter()
                        .find(|c| c.id == v1_id)
                        .cloned()
                        .or_else(|| st.video1_card());
                    if let Some(card) = resume_card {
                        st.set_step(SelftestStep::VideoResumeCheck);
                        let s = ctx.strings();
                        ctx.navigate(Box::new(VideoPage::new(s, card, Some(st))));
                    } else {
                        st.set_step(SelftestStep::VideoLeakEnterSearch);
                    }
                }
            }
            SelftestStep::VideoLeakEnterSearch if ticks >= 3 => {
                if st.leak_target_cycles() == 0 {
                    st.finish_video_flow();
                } else {
                    st.set_step(SelftestStep::VideoLeakOnSearch);
                    self.open_search(ctx, "космос".to_string());
                }
            }
            SelftestStep::ExtrasOpenVideo if ticks >= 2 => {
                if let Some(vid) = st.extras_video_id() {
                    let card = VideoCard {
                        id: vid,
                        title: String::new(),
                        channel: yt_core::ChannelRef::default(),
                        duration_text: String::new(),
                        views_text: String::new(),
                        published_text: String::new(),
                        is_live: false,
                    };
                    st.set_step(SelftestStep::ExtrasWaitVideo);
                    let s = ctx.strings();
                    ctx.navigate(Box::new(VideoPage::new(s, card, Some(st))));
                } else {
                    st.finish_extras_flow(false);
                    ctx.request_exit();
                }
            }
            // Автотест 3.1 (`--cookies-selftest`).
            SelftestStep::CookiesOpenWizard if ticks >= 2 => {
                st.set_step(SelftestStep::CookiesWizardSteps);
                self.open_cookies_login(ctx);
            }
            SelftestStep::CookiesHomeTabs => {
                if ticks == 5 {
                    let tabs = self.visible_tabs();
                    let tabs_ok = self.cookies_signed_in
                        && tabs.contains(&HomeTab::Recommended)
                        && tabs.contains(&HomeTab::Subscriptions)
                        && tabs.contains(&HomeTab::YoutubeHistory)
                        && tabs.contains(&HomeTab::WatchLater);
                    let warn_ok = self.cookie_expiry_warn_days.is_some();
                    st.record_cookies_home(tabs_ok, warn_ok);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_home_tabs tabs_ok={tabs_ok} warn_days={:?}",
                        self.cookie_expiry_warn_days
                    ));
                }
                if ticks >= 12 {
                    self.selftest_cookies_forget_sent = false;
                    st.set_step(SelftestStep::CookiesForget);
                }
            }
            SelftestStep::CookiesForget => {
                if !self.selftest_cookies_forget_sent {
                    self.selftest_cookies_forget_sent = true;
                    self.forgetting_cookies = true;
                    services::forget_cookies_async(ctx);
                } else if !self.forgetting_cookies && ticks >= 6 {
                    let ok = !self.cookies_signed_in && account::cookie_jar().is_none();
                    platform::logging::info(&format!("selftest_stage=cookies_forgotten ok={ok}"));
                    st.finish_cookies_flow(ok);
                    ctx.request_exit();
                }
            }
            // Автотест 4.1 (`--update-selftest`).
            SelftestStep::UpdateWaitBanner => {
                if self.update_ready.is_some() {
                    if !self.selftest_update_action_sent && ticks >= 4 {
                        self.selftest_update_action_sent = true;
                        let ver = self
                            .update_ready
                            .as_ref()
                            .map(|r| r.version.as_str())
                            .unwrap_or("");
                        platform::logging::info(&format!(
                            "selftest_stage=update_banner version={ver}"
                        ));
                    } else if self.selftest_update_action_sent && ticks >= 10 {
                        self.selftest_update_action_sent = false;
                        self.active_modal = HomeModal::WhatsNew;
                        self.whats_new_scroll_y = 0.0;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                        st.set_step(SelftestStep::UpdateWhatsNew);
                    }
                } else if ticks >= 40 {
                    platform::logging::warn("selftest_stage=update_banner timeout");
                    ctx.request_exit();
                }
            }
            SelftestStep::UpdateWhatsNew => {
                if ticks == 5 {
                    platform::logging::info("selftest_stage=update_whats_new");
                }
                if ticks >= 10 {
                    self.selftest_update_action_sent = false;
                    st.set_step(SelftestStep::UpdateApply);
                }
            }
            SelftestStep::UpdateApply => {
                if !self.selftest_update_action_sent {
                    self.selftest_update_action_sent = true;
                    platform::logging::info("selftest_stage=update_apply");
                    self.trigger_apply_update(ctx);
                } else if ticks >= 40 {
                    platform::logging::warn("selftest_stage=update_apply timeout");
                    ctx.request_exit();
                }
            }
            SelftestStep::Done if ticks >= 6 => {
                ctx.request_exit();
            }
            _ => {}
        }
    }
}

impl Page for HomePage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.title = s.app_title.to_string();
        self.section_recent_heading = s.home_recent_heading.to_string();
        self.section_subs_heading = s.home_subscriptions_heading.to_string();
        self.tab_recommended_label = s.home_tab_recommended.to_string();
        self.tab_yt_history_label = s.home_tab_yt_history.to_string();
        self.tab_watch_later_label = s.home_tab_watch_later.to_string();
        self.tab_local_history_label = s.home_tab_local_history.to_string();
        self.all_subs_label = s.home_all_subscriptions.to_string();
        self.subs_loading_label = s.subs_loading.to_string();
        self.loading_label = s.loading_label.to_string();
        self.loading_more_label = s.loading_more_label.to_string();
        self.sign_out_title = s.account_sign_out_title.to_string();
        self.sign_out_message = s.account_sign_out_message.to_string();
        self.forget_cookies_title = s.cookies_forget_title.to_string();
        self.forget_cookies_message = s.cookies_forget_message.to_string();
        self.str_update_available_prefix = s.update_available_prefix.to_string();
        self.str_update_whats_new_title_prefix = s.update_whats_new_title_prefix.to_string();
        self.str_update_notes_empty = s.update_notes_empty.to_string();
        self.str_update_applying = s.update_applying_label.to_string();
        self.str_cookies_expiring_prefix = s.cookies_expiring_prefix.to_string();
        self.str_cookies_expiring_days_suffix = s.cookies_expiring_days_suffix.to_string();
        self.str_cookies_expiring_today = s.cookies_expiring_today.to_string();
        self.str_dearrow_orig_prefix = s.dearrow_original_prefix.to_string();
        self.search
            .set_labels(s.search_placeholder, s.search_button);
        self.expiry_update_btn
            .set_label(s.cookies_update_login_button);
        self.retry_more_btn.set_label(s.retry_button);
        self.update_whats_new_btn
            .set_label(s.update_whats_new_button);
        if !self.update_applying {
            self.update_restart_btn.set_label(s.update_restart_button);
            self.whats_new_restart_btn
                .set_label(s.update_restart_button);
        }
        self.whats_new_close_btn.set_label(s.update_close_button);
        self.confirm_sign_out_btn.set_label(s.account_sign_out);
        self.cancel_sign_out_btn.set_label(s.cancel_button);
        self.update_all_subs_button_label();

        // После перезапуска из самообновления (`--after-update`) показываем тост «Обновлено до …».
        if self.after_update_toast_pending {
            self.after_update_toast_pending = false;
            let toast = format!("{} {}", s.update_updated_to_prefix, crate::APP_VERSION);
            platform::logging::info(&format!(
                "app update: after-update toast version={}",
                crate::APP_VERSION
            ));
            ctx.show_toast(toast);
        }

        let is_update_selftest = matches!(
            self.selftest.as_ref().map(|st| st.mode()),
            Some(SelftestMode::UpdateFlow)
        );
        let is_cookies_selftest = matches!(
            self.selftest.as_ref().map(|st| st.mode()),
            Some(SelftestMode::CookiesFlow)
        );

        // Раз в сутки проверяем обновление yt-dlp и самого клиента в фоне.
        if self.selftest.is_none() {
            services::maybe_update_engine(ctx, false);
        }
        if self.selftest.is_none() || is_update_selftest {
            if let Some(rel) = services::ready_app_update() {
                self.update_ready = Some(rel);
            }
            services::maybe_check_app_update(ctx, false);
        }

        self.reload_history_data(ctx);

        let now_oauth = account::session()
            .map(|sess| sess.is_signed_in())
            .unwrap_or(false);
        let jar = account::cookie_jar();
        let now_cookies = jar.is_some();

        if self.open_cookies_login_once {
            self.open_cookies_login_once = false;
            self.open_cookies_login(ctx);
            return;
        }
        if self.open_login_once {
            self.open_login_once = false;
            if account::session().is_some() {
                self.open_login(ctx);
            } else {
                self.open_cookies_login(ctx);
            }
            return;
        }
        if self.subs_selftest == 1 {
            self.subs_selftest = 2;
            let s = ctx.strings();
            ctx.navigate(Box::new(
                ChannelPage::new(s, SUBS_SELFTEST_CHANNEL.to_string(), String::new(), None)
                    .with_subscribe_selftest(),
            ));
            return;
        }
        if self.open_subscriptions_once {
            self.open_subscriptions_once = false;
            if now_oauth {
                self.open_all_subscriptions(ctx);
                return;
            }
        }
        if self.open_settings_once {
            self.open_settings_once = false;
            let s = ctx.strings();
            ctx.navigate(Box::new(SettingsPage::new(s)));
            return;
        }

        if self.selftest.is_some() && !is_cookies_selftest {
            self.oauth_signed_in = false;
            self.local_subs_mode = false;
            self.cookies_signed_in = false;
            self.cookie_expiry_warn_days = None;
            self.active_tab = HomeTab::LocalHistory;
        } else {
            // Состояние входа через cookies (3.1).
            self.cookie_expiry_warn_days = jar.as_ref().and_then(|j| {
                cookie_expiry_warning_days(j.login_expires(), yt_core::auth::now_unix())
            });

            if now_cookies {
                let just_cookie_in = !self.cookies_signed_in;
                self.cookies_signed_in = true;
                if just_cookie_in {
                    self.active_tab = HomeTab::Recommended;
                    for cf in &mut self.cookie_feeds {
                        cf.clear();
                    }
                }
                if let Some(kind) = self.active_cookie_kind() {
                    if !is_cookies_selftest
                        && matches!(
                            self.cookie_feeds[kind.idx()].feed.status(),
                            FeedStatus::Idle | FeedStatus::FailedFirst(_)
                        )
                    {
                        self.start_cookie_feed_load(ctx, kind);
                    }
                }
            } else if self.cookies_signed_in {
                self.cookies_signed_in = false;
                self.clear_cookie_feeds_ui();
                self.active_tab = if now_oauth {
                    HomeTab::Subscriptions
                } else {
                    HomeTab::LocalHistory
                };
            }

            // Состояние входа через OAuth (1.B4).
            if now_oauth {
                let just_oauth_in = !self.oauth_signed_in;
                self.oauth_signed_in = true;
                if !self.cookies_signed_in {
                    if just_oauth_in {
                        self.active_tab = HomeTab::Subscriptions;
                        self.relogin_prompted = false;
                    }
                    if just_oauth_in
                        || services::cached_subscription_feed().is_none()
                        || matches!(
                            self.sub_state,
                            SubFeedState::Idle | SubFeedState::Error { .. }
                        )
                    {
                        self.start_subscriptions_load(ctx, false);
                    }
                }
            } else if self.oauth_signed_in {
                self.oauth_signed_in = false;
                self.clear_subscriptions_ui();
                if !self.cookies_signed_in {
                    self.active_tab = HomeTab::LocalHistory;
                }
            }
            self.sync_local_subs_mode(ctx);
        }

        self.sync_active_view(ctx);
        if self.subs_selftest == 2
            && (!self.local_subs_mode
                || matches!(
                    self.sub_state,
                    SubFeedState::Ready | SubFeedState::Error { .. }
                ))
        {
            self.subs_selftest_feed_done(ctx);
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.active_modal = HomeModal::None;
        self.search.on_leave(ctx);
        self.grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;
        let avail_w = (size.width - left - right_pad).max(320.0);

        // Строка поиска + опциональный баннер напоминания об истечении cookies справа.
        if self.cookie_expiry_warn_days.is_some() && avail_w >= 660.0 {
            let warn_w = (avail_w * 0.44).clamp(320.0, 480.0);
            let search_w = (avail_w - warn_w - 16.0).clamp(280.0, 680.0);
            self.search.layout(left, 10.0, search_w, 48.0);
            let warn_x = size.width - right_pad - warn_w;
            self.expiry_banner_rect = Rect::new(warn_x, 10.0, warn_w, 48.0);
            let btn_w = 136.0;
            self.expiry_update_btn.set_rect(Rect::new(
                self.expiry_banner_rect.right() - btn_w - 6.0,
                15.0,
                btn_w,
                38.0,
            ));
        } else {
            let search_w = avail_w.clamp(320.0, 760.0);
            self.search.layout(left, 10.0, search_w, 48.0);
            self.expiry_banner_rect = Rect::default();
            self.expiry_update_btn.set_rect(Rect::default());
        }

        // Вкладки (pivot) при входе через cookies или OAuth.
        self.tab_rects.clear();
        if self.has_tabs() {
            let tabs = self.visible_tabs();
            let right_reserve = if self.rss_subs() {
                let btn_w = (self.all_subs_btn.label.chars().count() as f32 * 9.0 + 44.0)
                    .clamp(160.0, 240.0);
                self.all_subs_btn.set_rect(Rect::new(
                    size.width - right_pad - btn_w,
                    PIVOT_ROW_Y,
                    btn_w,
                    40.0,
                ));
                btn_w + 16.0
            } else {
                self.all_subs_btn.set_rect(Rect::default());
                150.0
            };

            let tabs_avail = (avail_w - right_reserve).max(240.0);
            let gap = 16.0;
            let raw_widths: Vec<f32> = tabs
                .iter()
                .map(|&t| {
                    let lbl = self.tab_label(t);
                    (lbl.chars().count() as f32 * 9.4 + 20.0).clamp(84.0, 260.0)
                })
                .collect();
            let total_raw: f32 =
                raw_widths.iter().sum::<f32>() + gap * tabs.len().saturating_sub(1) as f32;
            let scale = if total_raw > tabs_avail {
                (tabs_avail / total_raw).max(0.55)
            } else {
                1.0
            };
            let mut tx = left;
            for (tab, rw) in tabs.into_iter().zip(raw_widths) {
                let w = rw * scale;
                self.tab_rects
                    .push((tab, Rect::new(tx, PIVOT_ROW_Y, w, PIVOT_ROW_H)));
                tx += w + gap * scale;
            }
        } else {
            self.all_subs_btn.set_rect(Rect::default());
        }

        // Индикатор / кнопка повтора подгрузки справа в полосе вкладок.
        let more_right = if self.rss_subs() && !self.all_subs_btn.rect.is_empty() {
            self.all_subs_btn.rect.x - 14.0
        } else {
            size.width - right_pad
        };
        self.more_ring
            .set_rect(Rect::new(more_right - 28.0, PIVOT_ROW_Y + 6.0, 28.0, 28.0));
        self.retry_more_btn.set_rect(Rect::new(
            more_right - 136.0,
            PIVOT_ROW_Y + 2.0,
            136.0,
            36.0,
        ));

        let body_top = if self.has_tabs() { 122.0 } else { 114.0 };
        let body_h = (size.height - body_top - 12.0).max(220.0);

        let cx = size.width * 0.5;
        let cy = body_top + body_h * 0.42;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0));
        self.status_view
            .set_bounds(Rect::new(0.0, body_top - 16.0, size.width, body_h));

        if self.show_grid() {
            self.grid.set_horizontal_padding(left, 120.0);
            self.grid
                .layout(ctx, Rect::new(0.0, body_top, size.width, body_h));
            self.maybe_request_visible_dearrow(ctx);
        } else {
            self.grid.hide(ctx);
        }

        // Ненавязчивая полоса обновления внизу главной (4.1).
        if self.show_update_banner() {
            let bw = avail_w.min(760.0);
            let bh = 52.0;
            let bx = (size.width - right_pad - bw).max(left);
            let by = (size.height - bh - 14.0).max(body_top);
            self.update_banner_rect = Rect::new(bx, by, bw, bh);

            let dismiss_w = 40.0;
            let restart_w = 152.0;
            let notes_w = 136.0;
            let by_btn = by + 6.0;
            let bh_btn = 40.0;
            self.update_dismiss_btn.set_rect(Rect::new(
                self.update_banner_rect.right() - dismiss_w - 6.0,
                by_btn,
                dismiss_w,
                bh_btn,
            ));
            self.update_restart_btn.set_rect(Rect::new(
                self.update_dismiss_btn.rect.x - restart_w - 8.0,
                by_btn,
                restart_w,
                bh_btn,
            ));
            self.update_whats_new_btn.set_rect(Rect::new(
                self.update_restart_btn.rect.x - notes_w - 8.0,
                by_btn,
                notes_w,
                bh_btn,
            ));
        } else {
            self.update_banner_rect = Rect::default();
            self.update_whats_new_btn.set_rect(Rect::default());
            self.update_restart_btn.set_rect(Rect::default());
            self.update_dismiss_btn.set_rect(Rect::default());
        }

        // Диалог подтверждения выхода / «Что нового» (Windows 8.1 MessageDialog).
        match self.active_modal {
            HomeModal::WhatsNew => {
                let band_h = (size.height * 0.62).clamp(280.0, 420.0);
                let band_y = ((size.height - band_h) * 0.46).max(20.0);
                self.dialog_band_rect = Rect::new(0.0, band_y, size.width, band_h);
                let dlg_x = (size.width * 0.5 - 320.0).max(left);
                let btn_y = self.dialog_band_rect.bottom() - 62.0;
                self.whats_new_restart_btn
                    .set_rect(Rect::new(dlg_x, btn_y, 176.0, 44.0));
                self.whats_new_close_btn
                    .set_rect(Rect::new(dlg_x + 192.0, btn_y, 152.0, 44.0));
                self.confirm_sign_out_btn.set_rect(Rect::default());
                self.cancel_sign_out_btn.set_rect(Rect::default());
            }
            HomeModal::SignOutOAuth | HomeModal::ForgetCookies | HomeModal::None => {
                let band_h = 216.0;
                let band_y = ((size.height - band_h) * 0.46).max(24.0);
                self.dialog_band_rect = Rect::new(0.0, band_y, size.width, band_h);
                let dlg_x = (size.width * 0.5 - 260.0).max(left);
                let btn_y = band_y + 142.0;
                self.confirm_sign_out_btn
                    .set_rect(Rect::new(dlg_x, btn_y, 168.0, 44.0));
                self.cancel_sign_out_btn
                    .set_rect(Rect::new(dlg_x + 184.0, btn_y, 168.0, 44.0));
                self.whats_new_restart_btn.set_rect(Rect::default());
                self.whats_new_close_btn.set_rect(Rect::default());
            }
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);
        let right_pad = 48.0;

        self.search.render_bar(ctx);

        // Напоминание об истечении cookies за 7 дней (3.1).
        if let Some(days) = self.cookie_expiry_warn_days {
            if !self.expiry_banner_rect.is_empty() {
                let r = self.expiry_banner_rect;
                ctx.fill_rect(r, theme.warning_bg.with_alpha(0.28));
                ctx.fill_rect(Rect::new(r.x, r.y, 4.0, r.height), theme.warning_bg);
                ctx.stroke_rect(r, theme.warning_bg, 1.0);
                let msg = if days == 0 {
                    self.str_cookies_expiring_today.clone()
                } else {
                    format!(
                        "{} {} {}",
                        self.str_cookies_expiring_prefix,
                        days,
                        self.str_cookies_expiring_days_suffix
                    )
                };
                let tw = (self.expiry_update_btn.rect.x - r.x - 20.0).max(100.0);
                ctx.draw_text(
                    &msg,
                    Rect::new(r.x + 14.0, r.y + 8.0, tw, 34.0),
                    TextStyle::Small,
                    theme.text_primary,
                    TextAlign::Leading,
                    true,
                );
                self.expiry_update_btn.render(ctx);
            }
        }

        if self.has_tabs() {
            for &(tab, rect) in &self.tab_rects {
                let label = self.tab_label(tab);
                let active = self.active_tab == tab;
                let hovered = self.hovered_tab == Some(tab);
                if hovered && !active {
                    ctx.fill_rect(rect, theme.text_primary.with_alpha(0.08));
                }
                let color = if active {
                    theme.text_primary
                } else if hovered {
                    theme.text_primary.with_alpha(0.85)
                } else {
                    theme.text_secondary
                };
                ctx.draw_text(
                    &label,
                    Rect::new(rect.x, rect.y + 6.0, rect.width, 32.0),
                    TextStyle::Subheading,
                    color,
                    TextAlign::Leading,
                    false,
                );
                if active {
                    ctx.fill_rect(
                        Rect::new(rect.x, rect.bottom() - 3.0, rect.width * 0.72, 3.0),
                        theme.accent,
                    );
                }
            }

            if self.rss_subs() && !self.all_subs_btn.rect.is_empty() {
                self.all_subs_btn.render(ctx);
            }

            // Индикатор подгрузки следующей страницы для активной вкладки cookies.
            if let Some(kind) = self.active_cookie_kind() {
                let cf = &self.cookie_feeds[kind.idx()];
                match cf.feed.status() {
                    FeedStatus::LoadingMore => {
                        self.more_ring.render(ctx);
                        ctx.draw_text(
                            &self.loading_more_label,
                            Rect::new(
                                self.more_ring.rect.x - 130.0,
                                PIVOT_ROW_Y + 10.0,
                                122.0,
                                22.0,
                            ),
                            TextStyle::Small,
                            theme.text_secondary,
                            TextAlign::Trailing,
                            false,
                        );
                    }
                    FeedStatus::FailedMore(_) => {
                        self.retry_more_btn.render(ctx);
                    }
                    _ => {}
                }
            }

            ctx.fill_rect(
                Rect::new(
                    left,
                    PIVOT_ROW_Y + PIVOT_ROW_H,
                    (self.size.width - left - right_pad).max(120.0),
                    1.0,
                ),
                theme.border.with_alpha(0.5),
            );

            // Контент активной вкладки (сетка рисуется в retained-слое `page_content_visual`).
            if let Some(kind) = self.active_cookie_kind() {
                let cf = &self.cookie_feeds[kind.idx()];
                match cf.feed.status() {
                    FeedStatus::Idle | FeedStatus::LoadingFirst => {
                        self.loading_ring.render(ctx);
                        let ly = self.loading_ring.rect.bottom() + 14.0;
                        ctx.draw_text(
                            &self.loading_label,
                            Rect::new(40.0, ly, (self.size.width - 80.0).max(160.0), 26.0),
                            TextStyle::Body,
                            theme.text_secondary,
                            TextAlign::Center,
                            false,
                        );
                    }
                    FeedStatus::Empty | FeedStatus::FailedFirst(_) => {
                        self.status_view.render(ctx);
                    }
                    _ if cf.videos.is_empty() => {
                        self.status_view.render(ctx);
                    }
                    _ => {}
                }
            } else if self.rss_subs() && self.active_tab == HomeTab::Subscriptions {
                match &self.sub_state {
                    SubFeedState::Idle | SubFeedState::Loading { .. } => {
                        self.loading_ring.render(ctx);
                        let ly = self.loading_ring.rect.bottom() + 14.0;
                        ctx.draw_text(
                            &self.subs_loading_label,
                            Rect::new(40.0, ly, (self.size.width - 80.0).max(160.0), 26.0),
                            TextStyle::Body,
                            theme.text_secondary,
                            TextAlign::Center,
                            false,
                        );
                    }
                    SubFeedState::Error { .. } => {
                        self.status_view.render(ctx);
                    }
                    SubFeedState::Ready if self.sub_videos.is_empty() => {
                        self.status_view.render(ctx);
                    }
                    SubFeedState::Ready => {}
                }
            } else if self.recent_cards.is_empty() {
                self.status_view.render(ctx);
            }
        } else if self.recent_cards.is_empty() {
            self.status_view.render(ctx);
        } else {
            let heading = format!(
                "{} ({})",
                self.section_recent_heading,
                self.recent_cards.len()
            );
            ctx.draw_text(
                &heading,
                Rect::new(
                    left,
                    72.0,
                    (self.size.width - left - right_pad).max(200.0),
                    34.0,
                ),
                TextStyle::SectionTitle,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
        }

        // Подсказка с исходным названием YouTube при наведении на плитку с заменой DeArrow.
        if self.show_grid()
            && self.active_modal == HomeModal::None
            && !self.search.is_dropdown_open()
        {
            if let Some(idx) = self.grid.hovered_index() {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    self.active_cards(),
                    self.grid.items(),
                    idx,
                ) {
                    if let Some(r) = self.grid.tile_rect(idx) {
                        dearrow_ui::render_original_tooltip(
                            ctx,
                            r,
                            self.size,
                            &self.str_dearrow_orig_prefix,
                            orig,
                        );
                    }
                }
            }
        }

        // Ненавязчивая полоса обновления клиента внизу главной (4.1).
        if self.show_update_banner() {
            if let Some(rel) = &self.update_ready {
                let r = self.update_banner_rect;
                ctx.fill_rect(r, theme.surface.with_alpha(0.97));
                ctx.fill_rect(Rect::new(r.x, r.y, 4.0, r.height), theme.accent);
                ctx.stroke_rect(r, theme.accent, 1.5);
                let text = format!("{} {}", self.str_update_available_prefix, rel.version);
                let text_w = (self.update_whats_new_btn.rect.x - r.x - 24.0).max(120.0);
                ctx.draw_text(
                    &text,
                    Rect::new(r.x + 16.0, r.y + 15.0, text_w, 24.0),
                    TextStyle::BodyStrong,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );
                self.update_whats_new_btn.render(ctx);
                self.update_restart_btn.render(ctx);
                self.update_dismiss_btn.render(ctx);
            }
        }

        // Подсказки поиска рисуются поверх секции и retained-сетки плиток.
        self.search.render_dropdown(ctx);

        // Модальные оверлеи поверх всего (выход OAuth / забыть cookies / «Что нового»).
        if self.active_modal != HomeModal::None {
            ctx.fill_rect(
                Rect::new(0.0, 0.0, self.size.width, self.size.height),
                Color::from_rgba_u8(0, 0, 0, 175),
            );
            ctx.fill_rect(self.dialog_band_rect, theme.surface);
            ctx.fill_rect(
                Rect::new(0.0, self.dialog_band_rect.y, self.size.width, 2.0),
                theme.accent,
            );
            ctx.fill_rect(
                Rect::new(
                    0.0,
                    self.dialog_band_rect.bottom() - 2.0,
                    self.size.width,
                    2.0,
                ),
                theme.accent,
            );

            match self.active_modal {
                HomeModal::WhatsNew => {
                    let dlg_x = self.whats_new_restart_btn.rect.x;
                    let dlg_w = (self.size.width - dlg_x - right_pad).clamp(360.0, 680.0);
                    let ver = self
                        .update_ready
                        .as_ref()
                        .map(|r| r.version.as_str())
                        .unwrap_or("");
                    let heading = format!("{} {ver}", self.str_update_whats_new_title_prefix);
                    ctx.draw_text(
                        &heading,
                        Rect::new(dlg_x, self.dialog_band_rect.y + 22.0, dlg_w, 38.0),
                        TextStyle::SectionTitle,
                        theme.text_primary,
                        TextAlign::Leading,
                        false,
                    );
                    let notes_plain = self
                        .update_ready
                        .as_ref()
                        .map(|r| format_release_notes_plain(&r.notes))
                        .unwrap_or_default();
                    let body = if notes_plain.is_empty() {
                        self.str_update_notes_empty.as_str()
                    } else {
                        notes_plain.as_str()
                    };
                    let notes_box = Rect::new(
                        dlg_x,
                        self.dialog_band_rect.y + 68.0,
                        dlg_w,
                        (self.whats_new_restart_btn.rect.y - (self.dialog_band_rect.y + 82.0))
                            .max(80.0),
                    );
                    ctx.push_clip(notes_box);
                    ctx.draw_text(
                        body,
                        Rect::new(
                            notes_box.x,
                            notes_box.y - self.whats_new_scroll_y,
                            notes_box.width,
                            2400.0,
                        ),
                        TextStyle::Body,
                        theme.text_secondary,
                        TextAlign::Leading,
                        true,
                    );
                    ctx.pop_clip();
                    self.whats_new_restart_btn.render(ctx);
                    self.whats_new_close_btn.render(ctx);
                }
                HomeModal::SignOutOAuth | HomeModal::ForgetCookies => {
                    let dlg_x = self.confirm_sign_out_btn.rect.x;
                    let dlg_w = (self.size.width - dlg_x - right_pad).clamp(320.0, 620.0);
                    let (t, m) = if self.active_modal == HomeModal::ForgetCookies {
                        (&self.forget_cookies_title, &self.forget_cookies_message)
                    } else {
                        (&self.sign_out_title, &self.sign_out_message)
                    };
                    ctx.draw_text(
                        t,
                        Rect::new(dlg_x, self.dialog_band_rect.y + 24.0, dlg_w, 38.0),
                        TextStyle::SectionTitle,
                        theme.text_primary,
                        TextAlign::Leading,
                        false,
                    );
                    ctx.draw_text(
                        m,
                        Rect::new(dlg_x, self.dialog_band_rect.y + 72.0, dlg_w, 54.0),
                        TextStyle::Body,
                        theme.text_secondary,
                        TextAlign::Leading,
                        true,
                    );
                    self.confirm_sign_out_btn.render(ctx);
                    self.cancel_sign_out_btn.render(ctx);
                }
                HomeModal::None => {}
            }
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        // 1. Модальный оверлей перехватывает весь ввод.
        match self.active_modal {
            HomeModal::WhatsNew => {
                if let InputEvent::KeyDown {
                    key: Key::Escape,
                    repeat: false,
                    ..
                } = ev
                {
                    if !self.update_applying {
                        self.active_modal = HomeModal::None;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                    return true;
                }
                if let InputEvent::MouseWheel { delta_y, .. } = ev {
                    self.whats_new_scroll_y =
                        (self.whats_new_scroll_y - delta_y * 44.0).clamp(0.0, 1200.0);
                    ctx.request_redraw();
                    return true;
                }
                let (d1, c_restart) = self.whats_new_restart_btn.on_input(ev);
                let (d2, c_close) = self.whats_new_close_btn.on_input(ev);
                if d1 || d2 {
                    ctx.request_redraw();
                }
                if c_restart {
                    self.trigger_apply_update(ctx);
                    return true;
                }
                if c_close && !self.update_applying {
                    self.active_modal = HomeModal::None;
                    let sz = self.size;
                    self.layout(ctx, sz);
                    ctx.request_redraw();
                    return true;
                }
                if let InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } = ev
                {
                    if !self.update_applying && !self.dialog_band_rect.contains(*pos) {
                        self.active_modal = HomeModal::None;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                }
                return true;
            }
            HomeModal::SignOutOAuth | HomeModal::ForgetCookies => {
                let busy = self.sign_out_ticket.is_some() || self.forgetting_cookies;
                if let InputEvent::KeyDown {
                    key: Key::Escape,
                    repeat: false,
                    ..
                } = ev
                {
                    if !busy {
                        self.active_modal = HomeModal::None;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                    return true;
                }
                let (d1, c_confirm) = self.confirm_sign_out_btn.on_input(ev);
                let (d2, c_cancel) = self.cancel_sign_out_btn.on_input(ev);
                if d1 || d2 {
                    ctx.request_redraw();
                }
                if c_confirm && !busy {
                    self.confirm_sign_out_btn.enabled = false;
                    self.cancel_sign_out_btn.enabled = false;
                    if self.active_modal == HomeModal::ForgetCookies {
                        self.forgetting_cookies = true;
                        services::forget_cookies_async(ctx);
                    } else {
                        let ticket = services::request(ctx, DataRequest::SignOut);
                        self.sign_out_ticket = Some(ticket);
                    }
                    ctx.request_redraw();
                    return true;
                }
                if c_cancel && !busy {
                    self.active_modal = HomeModal::None;
                    let sz = self.size;
                    self.layout(ctx, sz);
                    ctx.request_redraw();
                    return true;
                }
                if let InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } = ev
                {
                    if !busy && !self.dialog_band_rect.contains(*pos) {
                        self.active_modal = HomeModal::None;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                }
                return true;
            }
            HomeModal::None => {}
        }

        // 2. Поиск и выпадающие подсказки.
        let (handled, action) = self.search.on_input(ctx, ev);
        if let SearchBarAction::Submit(q) = action {
            self.open_search(ctx, q);
            return true;
        }
        if handled {
            return true;
        }

        // 3. Полоса обновления внизу главной (4.1) — перехватывает клики внутри себя.
        if self.show_update_banner() {
            let (d1, c_notes) = self.update_whats_new_btn.on_input(ev);
            let (d2, c_restart) = self.update_restart_btn.on_input(ev);
            let (d3, c_dismiss) = self.update_dismiss_btn.on_input(ev);
            if d1 || d2 || d3 {
                ctx.request_redraw();
            }
            if c_notes {
                self.active_modal = HomeModal::WhatsNew;
                self.whats_new_scroll_y = 0.0;
                let sz = self.size;
                self.layout(ctx, sz);
                ctx.request_redraw();
                return true;
            }
            if c_restart {
                self.trigger_apply_update(ctx);
                return true;
            }
            if c_dismiss {
                self.update_banner_dismissed = true;
                let sz = self.size;
                self.layout(ctx, sz);
                ctx.request_redraw();
                return true;
            }
            if let InputEvent::PointerDown { pos, .. } | InputEvent::PointerUp { pos, .. } = ev {
                if self.update_banner_rect.contains(*pos) {
                    return true;
                }
            }
        }

        // 4. Кнопка «Обновить вход» в баннере истечения cookies (3.1).
        if self.cookie_expiry_warn_days.is_some() && !self.expiry_update_btn.rect.is_empty() {
            let (d, clicked) = self.expiry_update_btn.on_input(ev);
            if d {
                ctx.request_redraw();
            }
            if clicked {
                self.open_cookies_login(ctx);
                return true;
            }
        }

        // 5. Вкладки, кнопка «Все подписки ›» и кнопка повтора подгрузки.
        if self.has_tabs() {
            if self.rss_subs() && !self.all_subs_btn.rect.is_empty() {
                let (btn_dirty, btn_clicked) = self.all_subs_btn.on_input(ev);
                if btn_dirty {
                    ctx.request_redraw();
                }
                if btn_clicked {
                    self.open_all_subscriptions(ctx);
                    return true;
                }
            }
            if let Some(kind) = self.active_cookie_kind() {
                if matches!(
                    self.cookie_feeds[kind.idx()].feed.status(),
                    FeedStatus::FailedMore(_)
                ) {
                    let (d, clicked) = self.retry_more_btn.on_input(ev);
                    if d {
                        ctx.request_redraw();
                    }
                    if clicked {
                        self.trigger_cookie_load_more(ctx);
                        return true;
                    }
                }
            }

            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let hit = self
                        .tab_rects
                        .iter()
                        .find(|(_, r)| r.contains(*pos))
                        .map(|(t, _)| *t);
                    if hit != self.hovered_tab {
                        self.hovered_tab = hit;
                        ctx.request_redraw();
                    }
                }
                InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(&(tab, _)) = self.tab_rects.iter().find(|(_, r)| r.contains(*pos)) {
                        self.switch_tab(ctx, tab);
                        return true;
                    }
                }
                _ => {}
            }
        }

        // 6. Состояние ошибки или пустого экрана.
        if !self.show_grid() {
            if let Some(kind) = self.active_cookie_kind() {
                let cf = &self.cookie_feeds[kind.idx()];
                if matches!(
                    cf.feed.status(),
                    FeedStatus::Idle | FeedStatus::LoadingFirst
                ) {
                    return false;
                }
                let needs_relogin = cf.needs_relogin;
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    if needs_relogin {
                        self.open_cookies_login(ctx);
                    } else {
                        self.start_cookie_feed_load(ctx, kind);
                    }
                    return true;
                }
                return false;
            }
            if self.rss_subs()
                && self.active_tab == HomeTab::Subscriptions
                && matches!(
                    self.sub_state,
                    SubFeedState::Loading { .. } | SubFeedState::Idle
                )
            {
                return false;
            }
            let (dirty, clicked) = self.status_view.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                if self.rss_subs() && self.active_tab == HomeTab::Subscriptions {
                    match self.sub_state {
                        SubFeedState::Error { needs_relogin, .. } => {
                            if needs_relogin {
                                self.open_login(ctx);
                            } else {
                                self.start_subscriptions_load(ctx, true);
                            }
                        }
                        SubFeedState::Ready => {
                            if self.sub_channels_count.unwrap_or(0) == 0 {
                                self.search.focus(ctx);
                            } else {
                                self.open_all_subscriptions(ctx);
                            }
                        }
                        _ => {}
                    }
                } else {
                    self.search.focus(ctx);
                }
                return true;
            }
            return false;
        }

        // 7. Горизонтальная сетка плиток.
        let prev_hov = self.last_hovered_tile;
        let (grid_handled, grid_ev) = self.grid.on_input(ctx, ev);
        let new_hov = self.grid.hovered_index();
        if new_hov != prev_hov {
            self.last_hovered_tile = new_hov;
            let prev_replaced = prev_hov.is_some_and(|i| {
                dearrow_ui::original_title_if_replaced(self.active_cards(), self.grid.items(), i)
                    .is_some()
            });
            let new_replaced = new_hov.is_some_and(|i| {
                dearrow_ui::original_title_if_replaced(self.active_cards(), self.grid.items(), i)
                    .is_some()
            });
            if prev_replaced || new_replaced {
                ctx.request_redraw();
            }
        }
        self.maybe_request_visible_dearrow(ctx);
        match grid_ev {
            TileGridEvent::Clicked(idx) => {
                let card = self.active_cards().get(idx).cloned();
                if let Some(card) = card {
                    let s = ctx.strings();
                    ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
                }
                return true;
            }
            TileGridEvent::LongPressed(idx) => {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    self.active_cards(),
                    self.grid.items(),
                    idx,
                ) {
                    let orig_owned = orig.to_string();
                    dearrow_ui::show_original_toast(ctx, &orig_owned);
                }
                return true;
            }
            TileGridEvent::LoadMore => {
                self.trigger_cookie_load_more(ctx);
            }
            TileGridEvent::None => {}
        }
        grid_handled
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        if self.search.on_message(ctx, &msg) {
            return;
        }
        match msg {
            AppMessage::ImageReady(key) => {
                if self.show_grid() {
                    self.grid.on_image_ready(key, ctx);
                }
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            AppMessage::Timer(SUBS_SELFTEST_TIMER_ID) => {
                self.subs_selftest_finish(ctx);
            }
            other => {
                if let Some(ready) = other.downcast_ref::<BrandingReady>() {
                    for t in &mut self.recent_tiles {
                        if t.id == ready.video_id {
                            t.title = ready.title.clone();
                        }
                    }
                    for t in &mut self.sub_tiles {
                        if t.id == ready.video_id {
                            t.title = ready.title.clone();
                        }
                    }
                    for cf in &mut self.cookie_feeds {
                        for t in &mut cf.tiles {
                            if t.id == ready.video_id {
                                t.title = ready.title.clone();
                            }
                        }
                    }
                    if self.show_grid() {
                        dearrow_ui::apply_to_grid(ctx, &mut self.grid, ready);
                    }
                    return;
                }

                if let Some(upd) = other.downcast_ref::<EngineUpdateReply>() {
                    if let Ok(updater::UpdateOutcome::Updated { to, .. }) = &upd.result {
                        let prefix = ctx.strings().engine_updated_prefix;
                        ctx.show_toast(format!("{prefix} {to}"));
                    }
                    return;
                }

                // Самообновление клиента (4.1): при `Failed` и `UpToDate` молчим.
                if let Some(upd) = other.downcast_ref::<AppUpdateReply>() {
                    if let AppUpdateReply::Ready(rel) = upd {
                        self.update_ready = Some(rel.clone());
                        self.update_banner_dismissed = false;
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                    return;
                }

                if let Some(AppUpdateApplyReply(res)) = other.downcast_ref::<AppUpdateApplyReply>()
                {
                    match res {
                        Ok(_) => {
                            ctx.request_exit();
                        }
                        Err(_) => {
                            self.update_applying = false;
                            let lbl = ctx.strings().update_restart_button;
                            self.update_restart_btn.enabled = true;
                            self.update_restart_btn.set_label(lbl);
                            self.whats_new_restart_btn.enabled = true;
                            self.whats_new_restart_btn.set_label(lbl);
                            ctx.show_toast(ctx.strings().update_apply_failed.to_string());
                            ctx.request_redraw();
                        }
                    }
                    return;
                }

                // Ответ на «Забыть вход через браузер» (3.1).
                if let Some(ForgetCookiesReply(res)) = other.downcast_ref::<ForgetCookiesReply>() {
                    self.forgetting_cookies = false;
                    self.active_modal = HomeModal::None;
                    self.confirm_sign_out_btn.enabled = true;
                    self.cancel_sign_out_btn.enabled = true;
                    if res.is_ok() {
                        self.cookies_signed_in = false;
                        self.clear_cookie_feeds_ui();
                        self.active_tab = if self.oauth_signed_in {
                            HomeTab::Subscriptions
                        } else {
                            HomeTab::LocalHistory
                        };
                        if self.oauth_signed_in && matches!(self.sub_state, SubFeedState::Idle) {
                            self.start_subscriptions_load(ctx, false);
                        }
                        self.sync_local_subs_mode(ctx);
                        self.sync_active_view(ctx);
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.show_toast(ctx.strings().cookies_forgotten_toast.to_string());
                        ctx.request_redraw();
                    }
                    return;
                }

                // Ответ на выход из аккаунта OAuth.
                if let Some(ticket) = self.sign_out_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.sign_out_ticket = None;
                        self.active_modal = HomeModal::None;
                        self.confirm_sign_out_btn.enabled = true;
                        self.cancel_sign_out_btn.enabled = true;
                        match reply {
                            Ok(DataResult::SignedOut) => {
                                self.oauth_signed_in = false;
                                self.clear_subscriptions_ui();
                                if !self.cookies_signed_in {
                                    self.active_tab = HomeTab::LocalHistory;
                                }
                                self.sync_local_subs_mode(ctx);
                                self.sync_active_view(ctx);
                                let sz = self.size;
                                self.layout(ctx, sz);
                                ctx.show_toast(ctx.strings().account_signed_out.to_string());
                                ctx.request_redraw();
                            }
                            Err(e) => {
                                platform::logging::warn(&format!("sign_out failed: {}", e.detail));
                                ctx.show_toast(ctx.strings().error_text(e.l10n_key).to_string());
                                ctx.request_redraw();
                            }
                            _ => {}
                        }
                        return;
                    }
                }

                // Ответы лент cookies (3.1): `FEwhat_to_watch`, `FEsubscriptions`, `FEhistory`, `WL`, `CookieMore`.
                for kind in CookieFeedKind::ALL {
                    let Some(ticket) = self.cookie_feeds[kind.idx()].feed.pending() else {
                        continue;
                    };
                    let Some(reply) = services::take_reply(&other, ticket) else {
                        continue;
                    };
                    let is_active = self.active_cookie_kind() == Some(kind);
                    let was_first =
                        *self.cookie_feeds[kind.idx()].feed.status() == FeedStatus::LoadingFirst;
                    match reply {
                        Ok(DataResult::Feed(page)) => {
                            let cf = &mut self.cookie_feeds[kind.idx()];
                            cf.needs_relogin = false;
                            if let Some(range) = cf.feed.apply(ticket, page) {
                                let s = ctx.strings();
                                let slice = &cf.feed.items()[range];
                                let new_tiles = services::video_tiles(slice, s.live_badge);
                                for item in slice {
                                    if let Item::Video(v) = item {
                                        cf.videos.push(v.clone());
                                    }
                                }
                                cf.tiles.extend(new_tiles.clone());
                                if is_active {
                                    let has_more = cf.feed.next_token().is_some();
                                    if was_first {
                                        self.sync_active_view(ctx);
                                    } else {
                                        self.grid.append_items(new_tiles, has_more);
                                        self.last_dearrow_range = 0..0;
                                        self.more_ring.set_active(false);
                                    }
                                }
                            }
                            if is_active {
                                self.loading_ring.set_active(false);
                                self.more_ring.set_active(false);
                                let sz = self.size;
                                self.layout(ctx, sz);
                                ctx.request_redraw();
                            }
                        }
                        Ok(DataResult::Playlist(pl)) => {
                            let cf = &mut self.cookie_feeds[kind.idx()];
                            cf.needs_relogin = false;
                            if let Some(range) = cf.feed.apply(ticket, pl.items) {
                                let s = ctx.strings();
                                let slice = &cf.feed.items()[range];
                                let new_tiles = services::video_tiles(slice, s.live_badge);
                                for item in slice {
                                    if let Item::Video(v) = item {
                                        cf.videos.push(v.clone());
                                    }
                                }
                                cf.tiles.extend(new_tiles);
                            }
                            if is_active {
                                self.loading_ring.set_active(false);
                                self.more_ring.set_active(false);
                                self.sync_active_view(ctx);
                                let sz = self.size;
                                self.layout(ctx, sz);
                                ctx.request_redraw();
                            }
                        }
                        Err(e) => {
                            platform::logging::warn(&format!(
                                "cookie feed {:?} failed: {}",
                                kind, e.detail
                            ));
                            let cf = &mut self.cookie_feeds[kind.idx()];
                            cf.needs_relogin = e.needs_relogin;
                            if cf.feed.fail(ticket, e.l10n_key) {
                                cf.failed_more_text =
                                    ctx.strings().error_text(e.l10n_key).to_string();
                            }
                            if is_active {
                                self.loading_ring.set_active(false);
                                self.more_ring.set_active(false);
                                self.grid.set_loading_more(false);
                                self.sync_active_view(ctx);
                                let sz = self.size;
                                self.layout(ctx, sz);
                                ctx.request_redraw();
                            }
                        }
                        _ => {}
                    }
                    return;
                }

                // Ответ на загрузку ленты подписок OAuth.
                if let SubFeedState::Loading { ticket } = self.sub_state {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        match reply {
                            Ok(DataResult::SubscriptionFeed(feed)) => {
                                self.apply_subscription_feed(ctx, feed);
                                self.subs_selftest_feed_done(ctx);
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "subscription feed failed: {}",
                                    e.detail
                                ));
                                self.loading_ring.set_active(false);
                                self.sub_state = SubFeedState::Error {
                                    l10n_key: e.l10n_key,
                                    needs_relogin: e.needs_relogin,
                                };
                                self.sync_active_view(ctx);
                                let sz = self.size;
                                self.layout(ctx, sz);
                                ctx.request_redraw();
                                self.subs_selftest_feed_done(ctx);

                                if e.needs_relogin && !self.relogin_prompted {
                                    self.relogin_prompted = true;
                                    ctx.show_toast(
                                        ctx.strings().error_text(e.l10n_key).to_string(),
                                    );
                                    self.open_login(ctx);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let mut anim = self.search.tick(ctx, dt_sec);
        let reduced = ctx.theme().reduced_motion;
        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.more_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.show_grid() {
            let (grid_anim, grid_ev) = self.grid.tick(ctx, dt_sec);
            match grid_ev {
                TileGridEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        self.active_cards(),
                        self.grid.items(),
                        idx,
                    ) {
                        let orig_owned = orig.to_string();
                        dearrow_ui::show_original_toast(ctx, &orig_owned);
                    }
                }
                TileGridEvent::LoadMore => {
                    self.trigger_cookie_load_more(ctx);
                }
                TileGridEvent::Clicked(_) | TileGridEvent::None => {}
            }
            if !grid_anim {
                self.maybe_request_visible_dearrow(ctx);
            }
            anim = anim || grid_anim;
        }
        anim
    }

    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {
        self.grid.invalidate_device_resources();
    }

    fn command_bar_actions(&self, ctx: &PageContext<'_>) -> Vec<CommandAction> {
        let s = ctx.strings();
        let mut actions = Vec::new();
        if self.cookies_signed_in || self.rss_subs() {
            actions.push(CommandAction::new(CMD_REFRESH_SUBS, "↻", s.subs_refresh));
        }
        if self.cookies_signed_in {
            actions.push(CommandAction::new(
                CMD_FORGET_COOKIES,
                "✕",
                s.cookies_forget_action,
            ));
        } else {
            actions.push(CommandAction::new(
                CMD_SIGN_IN_COOKIES,
                "◎",
                s.cookies_sign_in_button,
            ));
        }
        if let Some(sess) = account::session() {
            if sess.is_signed_in() {
                actions.push(CommandAction::new(CMD_SIGN_OUT, "←", s.account_sign_out));
            } else {
                actions.push(CommandAction::new(CMD_SIGN_IN, "→", s.account_sign_in));
            }
        }
        if !self.recent_cards.is_empty() {
            actions.push(CommandAction::new(
                CMD_CLEAR_HISTORY,
                "⌫",
                s.home_clear_history,
            ));
        }
        actions
    }

    fn on_command(&mut self, ctx: &mut PageContext<'_>, action_id: &str) -> bool {
        match action_id {
            CMD_SIGN_IN => {
                if account::session().is_some() {
                    self.open_login(ctx);
                    return true;
                }
                false
            }
            CMD_SIGN_IN_COOKIES => {
                self.open_cookies_login(ctx);
                true
            }
            CMD_FORGET_COOKIES => {
                if self.cookies_signed_in {
                    self.search.on_leave(ctx);
                    self.active_modal = HomeModal::ForgetCookies;
                    self.forgetting_cookies = false;
                    self.confirm_sign_out_btn
                        .set_label(ctx.strings().cookies_forget_confirm);
                    self.confirm_sign_out_btn.enabled = true;
                    self.cancel_sign_out_btn.enabled = true;
                    let sz = self.size;
                    self.layout(ctx, sz);
                    ctx.request_redraw();
                    return true;
                }
                false
            }
            CMD_SIGN_OUT => {
                if account::session()
                    .map(|sess| sess.is_signed_in())
                    .unwrap_or(false)
                {
                    self.search.on_leave(ctx);
                    self.active_modal = HomeModal::SignOutOAuth;
                    self.sign_out_ticket = None;
                    self.confirm_sign_out_btn
                        .set_label(ctx.strings().account_sign_out);
                    self.confirm_sign_out_btn.enabled = true;
                    self.cancel_sign_out_btn.enabled = true;
                    let sz = self.size;
                    self.layout(ctx, sz);
                    ctx.request_redraw();
                    return true;
                }
                false
            }
            CMD_REFRESH_SUBS => {
                if let Some(kind) = self.active_cookie_kind() {
                    self.start_cookie_feed_load(ctx, kind);
                    self.sync_active_view(ctx);
                    let sz = self.size;
                    self.layout(ctx, sz);
                    return true;
                }
                if self.cookies_signed_in {
                    self.active_tab = HomeTab::Recommended;
                    self.start_cookie_feed_load(ctx, CookieFeedKind::Recommended);
                    self.sync_active_view(ctx);
                    let sz = self.size;
                    self.layout(ctx, sz);
                    return true;
                }
                if self.rss_subs() {
                    self.active_tab = HomeTab::Subscriptions;
                    self.start_subscriptions_load(ctx, true);
                    self.sync_active_view(ctx);
                    let sz = self.size;
                    self.layout(ctx, sz);
                    return true;
                }
                false
            }
            CMD_CLEAR_HISTORY => {
                services::history().clear();
                services::save_history_async(ctx);
                self.reload_history_data(ctx);
                self.sync_active_view(ctx);
                let msg = ctx.strings().home_history_cleared.to_string();
                ctx.show_toast(msg);
                let sz = self.size;
                self.layout(ctx, sz);
                ctx.request_redraw();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_expiry_warns_within_7_days_only() {
        let now = 1_800_000_000u64;
        assert_eq!(cookie_expiry_warning_days(None, now), None);
        assert_eq!(
            cookie_expiry_warning_days(Some(now + 8 * 86_400), now),
            None
        );
        assert_eq!(
            cookie_expiry_warning_days(Some(now + 7 * 86_400), now),
            Some(7)
        );
        assert_eq!(
            cookie_expiry_warning_days(Some(now + 2 * 86_400 + 100), now),
            Some(3)
        );
        assert_eq!(cookie_expiry_warning_days(Some(now), now), Some(0));
    }
}
