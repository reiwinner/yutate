//! Главная страница (хаб) Yutate (задача 1.B3):
//! - крупная строка поиска с подсказками;
//! - секция «Недавно просмотренные» из локальной истории (`services::history`) с полоской прогресса;
//! - при пустой истории — секция-подсказка «Найдите что-нибудь»;
//! - в `on_enter` запускает фоновую проверку обновления видеодвижка (`services::maybe_update_engine`).

use metro_ui::widgets::{HorizontalTileGrid, StatusView, TileGridEvent};
use metro_ui::{
    AppMessage, CommandAction, InputEvent, Key, Modifiers, Page, PageContext, Rect, RenderContext,
    Size, TextAlign, TextStyle,
};
use yt_core::VideoCard;

use crate::pages::search_bar::{SearchBar, SearchBarAction};
use crate::pages::{page_left_margin, LiveSelftest, SearchPage, SelftestStep, VideoPage};
use crate::services::{self, EngineUpdateReply};

const RECENT_LIMIT: usize = 60;
const SELFTEST_TIMER_ID: u32 = 201;
const CMD_CLEAR_HISTORY: &str = "home:clear_history";

pub struct HomePage {
    title: String,
    section_heading: String,
    search: SearchBar,
    recent_cards: Vec<VideoCard>,
    grid: HorizontalTileGrid,
    empty_view: StatusView,
    size: Size,
    selftest: Option<LiveSelftest>,
    selftest_typed: bool,
    selftest_logged_suggest: bool,
    selftest_logged_video_history: bool,
    selftest_history_logged_tick: Option<u32>,
}

impl HomePage {
    pub fn new(s: &metro_ui::Strings, selftest: Option<LiveSelftest>) -> Self {
        Self {
            title: s.app_title.to_string(),
            section_heading: s.home_recent_heading.to_string(),
            search: SearchBar::new(s.search_placeholder, s.search_button),
            recent_cards: Vec::new(),
            grid: HorizontalTileGrid::new(),
            empty_view: StatusView::new(
                "⌕",
                s.home_empty_title,
                s.home_empty_message,
                Some(s.home_empty_action),
            ),
            size: Size::default(),
            selftest,
            selftest_typed: false,
            selftest_logged_suggest: false,
            selftest_logged_video_history: false,
            selftest_history_logged_tick: None,
        }
    }

    fn reload_history(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        let (cards, tiles) = {
            let hist = services::history();
            let recent = hist.recent(RECENT_LIMIT);
            let cards: Vec<VideoCard> = recent.iter().map(|e| e.to_card()).collect();
            let tiles = recent
                .iter()
                .map(|e| services::history_tile(e, s.live_badge))
                .collect();
            (cards, tiles)
        };
        self.recent_cards = cards;
        self.grid.set_items(tiles, false);
        if self.recent_cards.is_empty() {
            self.grid.hide(ctx);
        }
        ctx.request_redraw();
    }

    fn open_search(&self, ctx: &mut PageContext<'_>, query: String) {
        let s = ctx.strings();
        ctx.navigate(Box::new(SearchPage::new(s, query, self.selftest.clone())));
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
        self.section_heading = s.home_recent_heading.to_string();
        self.search
            .set_labels(s.search_placeholder, s.search_button);
        self.empty_view = StatusView::new(
            "⌕",
            s.home_empty_title,
            s.home_empty_message,
            Some(s.home_empty_action),
        );

        // Раз в сутки проверяем обновление yt-dlp в фоне (в режиме самотеста не мешаем сети).
        if self.selftest.is_none() {
            services::maybe_update_engine(ctx, false);
        }

        self.reload_history(ctx);

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.search.on_leave(ctx);
        self.grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;
        let search_w = (size.width - left - right_pad).clamp(320.0, 760.0);
        self.search.layout(left, 10.0, search_w, 48.0);

        let body_top = 114.0;
        let body_h = (size.height - body_top - 12.0).max(220.0);
        if self.recent_cards.is_empty() {
            self.grid.hide(ctx);
            self.empty_view.set_bounds(Rect::new(
                0.0,
                82.0,
                size.width,
                (size.height - 96.0).max(200.0),
            ));
        } else {
            self.grid.set_horizontal_padding(left, 120.0);
            self.grid
                .layout(ctx, Rect::new(0.0, body_top, size.width, body_h));
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);

        self.search.render_bar(ctx);

        if self.recent_cards.is_empty() {
            self.empty_view.render(ctx);
        } else {
            let heading = format!("{} ({})", self.section_heading, self.recent_cards.len());
            ctx.draw_text(
                &heading,
                Rect::new(left, 72.0, (self.size.width - left - 48.0).max(200.0), 34.0),
                TextStyle::SectionTitle,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
        }

        // Подсказки рисуются последними — поверх секции и retained-сетки плиток.
        self.search.render_dropdown(ctx);
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let (handled, action) = self.search.on_input(ctx, ev);
        if let SearchBarAction::Submit(q) = action {
            self.open_search(ctx, q);
            return true;
        }
        if handled {
            return true;
        }

        if self.recent_cards.is_empty() {
            let (dirty, clicked) = self.empty_view.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                self.search.focus(ctx);
                return true;
            }
            return false;
        }

        let (grid_handled, grid_ev) = self.grid.on_input(ctx, ev);
        if let TileGridEvent::Clicked(idx) = grid_ev {
            if let Some(card) = self.recent_cards.get(idx).cloned() {
                let s = ctx.strings();
                ctx.navigate(Box::new(VideoPage::new(s, card, self.selftest.clone())));
            }
            return true;
        }
        grid_handled
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        if self.search.on_message(ctx, &msg) {
            return;
        }
        match msg {
            AppMessage::ImageReady(key) => {
                if !self.recent_cards.is_empty() {
                    self.grid.on_image_ready(key, ctx);
                }
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            AppMessage::Custom(_) => {
                if let Some(upd) = msg.downcast_ref::<EngineUpdateReply>() {
                    if let Ok(updater::UpdateOutcome::Updated { to, .. }) = &upd.result {
                        let prefix = ctx.strings().engine_updated_prefix;
                        ctx.show_toast(format!("{prefix} {to}"));
                    }
                }
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let caret = self.search.tick(ctx, dt_sec);
        if self.recent_cards.is_empty() {
            return caret;
        }
        let (grid_anim, _) = self.grid.tick(ctx, dt_sec);
        caret || grid_anim
    }

    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {
        self.grid.invalidate_device_resources();
    }

    fn command_bar_actions(&self, ctx: &PageContext<'_>) -> Vec<CommandAction> {
        if self.recent_cards.is_empty() {
            Vec::new()
        } else {
            vec![CommandAction::new(
                CMD_CLEAR_HISTORY,
                "⌫",
                ctx.strings().home_clear_history,
            )]
        }
    }

    fn on_command(&mut self, ctx: &mut PageContext<'_>, action_id: &str) -> bool {
        if action_id == CMD_CLEAR_HISTORY {
            services::history().clear();
            services::save_history_async(ctx);
            self.reload_history(ctx);
            let msg = ctx.strings().home_history_cleared.to_string();
            ctx.show_toast(msg);
            let sz = self.size;
            self.layout(ctx, sz);
            return true;
        }
        false
    }
}
