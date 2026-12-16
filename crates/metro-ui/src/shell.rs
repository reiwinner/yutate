//! Однооконная оболочка Yutate в стиле Windows 8.1 Modern UI:
//! - безрамочное окно на рабочую область (`SPI_GETWORKAREA`), переключение в полный экран, per-monitor DPI;
//! - единый графический стек D3D11/D2D/DWrite/DComp с восстановлением после потери устройства;
//! - стек страниц `Page`, кнопка «Назад» + `Esc` / `Alt+←` / боковая кнопка мыши, анимация входа 8.1;
//! - нижняя панель команд (правый клик или кнопка «…») с кнопкой «Отчёт для разработчика»;
//! - общий фоновый рантайм `tokio` (2 потока) + `ImageCache` + `PostMessageW`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

use platform::sysinfo::GpuSnapshot;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, ScreenToClient, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_INFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageExtraInfo, GetMessageW, GetSystemMetrics, GetWindowRect, KillTimer, LoadCursorW,
    PeekMessageW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, HWND_TOP,
    IDC_ARROW, MSG, PM_REMOVE, PT_PEN, PT_TOUCH, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    SWP_FRAMECHANGED, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SW_MINIMIZE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WHEEL_DELTA, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_POINTERCAPTURECHANGED,
    WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE, WM_QUIT, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDOWN, WNDCLASSEXW, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU,
};

use crate::graphics::{is_device_lost_error_text, GraphicsStack};
use crate::images::{build_shared_http_client, ImageCache, ImageCacheStats};
use crate::input::{query_ime_composition, InputEvent, Key, Modifiers, PointerButton, PointerKind};
use crate::l10n::{self, Lang, Strings};
use crate::page::{
    AppMessage, CommandAction, Page, PageContext, ShellOp, UiMessageSender, WM_APP_SHELL_MESSAGE,
};
use crate::types::{AccentColor, Color, Point, Rect, Size, TextAlign, TextStyle, Theme, ThemeMode};
use crate::widgets::{Button, ButtonStyle};
use crate::MemorySnapshot;

const HEADER_HEIGHT_DIP: f32 = 88.0;
const UWF_BANNER_HEIGHT_DIP: f32 = 30.0;
const COMMAND_BAR_HEIGHT_DIP: f32 = 96.0;
const PAGE_ANIM_DURATION_SEC: f32 = 0.28;
const PAGE_ANIM_SLIDE_DIP: f32 = 36.0;
const TOAST_DURATION_SEC: f32 = 5.0;
const MAX_MESSAGES_PER_PUMP: usize = 32;
const MAX_FRAME_SAMPLES: usize = 4096;

const EXIT_TIMER_ID: usize = 1;
const CARET_TICK_TIMER_ID: usize = 2;
const PAGE_TIMER_ID_BASE: usize = 1000;

const MI_WP_SIGNATURE: usize = 0xFF51_5700;
const MI_WP_SIGNATURE_MASK: usize = 0xFFFF_FF00;
const XBUTTON1_MASK: u16 = 0x0001;
const GCS_COMPSTR_BIT: usize = 0x0008;

/// Фабрика страницы настроек для нижней панели команд.
pub type SettingsPageFactory = fn(&Strings) -> Box<dyn Page>;

/// Конфигурация запуска однооконной оболочки Yutate.
pub struct ShellConfig {
    pub app_version: String,
    pub lang: Lang,
    pub theme_mode: ThemeMode,
    pub accent: AccentColor,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub reduced_motion: Option<bool>,
    pub exit_after_ms: Option<u32>,
    pub query_memory: fn() -> Option<MemorySnapshot>,
    /// Фабрика страницы «Настройки» (пункт «Настройки» в нижней панели команд).
    pub open_settings: Option<SettingsPageFactory>,
}

/// Итоговые метрики работы оболочки (для логов и замеров производительности).
#[derive(Debug, Clone)]
pub struct ShellMetrics {
    pub gpu: GpuSnapshot,
    pub width: u32,
    pub height: u32,
    pub total_frames: u64,
    pub active_frames: u64,
    pub active_duration_sec: f64,
    pub avg_fps: f64,
    pub min_fps_1s: f64,
    pub max_fps_1s: f64,
    pub avg_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub avg_draw_ms: f64,
    pub avg_present_ms: f64,
    pub mem_first_frame: Option<MemorySnapshot>,
    pub mem_end: Option<MemorySnapshot>,
    pub image_stats: ImageCacheStats,
}

struct PerfTracker {
    window_start: Instant,
    window_frames: u32,
    current_fps: f64,
    total_frames: u64,
    active_frames: u64,
    active_elapsed_sec: f64,
    min_fps_1s: f64,
    max_fps_1s: f64,
    frame_times_ms: Vec<f32>,
    draw_ms_sum: f64,
    present_ms_sum: f64,
}

impl PerfTracker {
    fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            window_frames: 0,
            current_fps: 0.0,
            total_frames: 0,
            active_frames: 0,
            active_elapsed_sec: 0.0,
            min_fps_1s: f64::INFINITY,
            max_fps_1s: 0.0,
            frame_times_ms: Vec::with_capacity(512),
            draw_ms_sum: 0.0,
            present_ms_sum: 0.0,
        }
    }

    fn record(
        &mut self,
        now: Instant,
        dt_sec: f64,
        draw_ms: f64,
        present_ms: f64,
        is_active_anim: bool,
    ) {
        self.total_frames += 1;
        self.window_frames += 1;
        let dt_ms = dt_sec * 1000.0;
        if is_active_anim {
            self.active_frames += 1;
            self.active_elapsed_sec += dt_sec;
            self.draw_ms_sum += draw_ms;
            self.present_ms_sum += present_ms;
            if self.frame_times_ms.len() < MAX_FRAME_SAMPLES {
                self.frame_times_ms.push(dt_ms as f32);
            }
        }
        let elapsed = now
            .saturating_duration_since(self.window_start)
            .as_secs_f64();
        if elapsed >= 0.5 {
            let fps = self.window_frames as f64 / elapsed;
            self.current_fps = fps;
            if is_active_anim && self.active_frames > 15 {
                if fps < self.min_fps_1s {
                    self.min_fps_1s = fps;
                }
                if fps > self.max_fps_1s {
                    self.max_fps_1s = fps;
                }
            }
            self.window_start = now;
            self.window_frames = 0;
        }
    }

    fn avg_fps(&self) -> f64 {
        if self.active_elapsed_sec > 0.0 {
            self.active_frames as f64 / self.active_elapsed_sec
        } else {
            self.current_fps
        }
    }

    fn p95_frame_ms(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.frame_times_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let idx = ((sorted.len() as f64) * 0.95).ceil() as usize;
        sorted[idx.saturating_sub(1).min(sorted.len() - 1)] as f64
    }

    fn avg_frame_ms(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.frame_times_ms.iter().map(|&v| v as f64).sum();
        sum / self.frame_times_ms.len() as f64
    }

    fn avg_draw_ms(&self) -> f64 {
        if self.active_frames == 0 {
            0.0
        } else {
            self.draw_ms_sum / self.active_frames as f64
        }
    }

    fn avg_present_ms(&self) -> f64 {
        if self.active_frames == 0 {
            0.0
        } else {
            self.present_ms_sum / self.active_frames as f64
        }
    }
}

struct CommandBarItem {
    id: String,
    glyph: String,
    label: String,
    rect: Rect,
}

struct ShellState {
    hwnd: HWND,
    app_version: String,
    force_warp: bool,
    max_feature_level_9_3: bool,
    gfx: GraphicsStack,
    _tokio_rt: tokio::runtime::Runtime,
    tokio_handle: tokio::runtime::Handle,
    http: reqwest::Client,
    images: Arc<ImageCache>,
    msg_rx: mpsc::Receiver<AppMessage>,
    msg_sender: UiMessageSender,
    pages: Vec<Box<dyn Page>>,
    theme: Theme,
    lang: Lang,
    is_fullscreen: bool,
    normal_window_rect: RECT,
    uwf_enabled: bool,
    // Шапка и системные кнопки окна.
    back_btn: Button,
    more_btn: Button,
    min_btn: Button,
    fs_btn: Button,
    close_btn: Button,
    // Панель команд снизу.
    command_bar_open: bool,
    command_items: Vec<CommandBarItem>,
    hovered_cmd_idx: Option<usize>,
    // Уведомления (toast).
    toast_text: Option<String>,
    toast_remaining_sec: f32,
    // Анимация входа страницы (Windows 8.1).
    page_anim_progress: f32,
    // Состояние цикла кадров и ввода.
    ui_dirty: bool,
    animating: bool,
    mouse_captured: bool,
    active_touch_id: Option<u32>,
    pending_high_surrogate: Option<u16>,
    active_page_timers: HashMap<u32, usize>,
    // Метрики.
    perf: PerfTracker,
    last_tick: Instant,
    query_memory: fn() -> Option<MemorySnapshot>,
    open_settings: Option<SettingsPageFactory>,
    mem_first_frame: Option<MemorySnapshot>,
}

impl ShellState {
    fn new(
        hwnd: HWND,
        alive: Arc<AtomicBool>,
        config: ShellConfig,
        initial_page: Box<dyn Page>,
    ) -> Result<Self, String> {
        let dpi = query_window_dpi(hwnd);
        let (phys_w, phys_h) = get_client_size(hwnd);
        let mut normal_rect = RECT::default();
        // SAFETY: `hwnd` валиден.
        unsafe {
            let _ = GetWindowRect(hwnd, &mut normal_rect);
        }

        let initial_reduced = config.reduced_motion.unwrap_or(config.force_warp);
        let mut theme = Theme::new(config.theme_mode, config.accent, initial_reduced);
        let gfx = GraphicsStack::create(
            hwnd,
            phys_w,
            phys_h,
            dpi,
            config.force_warp,
            config.max_feature_level_9_3,
            theme.background,
            1,
        )?;

        // На WARP и Microsoft Basic Render Driver автоматически включаем «Меньше анимации» (docs/DESIGN.md).
        if config.reduced_motion.is_none()
            && (gfx.driver == "WARP" || gfx.adapter_name.contains("Basic Render"))
        {
            theme.reduced_motion = true;
        }

        // Общий фоновый рантайм tokio (ровно 2 рабочих потока, PLAN §4).
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("yutate-bg")
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime init failed: {e}"))?;
        let tokio_handle = tokio_rt.handle().clone();
        let http = build_shared_http_client(&config.app_version)?;

        let (msg_tx, msg_rx) = mpsc::channel::<AppMessage>();
        let msg_sender = UiMessageSender::new(msg_tx, hwnd, Arc::clone(&alive));

        let sender_for_img = msg_sender.clone();
        let images = Arc::new(ImageCache::new(
            &tokio_handle,
            http.clone(),
            platform::paths::image_cache_dir(),
            Arc::new(move |key, ok| {
                let msg = if ok {
                    AppMessage::ImageReady(key)
                } else {
                    AppMessage::ImageFailed(key)
                };
                let _ = sender_for_img.send(msg);
            }),
        ));

        let uwf_enabled = platform::sysinfo::is_uwf_enabled();
        if uwf_enabled {
            platform::logging::warn("UWF (Unified Write Filter) detected as ENABLED");
        }

        let now = Instant::now();
        let mut st = Self {
            hwnd,
            app_version: config.app_version,
            force_warp: config.force_warp,
            max_feature_level_9_3: config.max_feature_level_9_3,
            gfx,
            _tokio_rt: tokio_rt,
            tokio_handle,
            http,
            images,
            msg_rx,
            msg_sender,
            pages: vec![initial_page],
            theme,
            lang: config.lang,
            is_fullscreen: false,
            normal_window_rect: normal_rect,
            uwf_enabled,
            back_btn: Button::new("←", ButtonStyle::IconCircle),
            more_btn: Button::new("…", ButtonStyle::Subtle),
            min_btn: Button::new("—", ButtonStyle::Subtle),
            fs_btn: Button::new("", ButtonStyle::Subtle),
            close_btn: Button::new("✕", ButtonStyle::Subtle),
            command_bar_open: false,
            command_items: Vec::new(),
            hovered_cmd_idx: None,
            toast_text: None,
            toast_remaining_sec: 0.0,
            page_anim_progress: 1.0,
            ui_dirty: true,
            animating: true,
            mouse_captured: false,
            active_touch_id: None,
            pending_high_surrogate: None,
            active_page_timers: HashMap::new(),
            perf: PerfTracker::new(now),
            last_tick: now,
            query_memory: config.query_memory,
            open_settings: config.open_settings,
            mem_first_frame: None,
        };

        st.layout_chrome();
        st.enter_active_page();
        Ok(st)
    }

    fn header_height(&self) -> f32 {
        let shows_header =
            !self.is_fullscreen && self.pages.last().map(|p| p.shows_header()).unwrap_or(true);
        if !shows_header {
            return 0.0;
        }
        HEADER_HEIGHT_DIP
            + if self.uwf_enabled {
                UWF_BANNER_HEIGHT_DIP
            } else {
                0.0
            }
    }

    fn content_size(&self) -> Size {
        let win = self.gfx.logical_size();
        let hdr = self.header_height();
        Size::new(win.width, (win.height - hdr).max(1.0))
    }

    fn layout_chrome(&mut self) {
        let win = self.gfx.logical_size();
        let top_y = if self.uwf_enabled {
            UWF_BANNER_HEIGHT_DIP + 4.0
        } else {
            4.0
        };
        // Круглая кнопка «Назад» 42×42 DIP слева от заголовка (docs/DESIGN.md).
        self.back_btn
            .set_rect(Rect::new(48.0, top_y + 22.0, 42.0, 42.0));

        // Кнопки управления окном и кнопка «…» панели команд справа сверху (≥ 40×40 DIP).
        let btn_w = 46.0;
        let btn_h = 40.0;
        let right = win.width;
        self.close_btn
            .set_rect(Rect::new(right - btn_w, top_y, btn_w, btn_h));
        self.fs_btn
            .set_rect(Rect::new(right - btn_w * 2.0, top_y, btn_w, btn_h));
        self.min_btn
            .set_rect(Rect::new(right - btn_w * 3.0, top_y, btn_w, btn_h));
        self.more_btn
            .set_rect(Rect::new(right - btn_w * 4.0, top_y, btn_w, btn_h));
    }

    fn rebuild_command_bar(&mut self) {
        let s = l10n::strings(self.lang);
        let win = self.gfx.logical_size();
        let bar_y = (win.height - COMMAND_BAR_HEIGHT_DIP).max(0.0);

        let mut actions = Vec::new();
        let on_settings = self
            .pages
            .last()
            .map(|p| p.is_settings_page())
            .unwrap_or(false);
        if self.open_settings.is_some() && !on_settings {
            actions.push(CommandAction::new("shell:settings", "", s.cmd_settings));
        }
        actions.extend([
            CommandAction::new("shell:dev_report", "ZIP", s.cmd_dev_report),
            CommandAction::new(
                "shell:fullscreen",
                "",
                if self.is_fullscreen {
                    s.cmd_windowed
                } else {
                    s.cmd_fullscreen
                },
            ),
            CommandAction::new(
                "shell:theme",
                "◐",
                match self.theme.mode {
                    ThemeMode::Dark => s.cmd_theme_light,
                    ThemeMode::Light => s.cmd_theme_dark,
                },
            ),
            CommandAction::new(
                "shell:motion",
                "~",
                if self.theme.reduced_motion {
                    s.cmd_reduced_motion_on
                } else {
                    s.cmd_reduced_motion_off
                },
            ),
        ]);

        // Дополнительные действия текущей страницы.
        let extra = self.query_page_command_actions();
        actions.extend(extra);
        actions.push(CommandAction::new("shell:exit", "✕", s.cmd_close));

        let item_w = 148.0f32.min(((win.width - 48.0) / actions.len().max(1) as f32).max(96.0));
        let mut items = Vec::with_capacity(actions.len());
        let mut x = 24.0;
        for act in actions {
            items.push(CommandBarItem {
                id: act.id,
                glyph: act.glyph,
                label: act.label,
                rect: Rect::new(x, bar_y + 8.0, item_w, COMMAND_BAR_HEIGHT_DIP - 16.0),
            });
            x += item_w + 8.0;
        }
        self.command_items = items;
    }

    fn query_page_command_actions(&mut self) -> Vec<CommandAction> {
        let Some(page) = self.pages.pop() else {
            return Vec::new();
        };
        let mut ops = Vec::new();
        let header_h = self.header_height();
        let content_sz = self.content_size();
        let actions = {
            let ctx = PageContext {
                gfx: &mut self.gfx,
                images: &self.images,
                tokio_handle: &self.tokio_handle,
                http: &self.http,
                msg_sender: &self.msg_sender,
                ops: &mut ops,
                theme: self.theme,
                lang: self.lang,
                can_go_back: !self.pages.is_empty(),
                page_depth: self.pages.len() + 1,
                is_fullscreen: self.is_fullscreen,
                content_origin_y: header_h,
                content_size: content_sz,
                hwnd: self.hwnd,
                ui_dirty: &mut self.ui_dirty,
                animating: &mut self.animating,
            };
            page.command_bar_actions(&ctx)
        };
        self.pages.push(page);
        actions
    }

    fn with_active_page<R, F>(&mut self, f: F) -> Option<R>
    where
        F: FnOnce(&mut dyn Page, &mut PageContext<'_>) -> R,
    {
        let mut page = self.pages.pop()?;
        let mut ops = Vec::new();
        let header_h = self.header_height();
        let content_sz = self.content_size();
        let can_go_back = !self.pages.is_empty();
        let page_depth = self.pages.len() + 1;

        let res = {
            let mut ctx = PageContext {
                gfx: &mut self.gfx,
                images: &self.images,
                tokio_handle: &self.tokio_handle,
                http: &self.http,
                msg_sender: &self.msg_sender,
                ops: &mut ops,
                theme: self.theme,
                lang: self.lang,
                can_go_back,
                page_depth,
                is_fullscreen: self.is_fullscreen,
                content_origin_y: header_h,
                content_size: content_sz,
                hwnd: self.hwnd,
                ui_dirty: &mut self.ui_dirty,
                animating: &mut self.animating,
            };
            f(page.as_mut(), &mut ctx)
        };
        self.pages.push(page);
        self.process_ops(ops);
        Some(res)
    }

    fn enter_active_page(&mut self) {
        self.layout_chrome();
        let content_sz = self.content_size();
        self.with_active_page(|page, ctx| {
            page.on_enter(ctx);
            page.layout(ctx, content_sz);
        });
        if self.theme.reduced_motion {
            self.page_anim_progress = 1.0;
        } else {
            self.page_anim_progress = 0.0;
            self.animating = true;
        }
        self.ui_dirty = true;
    }

    fn leave_active_page(&mut self) {
        self.cancel_all_page_timers();
        self.with_active_page(|page, ctx| {
            page.on_leave(ctx);
        });
        self.gfx.clear_page_content_visuals();
        self.gfx.video_host.clear_swapchain();
    }

    fn relayout_active_page(&mut self) {
        self.layout_chrome();
        if self.command_bar_open {
            self.rebuild_command_bar();
        }
        let content_sz = self.content_size();
        self.with_active_page(|page, ctx| {
            page.layout(ctx, content_sz);
        });
        self.ui_dirty = true;
    }

    fn process_ops(&mut self, ops: Vec<ShellOp>) {
        for op in ops {
            match op {
                ShellOp::Navigate(new_page) => {
                    self.command_bar_open = false;
                    self.leave_active_page();
                    self.pages.push(new_page);
                    self.enter_active_page();
                }
                ShellOp::Replace(new_page) => {
                    self.command_bar_open = false;
                    self.leave_active_page();
                    let _ = self.pages.pop();
                    self.pages.push(new_page);
                    self.enter_active_page();
                }
                ShellOp::GoBack => {
                    if self.pages.len() > 1 {
                        self.command_bar_open = false;
                        self.leave_active_page();
                        let _ = self.pages.pop();
                        self.enter_active_page();
                    }
                }
                ShellOp::SetFullscreen(fs) => {
                    self.apply_fullscreen(fs);
                }
                ShellOp::SetThemeMode(mode) => {
                    if self.theme.mode != mode {
                        self.theme =
                            Theme::new(mode, self.theme.accent_choice, self.theme.reduced_motion);
                        let _ = self.gfx.paint_background(self.theme.background);
                        self.relayout_active_page();
                    }
                }
                ShellOp::SetAccentColor(accent) => {
                    if self.theme.accent_choice != accent {
                        self.theme = Theme::new(self.theme.mode, accent, self.theme.reduced_motion);
                        self.relayout_active_page();
                    }
                }
                ShellOp::SetReducedMotion(reduced) => {
                    self.theme.reduced_motion = reduced;
                    if reduced {
                        self.page_anim_progress = 1.0;
                    }
                    if self.command_bar_open {
                        self.rebuild_command_bar();
                    }
                    self.ui_dirty = true;
                }
                ShellOp::SetLang(lang) => {
                    if self.lang != lang {
                        self.lang = lang;
                        self.relayout_active_page();
                    }
                }
                ShellOp::ScheduleTimer { id, interval_ms } => {
                    let win_id = PAGE_TIMER_ID_BASE + id as usize;
                    self.active_page_timers.insert(id, win_id);
                    // SAFETY: таймер на валидном `hwnd`.
                    unsafe {
                        SetTimer(self.hwnd, win_id, interval_ms, None);
                    }
                }
                ShellOp::CancelTimer { id } => {
                    if let Some(win_id) = self.active_page_timers.remove(&id) {
                        // SAFETY: снимаем таймер на валидном `hwnd`.
                        let _ = unsafe { KillTimer(self.hwnd, win_id) };
                    }
                }
                ShellOp::ShowToast(text) => {
                    self.show_toast(text);
                }
                ShellOp::SetCommandBar(open) => {
                    self.toggle_command_bar(open);
                }
                ShellOp::TriggerDevReport => {
                    self.trigger_developer_report();
                }
                ShellOp::RequestExit => {
                    // SAFETY: асинхронно отправляем `WM_CLOSE`, чтобы `DestroyWindow` не реентрантно
                    // вызывал `shell_wnd_proc` при активном `RefCell::borrow_mut()` `SHELL_STATE`.
                    let _ = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            self.hwnd,
                            WM_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
            }
        }
    }

    fn cancel_all_page_timers(&mut self) {
        for (_, win_id) in self.active_page_timers.drain() {
            // SAFETY: снимаем активные таймеры уходящей страницы.
            let _ = unsafe { KillTimer(self.hwnd, win_id) };
        }
    }

    fn show_toast(&mut self, msg: String) {
        self.toast_text = Some(msg);
        self.toast_remaining_sec = TOAST_DURATION_SEC;
        self.ui_dirty = true;
        self.animating = true;
    }

    fn toggle_command_bar(&mut self, open: bool) {
        self.command_bar_open = open;
        self.hovered_cmd_idx = None;
        if open {
            self.rebuild_command_bar();
        }
        self.ui_dirty = true;
    }

    fn trigger_developer_report(&mut self) {
        let s = l10n::strings(self.lang);
        self.show_toast(s.report_creating.to_string());
        let app_version = self.app_version.clone();
        let gpu = self.gfx.gpu_snapshot();
        let sender = self.msg_sender.clone();
        self.tokio_handle.spawn_blocking(move || {
            let res = platform::report::create_developer_report(&app_version, gpu);
            let _ = sender.send(AppMessage::DeveloperReportReady(res));
        });
    }

    fn apply_fullscreen(&mut self, fullscreen: bool) {
        if self.is_fullscreen == fullscreen {
            return;
        }
        // SAFETY: `MonitorFromWindow` и `GetMonitorInfoW` — стандартные функции `user32.dll`.
        let mi = unsafe {
            let hmon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                Some(info)
            } else {
                None
            }
        };

        if fullscreen {
            // SAFETY: сохраняем текущий прямоугольник окна перед переходом в полный экран.
            unsafe {
                let _ = GetWindowRect(self.hwnd, &mut self.normal_window_rect);
            }
            self.is_fullscreen = true;
            if let Some(info) = mi {
                let r = info.rcMonitor;
                // SAFETY: разворачиваем безрамочное окно на весь монитор.
                let _ = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND_TOP,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                    )
                };
            }
        } else {
            self.is_fullscreen = false;
            let r = mi.map(|m| m.rcWork).unwrap_or(self.normal_window_rect);
            // SAFETY: возвращаем окно на рабочую область монитора.
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )
            };
        }
        let (phys_w, phys_h) = get_client_size(self.hwnd);
        let _ = self.gfx.resize(phys_w, phys_h);
        self.relayout_active_page();
    }

    fn handle_device_lost(&mut self, reason: &str) -> Result<(), String> {
        platform::logging::warn(&format!(
            "graphics device lost ({reason}), attempting recovery"
        ));
        let next_gen = self.gfx.generation.wrapping_add(1);
        let (phys_w, phys_h) = get_client_size(self.hwnd);
        let dpi = self.gfx.dpi;

        // Если на аппаратном драйвере случилась потеря устройства — пробуем пересоздать, а при повторном сбое откатываемся на WARP.
        let new_gfx = GraphicsStack::create(
            self.hwnd,
            phys_w,
            phys_h,
            dpi,
            self.force_warp,
            self.max_feature_level_9_3,
            self.theme.background,
            next_gen,
        )
        .or_else(|_| {
            platform::logging::warn("hardware recovery failed, falling back to WARP");
            self.force_warp = true;
            self.theme.reduced_motion = true;
            GraphicsStack::create(
                self.hwnd,
                phys_w,
                phys_h,
                dpi,
                true,
                self.max_feature_level_9_3,
                self.theme.background,
                next_gen,
            )
        })?;

        self.gfx = new_gfx;
        let content_sz = self.content_size();
        self.with_active_page(|page, ctx| {
            page.on_device_lost(ctx);
            page.layout(ctx, content_sz);
        });
        let notice = l10n::strings(self.lang).device_recovered_notice.to_string();
        self.show_toast(notice);
        self.ui_dirty = true;
        Ok(())
    }

    fn drain_messages(&mut self) {
        for _ in 0..MAX_MESSAGES_PER_PUMP {
            let Ok(msg) = self.msg_rx.try_recv() else {
                break;
            };
            match msg {
                AppMessage::DeveloperReportReady(res) => {
                    let s = l10n::strings(self.lang);
                    match res {
                        Ok(path) => {
                            let fname = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            self.show_toast(format!("{} {fname}", s.report_saved_prefix));
                            // Передаём копию уведомления странице (например, для самотеста).
                            self.with_active_page(|page, ctx| {
                                page.on_message(ctx, AppMessage::DeveloperReportReady(Ok(path)));
                            });
                        }
                        Err(err) => {
                            platform::logging::error(&format!("developer report failed: {err}"));
                            self.show_toast(s.report_failed.to_string());
                            self.with_active_page(|page, ctx| {
                                page.on_message(ctx, AppMessage::DeveloperReportReady(Err(err)));
                            });
                        }
                    }
                }
                other => {
                    self.with_active_page(|page, ctx| {
                        page.on_message(ctx, other);
                    });
                }
            }
        }
    }

    fn dispatch_input(&mut self, ev: InputEvent) {
        // 1. Панель команд снизу (перехватывает клики, когда открыта).
        if self.command_bar_open && self.handle_command_bar_input(&ev) {
            return;
        }

        // 2. Правый клик в любом месте открывает/закрывает панель команд (как в Windows 8.1).
        if let InputEvent::PointerUp {
            button: PointerButton::Secondary,
            ..
        } = &ev
        {
            self.toggle_command_bar(!self.command_bar_open);
            return;
        }

        // 3. Боковая кнопка мыши «Назад» (XBUTTON1) или Alt+←.
        match &ev {
            InputEvent::PointerDown {
                button: PointerButton::Back,
                ..
            } => {
                if self.pages.len() > 1 {
                    self.process_ops(vec![ShellOp::GoBack]);
                }
                return;
            }
            InputEvent::KeyDown {
                key: Key::Left,
                modifiers,
                ..
            } if modifiers.alt => {
                if self.pages.len() > 1 {
                    self.process_ops(vec![ShellOp::GoBack]);
                }
                return;
            }
            InputEvent::KeyDown {
                key: Key::F11,
                repeat: false,
                ..
            } => {
                self.apply_fullscreen(!self.is_fullscreen);
                return;
            }
            _ => {}
        }

        // 4. Кнопки шапки (Назад, «…», Свернуть, Полный экран, Закрыть).
        let hdr_h = self.header_height();
        if hdr_h > 0.0 {
            if self.pages.len() > 1 {
                let (dirty, clicked) = self.back_btn.on_input(&ev);
                if dirty {
                    self.ui_dirty = true;
                }
                if clicked {
                    self.process_ops(vec![ShellOp::GoBack]);
                    return;
                }
            }
            let (d1, c_more) = self.more_btn.on_input(&ev);
            let (d2, c_min) = self.min_btn.on_input(&ev);
            let (d3, c_fs) = self.fs_btn.on_input(&ev);
            let (d4, c_close) = self.close_btn.on_input(&ev);
            if d1 || d2 || d3 || d4 {
                self.ui_dirty = true;
            }
            if c_more {
                self.toggle_command_bar(!self.command_bar_open);
                return;
            }
            if c_min {
                // SAFETY: сворачиваем окно.
                let _ = unsafe { ShowWindow(self.hwnd, SW_MINIMIZE) };
                return;
            }
            if c_fs {
                self.apply_fullscreen(!self.is_fullscreen);
                return;
            }
            if c_close {
                self.process_ops(vec![ShellOp::RequestExit]);
                return;
            }
        }

        // 5. Преобразуем координаты указателя в локальные координаты контента страницы (под шапкой).
        let page_ev = translate_event_y(&ev, -hdr_h);
        let handled = self
            .with_active_page(|page, ctx| page.on_input(ctx, &page_ev))
            .unwrap_or(false);

        // 6. Если страница не перехватила `Esc` — возврат «Назад» (или выход из полного экрана).
        if !handled {
            if let InputEvent::KeyDown {
                key: Key::Escape,
                repeat: false,
                ..
            } = ev
            {
                if self.is_fullscreen {
                    self.apply_fullscreen(false);
                } else if self.pages.len() > 1 {
                    self.process_ops(vec![ShellOp::GoBack]);
                }
            }
        }
    }

    fn handle_command_bar_input(&mut self, ev: &InputEvent) -> bool {
        let win = self.gfx.logical_size();
        let bar_rect = Rect::new(
            0.0,
            (win.height - COMMAND_BAR_HEIGHT_DIP).max(0.0),
            win.width,
            COMMAND_BAR_HEIGHT_DIP,
        );
        match ev {
            InputEvent::KeyDown {
                key: Key::Escape, ..
            } => {
                self.toggle_command_bar(false);
                true
            }
            InputEvent::PointerMove { pos, .. } => {
                let hit = self
                    .command_items
                    .iter()
                    .position(|it| it.rect.contains(*pos));
                if hit != self.hovered_cmd_idx {
                    self.hovered_cmd_idx = hit;
                    self.ui_dirty = true;
                }
                bar_rect.contains(*pos)
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                ..
            } => {
                if !bar_rect.contains(*pos) {
                    self.toggle_command_bar(false);
                    return true;
                }
                true
            }
            InputEvent::PointerUp {
                pos,
                button: PointerButton::Primary,
                ..
            } => {
                if let Some(idx) = self
                    .command_items
                    .iter()
                    .position(|it| it.rect.contains(*pos))
                {
                    let id = self.command_items[idx].id.clone();
                    self.toggle_command_bar(false);
                    self.execute_command(&id);
                    return true;
                }
                bar_rect.contains(*pos)
            }
            _ => false,
        }
    }

    fn execute_command(&mut self, id: &str) {
        match id {
            "shell:settings" => {
                let on_settings = self
                    .pages
                    .last()
                    .map(|p| p.is_settings_page())
                    .unwrap_or(false);
                if !on_settings {
                    if let Some(factory) = self.open_settings {
                        let page = factory(l10n::strings(self.lang));
                        self.process_ops(vec![ShellOp::Navigate(page)]);
                    }
                }
            }
            "shell:dev_report" => self.trigger_developer_report(),
            "shell:fullscreen" => self.apply_fullscreen(!self.is_fullscreen),
            "shell:theme" => {
                let next = match self.theme.mode {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.process_ops(vec![ShellOp::SetThemeMode(next)]);
            }
            "shell:motion" => {
                self.process_ops(vec![ShellOp::SetReducedMotion(!self.theme.reduced_motion)]);
            }
            "shell:exit" => {
                self.process_ops(vec![ShellOp::RequestExit]);
            }
            other => {
                let cmd_id = other.to_string();
                self.with_active_page(|page, ctx| {
                    let _ = page.on_command(ctx, &cmd_id);
                });
            }
        }
    }

    fn is_animating(&self) -> bool {
        self.animating
            || self.ui_dirty
            || self.gfx.dcomp_dirty
            || self.page_anim_progress < 1.0
            || self.toast_text.is_some()
    }

    fn tick_and_render(&mut self) -> Result<(), String> {
        let now = Instant::now();
        let dt_sec = now.saturating_duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        let dt_f32 = (dt_sec as f32).clamp(0.0, 0.05);

        let t_draw_start = Instant::now();
        self.drain_messages();

        // Анимация входа страницы (Windows 8.1 slide-up + fade-in).
        let mut page_entering = false;
        if self.page_anim_progress < 1.0 {
            if self.theme.reduced_motion {
                self.page_anim_progress = 1.0;
            } else {
                self.page_anim_progress =
                    (self.page_anim_progress + dt_f32 / PAGE_ANIM_DURATION_SEC).min(1.0);
                page_entering = self.page_anim_progress < 1.0;
                self.ui_dirty = true;
            }
        }

        // Таймер уведомления (toast).
        if self.toast_text.is_some() {
            self.toast_remaining_sec -= dt_f32;
            if self.toast_remaining_sec <= 0.0 {
                self.toast_text = None;
                self.ui_dirty = true;
            }
        }

        // Шаг анимации активной страницы (инерция сетки, ProgressRing, таймеры HUD).
        self.animating = false;
        let page_animating = self
            .with_active_page(|page, ctx| page.on_tick(ctx, dt_f32))
            .unwrap_or(false);
        self.animating = self.animating || page_animating || page_entering;

        // Синхронизируем вертикальное смещение retained-визуалов страницы при анимации входа.
        let eased = ease_out_cubic(self.page_anim_progress);
        let slide_y_dip = (1.0 - eased) * PAGE_ANIM_SLIDE_DIP;
        let dpi_scale = self.gfx.dpi_scale();
        // SAFETY: обновляем Y-смещение контейнера `page_content_visual`.
        unsafe {
            let _ = self
                .gfx
                .page_content_visual
                .SetOffsetY2((slide_y_dip * dpi_scale).round());
        }

        let did_ui_present = self.ui_dirty;
        let t_commit_start = Instant::now();

        let frame_res = if did_ui_present {
            let draw_res = self.render_ui_frame(eased, slide_y_dip);
            if draw_res.is_ok() {
                self.ui_dirty = false;
                self.gfx.commit_dcomp(false)
            } else {
                draw_res
            }
        } else {
            // При чистой прокрутке DirectComposition (`HorizontalTileGrid`) не перерисовываем `ui_overlay_visual`:
            // только `Commit()` + `WaitForCommitCompletion()` — 0.06–0.3 мс/кадр!
            self.gfx.commit_dcomp(true)
        };

        if let Err(err) = frame_res {
            if is_device_lost_error_text(&err) {
                self.handle_device_lost(&err)?;
                return Ok(());
            }
            return Err(err);
        }

        let t_done = Instant::now();
        let draw_ms = t_commit_start
            .saturating_duration_since(t_draw_start)
            .as_secs_f64()
            * 1000.0;
        let present_ms = t_done
            .saturating_duration_since(t_commit_start)
            .as_secs_f64()
            * 1000.0;
        let frame_dt = if self.perf.total_frames == 0 {
            0.016
        } else {
            dt_sec.max(0.0005)
        };
        self.perf
            .record(t_done, frame_dt, draw_ms, present_ms, page_animating);

        Ok(())
    }

    fn render_ui_frame(&mut self, page_opacity: f32, slide_y_dip: f32) -> Result<(), String> {
        let Some(mut page) = self.pages.pop() else {
            return Ok(());
        };
        let page_title = page.title();
        let can_go_back = !self.pages.is_empty();
        let hdr_h = self.header_height();
        let theme = self.theme;
        let is_fullscreen = self.is_fullscreen;
        let strings = l10n::strings(self.lang);
        let uwf_enabled = self.uwf_enabled;
        let command_bar_open = self.command_bar_open;
        let hovered_cmd = self.hovered_cmd_idx;
        let toast_text = self.toast_text.clone();

        let render_res = self.gfx.render_ui_overlay(&theme, &self.images, |rctx| {
            let win = rctx.size();

            // 1. Контент активной страницы (в локальных координатах под шапкой, с анимацией входа 8.1).
            let content_bounds = Rect::new(0.0, hdr_h, win.width, (win.height - hdr_h).max(1.0));
            rctx.push_clip(content_bounds);
            rctx.push_translation(0.0, hdr_h + slide_y_dip);
            if page_opacity < 0.999 {
                rctx.push_opacity_layer(
                    Rect::new(0.0, 0.0, win.width, content_bounds.height),
                    page_opacity,
                );
            }
            page.render(rctx);
            if page_opacity < 0.999 {
                rctx.pop_opacity_layer();
            }
            rctx.pop_transform();
            rctx.pop_clip();

            // 2. Шапка оболочки (акцентная полоска, предупреждение UWF при необходимости, «Назад», заголовок, кнопки окна).
            if hdr_h > 0.0 {
                // Верхняя акцентная полоска.
                rctx.fill_rect(Rect::new(0.0, 0.0, win.width, 3.0), theme.accent);

                let mut header_top = 3.0;
                if uwf_enabled {
                    rctx.fill_rect(
                        Rect::new(0.0, header_top, win.width, UWF_BANNER_HEIGHT_DIP),
                        theme.warning_bg,
                    );
                    rctx.draw_text(
                        strings.uwf_warning,
                        Rect::new(24.0, header_top + 6.0, (win.width - 48.0).max(100.0), 20.0),
                        TextStyle::Small,
                        Color::WHITE,
                        TextAlign::Leading,
                        false,
                    );
                    header_top += UWF_BANNER_HEIGHT_DIP;
                }

                if can_go_back {
                    self.back_btn.render(rctx);
                }

                // Заголовок страницы (Segoe UI Light 42pt, левое поле 120 px по docs/DESIGN.md).
                let title_max_w = (win.width - 120.0 - 210.0).max(160.0);
                rctx.draw_text(
                    &page_title,
                    Rect::new(120.0, header_top + 10.0, title_max_w, 68.0),
                    TextStyle::PageTitle,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );

                // Кнопки управления окном и «…» справа сверху.
                self.more_btn.render(rctx);
                self.min_btn.render(rctx);
                self.fs_btn.render(rctx);
                let fs_fg = if !self.fs_btn.enabled {
                    theme.text_secondary
                } else if self.fs_btn.is_pressed() {
                    theme.accent_text
                } else {
                    theme.text_primary
                };
                let fs_center = if self.fs_btn.is_pressed() && !theme.reduced_motion {
                    self.fs_btn.rect.inset(1.0, 1.0).center()
                } else {
                    self.fs_btn.rect.center()
                };
                draw_fullscreen_icon(rctx, fs_center, is_fullscreen, fs_fg);
                self.close_btn.render(rctx);
            }

            // 3. Нижняя панель команд (Windows 8.1 AppBar).
            if command_bar_open {
                let bar_y = (win.height - COMMAND_BAR_HEIGHT_DIP).max(0.0);
                rctx.fill_rect(
                    Rect::new(0.0, bar_y, win.width, COMMAND_BAR_HEIGHT_DIP),
                    theme.command_bar_bg,
                );
                rctx.fill_rect(Rect::new(0.0, bar_y, win.width, 2.0), theme.accent);

                for (idx, item) in self.command_items.iter().enumerate() {
                    let is_hov = hovered_cmd == Some(idx);
                    if is_hov {
                        rctx.fill_rect(item.rect, Color::WHITE.with_alpha(0.12));
                    }
                    let circle_center =
                        Point::new(item.rect.x + item.rect.width * 0.5, item.rect.y + 26.0);
                    rctx.stroke_circle(
                        circle_center,
                        20.0,
                        if is_hov { theme.accent } else { Color::WHITE },
                        2.0,
                    );
                    if item.id == "shell:fullscreen" {
                        draw_fullscreen_icon(rctx, circle_center, is_fullscreen, Color::WHITE);
                    } else if item.id == "shell:settings" {
                        draw_settings_icon(rctx, circle_center, Color::WHITE);
                    } else {
                        rctx.draw_text(
                            &item.glyph,
                            Rect::new(circle_center.x - 20.0, circle_center.y - 10.0, 40.0, 20.0),
                            TextStyle::Small,
                            Color::WHITE,
                            TextAlign::Center,
                            false,
                        );
                    }
                    rctx.draw_text(
                        &item.label,
                        Rect::new(
                            item.rect.x + 4.0,
                            item.rect.y + 52.0,
                            item.rect.width - 8.0,
                            22.0,
                        ),
                        TextStyle::Small,
                        Color::WHITE,
                        TextAlign::Center,
                        false,
                    );
                }
            }

            // 4. Всплывающее уведомление (toast).
            if let Some(ref toast) = toast_text {
                let tw = (win.width * 0.55).clamp(280.0, 620.0);
                let th = 44.0;
                let ty = if command_bar_open {
                    (win.height - COMMAND_BAR_HEIGHT_DIP - th - 16.0).max(16.0)
                } else {
                    (win.height - th - 24.0).max(16.0)
                };
                let tx = (win.width - tw) * 0.5;
                let rect = Rect::new(tx, ty, tw, th);
                rctx.fill_rect(rect, theme.command_bar_bg.with_alpha(0.95));
                rctx.fill_rect(Rect::new(tx, ty, 4.0, th), theme.accent);
                rctx.stroke_rect(rect, theme.border, 1.0);
                rctx.draw_text(
                    toast,
                    Rect::new(tx + 16.0, ty + 12.0, tw - 28.0, 22.0),
                    TextStyle::Body,
                    Color::WHITE,
                    TextAlign::Leading,
                    false,
                );
            }
        });

        self.pages.push(page);
        render_res
    }

    fn summary(&self) -> ShellMetrics {
        let avg_fps = self.perf.avg_fps();
        let min_1s = if self.perf.min_fps_1s.is_finite() {
            self.perf.min_fps_1s
        } else {
            avg_fps
        };
        let max_1s = if self.perf.max_fps_1s > 0.0 {
            self.perf.max_fps_1s
        } else {
            avg_fps
        };
        ShellMetrics {
            gpu: self.gfx.gpu_snapshot(),
            width: self.gfx.phys_width,
            height: self.gfx.phys_height,
            total_frames: self.perf.total_frames,
            active_frames: self.perf.active_frames,
            active_duration_sec: self.perf.active_elapsed_sec,
            avg_fps,
            min_fps_1s: min_1s,
            max_fps_1s: max_1s,
            avg_frame_ms: self.perf.avg_frame_ms(),
            p95_frame_ms: self.perf.p95_frame_ms(),
            avg_draw_ms: self.perf.avg_draw_ms(),
            avg_present_ms: self.perf.avg_present_ms(),
            mem_first_frame: self.mem_first_frame,
            mem_end: (self.query_memory)(),
            image_stats: self.images.stats(),
        }
    }
}

/// Рисует геометрическую иконку полного экрана (4 уголка наружу/внутрь) без зависимости от шрифта
/// Windows 8.1 (в системном Segoe UI 8.1 отсутствует глиф `❐`).
fn draw_fullscreen_icon(
    ctx: &mut crate::graphics::RenderContext<'_>,
    c: Point,
    is_fullscreen: bool,
    col: Color,
) {
    let h = 6.5;
    let arm = 4.0;
    let w = 1.6;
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

/// Рисует геометрическую иконку «Настройки» (3 горизонтальных ползунка) без зависимости от шрифтов Win 8.1.
fn draw_settings_icon(ctx: &mut crate::graphics::RenderContext<'_>, c: Point, col: Color) {
    let w = 8.0;
    let rows = [(-5.0f32, -3.0f32), (0.0f32, 3.0f32), (5.0f32, -1.5f32)];
    for (dy, knob_dx) in rows {
        let y = c.y + dy;
        ctx.draw_line(Point::new(c.x - w, y), Point::new(c.x + w, y), col, 1.6);
        ctx.fill_circle(Point::new(c.x + knob_dx, y), 2.5, col);
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn translate_event_y(ev: &InputEvent, dy: f32) -> InputEvent {
    match ev {
        InputEvent::PointerDown {
            pos,
            button,
            kind,
            pointer_id,
            click_count,
        } => InputEvent::PointerDown {
            pos: Point::new(pos.x, pos.y + dy),
            button: *button,
            kind: *kind,
            pointer_id: *pointer_id,
            click_count: *click_count,
        },
        InputEvent::PointerMove {
            pos,
            kind,
            pointer_id,
        } => InputEvent::PointerMove {
            pos: Point::new(pos.x, pos.y + dy),
            kind: *kind,
            pointer_id: *pointer_id,
        },
        InputEvent::PointerUp {
            pos,
            button,
            kind,
            pointer_id,
        } => InputEvent::PointerUp {
            pos: Point::new(pos.x, pos.y + dy),
            button: *button,
            kind: *kind,
            pointer_id: *pointer_id,
        },
        InputEvent::MouseWheel {
            pos,
            delta_x,
            delta_y,
        } => InputEvent::MouseWheel {
            pos: Point::new(pos.x, pos.y + dy),
            delta_x: *delta_x,
            delta_y: *delta_y,
        },
        other => other.clone(),
    }
}

fn get_work_area() -> RECT {
    let mut rect = RECT::default();
    // SAFETY: `SystemParametersInfoW(SPI_GETWORKAREA)` — стандартный API `user32.dll` (Windows 2000+).
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() && rect.right > rect.left && rect.bottom > rect.top {
        rect
    } else {
        // SAFETY: fallback на полный размер первичного экрана.
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        RECT {
            left: 0,
            top: 0,
            right: w.max(800),
            bottom: h.max(600),
        }
    }
}

fn query_window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: `MonitorFromWindow` из `user32.dll`; далее динамический `shcore.dll!GetDpiForMonitor` (Win 8.1+).
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    platform::get_dpi_for_monitor(hmon.0 as isize)
}

fn get_client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: `hwnd` и `rect` валидны.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    (
        (rect.right - rect.left).max(1) as u32,
        (rect.bottom - rect.top).max(1) as u32,
    )
}

fn is_synthesized_mouse_from_touch() -> bool {
    // SAFETY: `GetMessageExtraInfo` (`user32.dll`).
    let extra = unsafe { GetMessageExtraInfo() }.0 as usize;
    (extra & MI_WP_SIGNATURE_MASK) == MI_WP_SIGNATURE
}

fn pointer_kind_if_touch_or_pen(pointer_id: u32) -> Option<PointerKind> {
    let mut info = POINTER_INFO::default();
    // SAFETY: `GetPointerInfo` доступен в `user32.dll` с Windows 8.0.
    if unsafe { GetPointerInfo(pointer_id, &mut info) }.is_ok() {
        if info.pointerType == PT_TOUCH {
            Some(PointerKind::Touch)
        } else if info.pointerType == PT_PEN {
            Some(PointerKind::Pen)
        } else {
            None
        }
    } else {
        None
    }
}

fn pointer_client_point(hwnd: HWND, lparam: LPARAM, dpi_scale: f32) -> Point {
    let mut pt = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: `ScreenToClient` (`user32.dll`).
    let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
    let s = dpi_scale.max(0.5);
    Point::new(pt.x as f32 / s, pt.y as f32 / s)
}

fn mouse_client_point(lparam: LPARAM, dpi_scale: f32) -> Point {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let s = dpi_scale.max(0.5);
    Point::new(x / s, y / s)
}

thread_local! {
    static SHELL_STATE: RefCell<Option<ShellState>> = const { RefCell::new(None) };
}

struct ComStaGuard;

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        // SAFETY: парный `CoUninitialize` к `CoInitializeEx` в UI-потоке.
        unsafe { CoUninitialize() };
    }
}

/// Запускает однооконную оболочку Yutate (Metro UI) со стартовой страницей `initial_page`.
pub fn run_shell<F>(
    config: ShellConfig,
    initial_page: Box<dyn Page>,
    on_first_frame: F,
) -> Result<ShellMetrics, String>
where
    F: FnOnce(&ShellMetrics),
{
    // SAFETY: инициализация STA COM на UI-потоке (требуется для DirectComposition и Media Engine).
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    let _com_guard = ComStaGuard;

    // SAFETY: дескриптор текущего исполняемого модуля.
    let hinstance =
        unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))? };

    let class_name = w!("YutateShellWindowClass");
    // SAFETY: стандартный системный курсор.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(shell_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: class_name,
        ..Default::default()
    };

    // SAFETY: `wc` полностью инициализирован.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(YutateShellWindowClass) failed".to_string());
    }

    let work = get_work_area();
    let title = format!(
        "{} {}",
        l10n::strings(config.lang).app_title,
        config.app_version
    );
    let title_utf16: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

    // Безрамочное окно Metro на всю рабочую область (`SPI_GETWORKAREA`), с `WS_EX_NOREDIRECTIONBITMAP`.
    // SAFETY: `CreateWindowExW` с валидными параметрами.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            class_name,
            PCWSTR(title_utf16.as_ptr()),
            WS_POPUP
                | WS_CLIPCHILDREN
                | WS_CLIPSIBLINGS
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_SYSMENU,
            work.left,
            work.top,
            work.right - work.left,
            work.bottom - work.top,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW(Shell) failed: {e}"))?
    };

    let exit_after_ms = config.exit_after_ms;
    let alive = Arc::new(AtomicBool::new(true));
    let mut state = ShellState::new(hwnd, Arc::clone(&alive), config, initial_page)?;

    state.tick_and_render()?;
    state.mem_first_frame = (state.query_memory)();
    let first_metrics = state.summary();

    SHELL_STATE.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    // SAFETY: показываем окно после отрисовки первого кадра (без белого мигания).
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    on_first_frame(&first_metrics);

    // SAFETY: периодический таймер 500 мс (для мигания каретки и угасания toast в простое).
    unsafe {
        SetTimer(hwnd, CARET_TICK_TIMER_ID, 500, None);
        if let Some(ms) = exit_after_ms {
            SetTimer(hwnd, EXIT_TIMER_ID, ms, None);
        }
    }

    let mut msg = MSG::default();
    'main_loop: loop {
        let animating = SHELL_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(ShellState::is_animating)
                .unwrap_or(false)
        });

        if animating {
            loop {
                // SAFETY: неблокирующая выборка накопившихся сообщений Win32.
                let has_msg = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool();
                if !has_msg {
                    break;
                }
                if msg.message == WM_QUIT {
                    break 'main_loop;
                }
                // SAFETY: `msg` получен от `PeekMessageW`.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            let mut frame_err: Option<String> = None;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if let Err(e) = st.tick_and_render() {
                        frame_err = Some(e);
                    }
                }
            });
            if let Some(e) = frame_err {
                alive.store(false, Ordering::Release);
                SHELL_STATE.with(|cell| {
                    *cell.borrow_mut() = None;
                });
                return Err(e);
            }
        } else {
            // SAFETY: в простое спим в `GetMessageW` с нулевой загрузкой ЦП.
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if status.0 <= 0 {
                break;
            }
            // SAFETY: `msg` получен от `GetMessageW`.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    alive.store(false, Ordering::Release);
    let final_metrics = SHELL_STATE.with(|cell| {
        if let Some(mut st) = cell.borrow_mut().take() {
            // Корректно вызываем `on_leave` у активной страницы (чтобы плеер A3 освободил COM до D3D11).
            st.leave_active_page();
            st.images.shutdown();
            Some(st.summary())
        } else {
            None
        }
    });

    final_metrics.ok_or_else(|| "shell state missing on exit".to_string())
}

/// Оконная процедура оболочки Win32.
///
/// # Safety
/// Вызывается Windows из цикла сообщений UI-потока с валидным `HWND`.
unsafe extern "system" fn shell_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_SHELL_MESSAGE => {
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.drain_messages();
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.gfx.set_dpi(new_dpi);
                    let (w, h) = get_client_size(hwnd);
                    let _ = st.gfx.resize(w, h);
                    st.relayout_active_page();
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if width > 0 && height > 0 {
                SHELL_STATE.with(|cell| {
                    // `SetWindowPos` внутри `apply_fullscreen` / `WM_DPICHANGED` синхронно шлёт `WM_SIZE`
                    // при уже заимствованном `SHELL_STATE`; в этом случае размер обновляет сам вызывающий код.
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            let _ = st.gfx.resize(width, height);
                            st.relayout_active_page();
                            let _ = st.tick_and_render();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            SHELL_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if !st.is_fullscreen {
                            let work = get_work_area();
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                work.left,
                                work.top,
                                work.right - work.left,
                                work.bottom - work.top,
                                windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                            );
                            let (phys_w, phys_h) = get_client_size(hwnd);
                            let _ = st.gfx.resize(phys_w, phys_h);
                            st.relayout_active_page();
                        }
                    }
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            SHELL_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.ui_dirty = true;
                        let _ = st.tick_and_render();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let notches = raw_delta as f32 / WHEEL_DELTA as f32;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let pos = pointer_client_point(hwnd, lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::MouseWheel {
                        pos,
                        delta_x: 0.0,
                        delta_y: notches,
                    });
                }
            });
            LRESULT(0)
        }
        WM_MOUSEHWHEEL => {
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let notches = raw_delta as f32 / WHEEL_DELTA as f32;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let pos = pointer_client_point(hwnd, lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::MouseWheel {
                        pos,
                        delta_x: notches,
                        delta_y: 0.0,
                    });
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            let click_count = if msg == WM_LBUTTONDBLCLK { 2 } else { 1 };
            SetCapture(hwnd);
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.mouse_captured = true;
                    let pos = mouse_client_point(lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::PointerDown {
                        pos,
                        button: PointerButton::Primary,
                        kind: PointerKind::Mouse,
                        pointer_id: 0,
                        click_count,
                    });
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let pos = mouse_client_point(lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::PointerMove {
                        pos,
                        kind: PointerKind::Mouse,
                        pointer_id: 0,
                    });
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            let mut release = false;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.mouse_captured {
                        st.mouse_captured = false;
                        release = true;
                    }
                    let pos = mouse_client_point(lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::PointerUp {
                        pos,
                        button: PointerButton::Primary,
                        kind: PointerKind::Mouse,
                        pointer_id: 0,
                    });
                }
            });
            if release {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let pos = mouse_client_point(lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::PointerUp {
                        pos,
                        button: PointerButton::Secondary,
                        kind: PointerKind::Mouse,
                        pointer_id: 0,
                    });
                }
            });
            LRESULT(0)
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let button = if (xbtn & XBUTTON1_MASK) != 0 {
                PointerButton::Back
            } else {
                PointerButton::Forward
            };
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let pos = mouse_client_point(lparam, st.gfx.dpi_scale());
                    st.dispatch_input(InputEvent::PointerDown {
                        pos,
                        button,
                        kind: PointerKind::Mouse,
                        pointer_id: 0,
                        click_count: 1,
                    });
                }
            });
            LRESULT(1)
        }
        WM_CAPTURECHANGED => {
            SHELL_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.mouse_captured {
                            st.mouse_captured = false;
                            st.dispatch_input(InputEvent::PointerCancel { pointer_id: 0 });
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_POINTERDOWN => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            if let Some(kind) = pointer_kind_if_touch_or_pen(pointer_id) {
                SHELL_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if st.active_touch_id.is_none() {
                            st.active_touch_id = Some(pointer_id);
                            let pos = pointer_client_point(hwnd, lparam, st.gfx.dpi_scale());
                            st.dispatch_input(InputEvent::PointerDown {
                                pos,
                                button: PointerButton::Primary,
                                kind,
                                pointer_id,
                                click_count: 1,
                            });
                        }
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_POINTERUPDATE => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            let mut handled = false;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_touch_id == Some(pointer_id) {
                        let kind =
                            pointer_kind_if_touch_or_pen(pointer_id).unwrap_or(PointerKind::Touch);
                        let pos = pointer_client_point(hwnd, lparam, st.gfx.dpi_scale());
                        st.dispatch_input(InputEvent::PointerMove {
                            pos,
                            kind,
                            pointer_id,
                        });
                        handled = true;
                    }
                }
            });
            if handled {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_POINTERUP => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            let mut handled = false;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_touch_id == Some(pointer_id) {
                        st.active_touch_id = None;
                        let kind =
                            pointer_kind_if_touch_or_pen(pointer_id).unwrap_or(PointerKind::Touch);
                        let pos = pointer_client_point(hwnd, lparam, st.gfx.dpi_scale());
                        st.dispatch_input(InputEvent::PointerUp {
                            pos,
                            button: PointerButton::Primary,
                            kind,
                            pointer_id,
                        });
                        handled = true;
                    }
                }
            });
            if handled {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_POINTERCAPTURECHANGED => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_touch_id == Some(pointer_id) {
                        st.active_touch_id = None;
                        st.dispatch_input(InputEvent::PointerCancel { pointer_id });
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let repeat = (lparam.0 & (1 << 30)) != 0;
            let modifiers = Modifiers::current();
            // Alt+F4 оставляем стандартному обработчику Win32 (`WM_CLOSE`).
            if msg == WM_SYSKEYDOWN && vk == 0x73 && modifiers.alt {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.dispatch_input(InputEvent::KeyDown {
                        key: Key::from_vk(vk),
                        modifiers,
                        repeat,
                    });
                }
            });
            LRESULT(0)
        }
        WM_KEYUP => {
            let vk = wparam.0 as u16;
            let modifiers = Modifiers::current();
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.dispatch_input(InputEvent::KeyUp {
                        key: Key::from_vk(vk),
                        modifiers,
                    });
                }
            });
            LRESULT(0)
        }
        WM_CHAR => {
            let code_unit = wparam.0 as u16;
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if (0xD800..=0xDBFF).contains(&code_unit) {
                        st.pending_high_surrogate = Some(code_unit);
                        return;
                    }
                    let ch_opt = if (0xDC00..=0xDFFF).contains(&code_unit) {
                        st.pending_high_surrogate.take().and_then(|hi| {
                            char::decode_utf16([hi, code_unit])
                                .next()
                                .and_then(Result::ok)
                        })
                    } else {
                        st.pending_high_surrogate = None;
                        char::from_u32(code_unit as u32)
                    };
                    if let Some(ch) = ch_opt {
                        if !ch.is_control() {
                            st.dispatch_input(InputEvent::TextInput(ch.to_string()));
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => DefWindowProcW(hwnd, msg, wparam, lparam),
        WM_IME_COMPOSITION => {
            if (lparam.0 as usize & GCS_COMPSTR_BIT) != 0 {
                if let Some((text, cursor)) = query_ime_composition(hwnd) {
                    SHELL_STATE.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            st.dispatch_input(InputEvent::ImeComposition { text, cursor });
                        }
                    });
                }
            }
            // Оставляем `DefWindowProcW`, чтобы подтверждённый результат пришёл через `WM_CHAR`.
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_IME_ENDCOMPOSITION => {
            SHELL_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.dispatch_input(InputEvent::ImeEnd);
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            let timer_id = wparam.0;
            if timer_id == EXIT_TIMER_ID {
                let _ = KillTimer(hwnd, EXIT_TIMER_ID);
                let _ = DestroyWindow(hwnd);
            } else if timer_id == CARET_TICK_TIMER_ID {
                SHELL_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        let _ = st.tick_and_render();
                    }
                });
            } else if timer_id >= PAGE_TIMER_ID_BASE {
                let page_tid = (timer_id - PAGE_TIMER_ID_BASE) as u32;
                SHELL_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.with_active_page(|page, ctx| {
                            page.on_message(ctx, AppMessage::Timer(page_tid));
                        });
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, CARET_TICK_TIMER_ID);
            let _ = KillTimer(hwnd, EXIT_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
