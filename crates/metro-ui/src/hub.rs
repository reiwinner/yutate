//! Горизонтальный хаб в стиле Windows 8.1 Modern UI на Direct2D + DirectWrite + DirectComposition
//! (Задача 0.8, DECISIONS D-003).
//!
//! Архитектура (нативный путь приложений Windows 8.1 Modern UI):
//! - дерево визуалов DirectComposition (`IDCompositionDevice` + `IDCompositionSurface`, Windows 8.0+):
//!   - `bg_visual` (64×64 `#1D1D1D`, масштабирован до размера окна — 16 КБ);
//!   - `header_visual` (`width × 136`, рисуется один раз при старте и ресайзе);
//!   - `viewport_visual` (`SetClip2` по области хаба):
//!     - `scroll_visual` (при прокрутке меняется только `SetOffsetX2(-scroll_x)`):
//!       - 3 дочерних `section_visual` с поверхностями `2980 × 462` (≤ 4096, D3D 9_3):
//!         карточки плиток рисуются один раз, а по приходу каждой JPEG-миниатюры из WIC
//!         обновляется только один прямоугольник `280 × 222` через частичный `BeginDraw(Some(&rect))`;
//!     - 3 «липких» `section_header_visual` (`520 × 42`), сдвигаемых через `SetOffsetX2`;
//!   - `track_visual` + `thumb_visual` (индикатор прокрутки, сдвигается через `SetOffsetX2`);
//!   - `overlay_visual` (`430 × 54`, перерисовывается раз в 250 мс — 0,023 Мп вместо 0,98 Мп).
//! - Во время прокрутки Direct2D НЕ перерисовывает весь экран: DWM напрямую сдвигает предзапечённые
//!   поверхности секций на `Commit()`.
//! - Фоновый декод JPEG через WIC + ограниченные очереди + `PostMessageW`.
//! - Ввод: колесо мыши, перетаскивание мышью, `WM_POINTER` (палец / перо, Windows 8+), клавиатура.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{w, Interface, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual, DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    DCOMPOSITION_FRAME_STATISTICS,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::{ScreenToClient, ValidateRect};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT,
};
use windows::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_INFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageExtraInfo, GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PeekMessageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, IDC_ARROW, MSG, PM_REMOVE, PT_PEN, PT_TOUCH,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WHEEL_DELTA, WM_APP, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP,
    WM_POINTERUPDATE, WM_QUIT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP,
    WS_OVERLAPPEDWINDOW,
};

use crate::scroll::InertialScroller;
use crate::wic::DecodedBitmap;
use crate::{create_d3d11_device, driver_type_name, feature_level_name};

/// Целевые размеры миниатюры плитки (16:9, 1:1 с отрисовкой на 100% DPI).
pub const TILE_THUMB_WIDTH: u32 = 280;
pub const TILE_THUMB_HEIGHT: u32 = 158;

const TILE_W: u32 = TILE_THUMB_WIDTH;
const THUMB_H: u32 = TILE_THUMB_HEIGHT;
const TILE_TEXT_H: u32 = 64;
const TILE_H: u32 = THUMB_H + TILE_TEXT_H;
const TILE_GAP_X: u32 = 20;
const TILE_GAP_Y: u32 = 18;
const ROWS_PER_SECTION: usize = 2;
const SECTION_GRID_H: u32 = TILE_H * ROWS_PER_SECTION as u32 + TILE_GAP_Y;
const SECTION_GAP_X: f32 = 80.0;
const LEFT_MARGIN_X: f32 = 120.0;
const RIGHT_MARGIN_X: f32 = 120.0;
const HEADER_HEIGHT: u32 = 136;
const CONTENT_TOP_Y: f32 = HEADER_HEIGHT as f32;
const SECTION_HEADER_W: u32 = 520;
const SECTION_HEADER_H: u32 = 42;
const GRID_TOP_Y: f32 = CONTENT_TOP_Y + SECTION_HEADER_H as f32 + 10.0;
const OVERLAY_W: u32 = 430;
const OVERLAY_H: u32 = 54;
const SCROLLBAR_H: u32 = 5;

const MAX_UPLOADS_PER_FRAME: usize = 4;
const MAX_BENCH_FRAME_SAMPLES: usize = 4096;
const BENCH_WAIT_THUMBS_MAX_SEC: f64 = 6.0;
const BENCH_SWEEP_SPEED_PX_PER_SEC: f32 = 1800.0;

const EXIT_TIMER_ID: usize = 1;
const OVERLAY_TIMER_ID: usize = 2;
const WM_APP_TILE_READY: u32 = WM_APP + 1;

const MI_WP_SIGNATURE: usize = 0xFF51_5700;
const MI_WP_SIGNATURE_MASK: usize = 0xFFFF_FF00;

const BG_COLOR: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 29.0 / 255.0,
    g: 29.0 / 255.0,
    b: 29.0 / 255.0,
    a: 1.0,
};

const CARD_BG_COLOR: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.15,
    g: 0.15,
    b: 0.15,
    a: 1.0,
};

/// Потокобезопасный дескриптор пробуждения UI-потока при готовности декодированной плитки.
#[derive(Clone, Copy)]
pub struct UiWakeHandle {
    hwnd_raw: isize,
}

impl UiWakeHandle {
    /// Отправляет асинхронное уведомление `WM_APP_TILE_READY` в цикл сообщений UI-потока.
    pub fn wake_tile_ready(self) {
        let hwnd = HWND(self.hwnd_raw as *mut c_void);
        // SAFETY: `PostMessageW` потокобезопасен; если окно уже закрывается, вызов безвредно вернёт ошибку.
        let _ = unsafe { PostMessageW(hwnd, WM_APP_TILE_READY, WPARAM(0), LPARAM(0)) };
    }
}

/// Описание одной плитки в хабе.
#[derive(Debug, Clone)]
pub struct HubTileSpec {
    pub title: String,
    pub subtitle: String,
    pub duration_badge: String,
}

/// Описание одной секции хаба (20 плиток).
#[derive(Debug, Clone)]
pub struct HubSectionSpec {
    pub title: String,
    pub tiles: Vec<HubTileSpec>,
}

/// Готовый декодированный в фоне битмап миниатюры для конкретной плитки.
#[derive(Debug)]
pub struct HubDecodedTile {
    pub tile_global_idx: usize,
    pub bitmap: DecodedBitmap,
}

/// Локализованные подписи для оверлея производительности и памяти (AGENTS.md, правило 9).
#[derive(Debug, Clone)]
pub struct HubOverlayLabels {
    pub fps_label: String,
    pub ram_label: String,
    pub peak_label: String,
    pub tiles_label: String,
    pub hint_text: String,
    pub bench_tag: String,
}

/// Снимок памяти процесса (МиБ), получаемый через коллбэк из `platform`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemorySnapshot {
    pub working_set_mib: f64,
    pub peak_working_set_mib: f64,
    pub commit_mib: f64,
}

/// Конфигурация окна хаба (Задача 0.8).
pub struct HubWindowConfig {
    pub title: String,
    pub heading: String,
    pub subtitle_prefix: String,
    pub sections: Vec<HubSectionSpec>,
    pub overlay_labels: HubOverlayLabels,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
    pub bench_scroll: bool,
    pub tile_rx: mpsc::Receiver<HubDecodedTile>,
    pub on_wake_ready: Option<Box<dyn FnOnce(UiWakeHandle) + Send>>,
    pub query_memory: fn() -> Option<MemorySnapshot>,
}

/// Сводные метрики работы хаба и прокрутки для логов и отчёта 0.8.
#[derive(Debug, Clone)]
pub struct HubRunMetrics {
    pub driver: &'static str,
    pub feature_level: &'static str,
    pub alpha_ignore: bool,
    pub dcomp_rate_hz: f64,
    pub width: u32,
    pub height: u32,
    pub tiles_total: usize,
    pub tiles_loaded: usize,
    pub thumbs_load_ms: Option<u128>,
    pub total_frames: u64,
    pub scroll_frames: u64,
    pub scroll_duration_sec: f64,
    pub scroll_avg_fps: f64,
    pub scroll_min_fps_1s: f64,
    pub scroll_max_fps_1s: f64,
    pub avg_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub avg_draw_ms: f64,
    pub avg_present_ms: f64,
    pub mem_first_frame: Option<MemorySnapshot>,
    pub mem_after_thumbs: Option<MemorySnapshot>,
    pub mem_end: Option<MemorySnapshot>,
}

struct TileMeta {
    section_idx: usize,
    local_idx: usize,
    title_layout: IDWriteTextLayout,
    subtitle_layout: IDWriteTextLayout,
    badge_layout: IDWriteTextLayout,
    badge_width: f32,
    has_thumb: bool,
}

struct SectionLayer {
    _visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    header_visual: IDCompositionVisual,
    _header_surface: IDCompositionSurface,
    start_x: f32,
    width: f32,
}

struct FpsTracker {
    window_start: Instant,
    window_frames: u32,
    current_fps: f64,
    last_frame_ms: f64,
    total_frames: u64,
    scroll_frames: u64,
    scroll_elapsed_sec: f64,
    scroll_min_fps_1s: f64,
    scroll_max_fps_1s: f64,
    frame_times_ms: Vec<f32>,
    draw_ms_sum: f64,
    present_ms_sum: f64,
    profile_frames: u64,
}

impl FpsTracker {
    fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            window_frames: 0,
            current_fps: 0.0,
            last_frame_ms: 0.0,
            total_frames: 0,
            scroll_frames: 0,
            scroll_elapsed_sec: 0.0,
            scroll_min_fps_1s: f64::INFINITY,
            scroll_max_fps_1s: 0.0,
            frame_times_ms: Vec::with_capacity(512),
            draw_ms_sum: 0.0,
            present_ms_sum: 0.0,
            profile_frames: 0,
        }
    }

    fn record_frame(
        &mut self,
        now: Instant,
        dt_sec: f64,
        draw_ms: f64,
        present_ms: f64,
        is_scrolling: bool,
    ) {
        self.total_frames += 1;
        self.window_frames += 1;
        let dt_ms = dt_sec * 1000.0;
        self.last_frame_ms = dt_ms;

        if is_scrolling {
            self.scroll_frames += 1;
            self.scroll_elapsed_sec += dt_sec;
            self.draw_ms_sum += draw_ms;
            self.present_ms_sum += present_ms;
            self.profile_frames += 1;
            if self.frame_times_ms.len() < MAX_BENCH_FRAME_SAMPLES {
                self.frame_times_ms.push(dt_ms as f32);
            }
        }

        let elapsed = now
            .saturating_duration_since(self.window_start)
            .as_secs_f64();
        if elapsed >= 0.5 {
            let fps = self.window_frames as f64 / elapsed;
            self.current_fps = fps;
            if is_scrolling && self.scroll_frames > 15 {
                if fps < self.scroll_min_fps_1s {
                    self.scroll_min_fps_1s = fps;
                }
                if fps > self.scroll_max_fps_1s {
                    self.scroll_max_fps_1s = fps;
                }
            }
            self.window_start = now;
            self.window_frames = 0;
        }
    }

    fn p95_frame_ms(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.frame_times_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let idx = ((sorted.len() as f64) * 0.95).ceil() as usize;
        let idx = idx.saturating_sub(1).min(sorted.len() - 1);
        sorted[idx] as f64
    }

    fn avg_frame_ms(&self) -> f64 {
        if self.frame_times_ms.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.frame_times_ms.iter().map(|&v| v as f64).sum();
        sum / self.frame_times_ms.len() as f64
    }

    fn avg_draw_ms(&self) -> f64 {
        if self.profile_frames == 0 {
            0.0
        } else {
            self.draw_ms_sum / self.profile_frames as f64
        }
    }

    fn avg_present_ms(&self) -> f64 {
        if self.profile_frames == 0 {
            0.0
        } else {
            self.present_ms_sum / self.profile_frames as f64
        }
    }
}

struct HubState {
    hwnd: HWND,
    _d3d_device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _root_visual: IDCompositionVisual,
    bg_visual: IDCompositionVisual,
    _bg_surface: IDCompositionSurface,
    header_visual: IDCompositionVisual,
    header_surface: IDCompositionSurface,
    viewport_visual: IDCompositionVisual,
    scroll_visual: IDCompositionVisual,
    track_visual: IDCompositionVisual,
    _track_surface: IDCompositionSurface,
    thumb_visual: IDCompositionVisual,
    _thumb_surface: IDCompositionSurface,
    overlay_visual: IDCompositionVisual,
    overlay_surface: IDCompositionSurface,
    surface_alpha_ignore: bool,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    dwrite_factory: IDWriteFactory,
    overlay_format: IDWriteTextFormat,
    heading_layout: IDWriteTextLayout,
    subtitle_layout: IDWriteTextLayout,
    hint_layout: IDWriteTextLayout,
    text_brush: ID2D1SolidColorBrush,
    muted_brush: ID2D1SolidColorBrush,
    accent_brush: ID2D1SolidColorBrush,
    card_brush: ID2D1SolidColorBrush,
    placeholder_brush: ID2D1SolidColorBrush,
    overlay_bg_brush: ID2D1SolidColorBrush,
    sections: Vec<SectionLayer>,
    tiles: Vec<TileMeta>,
    total_content_width: f32,
    scroller: InertialScroller,
    tile_rx: mpsc::Receiver<HubDecodedTile>,
    tiles_loaded: usize,
    started_at: Instant,
    thumbs_load_ms: Option<u128>,
    mem_first_frame: Option<MemorySnapshot>,
    mem_after_thumbs: Option<MemorySnapshot>,
    last_mem: MemorySnapshot,
    last_mem_poll: Instant,
    last_overlay_update: Instant,
    query_memory: fn() -> Option<MemorySnapshot>,
    overlay_labels: HubOverlayLabels,
    bench_scroll: bool,
    bench_active: bool,
    bench_dir: f32,
    active_pointer_id: Option<u32>,
    mouse_dragging: bool,
    fps: FpsTracker,
    last_render: Instant,
    last_dcomp_frame_time: i64,
    width: u32,
    height: u32,
    driver: &'static str,
    feature_level: &'static str,
    needs_commit: bool,
}

impl HubState {
    fn create(hwnd: HWND, config: HubWindowConfig) -> Result<Self, String> {
        let (width, height) = get_client_size(hwnd);
        let (d3d_device, driver_type, feature_level) =
            create_d3d11_device(config.force_warp, config.max_feature_level_9_3)?;

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("QueryInterface IDXGIDevice failed: {e}"))?;

        // SAFETY: DirectComposition доступен с Windows 8.0; `dxgi_device` и `hwnd` валидны.
        let (dcomp_device, dcomp_target, root_visual) = unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?;
            let target: IDCompositionTarget = device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("IDCompositionDevice::CreateTargetForHwnd failed: {e}"))?;
            let root: IDCompositionVisual = device
                .CreateVisual()
                .map_err(|e| format!("IDCompositionDevice::CreateVisual(root) failed: {e}"))?;
            target
                .SetRoot(&root)
                .map_err(|e| format!("IDCompositionTarget::SetRoot failed: {e}"))?;
            (device, target, root)
        };

        // SAFETY: Direct2D 1.1 (`ID2D1Factory1`, `ID2D1Device`, `ID2D1DeviceContext`) доступен с Windows 8.
        let (d2d_factory, d2d_device, d2d_context) = unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
            let device: ID2D1Device = factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| format!("ID2D1Factory1::CreateDevice failed: {e}"))?;
            let context: ID2D1DeviceContext = device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("ID2D1Device::CreateDeviceContext failed: {e}"))?;
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            (factory, device, context)
        };

        let driver_name = driver_type_name(driver_type);
        let level_name = feature_level_name(feature_level);

        // SAFETY: создаём статические кисти Direct2D.
        let (
            text_brush,
            muted_brush,
            accent_brush,
            card_brush,
            placeholder_brush,
            overlay_bg_brush,
            track_bg_brush,
        ) = unsafe {
            let mk = |r, g, b, a| -> Result<ID2D1SolidColorBrush, String> {
                d2d_context
                    .CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None)
                    .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))
            };
            (
                mk(1.0, 1.0, 1.0, 1.0)?,
                mk(0.68, 0.68, 0.68, 1.0)?,
                mk(0.0, 0.47, 0.84, 1.0)?,
                mk(0.15, 0.15, 0.15, 1.0)?,
                mk(0.21, 0.21, 0.21, 1.0)?,
                mk(0.04, 0.04, 0.04, 0.86)?,
                mk(0.24, 0.24, 0.24, 1.0)?,
            )
        };

        // Проверяем поддержку непрозрачных поверхностей `DXGI_ALPHA_MODE_IGNORE` (быстрее в DWM).
        let (bg_surface, surface_alpha_ignore) = create_dcomp_surface_auto(&dcomp_device, 64, 64)?;
        draw_dcomp_surface(
            &d2d_context,
            &bg_surface,
            surface_alpha_ignore,
            None,
            |ctx| {
                // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                unsafe { ctx.Clear(Some(&BG_COLOR)) };
            },
        )?;

        // SAFETY: DirectWrite доступен с Windows 7.
        let (
            dwrite_factory,
            overlay_format,
            heading_layout,
            subtitle_layout,
            hint_layout,
            sections,
            tiles,
            total_content_width,
        ) = unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

            let heading_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_LIGHT,
                38.0 * 96.0 / 72.0,
            )?;
            let section_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_LIGHT,
                20.0 * 96.0 / 72.0,
            )?;
            let subtitle_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_REGULAR,
                10.5 * 96.0 / 72.0,
            )?;
            let tile_title_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_REGULAR,
                10.5 * 96.0 / 72.0,
            )?;
            tile_title_fmt
                .SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)
                .map_err(|e| format!("SetWordWrapping(tile_title) failed: {e}"))?;
            let ellipsis = factory
                .CreateEllipsisTrimmingSign(&tile_title_fmt)
                .map_err(|e| format!("CreateEllipsisTrimmingSign failed: {e}"))?;
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            tile_title_fmt
                .SetTrimming(&trim, &ellipsis)
                .map_err(|e| format!("SetTrimming(tile_title) failed: {e}"))?;

            let tile_sub_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_REGULAR,
                9.0 * 96.0 / 72.0,
            )?;
            tile_sub_fmt
                .SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
                .map_err(|e| format!("SetWordWrapping(tile_sub) failed: {e}"))?;
            let sub_ellipsis = factory
                .CreateEllipsisTrimmingSign(&tile_sub_fmt)
                .map_err(|e| format!("CreateEllipsisTrimmingSign(sub) failed: {e}"))?;
            tile_sub_fmt
                .SetTrimming(&trim, &sub_ellipsis)
                .map_err(|e| format!("SetTrimming(tile_sub) failed: {e}"))?;

            let badge_fmt = create_text_format(
                &factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                8.5 * 96.0 / 72.0,
            )?;
            badge_fmt
                .SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
                .map_err(|e| format!("SetWordWrapping(badge) failed: {e}"))?;

            let overlay_fmt = create_text_format(
                &factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_REGULAR,
                10.0 * 96.0 / 72.0,
            )?;
            overlay_fmt
                .SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
                .map_err(|e| format!("SetWordWrapping(overlay) failed: {e}"))?;
            let _ = overlay_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);

            let heading_layout =
                create_text_layout(&factory, &config.heading, &heading_fmt, 700.0, 64.0)?;
            let mode_suffix = if config.bench_scroll {
                format!(" · {}", config.overlay_labels.bench_tag)
            } else {
                String::new()
            };
            let subtitle_text = format!(
                "{} · {} · Direct3D {}{mode_suffix}",
                config.subtitle_prefix, driver_name, level_name
            );
            let subtitle_layout =
                create_text_layout(&factory, &subtitle_text, &subtitle_fmt, 720.0, 26.0)?;
            let hint_layout = create_text_layout(
                &factory,
                &config.overlay_labels.hint_text,
                &tile_sub_fmt,
                720.0,
                22.0,
            )?;

            let mut sections = Vec::with_capacity(config.sections.len());
            let mut tiles = Vec::new();
            let mut cursor_x = LEFT_MARGIN_X;

            for (sec_idx, sec) in config.sections.iter().enumerate() {
                let cols = sec.tiles.len().div_ceil(ROWS_PER_SECTION).max(1) as u32;
                let sec_w_u32 = (cols * TILE_W + cols.saturating_sub(1) * TILE_GAP_X).min(4096);
                let sec_w = sec_w_u32 as f32;

                // Поверхность заголовка секции (`520×42`, рисуется один раз).
                let header_surface = create_dcomp_surface(
                    &dcomp_device,
                    SECTION_HEADER_W,
                    SECTION_HEADER_H,
                    surface_alpha_ignore,
                )?;
                let sec_header_layout = create_text_layout(
                    &factory,
                    &sec.title,
                    &section_fmt,
                    SECTION_HEADER_W as f32,
                    SECTION_HEADER_H as f32,
                )?;
                draw_dcomp_surface(
                    &d2d_context,
                    &header_surface,
                    surface_alpha_ignore,
                    None,
                    |ctx| {
                        ctx.Clear(Some(&BG_COLOR));
                        ctx.DrawTextLayout(
                            D2D_POINT_2F { x: 0.0, y: 0.0 },
                            &sec_header_layout,
                            &text_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    },
                )?;
                let header_visual = dcomp_device
                    .CreateVisual()
                    .map_err(|e| format!("CreateVisual(section header) failed: {e}"))?;
                header_visual
                    .SetContent(&header_surface)
                    .map_err(|e| format!("SetContent(section header) failed: {e}"))?;
                header_visual
                    .SetOffsetY2(CONTENT_TOP_Y)
                    .map_err(|e| format!("SetOffsetY2(section header) failed: {e}"))?;

                // Поверхность сетки 20 плиток секции (`2980×462`, строго ≤ 4096 для D3D 9_3).
                let grid_surface = create_dcomp_surface(
                    &dcomp_device,
                    sec_w_u32,
                    SECTION_GRID_H,
                    surface_alpha_ignore,
                )?;

                let first_tile_in_sec = tiles.len();
                for (local_idx, t) in sec.tiles.iter().enumerate() {
                    let title_layout = create_text_layout(
                        &factory,
                        &t.title,
                        &tile_title_fmt,
                        (TILE_W - 16) as f32,
                        36.0,
                    )?;
                    let subtitle_layout = create_text_layout(
                        &factory,
                        &t.subtitle,
                        &tile_sub_fmt,
                        (TILE_W - 16) as f32,
                        18.0,
                    )?;
                    let badge_layout =
                        create_text_layout(&factory, &t.duration_badge, &badge_fmt, 80.0, 18.0)?;
                    let badge_w = (t.duration_badge.len() as f32 * 6.5 + 10.0).clamp(32.0, 66.0);
                    tiles.push(TileMeta {
                        section_idx: sec_idx,
                        local_idx,
                        title_layout,
                        subtitle_layout,
                        badge_layout,
                        badge_width: badge_w,
                        has_thumb: false,
                    });
                }

                // Первичная отрисовка сетки секции (заглушки + текст всех 20 карточек за один проход).
                let sec_tiles_slice = &tiles[first_tile_in_sec..];
                draw_dcomp_surface(
                    &d2d_context,
                    &grid_surface,
                    surface_alpha_ignore,
                    None,
                    |ctx| {
                        ctx.Clear(Some(&BG_COLOR));
                        for tm in sec_tiles_slice {
                            let (tx, ty) = tile_local_origin(tm.local_idx);
                            draw_tile_in_surface(
                                ctx,
                                tx as f32,
                                ty as f32,
                                None,
                                tm,
                                &card_brush,
                                &placeholder_brush,
                                &overlay_bg_brush,
                                &text_brush,
                                &muted_brush,
                            );
                        }
                    },
                )?;

                let sec_visual = dcomp_device
                    .CreateVisual()
                    .map_err(|e| format!("CreateVisual(section) failed: {e}"))?;
                let _ = sec_visual.SetBitmapInterpolationMode(
                    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                );
                sec_visual
                    .SetContent(&grid_surface)
                    .map_err(|e| format!("SetContent(section) failed: {e}"))?;
                sec_visual
                    .SetOffsetX2(cursor_x)
                    .map_err(|e| format!("SetOffsetX2(section) failed: {e}"))?;
                sec_visual
                    .SetOffsetY2(GRID_TOP_Y)
                    .map_err(|e| format!("SetOffsetY2(section) failed: {e}"))?;

                sections.push(SectionLayer {
                    _visual: sec_visual,
                    surface: grid_surface,
                    header_visual,
                    _header_surface: header_surface,
                    start_x: cursor_x,
                    width: sec_w,
                });
                cursor_x += sec_w + SECTION_GAP_X;
            }

            let total_w = (cursor_x - SECTION_GAP_X + RIGHT_MARGIN_X).max(width as f32);
            (
                factory,
                overlay_fmt,
                heading_layout,
                subtitle_layout,
                hint_layout,
                sections,
                tiles,
                total_w,
            )
        };

        // Поверхность шапки, полосы прокрутки и оверлея FPS/ОЗУ.
        let header_surface = create_dcomp_surface(
            &dcomp_device,
            width.min(4096),
            HEADER_HEIGHT,
            surface_alpha_ignore,
        )?;
        paint_header_surface(
            &d2d_context,
            &header_surface,
            surface_alpha_ignore,
            width,
            &accent_brush,
            &text_brush,
            &muted_brush,
            &heading_layout,
            &subtitle_layout,
            &hint_layout,
        )?;

        let track_surface =
            create_dcomp_surface(&dcomp_device, 64, SCROLLBAR_H, surface_alpha_ignore)?;
        draw_dcomp_surface(
            &d2d_context,
            &track_surface,
            surface_alpha_ignore,
            None,
            |ctx| {
                // SAFETY: контекст активен.
                unsafe {
                    ctx.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: 64.0,
                            bottom: SCROLLBAR_H as f32,
                        },
                        &track_bg_brush,
                    );
                }
            },
        )?;

        let thumb_surface =
            create_dcomp_surface(&dcomp_device, 64, SCROLLBAR_H, surface_alpha_ignore)?;
        draw_dcomp_surface(
            &d2d_context,
            &thumb_surface,
            surface_alpha_ignore,
            None,
            |ctx| {
                // SAFETY: контекст активен.
                unsafe {
                    ctx.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: 64.0,
                            bottom: SCROLLBAR_H as f32,
                        },
                        &accent_brush,
                    );
                }
            },
        )?;

        let overlay_surface =
            create_dcomp_surface(&dcomp_device, OVERLAY_W, OVERLAY_H, surface_alpha_ignore)?;

        // Сборка дерева визуалов DirectComposition.
        // Важно (MSDN IDCompositionVisual::AddVisual): при `referenceVisual == None`
        // `insertAbove = false` добавляет визуал ПОВЕРХ существующих детей (а `true` — под них).
        // SAFETY: все визуалы созданы тем же `dcomp_device`.
        let (
            bg_visual,
            header_visual,
            viewport_visual,
            scroll_visual,
            track_visual,
            thumb_visual,
            overlay_visual,
        ) = unsafe {
            let bg_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(bg) failed: {e}"))?;
            bg_v.SetContent(&bg_surface)
                .map_err(|e| format!("SetContent(bg) failed: {e}"))?;
            root_visual
                .AddVisual(&bg_v, false, None)
                .map_err(|e| format!("AddVisual(bg) failed: {e}"))?;

            let vp_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(viewport) failed: {e}"))?;
            let scroll_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(scroll) failed: {e}"))?;
            for sec in &sections {
                scroll_v
                    .AddVisual(&sec._visual, false, None)
                    .map_err(|e| format!("AddVisual(section) failed: {e}"))?;
            }
            vp_v.AddVisual(&scroll_v, false, None)
                .map_err(|e| format!("AddVisual(scroll) failed: {e}"))?;
            for sec in &sections {
                vp_v.AddVisual(&sec.header_visual, false, None)
                    .map_err(|e| format!("AddVisual(section header) failed: {e}"))?;
            }
            root_visual
                .AddVisual(&vp_v, false, None)
                .map_err(|e| format!("AddVisual(viewport) failed: {e}"))?;

            let hdr_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(header) failed: {e}"))?;
            hdr_v
                .SetContent(&header_surface)
                .map_err(|e| format!("SetContent(header) failed: {e}"))?;
            root_visual
                .AddVisual(&hdr_v, false, None)
                .map_err(|e| format!("AddVisual(header) failed: {e}"))?;

            let trk_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(track) failed: {e}"))?;
            trk_v
                .SetContent(&track_surface)
                .map_err(|e| format!("SetContent(track) failed: {e}"))?;
            root_visual
                .AddVisual(&trk_v, false, None)
                .map_err(|e| format!("AddVisual(track) failed: {e}"))?;

            let thm_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(thumb) failed: {e}"))?;
            thm_v
                .SetContent(&thumb_surface)
                .map_err(|e| format!("SetContent(thumb) failed: {e}"))?;
            root_visual
                .AddVisual(&thm_v, false, None)
                .map_err(|e| format!("AddVisual(thumb) failed: {e}"))?;

            let ov_v = dcomp_device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(overlay) failed: {e}"))?;
            ov_v.SetContent(&overlay_surface)
                .map_err(|e| format!("SetContent(overlay) failed: {e}"))?;
            root_visual
                .AddVisual(&ov_v, false, None)
                .map_err(|e| format!("AddVisual(overlay) failed: {e}"))?;

            (bg_v, hdr_v, vp_v, scroll_v, trk_v, thm_v, ov_v)
        };

        let max_offset = (total_content_width - width as f32).max(0.0);
        let now = Instant::now();
        let initial_mem = (config.query_memory)().unwrap_or_default();

        let st = Self {
            hwnd,
            _d3d_device: d3d_device,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _root_visual: root_visual,
            bg_visual,
            _bg_surface: bg_surface,
            header_visual,
            header_surface,
            viewport_visual,
            scroll_visual,
            track_visual,
            _track_surface: track_surface,
            thumb_visual,
            _thumb_surface: thumb_surface,
            overlay_visual,
            overlay_surface,
            surface_alpha_ignore,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_context,
            dwrite_factory,
            overlay_format,
            heading_layout,
            subtitle_layout,
            hint_layout,
            text_brush,
            muted_brush,
            accent_brush,
            card_brush,
            placeholder_brush,
            overlay_bg_brush,
            sections,
            tiles,
            total_content_width,
            scroller: InertialScroller::new(max_offset),
            tile_rx: config.tile_rx,
            tiles_loaded: 0,
            started_at: now,
            thumbs_load_ms: None,
            mem_first_frame: None,
            mem_after_thumbs: None,
            last_mem: initial_mem,
            last_mem_poll: now,
            last_overlay_update: now,
            query_memory: config.query_memory,
            overlay_labels: config.overlay_labels,
            bench_scroll: config.bench_scroll,
            bench_active: false,
            bench_dir: 1.0,
            active_pointer_id: None,
            mouse_dragging: false,
            fps: FpsTracker::new(now),
            last_render: now,
            last_dcomp_frame_time: 0,
            width,
            height,
            driver: driver_name,
            feature_level: level_name,
            needs_commit: true,
        };

        st.apply_viewport_layout()?;
        st.repaint_overlay()?;
        st.update_scroll_visuals()?;
        Ok(st)
    }

    fn apply_viewport_layout(&self) -> Result<(), String> {
        let w = self.width as f32;
        let h = self.height as f32;
        let bg_scale = Matrix3x2 {
            M11: w / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: h / 64.0,
            M31: 0.0,
            M32: 0.0,
        };
        let clip_rect = D2D_RECT_F {
            left: 0.0,
            top: CONTENT_TOP_Y,
            right: w,
            bottom: (h - 22.0).max(CONTENT_TOP_Y + 1.0),
        };
        let track_left = LEFT_MARGIN_X;
        let track_right = (w - RIGHT_MARGIN_X).max(track_left + 100.0);
        let track_w = track_right - track_left;
        let track_y = (h - 14.0).max(0.0);
        let track_scale = Matrix3x2 {
            M11: track_w / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        };
        let ratio = (w / self.total_content_width).clamp(0.06, 1.0);
        let thumb_w = track_w * ratio;
        let thumb_scale = Matrix3x2 {
            M11: thumb_w / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        };
        let ov_x = (w - OVERLAY_W as f32 - 24.0).max(16.0);

        // SAFETY: все визуалы валидны на UI-потоке.
        unsafe {
            self.bg_visual
                .SetTransform2(&bg_scale)
                .map_err(|e| format!("SetTransform2(bg) failed: {e}"))?;
            self.viewport_visual
                .SetClip2(&clip_rect)
                .map_err(|e| format!("SetClip2(viewport) failed: {e}"))?;
            self.track_visual
                .SetOffsetX2(track_left)
                .map_err(|e| format!("SetOffsetX2(track) failed: {e}"))?;
            self.track_visual
                .SetOffsetY2(track_y)
                .map_err(|e| format!("SetOffsetY2(track) failed: {e}"))?;
            self.track_visual
                .SetTransform2(&track_scale)
                .map_err(|e| format!("SetTransform2(track) failed: {e}"))?;
            self.thumb_visual
                .SetOffsetY2(track_y)
                .map_err(|e| format!("SetOffsetY2(thumb) failed: {e}"))?;
            self.thumb_visual
                .SetTransform2(&thumb_scale)
                .map_err(|e| format!("SetTransform2(thumb) failed: {e}"))?;
            self.overlay_visual
                .SetOffsetX2(ov_x)
                .map_err(|e| format!("SetOffsetX2(overlay) failed: {e}"))?;
            self.overlay_visual
                .SetOffsetY2(18.0)
                .map_err(|e| format!("SetOffsetY2(overlay) failed: {e}"))?;
        }
        Ok(())
    }

    fn update_scroll_visuals(&self) -> Result<(), String> {
        let w = self.width as f32;
        let scroll_x = self.scroller.offset_x();
        let track_left = LEFT_MARGIN_X;
        let track_right = (w - RIGHT_MARGIN_X).max(track_left + 100.0);
        let track_w = track_right - track_left;
        let ratio = (w / self.total_content_width).clamp(0.06, 1.0);
        let thumb_w = track_w * ratio;
        let max_off = self.scroller.max_offset_x().max(1.0);
        let progress = (scroll_x / max_off).clamp(0.0, 1.0);
        let thumb_left = track_left + (track_w - thumb_w) * progress;

        // SAFETY: обновляем только смещения визуалов DirectComposition без перерисовки пикселей.
        unsafe {
            self.scroll_visual
                .SetOffsetX2(-scroll_x.floor())
                .map_err(|e| format!("SetOffsetX2(scroll) failed: {e}"))?;
            self.thumb_visual
                .SetOffsetX2(thumb_left)
                .map_err(|e| format!("SetOffsetX2(thumb) failed: {e}"))?;
            for sec in &self.sections {
                let sec_left = sec.start_x - scroll_x;
                let sec_right = sec_left + sec.width;
                let sticky_x = sec_left
                    .max(LEFT_MARGIN_X)
                    .min((sec_right - 260.0).max(sec_left));
                sec.header_visual
                    .SetOffsetX2(sticky_x.floor())
                    .map_err(|e| format!("SetOffsetX2(section header) failed: {e}"))?;
            }
        }
        Ok(())
    }

    fn repaint_overlay(&self) -> Result<(), String> {
        let text = format_overlay_text(
            &self.overlay_labels,
            self.fps.current_fps,
            self.fps.last_frame_ms,
            self.last_mem,
            self.tiles_loaded,
            self.tiles.len(),
        );
        // SAFETY: `dwrite_factory` и `overlay_format` валидны.
        let layout = unsafe {
            create_text_layout(
                &self.dwrite_factory,
                &text,
                &self.overlay_format,
                (OVERLAY_W - 22) as f32,
                (OVERLAY_H - 12) as f32,
            )?
        };
        let ov_bg = D2D1_COLOR_F {
            r: 0.04,
            g: 0.04,
            b: 0.04,
            a: 1.0,
        };
        draw_dcomp_surface(
            &self.d2d_context,
            &self.overlay_surface,
            self.surface_alpha_ignore,
            None,
            |ctx| {
                // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                unsafe {
                    ctx.Clear(Some(&ov_bg));
                    ctx.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: 3.0,
                            bottom: OVERLAY_H as f32,
                        },
                        &self.accent_brush,
                    );
                    ctx.DrawTextLayout(
                        D2D_POINT_2F { x: 10.0, y: 8.0 },
                        &layout,
                        &self.text_brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            },
        )
    }

    fn drain_decoded_tiles(&mut self, max_count: usize) -> usize {
        let mut uploaded = 0usize;
        while uploaded < max_count {
            match self.tile_rx.try_recv() {
                Ok(decoded) => {
                    if let Some(tile) = self.tiles.get_mut(decoded.tile_global_idx) {
                        if let Ok(thumb_bmp) = create_d2d_bitmap(&self.d2d_context, &decoded.bitmap)
                        {
                            let sec = &self.sections[tile.section_idx];
                            let (tx, ty) = tile_local_origin(tile.local_idx);
                            let update_rect = RECT {
                                left: tx as i32,
                                top: ty as i32,
                                right: (tx + TILE_W) as i32,
                                bottom: (ty + TILE_H) as i32,
                            };
                            let draw_res = draw_dcomp_surface(
                                &self.d2d_context,
                                &sec.surface,
                                self.surface_alpha_ignore,
                                Some(&update_rect),
                                |ctx| {
                                    // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                                    unsafe {
                                        draw_tile_in_surface(
                                            ctx,
                                            tx as f32,
                                            ty as f32,
                                            Some(&thumb_bmp),
                                            tile,
                                            &self.card_brush,
                                            &self.placeholder_brush,
                                            &self.overlay_bg_brush,
                                            &self.text_brush,
                                            &self.muted_brush,
                                        );
                                    }
                                },
                            );
                            if draw_res.is_ok() {
                                if !tile.has_thumb {
                                    tile.has_thumb = true;
                                    self.tiles_loaded += 1;
                                }
                                uploaded += 1;
                                self.needs_commit = true;
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
            }
        }

        if self.thumbs_load_ms.is_none()
            && !self.tiles.is_empty()
            && self.tiles_loaded >= self.tiles.len()
        {
            self.thumbs_load_ms = Some(self.started_at.elapsed().as_millis());
            self.mem_after_thumbs = (self.query_memory)();
            if let Some(m) = self.mem_after_thumbs {
                self.last_mem = m;
            }
            let _ = self.repaint_overlay();
        }
        uploaded
    }

    fn update_bench_scroll(&mut self, now: Instant) {
        if !self.bench_scroll {
            return;
        }
        if !self.bench_active {
            let all_loaded = !self.tiles.is_empty() && self.tiles_loaded >= self.tiles.len();
            let waited_enough = now.saturating_duration_since(self.started_at).as_secs_f64()
                >= BENCH_WAIT_THUMBS_MAX_SEC;
            if all_loaded || waited_enough {
                self.bench_active = true;
                self.scroller.add_velocity(BENCH_SWEEP_SPEED_PX_PER_SEC);
            }
            return;
        }

        let max_off = self.scroller.max_offset_x();
        if max_off <= 1.0 {
            return;
        }
        let off = self.scroller.offset_x();
        if self.bench_dir > 0.0 && off >= max_off - 40.0 {
            self.bench_dir = -1.0;
        } else if self.bench_dir < 0.0 && off <= 40.0 {
            self.bench_dir = 1.0;
        }
        let target_v = self.bench_dir * BENCH_SWEEP_SPEED_PX_PER_SEC;
        let dv = (target_v - self.scroller.velocity_x()) * 0.25;
        self.scroller.add_velocity(dv);
    }

    fn is_animating(&self) -> bool {
        self.scroller.is_moving() || self.bench_scroll || self.needs_commit
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        self.width = width;
        self.height = height;
        self.scroller
            .set_max_offset((self.total_content_width - width as f32).max(0.0));

        self.header_surface = create_dcomp_surface(
            &self.dcomp_device,
            width.min(4096),
            HEADER_HEIGHT,
            self.surface_alpha_ignore,
        )?;
        paint_header_surface(
            &self.d2d_context,
            &self.header_surface,
            self.surface_alpha_ignore,
            width,
            &self.accent_brush,
            &self.text_brush,
            &self.muted_brush,
            &self.heading_layout,
            &self.subtitle_layout,
            &self.hint_layout,
        )?;
        // SAFETY: обновляем содержимое `header_visual` и пересчитываем раскладку.
        unsafe {
            self.header_visual
                .SetContent(&self.header_surface)
                .map_err(|e| format!("SetContent(header resize) failed: {e}"))?;
        }
        self.apply_viewport_layout()?;
        self.update_scroll_visuals()?;
        self.needs_commit = true;
        Ok(())
    }

    fn tick_and_commit(&mut self) -> Result<(), String> {
        let now = Instant::now();
        let dt_sec = now
            .saturating_duration_since(self.last_render)
            .as_secs_f64();
        self.last_render = now;

        let t_draw_start = Instant::now();
        let uploaded = self.drain_decoded_tiles(MAX_UPLOADS_PER_FRAME);
        self.update_bench_scroll(now);
        let scrolling = self.scroller.step(dt_sec as f32) || self.bench_active;

        let mut overlay_dirty = uploaded > 0;
        if now
            .saturating_duration_since(self.last_mem_poll)
            .as_secs_f64()
            >= 0.5
        {
            if let Some(m) = (self.query_memory)() {
                self.last_mem = m;
            }
            self.last_mem_poll = now;
            overlay_dirty = true;
        }
        if overlay_dirty
            || now
                .saturating_duration_since(self.last_overlay_update)
                .as_secs_f64()
                >= 0.25
        {
            self.repaint_overlay()?;
            self.last_overlay_update = now;
        }

        self.update_scroll_visuals()?;
        let t_commit_start = Instant::now();

        // SAFETY: фиксируем батч смещений в DirectComposition и ждём реального кадра DWM.
        unsafe {
            self.dcomp_device
                .Commit()
                .map_err(|e| format!("IDCompositionDevice::Commit failed: {e}"))?;
            self.dcomp_device
                .WaitForCommitCompletion()
                .map_err(|e| format!("IDCompositionDevice::WaitForCommitCompletion failed: {e}"))?;
        }

        // Синхронизируемся с реальным кадровым интервалом DWM (`GetFrameStatistics`), чтобы не
        // крутить пустые кадры быстрее частоты обновления экрана.
        let mut stats = DCOMPOSITION_FRAME_STATISTICS::default();
        // SAFETY: `GetFrameStatistics` доступен в `dcomp.dll` с Windows 8.0.
        if unsafe { self.dcomp_device.GetFrameStatistics(&mut stats) }.is_ok()
            && stats.timeFrequency > 0
        {
            if stats.lastFrameTime == self.last_dcomp_frame_time
                && stats.nextEstimatedFrameTime > stats.currentTime
            {
                let remain_ticks = stats.nextEstimatedFrameTime - stats.currentTime;
                let remain_us = ((remain_ticks as f64 / stats.timeFrequency as f64) * 1_000_000.0)
                    .clamp(0.0, 20_000.0) as u64;
                if remain_us > 1000 {
                    thread::sleep(Duration::from_micros(remain_us));
                }
            }
            self.last_dcomp_frame_time = stats.lastFrameTime;
        }

        let t_done = Instant::now();
        self.needs_commit = false;

        let draw_ms = t_commit_start
            .saturating_duration_since(t_draw_start)
            .as_secs_f64()
            * 1000.0;
        let present_ms = t_done
            .saturating_duration_since(t_commit_start)
            .as_secs_f64()
            * 1000.0;
        let frame_dt = if self.fps.total_frames == 0 {
            0.016
        } else {
            dt_sec.max(0.0005)
        };
        self.fps
            .record_frame(t_done, frame_dt, draw_ms, present_ms, scrolling);
        Ok(())
    }

    fn summary(&self) -> HubRunMetrics {
        let scroll_avg_fps = if self.fps.scroll_elapsed_sec > 0.0 {
            self.fps.scroll_frames as f64 / self.fps.scroll_elapsed_sec
        } else {
            self.fps.current_fps
        };
        let min_1s = if self.fps.scroll_min_fps_1s.is_finite() {
            self.fps.scroll_min_fps_1s
        } else {
            scroll_avg_fps
        };
        let max_1s = if self.fps.scroll_max_fps_1s > 0.0 {
            self.fps.scroll_max_fps_1s
        } else {
            scroll_avg_fps
        };

        let mut dcomp_rate_hz = 0.0;
        let mut stats = DCOMPOSITION_FRAME_STATISTICS::default();
        // SAFETY: `GetFrameStatistics` доступен в `dcomp.dll` с Windows 8.0.
        if unsafe { self.dcomp_device.GetFrameStatistics(&mut stats) }.is_ok()
            && stats.currentCompositionRate.Denominator > 0
        {
            dcomp_rate_hz = stats.currentCompositionRate.Numerator as f64
                / stats.currentCompositionRate.Denominator as f64;
        }

        HubRunMetrics {
            driver: self.driver,
            feature_level: self.feature_level,
            alpha_ignore: self.surface_alpha_ignore,
            dcomp_rate_hz,
            width: self.width,
            height: self.height,
            tiles_total: self.tiles.len(),
            tiles_loaded: self.tiles_loaded,
            thumbs_load_ms: self.thumbs_load_ms,
            total_frames: self.fps.total_frames,
            scroll_frames: self.fps.scroll_frames,
            scroll_duration_sec: self.fps.scroll_elapsed_sec,
            scroll_avg_fps,
            scroll_min_fps_1s: min_1s,
            scroll_max_fps_1s: max_1s,
            avg_frame_ms: self.fps.avg_frame_ms(),
            p95_frame_ms: self.fps.p95_frame_ms(),
            avg_draw_ms: self.fps.avg_draw_ms(),
            avg_present_ms: self.fps.avg_present_ms(),
            mem_first_frame: self.mem_first_frame,
            mem_after_thumbs: self.mem_after_thumbs,
            mem_end: (self.query_memory)(),
        }
    }
}

fn tile_local_origin(local_idx: usize) -> (u32, u32) {
    let col = (local_idx / ROWS_PER_SECTION) as u32;
    let row = (local_idx % ROWS_PER_SECTION) as u32;
    (col * (TILE_W + TILE_GAP_X), row * (TILE_H + TILE_GAP_Y))
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_tile_in_surface(
    ctx: &ID2D1DeviceContext,
    tx: f32,
    ty: f32,
    thumb: Option<&ID2D1Bitmap1>,
    tile: &TileMeta,
    card_brush: &ID2D1SolidColorBrush,
    placeholder_brush: &ID2D1SolidColorBrush,
    overlay_bg_brush: &ID2D1SolidColorBrush,
    text_brush: &ID2D1SolidColorBrush,
    muted_brush: &ID2D1SolidColorBrush,
) {
    let card_rect = D2D_RECT_F {
        left: tx,
        top: ty,
        right: tx + TILE_W as f32,
        bottom: ty + TILE_H as f32,
    };
    ctx.FillRectangle(&card_rect, card_brush);

    let thumb_rect = D2D_RECT_F {
        left: tx,
        top: ty,
        right: tx + TILE_W as f32,
        bottom: ty + THUMB_H as f32,
    };
    if let Some(bmp) = thumb {
        ctx.DrawBitmap(
            bmp,
            Some(&thumb_rect),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );
    } else {
        ctx.FillRectangle(&thumb_rect, placeholder_brush);
    }

    let badge_rect = D2D_RECT_F {
        left: thumb_rect.right - tile.badge_width - 6.0,
        top: thumb_rect.bottom - 22.0,
        right: thumb_rect.right - 6.0,
        bottom: thumb_rect.bottom - 5.0,
    };
    ctx.FillRectangle(&badge_rect, overlay_bg_brush);
    ctx.DrawTextLayout(
        D2D_POINT_2F {
            x: badge_rect.left + 5.0,
            y: badge_rect.top + 1.0,
        },
        &tile.badge_layout,
        text_brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
    );
    ctx.DrawTextLayout(
        D2D_POINT_2F {
            x: tx + 8.0,
            y: ty + THUMB_H as f32 + 6.0,
        },
        &tile.title_layout,
        text_brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
    );
    ctx.DrawTextLayout(
        D2D_POINT_2F {
            x: tx + 8.0,
            y: ty + THUMB_H as f32 + 44.0,
        },
        &tile.subtitle_layout,
        muted_brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_header_surface(
    d2d_context: &ID2D1DeviceContext,
    surface: &IDCompositionSurface,
    alpha_ignore: bool,
    width: u32,
    accent_brush: &ID2D1SolidColorBrush,
    text_brush: &ID2D1SolidColorBrush,
    muted_brush: &ID2D1SolidColorBrush,
    heading_layout: &IDWriteTextLayout,
    subtitle_layout: &IDWriteTextLayout,
    hint_layout: &IDWriteTextLayout,
) -> Result<(), String> {
    draw_dcomp_surface(d2d_context, surface, alpha_ignore, None, |ctx| {
        // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
        unsafe {
            ctx.Clear(Some(&BG_COLOR));
            ctx.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: width as f32,
                    bottom: 4.0,
                },
                accent_brush,
            );
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: LEFT_MARGIN_X,
                    y: 28.0,
                },
                heading_layout,
                text_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: LEFT_MARGIN_X,
                    y: 86.0,
                },
                subtitle_layout,
                muted_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: LEFT_MARGIN_X,
                    y: 108.0,
                },
                hint_layout,
                muted_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    })
}

fn create_dcomp_surface_auto(
    dcomp_device: &IDCompositionDevice,
    width: u32,
    height: u32,
) -> Result<(IDCompositionSurface, bool), String> {
    // SAFETY: `CreateSurface` доступен в `dcomp.dll` с Windows 8.0.
    match unsafe {
        dcomp_device.CreateSurface(
            width.max(1),
            height.max(1),
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_ALPHA_MODE_IGNORE,
        )
    } {
        Ok(s) => Ok((s, true)),
        Err(_) => {
            let s = create_dcomp_surface(dcomp_device, width, height, false)?;
            Ok((s, false))
        }
    }
}

fn create_dcomp_surface(
    dcomp_device: &IDCompositionDevice,
    width: u32,
    height: u32,
    alpha_ignore: bool,
) -> Result<IDCompositionSurface, String> {
    let alpha = if alpha_ignore {
        DXGI_ALPHA_MODE_IGNORE
    } else {
        DXGI_ALPHA_MODE_PREMULTIPLIED
    };
    // SAFETY: `CreateSurface` доступен с Windows 8.0; размеры ≤ 4096 (D3D 9_3).
    unsafe {
        dcomp_device
            .CreateSurface(
                width.max(1),
                height.max(1),
                DXGI_FORMAT_B8G8R8A8_UNORM,
                alpha,
            )
            .map_err(|e| {
                format!("IDCompositionDevice::CreateSurface({width}x{height}) failed: {e}")
            })
    }
}

/// Безопасная обёртка отрисовки Direct2D в `IDCompositionSurface` (полной или частичной области).
/// Строго гарантирует отвязку `SetTarget(None)` и освобождение `IDXGISurface` ДО `surface.EndDraw()`.
fn draw_dcomp_surface<F>(
    d2d_context: &ID2D1DeviceContext,
    surface: &IDCompositionSurface,
    alpha_ignore: bool,
    update_rect: Option<&RECT>,
    paint: F,
) -> Result<(), String>
where
    F: FnOnce(&ID2D1DeviceContext),
{
    let mut offset = POINT::default();
    let rect_ptr = update_rect.map(|r| r as *const RECT);
    // SAFETY: `surface` валиден; получаем атласную `IDXGISurface` и смещение `offset`.
    let dxgi_surface: IDXGISurface = unsafe {
        surface
            .BeginDraw(rect_ptr, &mut offset)
            .map_err(|e| format!("IDCompositionSurface::BeginDraw failed: {e}"))?
    };

    let d2d_alpha = if alpha_ignore {
        D2D1_ALPHA_MODE_IGNORE
    } else {
        D2D1_ALPHA_MODE_PREMULTIPLIED
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: d2d_alpha,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };

    let (origin_x, origin_y) = match update_rect {
        Some(r) => (r.left, r.top),
        None => (0, 0),
    };
    let transform = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: (offset.x - origin_x) as f32,
        M32: (offset.y - origin_y) as f32,
    };
    let identity = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: 0.0,
        M32: 0.0,
    };

    let draw_result = (|| -> Result<(), String> {
        // SAFETY: `dxgi_surface` валиден между `BeginDraw` и `EndDraw`; отвязываем и освобождаем его до `surface.EndDraw()`.
        unsafe {
            let target_bmp = d2d_context
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface(dcomp) failed: {e}"))?;
            d2d_context.SetTarget(&target_bmp);
            d2d_context.BeginDraw();
            d2d_context.SetTransform(&transform);
            if let Some(r) = update_rect {
                let clip = D2D_RECT_F {
                    left: r.left as f32,
                    top: r.top as f32,
                    right: r.right as f32,
                    bottom: r.bottom as f32,
                };
                d2d_context.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                d2d_context.Clear(Some(&CARD_BG_COLOR));
                paint(d2d_context);
                d2d_context.PopAxisAlignedClip();
            } else {
                paint(d2d_context);
            }
            d2d_context.SetTransform(&identity);
            let end_res = d2d_context
                .EndDraw(None, None)
                .map_err(|e| format!("ID2D1DeviceContext::EndDraw(dcomp) failed: {e}"));
            d2d_context.SetTarget(None);
            drop(target_bmp);
            end_res
        }
    })();

    drop(dxgi_surface);
    // SAFETY: `target_bmp` и `dxgi_surface` освобождены; закрываем `IDCompositionSurface::EndDraw()`.
    let end_surface = unsafe {
        surface
            .EndDraw()
            .map_err(|e| format!("IDCompositionSurface::EndDraw failed: {e}"))
    };
    draw_result?;
    end_surface
}

fn format_overlay_text(
    labels: &HubOverlayLabels,
    fps: f64,
    frame_ms: f64,
    mem: MemorySnapshot,
    tiles_loaded: usize,
    tiles_total: usize,
) -> String {
    format!(
        "{}: {:5.1} ({:4.1} ms)\n{}: {:.1} MiB ({} {:.1}) · {}: {}/{}",
        labels.fps_label,
        fps,
        frame_ms,
        labels.ram_label,
        mem.working_set_mib,
        labels.peak_label,
        mem.peak_working_set_mib,
        labels.tiles_label,
        tiles_loaded,
        tiles_total
    )
}

fn create_d2d_bitmap(
    d2d_context: &ID2D1DeviceContext,
    decoded: &DecodedBitmap,
) -> Result<ID2D1Bitmap1, String> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        colorContext: ManuallyDrop::new(None),
    };
    let size = D2D_SIZE_U {
        width: decoded.width,
        height: decoded.height,
    };
    // SAFETY: `decoded.bgra_premul` содержит ровно `stride * height` байт.
    unsafe {
        d2d_context
            .CreateBitmap(
                size,
                Some(decoded.bgra_premul.as_ptr() as *const c_void),
                decoded.stride,
                &props,
            )
            .map_err(|e| format!("ID2D1DeviceContext::CreateBitmap failed: {e}"))
    }
}

unsafe fn create_text_format(
    factory: &IDWriteFactory,
    font_family: PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size_dip: f32,
) -> Result<IDWriteTextFormat, String> {
    factory
        .CreateTextFormat(
            font_family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size_dip,
            w!("ru-RU"),
        )
        .map_err(|e| format!("CreateTextFormat failed: {e}"))
}

unsafe fn create_text_layout(
    factory: &IDWriteFactory,
    text: &str,
    format: &IDWriteTextFormat,
    max_w: f32,
    max_h: f32,
) -> Result<IDWriteTextLayout, String> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    factory
        .CreateTextLayout(&utf16, format, max_w, max_h)
        .map_err(|e| format!("CreateTextLayout failed: {e}"))
}

fn get_client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: `hwnd` и `rect` валидны.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    let w = (rect.right - rect.left).max(1) as u32;
    let h = (rect.bottom - rect.top).max(1) as u32;
    (w, h)
}

fn pointer_client_x(hwnd: HWND, lparam: LPARAM) -> f32 {
    let mut pt = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    // SAFETY: `ScreenToClient` преобразует экранные координаты `WM_POINTER*` в клиентские.
    let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
    pt.x as f32
}

fn is_touch_or_pen_pointer(pointer_id: u32) -> bool {
    let mut info = POINTER_INFO::default();
    // SAFETY: `GetPointerInfo` доступен в `user32.dll` с Windows 8; `info` валиден.
    if unsafe { GetPointerInfo(pointer_id, &mut info) }.is_ok() {
        info.pointerType == PT_TOUCH || info.pointerType == PT_PEN
    } else {
        false
    }
}

fn is_synthesized_mouse_from_touch() -> bool {
    // SAFETY: `GetMessageExtraInfo` не требует предусловий.
    let extra = unsafe { GetMessageExtraInfo() }.0 as usize;
    (extra & MI_WP_SIGNATURE_MASK) == MI_WP_SIGNATURE
}

thread_local! {
    static HUB_STATE: RefCell<Option<HubState>> = const { RefCell::new(None) };
}

struct ComStaGuard;

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        // SAFETY: парный `CoUninitialize` на UI-потоке.
        unsafe { CoUninitialize() };
    }
}

/// Запускает окно хаба (3 секции × 20 плиток, инерционная прокрутка, оверлей FPS/памяти).
pub fn run_hub_window<F>(
    mut config: HubWindowConfig,
    on_first_frame: F,
) -> Result<HubRunMetrics, String>
where
    F: FnOnce(&HubRunMetrics),
{
    // SAFETY: инициализация STA COM на UI-потоке.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    let _com_guard = ComStaGuard;

    // SAFETY: `GetModuleHandleW(None)` возвращает дескриптор текущего модуля.
    let hinstance =
        unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))? };

    let class_name = w!("YutateHubWindowClass");
    // SAFETY: системный курсор `IDC_ARROW`.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(hub_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: class_name,
        ..Default::default()
    };

    // SAFETY: `wc` полностью инициализирован.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(YutateHubWindowClass) failed".to_string());
    }

    let title_utf16: Vec<u16> = config
        .title
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `GetSystemMetrics` не требует предусловий.
    let (screen_w, screen_h) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (pos_x, pos_y) = if screen_w <= config.width || screen_h <= config.height {
        (0, 0)
    } else {
        (CW_USEDEFAULT, CW_USEDEFAULT)
    };

    // SAFETY: `CreateWindowExW` с `WS_EX_NOREDIRECTIONBITMAP` (Windows 8+) для DirectComposition.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            class_name,
            PCWSTR(title_utf16.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            pos_x,
            pos_y,
            config.width,
            config.height,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?
    };

    let on_wake_ready = config.on_wake_ready.take();
    let exit_after_ms = config.exit_after_ms;

    let mut state = HubState::create(hwnd, config)?;
    state.tick_and_commit()?;
    state.mem_first_frame = (state.query_memory)();
    if let Some(m) = state.mem_first_frame {
        state.last_mem = m;
    }
    let first_metrics = state.summary();

    HUB_STATE.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    if let Some(cb) = on_wake_ready {
        cb(UiWakeHandle {
            hwnd_raw: hwnd.0 as isize,
        });
    }

    // SAFETY: `ShowWindow` на валидном `hwnd`.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    on_first_frame(&first_metrics);

    // SAFETY: периодический таймер обновления оверлея памяти (500 мс) в простое.
    unsafe {
        SetTimer(hwnd, OVERLAY_TIMER_ID, 500, None);
    }
    if let Some(ms) = exit_after_ms {
        // SAFETY: таймер автозакрытия для тестовых прогонов.
        unsafe {
            SetTimer(hwnd, EXIT_TIMER_ID, ms, None);
        }
    }

    let mut msg = MSG::default();
    'main_loop: loop {
        let animating = HUB_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(HubState::is_animating)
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

            let mut render_err: Option<String> = None;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if let Err(e) = st.tick_and_commit() {
                        render_err = Some(e);
                    }
                }
            });
            if let Some(e) = render_err {
                HUB_STATE.with(|cell| {
                    *cell.borrow_mut() = None;
                });
                return Err(e);
            }
        } else {
            // SAFETY: в простое ждём следующее событие без нагрузки на CPU.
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

    let final_metrics = HUB_STATE.with(|cell| {
        let taken = cell.borrow_mut().take();
        taken.map(|st| st.summary())
    });

    final_metrics.ok_or_else(|| "hub state unexpectedly missing on exit".to_string())
}

/// Обработчик сообщений окна хаба Win32.
///
/// # Safety
/// Вызывается Windows из цикла сообщений UI-потока с валидным `HWND`.
unsafe extern "system" fn hub_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if width > 0 && height > 0 {
                HUB_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        let _ = st.resize(width, height);
                        let _ = st.tick_and_commit();
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let _ = st.tick_and_commit();
                }
            });
            // SAFETY: подтверждаем перерисовку клиентской области.
            let _ = unsafe { ValidateRect(hwnd, None) };
            LRESULT(0)
        }
        WM_APP_TILE_READY => {
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.needs_commit = true;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let notches = raw_delta as f32 / WHEEL_DELTA as f32;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.scroller.on_wheel(notches);
                    st.needs_commit = true;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEHWHEEL => {
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let notches = raw_delta as f32 / WHEEL_DELTA as f32;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.scroller.on_wheel(-notches);
                    st.needs_commit = true;
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            // SAFETY: захватываем мышь на время перетаскивания внутри окна.
            unsafe { SetCapture(hwnd) };
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.mouse_dragging = true;
                    st.scroller.on_drag_start(x, Instant::now());
                    st.needs_commit = true;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.mouse_dragging {
                        st.scroller.on_drag_move(x, Instant::now());
                        st.needs_commit = true;
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if is_synthesized_mouse_from_touch() {
                return LRESULT(0);
            }
            let mut was_dragging = false;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.mouse_dragging {
                        st.mouse_dragging = false;
                        st.scroller.on_drag_end(Instant::now());
                        st.needs_commit = true;
                        was_dragging = true;
                    }
                }
            });
            if was_dragging {
                // SAFETY: отпускаем захват мыши после завершения перетаскивания.
                let _ = unsafe { ReleaseCapture() };
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.mouse_dragging {
                        st.mouse_dragging = false;
                        st.scroller.on_drag_cancel();
                        st.needs_commit = true;
                    }
                }
            });
            LRESULT(0)
        }
        WM_POINTERDOWN => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            if is_touch_or_pen_pointer(pointer_id) {
                let x = pointer_client_x(hwnd, lparam);
                HUB_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if st.active_pointer_id.is_none() {
                            st.active_pointer_id = Some(pointer_id);
                            st.scroller.on_drag_start(x, Instant::now());
                            st.needs_commit = true;
                        }
                    }
                });
                return LRESULT(0);
            }
            // SAFETY: указатели мыши делегируем стандартному обработчику Win32.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_POINTERUPDATE => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            let mut handled = false;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_pointer_id == Some(pointer_id) {
                        let x = pointer_client_x(st.hwnd, lparam);
                        st.scroller.on_drag_move(x, Instant::now());
                        st.needs_commit = true;
                        handled = true;
                    }
                }
            });
            if handled {
                return LRESULT(0);
            }
            // SAFETY: неактивные указатели делегируем обработчику по умолчанию.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_POINTERUP => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            let mut handled = false;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_pointer_id == Some(pointer_id) {
                        st.active_pointer_id = None;
                        st.scroller.on_drag_end(Instant::now());
                        st.needs_commit = true;
                        handled = true;
                    }
                }
            });
            if handled {
                return LRESULT(0);
            }
            // SAFETY: делегируем обработчику по умолчанию.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_POINTERCAPTURECHANGED => {
            let pointer_id = (wparam.0 & 0xFFFF) as u32;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.active_pointer_id == Some(pointer_id) {
                        st.active_pointer_id = None;
                        st.scroller.on_drag_cancel();
                        st.needs_commit = true;
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            HUB_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if vk == VK_RIGHT.0 {
                        st.scroller.add_velocity(1600.0);
                        st.needs_commit = true;
                    } else if vk == VK_LEFT.0 {
                        st.scroller.add_velocity(-1600.0);
                        st.needs_commit = true;
                    } else if vk == VK_NEXT.0 {
                        st.scroller.add_velocity(3600.0);
                        st.needs_commit = true;
                    } else if vk == VK_PRIOR.0 {
                        st.scroller.add_velocity(-3600.0);
                        st.needs_commit = true;
                    } else if vk == VK_HOME.0 {
                        st.scroller.add_velocity(-6000.0);
                        st.needs_commit = true;
                    } else if vk == VK_END.0 {
                        st.scroller.add_velocity(6000.0);
                        st.needs_commit = true;
                    } else if vk == VK_ESCAPE.0 {
                        // SAFETY: закрытие по Esc в демо-окне.
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == EXIT_TIMER_ID {
                // SAFETY: останавливаем таймер и закрываем окно.
                let _ = unsafe { KillTimer(hwnd, EXIT_TIMER_ID) };
                let _ = unsafe { DestroyWindow(hwnd) };
            } else if wparam.0 == OVERLAY_TIMER_ID {
                HUB_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        if let Some(m) = (st.query_memory)() {
                            st.last_mem = m;
                            let _ = st.repaint_overlay();
                            st.needs_commit = true;
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: закрываем окно.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: снимаем таймеры и завершаем цикл сообщений Win32.
            unsafe {
                let _ = KillTimer(hwnd, OVERLAY_TIMER_ID);
                let _ = KillTimer(hwnd, EXIT_TIMER_ID);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: делегируем остальные сообщения обработчику по умолчанию.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
