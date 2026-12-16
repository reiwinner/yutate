//! Лёгкое окно Win32 и оболочка Modern UI на Direct3D 11 + Direct2D + DirectWrite + DirectComposition.
//! Все используемые Win32/COM API имеют минимальную целевую ОС не выше Windows 8.1.

mod player_window;

pub mod graphics;
pub mod hub;
pub mod images;
pub mod input;
pub mod l10n;
pub mod page;
pub mod scroll;
pub mod shell;
pub mod types;
pub mod wic;
pub mod widgets;

pub use graphics::{RenderContext, VideoSurfaceHost};
pub use hub::{
    run_hub_window, HubDecodedTile, HubOverlayLabels, HubRunMetrics, HubSectionSpec, HubTileSpec,
    HubWindowConfig, MemorySnapshot, UiWakeHandle, TILE_THUMB_HEIGHT, TILE_THUMB_WIDTH,
};
pub use images::{
    build_shared_http_client, normalize_avatar_url, youtube_thumb_url, ImageCache,
    ImageCacheStats, ImageKey, DISK_CACHE_MAX_BYTES, MEMORY_CACHE_MAX_BYTES,
};
pub use input::{InputEvent, Key, Modifiers, PointerButton, PointerKind};
pub use l10n::{strings, Lang, Strings};
pub use page::{AppMessage, CommandAction, Page, PageContext, UiMessageSender};
pub use player_window::{
    run_player_window, PlayerCallbacks, PlayerHost, PlayerHudState, PlayerKey, PlayerWindowConfig,
};
pub use shell::{run_shell, ShellConfig, ShellMetrics};
pub use types::{AccentColor, Color, Point, Rect, Size, TextAlign, TextStyle, Theme, ThemeMode};
pub use wic::{DecodedBitmap, WicDecoder};

use std::cell::RefCell;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_9_3,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_LIGHT,
    DWRITE_FONT_WEIGHT_REGULAR,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SetTimer,
    ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, IDC_ARROW, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_CLOSE, WM_DESTROY, WM_PAINT, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
};

const EXIT_TIMER_ID: usize = 1;

/// Параметры окна-«привета» для Фазы 0.1.
#[derive(Debug, Clone)]
pub struct HelloWindowConfig {
    pub title: String,
    pub heading: String,
    pub subtitle_prefix: String,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
}

/// Фактическая конфигурация графического конвейера после инициализации.
#[derive(Debug, Clone)]
pub struct RenderInfo {
    pub driver: &'static str,
    pub feature_level: &'static str,
    pub width: u32,
    pub height: u32,
}

struct Renderer {
    _d3d_device: ID3D11Device,
    swap_chain: IDXGISwapChain1,
    _dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    _dwrite_factory: IDWriteFactory,
    heading_format: IDWriteTextFormat,
    subtitle_format: IDWriteTextFormat,
    text_brush: ID2D1SolidColorBrush,
    muted_brush: ID2D1SolidColorBrush,
    accent_brush: ID2D1SolidColorBrush,
    heading_utf16: Vec<u16>,
    subtitle_utf16: Vec<u16>,
    width: u32,
    height: u32,
    info: RenderInfo,
}

impl Renderer {
    fn create(hwnd: HWND, config: &HelloWindowConfig) -> Result<Self, String> {
        let (width, height) = get_client_size(hwnd);

        let (d3d_device, driver_type, feature_level) =
            create_d3d11_device(config.force_warp, config.max_feature_level_9_3)?;

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("QueryInterface IDXGIDevice failed: {e}"))?;

        // SAFETY: `dxgi_device` валиден; получаем адаптер и фабрику DXGI 1.2 (Windows 8+).
        let dxgi_factory: IDXGIFactory2 = unsafe {
            let adapter: IDXGIAdapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("IDXGIDevice::GetAdapter failed: {e}"))?;
            adapter
                .GetParent()
                .map_err(|e| format!("IDXGIAdapter::GetParent(IDXGIFactory2) failed: {e}"))?
        };

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };

        // SAFETY: `dxgi_factory` и `d3d_device` валидны; `CreateSwapChainForComposition` доступен с Windows 8.
        let swap_chain: IDXGISwapChain1 = unsafe {
            dxgi_factory
                .CreateSwapChainForComposition(&d3d_device, &swap_desc, None)
                .map_err(|e| format!("CreateSwapChainForComposition failed: {e}"))?
        };

        // SAFETY: DirectComposition доступен с Windows 8; `dxgi_device` и `hwnd` валидны.
        let (dcomp_device, dcomp_target, dcomp_visual) = unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?;
            let target: IDCompositionTarget = device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("IDCompositionDevice::CreateTargetForHwnd failed: {e}"))?;
            let visual: IDCompositionVisual = device
                .CreateVisual()
                .map_err(|e| format!("IDCompositionDevice::CreateVisual failed: {e}"))?;
            visual
                .SetContent(&swap_chain)
                .map_err(|e| format!("IDCompositionVisual::SetContent failed: {e}"))?;
            target
                .SetRoot(&visual)
                .map_err(|e| format!("IDCompositionTarget::SetRoot failed: {e}"))?;
            device
                .Commit()
                .map_err(|e| format!("IDCompositionDevice::Commit failed: {e}"))?;
            (device, target, visual)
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
            (factory, device, context)
        };

        attach_swap_chain_target(&d2d_context, &swap_chain)?;

        // SAFETY: DirectWrite (`DWriteCreateFactory`) доступен с Windows 7.
        let (dwrite_factory, heading_format, subtitle_format) = unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;
            // 42pt в DIP = 42 * 96 / 72 = 56.0
            let heading: IDWriteTextFormat = factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_LIGHT,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    42.0 * 96.0 / 72.0,
                    w!("ru-RU"),
                )
                .map_err(|e| format!("CreateTextFormat(heading) failed: {e}"))?;
            let subtitle: IDWriteTextFormat = factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0 * 96.0 / 72.0,
                    w!("ru-RU"),
                )
                .map_err(|e| format!("CreateTextFormat(subtitle) failed: {e}"))?;
            (factory, heading, subtitle)
        };

        // SAFETY: `d2d_context` валиден; создаём кисти для текста и акцента.
        let (text_brush, muted_brush, accent_brush) = unsafe {
            let text = d2d_context
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    None,
                )
                .map_err(|e| format!("CreateSolidColorBrush(text) failed: {e}"))?;
            let muted = d2d_context
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.72,
                        g: 0.72,
                        b: 0.72,
                        a: 1.0,
                    },
                    None,
                )
                .map_err(|e| format!("CreateSolidColorBrush(muted) failed: {e}"))?;
            let accent = d2d_context
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.47,
                        b: 0.84,
                        a: 1.0,
                    },
                    None,
                )
                .map_err(|e| format!("CreateSolidColorBrush(accent) failed: {e}"))?;
            (text, muted, accent)
        };

        let driver_name = driver_type_name(driver_type);
        let level_name = feature_level_name(feature_level);
        let subtitle_text = format!(
            "{} · {} · Direct3D {}",
            config.subtitle_prefix, driver_name, level_name
        );

        let info = RenderInfo {
            driver: driver_name,
            feature_level: level_name,
            width,
            height,
        };

        Ok(Self {
            _d3d_device: d3d_device,
            swap_chain,
            _dcomp_device: dcomp_device,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_context,
            _dwrite_factory: dwrite_factory,
            heading_format,
            subtitle_format,
            text_brush,
            muted_brush,
            accent_brush,
            heading_utf16: config.heading.encode_utf16().collect(),
            subtitle_utf16: subtitle_text.encode_utf16().collect(),
            width,
            height,
            info,
        })
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }

        // SAFETY: сначала отвязываем целевую текстуру Direct2D, затем меняем размер буферов swap chain.
        unsafe {
            self.d2d_context.SetTarget(None);
            self.swap_chain
                .ResizeBuffers(
                    2,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|e| format!("IDXGISwapChain::ResizeBuffers failed: {e}"))?;
        }
        attach_swap_chain_target(&self.d2d_context, &self.swap_chain)?;
        self.width = width;
        self.height = height;
        self.info.width = width;
        self.info.height = height;
        Ok(())
    }

    fn render(&self) -> Result<(), String> {
        let w = self.width as f32;
        let h = self.height as f32;
        // Фон #1D1D1D (docs/DESIGN.md).
        let bg = D2D1_COLOR_F {
            r: 29.0 / 255.0,
            g: 29.0 / 255.0,
            b: 29.0 / 255.0,
            a: 1.0,
        };

        let accent_bar = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: 4.0,
        };
        let heading_rect = D2D_RECT_F {
            left: 120.0,
            top: 84.0,
            right: (w - 80.0).max(200.0),
            bottom: 220.0,
        };
        let subtitle_rect = D2D_RECT_F {
            left: 120.0,
            top: 176.0,
            right: (w - 80.0).max(200.0),
            bottom: (h - 40.0).max(240.0),
        };

        // SAFETY: `d2d_context`, форматы текста, кисти и `swap_chain` валидны в рамках UI-потока.
        unsafe {
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&bg));
            self.d2d_context
                .FillRectangle(&accent_bar, &self.accent_brush);
            self.d2d_context.DrawText(
                &self.heading_utf16,
                &self.heading_format,
                &heading_rect,
                &self.text_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
            self.d2d_context.DrawText(
                &self.subtitle_utf16,
                &self.subtitle_format,
                &subtitle_rect,
                &self.muted_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| format!("ID2D1DeviceContext::EndDraw failed: {e}"))?;
            self.swap_chain
                .Present(1, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| format!("IDXGISwapChain1::Present failed: {e}"))?;
        }
        Ok(())
    }
}

pub(crate) fn attach_swap_chain_target(
    d2d_context: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
) -> Result<(), String> {
    let bitmap_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: std::mem::ManuallyDrop::new(None),
    };

    // SAFETY: backbuffer 0 существует у валидного `swap_chain`; `d2d_context` привязывается к нему.
    unsafe {
        let surface: IDXGISurface = swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("IDXGISwapChain1::GetBuffer(0) failed: {e}"))?;
        let target_bitmap = d2d_context
            .CreateBitmapFromDxgiSurface(&surface, Some(&bitmap_props))
            .map_err(|e| format!("CreateBitmapFromDxgiSurface failed: {e}"))?;
        d2d_context.SetTarget(&target_bitmap);
    }
    Ok(())
}

pub(crate) fn create_d3d11_device(
    force_warp: bool,
    max_feature_level_9_3: bool,
) -> Result<(ID3D11Device, D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL), String> {
    let levels: &[D3D_FEATURE_LEVEL] = if max_feature_level_9_3 {
        &[D3D_FEATURE_LEVEL_9_3]
    } else {
        &[
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
            D3D_FEATURE_LEVEL_9_3,
        ]
    };

    let drivers: &[D3D_DRIVER_TYPE] = if force_warp {
        &[D3D_DRIVER_TYPE_WARP]
    } else {
        &[D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP]
    };

    let mut last_err = String::new();
    for &driver in drivers {
        let mut device: Option<ID3D11Device> = None;
        let mut actual_level = D3D_FEATURE_LEVEL_9_3;
        // SAFETY: `D3D11CreateDevice` — стандартный API Windows 7+, указатели `device` и `actual_level` валидны.
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut actual_level),
                None,
            )
        };
        match res {
            Ok(()) => {
                if let Some(dev) = device {
                    return Ok((dev, driver, actual_level));
                }
            }
            Err(e) => {
                last_err = format!("{e}");
            }
        }
    }

    Err(format!("D3D11CreateDevice failed: {last_err}"))
}

pub(crate) fn driver_type_name(driver: D3D_DRIVER_TYPE) -> &'static str {
    if driver == D3D_DRIVER_TYPE_WARP {
        "WARP"
    } else if driver == D3D_DRIVER_TYPE_HARDWARE {
        "Hardware"
    } else {
        "Other"
    }
}

pub(crate) fn feature_level_name(level: D3D_FEATURE_LEVEL) -> &'static str {
    match level {
        D3D_FEATURE_LEVEL_11_1 => "11_1",
        D3D_FEATURE_LEVEL_11_0 => "11_0",
        D3D_FEATURE_LEVEL_10_1 => "10_1",
        D3D_FEATURE_LEVEL_10_0 => "10_0",
        D3D_FEATURE_LEVEL_9_3 => "9_3",
        _ => "unknown",
    }
}

pub(crate) fn get_client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: `hwnd` валиден, `rect` валиден.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    let w = (rect.right - rect.left).max(1) as u32;
    let h = (rect.bottom - rect.top).max(1) as u32;
    (w, h)
}

thread_local! {
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: парный вызов `CoUninitialize` к `CoInitializeEx` в том же потоке.
        unsafe { CoUninitialize() };
    }
}

/// Запускает Win32-окно и цикл сообщений на текущем (UI) потоке.
pub fn run_hello_window<F>(config: HelloWindowConfig, on_first_frame: F) -> Result<(), String>
where
    F: FnOnce(&RenderInfo),
{
    // SAFETY: инициализация STA COM на UI-потоке.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    let _com_guard = ComGuard;

    // SAFETY: `GetModuleHandleW(None)` возвращает дескриптор текущего исполняемого модуля.
    let hinstance =
        unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))? };

    let class_name = w!("YutateHelloWindowClass");
    // SAFETY: `LoadCursorW` с `IDC_ARROW` возвращает системный курсор.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: class_name,
        ..Default::default()
    };

    // SAFETY: `wc` полностью инициализирован; класс регистрируется один раз в процессе.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW failed".to_string());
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

    let renderer = Renderer::create(hwnd, &config)?;
    renderer.render()?;
    let info = renderer.info.clone();

    RENDERER.with(|cell| {
        *cell.borrow_mut() = Some(renderer);
    });

    // SAFETY: `ShowWindow` на валидном `hwnd`.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };

    on_first_frame(&info);

    if let Some(ms) = config.exit_after_ms {
        // SAFETY: таймер для автозакрытия в тестовых прогонах.
        unsafe {
            SetTimer(hwnd, EXIT_TIMER_ID, ms, None);
        }
    }

    let mut msg = MSG::default();
    loop {
        // SAFETY: стандартный цикл сообщений Win32 на UI-потоке.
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

    RENDERER.with(|cell| {
        *cell.borrow_mut() = None;
    });

    Ok(())
}

/// Обработчик сообщений окна Win32.
///
/// # Safety
/// Вызывается Windows из цикла сообщений UI-потока с валидным `HWND`.
unsafe extern "system" fn wnd_proc(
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
                RENDERER.with(|cell| {
                    if let Some(renderer) = cell.borrow_mut().as_mut() {
                        let _ = renderer.resize(width, height);
                        let _ = renderer.render();
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            RENDERER.with(|cell| {
                if let Some(renderer) = cell.borrow().as_ref() {
                    let _ = renderer.render();
                }
            });
            // SAFETY: подтверждаем перерисовку клиентской области окна.
            let _ = unsafe { ValidateRect(hwnd, None) };
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == EXIT_TIMER_ID {
                // SAFETY: останавливаем таймер и закрываем окно.
                let _ = unsafe { KillTimer(hwnd, EXIT_TIMER_ID) };
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: закрываем окно по запросу пользователя или таймера.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: завершаем цикл сообщений Win32.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // SAFETY: делегируем остальные сообщения обработчику по умолчанию.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
