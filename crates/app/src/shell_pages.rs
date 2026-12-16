//! Стартовая главная-заглушка и тестовые страницы оболочки (задача 1.B1):
//! - `HomeStubPage`: поле поиска + кнопки переходов + виртуализированная горизонтальная сетка из 200 плиток
//!   с реальными миниатюрами YouTube (`ImageCache`) и подгрузкой следующей порции у края;
//! - `DemoDetailPage`: вторая страница для проверки навигации вперёд/назад (`←`, Esc, Alt+←, XBUTTON1),
//!   вертикального списка (`VerticalList`) и индикатора загрузки (`ProgressRing`);
//! - `DemoErrorPage`: экран ошибки/пустого состояния (`StatusView`) с одной главной кнопкой.
//!
//! Без `unsafe`: использует только публичный контракт `metro-ui` (`Page`, `PageContext`, `RenderContext`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use metro_ui::widgets::{
    draw_compact_video_row, Button, ButtonStyle, HorizontalTileGrid, ListEvent, ProgressRing,
    StatusView, TextInput, TextInputAction, TileGridEvent, VerticalList, VideoTileData,
};
use metro_ui::{
    AppMessage, InputEvent, Key, Page, PageContext, Rect, RenderContext, Size, TextAlign, TextStyle,
};

use crate::hub_demo::build_demo_video_tiles;

const INITIAL_DEMO_TILES: usize = 200;
const LOAD_MORE_BATCH: usize = 40;
const MAX_DEMO_TILES: usize = 400;
const SELFTEST_TIMER_ID: u32 = 77;
const DETAIL_BACK_TIMER_ID: u32 = 78;

/// Параметры запуска стартовой страницы-заглушки.
#[derive(Debug, Clone, Default)]
pub struct HomeStubOptions {
    pub bench_scroll: bool,
    pub shell_selftest: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfTestStage {
    Disabled,
    WaitInitial,
    InputAndReport,
    NavToDetail,
    SweepGrid,
    Done,
}

struct LoadMoreResult {
    tiles: Vec<VideoTileData>,
    has_more: bool,
}

/// Главная страница-заглушка (1.B1): поле поиска + виртуализированная сетка из 200 плиток.
pub struct HomeStubPage {
    title: String,
    subtitle: String,
    section_heading: String,
    search_input: TextInput,
    search_btn: Button,
    open_list_btn: Button,
    open_error_btn: Button,
    grid: HorizontalTileGrid,
    size: Size,
    bench_scroll: bool,
    selftest_stage: SelfTestStage,
    selftest_ticks: u32,
    selftest_report_ok: Arc<AtomicBool>,
    selftest_returned_from_detail: Arc<AtomicBool>,
    selftest_logged_done: bool,
}

impl HomeStubPage {
    pub fn new(s: &metro_ui::Strings, opts: HomeStubOptions) -> Self {
        let mut grid = HorizontalTileGrid::new();
        grid.set_items(build_demo_video_tiles(s, 0, INITIAL_DEMO_TILES), true);
        if opts.bench_scroll {
            grid.set_auto_sweep(true);
        }

        let selftest_stage = if opts.shell_selftest {
            SelfTestStage::WaitInitial
        } else {
            SelfTestStage::Disabled
        };

        Self {
            title: s.stub_home_title.to_string(),
            subtitle: s.stub_home_subtitle.to_string(),
            section_heading: s.stub_section_demo_grid.to_string(),
            search_input: TextInput::new(s.search_placeholder),
            search_btn: Button::new(s.search_button, ButtonStyle::Accent),
            open_list_btn: Button::new(s.stub_open_list_button, ButtonStyle::Standard),
            open_error_btn: Button::new(s.stub_open_error_button, ButtonStyle::Standard),
            grid,
            size: Size::default(),
            bench_scroll: opts.bench_scroll,
            selftest_stage,
            selftest_ticks: 0,
            selftest_report_ok: Arc::new(AtomicBool::new(false)),
            selftest_returned_from_detail: Arc::new(AtomicBool::new(false)),
            selftest_logged_done: false,
        }
    }

    fn open_detail(
        &self,
        ctx: &mut PageContext<'_>,
        heading: String,
        query_or_video: String,
        auto_back_ms: Option<u32>,
    ) {
        let s = ctx.strings();
        let flag = Arc::clone(&self.selftest_returned_from_detail);
        ctx.navigate(Box::new(DemoDetailPage::new(
            s,
            heading,
            query_or_video,
            auto_back_ms,
            Some(flag),
        )));
    }

    fn open_search_detail(&self, ctx: &mut PageContext<'_>, auto_back_ms: Option<u32>) {
        let s = ctx.strings();
        let q = self.search_input.text().trim();
        let shown = if q.is_empty() {
            s.stub_search_results_title.to_string()
        } else {
            q.to_string()
        };
        let heading = format!("{}: {shown}", s.stub_search_results_title);
        self.open_detail(ctx, heading, shown, auto_back_ms);
    }

    fn trigger_load_more(&self, ctx: &mut PageContext<'_>) {
        let current_len = self.grid.len();
        if current_len >= MAX_DEMO_TILES {
            return;
        }
        let s = ctx.strings();
        let batch = LOAD_MORE_BATCH.min(MAX_DEMO_TILES - current_len);
        let has_more = current_len + batch < MAX_DEMO_TILES;
        ctx.spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let tiles = build_demo_video_tiles(s, current_len, batch);
            AppMessage::custom(LoadMoreResult { tiles, has_more })
        });
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        self.selftest_ticks += 1;
        match self.selftest_stage {
            SelfTestStage::Disabled | SelfTestStage::Done => {}
            SelfTestStage::WaitInitial => {
                // Ждём ~1.25 с, пока первые миниатюры и окно стабилизируются.
                if self.selftest_ticks >= 5 {
                    self.selftest_stage = SelfTestStage::InputAndReport;
                    self.search_input.set_focused(true, ctx);
                    let _ = self
                        .search_input
                        .on_input(ctx, &InputEvent::TextInput("Космос 720p".to_string()));
                    let entered = self.search_input.text().to_string();
                    platform::logging::info(&format!("selftest_input=ok text=\"{entered}\""));
                    ctx.trigger_developer_report();
                }
            }
            SelfTestStage::InputAndReport => {
                // Через 0.75 с переходим на вторую страницу (проверка навигации вперёд/назад).
                if self.selftest_ticks >= 8 {
                    self.selftest_stage = SelfTestStage::NavToDetail;
                    self.open_search_detail(ctx, Some(2200));
                }
            }
            SelfTestStage::NavToDetail => {
                if self.selftest_returned_from_detail.load(Ordering::Acquire) {
                    platform::logging::info("selftest_nav_forward_back=ok depth_peak=2");
                    self.selftest_stage = SelfTestStage::SweepGrid;
                    self.selftest_ticks = 0;
                    self.grid.set_auto_sweep(true);
                    ctx.set_animating(true);
                }
            }
            SelfTestStage::SweepGrid => {
                // Крутим 200 плиток ~7 секунд, фиксируем метрики и завершаем самотест.
                if self.selftest_ticks >= 28 && !self.selftest_logged_done {
                    self.selftest_logged_done = true;
                    let report_ok = self.selftest_report_ok.load(Ordering::Acquire);
                    platform::logging::info(&format!(
                        "selftest_grid tiles={} resident_chunks={} scroll_x={:.1} thumbs_painted={} report_ok={}",
                        self.grid.len(),
                        self.grid.resident_chunk_count(),
                        self.grid.scroll_offset(),
                        self.grid.thumbnails_painted(),
                        report_ok
                    ));
                    if report_ok
                        && self.grid.len() >= INITIAL_DEMO_TILES
                        && self.grid.scroll_offset() > 200.0
                    {
                        platform::logging::info("selftest_status=PASS");
                    } else {
                        platform::logging::warn("selftest_status=PARTIAL");
                    }
                    self.selftest_stage = SelfTestStage::Done;
                }
            }
        }
    }
}

impl Page for HomeStubPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.title = s.stub_home_title.to_string();
        self.subtitle = s.stub_home_subtitle.to_string();
        self.section_heading = s.stub_section_demo_grid.to_string();
        self.search_input.set_placeholder(s.search_placeholder);
        self.search_btn.set_label(s.search_button);
        self.open_list_btn.set_label(s.stub_open_list_button);
        self.open_error_btn.set_label(s.stub_open_error_button);

        if self.selftest_stage != SelfTestStage::Disabled
            && self.selftest_stage != SelfTestStage::Done
        {
            ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
        }
        if self.bench_scroll || self.grid.is_auto_sweep() {
            ctx.set_animating(true);
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {
        self.grid.detach();
    }

    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = 120.0f32.min((size.width * 0.08).max(24.0));
        let right_pad = 40.0;
        let avail_w = (size.width - left - right_pad).max(320.0);

        // Строка поиска + кнопки навигации.
        let bar_y = 6.0;
        let row_h = 44.0;
        let search_btn_w = 112.0;
        let list_btn_w = 178.0;
        let err_btn_w = 148.0;
        let gap = 12.0;
        let input_w =
            (avail_w - search_btn_w - list_btn_w - err_btn_w - gap * 3.0).clamp(220.0, 560.0);

        self.search_input
            .set_rect(Rect::new(left, bar_y, input_w, row_h));
        let mut x = left + input_w + gap;
        self.search_btn
            .set_rect(Rect::new(x, bar_y, search_btn_w, row_h));
        x += search_btn_w + gap;
        self.open_list_btn
            .set_rect(Rect::new(x, bar_y, list_btn_w, row_h));
        x += list_btn_w + gap;
        if x + err_btn_w <= size.width - 16.0 {
            self.open_error_btn
                .set_rect(Rect::new(x, bar_y, err_btn_w, row_h));
        } else {
            self.open_error_btn.set_rect(Rect::default());
        }

        // Виртуализированная сетка плиток занимает всю оставшуюся область окна.
        let grid_top = 104.0;
        let grid_h = (size.height - grid_top - 12.0).max(240.0);
        self.grid.set_horizontal_padding(left, 120.0);
        self.grid
            .layout(ctx, Rect::new(0.0, grid_top, size.width, grid_h));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = 120.0f32.min((self.size.width * 0.08).max(24.0));

        self.search_input.render(ctx);
        self.search_btn.render(ctx);
        self.open_list_btn.render(ctx);
        if !self.open_error_btn.rect.is_empty() {
            self.open_error_btn.render(ctx);
        }

        let heading_with_count = format!("{} ({})", self.section_heading, self.grid.len());
        ctx.draw_text(
            &heading_with_count,
            Rect::new(left, 62.0, (self.size.width - left - 40.0).max(200.0), 34.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        // 1. Поле поиска.
        let (inp_handled, action) = self.search_input.on_input(ctx, ev);
        match action {
            TextInputAction::Submitted => {
                self.open_search_detail(ctx, None);
                return true;
            }
            TextInputAction::Changed => {
                ctx.request_redraw();
            }
            TextInputAction::None => {}
        }
        if inp_handled {
            return true;
        }

        // Горячие клавиши поиска: Ctrl+F или '/' (docs/DESIGN.md).
        if let InputEvent::KeyDown { key, modifiers, .. } = ev {
            if (*key == Key::AlphaNum('F') && modifiers.ctrl)
                || (*key == Key::Slash && !modifiers.ctrl && !modifiers.alt)
            {
                self.search_input.set_focused(true, ctx);
                return true;
            }
        }

        // 2. Кнопки верхней панели.
        let (d1, c_search) = self.search_btn.on_input(ev);
        let (d2, c_list) = self.open_list_btn.on_input(ev);
        let (d3, c_err) = self.open_error_btn.on_input(ev);
        if d1 || d2 || d3 {
            ctx.request_redraw();
        }
        if c_search {
            self.open_search_detail(ctx, None);
            return true;
        }
        if c_list {
            let s = ctx.strings();
            self.open_detail(
                ctx,
                s.stub_open_list_button.to_string(),
                s.stub_home_subtitle.to_string(),
                None,
            );
            return true;
        }
        if c_err {
            let s = ctx.strings();
            ctx.navigate(Box::new(DemoErrorPage::new(s)));
            return true;
        }

        // 3. Горизонтальная сетка 200 плиток.
        let (grid_handled, grid_ev) = self.grid.on_input(ctx, ev);
        match grid_ev {
            TileGridEvent::Clicked(idx) => {
                if let Some(tile) = self.grid.items().get(idx) {
                    let s = ctx.strings();
                    let heading = format!("{}: {}", s.stub_detail_title_prefix, tile.title);
                    let desc = format!("{} · {}", tile.channel, tile.meta_line);
                    self.open_detail(ctx, heading, desc, None);
                }
                return true;
            }
            TileGridEvent::LoadMore => {
                self.trigger_load_more(ctx);
            }
            TileGridEvent::LongPressed(_) | TileGridEvent::None => {}
        }
        grid_handled
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(key) => {
                self.grid.on_image_ready(key, ctx);
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            AppMessage::DeveloperReportReady(Ok(path)) => {
                if let Ok(meta) = std::fs::metadata(&path) {
                    if meta.len() > 100 {
                        self.selftest_report_ok.store(true, Ordering::Release);
                        platform::logging::info(&format!(
                            "selftest_report=ok path=\"{}\" bytes={}",
                            path.display(),
                            meta.len()
                        ));
                    }
                }
            }
            AppMessage::Custom(_) => {
                if let Ok(more) = msg.downcast::<LoadMoreResult>() {
                    self.grid.append_items(more.tiles, more.has_more);
                    self.grid.sync_visuals(ctx);
                    let notice = ctx.strings().stub_loaded_more_notice.to_string();
                    ctx.show_toast(notice);
                    ctx.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        if self.search_input.tick(dt_sec) {
            ctx.request_redraw();
        }
        let (grid_anim, ev) = self.grid.tick(ctx, dt_sec);
        if ev == TileGridEvent::LoadMore {
            self.trigger_load_more(ctx);
        }
        grid_anim
    }

    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {
        self.grid.invalidate_device_resources();
    }
}

/// Вторая тестовая страница: демонстрирует стек навигации (кнопка «←» Назад), `VerticalList`, `ProgressRing` и `Button`.
pub struct DemoDetailPage {
    heading: String,
    subtitle: String,
    hint: String,
    list_heading: String,
    loading_label: String,
    back_btn: Button,
    error_btn: Button,
    ring: ProgressRing,
    list: VerticalList<VideoTileData>,
    size: Size,
    auto_back_ms: Option<u32>,
    returned_flag: Option<Arc<AtomicBool>>,
}

impl DemoDetailPage {
    pub fn new(
        s: &metro_ui::Strings,
        heading: String,
        subtitle: String,
        auto_back_ms: Option<u32>,
        returned_flag: Option<Arc<AtomicBool>>,
    ) -> Self {
        let mut list = VerticalList::new(84.0, 10.0);
        list.set_items(build_demo_video_tiles(s, 0, 40), false);
        Self {
            heading,
            subtitle,
            hint: s.stub_detail_hint.to_string(),
            list_heading: s.stub_list_heading.to_string(),
            loading_label: s.loading_label.to_string(),
            back_btn: Button::new(s.nav_back, ButtonStyle::Accent),
            error_btn: Button::new(s.stub_open_error_button, ButtonStyle::Standard),
            ring: ProgressRing::new(true),
            list,
            size: Size::default(),
            auto_back_ms,
            returned_flag,
        }
    }
}

impl Page for DemoDetailPage {
    fn title(&self) -> String {
        self.heading.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        if let Some(ms) = self.auto_back_ms {
            ctx.schedule_timer(DETAIL_BACK_TIMER_ID, ms);
        }
        ctx.set_animating(true);
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {
        if let Some(flag) = &self.returned_flag {
            flag.store(true, Ordering::Release);
        }
    }

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = 120.0f32.min((size.width * 0.08).max(24.0));
        let col_gap = 40.0;
        let usable_w = (size.width - left - 48.0).max(400.0);
        let left_col_w = (usable_w * 0.46).clamp(280.0, 560.0);
        let right_col_x = left + left_col_w + col_gap;
        let right_col_w = (size.width - right_col_x - 40.0).max(240.0);

        self.ring.set_rect(Rect::new(left, 136.0, 48.0, 48.0));
        self.back_btn.set_rect(Rect::new(left, 216.0, 170.0, 44.0));
        self.error_btn
            .set_rect(Rect::new(left + 186.0, 216.0, 170.0, 44.0));

        self.list.set_bounds(Rect::new(
            right_col_x,
            46.0,
            right_col_w,
            (size.height - 64.0).max(160.0),
        ));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = 120.0f32.min((self.size.width * 0.08).max(24.0));
        let left_w = ((self.size.width - left - 48.0) * 0.46).clamp(280.0, 560.0);

        ctx.fill_rect(Rect::new(left, 12.0, left_w, 102.0), theme.card);
        ctx.fill_rect(Rect::new(left, 12.0, 4.0, 102.0), theme.accent);
        ctx.draw_text(
            &self.subtitle,
            Rect::new(left + 16.0, 24.0, left_w - 32.0, 44.0),
            TextStyle::Subheading,
            theme.text_primary,
            TextAlign::Leading,
            true,
        );
        ctx.draw_text(
            &self.hint,
            Rect::new(left + 16.0, 72.0, left_w - 32.0, 34.0),
            TextStyle::Small,
            theme.text_secondary,
            TextAlign::Leading,
            true,
        );

        self.ring.render(ctx);
        ctx.draw_text(
            &self.loading_label,
            Rect::new(left + 64.0, 148.0, 220.0, 26.0),
            TextStyle::Body,
            theme.text_secondary,
            TextAlign::Leading,
            false,
        );

        self.back_btn.render(ctx);
        self.error_btn.render(ctx);

        // Правая колонка — вертикальный список видео.
        let list_bounds = self.list.bounds();
        ctx.draw_text(
            &self.list_heading,
            Rect::new(list_bounds.x, 10.0, list_bounds.width, 30.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        self.list.render(ctx, |rctx, _idx, item, rect, hov, prs| {
            draw_compact_video_row(rctx, rect, item, hov, prs);
        });
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let (d1, c_back) = self.back_btn.on_input(ev);
        let (d2, c_err) = self.error_btn.on_input(ev);
        if d1 || d2 {
            ctx.request_redraw();
        }
        if c_back {
            ctx.go_back();
            return true;
        }
        if c_err {
            let s = ctx.strings();
            ctx.navigate(Box::new(DemoErrorPage::new(s)));
            return true;
        }

        let (list_dirty, list_ev) = self.list.on_input(ev);
        if list_dirty {
            ctx.request_redraw();
            if self.list.is_moving() {
                ctx.set_animating(true);
            }
        }
        if let ListEvent::Clicked(idx) = list_ev {
            if let Some(item) = self.list.items().get(idx) {
                ctx.show_toast(item.title.clone());
            }
            return true;
        }
        false
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(_) => {
                ctx.request_redraw();
            }
            AppMessage::Timer(DETAIL_BACK_TIMER_ID) => {
                ctx.cancel_timer(DETAIL_BACK_TIMER_ID);
                ctx.go_back();
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let reduced = ctx.theme().reduced_motion;
        let ring_anim = self.ring.tick(dt_sec, reduced);
        let (list_anim, _) = self.list.tick(dt_sec);
        if ring_anim || list_anim {
            ctx.request_redraw();
        }
        ring_anim || list_anim
    }
}

/// Тестовая страница ошибки/пустого состояния с одной кнопкой (`StatusView`).
pub struct DemoErrorPage {
    title: String,
    view: StatusView,
}

impl DemoErrorPage {
    pub fn new(s: &metro_ui::Strings) -> Self {
        Self {
            title: s.stub_open_error_button.to_string(),
            view: StatusView::new(
                "!",
                s.stub_error_title,
                s.stub_error_message,
                Some(s.stub_error_button),
            ),
        }
    }
}

impl Page for DemoErrorPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, _ctx: &mut PageContext<'_>) {}
    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {}

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.view.layout_in_size(size);
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        self.view.render(ctx);
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let (dirty, clicked) = self.view.on_input(ev);
        if dirty {
            ctx.request_redraw();
        }
        if clicked {
            ctx.go_back();
            return true;
        }
        false
    }

    fn on_message(&mut self, _ctx: &mut PageContext<'_>, _msg: AppMessage) {}
}
