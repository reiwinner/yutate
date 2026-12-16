//! Главная страница (хаб) Yutate (задачи 1.B3, 1.B4):
//! - крупная строка поиска с подсказками;
//! - без входа: секция «Недавно просмотренные» (локальная история с полоской прогресса) или «Найдите что-нибудь»;
//! - при входе в аккаунт Google: вкладки «Подписки» (до 60 последних видео из RSS каналов) и «Недавно просмотренные»,
//!   кнопка «Все подписки ›» → `SubscriptionsPage`;
//! - в панели команд: «Войти» (только если настроен `oauth.json` / `account::session()`),
//!   либо «Обновить» и «Выйти» (с подтверждением) при входе;
//! - при `NeedsRelogin` перенаправляет на экран входа `LoginPage`;
//! - в `on_enter` запускает фоновую проверку обновления видеодвижка (`services::maybe_update_engine`).

use metro_ui::widgets::{
    Button, ButtonStyle, HorizontalTileGrid, ProgressRing, StatusView, TileGridEvent, VideoTileData,
};
use metro_ui::{
    AppMessage, Color, CommandAction, InputEvent, Key, Modifiers, Page, PageContext, PointerButton,
    Rect, RenderContext, Size, Strings, TextAlign, TextStyle,
};
use yt_core::VideoCard;

use crate::account;
use crate::pages::dearrow_ui;
use crate::pages::search_bar::{extract_youtube_video_id, SearchBar, SearchBarAction};
use crate::pages::{
    page_left_margin, LiveSelftest, LoginPage, SearchPage, SelftestStep, SettingsPage,
    SubscriptionsPage, VideoPage,
};
use crate::services::{
    self, BrandingReady, DataRequest, DataResult, EngineUpdateReply, SubscriptionFeedData,
};

const RECENT_LIMIT: usize = 60;
const SELFTEST_TIMER_ID: u32 = 201;

const CMD_CLEAR_HISTORY: &str = "home:clear_history";
const CMD_SIGN_IN: &str = "home:sign_in";
const CMD_SIGN_OUT: &str = "home:sign_out";
const CMD_REFRESH_SUBS: &str = "home:refresh_subs";

const PIVOT_ROW_Y: f32 = 68.0;
const PIVOT_ROW_H: f32 = 42.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeTab {
    Subscriptions,
    History,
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

pub struct HomePage {
    title: String,
    section_recent_heading: String,
    section_subs_heading: String,
    all_subs_label: String,
    subs_loading_label: String,
    sign_out_title: String,
    sign_out_message: String,

    search: SearchBar,
    signed_in: bool,
    active_tab: HomeTab,
    hovered_tab: Option<HomeTab>,
    tab_subs_rect: Rect,
    tab_history_rect: Rect,
    all_subs_btn: Button,

    // Локальная история.
    recent_cards: Vec<VideoCard>,
    recent_tiles: Vec<VideoTileData>,

    // Подписки (при входе).
    sub_state: SubFeedState,
    sub_channels_count: Option<usize>,
    sub_videos: Vec<VideoCard>,
    sub_tiles: Vec<VideoTileData>,
    relogin_prompted: bool,

    // Единая retained-сетка (показывает активную вкладку — экономит видеопамять на планшете).
    grid: HorizontalTileGrid,
    loading_ring: ProgressRing,
    status_view: StatusView,

    // Подтверждение выхода из аккаунта (в стиле Windows 8.1 MessageDialog).
    confirm_sign_out: bool,
    sign_out_ticket: Option<u64>,
    dialog_band_rect: Rect,
    confirm_sign_out_btn: Button,
    cancel_sign_out_btn: Button,

    size: Size,
    open_login_once: bool,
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
}

impl HomePage {
    pub fn new(s: &Strings, selftest: Option<LiveSelftest>) -> Self {
        Self {
            title: s.app_title.to_string(),
            section_recent_heading: s.home_recent_heading.to_string(),
            section_subs_heading: s.home_subscriptions_heading.to_string(),
            all_subs_label: s.home_all_subscriptions.to_string(),
            subs_loading_label: s.subs_loading.to_string(),
            sign_out_title: s.account_sign_out_title.to_string(),
            sign_out_message: s.account_sign_out_message.to_string(),
            search: SearchBar::new(s.search_placeholder, s.search_button),
            signed_in: false,
            active_tab: HomeTab::History,
            hovered_tab: None,
            tab_subs_rect: Rect::default(),
            tab_history_rect: Rect::default(),
            all_subs_btn: Button::new(
                format!("{} ›", s.home_all_subscriptions),
                ButtonStyle::Standard,
            ),
            recent_cards: Vec::new(),
            recent_tiles: Vec::new(),
            sub_state: SubFeedState::Idle,
            sub_channels_count: None,
            sub_videos: Vec::new(),
            sub_tiles: Vec::new(),
            relogin_prompted: false,
            grid: HorizontalTileGrid::new(),
            loading_ring: ProgressRing::new(false),
            status_view: StatusView::new(
                "⌕",
                s.home_empty_title,
                s.home_empty_message,
                Some(s.home_empty_action),
            ),
            confirm_sign_out: false,
            sign_out_ticket: None,
            dialog_band_rect: Rect::default(),
            confirm_sign_out_btn: Button::new(s.account_sign_out, ButtonStyle::Accent),
            cancel_sign_out_btn: Button::new(s.cancel_button, ButtonStyle::Standard),
            size: Size::default(),
            open_login_once: false,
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
        }
    }

    /// Открыть экран входа сразу при первом показе главной (флаг `--open-login` для проверки).
    pub fn with_open_login(mut self) -> Self {
        self.open_login_once = true;
        self
    }

    /// Открыть страницу «Все подписки» сразу при первом показе главной (если пользователь вошёл).
    pub fn with_open_subscriptions(mut self) -> Self {
        self.open_subscriptions_once = true;
        self
    }

    /// Открыть страницу «Настройки» сразу при первом показе главной (флаг `--open-settings` для проверки).
    pub fn with_open_settings(mut self) -> Self {
        self.open_settings_once = true;
        self
    }

    fn active_cards(&self) -> &[VideoCard] {
        if self.signed_in && self.active_tab == HomeTab::Subscriptions {
            &self.sub_videos
        } else {
            &self.recent_cards
        }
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

    fn start_subscriptions_load(&mut self, ctx: &mut PageContext<'_>, force_refresh: bool) {
        if force_refresh {
            services::invalidate_subscriptions_cache();
        } else if let Some(cached) = services::cached_subscription_feed() {
            self.apply_subscription_feed(ctx, cached);
            return;
        }

        self.sub_videos.clear();
        self.sub_tiles.clear();
        let ticket = services::request(ctx, DataRequest::SubscriptionFeed);
        self.sub_state = SubFeedState::Loading { ticket };
        self.loading_ring.set_active(true);
        if self.active_tab == HomeTab::Subscriptions {
            self.grid.hide(ctx);
        }
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn apply_subscription_feed(&mut self, ctx: &mut PageContext<'_>, feed: SubscriptionFeedData) {
        let s = ctx.strings();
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
        if !self.signed_in || self.active_tab == HomeTab::History {
            !self.recent_cards.is_empty()
        } else {
            matches!(self.sub_state, SubFeedState::Ready) && !self.sub_videos.is_empty()
        }
    }

    fn sync_active_view(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        if !self.signed_in || self.active_tab == HomeTab::History {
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

        // Активна вкладка «Подписки».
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
        if tab == HomeTab::Subscriptions && matches!(self.sub_state, SubFeedState::Idle) {
            self.start_subscriptions_load(ctx, false);
        }
        self.sync_active_view(ctx);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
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

    fn open_all_subscriptions(&self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        ctx.navigate(Box::new(SubscriptionsPage::new(s)));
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
        self.all_subs_label = s.home_all_subscriptions.to_string();
        self.subs_loading_label = s.subs_loading.to_string();
        self.sign_out_title = s.account_sign_out_title.to_string();
        self.sign_out_message = s.account_sign_out_message.to_string();
        self.str_dearrow_orig_prefix = s.dearrow_original_prefix.to_string();
        self.search
            .set_labels(s.search_placeholder, s.search_button);
        self.confirm_sign_out_btn.set_label(s.account_sign_out);
        self.cancel_sign_out_btn.set_label(s.cancel_button);
        self.update_all_subs_button_label();

        // Раз в сутки проверяем обновление yt-dlp в фоне (в режиме самотеста не мешаем сети).
        if self.selftest.is_none() {
            services::maybe_update_engine(ctx, false);
        }

        self.reload_history_data(ctx);

        let now_signed_in = account::session()
            .map(|sess| sess.is_signed_in())
            .unwrap_or(false);

        if self.open_login_once {
            self.open_login_once = false;
            if account::session().is_some() {
                self.open_login(ctx);
                return;
            }
        }
        if self.open_subscriptions_once {
            self.open_subscriptions_once = false;
            if now_signed_in {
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

        if self.selftest.is_some() {
            self.signed_in = false;
            self.active_tab = HomeTab::History;
        } else if now_signed_in {
            let just_signed_in = !self.signed_in;
            self.signed_in = true;
            if just_signed_in {
                self.active_tab = HomeTab::Subscriptions;
                self.relogin_prompted = false;
            }
            if just_signed_in
                || services::cached_subscription_feed().is_none()
                || matches!(
                    self.sub_state,
                    SubFeedState::Idle | SubFeedState::Error { .. }
                )
            {
                self.start_subscriptions_load(ctx, false);
            }
        } else if self.signed_in {
            self.signed_in = false;
            self.clear_subscriptions_ui();
            self.active_tab = HomeTab::History;
        }

        self.sync_active_view(ctx);

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.confirm_sign_out = false;
        self.search.on_leave(ctx);
        self.grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;
        let search_w = (size.width - left - right_pad).clamp(320.0, 760.0);
        self.search.layout(left, 10.0, search_w, 48.0);

        if self.signed_in {
            self.tab_subs_rect = Rect::new(left, PIVOT_ROW_Y, 176.0, PIVOT_ROW_H);
            self.tab_history_rect = Rect::new(left + 192.0, PIVOT_ROW_Y, 272.0, PIVOT_ROW_H);
            let btn_w =
                (self.all_subs_btn.label.chars().count() as f32 * 9.0 + 44.0).clamp(172.0, 260.0);
            self.all_subs_btn.set_rect(Rect::new(
                size.width - right_pad - btn_w,
                PIVOT_ROW_Y,
                btn_w,
                40.0,
            ));
        } else {
            self.tab_subs_rect = Rect::default();
            self.tab_history_rect = Rect::default();
            self.all_subs_btn.set_rect(Rect::default());
        }

        let body_top = if self.signed_in { 122.0 } else { 114.0 };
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

        // Диалог подтверждения выхода (Windows 8.1 MessageDialog — горизонтальная полоса по центру).
        let band_h = 216.0;
        let band_y = ((size.height - band_h) * 0.46).max(24.0);
        self.dialog_band_rect = Rect::new(0.0, band_y, size.width, band_h);
        let dlg_x = (size.width * 0.5 - 260.0).max(left);
        let btn_y = band_y + 142.0;
        self.confirm_sign_out_btn
            .set_rect(Rect::new(dlg_x, btn_y, 168.0, 44.0));
        self.cancel_sign_out_btn
            .set_rect(Rect::new(dlg_x + 184.0, btn_y, 168.0, 44.0));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);
        let right_pad = 48.0;

        self.search.render_bar(ctx);

        if self.signed_in {
            // Вкладки «Подписки» и «Недавно просмотренные» + кнопка «Все подписки ›».
            let subs_label =
                if matches!(self.sub_state, SubFeedState::Ready) && !self.sub_videos.is_empty() {
                    format!("{} ({})", self.section_subs_heading, self.sub_videos.len())
                } else {
                    self.section_subs_heading.clone()
                };
            let hist_label = if self.recent_cards.is_empty() {
                self.section_recent_heading.clone()
            } else {
                format!(
                    "{} ({})",
                    self.section_recent_heading,
                    self.recent_cards.len()
                )
            };

            for (tab, rect, label) in [
                (HomeTab::Subscriptions, self.tab_subs_rect, &subs_label),
                (HomeTab::History, self.tab_history_rect, &hist_label),
            ] {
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
                    label,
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

            self.all_subs_btn.render(ctx);

            ctx.fill_rect(
                Rect::new(
                    left,
                    self.tab_subs_rect.bottom(),
                    (self.size.width - left - right_pad).max(120.0),
                    1.0,
                ),
                theme.border.with_alpha(0.5),
            );

            // Контент активной вкладки (сетка рисуется в retained-слое `page_content_visual`).
            if self.active_tab == HomeTab::Subscriptions {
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
        if self.show_grid() && !self.confirm_sign_out && !self.search.is_dropdown_open() {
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

        // Подсказки поиска рисуются поверх секции и retained-сетки плиток.
        self.search.render_dropdown(ctx);

        // Диалог подтверждения выхода поверх всего (перекрывает и сетку, и поиск).
        if self.confirm_sign_out {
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

            let dlg_x = self.confirm_sign_out_btn.rect.x;
            let dlg_w = (self.size.width - dlg_x - right_pad).clamp(320.0, 620.0);
            ctx.draw_text(
                &self.sign_out_title,
                Rect::new(dlg_x, self.dialog_band_rect.y + 24.0, dlg_w, 38.0),
                TextStyle::SectionTitle,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
            ctx.draw_text(
                &self.sign_out_message,
                Rect::new(dlg_x, self.dialog_band_rect.y + 72.0, dlg_w, 54.0),
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Leading,
                true,
            );
            self.confirm_sign_out_btn.render(ctx);
            self.cancel_sign_out_btn.render(ctx);
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        // 1. Модальный оверлей подтверждения выхода перехватывает весь ввод.
        if self.confirm_sign_out {
            let busy = self.sign_out_ticket.is_some();
            if let InputEvent::KeyDown {
                key: Key::Escape,
                repeat: false,
                ..
            } = ev
            {
                if !busy {
                    self.confirm_sign_out = false;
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
                let ticket = services::request(ctx, DataRequest::SignOut);
                self.sign_out_ticket = Some(ticket);
                ctx.request_redraw();
                return true;
            }
            if c_cancel && !busy {
                self.confirm_sign_out = false;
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
                    self.confirm_sign_out = false;
                    ctx.request_redraw();
                }
            }
            return true;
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

        // 3. Вкладки и кнопка «Все подписки ›» (при входе).
        if self.signed_in {
            let (btn_dirty, btn_clicked) = self.all_subs_btn.on_input(ev);
            if btn_dirty {
                ctx.request_redraw();
            }
            if btn_clicked {
                self.open_all_subscriptions(ctx);
                return true;
            }

            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let hit = if self.tab_subs_rect.contains(*pos) {
                        Some(HomeTab::Subscriptions)
                    } else if self.tab_history_rect.contains(*pos) {
                        Some(HomeTab::History)
                    } else {
                        None
                    };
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
                    if self.tab_subs_rect.contains(*pos) {
                        self.switch_tab(ctx, HomeTab::Subscriptions);
                        return true;
                    }
                    if self.tab_history_rect.contains(*pos) {
                        self.switch_tab(ctx, HomeTab::History);
                        return true;
                    }
                }
                _ => {}
            }
        }

        // 4. Состояние ошибки или пустого экрана.
        if !self.show_grid() {
            if self.signed_in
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
                if self.signed_in && self.active_tab == HomeTab::Subscriptions {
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

        // 5. Горизонтальная сетка плиток (подписки или история).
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
            TileGridEvent::LoadMore | TileGridEvent::None => {}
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

                // Ответ на выход из аккаунта.
                if let Some(ticket) = self.sign_out_ticket {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        self.sign_out_ticket = None;
                        self.confirm_sign_out = false;
                        self.confirm_sign_out_btn.enabled = true;
                        self.cancel_sign_out_btn.enabled = true;
                        match reply {
                            Ok(DataResult::SignedOut) => {
                                self.signed_in = false;
                                self.clear_subscriptions_ui();
                                self.active_tab = HomeTab::History;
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

                // Ответ на загрузку ленты подписок.
                if let SubFeedState::Loading { ticket } = self.sub_state {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        match reply {
                            Ok(DataResult::SubscriptionFeed(feed)) => {
                                self.apply_subscription_feed(ctx, feed);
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
        if self.show_grid() {
            let (grid_anim, grid_ev) = self.grid.tick(ctx, dt_sec);
            if let TileGridEvent::LongPressed(idx) = grid_ev {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    self.active_cards(),
                    self.grid.items(),
                    idx,
                ) {
                    let orig_owned = orig.to_string();
                    dearrow_ui::show_original_toast(ctx, &orig_owned);
                }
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
        if let Some(sess) = account::session() {
            if sess.is_signed_in() {
                actions.push(CommandAction::new(CMD_REFRESH_SUBS, "↻", s.subs_refresh));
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
            CMD_SIGN_OUT => {
                if account::session()
                    .map(|sess| sess.is_signed_in())
                    .unwrap_or(false)
                {
                    self.search.on_leave(ctx);
                    self.confirm_sign_out = true;
                    self.sign_out_ticket = None;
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
                if self.signed_in {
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
