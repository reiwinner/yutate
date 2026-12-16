//! Единый графический стек оболочки: D3D11 (FL 9_3+, video support + multithread),
//! Direct2D 1.1, DirectWrite, DirectComposition (4 слоя: фон, видео, retained-контент, UI-оверлей),
//! обработка потери устройства с автоматическим откатом на WARP и безопасный `RenderContext`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::Arc;

use platform::sysinfo::GpuSnapshot;
use windows::core::{w, IUnknown, Interface, HRESULT};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1Layer,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_PRIMITIVE_BLEND_COPY, D2D1_PRIMITIVE_BLEND_SOURCE_OVER,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_9_3,
};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual, DCOMPOSITION_FRAME_STATISTICS,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_ADAPTER_DESC,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::images::{ImageCache, ImageKey};
use crate::types::{Color, Point, Rect, Size, TextAlign, TextStyle, Theme};
use crate::wic::{DecodedBitmap, MAX_TEXTURE_DIM};
use crate::{driver_type_name, feature_level_name};

/// Максимум GPU-текстур `ID2D1Bitmap1` в кэше immediate-режима (~12–16 МиБ, AGENTS.md правило 4).
const GPU_BITMAP_CACHE_MAX_ENTRIES: usize = 64;

const DXGI_ERROR_DEVICE_REMOVED_HR: i32 = 0x887A_0005u32 as i32;
const DXGI_ERROR_DEVICE_RESET_HR: i32 = 0x887A_0007u32 as i32;
const DXGI_ERROR_DRIVER_INTERNAL_ERROR_HR: i32 = 0x887A_0020u32 as i32;
const D2DERR_RECREATE_TARGET_HR: i32 = 0x8899_000Cu32 as i32;

/// Проверяет, сигнализирует ли HRESULT о потере графического устройства (требуется пересоздание стека).
pub fn is_device_lost_hresult(hr: HRESULT) -> bool {
    matches!(
        hr.0,
        DXGI_ERROR_DEVICE_REMOVED_HR
            | DXGI_ERROR_DEVICE_RESET_HR
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR_HR
            | D2DERR_RECREATE_TARGET_HR
    )
}

/// Проверяет текстовую ошибку `windows::core::Error` на признаки потери устройства.
pub fn is_device_lost_error_text(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("0x887a0005")
        || lower.contains("0x887a0007")
        || lower.contains("0x8899000c")
        || lower.contains("0x887a0020")
}

/// Хост видеоповерхности DirectComposition (контракт между потоками А и Б).
///
/// Видеовизуал расположен под UI-оверлеем и над слоем фона: страница видео (A3)
/// привязывает swapchain от `IMFMediaEngineEx::GetVideoSwapchainHandle`, задаёт
/// логический прямоугольник `set_rect` (в DIP) и видимость `set_visible`,
/// а прозрачные элементы управления поверх видео рисуются обычным `RenderContext`.
pub struct VideoSurfaceHost {
    dcomp_device: IDCompositionDevice,
    video_visual: IDCompositionVisual,
    surface: Option<IUnknown>,
    rect: Rect,
    visible: bool,
    dpi_scale: f32,
    dirty: bool,
}

impl VideoSurfaceHost {
    pub(crate) fn new(
        dcomp_device: IDCompositionDevice,
        video_visual: IDCompositionVisual,
        dpi_scale: f32,
    ) -> Self {
        let mut host = Self {
            dcomp_device,
            video_visual,
            surface: None,
            rect: Rect::default(),
            visible: false,
            dpi_scale,
            dirty: false,
        };
        host.apply_visual_props();
        host
    }

    pub(crate) fn set_dpi_scale(&mut self, dpi_scale: f32) {
        self.dpi_scale = dpi_scale.max(0.5);
        self.apply_visual_props();
    }

    /// Привязывает хэндл composition swapchain от `IMFMediaEngineEx::GetVideoSwapchainHandle`.
    /// Владельцем `handle` остаётся Media Engine (`CloseHandle` не вызывается).
    pub fn set_swapchain_handle(&mut self, handle: HANDLE) -> Result<(), String> {
        // SAFETY: `CreateSurfaceFromHandle` и `SetContent` доступны в `dcomp.dll` с Windows 8.0.
        unsafe {
            let surface = self
                .dcomp_device
                .CreateSurfaceFromHandle(handle)
                .map_err(|e| format!("CreateSurfaceFromHandle failed: {e}"))?;
            self.surface = Some(surface);
            self.visible = true;
        }
        self.apply_visual_props();
        Ok(())
    }

    /// Отвязывает текущую видеоповерхность и скрывает видеовизуал (вызывать в `Page::on_leave`).
    pub fn clear_swapchain(&mut self) {
        self.surface = None;
        self.visible = false;
        // SAFETY: отвязываем содержимое от валидного визуала DirectComposition.
        unsafe {
            let _ = self.video_visual.SetContent(None);
        }
        self.dirty = true;
    }

    /// Задаёт область отображения видео в логических пикселях (DIP).
    pub fn set_rect(&mut self, rect: Rect) {
        if self.rect != rect {
            self.rect = rect;
            self.apply_visual_props();
        }
    }

    /// Текущий логический прямоугольник видео (DIP).
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// Физический размер области видео (в пикселях) для `IMFMediaEngineEx::UpdateVideoStream`.
    pub fn physical_size(&self) -> (u32, u32) {
        let w = (self.rect.width * self.dpi_scale).round().max(1.0) as u32;
        let h = (self.rect.height * self.dpi_scale).round().max(1.0) as u32;
        (w, h)
    }

    /// Управляет видимостью видеовизуала.
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            self.apply_visual_props();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible && self.surface.is_some()
    }

    pub(crate) fn take_dirty(&mut self) -> bool {
        let d = self.dirty;
        self.dirty = false;
        d
    }

    fn apply_visual_props(&mut self) {
        let s = self.dpi_scale.max(0.5);
        // SAFETY: все вызовы `IDCompositionVisual` доступны в `dcomp.dll` с Windows 8.0.
        unsafe {
            if self.visible {
                if let Some(surf) = &self.surface {
                    let _ = self.video_visual.SetContent(surf);
                } else {
                    let _ = self.video_visual.SetContent(None);
                }
                let _ = self.video_visual.SetOffsetX2((self.rect.x * s).round());
                let _ = self.video_visual.SetOffsetY2((self.rect.y * s).round());
                let clip = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: (self.rect.width * s).round().max(0.0),
                    bottom: (self.rect.height * s).round().max(0.0),
                };
                let _ = self.video_visual.SetClip2(&clip);
            } else {
                let _ = self.video_visual.SetContent(None);
                let empty = D2D_RECT_F::default();
                let _ = self.video_visual.SetClip2(&empty);
            }
        }
        self.dirty = true;
    }
}

struct CachedGpuBitmap {
    bitmap: ID2D1Bitmap1,
    last_used: u64,
}

/// Кэш шрифтовых форматов DirectWrite (по шкале `docs/DESIGN.md`).
pub(crate) struct TypographyCache {
    pub dwrite: IDWriteFactory,
    formats_wrap: HashMap<TextStyle, IDWriteTextFormat>,
    formats_nowrap: HashMap<TextStyle, IDWriteTextFormat>,
}

impl TypographyCache {
    fn new() -> Result<Self, String> {
        // SAFETY: `DWriteCreateFactory` доступен с Windows 7.
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?
        };
        let styles = [
            TextStyle::PageTitle,
            TextStyle::SectionTitle,
            TextStyle::Subheading,
            TextStyle::Body,
            TextStyle::BodyStrong,
            TextStyle::Small,
            TextStyle::Badge,
            TextStyle::Mono,
        ];
        let mut formats_wrap = HashMap::new();
        let mut formats_nowrap = HashMap::new();
        for style in styles {
            formats_wrap.insert(style, create_dwrite_format(&dwrite, style, true)?);
            formats_nowrap.insert(style, create_dwrite_format(&dwrite, style, false)?);
        }
        Ok(Self {
            dwrite,
            formats_wrap,
            formats_nowrap,
        })
    }

    pub(crate) fn format(&self, style: TextStyle, wrap: bool) -> &IDWriteTextFormat {
        if wrap {
            &self.formats_wrap[&style]
        } else {
            &self.formats_nowrap[&style]
        }
    }

    pub(crate) fn create_layout(
        &self,
        text: &str,
        style: TextStyle,
        max_w: f32,
        max_h: f32,
        align: TextAlign,
        wrap: bool,
    ) -> Result<IDWriteTextLayout, String> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let fmt = self.format(style, wrap);
        // SAFETY: `dwrite` и `fmt` валидны на UI-потоке.
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&utf16, fmt, max_w.max(1.0), max_h.max(1.0))
                .map_err(|e| format!("CreateTextLayout failed: {e}"))?;
            let dw_align = match align {
                TextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
            };
            let _ = layout.SetTextAlignment(dw_align);
            Ok(layout)
        }
    }

    pub(crate) fn measure_text(&self, text: &str, max_width: f32, style: TextStyle, wrap: bool) -> Size {
        let Ok(layout) = self.create_layout(text, style, max_width, 4096.0, TextAlign::Leading, wrap)
        else {
            return Size::default();
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: `layout` валиден; получаем метрики текста.
        if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
            Size::new(metrics.widthIncludingTrailingWhitespace, metrics.height)
        } else {
            Size::default()
        }
    }
}

fn create_dwrite_format(
    factory: &IDWriteFactory,
    style: TextStyle,
    wrap: bool,
) -> Result<IDWriteTextFormat, String> {
    let (family, weight) = match style {
        TextStyle::PageTitle | TextStyle::SectionTitle => (w!("Segoe UI"), DWRITE_FONT_WEIGHT_LIGHT),
        TextStyle::BodyStrong | TextStyle::Badge => (w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD),
        TextStyle::Mono => (w!("Consolas"), DWRITE_FONT_WEIGHT_REGULAR),
        TextStyle::Subheading | TextStyle::Body | TextStyle::Small => {
            (w!("Segoe UI"), DWRITE_FONT_WEIGHT_REGULAR)
        }
    };
    let size_dip = style.size_dip();

    // SAFETY: DirectWrite API Windows 7+.
    unsafe {
        let fmt = factory
            .CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_dip,
                w!("ru-RU"),
            )
            .map_err(|e| format!("CreateTextFormat({style:?}) failed: {e}"))?;
        let _ = fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
        if let Ok(ellipsis) = factory.CreateEllipsisTrimmingSign(&fmt) {
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trim, &ellipsis);
        }
        Ok(fmt)
    }
}

/// Единый графический стек оболочки (один D3D11 + D2D + DWrite + DComp на всё приложение).
pub(crate) struct GraphicsStack {
    pub d3d_device: ID3D11Device,
    pub dcomp_device: IDCompositionDevice,
    pub _dcomp_target: IDCompositionTarget,
    pub _root_visual: IDCompositionVisual,
    pub bg_visual: IDCompositionVisual,
    pub bg_surface: IDCompositionSurface,
    pub page_content_visual: IDCompositionVisual,
    pub _ui_overlay_visual: IDCompositionVisual,
    pub swap_chain: IDXGISwapChain1,
    pub _d2d_factory: ID2D1Factory1,
    pub _d2d_device: ID2D1Device,
    pub d2d_context: ID2D1DeviceContext,
    pub brush: ID2D1SolidColorBrush,
    pub typography: TypographyCache,
    pub video_host: VideoSurfaceHost,
    pub surface_alpha_ignore: bool,
    pub driver: &'static str,
    pub feature_level: &'static str,
    pub video_support: bool,
    pub adapter_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_mib: u64,
    pub phys_width: u32,
    pub phys_height: u32,
    pub dpi: u32,
    pub generation: u64,
    pub dcomp_dirty: bool,
    pub last_dcomp_frame_time: i64,
    gpu_bitmaps: HashMap<ImageKey, CachedGpuBitmap>,
    gpu_bitmap_tick: u64,
}

impl GraphicsStack {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create(
        hwnd: HWND,
        phys_width: u32,
        phys_height: u32,
        dpi: u32,
        force_warp: bool,
        max_feature_level_9_3: bool,
        bg_color: Color,
        generation: u64,
    ) -> Result<Self, String> {
        let phys_width = phys_width.max(1);
        let phys_height = phys_height.max(1);
        let dpi_scale = dpi as f32 / 96.0;

        let (d3d_device, driver_type, feature_level, video_support) =
            create_shell_d3d11_device(force_warp, max_feature_level_9_3)?;

        // Потокобезопасность D3D11 обязательна для общего использования с Media Foundation (A2/A3).
        if let Ok(mt) = d3d_device.cast::<ID3D10Multithread>() {
            // SAFETY: `ID3D10Multithread` доступен на D3D11-устройстве с Windows 7.
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| format!("QueryInterface IDXGIDevice failed: {e}"))?;

        // SAFETY: получаем адаптер, его описание и фабрику DXGI 1.2 (Windows 8+).
        let (dxgi_factory, adapter_desc) = unsafe {
            let adapter: IDXGIAdapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("IDXGIDevice::GetAdapter failed: {e}"))?;
            let desc = adapter.GetDesc().unwrap_or_default();
            let factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| format!("IDXGIAdapter::GetParent(IDXGIFactory2) failed: {e}"))?;
            (factory, desc)
        };

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: phys_width,
            Height: phys_height,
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

        // SAFETY: `CreateSwapChainForComposition` доступен с Windows 8.0.
        let swap_chain: IDXGISwapChain1 = unsafe {
            dxgi_factory
                .CreateSwapChainForComposition(&d3d_device, &swap_desc, None)
                .map_err(|e| format!("CreateSwapChainForComposition failed: {e}"))?
        };

        // SAFETY: дерево DirectComposition:
        // root -> bg_visual (снизу) -> video_visual -> page_content_visual -> ui_overlay_visual (сверху).
        // По MSDN `AddVisual(v, false, None)` добавляет визуал ПОВЕРХ всех существующих детей.
        let (
            dcomp_device,
            dcomp_target,
            root_visual,
            bg_visual,
            video_visual,
            page_content_visual,
            ui_overlay_visual,
        ) = unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| format!("DCompositionCreateDevice failed: {e}"))?;
            let target: IDCompositionTarget = device
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| format!("CreateTargetForHwnd failed: {e}"))?;
            let root = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(root) failed: {e}"))?;
            let bg = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(bg) failed: {e}"))?;
            let video = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(video) failed: {e}"))?;
            let page_content = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(page_content) failed: {e}"))?;
            let overlay = device
                .CreateVisual()
                .map_err(|e| format!("CreateVisual(overlay) failed: {e}"))?;
            overlay
                .SetContent(&swap_chain)
                .map_err(|e| format!("overlay.SetContent failed: {e}"))?;

            root.AddVisual(&bg, false, None)
                .map_err(|e| format!("AddVisual(bg) failed: {e}"))?;
            root.AddVisual(&video, false, None)
                .map_err(|e| format!("AddVisual(video) failed: {e}"))?;
            root.AddVisual(&page_content, false, None)
                .map_err(|e| format!("AddVisual(page_content) failed: {e}"))?;
            root.AddVisual(&overlay, false, None)
                .map_err(|e| format!("AddVisual(overlay) failed: {e}"))?;
            target
                .SetRoot(&root)
                .map_err(|e| format!("SetRoot failed: {e}"))?;

            (device, target, root, bg, video, page_content, overlay)
        };

        // SAFETY: Direct2D 1.1 (`ID2D1Factory1`, `ID2D1Device`, `ID2D1DeviceContext`), Windows 8.0+.
        let (d2d_factory, d2d_device, d2d_context, brush) = unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
            let device: ID2D1Device = factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| format!("ID2D1Factory1::CreateDevice failed: {e}"))?;
            let context: ID2D1DeviceContext = device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("CreateDeviceContext failed: {e}"))?;
            context.SetDpi(dpi as f32, dpi as f32);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = context
                .CreateSolidColorBrush(&Color::WHITE.to_d2d(), None)
                .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))?;
            (factory, device, context, brush)
        };

        let (bg_surface, surface_alpha_ignore) = create_dcomp_surface_auto(&dcomp_device, 64, 64)?;
        // SAFETY: привязываем фон 64×64 к `bg_visual` и растягиваем до размера окна.
        unsafe {
            bg_visual
                .SetContent(&bg_surface)
                .map_err(|e| format!("bg_visual.SetContent failed: {e}"))?;
        }

        let typography = TypographyCache::new()?;
        let video_host = VideoSurfaceHost::new(dcomp_device.clone(), video_visual, dpi_scale);

        let adapter_name = decode_adapter_desc(&adapter_desc);
        let mut stack = Self {
            d3d_device,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _root_visual: root_visual,
            bg_visual,
            bg_surface,
            page_content_visual,
            _ui_overlay_visual: ui_overlay_visual,
            swap_chain,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_context,
            brush,
            typography,
            video_host,
            surface_alpha_ignore,
            driver: driver_type_name(driver_type),
            feature_level: feature_level_name(feature_level),
            video_support,
            adapter_name,
            vendor_id: adapter_desc.VendorId,
            device_id: adapter_desc.DeviceId,
            dedicated_video_mib: (adapter_desc.DedicatedVideoMemory as u64) / (1024 * 1024),
            phys_width,
            phys_height,
            dpi,
            generation,
            dcomp_dirty: true,
            last_dcomp_frame_time: 0,
            gpu_bitmaps: HashMap::new(),
            gpu_bitmap_tick: 0,
        };

        stack.paint_background(bg_color)?;
        stack.update_bg_transform()?;
        Ok(stack)
    }

    pub(crate) fn dpi_scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).max(0.5)
    }

    pub(crate) fn logical_size(&self) -> Size {
        let s = self.dpi_scale();
        Size::new(self.phys_width as f32 / s, self.phys_height as f32 / s)
    }

    pub(crate) fn gpu_snapshot(&self) -> GpuSnapshot {
        GpuSnapshot {
            adapter_name: self.adapter_name.clone(),
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            dedicated_video_mib: self.dedicated_video_mib,
            driver: self.driver.to_string(),
            feature_level: self.feature_level.to_string(),
            video_support: self.video_support,
            dpi: self.dpi,
        }
    }

    pub(crate) fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi.clamp(72, 480);
        // SAFETY: `d2d_context` валиден на UI-потоке.
        unsafe {
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
        }
        self.video_host.set_dpi_scale(self.dpi_scale());
    }

    pub(crate) fn resize(&mut self, phys_width: u32, phys_height: u32) -> Result<(), String> {
        let w = phys_width.max(1);
        let h = phys_height.max(1);
        if w == self.phys_width && h == self.phys_height {
            return Ok(());
        }
        // SAFETY: отвязываем target D2D перед `ResizeBuffers`.
        unsafe {
            self.d2d_context.SetTarget(None);
            self.swap_chain
                .ResizeBuffers(
                    2,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|e| format!("IDXGISwapChain1::ResizeBuffers failed: {e}"))?;
        }
        self.phys_width = w;
        self.phys_height = h;
        self.update_bg_transform()?;
        self.dcomp_dirty = true;
        Ok(())
    }

    pub(crate) fn paint_background(&mut self, color: Color) -> Result<(), String> {
        draw_dcomp_surface_raw(
            &self.d2d_context,
            &self.bg_surface,
            self.surface_alpha_ignore,
            None,
            96.0,
            |ctx| {
                // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                unsafe { ctx.Clear(Some(&color.to_d2d())) };
            },
        )?;
        self.dcomp_dirty = true;
        Ok(())
    }

    fn update_bg_transform(&self) -> Result<(), String> {
        let scale = Matrix3x2 {
            M11: self.phys_width as f32 / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: self.phys_height as f32 / 64.0,
            M31: 0.0,
            M32: 0.0,
        };
        // SAFETY: `bg_visual` валиден.
        unsafe {
            self.bg_visual
                .SetTransform2(&scale)
                .map_err(|e| format!("bg_visual.SetTransform2 failed: {e}"))
        }
    }

    /// Очищает все дочерние визуалы `page_content_visual` (при смене страницы).
    pub(crate) fn clear_page_content_visuals(&mut self) {
        // SAFETY: `RemoveAllVisuals` доступен в `dcomp.dll` с Windows 8.0.
        unsafe {
            let _ = self.page_content_visual.RemoveAllVisuals();
            let _ = self.page_content_visual.SetOffsetX2(0.0);
            let _ = self.page_content_visual.SetOffsetY2(0.0);
        }
        self.dcomp_dirty = true;
    }

    /// Создаёт новую `IDCompositionSurface` с проверкой лимита Direct3D 9_3 (`≤ 4096`).
    pub(crate) fn create_surface(
        &self,
        phys_w: u32,
        phys_h: u32,
    ) -> Result<IDCompositionSurface, String> {
        create_dcomp_surface(
            &self.dcomp_device,
            phys_w.clamp(1, MAX_TEXTURE_DIM),
            phys_h.clamp(1, MAX_TEXTURE_DIM),
            self.surface_alpha_ignore,
        )
    }

    /// Рисует в `IDCompositionSurface` (целиком или частичный `update_rect` в физических пикселях).
    pub(crate) fn draw_surface<F>(
        &self,
        surface: &IDCompositionSurface,
        update_rect: Option<&RECT>,
        dpi: f32,
        paint: F,
    ) -> Result<(), String>
    where
        F: FnOnce(&ID2D1DeviceContext, &ID2D1SolidColorBrush, &TypographyCache),
    {
        draw_dcomp_surface_raw(
            &self.d2d_context,
            surface,
            self.surface_alpha_ignore,
            update_rect,
            dpi,
            |ctx| paint(ctx, &self.brush, &self.typography),
        )
    }

    /// Отрисовывает кадр в `ui_overlay_visual` (прозрачный swapchain поверх видео и retained-контента).
    pub(crate) fn render_ui_overlay<F>(
        &mut self,
        theme: &Theme,
        images: &Arc<ImageCache>,
        draw: F,
    ) -> Result<(), String>
    where
        F: FnOnce(&mut RenderContext<'_>),
    {
        let dpi = self.dpi as f32;
        let dpi_scale = self.dpi_scale();
        let logical_size = self.logical_size();

        let bitmap_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };

        // SAFETY: привязываем backbuffer 0 к `d2d_context`, рисуем кадр, отвязываем target, вызываем `Present`.
        let surface: IDXGISurface = unsafe {
            self.swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("IDXGISwapChain1::GetBuffer(0) failed: {e}"))?
        };
        let target_bmp = unsafe {
            self.d2d_context
                .CreateBitmapFromDxgiSurface(&surface, Some(&bitmap_props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface(ui) failed: {e}"))?
        };

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(dpi, dpi);
            self.d2d_context.BeginDraw();
            self.d2d_context.SetTransform(&identity_matrix());
            self.d2d_context
                .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.d2d_context
                .SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
            self.d2d_context.Clear(Some(&Color::TRANSPARENT.to_d2d()));
        }

        {
            let mut rctx = RenderContext {
                d2d: &self.d2d_context,
                brush: &self.brush,
                typography: &self.typography,
                gpu_bitmaps: &mut self.gpu_bitmaps,
                gpu_bitmap_tick: &mut self.gpu_bitmap_tick,
                images,
                theme: *theme,
                size: logical_size,
                dpi_scale,
                transform_stack: vec![identity_matrix()],
                layer_stack: Vec::new(),
            };
            draw(&mut rctx);
            rctx.finish_stacks();
        }

        let end_res = unsafe {
            let r = self
                .d2d_context
                .EndDraw(None, None)
                .map_err(|e| format!("ID2D1DeviceContext::EndDraw(ui) failed: {e}"));
            self.d2d_context.SetTarget(None);
            drop(target_bmp);
            drop(surface);
            r
        };
        end_res?;

        unsafe {
            self.swap_chain
                .Present(1, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| format!("IDXGISwapChain1::Present failed: {e}"))?;
        }
        Ok(())
    }

    /// Фиксирует изменения DirectComposition. Если `wait_vsync == true` (когда `Present` не вызывался),
    /// синхронизируется с реальным кадровым интервалом DWM (как в прототипе 0.8).
    pub(crate) fn commit_dcomp(&mut self, wait_vsync: bool) -> Result<(), String> {
        let video_dirty = self.video_host.take_dirty();
        if !self.dcomp_dirty && !video_dirty && !wait_vsync {
            return Ok(());
        }
        // SAFETY: `Commit` и `WaitForCommitCompletion` доступны в `dcomp.dll` с Windows 8.0.
        unsafe {
            self.dcomp_device
                .Commit()
                .map_err(|e| format!("IDCompositionDevice::Commit failed: {e}"))?;
            if wait_vsync {
                self.dcomp_device
                    .WaitForCommitCompletion()
                    .map_err(|e| format!("WaitForCommitCompletion failed: {e}"))?;
            }
        }
        self.dcomp_dirty = false;

        if wait_vsync {
            let mut stats = DCOMPOSITION_FRAME_STATISTICS::default();
            // SAFETY: `GetFrameStatistics` доступен в `dcomp.dll` с Windows 8.0.
            if unsafe { self.dcomp_device.GetFrameStatistics(&mut stats) }.is_ok()
                && stats.timeFrequency > 0
            {
                if stats.lastFrameTime == self.last_dcomp_frame_time
                    && stats.nextEstimatedFrameTime > stats.currentTime
                {
                    let remain_ticks = stats.nextEstimatedFrameTime - stats.currentTime;
                    let remain_us =
                        ((remain_ticks as f64 / stats.timeFrequency as f64) * 1_000_000.0)
                            .clamp(0.0, 20_000.0) as u64;
                    if remain_us > 1000 {
                        std::thread::sleep(std::time::Duration::from_micros(remain_us));
                    }
                }
                self.last_dcomp_frame_time = stats.lastFrameTime;
            }
        }

        Ok(())
    }
}

/// Безопасный 2D-контекст отрисовки, передаваемый в `Page::render(&mut self, ctx: &mut RenderContext)`.
/// Все координаты — в логических DIP. Без `unsafe` со стороны вызывающего кода.
pub struct RenderContext<'a> {
    d2d: &'a ID2D1DeviceContext,
    brush: &'a ID2D1SolidColorBrush,
    typography: &'a TypographyCache,
    gpu_bitmaps: &'a mut HashMap<ImageKey, CachedGpuBitmap>,
    gpu_bitmap_tick: &'a mut u64,
    images: &'a Arc<ImageCache>,
    theme: Theme,
    size: Size,
    dpi_scale: f32,
    transform_stack: Vec<Matrix3x2>,
    layer_stack: Vec<ID2D1Layer>,
}

impl<'a> RenderContext<'a> {
    pub fn size(&self) -> Size {
        self.size
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    pub fn images(&self) -> &ImageCache {
        self.images
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        // SAFETY: `d2d` и `brush` валидны внутри активного `BeginDraw`/`EndDraw`.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d.FillRectangle(&rect.to_d2d(), self.brush);
        }
    }

    pub fn stroke_rect(&mut self, rect: Rect, color: Color, stroke_width: f32) {
        if rect.is_empty() || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        let half = stroke_width * 0.5;
        let r = D2D_RECT_F {
            left: rect.x + half,
            top: rect.y + half,
            right: (rect.right() - half).max(rect.x + half),
            bottom: (rect.bottom() - half).max(rect.y + half),
        };
        // SAFETY: `d2d` и `brush` валидны.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d.DrawRectangle(&r, self.brush, stroke_width, None);
        }
    }

    /// Вырезает прозрачное «окно» в UI-оверлее (например, чтобы нижележащее видео просвечивало сквозь фон).
    pub fn punch_transparent_rect(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        // SAFETY: `D2D1_PRIMITIVE_BLEND_COPY` перезаписывает альфа-канал нулями.
        unsafe {
            self.d2d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            self.brush.SetColor(&Color::TRANSPARENT.to_d2d());
            self.d2d.FillRectangle(&rect.to_d2d(), self.brush);
            self.d2d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        }
    }

    pub fn fill_circle(&mut self, center: Point, radius: f32, color: Color) {
        if radius <= 0.0 || color.a <= 0.0 {
            return;
        }
        let ellipse = D2D1_ELLIPSE {
            point: center.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: `d2d` и `brush` валидны.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d.FillEllipse(&ellipse, self.brush);
        }
    }

    pub fn stroke_circle(&mut self, center: Point, radius: f32, color: Color, stroke_width: f32) {
        if radius <= 0.0 || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        let ellipse = D2D1_ELLIPSE {
            point: center.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: `d2d` и `brush` валидны.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d
                .DrawEllipse(&ellipse, self.brush, stroke_width, None);
        }
    }

    pub fn draw_line(&mut self, a: Point, b: Point, color: Color, stroke_width: f32) {
        if color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        // SAFETY: `d2d` и `brush` валидны.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d
                .DrawLine(a.to_d2d(), b.to_d2d(), self.brush, stroke_width, None);
        }
    }

    pub fn draw_text(
        &mut self,
        text: &str,
        rect: Rect,
        style: TextStyle,
        color: Color,
        align: TextAlign,
        wrap: bool,
    ) {
        if text.is_empty() || rect.is_empty() || color.a <= 0.0 {
            return;
        }
        let Ok(layout) =
            self.typography
                .create_layout(text, style, rect.width, rect.height, align, wrap)
        else {
            return;
        };
        // SAFETY: `d2d`, `layout` и `brush` валидны.
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            self.d2d.DrawTextLayout(
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                &layout,
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    pub fn measure_text(&self, text: &str, max_width: f32, style: TextStyle, wrap: bool) -> Size {
        self.typography.measure_text(text, max_width, style, wrap)
    }

    /// Рисует изображение по ключу из `ImageCache` (использует ограниченный GPU LRU-кэш).
    /// Если изображение ещё загружается, ставит его в очередь и возвращает `false`.
    pub fn draw_image(&mut self, rect: Rect, key: &ImageKey) -> bool {
        if rect.is_empty() {
            return false;
        }
        *self.gpu_bitmap_tick = self.gpu_bitmap_tick.wrapping_add(1);
        let tick = *self.gpu_bitmap_tick;
        if let Some(entry) = self.gpu_bitmaps.get_mut(key) {
            entry.last_used = tick;
            let dst = rect.to_d2d();
            // SAFETY: `entry.bitmap` создан этим же `d2d`.
            unsafe {
                self.d2d.DrawBitmap(
                    &entry.bitmap,
                    Some(&dst),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            return true;
        }

        let Some(decoded) = self.images.request(key.clone()) else {
            return false;
        };
        let Ok(bmp) = create_d2d_bitmap_from_decoded(self.d2d, &decoded) else {
            return false;
        };
        let dst = rect.to_d2d();
        // SAFETY: `bmp` создан `self.d2d`.
        unsafe {
            self.d2d.DrawBitmap(
                &bmp,
                Some(&dst),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }

        if self.gpu_bitmaps.len() >= GPU_BITMAP_CACHE_MAX_ENTRIES {
            if let Some(oldest) = self
                .gpu_bitmaps
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                self.gpu_bitmaps.remove(&oldest);
            }
        }
        self.gpu_bitmaps.insert(
            key.clone(),
            CachedGpuBitmap {
                bitmap: bmp,
                last_used: tick,
            },
        );
        true
    }

    pub fn push_clip(&mut self, rect: Rect) {
        // SAFETY: парный `PopAxisAlignedClip` вызывается в `pop_clip`.
        unsafe {
            self.d2d
                .PushAxisAlignedClip(&rect.to_d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    pub fn pop_clip(&mut self) {
        // SAFETY: закрывает последний `PushAxisAlignedClip`.
        unsafe {
            self.d2d.PopAxisAlignedClip();
        }
    }

    pub fn push_translation(&mut self, dx: f32, dy: f32) {
        let cur = *self.transform_stack.last().unwrap_or(&identity_matrix());
        let next = Matrix3x2 {
            M11: cur.M11,
            M12: cur.M12,
            M21: cur.M21,
            M22: cur.M22,
            M31: cur.M31 + dx,
            M32: cur.M32 + dy,
        };
        self.transform_stack.push(next);
        // SAFETY: `d2d` валиден.
        unsafe {
            self.d2d.SetTransform(&next);
        }
    }

    pub fn pop_transform(&mut self) {
        if self.transform_stack.len() > 1 {
            self.transform_stack.pop();
        }
        let cur = *self.transform_stack.last().unwrap_or(&identity_matrix());
        // SAFETY: `d2d` валиден.
        unsafe {
            self.d2d.SetTransform(&cur);
        }
    }

    /// Открывает слой прозрачности для анимации входа страницы (Windows 8.1 fade-in).
    pub fn push_opacity_layer(&mut self, bounds: Rect, opacity: f32) {
        let op = opacity.clamp(0.0, 1.0);
        // SAFETY: `CreateLayer` и `PushLayer` доступны в Direct2D 1.1 (Windows 8.0+).
        unsafe {
            let Ok(layer) = self.d2d.CreateLayer(None) else {
                return;
            };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: bounds.to_d2d(),
                geometricMask: ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: identity_matrix(),
                opacity: op,
                opacityBrush: ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.d2d.PushLayer(&params, &layer);
            self.layer_stack.push(layer);
        }
    }

    pub fn pop_opacity_layer(&mut self) {
        if let Some(_layer) = self.layer_stack.pop() {
            // SAFETY: закрываем последний открытый `PushLayer`.
            unsafe {
                self.d2d.PopLayer();
            }
        }
    }

    fn finish_stacks(&mut self) {
        while !self.layer_stack.is_empty() {
            self.pop_opacity_layer();
        }
        // SAFETY: сбрасываем трансформацию перед `EndDraw`.
        unsafe {
            self.d2d.SetTransform(&identity_matrix());
        }
    }
}

pub(crate) fn identity_matrix() -> Matrix3x2 {
    Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: 0.0,
        M32: 0.0,
    }
}

pub(crate) fn create_d2d_bitmap_from_decoded(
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
            .map_err(|e| format!("CreateBitmap failed: {e}"))
    }
}

pub(crate) fn create_dcomp_surface_auto(
    dcomp_device: &IDCompositionDevice,
    width: u32,
    height: u32,
) -> Result<(IDCompositionSurface, bool), String> {
    // SAFETY: `CreateSurface` доступен в `dcomp.dll` с Windows 8.0.
    match unsafe {
        dcomp_device.CreateSurface(
            width.clamp(1, MAX_TEXTURE_DIM),
            height.clamp(1, MAX_TEXTURE_DIM),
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

pub(crate) fn create_dcomp_surface(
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
    // SAFETY: размеры строго ограничены `MAX_TEXTURE_DIM = 4096` (D3D 9_3).
    unsafe {
        dcomp_device
            .CreateSurface(
                width.clamp(1, MAX_TEXTURE_DIM),
                height.clamp(1, MAX_TEXTURE_DIM),
                DXGI_FORMAT_B8G8R8A8_UNORM,
                alpha,
            )
            .map_err(|e| format!("CreateSurface({width}x{height}) failed: {e}"))
    }
}

/// Безопасная отрисовка Direct2D в `IDCompositionSurface` с гарантированной отвязкой `SetTarget(None)`
/// и освобождением `IDXGISurface` строго ДО вызова `surface.EndDraw()`.
pub(crate) fn draw_dcomp_surface_raw<F>(
    d2d_context: &ID2D1DeviceContext,
    surface: &IDCompositionSurface,
    alpha_ignore: bool,
    update_rect: Option<&RECT>,
    dpi: f32,
    paint: F,
) -> Result<(), String>
where
    F: FnOnce(&ID2D1DeviceContext),
{
    let mut offset = POINT::default();
    let rect_ptr = update_rect.map(|r| r as *const RECT);
    // SAFETY: `surface` валиден; получаем атласную `IDXGISurface` и смещение `offset` в пикселях.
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
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };

    let dpi_scale = (dpi / 96.0).max(0.5);
    let (origin_x, origin_y) = match update_rect {
        Some(r) => (r.left, r.top),
        None => (0, 0),
    };
    // `offset` и `origin` в физических пикселях -> в DIP для D2D-трансформации делим на `dpi_scale`.
    let transform = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: (offset.x - origin_x) as f32 / dpi_scale,
        M32: (offset.y - origin_y) as f32 / dpi_scale,
    };

    let draw_result = (|| -> Result<(), String> {
        // SAFETY: `dxgi_surface` валиден до `surface.EndDraw()`; освобождаем `target_bmp` до выхода.
        unsafe {
            let target_bmp = d2d_context
                .CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface(dcomp) failed: {e}"))?;
            d2d_context.SetTarget(&target_bmp);
            d2d_context.SetDpi(dpi, dpi);
            d2d_context.BeginDraw();
            d2d_context.SetTransform(&transform);
            d2d_context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            if let Some(r) = update_rect {
                let clip = D2D_RECT_F {
                    left: r.left as f32 / dpi_scale,
                    top: r.top as f32 / dpi_scale,
                    right: r.right as f32 / dpi_scale,
                    bottom: r.bottom as f32 / dpi_scale,
                };
                d2d_context.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                paint(d2d_context);
                d2d_context.PopAxisAlignedClip();
            } else {
                paint(d2d_context);
            }
            d2d_context.SetTransform(&identity_matrix());
            let end_res = d2d_context
                .EndDraw(None, None)
                .map_err(|e| format!("ID2D1DeviceContext::EndDraw(dcomp) failed: {e}"));
            d2d_context.SetTarget(None);
            drop(target_bmp);
            end_res
        }
    })();

    drop(dxgi_surface);
    // SAFETY: все ссылки на `IDXGISurface` освобождены; завершаем `surface.EndDraw()`.
    let end_surface = unsafe {
        surface
            .EndDraw()
            .map_err(|e| format!("IDCompositionSurface::EndDraw failed: {e}"))
    };
    draw_result?;
    end_surface
}

/// Удобная отрисовка `DecodedBitmap` в активном `ID2D1DeviceContext` (для retained-поверхностей).
pub(crate) unsafe fn draw_decoded_bitmap_fast(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    decoded: &DecodedBitmap,
) {
    if let Ok(bmp) = create_d2d_bitmap_from_decoded(ctx, decoded) {
        ctx.DrawBitmap(
            &bmp,
            Some(&rect),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );
    }
}

/// Создаёт D3D11-устройство с `BGRA_SUPPORT` + попыткой `VIDEO_SUPPORT` (DXVA для Media Foundation)
/// и автоматическим откатом на WARP.
fn create_shell_d3d11_device(
    force_warp: bool,
    max_feature_level_9_3: bool,
) -> Result<(ID3D11Device, D3D_DRIVER_TYPE, D3D_FEATURE_LEVEL, bool), String> {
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

    let attempts: &[(D3D_DRIVER_TYPE, bool)] = if force_warp {
        &[(D3D_DRIVER_TYPE_WARP, false)]
    } else {
        &[
            (D3D_DRIVER_TYPE_HARDWARE, true),
            (D3D_DRIVER_TYPE_HARDWARE, false),
            (D3D_DRIVER_TYPE_WARP, false),
        ]
    };

    let mut last_err = String::new();
    for &(driver, want_video) in attempts {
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
    Err(format!("D3D11CreateDevice failed: {last_err}"))
}

fn decode_adapter_desc(desc: &DXGI_ADAPTER_DESC) -> String {
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    String::from_utf16_lossy(&desc.Description[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_device_lost_hresults() {
        assert!(is_device_lost_hresult(HRESULT(DXGI_ERROR_DEVICE_REMOVED_HR)));
        assert!(is_device_lost_hresult(HRESULT(DXGI_ERROR_DEVICE_RESET_HR)));
        assert!(is_device_lost_hresult(HRESULT(D2DERR_RECREATE_TARGET_HR)));
        assert!(!is_device_lost_hresult(HRESULT(0)));
        assert!(is_device_lost_error_text("Present failed: 0x887A0005"));
    }
}
