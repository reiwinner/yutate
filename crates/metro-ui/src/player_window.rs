//! Окно плеера на базе DirectComposition: нижний визуал видеопотока (`IMFMediaEngineEx`)
//! и верхний прозрачный HUD-визуал Direct2D/DirectWrite с управлением с клавиатуры.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{w, IUnknown, Interface, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_Q, VK_RIGHT, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetTimer, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, IDC_ARROW, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
};

use crate::{
    attach_swap_chain_target, driver_type_name, feature_level_name, get_client_size, RenderInfo,
};

const PLAYER_EXIT_TIMER_ID: usize = 10;
const PLAYER_TICK_TIMER_ID: usize = 11;
const PLAYER_TICK_INTERVAL_MS: u32 = 500;
const WM_APP_MEDIA_EVENT: u32 = WM_APP + 1;

/// Параметры окна плеера.
#[derive(Debug, Clone)]
pub struct PlayerWindowConfig {
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
}

/// Тексты и прогресс для Metro-HUD поверх видео.
#[derive(Debug, Clone, Default)]
pub struct PlayerHudState {
    pub header: String,
    pub status_line: String,
    pub stats_line: String,
    pub controls_hint: String,
    pub progress: f32,
    pub has_video_surface: bool,
}

/// Клавиши управления плеером.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerKey {
    Space,
    Left,
    Right,
    Quality,
}

/// Обратные вызовы приложения (все выполняются строго на UI-потоке).
pub trait PlayerCallbacks {
    fn on_ready(&mut self, host: &mut PlayerHost, info: &RenderInfo) -> Result<(), String>;
    fn on_media_wakeup(&mut self, host: &mut PlayerHost);
    fn on_tick(&mut self, host: &mut PlayerHost);
    fn on_key(&mut self, host: &mut PlayerHost, key: PlayerKey);
    fn on_resize(&mut self, host: &mut PlayerHost, width: u32, height: u32);
    fn on_shutdown(&mut self);
}

/// Доступ к D3D11/DirectComposition-хосту для плеера.
pub struct PlayerHost {
    hwnd: HWND,
    alive: Arc<AtomicBool>,
    d3d_device: ID3D11Device,
    video_support: bool,
    swap_chain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _root_visual: IDCompositionVisual,
    video_visual: IDCompositionVisual,
    _overlay_visual: IDCompositionVisual,
    video_surface: Option<IUnknown>,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    _dwrite_factory: IDWriteFactory,
    title_format: IDWriteTextFormat,
    body_format: IDWriteTextFormat,
    small_format: IDWriteTextFormat,
    text_brush: ID2D1SolidColorBrush,
    muted_brush: ID2D1SolidColorBrush,
    accent_brush: ID2D1SolidColorBrush,
    bar_bg_brush: ID2D1SolidColorBrush,
    track_bg_brush: ID2D1SolidColorBrush,
    hud: PlayerHudState,
    width: u32,
    height: u32,
    info: RenderInfo,
}

impl PlayerHost {
    fn create(
        hwnd: HWND,
        alive: Arc<AtomicBool>,
        config: &PlayerWindowConfig,
    ) -> Result<Self, String> {
        let (width, height) = get_client_size(hwnd);

        let (d3d_device, driver_type, feature_level, video_support) =
            create_video_d3d11_device(config.force_warp, config.max_feature_level_9_3)?;

        // Включаем защиту от многопоточного доступа: Media Foundation использует D3D11 с рабочих потоков.
        if let Ok(mt) = d3d_device.cast::<ID3D10Multithread>() {
            // SAFETY: `ID3D10Multithread` — стандартный интерфейс D3D11-устройства (Windows 7+).
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("QueryInterface IDXGIDevice failed: {e}"))?;

        // SAFETY: получаем адаптер и фабрику DXGI 1.2 (Windows 8+).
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

        // SAFETY: `CreateSwapChainForComposition` доступен с Windows 8.
        let swap_chain: IDXGISwapChain1 = unsafe {
            dxgi_factory
                .CreateSwapChainForComposition(&d3d_device, &swap_desc, None)
                .map_err(|e| format!("CreateSwapChainForComposition failed: {e}"))?
        };

        // SAFETY: дерево DirectComposition: root -> video_visual (снизу) + overlay_visual (сверху).
        let (dcomp_device, dcomp_target, root_visual, video_visual, overlay_visual) = unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?;
            let target: IDCompositionTarget = device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("IDCompositionDevice::CreateTargetForHwnd failed: {e}"))?;
            let root: IDCompositionVisual = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(root) failed: {e}"))?;
            let video: IDCompositionVisual = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(video) failed: {e}"))?;
            let overlay: IDCompositionVisual = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(overlay) failed: {e}"))?;
            overlay
                .SetContent(&swap_chain)
                .map_err(|e| format!("overlay.SetContent failed: {e}"))?;
            root.AddVisual(&video, false, None)
                .map_err(|e| format!("root.AddVisual(video) failed: {e}"))?;
            root.AddVisual(&overlay, true, Some(&video))
                .map_err(|e| format!("root.AddVisual(overlay) failed: {e}"))?;
            target
                .SetRoot(&root)
                .map_err(|e| format!("target.SetRoot failed: {e}"))?;
            device
                .Commit()
                .map_err(|e| format!("dcomp.Commit failed: {e}"))?;
            (device, target, root, video, overlay)
        };

        // SAFETY: Direct2D 1.1 доступен с Windows 8.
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

        // SAFETY: DirectWrite доступен с Windows 7.
        let (dwrite_factory, title_format, body_format, small_format) = unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;
            let title = factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    15.0 * 96.0 / 72.0,
                    w!("ru-RU"),
                )
                .map_err(|e| format!("CreateTextFormat(title) failed: {e}"))?;
            let body = factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0 * 96.0 / 72.0,
                    w!("ru-RU"),
                )
                .map_err(|e| format!("CreateTextFormat(body) failed: {e}"))?;
            let small = factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    10.5 * 96.0 / 72.0,
                    w!("ru-RU"),
                )
                .map_err(|e| format!("CreateTextFormat(small) failed: {e}"))?;
            (factory, title, body, small)
        };

        // SAFETY: создаём кисти для HUD.
        let (text_brush, muted_brush, accent_brush, bar_bg_brush, track_bg_brush) = unsafe {
            let mk =
                |r, g, b, a| d2d_context.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None);
            (
                mk(1.0, 1.0, 1.0, 1.0).map_err(|e| format!("brush(text): {e}"))?,
                mk(0.78, 0.78, 0.78, 1.0).map_err(|e| format!("brush(muted): {e}"))?,
                mk(0.0, 0.47, 0.84, 1.0).map_err(|e| format!("brush(accent): {e}"))?,
                mk(0.11, 0.11, 0.11, 0.78).map_err(|e| format!("brush(bar_bg): {e}"))?,
                mk(1.0, 1.0, 1.0, 0.25).map_err(|e| format!("brush(track_bg): {e}"))?,
            )
        };

        let info = RenderInfo {
            driver: driver_type_name(driver_type),
            feature_level: feature_level_name(feature_level),
            width,
            height,
        };

        Ok(Self {
            hwnd,
            alive,
            d3d_device,
            video_support,
            swap_chain,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _root_visual: root_visual,
            video_visual,
            _overlay_visual: overlay_visual,
            video_surface: None,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_context,
            _dwrite_factory: dwrite_factory,
            title_format,
            body_format,
            small_format,
            text_brush,
            muted_brush,
            accent_brush,
            bar_bg_brush,
            track_bg_brush,
            hud: PlayerHudState::default(),
            width,
            height,
            info,
        })
    }

    pub fn d3d_device(&self) -> &ID3D11Device {
        &self.d3d_device
    }

    /// Было ли устройство D3D11 создано с флагом `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` (DXVA).
    pub fn has_video_support_flag(&self) -> bool {
        self.video_support
    }

    pub fn client_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Возвращает потокобезопасную функцию пробуждения UI-потока через `PostMessageW`.
    pub fn wakeup_fn(&self) -> Arc<dyn Fn() + Send + Sync> {
        let raw_hwnd = self.hwnd.0 as isize;
        let alive = Arc::clone(&self.alive);
        Arc::new(move || {
            if alive.load(Ordering::Acquire) {
                let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
                // SAFETY: `PostMessageW` потокобезопасен; `alive` сбрасывается до уничтожения окна.
                let _ = unsafe { PostMessageW(hwnd, WM_APP_MEDIA_EVENT, WPARAM(0), LPARAM(0)) };
            }
        })
    }

    /// Привязывает хэндл swapchain от `IMFMediaEngineEx::GetVideoSwapchainHandle` к визуалу DirectComposition.
    pub fn attach_video_handle(&mut self, handle: HANDLE) -> Result<(), String> {
        // SAFETY: `CreateSurfaceFromHandle` и `SetContent` доступны с Windows 8.
        // Владельцем `handle` остаётся Media Engine — `CloseHandle` не вызывается.
        unsafe {
            let surface = self
                .dcomp_device
                .CreateSurfaceFromHandle(handle)
                .map_err(|e| format!("IDCompositionDevice::CreateSurfaceFromHandle failed: {e}"))?;
            self.video_visual
                .SetContent(&surface)
                .map_err(|e| format!("video_visual.SetContent failed: {e}"))?;
            self.dcomp_device
                .Commit()
                .map_err(|e| format!("dcomp_device.Commit failed: {e}"))?;
            self.video_surface = Some(surface);
        }
        Ok(())
    }

    /// Отвязывает видеоповерхность DirectComposition и освобождает ссылку на swapchain.
    pub fn clear_video_surface(&mut self) {
        self.video_surface = None;
        // SAFETY: отвязываем содержимое от валидного визуала DirectComposition.
        unsafe {
            let _ = self.video_visual.SetContent(None);
            let _ = self.dcomp_device.Commit();
        }
    }

    /// Обновляет текст HUD и перерисовывает оверлей.
    pub fn set_hud(&mut self, hud: PlayerHudState) {
        self.hud = hud;
        let _ = self.render_overlay();
    }

    /// Запрашивает закрытие окна асинхронно (безопасно вызывать внутри `on_tick` / `on_key` без реентрантного `WM_DESTROY`).
    pub fn request_close(&self) {
        // SAFETY: `PostMessageW(WM_CLOSE)` потокобезопасен и не вызывает `player_wnd_proc` реентрантно.
        let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        // SAFETY: освобождаем привязку D2D перед `ResizeBuffers`.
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

    fn render_overlay(&self) -> Result<(), String> {
        let w = self.width as f32;
        let h = self.height as f32;

        // Если видеоповерхность уже привязана — очищаем прозрачным (видео просвечивает снизу),
        // иначе заливаем стандартным фоном #1D1D1D.
        let clear_color = if self.hud.has_video_surface {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 29.0 / 255.0,
                g: 29.0 / 255.0,
                b: 29.0 / 255.0,
                a: 1.0,
            }
        };

        let top_bar = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: 46.0,
        };
        let accent_bar = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: 3.0,
        };
        let header_rect = D2D_RECT_F {
            left: 20.0,
            top: 10.0,
            right: (w - 20.0).max(200.0),
            bottom: 42.0,
        };

        let bottom_h = 92.0f32;
        let bottom_top = (h - bottom_h).max(50.0);
        let bottom_bar = D2D_RECT_F {
            left: 0.0,
            top: bottom_top,
            right: w,
            bottom: h,
        };
        let track_rect = D2D_RECT_F {
            left: 20.0,
            top: bottom_top + 10.0,
            right: (w - 20.0).max(40.0),
            bottom: bottom_top + 16.0,
        };
        let fill_w = (track_rect.right - track_rect.left) * self.hud.progress.clamp(0.0, 1.0);
        let progress_rect = D2D_RECT_F {
            left: track_rect.left,
            top: track_rect.top,
            right: track_rect.left + fill_w,
            bottom: track_rect.bottom,
        };

        let status_rect = D2D_RECT_F {
            left: 20.0,
            top: bottom_top + 22.0,
            right: (w - 20.0).max(200.0),
            bottom: bottom_top + 46.0,
        };
        let stats_rect = D2D_RECT_F {
            left: 20.0,
            top: bottom_top + 46.0,
            right: (w - 20.0).max(200.0),
            bottom: bottom_top + 68.0,
        };
        let hint_rect = D2D_RECT_F {
            left: 20.0,
            top: bottom_top + 68.0,
            right: (w - 20.0).max(200.0),
            bottom: h,
        };

        let header_u16: Vec<u16> = self.hud.header.encode_utf16().collect();
        let status_u16: Vec<u16> = self.hud.status_line.encode_utf16().collect();
        let stats_u16: Vec<u16> = self.hud.stats_line.encode_utf16().collect();
        let hint_u16: Vec<u16> = self.hud.controls_hint.encode_utf16().collect();

        // SAFETY: `d2d_context`, кисти, форматы текста и `swap_chain` валидны на UI-потоке.
        unsafe {
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&clear_color));

            self.d2d_context.FillRectangle(&top_bar, &self.bar_bg_brush);
            self.d2d_context
                .FillRectangle(&accent_bar, &self.accent_brush);
            self.d2d_context.DrawText(
                &header_u16,
                &self.title_format,
                &header_rect,
                &self.text_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );

            self.d2d_context
                .FillRectangle(&bottom_bar, &self.bar_bg_brush);
            self.d2d_context
                .FillRectangle(&track_rect, &self.track_bg_brush);
            if fill_w > 0.5 {
                self.d2d_context
                    .FillRectangle(&progress_rect, &self.accent_brush);
            }
            self.d2d_context.DrawText(
                &status_u16,
                &self.body_format,
                &status_rect,
                &self.text_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            self.d2d_context.DrawText(
                &stats_u16,
                &self.small_format,
                &stats_rect,
                &self.muted_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            self.d2d_context.DrawText(
                &hint_u16,
                &self.small_format,
                &hint_rect,
                &self.muted_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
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

/// Создаёт D3D11-устройство с `BGRA_SUPPORT` и попыткой включить `VIDEO_SUPPORT` (для DXVA на GPU).
/// На WARP и на драйверах, где `VIDEO_SUPPORT` не поддерживается на уровне 9_3, откатывается к `BGRA_SUPPORT`.
fn create_video_d3d11_device(
    force_warp: bool,
    max_feature_level_9_3: bool,
) -> Result<(ID3D11Device, D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL, bool), String> {
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_9_3,
    };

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

    let attempts: Vec<(D3D_DRIVER_TYPE, bool)> = if force_warp {
        vec![(D3D_DRIVER_TYPE_WARP, false)]
    } else {
        vec![
            (D3D_DRIVER_TYPE_HARDWARE, true),
            (D3D_DRIVER_TYPE_HARDWARE, false),
            (D3D_DRIVER_TYPE_WARP, false),
        ]
    };

    let mut last_err = String::new();
    for (driver, want_video) in attempts {
        let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        if want_video {
            flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        }
        let mut device: Option<ID3D11Device> = None;
        let mut actual_level = D3D_FEATURE_LEVEL_9_3;
        // SAFETY: `D3D11CreateDevice` — стандартный API Windows 7+.
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                None,
                flags,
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
                    return Ok((dev, driver, actual_level, want_video));
                }
            }
            Err(e) => {
                last_err = format!("{e}");
            }
        }
    }

    Err(format!("D3D11CreateDevice (video) failed: {last_err}"))
}

struct PlayerWindowState {
    host: PlayerHost,
    callbacks: Box<dyn PlayerCallbacks>,
}

thread_local! {
    static PLAYER_STATE: RefCell<Option<PlayerWindowState>> = const { RefCell::new(None) };
}

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: парный `CoUninitialize` к `CoInitializeEx` на том же потоке.
        unsafe { CoUninitialize() };
    }
}

/// Запускает Win32-окно плеера (DirectComposition + видео + HUD) и цикл сообщений на UI-потоке.
pub fn run_player_window<C>(config: PlayerWindowConfig, mut callbacks: C) -> Result<(), String>
where
    C: PlayerCallbacks + 'static,
{
    // SAFETY: инициализация STA COM на UI-потоке.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    let _com_guard = ComGuard;

    // SAFETY: дескриптор текущего модуля.
    let hinstance =
        unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW failed: {e}"))? };

    let class_name = w!("YutatePlayerWindowClass");
    // SAFETY: системный курсор-стрелка.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(player_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: class_name,
        ..Default::default()
    };

    // SAFETY: `wc` валиден; класс регистрируется один раз.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err("RegisterClassExW(Player) failed".to_string());
    }

    let title_utf16: Vec<u16> = config
        .title
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `GetSystemMetrics` без предусловий.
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
        .map_err(|e| format!("CreateWindowExW(Player) failed: {e}"))?
    };

    let alive = Arc::new(AtomicBool::new(true));
    let mut host = PlayerHost::create(hwnd, Arc::clone(&alive), &config)?;
    let info = host.info.clone();
    host.render_overlay()?;

    // SAFETY: показываем окно до запуска плеера, чтобы пользователь сразу видел интерфейс.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };

    if let Err(e) = callbacks.on_ready(&mut host, &info) {
        alive.store(false, Ordering::Release);
        callbacks.on_shutdown();
        // SAFETY: закрываем окно при ошибке инициализации плеера.
        let _ = unsafe { DestroyWindow(hwnd) };
        return Err(e);
    }

    PLAYER_STATE.with(|cell| {
        *cell.borrow_mut() = Some(PlayerWindowState {
            host,
            callbacks: Box::new(callbacks),
        });
    });

    // SAFETY: запускаем таймер обновления статистики (500 мс) и при необходимости таймер автовыхода.
    unsafe {
        SetTimer(hwnd, PLAYER_TICK_TIMER_ID, PLAYER_TICK_INTERVAL_MS, None);
        if let Some(ms) = config.exit_after_ms {
            SetTimer(hwnd, PLAYER_EXIT_TIMER_ID, ms, None);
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

    alive.store(false, Ordering::Release);
    PLAYER_STATE.with(|cell| {
        if let Some(mut state) = cell.borrow_mut().take() {
            state.callbacks.on_shutdown();
            // `state.callbacks` (включая `MediaEnginePlayer`) освобождается до `state.host` (D3D11/DComp).
            drop(state.callbacks);
            drop(state.host);
        }
    });

    Ok(())
}

/// Обработчик сообщений окна плеера.
///
/// # Safety
/// Вызывается Windows из цикла сообщений UI-потока с валидным `HWND`.
unsafe extern "system" fn player_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_MEDIA_EVENT => {
            PLAYER_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.callbacks.on_media_wakeup(&mut state.host);
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if width > 0 && height > 0 {
                PLAYER_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        let _ = state.host.resize(width, height);
                        state.callbacks.on_resize(&mut state.host, width, height);
                        let _ = state.host.render_overlay();
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            PLAYER_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    let _ = state.host.render_overlay();
                }
            });
            // SAFETY: подтверждаем перерисовку.
            let _ = unsafe { ValidateRect(hwnd, None) };
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                // SAFETY: закрываем окно по Esc.
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            let mapped = if vk == VK_SPACE.0 {
                Some(PlayerKey::Space)
            } else if vk == VK_LEFT.0 {
                Some(PlayerKey::Left)
            } else if vk == VK_RIGHT.0 {
                Some(PlayerKey::Right)
            } else if vk == VK_Q.0 {
                Some(PlayerKey::Quality)
            } else {
                None
            };
            if let Some(key) = mapped {
                PLAYER_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.callbacks.on_key(&mut state.host, key);
                    }
                });
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == PLAYER_TICK_TIMER_ID {
                PLAYER_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.callbacks.on_tick(&mut state.host);
                    }
                });
            } else if wparam.0 == PLAYER_EXIT_TIMER_ID {
                // SAFETY: останавливаем таймеры и закрываем окно.
                let _ = unsafe { KillTimer(hwnd, PLAYER_EXIT_TIMER_ID) };
                let _ = unsafe { KillTimer(hwnd, PLAYER_TICK_TIMER_ID) };
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: останавливаем таймеры и закрываем окно.
            let _ = unsafe { KillTimer(hwnd, PLAYER_TICK_TIMER_ID) };
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            PLAYER_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.host.alive.store(false, Ordering::Release);
                }
            });
            // SAFETY: завершаем цикл сообщений.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // SAFETY: обработчик по умолчанию.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
