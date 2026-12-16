//! Страница плейлиста (задача 1.B3):
//! - шапка с названием плейлиста, автором (кнопка перехода на канал) и числом видео;
//! - вертикальный список видео (`VerticalList<VideoTileData>` + `draw_compact_video_row`);
//! - состояние ленты `FeedState<Item>` с подгрузкой (`DataRequest::More`) и понятными ошибками.

use metro_ui::widgets::{
    draw_compact_video_row, Button, ButtonStyle, ListEvent, ProgressRing, StatusView, VerticalList,
    VideoTileData,
};
use metro_ui::{
    AppMessage, InputEvent, Page, PageContext, Rect, RenderContext, Size, TextAlign, TextStyle,
};
use yt_core::feed::{FeedState, FeedStatus};
use yt_core::{Item, VideoCard};

use crate::pages::dearrow_ui;
use crate::pages::{page_left_margin, ChannelPage, LiveSelftest, SelftestStep, VideoPage};
use crate::services::{self, BrandingReady, DataRequest, DataResult};

const SELFTEST_TIMER_ID: u32 = 204;

pub struct PlaylistPage {
    playlist_id: String,
    title: String,
    channel_id: String,
    channel_name: String,
    video_count_text: String,
    loading_label: String,
    loading_more_label: String,
    failed_more_text: String,

    channel_btn: Button,
    retry_more_btn: Button,
    loading_ring: ProgressRing,
    more_ring: ProgressRing,
    status_view: StatusView,

    feed: FeedState<Item>,
    video_cards: Vec<VideoCard>,
    list: VerticalList<VideoTileData>,
    size: Size,
    str_dearrow_orig_prefix: String,
    last_dearrow_range: std::ops::Range<usize>,
    selftest: Option<LiveSelftest>,
    selftest_logged: bool,
}

impl PlaylistPage {
    pub fn new(
        s: &metro_ui::Strings,
        playlist_id: String,
        title: String,
        channel_name: String,
        channel_id: String,
        selftest: Option<LiveSelftest>,
    ) -> Self {
        let display_title = if title.is_empty() {
            s.playlist_title_fallback.to_string()
        } else {
            title
        };
        let btn_label = if channel_name.is_empty() {
            s.channel_open_button.to_string()
        } else {
            format!("{channel_name} ›")
        };
        Self {
            playlist_id,
            title: display_title,
            channel_id,
            channel_name,
            video_count_text: String::new(),
            loading_label: s.loading_label.to_string(),
            loading_more_label: s.loading_more_label.to_string(),
            failed_more_text: String::new(),
            channel_btn: Button::new(btn_label, ButtonStyle::Standard),
            retry_more_btn: Button::new(s.retry_button, ButtonStyle::Standard),
            loading_ring: ProgressRing::new(false),
            more_ring: ProgressRing::new(false),
            status_view: StatusView::new("∅", s.search_empty_title, s.playlist_empty_message, None),
            feed: FeedState::default(),
            video_cards: Vec::new(),
            list: VerticalList::new(88.0, 10.0),
            size: Size::default(),
            str_dearrow_orig_prefix: s.dearrow_original_prefix.to_string(),
            last_dearrow_range: 0..0,
            selftest,
            selftest_logged: false,
        }
    }

    fn start_load(&mut self, ctx: &mut PageContext<'_>) {
        self.video_cards.clear();
        self.list.set_items(Vec::new(), false);
        self.last_dearrow_range = 0..0;
        let ticket = services::request(ctx, DataRequest::Playlist(self.playlist_id.clone()));
        self.feed.start(ticket);
        self.loading_ring.set_active(true);
        self.more_ring.set_active(false);
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn maybe_request_visible_dearrow(&mut self, ctx: &PageContext<'_>) {
        if self.list.is_empty() {
            return;
        }
        let range = self.list.visible_index_range();
        if range != self.last_dearrow_range && !range.is_empty() {
            self.last_dearrow_range = range;
            dearrow_ui::request_visible_list(ctx, &self.list);
        }
    }

    fn trigger_load_more(&mut self, ctx: &mut PageContext<'_>) {
        let Some(token) = self.feed.next_token().map(str::to_owned) else {
            self.list.set_loading_more(false);
            return;
        };
        let ticket = services::request(ctx, DataRequest::More(token));
        if self.feed.start_more(ticket) {
            self.more_ring.set_active(true);
            ctx.set_animating(true);
            ctx.request_redraw();
        } else {
            self.list.set_loading_more(false);
        }
    }

    fn sync_status_view(&mut self, ctx: &PageContext<'_>) {
        let s = ctx.strings();
        match self.feed.status() {
            FeedStatus::Empty => {
                self.status_view =
                    StatusView::new("∅", s.search_empty_title, s.playlist_empty_message, None);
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
        let top = 66.0;
        let h = (self.size.height - top - 16.0).max(180.0);
        self.status_view
            .set_bounds(Rect::new(0.0, top, self.size.width, h));
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        if step == SelftestStep::PlaylistView {
            let done = matches!(
                self.feed.status(),
                FeedStatus::Ready
                    | FeedStatus::End
                    | FeedStatus::Empty
                    | FeedStatus::FailedFirst(_)
            );
            if done && ticks >= 6 && !self.selftest_logged {
                self.selftest_logged = true;
                let count = self.video_cards.len();
                st.record_playlist(count);
                platform::logging::info(&format!(
                    "selftest_stage=playlist title=\"{}\" items={count}",
                    self.title
                ));
            }
            if (self.selftest_logged && ticks >= 13) || ticks >= 36 {
                st.set_step(SelftestStep::BackToChannel);
                ctx.go_back();
            }
        }
    }
}

impl Page for PlaylistPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.loading_label = s.loading_label.to_string();
        self.loading_more_label = s.loading_more_label.to_string();
        self.str_dearrow_orig_prefix = s.dearrow_original_prefix.to_string();
        self.retry_more_btn.set_label(s.retry_button);

        if *self.feed.status() == FeedStatus::Idle {
            self.start_load(ctx);
        } else {
            self.sync_status_view(ctx);
            if !self.video_cards.is_empty() {
                self.last_dearrow_range = 0..0;
                let _ = dearrow_ui::sync_list_titles(ctx, &self.video_cards, &mut self.list);
            }
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {}

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;

        if !self.channel_id.is_empty() && !self.channel_name.is_empty() {
            let bw = (self.channel_name.chars().count() as f32 * 9.0 + 48.0).clamp(160.0, 320.0);
            self.channel_btn.set_rect(Rect::new(left, 6.0, bw, 40.0));
        } else {
            self.channel_btn.set_rect(Rect::default());
        }

        self.more_ring
            .set_rect(Rect::new(size.width - right_pad - 28.0, 12.0, 28.0, 28.0));
        self.retry_more_btn
            .set_rect(Rect::new(size.width - right_pad - 136.0, 8.0, 136.0, 36.0));

        let top = 62.0;
        let body_h = (size.height - top - 16.0).max(200.0);
        let list_w = (size.width - left - right_pad).clamp(320.0, 880.0);
        self.list.set_bounds(Rect::new(left, top, list_w, body_h));
        self.maybe_request_visible_dearrow(ctx);

        let cx = size.width * 0.5;
        let cy = top + body_h * 0.45;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0));
        self.status_view
            .set_bounds(Rect::new(0.0, top, size.width, body_h));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);

        let mut meta_x = left;
        if !self.channel_btn.rect.is_empty() {
            self.channel_btn.render(ctx);
            meta_x = self.channel_btn.rect.right() + 18.0;
        }
        let count_text = if !self.video_count_text.is_empty() {
            self.video_count_text.clone()
        } else if !self.video_cards.is_empty() {
            format!("{}", self.video_cards.len())
        } else {
            String::new()
        };
        if !count_text.is_empty() {
            ctx.draw_text(
                &count_text,
                Rect::new(meta_x, 14.0, 260.0, 26.0),
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Leading,
                false,
            );
        }

        match self.feed.status() {
            FeedStatus::LoadingMore => {
                self.more_ring.render(ctx);
                ctx.draw_text(
                    &self.loading_more_label,
                    Rect::new(self.more_ring.rect.x - 160.0, 14.0, 150.0, 24.0),
                    TextStyle::Small,
                    theme.text_secondary,
                    TextAlign::Trailing,
                    false,
                );
            }
            FeedStatus::FailedMore(_) => {
                let msg_w = (self.retry_more_btn.rect.x - meta_x - 140.0).max(120.0);
                ctx.draw_text(
                    &self.failed_more_text,
                    Rect::new(self.retry_more_btn.rect.x - msg_w - 12.0, 14.0, msg_w, 24.0),
                    TextStyle::Small,
                    theme.danger,
                    TextAlign::Trailing,
                    false,
                );
                self.retry_more_btn.render(ctx);
            }
            _ => {}
        }

        match self.feed.status() {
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
                self.list.render(ctx, |rctx, _idx, item, rect, hov, prs| {
                    draw_compact_video_row(rctx, rect, item, hov, prs);
                });
                if let Some(idx) = self.list.hovered_index() {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.list.items(),
                        idx,
                    ) {
                        if let Some(r) = self.list.row_rect(idx) {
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
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        if !self.channel_btn.rect.is_empty() {
            let (dirty, clicked) = self.channel_btn.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                let s = ctx.strings();
                ctx.navigate(Box::new(ChannelPage::new(
                    s,
                    self.channel_id.clone(),
                    self.channel_name.clone(),
                    self.selftest.clone(),
                )));
                return true;
            }
        }

        match self.feed.status() {
            FeedStatus::FailedFirst(_) => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    self.start_load(ctx);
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

        if !self.list.is_empty() {
            let (dirty, list_ev) = self.list.on_input(ev);
            if dirty {
                self.maybe_request_visible_dearrow(ctx);
                ctx.request_redraw();
                if self.list.is_moving() {
                    ctx.set_animating(true);
                }
            }
            match list_ev {
                ListEvent::Clicked(idx) => {
                    if let Some(card) = self.video_cards.get(idx).cloned() {
                        let s = ctx.strings();
                        ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
                    }
                    return true;
                }
                ListEvent::LongPressed(idx) => {
                    if let Some(orig) = dearrow_ui::original_title_if_replaced(
                        &self.video_cards,
                        self.list.items(),
                        idx,
                    ) {
                        let orig_owned = orig.to_string();
                        dearrow_ui::show_original_toast(ctx, &orig_owned);
                    }
                    return true;
                }
                ListEvent::LoadMore => {
                    self.trigger_load_more(ctx);
                }
                ListEvent::None => {}
            }
            return dirty;
        }

        false
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(_) => {
                ctx.request_redraw();
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                if let Some(ready) = other.downcast_ref::<BrandingReady>() {
                    if dearrow_ui::apply_to_list(&mut self.list, ready) {
                        ctx.request_redraw();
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
                    Ok(DataResult::Playlist(pl)) => {
                        if !pl.title.is_empty() {
                            self.title = pl.title;
                        }
                        if !pl.channel.id.is_empty() {
                            self.channel_id = pl.channel.id;
                        }
                        if !pl.channel.name.is_empty() {
                            self.channel_name = pl.channel.name;
                            self.channel_btn
                                .set_label(format!("{} ›", self.channel_name));
                        }
                        if !pl.video_count_text.is_empty() {
                            self.video_count_text = pl.video_count_text;
                        }
                        if let Some(range) = self.feed.apply(ticket, pl.items) {
                            let s = ctx.strings();
                            let slice = &self.feed.items()[range];
                            let tiles = services::video_tiles(slice, s.live_badge);
                            for item in slice {
                                if let Item::Video(v) = item {
                                    self.video_cards.push(v.clone());
                                }
                            }
                            let has_more = self.feed.next_token().is_some();
                            self.list.set_items(tiles, has_more);
                            self.last_dearrow_range = 0..0;
                        }
                        self.loading_ring.set_active(false);
                        self.more_ring.set_active(false);
                        self.sync_status_view(ctx);
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                    Ok(DataResult::Feed(page)) => {
                        if let Some(range) = self.feed.apply(ticket, page) {
                            let s = ctx.strings();
                            let slice = &self.feed.items()[range];
                            let tiles = services::video_tiles(slice, s.live_badge);
                            for item in slice {
                                if let Item::Video(v) = item {
                                    self.video_cards.push(v.clone());
                                }
                            }
                            let has_more = self.feed.next_token().is_some();
                            if was_first {
                                self.list.set_items(tiles, has_more);
                            } else {
                                self.list.append_items(tiles, has_more);
                            }
                            self.last_dearrow_range = 0..0;
                        }
                        self.loading_ring.set_active(false);
                        self.more_ring.set_active(false);
                        self.sync_status_view(ctx);
                        let sz = self.size;
                        self.layout(ctx, sz);
                        ctx.request_redraw();
                    }
                    Err(e) => {
                        platform::logging::warn(&format!("playlist failed: {}", e.detail));
                        if self.feed.fail(ticket, e.l10n_key) {
                            self.loading_ring.set_active(false);
                            self.more_ring.set_active(false);
                            self.list.set_loading_more(false);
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
        let mut anim = false;
        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.more_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        let (list_anim, ev) = self.list.tick(dt_sec);
        if list_anim {
            self.maybe_request_visible_dearrow(ctx);
            ctx.request_redraw();
            anim = true;
        }
        match ev {
            ListEvent::LoadMore => self.trigger_load_more(ctx),
            ListEvent::LongPressed(idx) => {
                if let Some(orig) = dearrow_ui::original_title_if_replaced(
                    &self.video_cards,
                    self.list.items(),
                    idx,
                ) {
                    let orig_owned = orig.to_string();
                    dearrow_ui::show_original_toast(ctx, &orig_owned);
                }
            }
            ListEvent::Clicked(_) | ListEvent::None => {}
        }
        anim
    }
}
