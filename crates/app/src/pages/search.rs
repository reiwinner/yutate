//! Страница поиска (задача 1.B3):
//! - строка поиска с подсказками (`SearchBar`);
//! - состояние ленты `yt_core::feed::FeedState<Item>` (первая страница, подгрузка, конец, пусто, ошибки);
//! - карточки каналов в полоске сверху (если YouTube вернул каналы в выдаче);
//! - горизонтальная виртуализированная сетка видеоплиток (`HorizontalTileGrid`) с подгрузкой у края;
//! - клик по плитке видео → `VideoPage`, по карточке канала → `ChannelPage`.

use metro_ui::widgets::{
    Button, ButtonStyle, HorizontalTileGrid, ProgressRing, StatusView, TileGridEvent,
};
use metro_ui::{
    AppMessage, ImageKey, InputEvent, Page, PageContext, Point, PointerButton, Rect, RenderContext,
    Size, TextAlign, TextStyle,
};
use yt_core::feed::{FeedState, FeedStatus};
use yt_core::{ChannelCard, Item, VideoCard};

use crate::pages::dearrow_ui;
use crate::pages::search_bar::{extract_youtube_video_id, SearchBar, SearchBarAction};
use crate::pages::video::parse_duration_text;
use crate::pages::{page_left_margin, ChannelPage, LiveSelftest, SelftestStep, VideoPage};
use crate::services::{self, BrandingReady, DataRequest, DataResult};

const SELFTEST_TIMER_ID: u32 = 202;
const CHANNEL_STRIP_H: f32 = 66.0;
const MAX_CHANNEL_CARDS: usize = 3;

pub struct SearchPage {
    query: String,
    title_prefix: String,
    results_heading: String,
    loading_label: String,
    loading_more_label: String,
    open_channel_label: String,
    search: SearchBar,
    feed: FeedState<Item>,
    video_cards: Vec<VideoCard>,
    channel_cards: Vec<ChannelCard>,
    channel_rects: Vec<Rect>,
    hovered_channel: Option<usize>,
    grid: HorizontalTileGrid,
    loading_ring: ProgressRing,
    more_ring: ProgressRing,
    retry_more_btn: Button,
    failed_more_text: String,
    status_view: StatusView,
    size: Size,
    str_dearrow_orig_prefix: String,
    last_dearrow_range: std::ops::Range<usize>,
    last_hovered_tile: Option<usize>,
    selftest: Option<LiveSelftest>,
    selftest_logged_results: bool,
    selftest_video_logged_tick: Option<u32>,
}

impl SearchPage {
    pub fn new(s: &metro_ui::Strings, query: String, selftest: Option<LiveSelftest>) -> Self {
        let mut search = SearchBar::new(s.search_placeholder, s.search_button);
        search.set_text(&query);
        Self {
            query,
            title_prefix: s.search_title.to_string(),
            results_heading: s.search_results_heading.to_string(),
            loading_label: s.loading_label.to_string(),
            loading_more_label: s.loading_more_label.to_string(),
            open_channel_label: s.channel_open_button.to_string(),
            search,
            feed: FeedState::default(),
            video_cards: Vec::new(),
            channel_cards: Vec::new(),
            channel_rects: Vec::new(),
            hovered_channel: None,
            grid: HorizontalTileGrid::new(),
            loading_ring: ProgressRing::new(false),
            more_ring: ProgressRing::new(false),
            retry_more_btn: Button::new(s.retry_button, ButtonStyle::Standard),
            failed_more_text: String::new(),
            status_view: StatusView::new(
                "⌕",
                s.search_empty_title,
                s.search_empty_message,
                Some(s.search_new_query_button),
            ),
            size: Size::default(),
            str_dearrow_orig_prefix: s.dearrow_original_prefix.to_string(),
            last_dearrow_range: 0..0,
            last_hovered_tile: None,
            selftest,
            selftest_logged_results: false,
            selftest_video_logged_tick: None,
        }
    }

    fn start_search(&mut self, ctx: &mut PageContext<'_>, new_query: String) {
        let trimmed = new_query.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.query = trimmed.clone();
        self.search.set_text(&trimmed);
        self.video_cards.clear();
        self.channel_cards.clear();
        self.channel_rects.clear();
        self.hovered_channel = None;
        self.grid.set_items(Vec::new(), false);
        self.grid.hide(ctx);
        let ticket = services::request(ctx, DataRequest::Search(trimmed));
        self.feed.start(ticket);
        self.loading_ring.set_active(true);
        self.more_ring.set_active(false);
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn trigger_load_more(&mut self, ctx: &mut PageContext<'_>) {
        let Some(token) = self.feed.next_token().map(str::to_owned) else {
            self.grid.set_loading_more(false);
            return;
        };
        let ticket = services::request(ctx, DataRequest::More(token));
        if self.feed.start_more(ticket) {
            self.more_ring.set_active(true);
            ctx.set_animating(true);
            ctx.request_redraw();
        } else {
            self.grid.set_loading_more(false);
        }
    }

    fn show_grid(&self) -> bool {
        !self.video_cards.is_empty()
            && matches!(
                self.feed.status(),
                FeedStatus::Ready
                    | FeedStatus::LoadingMore
                    | FeedStatus::End
                    | FeedStatus::FailedMore(_)
            )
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

    fn sync_status_view(&mut self, ctx: &PageContext<'_>) {
        let s = ctx.strings();
        match self.feed.status() {
            FeedStatus::Empty => {
                self.status_view = StatusView::new(
                    "⌕",
                    s.search_empty_title,
                    s.search_empty_message,
                    Some(s.search_new_query_button),
                );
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
        self.layout_status_area();
    }

    fn layout_status_area(&mut self) {
        let top = 80.0;
        let h = (self.size.height - top - 16.0).max(200.0);
        self.status_view
            .set_bounds(Rect::new(0.0, top, self.size.width, h));
    }

    fn open_channel(&self, ctx: &mut PageContext<'_>, id: String, name: String) {
        let s = ctx.strings();
        ctx.navigate(Box::new(ChannelPage::new(
            s,
            id,
            name,
            self.selftest.clone(),
        )));
    }

    fn open_video(&self, ctx: &mut PageContext<'_>, card: VideoCard) {
        let s = ctx.strings();
        ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
    }

    /// Выбирает пару подходящих не-прямых видео (желательно длительностью ≥ 2 мин) для `--video-selftest`.
    fn pick_selftest_video_pair(&self) -> Option<(VideoCard, VideoCard)> {
        let preferred: Vec<&VideoCard> = self
            .video_cards
            .iter()
            .filter(|v| {
                !v.is_live
                    && !v.id.is_empty()
                    && parse_duration_text(&v.duration_text)
                        .map(|s| (120..=7200).contains(&s))
                        .unwrap_or(false)
            })
            .collect();
        let fallback: Vec<&VideoCard> = self
            .video_cards
            .iter()
            .filter(|v| !v.is_live && !v.id.is_empty())
            .collect();

        let first = preferred.first().or_else(|| fallback.first()).copied()?;
        let second = preferred
            .iter()
            .chain(fallback.iter())
            .find(|v| v.id != first.id)
            .copied()
            .unwrap_or(first);
        Some((first.clone(), second.clone()))
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        match step {
            SelftestStep::SearchFirst => {
                if !self.video_cards.is_empty()
                    && matches!(self.feed.status(), FeedStatus::Ready | FeedStatus::End)
                {
                    if ticks >= 6 && !self.selftest_logged_results {
                        self.selftest_logged_results = true;
                        let count = self.video_cards.len();
                        st.record_search_initial(count);
                        platform::logging::info(&format!(
                            "selftest_stage=search_results count={count} has_more={}",
                            self.feed.next_token().is_some()
                        ));
                    }
                    if self.selftest_logged_results && ticks >= 13 {
                        st.set_step(SelftestStep::SearchLoadMore);
                        self.grid.set_auto_sweep(true);
                        ctx.set_animating(true);
                    }
                } else if ticks >= 40 {
                    platform::logging::warn("selftest_stage=search_results timeout");
                    st.set_step(SelftestStep::BackToHomeHistory);
                    ctx.go_back();
                }
            }
            SelftestStep::SearchLoadMore => {
                let init = st.initial_search_count();
                let cur = self.video_cards.len();
                let load_more_done = cur > init || self.feed.next_token().is_none() && ticks >= 12;
                if (load_more_done && ticks >= 10) || ticks >= 32 {
                    self.grid.set_auto_sweep(false);
                    st.record_load_more(cur);
                    platform::logging::info(&format!(
                        "selftest_stage=search_load_more total={cur} resident_chunks={} scroll_x={:.1}",
                        self.grid.resident_chunk_count(),
                        self.grid.scroll_offset()
                    ));
                    if let Some(card) = self
                        .video_cards
                        .iter()
                        .find(|v| !v.channel.id.is_empty())
                        .or_else(|| self.video_cards.first())
                        .cloned()
                    {
                        st.set_step(SelftestStep::VideoToChannel);
                        self.open_video(ctx, card);
                    } else {
                        st.set_step(SelftestStep::BackToHomeHistory);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::BackToSearch if ticks >= 5 => {
                platform::logging::info(&format!(
                    "selftest_stage=back_to_search count={}",
                    self.video_cards.len()
                ));
                st.set_step(SelftestStep::BackToHomeHistory);
                ctx.go_back();
            }
            SelftestStep::VideoSearchLoaded => {
                if !self.video_cards.is_empty()
                    && matches!(self.feed.status(), FeedStatus::Ready | FeedStatus::End)
                {
                    if self.selftest_video_logged_tick.is_none() && ticks >= 4 {
                        self.selftest_video_logged_tick = Some(ticks);
                        if let Some((v1, v2)) = self.pick_selftest_video_pair() {
                            platform::logging::info(&format!(
                                "selftest_stage=video_search_results count={} v1={} ({}) v2={} ({})",
                                self.video_cards.len(),
                                v1.id,
                                v1.duration_text,
                                v2.id,
                                v2.duration_text
                            ));
                            st.set_video_pair(v1, v2);
                        }
                    }
                    if let Some(t0) = self.selftest_video_logged_tick {
                        if ticks.saturating_sub(t0) >= 6 {
                            if let Some(v1) = st.video1_card() {
                                st.set_step(SelftestStep::Video1Play);
                                self.open_video(ctx, v1);
                            } else {
                                st.finish_video_flow();
                                ctx.request_exit();
                            }
                        }
                    }
                } else if ticks >= 48 {
                    platform::logging::warn("selftest_stage=video_search_results timeout");
                    st.finish_video_flow();
                    ctx.request_exit();
                }
            }
            SelftestStep::VideoBackToSearchForSecond if ticks >= 4 => {
                platform::logging::info(&format!(
                    "selftest_stage=video_back_search count={}",
                    self.video_cards.len()
                ));
                if let Some(v2) = st.video2_card() {
                    st.set_step(SelftestStep::Video2Play);
                    self.open_video(ctx, v2);
                } else {
                    st.set_step(SelftestStep::VideoHomeHistory);
                    ctx.go_back();
                }
            }
            SelftestStep::VideoBackToSearchForHome if ticks >= 3 => {
                st.set_step(SelftestStep::VideoHomeHistory);
                ctx.go_back();
            }
            SelftestStep::VideoLeakOnSearch => {
                let ready = matches!(self.feed.status(), FeedStatus::Ready | FeedStatus::End);
                if !ready && ticks < 48 {
                    return;
                }
                if ticks < 4 {
                    return;
                }
                let completed = st.leak_completed_cycles();
                let mem = platform::query_memory_stats();
                let ws_mib = mem.map(|m| m.working_set_mib()).unwrap_or(0.0);
                let commit_mib = mem.map(|m| m.commit_mib()).unwrap_or(0.0);
                let (c_eng, c_src, c_buf, c_ext) = media::mse::live_mse_com_counts();

                if completed > 0 {
                    st.record_leak_search_sample(ws_mib, commit_mib);
                    platform::logging::info(&format!(
                        "video_leak_search after_cycle={} ws_mib={:.2} commit_mib={:.2} live_com={}/{}/{}/{}",
                        completed, ws_mib, commit_mib, c_eng, c_src, c_buf, c_ext
                    ));
                }

                if completed >= st.leak_target_cycles() {
                    st.finish_video_flow();
                    return;
                }

                let next_cycle = st.begin_next_leak_cycle();
                let card = if next_cycle % 2 == 1 {
                    st.video1_card()
                } else {
                    st.video2_card()
                }
                .or_else(|| self.video_cards.first().cloned());

                if let Some(c) = card {
                    st.set_step(SelftestStep::VideoLeakInVideo);
                    self.open_video(ctx, c);
                } else {
                    st.finish_video_flow();
                }
            }
            SelftestStep::Done if ticks >= 4 => {
                ctx.request_exit();
            }
            _ => {}
        }
    }
}

impl Page for SearchPage {
    fn title(&self) -> String {
        if self.query.is_empty() {
            self.title_prefix.clone()
        } else {
            format!("{}: {}", self.title_prefix, self.query)
        }
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.title_prefix = s.search_title.to_string();
        self.results_heading = s.search_results_heading.to_string();
        self.loading_label = s.loading_label.to_string();
        self.loading_more_label = s.loading_more_label.to_string();
        self.open_channel_label = s.channel_open_button.to_string();
        self.str_dearrow_orig_prefix = s.dearrow_original_prefix.to_string();
        self.search
            .set_labels(s.search_placeholder, s.search_button);
        self.retry_more_btn.set_label(s.retry_button);

        if *self.feed.status() == FeedStatus::Idle && !self.query.is_empty() {
            let q = self.query.clone();
            self.start_search(ctx, q);
        } else {
            self.sync_status_view(ctx);
            if self.show_grid() {
                self.last_dearrow_range = 0..0;
                dearrow_ui::sync_grid_titles(ctx, &self.video_cards, &mut self.grid);
            }
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.search.on_leave(ctx);
        self.grid.set_auto_sweep(false);
        self.grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;
        let search_w = (size.width - left - right_pad).clamp(320.0, 720.0);
        self.search.layout(left, 6.0, search_w, 44.0);

        // Индикатор загрузки по центру.
        let cx = size.width * 0.5;
        let cy = (size.height + 64.0) * 0.5;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 44.0, 56.0, 56.0));
        self.layout_status_area();

        // Индикатор/кнопка подгрузки справа в заголовке секции.
        let header_y = 64.0;
        self.more_ring.set_rect(Rect::new(
            size.width - right_pad - 28.0,
            header_y + 2.0,
            28.0,
            28.0,
        ));
        self.retry_more_btn.set_rect(Rect::new(
            size.width - right_pad - 136.0,
            header_y - 2.0,
            136.0,
            36.0,
        ));

        // Карточки каналов (если YouTube вернул их в поиске).
        self.channel_rects.clear();
        let mut grid_top = 106.0;
        if !self.channel_cards.is_empty() {
            let count = self.channel_cards.len().min(MAX_CHANNEL_CARDS);
            let gap = 14.0;
            let avail = (size.width - left - right_pad).max(260.0);
            let card_w = ((avail - gap * (count.saturating_sub(1) as f32)) / count as f32)
                .clamp(240.0, 380.0);
            for i in 0..count {
                self.channel_rects.push(Rect::new(
                    left + i as f32 * (card_w + gap),
                    grid_top,
                    card_w,
                    CHANNEL_STRIP_H,
                ));
            }
            grid_top += CHANNEL_STRIP_H + 16.0;
        }

        if self.show_grid() {
            let grid_h = (size.height - grid_top - 12.0).max(220.0);
            self.grid.set_horizontal_padding(left, 120.0);
            self.grid
                .layout(ctx, Rect::new(0.0, grid_top, size.width, grid_h));
            self.maybe_request_visible_dearrow(ctx);
        } else {
            self.grid.hide(ctx);
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);
        let right_pad = 48.0;

        self.search.render_bar(ctx);

        match self.feed.status() {
            FeedStatus::Idle => {}
            FeedStatus::LoadingFirst => {
                self.loading_ring.render(ctx);
                let label_y = self.loading_ring.rect.bottom() + 14.0;
                ctx.draw_text(
                    &self.loading_label,
                    Rect::new(40.0, label_y, (self.size.width - 80.0).max(160.0), 26.0),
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
                let heading = format!("{} ({})", self.results_heading, self.video_cards.len());
                ctx.draw_text(
                    &heading,
                    Rect::new(
                        left,
                        64.0,
                        (self.size.width - left - 360.0).max(180.0),
                        34.0,
                    ),
                    TextStyle::SectionTitle,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );

                match self.feed.status() {
                    FeedStatus::LoadingMore => {
                        self.more_ring.render(ctx);
                        ctx.draw_text(
                            &self.loading_more_label,
                            Rect::new(self.more_ring.rect.x - 160.0, 68.0, 150.0, 24.0),
                            TextStyle::Small,
                            theme.text_secondary,
                            TextAlign::Trailing,
                            false,
                        );
                    }
                    FeedStatus::FailedMore(_) => {
                        let msg_w = (self.retry_more_btn.rect.x - left - 240.0).max(120.0);
                        ctx.draw_text(
                            &self.failed_more_text,
                            Rect::new(self.retry_more_btn.rect.x - msg_w - 12.0, 68.0, msg_w, 24.0),
                            TextStyle::Small,
                            theme.danger,
                            TextAlign::Trailing,
                            false,
                        );
                        self.retry_more_btn.render(ctx);
                    }
                    _ => {}
                }

                // Полоска карточек каналов (если есть).
                for (i, (ch, rect)) in self
                    .channel_cards
                    .iter()
                    .take(MAX_CHANNEL_CARDS)
                    .zip(self.channel_rects.iter())
                    .enumerate()
                {
                    let hov = self.hovered_channel == Some(i);
                    ctx.fill_rect(*rect, if hov { theme.card_hover } else { theme.card });
                    ctx.stroke_rect(*rect, if hov { theme.accent } else { theme.border }, 1.5);
                    let av_size = 46.0;
                    let av_rect = Rect::new(
                        rect.x + 10.0,
                        rect.y + (rect.height - av_size) * 0.5,
                        av_size,
                        av_size,
                    );
                    let mut drew = false;
                    if let Some(url) = &ch.channel.avatar_url {
                        let px = (av_size * ctx.dpi_scale()).round().max(32.0) as u32;
                        let key = ImageKey::new(url.clone(), px, px);
                        drew = ctx.draw_image(av_rect, &key);
                    }
                    if !drew {
                        ctx.fill_circle(av_rect.center(), av_size * 0.5, theme.accent);
                        let ch_init: String = ch.channel.name.chars().take(1).collect();
                        ctx.draw_text(
                            &ch_init,
                            Rect::new(av_rect.x, av_rect.y + 11.0, av_rect.width, 24.0),
                            TextStyle::Subheading,
                            theme.accent_text,
                            TextAlign::Center,
                            false,
                        );
                    }
                    let tx = av_rect.right() + 12.0;
                    let tw = (rect.right() - tx - 10.0).max(40.0);
                    ctx.draw_text(
                        &ch.channel.name,
                        Rect::new(tx, rect.y + 10.0, tw, 22.0),
                        TextStyle::BodyStrong,
                        theme.text_primary,
                        TextAlign::Leading,
                        false,
                    );
                    let sub = if ch.subscribers_text.is_empty() {
                        self.open_channel_label.clone()
                    } else {
                        ch.subscribers_text.clone()
                    };
                    ctx.draw_text(
                        &sub,
                        Rect::new(tx, rect.y + 34.0, tw, 20.0),
                        TextStyle::Small,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                }

                let _ = right_pad;
            }
        }

        // Подсказка с исходным названием YouTube при наведении на плитку с заменой DeArrow.
        if self.show_grid() && !self.search.is_dropdown_open() {
            if let Some(idx) = self.grid.hovered_index() {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.video_cards,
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

        // Выпадающие подсказки рисуются последними поверх всего.
        self.search.render_dropdown(ctx);
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let (handled, action) = self.search.on_input(ctx, ev);
        if let SearchBarAction::Submit(q) = action {
            if let Some(video_id) = extract_youtube_video_id(&q) {
                let card = VideoCard {
                    id: video_id,
                    title: String::new(),
                    channel: yt_core::ChannelRef::default(),
                    duration_text: String::new(),
                    views_text: String::new(),
                    published_text: String::new(),
                    is_live: false,
                };
                self.open_video(ctx, card);
                return true;
            }
            self.start_search(ctx, q);
            return true;
        }
        if handled {
            return true;
        }

        match self.feed.status() {
            FeedStatus::Empty => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    self.search.focus(ctx);
                    return true;
                }
                return false;
            }
            FeedStatus::FailedFirst(_) => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    let q = self.query.clone();
                    self.start_search(ctx, q);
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
                    self.trigger_load_more(ctx);
                    return true;
                }
            }
            _ => {}
        }

        // Клики по карточкам каналов сверху.
        if !self.channel_rects.is_empty() {
            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let hit = self.channel_rects.iter().position(|r| r.contains(*pos));
                    if hit != self.hovered_channel {
                        self.hovered_channel = hit;
                        ctx.request_redraw();
                    }
                }
                InputEvent::PointerUp {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(idx) = self.channel_rects.iter().position(|r| r.contains(*pos)) {
                        if let Some(ch) = self.channel_cards.get(idx) {
                            self.open_channel(ctx, ch.channel.id.clone(), ch.channel.name.clone());
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }

        if self.show_grid() {
            let prev_hov = self.last_hovered_tile;
            let (grid_handled, grid_ev) = self.grid.on_input(ctx, ev);
            let new_hov = self.grid.hovered_index();
            if new_hov != prev_hov {
                self.last_hovered_tile = new_hov;
                let prev_rep = prev_hov.is_some_and(|i| {
                    dearrow_ui::original_title_if_replaced(&self.video_cards, self.grid.items(), i)
                        .is_some()
                });
                let new_rep = new_hov.is_some_and(|i| {
                    dearrow_ui::original_title_if_replaced(&self.video_cards, self.grid.items(), i)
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
                        self.open_video(ctx, card);
                    }
                    return true;
                }
                TileGridEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.grid.items(),
                        idx,
                    ) {
                        let orig_owned = orig.to_string();
                        dearrow_ui::show_original_toast(ctx, &orig_owned);
                    }
                    return true;
                }
                TileGridEvent::LoadMore => {
                    self.trigger_load_more(ctx);
                }
                TileGridEvent::None => {}
            }
            return grid_handled;
        }
        let _ = Point::default();
        false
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
                if !self.channel_cards.is_empty() {
                    ctx.request_redraw();
                }
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                if let Some(ready) = other.downcast_ref::<BrandingReady>() {
                    if self.show_grid() {
                        dearrow_ui::apply_to_grid(ctx, &mut self.grid, ready);
                    }
                    return;
                }
                let Some(ticket) = self.feed.pending() else {
                    return;
                };
                let Some(reply) = services::take_reply(&other, ticket) else {
                    return;
                };
                let was_first = *self.feed.status() == FeedStatus::LoadingFirst;
                match reply {
                    Ok(DataResult::Feed(page)) => {
                        if let Some(range) = self.feed.apply(ticket, page) {
                            let s = ctx.strings();
                            let new_items = &self.feed.items()[range];
                            let new_tiles = services::video_tiles(new_items, s.live_badge);
                            for item in new_items {
                                match item {
                                    Item::Video(v) => self.video_cards.push(v.clone()),
                                    Item::Channel(c)
                                        if self.channel_cards.len() < MAX_CHANNEL_CARDS
                                            && !c.channel.id.is_empty() =>
                                    {
                                        self.channel_cards.push(c.clone());
                                    }
                                    _ => {}
                                }
                            }
                            let has_more = self.feed.next_token().is_some();
                            if was_first {
                                self.grid.set_items(new_tiles, has_more);
                            } else {
                                self.grid.append_items(new_tiles, has_more);
                            }
                            self.last_dearrow_range = 0..0;
                            self.loading_ring.set_active(false);
                            self.more_ring.set_active(false);
                            self.sync_status_view(ctx);
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
                        }
                    }
                    Err(e) => {
                        platform::logging::warn(&format!("search failed: {}", e.detail));
                        if self.feed.fail(ticket, e.l10n_key) {
                            self.loading_ring.set_active(false);
                            self.more_ring.set_active(false);
                            self.grid.set_loading_more(false);
                            self.failed_more_text =
                                ctx.strings().error_text(e.l10n_key).to_string();
                            self.sync_status_view(ctx);
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let reduced = ctx.theme().reduced_motion;
        let mut anim = self.search.tick(ctx, dt_sec);
        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.more_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.show_grid() {
            let (grid_anim, ev) = self.grid.tick(ctx, dt_sec);
            match ev {
                TileGridEvent::LoadMore => self.trigger_load_more(ctx),
                TileGridEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.grid.items(),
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
        anim
    }

    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {
        self.grid.invalidate_device_resources();
    }
}
