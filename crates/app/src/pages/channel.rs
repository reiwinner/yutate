//! Страница канала (задача 1.B3):
//! - шапка канала: аватар (`-rj` JPEG через `ImageCache`), название, `@handle`, подписчики и число видео;
//! - вкладки-pivot в стиле Windows 8.1 Modern UI: «Видео» и «Плейлисты»;
//! - «Видео»: горизонтальная сетка плиток (`HorizontalTileGrid`) + `FeedState<Item>` + подгрузка;
//! - «Плейлисты»: вертикальный список (`VerticalList<PlaylistCard>`) + `FeedState<Item>` + подгрузка;
//! - клик по плейлисту → `PlaylistPage`, клик по видео → `VideoPage`;
//! - кнопка «Подписаться / Вы подписаны» — подписки без входа (`services::local_subs`,
//!   `<папка exe>\data\subscriptions.json`); новые видео — на главной во вкладке «Подписки».

use metro_ui::widgets::{
    Button, ButtonStyle, HorizontalTileGrid, ListEvent, ProgressRing, StatusView, TileGridEvent,
    VerticalList,
};
use metro_ui::{
    AppMessage, ImageKey, InputEvent, Page, PageContext, PointerButton, Rect, RenderContext, Size,
    TextAlign, TextStyle,
};
use yt_core::feed::{FeedState, FeedStatus};
use yt_core::thumbs::{video_thumb, ThumbSize};
use yt_core::{ChannelHeader, ChannelRef, ChannelTab, Item, PlaylistCard, VideoCard};

use crate::pages::dearrow_ui;
use crate::pages::{page_left_margin, LiveSelftest, PlaylistPage, SelftestStep, VideoPage};
use crate::services::{self, BrandingReady, DataRequest, DataResult};

const SELFTEST_TIMER_ID: u32 = 203;
/// `--subs-selftest`: пауза на канале после «Подписаться» (снимок экрана), затем назад.
const SUBS_SELFTEST_TIMER_ID: u32 = 204;
const HEADER_BLOCK_H: f32 = 74.0;
const TABS_ROW_H: f32 = 40.0;

pub struct ChannelPage {
    channel_id: String,
    header: ChannelHeader,
    active_tab: ChannelTab,

    // Локализованные подписи
    tab_videos_label: String,
    tab_playlists_label: String,
    loading_label: String,
    loading_more_label: String,
    failed_more_text: String,

    // Геометрия вкладок
    tab_videos_rect: Rect,
    tab_playlists_rect: Rect,
    hovered_tab: Option<ChannelTab>,

    // Вкладка «Видео»
    videos_feed: FeedState<Item>,
    video_cards: Vec<VideoCard>,
    videos_grid: HorizontalTileGrid,

    // Вкладка «Плейлисты»
    playlists_feed: FeedState<Item>,
    playlists_list: VerticalList<PlaylistCard>,

    // Подписка без входа
    subscribe_btn: Button,
    subscribed: bool,
    subs_selftest: bool,
    str_subscribe: String,
    str_subscribed: String,

    // Общие виджеты состояний
    loading_ring: ProgressRing,
    more_ring: ProgressRing,
    retry_more_btn: Button,
    status_view: StatusView,
    size: Size,
    str_dearrow_orig_prefix: String,
    last_dearrow_range: std::ops::Range<usize>,
    last_hovered_tile: Option<usize>,
    selftest: Option<LiveSelftest>,
    selftest_logged_videos: bool,
    selftest_logged_playlists: bool,
}

impl ChannelPage {
    pub fn new(
        s: &metro_ui::Strings,
        channel_id: String,
        channel_name: String,
        selftest: Option<LiveSelftest>,
    ) -> Self {
        Self {
            channel_id: channel_id.clone(),
            header: ChannelHeader {
                channel: ChannelRef {
                    id: channel_id,
                    name: channel_name,
                    avatar_url: None,
                },
                ..Default::default()
            },
            active_tab: ChannelTab::Videos,
            tab_videos_label: s.channel_tab_videos.to_string(),
            tab_playlists_label: s.channel_tab_playlists.to_string(),
            loading_label: s.loading_label.to_string(),
            loading_more_label: s.loading_more_label.to_string(),
            failed_more_text: String::new(),
            tab_videos_rect: Rect::default(),
            tab_playlists_rect: Rect::default(),
            hovered_tab: None,
            videos_feed: FeedState::default(),
            video_cards: Vec::new(),
            videos_grid: HorizontalTileGrid::new(),
            playlists_feed: FeedState::default(),
            playlists_list: VerticalList::new(100.0, 12.0),
            subscribe_btn: Button::new(s.channel_subscribe, ButtonStyle::Accent),
            subscribed: false,
            subs_selftest: false,
            str_subscribe: s.channel_subscribe.to_string(),
            str_subscribed: s.channel_subscribed.to_string(),
            loading_ring: ProgressRing::new(false),
            more_ring: ProgressRing::new(false),
            retry_more_btn: Button::new(s.retry_button, ButtonStyle::Standard),
            status_view: StatusView::new("!", s.error_heading, "", Some(s.retry_button)),
            size: Size::default(),
            str_dearrow_orig_prefix: s.dearrow_original_prefix.to_string(),
            last_dearrow_range: 0..0,
            last_hovered_tile: None,
            selftest,
            selftest_logged_videos: false,
            selftest_logged_playlists: false,
        }
    }

    fn current_feed(&self) -> &FeedState<Item> {
        match self.active_tab {
            ChannelTab::Videos => &self.videos_feed,
            ChannelTab::Playlists => &self.playlists_feed,
        }
    }

    fn start_tab_load(&mut self, ctx: &mut PageContext<'_>, tab: ChannelTab) {
        let ticket = services::request(ctx, DataRequest::Channel(self.channel_id.clone(), tab));
        match tab {
            ChannelTab::Videos => {
                self.video_cards.clear();
                self.videos_grid.set_items(Vec::new(), false);
                self.videos_grid.hide(ctx);
                self.videos_feed.start(ticket);
            }
            ChannelTab::Playlists => {
                self.playlists_list.set_items(Vec::new(), false);
                self.playlists_feed.start(ticket);
            }
        }
        self.loading_ring.set_active(true);
        self.more_ring.set_active(false);
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn switch_tab(&mut self, ctx: &mut PageContext<'_>, tab: ChannelTab) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        if tab == ChannelTab::Playlists {
            self.videos_grid.hide(ctx);
        }
        let status = self.current_feed().status().clone();
        if status == FeedStatus::Idle {
            self.start_tab_load(ctx, tab);
        } else {
            self.loading_ring
                .set_active(status == FeedStatus::LoadingFirst);
            self.more_ring.set_active(status == FeedStatus::LoadingMore);
            self.sync_status_view(ctx);
        }
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn trigger_load_more(&mut self, ctx: &mut PageContext<'_>, tab: ChannelTab) {
        let feed = match tab {
            ChannelTab::Videos => &mut self.videos_feed,
            ChannelTab::Playlists => &mut self.playlists_feed,
        };
        let Some(token) = feed.next_token().map(str::to_owned) else {
            match tab {
                ChannelTab::Videos => self.videos_grid.set_loading_more(false),
                ChannelTab::Playlists => self.playlists_list.set_loading_more(false),
            }
            return;
        };
        let ticket = services::request(ctx, DataRequest::More(token));
        if feed.start_more(ticket) {
            if self.active_tab == tab {
                self.more_ring.set_active(true);
                ctx.set_animating(true);
                ctx.request_redraw();
            }
        } else {
            match tab {
                ChannelTab::Videos => self.videos_grid.set_loading_more(false),
                ChannelTab::Playlists => self.playlists_list.set_loading_more(false),
            }
        }
    }

    fn show_videos_grid(&self) -> bool {
        self.active_tab == ChannelTab::Videos
            && !self.video_cards.is_empty()
            && matches!(
                self.videos_feed.status(),
                FeedStatus::Ready
                    | FeedStatus::LoadingMore
                    | FeedStatus::End
                    | FeedStatus::FailedMore(_)
            )
    }

    fn maybe_request_visible_dearrow(&mut self, ctx: &PageContext<'_>) {
        if !self.show_videos_grid() {
            return;
        }
        let range = self.videos_grid.visible_index_range();
        if range != self.last_dearrow_range && !range.is_empty() {
            self.last_dearrow_range = range;
            dearrow_ui::request_visible_grid(ctx, &self.videos_grid);
        }
    }

    fn show_playlists_list(&self) -> bool {
        self.active_tab == ChannelTab::Playlists
            && !self.playlists_list.is_empty()
            && matches!(
                self.playlists_feed.status(),
                FeedStatus::Ready
                    | FeedStatus::LoadingMore
                    | FeedStatus::End
                    | FeedStatus::FailedMore(_)
            )
    }

    fn content_top(&self) -> f32 {
        HEADER_BLOCK_H + TABS_ROW_H + 10.0
    }

    fn sync_status_view(&mut self, ctx: &PageContext<'_>) {
        let s = ctx.strings();
        match self.current_feed().status() {
            FeedStatus::Empty => {
                let msg = match self.active_tab {
                    ChannelTab::Videos => s.channel_empty_videos,
                    ChannelTab::Playlists => s.channel_empty_playlists,
                };
                self.status_view = StatusView::new("∅", s.search_empty_title, msg, None);
            }
            FeedStatus::FailedFirst(key) => {
                self.status_view = StatusView::new(
                    "!",
                    s.error_heading,
                    s.error_text(key),
                    Some(s.retry_button),
                );
            }
            _ => {}
        }
        let top = self.content_top();
        let h = (self.size.height - top - 16.0).max(180.0);
        self.status_view
            .set_bounds(Rect::new(0.0, top, self.size.width, h));
    }

    /// Автопроверка `--subs-selftest`: после загрузки шапки нажать «Подписаться» и вернуться на главную.
    pub fn with_subscribe_selftest(mut self) -> Self {
        self.subs_selftest = true;
        self
    }

    fn subs_selftest_on_header(&mut self, ctx: &mut PageContext<'_>) {
        if !self.subs_selftest {
            return;
        }
        if !self.subscribed {
            let mut channel = self.header.channel.clone();
            if let Some(id) = self.subscribable_id() {
                channel.id = id.to_string();
            }
            services::toggle_local_subscription(ctx, &channel);
            self.sync_subscribe_button();
        }
        platform::logging::info(&format!(
            "selftest_stage=subs_channel name={:?} subscribed={} avatar={}",
            self.header.channel.name,
            self.subscribed,
            self.header.channel.avatar_url.is_some()
        ));
        ctx.schedule_timer(SUBS_SELFTEST_TIMER_ID, 3000);
    }

    /// Id канала вида `UC…` (шапка может уточнить id, если страницу открыли по `@handle`).
    fn subscribable_id(&self) -> Option<&str> {
        [self.header.channel.id.as_str(), self.channel_id.as_str()]
            .into_iter()
            .find(|id| yt_core::local_subs::is_channel_id(id))
    }

    fn sync_subscribe_button(&mut self) {
        self.subscribed = self
            .subscribable_id()
            .is_some_and(|id| services::local_subs().contains(id));
        if self.subscribed {
            self.subscribe_btn
                .set_label(format!("✓ {}", self.str_subscribed));
            self.subscribe_btn.style = ButtonStyle::Standard;
        } else {
            self.subscribe_btn.set_label(self.str_subscribe.clone());
            self.subscribe_btn.style = ButtonStyle::Accent;
        }
    }

    /// Обновить имя и аватар в локальной подписке, когда шапка канала загрузилась.
    fn refresh_local_sub(&self) {
        if self.subscribed && yt_core::local_subs::is_channel_id(&self.header.channel.id) {
            let mut subs = services::local_subs();
            subs.refresh(&self.header.channel);
        }
    }

    fn header_subtitle(&self) -> String {
        [
            self.header.handle.as_str(),
            self.header.subscribers_text.as_str(),
            self.header.videos_count_text.as_str(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
    }

    fn open_playlist(&self, ctx: &mut PageContext<'_>, pl: &PlaylistCard) {
        let s = ctx.strings();
        let ch_name = if pl.channel.name.is_empty() {
            self.header.channel.name.clone()
        } else {
            pl.channel.name.clone()
        };
        let ch_id = if pl.channel.id.is_empty() {
            self.channel_id.clone()
        } else {
            pl.channel.id.clone()
        };
        ctx.navigate(Box::new(PlaylistPage::new(
            s,
            pl.id.clone(),
            pl.title.clone(),
            ch_name,
            ch_id,
            self.selftest.clone(),
        )));
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        match step {
            SelftestStep::ChannelVideos => {
                if !self.video_cards.is_empty()
                    && matches!(
                        self.videos_feed.status(),
                        FeedStatus::Ready | FeedStatus::End
                    )
                {
                    if ticks >= 6 && !self.selftest_logged_videos {
                        self.selftest_logged_videos = true;
                        let count = self.video_cards.len();
                        st.record_channel_videos(count);
                        platform::logging::info(&format!(
                            "selftest_stage=channel_videos name=\"{}\" items={count}",
                            self.header.channel.name
                        ));
                    }
                    if self.selftest_logged_videos && ticks >= 13 {
                        st.set_step(SelftestStep::ChannelPlaylists);
                        self.switch_tab(ctx, ChannelTab::Playlists);
                    }
                } else if ticks >= 36 {
                    platform::logging::warn("selftest_stage=channel_videos timeout");
                    st.set_step(SelftestStep::ChannelPlaylists);
                    self.switch_tab(ctx, ChannelTab::Playlists);
                }
            }
            SelftestStep::ChannelPlaylists => {
                let done = matches!(
                    self.playlists_feed.status(),
                    FeedStatus::Ready
                        | FeedStatus::End
                        | FeedStatus::Empty
                        | FeedStatus::FailedFirst(_)
                );
                if done && ticks >= 5 && !self.selftest_logged_playlists {
                    self.selftest_logged_playlists = true;
                    let count = self.playlists_list.len();
                    st.record_channel_playlists(count);
                    platform::logging::info(&format!(
                        "selftest_stage=channel_playlists count={count}"
                    ));
                }
                if (self.selftest_logged_playlists && ticks >= 12) || ticks >= 36 {
                    // Выбираем первый плейлист (предпочитая не-Shorts, т.к. Shorts пропущены в Фазе 1).
                    let chosen = self
                        .playlists_list
                        .items()
                        .iter()
                        .find(|p| !p.title.eq_ignore_ascii_case("shorts"))
                        .or_else(|| self.playlists_list.items().first())
                        .cloned();
                    if let Some(pl) = chosen {
                        st.set_step(SelftestStep::PlaylistView);
                        self.open_playlist(ctx, &pl);
                    } else {
                        st.set_step(SelftestStep::BackToVideo);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::BackToChannel if ticks >= 4 => {
                platform::logging::info("selftest_stage=back_to_channel");
                st.set_step(SelftestStep::BackToVideo);
                ctx.go_back();
            }
            _ => {}
        }
    }
}

impl Page for ChannelPage {
    fn title(&self) -> String {
        if self.header.channel.name.is_empty() {
            self.channel_id.clone()
        } else {
            self.header.channel.name.clone()
        }
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.tab_videos_label = s.channel_tab_videos.to_string();
        self.tab_playlists_label = s.channel_tab_playlists.to_string();
        self.loading_label = s.loading_label.to_string();
        self.loading_more_label = s.loading_more_label.to_string();
        self.str_dearrow_orig_prefix = s.dearrow_original_prefix.to_string();
        self.retry_more_btn.set_label(s.retry_button);
        self.str_subscribe = s.channel_subscribe.to_string();
        self.str_subscribed = s.channel_subscribed.to_string();
        self.sync_subscribe_button();

        if *self.current_feed().status() == FeedStatus::Idle {
            let tab = self.active_tab;
            self.start_tab_load(ctx, tab);
        } else {
            self.sync_status_view(ctx);
            if self.show_videos_grid() {
                self.last_dearrow_range = 0..0;
                dearrow_ui::sync_grid_titles(ctx, &self.video_cards, &mut self.videos_grid);
            }
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {
        self.videos_grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;

        let sub_w = 200.0;
        self.subscribe_btn
            .set_rect(Rect::new(size.width - right_pad - sub_w, 12.0, sub_w, 42.0));

        let tabs_y = HEADER_BLOCK_H + 4.0;
        self.tab_videos_rect = Rect::new(left, tabs_y, 132.0, TABS_ROW_H);
        self.tab_playlists_rect = Rect::new(left + 148.0, tabs_y, 168.0, TABS_ROW_H);

        self.more_ring.set_rect(Rect::new(
            size.width - right_pad - 28.0,
            tabs_y + 8.0,
            28.0,
            28.0,
        ));
        self.retry_more_btn.set_rect(Rect::new(
            size.width - right_pad - 136.0,
            tabs_y + 4.0,
            136.0,
            36.0,
        ));

        let top = self.content_top();
        let body_h = (size.height - top - 12.0).max(200.0);

        let cx = size.width * 0.5;
        let cy = top + body_h * 0.45;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0));
        self.status_view
            .set_bounds(Rect::new(0.0, top, size.width, body_h));

        if self.show_videos_grid() {
            self.videos_grid.set_horizontal_padding(left, 120.0);
            self.videos_grid
                .layout(ctx, Rect::new(0.0, top, size.width, body_h));
            self.maybe_request_visible_dearrow(ctx);
        } else {
            self.videos_grid.hide(ctx);
        }

        let list_w = (size.width - left - right_pad).clamp(320.0, 820.0);
        self.playlists_list
            .set_bounds(Rect::new(left, top, list_w, body_h));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);
        let right_pad = 48.0;

        // 1. Шапка канала: аватар + имя + метаданные.
        let av_size = 64.0;
        let av_rect = Rect::new(left, 2.0, av_size, av_size);
        let mut drew_avatar = false;
        if let Some(url) = &self.header.channel.avatar_url {
            let px = (av_size * ctx.dpi_scale()).round().max(48.0) as u32;
            let key = ImageKey::new(url.clone(), px, px);
            drew_avatar = ctx.draw_image(av_rect, &key);
        }
        if !drew_avatar {
            ctx.fill_circle(av_rect.center(), av_size * 0.5, theme.accent);
            let initial: String = self.header.channel.name.chars().take(1).collect();
            ctx.draw_text(
                &initial,
                Rect::new(av_rect.x, av_rect.y + 14.0, av_rect.width, 36.0),
                TextStyle::SectionTitle,
                theme.accent_text,
                TextAlign::Center,
                false,
            );
        }

        let info_x = av_rect.right() + 18.0;
        let show_sub = self.subscribable_id().is_some();
        let info_right = if show_sub {
            self.subscribe_btn.rect.x - 16.0
        } else {
            self.size.width - right_pad
        };
        let info_w = (info_right - info_x).max(200.0);
        if show_sub {
            self.subscribe_btn.render(ctx);
        }
        ctx.draw_text(
            &self.header.channel.name,
            Rect::new(info_x, 4.0, info_w, 34.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        let subtitle = self.header_subtitle();
        if !subtitle.is_empty() {
            ctx.draw_text(
                &subtitle,
                Rect::new(info_x, 40.0, info_w, 24.0),
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Leading,
                false,
            );
        }

        // 2. Вкладки-pivot: «Видео» и «Плейлисты».
        for (tab, rect, label) in [
            (
                ChannelTab::Videos,
                self.tab_videos_rect,
                &self.tab_videos_label,
            ),
            (
                ChannelTab::Playlists,
                self.tab_playlists_rect,
                &self.tab_playlists_label,
            ),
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
        ctx.fill_rect(
            Rect::new(
                left,
                self.tab_videos_rect.bottom(),
                (self.size.width - left - right_pad).max(120.0),
                1.0,
            ),
            theme.border.with_alpha(0.5),
        );

        // Индикатор или ошибка подгрузки в строке вкладок справа.
        match self.current_feed().status() {
            FeedStatus::LoadingMore => {
                self.more_ring.render(ctx);
                ctx.draw_text(
                    &self.loading_more_label,
                    Rect::new(
                        self.more_ring.rect.x - 160.0,
                        self.tab_videos_rect.y + 10.0,
                        150.0,
                        24.0,
                    ),
                    TextStyle::Small,
                    theme.text_secondary,
                    TextAlign::Trailing,
                    false,
                );
            }
            FeedStatus::FailedMore(_) => {
                let msg_w = (self.retry_more_btn.rect.x - self.tab_playlists_rect.right() - 24.0)
                    .max(120.0);
                ctx.draw_text(
                    &self.failed_more_text,
                    Rect::new(
                        self.retry_more_btn.rect.x - msg_w - 12.0,
                        self.tab_videos_rect.y + 10.0,
                        msg_w,
                        24.0,
                    ),
                    TextStyle::Small,
                    theme.danger,
                    TextAlign::Trailing,
                    false,
                );
                self.retry_more_btn.render(ctx);
            }
            _ => {}
        }

        // 3. Содержимое активной вкладки.
        match self.current_feed().status() {
            FeedStatus::Idle => {}
            FeedStatus::LoadingFirst => {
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
            FeedStatus::Ready
            | FeedStatus::LoadingMore
            | FeedStatus::End
            | FeedStatus::FailedMore(_) => {
                if self.show_playlists_list() {
                    self.playlists_list
                        .render(ctx, |rctx, _idx, pl, rect, hov, prs| {
                            draw_playlist_row(rctx, rect, pl, hov, prs);
                        });
                }
            }
        }

        // Подсказка с исходным названием YouTube при наведении на плитку с заменой DeArrow.
        if self.show_videos_grid() {
            if let Some(idx) = self.videos_grid.hovered_index() {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.video_cards,
                    self.videos_grid.items(),
                    idx,
                ) {
                    if let Some(r) = self.videos_grid.tile_rect(idx) {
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
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        // 0. «Подписаться / Вы подписаны» (без входа).
        if self.subscribable_id().is_some() {
            let (dirty, clicked) = self.subscribe_btn.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                let mut channel = self.header.channel.clone();
                if let Some(id) = self.subscribable_id() {
                    channel.id = id.to_string();
                }
                let now = services::toggle_local_subscription(ctx, &channel);
                self.sync_subscribe_button();
                let s = ctx.strings();
                ctx.show_toast(
                    if now {
                        s.channel_subscribed_toast
                    } else {
                        s.channel_unsubscribed_toast
                    }
                    .to_string(),
                );
                ctx.request_redraw();
                return true;
            }
        }

        // 1. Вкладки «Видео» / «Плейлисты».
        match ev {
            InputEvent::PointerMove { pos, .. } => {
                let hit = if self.tab_videos_rect.contains(*pos) {
                    Some(ChannelTab::Videos)
                } else if self.tab_playlists_rect.contains(*pos) {
                    Some(ChannelTab::Playlists)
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
                if self.tab_videos_rect.contains(*pos) {
                    self.switch_tab(ctx, ChannelTab::Videos);
                    return true;
                }
                if self.tab_playlists_rect.contains(*pos) {
                    self.switch_tab(ctx, ChannelTab::Playlists);
                    return true;
                }
            }
            _ => {}
        }

        // 2. Кнопки «Повторить» при ошибке.
        match self.current_feed().status() {
            FeedStatus::FailedFirst(_) => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    let tab = self.active_tab;
                    self.start_tab_load(ctx, tab);
                    return true;
                }
                return false;
            }
            FeedStatus::FailedMore(_) => {
                let (dirty, clicked) = self.retry_more_btn.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    let tab = self.active_tab;
                    self.trigger_load_more(ctx, tab);
                    return true;
                }
            }
            _ => {}
        }

        // 3. Содержимое вкладки.
        if self.show_videos_grid() {
            let prev_hov = self.last_hovered_tile;
            let (handled, grid_ev) = self.videos_grid.on_input(ctx, ev);
            let new_hov = self.videos_grid.hovered_index();
            if new_hov != prev_hov {
                self.last_hovered_tile = new_hov;
                let prev_rep = prev_hov.is_some_and(|i| {
                    dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.videos_grid.items(),
                        i,
                    )
                    .is_some()
                });
                let new_rep = new_hov.is_some_and(|i| {
                    dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.videos_grid.items(),
                        i,
                    )
                    .is_some()
                });
                if prev_rep || new_rep {
                    ctx.request_redraw();
                }
            }
            self.maybe_request_visible_dearrow(ctx);
            match grid_ev {
                TileGridEvent::Clicked(idx) => {
                    if let Some(card) = self.video_cards.get(idx).cloned() {
                        let s = ctx.strings();
                        ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
                    }
                    return true;
                }
                TileGridEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.videos_grid.items(),
                        idx,
                    ) {
                        let orig_owned = orig.to_string();
                        dearrow_ui::show_original_toast(ctx, &orig_owned);
                    }
                    return true;
                }
                TileGridEvent::LoadMore => {
                    self.trigger_load_more(ctx, ChannelTab::Videos);
                }
                TileGridEvent::None => {}
            }
            return handled;
        }

        if self.show_playlists_list() {
            let (dirty, list_ev) = self.playlists_list.on_input(ev);
            if dirty {
                ctx.request_redraw();
                if self.playlists_list.is_moving() {
                    ctx.set_animating(true);
                }
            }
            match list_ev {
                ListEvent::Clicked(idx) => {
                    if let Some(pl) = self.playlists_list.items().get(idx).cloned() {
                        self.open_playlist(ctx, &pl);
                    }
                    return true;
                }
                ListEvent::LoadMore => {
                    self.trigger_load_more(ctx, ChannelTab::Playlists);
                }
                ListEvent::LongPressed(_) | ListEvent::None => {}
            }
            return dirty;
        }

        false
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(key) => {
                if self.show_videos_grid() {
                    self.videos_grid.on_image_ready(key, ctx);
                }
                ctx.request_redraw();
            }
            AppMessage::Timer(SUBS_SELFTEST_TIMER_ID) => {
                ctx.cancel_timer(SUBS_SELFTEST_TIMER_ID);
                if self.subs_selftest {
                    self.subs_selftest = false;
                    ctx.go_back();
                }
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                if let Some(ready) = other.downcast_ref::<BrandingReady>() {
                    if self.show_videos_grid() {
                        dearrow_ui::apply_to_grid(ctx, &mut self.videos_grid, ready);
                    }
                    return;
                }
                // Проверяем ответ для вкладки «Видео».
                if let Some(ticket) = self.videos_feed.pending() {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        let was_first = *self.videos_feed.status() == FeedStatus::LoadingFirst;
                        match reply {
                            Ok(DataResult::Channel(ch)) => {
                                if !ch.header.channel.name.is_empty() {
                                    self.header = ch.header;
                                    self.sync_subscribe_button();
                                    self.refresh_local_sub();
                                    self.subs_selftest_on_header(ctx);
                                }
                                if let Some(range) = self.videos_feed.apply(ticket, ch.items) {
                                    let s = ctx.strings();
                                    let slice = &self.videos_feed.items()[range];
                                    let tiles = services::video_tiles(slice, s.live_badge);
                                    for item in slice {
                                        if let Item::Video(v) = item {
                                            self.video_cards.push(v.clone());
                                        }
                                    }
                                    let has_more = self.videos_feed.next_token().is_some();
                                    self.videos_grid.set_items(tiles, has_more);
                                    self.last_dearrow_range = 0..0;
                                }
                            }
                            Ok(DataResult::Feed(page)) => {
                                if let Some(range) = self.videos_feed.apply(ticket, page) {
                                    let s = ctx.strings();
                                    let slice = &self.videos_feed.items()[range];
                                    let tiles = services::video_tiles(slice, s.live_badge);
                                    for item in slice {
                                        if let Item::Video(v) = item {
                                            self.video_cards.push(v.clone());
                                        }
                                    }
                                    let has_more = self.videos_feed.next_token().is_some();
                                    if was_first {
                                        self.videos_grid.set_items(tiles, has_more);
                                    } else {
                                        self.videos_grid.append_items(tiles, has_more);
                                    }
                                    self.last_dearrow_range = 0..0;
                                }
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "channel videos failed: {}",
                                    e.detail
                                ));
                                self.videos_feed.fail(ticket, e.l10n_key);
                                self.videos_grid.set_loading_more(false);
                                self.failed_more_text =
                                    ctx.strings().error_text(e.l10n_key).to_string();
                            }
                            _ => {}
                        }
                        if self.active_tab == ChannelTab::Videos {
                            self.loading_ring.set_active(false);
                            self.more_ring.set_active(false);
                            self.sync_status_view(ctx);
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
                        }
                        return;
                    }
                }

                // Проверяем ответ для вкладки «Плейлисты».
                if let Some(ticket) = self.playlists_feed.pending() {
                    if let Some(reply) = services::take_reply(&other, ticket) {
                        let was_first = *self.playlists_feed.status() == FeedStatus::LoadingFirst;
                        match reply {
                            Ok(DataResult::Channel(ch)) => {
                                if self.header.channel.avatar_url.is_none()
                                    && !ch.header.channel.name.is_empty()
                                {
                                    self.header = ch.header;
                                }
                                if let Some(range) = self.playlists_feed.apply(ticket, ch.items) {
                                    let pls: Vec<PlaylistCard> = self.playlists_feed.items()[range]
                                        .iter()
                                        .filter_map(|i| match i {
                                            Item::Playlist(p) => Some(p.clone()),
                                            _ => None,
                                        })
                                        .collect();
                                    let has_more = self.playlists_feed.next_token().is_some();
                                    self.playlists_list.set_items(pls, has_more);
                                }
                            }
                            Ok(DataResult::Feed(page)) => {
                                if let Some(range) = self.playlists_feed.apply(ticket, page) {
                                    let pls: Vec<PlaylistCard> = self.playlists_feed.items()[range]
                                        .iter()
                                        .filter_map(|i| match i {
                                            Item::Playlist(p) => Some(p.clone()),
                                            _ => None,
                                        })
                                        .collect();
                                    let has_more = self.playlists_feed.next_token().is_some();
                                    if was_first {
                                        self.playlists_list.set_items(pls, has_more);
                                    } else {
                                        self.playlists_list.append_items(pls, has_more);
                                    }
                                }
                            }
                            Err(e) => {
                                platform::logging::warn(&format!(
                                    "channel playlists failed: {}",
                                    e.detail
                                ));
                                self.playlists_feed.fail(ticket, e.l10n_key);
                                self.playlists_list.set_loading_more(false);
                                self.failed_more_text =
                                    ctx.strings().error_text(e.l10n_key).to_string();
                            }
                            _ => {}
                        }
                        if self.active_tab == ChannelTab::Playlists {
                            self.loading_ring.set_active(false);
                            self.more_ring.set_active(false);
                            self.sync_status_view(ctx);
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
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
        if self.more_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.show_videos_grid() {
            let (grid_anim, ev) = self.videos_grid.tick(ctx, dt_sec);
            match ev {
                TileGridEvent::LoadMore => self.trigger_load_more(ctx, ChannelTab::Videos),
                TileGridEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.videos_grid.items(),
                        idx,
                    ) {
                        let orig_owned = orig.to_string();
                        dearrow_ui::show_original_toast(ctx, &orig_owned);
                    }
                }
                TileGridEvent::Clicked(_) | TileGridEvent::None => {}
            }
            if !grid_anim {
                self.maybe_request_visible_dearrow(ctx);
            }
            anim |= grid_anim;
        }
        if self.show_playlists_list() {
            let (list_anim, ev) = self.playlists_list.tick(dt_sec);
            if list_anim {
                ctx.request_redraw();
            }
            if ev == ListEvent::LoadMore {
                self.trigger_load_more(ctx, ChannelTab::Playlists);
            }
            anim |= list_anim;
        }
        anim
    }

    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {
        self.videos_grid.invalidate_device_resources();
    }
}

/// Рисует строку плейлиста (миниатюра 16:9 с бейджем числа видео + название + канал).
fn draw_playlist_row(
    ctx: &mut RenderContext<'_>,
    rect: Rect,
    pl: &PlaylistCard,
    hovered: bool,
    pressed: bool,
) {
    let theme = *ctx.theme();
    let bg = if pressed {
        theme.accent.with_alpha(0.28)
    } else if hovered {
        theme.card_hover
    } else {
        theme.card
    };
    ctx.fill_rect(rect, bg);
    if hovered || pressed {
        ctx.stroke_rect(
            rect,
            if pressed {
                theme.accent
            } else {
                theme.border_strong
            },
            1.5,
        );
    }

    let pad = 10.0;
    let thumb_h = (rect.height - pad * 2.0).max(40.0);
    let thumb_w = (thumb_h * 16.0 / 9.0).min(rect.width * 0.36);
    let thumb_rect = Rect::new(rect.x + pad, rect.y + pad, thumb_w, thumb_h);

    let mut drew = false;
    if let Some(vid) = &pl.thumbnail_video_id {
        let url = video_thumb(vid, ThumbSize::Medium);
        let key = ImageKey::new(
            url,
            (thumb_w * ctx.dpi_scale()).round().max(16.0) as u32,
            (thumb_h * ctx.dpi_scale()).round().max(9.0) as u32,
        );
        drew = ctx.draw_image(thumb_rect, &key);
    }
    if !drew {
        ctx.fill_rect(thumb_rect, theme.placeholder);
    }

    if !pl.video_count_text.is_empty() {
        let bw = (pl.video_count_text.chars().count() as f32 * 6.5 + 14.0).clamp(48.0, 110.0);
        let br = Rect::new(
            thumb_rect.right() - bw - 4.0,
            thumb_rect.bottom() - 20.0,
            bw,
            16.0,
        );
        ctx.fill_rect(br, theme.badge_bg);
        ctx.draw_text(
            &pl.video_count_text,
            Rect::new(br.x + 2.0, br.y, br.width - 4.0, br.height),
            TextStyle::Badge,
            metro_ui::Color::WHITE,
            TextAlign::Center,
            false,
        );
    }

    let text_x = thumb_rect.right() + 14.0;
    let text_w = (rect.right() - text_x - pad).max(60.0);
    ctx.draw_text(
        &pl.title,
        Rect::new(text_x, rect.y + pad + 2.0, text_w, 42.0),
        TextStyle::BodyStrong,
        theme.text_primary,
        TextAlign::Leading,
        true,
    );
    let sub = if pl.video_count_text.is_empty() {
        pl.channel.name.clone()
    } else if pl.channel.name.is_empty() {
        pl.video_count_text.clone()
    } else {
        format!("{} · {}", pl.channel.name, pl.video_count_text)
    };
    ctx.draw_text(
        &sub,
        Rect::new(text_x, rect.y + pad + 48.0, text_w, 22.0),
        TextStyle::Small,
        theme.text_secondary,
        TextAlign::Leading,
        false,
    );
}
