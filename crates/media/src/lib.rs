//! Видеоплеер на базе Media Foundation (`IMFMediaEngine` + `IMFDXGIDeviceManager` + MSE).
//! Все используемые API доступны в Windows 8.1 (минимальная ОС — Windows 8.0 / 8.1).

pub mod dash_net;
pub mod mse;
pub mod player;
pub mod sidx;

pub use dash_net::sanitize_url_for_log;
pub use mse::{detect_codec_caps_headless, TimeRange};
pub use player::{
    BufferStatus, PlaybackMode, Player, PlayerError, PlayerErrorKind, PlayerEvent, PlayerState,
    QualityChoice,
};

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use windows::core::{implement, Interface, BSTR, PROPVARIANT};
use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGIDevice3;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineEx, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFShutdown, MFStartup, MFARGB, MFSTARTUP_FULL,
    MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_CANPLAY,
    MF_MEDIA_ENGINE_EVENT_CANPLAYTHROUGH, MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE,
    MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY, MF_MEDIA_ENGINE_EVENT_FORMATCHANGE,
    MF_MEDIA_ENGINE_EVENT_LOADEDDATA, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
    MF_MEDIA_ENGINE_EVENT_LOADSTART, MF_MEDIA_ENGINE_EVENT_PAUSE, MF_MEDIA_ENGINE_EVENT_PLAY,
    MF_MEDIA_ENGINE_EVENT_PLAYING, MF_MEDIA_ENGINE_EVENT_SEEKED, MF_MEDIA_ENGINE_EVENT_SEEKING,
    MF_MEDIA_ENGINE_EVENT_STALLED, MF_MEDIA_ENGINE_EVENT_TIMEUPDATE, MF_MEDIA_ENGINE_EVENT_WAITING,
    MF_MEDIA_ENGINE_STATISTIC, MF_MEDIA_ENGINE_STATISTIC_BUFFER_PROGRESS,
    MF_MEDIA_ENGINE_STATISTIC_BYTES_DOWNLOADED, MF_MEDIA_ENGINE_STATISTIC_FRAMES_CORRUPTED,
    MF_MEDIA_ENGINE_STATISTIC_FRAMES_DROPPED, MF_MEDIA_ENGINE_STATISTIC_FRAMES_PER_SECOND,
    MF_MEDIA_ENGINE_STATISTIC_FRAMES_RENDERED, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// События `IMFMediaEngineNotify`, доставляемые в UI-поток без блокировки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaEvent {
    LoadStart,
    LoadedMetadata,
    LoadedData,
    CanPlay,
    CanPlayThrough,
    DurationChange,
    FirstFrameReady,
    FormatChange,
    Play,
    Playing,
    Pause,
    Seeking,
    Seeked,
    TimeUpdate,
    Waiting,
    Stalled,
    Ended,
    Error { code: u16, extended_hr: i32 },
    Other(u32),
}

impl MediaEvent {
    pub(crate) fn from_raw(event: u32, param1: usize, param2: u32) -> Self {
        match event as i32 {
            x if x == MF_MEDIA_ENGINE_EVENT_LOADSTART.0 => Self::LoadStart,
            x if x == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 => Self::LoadedMetadata,
            x if x == MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0 => Self::LoadedData,
            x if x == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 => Self::CanPlay,
            x if x == MF_MEDIA_ENGINE_EVENT_CANPLAYTHROUGH.0 => Self::CanPlayThrough,
            x if x == MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE.0 => Self::DurationChange,
            x if x == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 => Self::FirstFrameReady,
            x if x == MF_MEDIA_ENGINE_EVENT_FORMATCHANGE.0 => Self::FormatChange,
            x if x == MF_MEDIA_ENGINE_EVENT_PLAY.0 => Self::Play,
            x if x == MF_MEDIA_ENGINE_EVENT_PLAYING.0 => Self::Playing,
            x if x == MF_MEDIA_ENGINE_EVENT_PAUSE.0 => Self::Pause,
            x if x == MF_MEDIA_ENGINE_EVENT_SEEKING.0 => Self::Seeking,
            x if x == MF_MEDIA_ENGINE_EVENT_SEEKED.0 => Self::Seeked,
            x if x == MF_MEDIA_ENGINE_EVENT_TIMEUPDATE.0 => Self::TimeUpdate,
            x if x == MF_MEDIA_ENGINE_EVENT_WAITING.0 => Self::Waiting,
            x if x == MF_MEDIA_ENGINE_EVENT_STALLED.0 => Self::Stalled,
            x if x == MF_MEDIA_ENGINE_EVENT_ENDED.0 => Self::Ended,
            x if x == MF_MEDIA_ENGINE_EVENT_ERROR.0 => Self::Error {
                code: param1 as u16,
                extended_hr: param2 as i32,
            },
            _ => Self::Other(event),
        }
    }
}

/// Статистика воспроизведения из `IMFMediaEngine` / `IMFMediaEngineEx::GetStatistics`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlayerStats {
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub seeking: bool,
    pub ready_state: u16,
    pub network_state: u16,
    pub native_width: u32,
    pub native_height: u32,
    pub frames_rendered: u64,
    pub frames_dropped: u64,
    pub frames_corrupted: u64,
    /// Текущий FPS по данным MF (`MF_MEDIA_ENGINE_STATISTIC_FRAMES_PER_SECOND`).
    pub fps: f64,
    pub bytes_downloaded: u64,
    pub buffer_progress: u64,
}

impl PlayerStats {
    /// Доля пропущенных кадров (в процентах от суммы отрисованных и пропущенных).
    pub fn dropped_percent(&self) -> f64 {
        drop_rate_percent(self.frames_rendered, self.frames_dropped)
    }
}

/// Вычисляет долю пропущенных кадров в процентах.
pub fn drop_rate_percent(rendered: u64, dropped: u64) -> f64 {
    let total = rendered.saturating_add(dropped);
    if total == 0 {
        0.0
    } else {
        (dropped as f64 / total as f64) * 100.0
    }
}

/// Форматирует секунды в `MM:SS` или `H:MM:SS`.
pub fn format_time_mmss(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--:--".to_string();
    }
    let total = secs.floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Безопасное чтение числового `PROPVARIANT` без вызова `PropVariantToUInt64` (не тянет `propsys.dll`).
pub(crate) fn propvariant_to_u64(pv: &PROPVARIANT) -> Option<u64> {
    // VT_I2=2, VT_I4=3, VT_R4=4, VT_R8=5, VT_UI2=18, VT_UI4=19, VT_I8=20, VT_UI8=21.
    // SAFETY: читаем поле union `PROPVARIANT`, строго соответствующее тегу `vt`.
    unsafe {
        let inner = &pv.as_raw().Anonymous.Anonymous;
        match inner.vt {
            2 => Some(inner.Anonymous.iVal.max(0) as u64),
            3 => Some(inner.Anonymous.lVal.max(0) as u64),
            4 => Some(inner.Anonymous.fltVal.max(0.0) as u64),
            5 => Some(inner.Anonymous.dblVal.max(0.0) as u64),
            18 => Some(inner.Anonymous.uiVal as u64),
            19 => Some(inner.Anonymous.ulVal as u64),
            20 => Some(inner.Anonymous.hVal.max(0) as u64),
            21 => Some(inner.Anonymous.uhVal),
            _ => None,
        }
    }
}

#[implement(IMFMediaEngineNotify)]
struct MediaEngineCallback {
    tx: Sender<MediaEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl IMFMediaEngineNotify_Impl for MediaEngineCallback_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows_core::Result<()> {
        let ev = MediaEvent::from_raw(event, param1, param2);
        let _ = self.tx.send(ev);
        (self.wakeup)();
        Ok(())
    }
}

/// RAII-обёртка над `MFStartup` / `MFShutdown`.
pub(crate) struct MfGuard;

impl MfGuard {
    pub(crate) fn startup() -> Result<Self, String> {
        // SAFETY: `MFStartup` инициализирует Media Foundation (Windows Vista+, `mfplat.dll`).
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup failed: {e}"))?;
        }
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        // SAFETY: парный вызов `MFShutdown` к `MFStartup`.
        let _ = unsafe { MFShutdown() };
    }
}

/// Создаёт `IMFDXGIDeviceManager` и привязывает его к общему `ID3D11Device` (Windows 8+).
pub(crate) fn create_dxgi_device_manager(
    d3d_device: &ID3D11Device,
) -> Result<(IMFDXGIDeviceManager, u32), String> {
    if let Ok(mt) = d3d_device.cast::<ID3D10Multithread>() {
        // SAFETY: `ID3D10Multithread::SetMultithreadProtected` доступен на D3D11-устройстве с Windows 7.
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }

    let mut reset_token: u32 = 0;
    let mut dxgi_manager_opt: Option<IMFDXGIDeviceManager> = None;
    // SAFETY: `MFCreateDXGIDeviceManager` — стандартный API `mfplat.dll` (Windows 8+).
    unsafe {
        MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager_opt)
            .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
    }
    let dxgi_manager =
        dxgi_manager_opt.ok_or_else(|| "MFCreateDXGIDeviceManager returned null".to_string())?;
    // SAFETY: `d3d_device` валиден и соответствует `reset_token`.
    unsafe {
        dxgi_manager
            .ResetDevice(d3d_device, reset_token)
            .map_err(|e| format!("IMFDXGIDeviceManager::ResetDevice failed: {e}"))?;
    }
    Ok((dxgi_manager, reset_token))
}

/// Принудительно сбрасывает отложенные ресурсы D3D11 и DXGI (`IDXGIDevice3::Trim`, Windows 8.1+)
/// после остановки плеера.
pub(crate) fn flush_d3d11_device(d3d_device: &ID3D11Device) {
    // SAFETY: `GetImmediateContext` / `Flush` (Windows 7+) и `IDXGIDevice3::Trim` (Windows 8.1+).
    unsafe {
        if let Ok(ctx) = d3d_device.GetImmediateContext() {
            ctx.ClearState();
            ctx.Flush();
        }
        if let Ok(dxgi3) = d3d_device.cast::<IDXGIDevice3>() {
            dxgi3.Trim();
        }
    }
}

/// Видеоплеер на базе `IMFMediaEngine` + `IMFMediaEngineEx` в режиме DXGI + DirectComposition.
///
/// Порядок полей важен для `Drop`: сначала освобождаются COM-интерфейсы Media Engine и DXGI Manager,
/// и только в самом конце вызывается `MFShutdown()` через `_mf_guard`.
pub struct MediaEnginePlayer {
    engine_ex: IMFMediaEngineEx,
    engine: IMFMediaEngine,
    _dxgi_manager: IMFDXGIDeviceManager,
    _mf_guard: MfGuard,
    is_shutdown: bool,
}

impl MediaEnginePlayer {
    /// Создаёт `IMFMediaEngine` в режиме DXGI + Windowless Swapchain (DirectComposition).
    /// `d3d_device` должен быть создан с `D3D11_CREATE_DEVICE_BGRA_SUPPORT` (и по возможности `VIDEO_SUPPORT`).
    pub fn new(
        d3d_device: &ID3D11Device,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(Self, Receiver<MediaEvent>), String> {
        let mf_guard = MfGuard::startup()?;
        let (dxgi_manager, _) = create_dxgi_device_manager(d3d_device)?;
        Self::create_with_dxgi_manager(dxgi_manager, mf_guard, on_event_wakeup)
    }

    pub(crate) fn new_shared(
        dxgi_manager: IMFDXGIDeviceManager,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(Self, Receiver<MediaEvent>), String> {
        let mf_guard = MfGuard::startup()?;
        Self::create_with_dxgi_manager(dxgi_manager, mf_guard, on_event_wakeup)
    }

    fn create_with_dxgi_manager(
        dxgi_manager: IMFDXGIDeviceManager,
        mf_guard: MfGuard,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(Self, Receiver<MediaEvent>), String> {
        let (tx, rx) = mpsc::channel();
        let notify: IMFMediaEngineNotify = MediaEngineCallback {
            tx,
            wakeup: on_event_wakeup,
        }
        .into();

        // SAFETY: `CoCreateInstance(CLSID_MFMediaEngineClassFactory)` доступен с Windows 8 (COM STA/MTA уже поднят).
        let factory: IMFMediaEngineClassFactory = unsafe {
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(MFMediaEngineClassFactory) failed: {e}"))?
        };

        let mut attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: `MFCreateAttributes` доступен с Windows Vista (`mfplat.dll`).
        unsafe {
            MFCreateAttributes(&mut attrs_opt, 4)
                .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
        }
        let attrs = attrs_opt.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;

        // SAFETY: задаём callback, DXGI-менеджер и BGRA-формат вывода для DirectComposition.
        unsafe {
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)
                .map_err(|e| format!("SetUnknown(MF_MEDIA_ENGINE_CALLBACK) failed: {e}"))?;
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &dxgi_manager)
                .map_err(|e| format!("SetUnknown(MF_MEDIA_ENGINE_DXGI_MANAGER) failed: {e}"))?;
            attrs
                .SetUINT32(
                    &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                )
                .map_err(|e| format!("SetUINT32(VIDEO_OUTPUT_FORMAT) failed: {e}"))?;
        }

        // SAFETY: создаём экземпляр `IMFMediaEngine` (Windows 8+).
        let engine: IMFMediaEngine = unsafe {
            factory
                .CreateInstance(0, &attrs)
                .map_err(|e| format!("IMFMediaEngineClassFactory::CreateInstance failed: {e}"))?
        };
        let engine_ex: IMFMediaEngineEx = engine
            .cast()
            .map_err(|e| format!("QueryInterface(IMFMediaEngineEx) failed: {e}"))?;

        // SAFETY: включаем режим DirectComposition (windowless swapchain, Windows 8+) и автозапуск.
        unsafe {
            engine_ex
                .EnableWindowlessSwapchainMode(true)
                .map_err(|e| format!("EnableWindowlessSwapchainMode(true) failed: {e}"))?;
            let _ = engine.SetAutoPlay(true);
            let _ = engine_ex.EnableTimeUpdateTimer(true);
        }

        Ok((
            Self {
                engine_ex,
                engine,
                _dxgi_manager: dxgi_manager,
                _mf_guard: mf_guard,
                is_shutdown: false,
            },
            rx,
        ))
    }

    /// Задаёт URL источника (например, HTTPS URL itag 18 из `yt-dlp` или путь к файлу).
    pub fn set_source(&self, url: &str) -> Result<(), String> {
        let bstr = BSTR::from(url);
        // SAFETY: `self.engine` валиден; `BSTR` корректно выделен и освобождается при выходе.
        unsafe {
            self.engine
                .SetSource(&bstr)
                .map_err(|e| format!("IMFMediaEngine::SetSource failed: {e}"))
        }
    }

    pub fn play(&self) -> Result<(), String> {
        // SAFETY: `self.engine` валиден.
        unsafe {
            self.engine
                .Play()
                .map_err(|e| format!("IMFMediaEngine::Play failed: {e}"))
        }
    }

    pub fn pause(&self) -> Result<(), String> {
        // SAFETY: `self.engine` валиден.
        unsafe {
            self.engine
                .Pause()
                .map_err(|e| format!("IMFMediaEngine::Pause failed: {e}"))
        }
    }

    /// Переключает паузу и воспроизведение; возвращает `true`, если после переключения плеер на паузе.
    pub fn toggle_play_pause(&self) -> Result<bool, String> {
        // SAFETY: `self.engine` валиден.
        let paused = unsafe { self.engine.IsPaused().as_bool() };
        if paused {
            self.play()?;
            Ok(false)
        } else {
            self.pause()?;
            Ok(true)
        }
    }

    /// Перематывает на `delta_secs` секунд относительно текущей позиции с ограничением `[0, duration]`.
    pub fn seek_relative(&self, delta_secs: f64) -> Result<f64, String> {
        // SAFETY: `self.engine` валиден.
        let (cur, dur) = unsafe { (self.engine.GetCurrentTime(), self.engine.GetDuration()) };
        let mut target = (cur + delta_secs).max(0.0);
        if dur.is_finite() && dur > 0.0 {
            target = target.min((dur - 0.25).max(0.0));
        }
        self.seek_to(target)?;
        Ok(target)
    }

    pub fn seek_to(&self, target_secs: f64) -> Result<(), String> {
        let clamped = target_secs.max(0.0);
        // SAFETY: `self.engine` валиден.
        unsafe {
            self.engine
                .SetCurrentTime(clamped)
                .map_err(|e| format!("IMFMediaEngine::SetCurrentTime({clamped:.2}) failed: {e}"))
        }
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), String> {
        let v = volume.clamp(0.0, 1.0);
        // SAFETY: `IMFMediaEngine::SetVolume` доступен с Windows 8.
        unsafe {
            self.engine
                .SetVolume(v)
                .map_err(|e| format!("IMFMediaEngine::SetVolume({v:.2}) failed: {e}"))
        }
    }

    pub fn volume(&self) -> f64 {
        // SAFETY: `IMFMediaEngine::GetVolume` доступен с Windows 8.
        unsafe { self.engine.GetVolume().clamp(0.0, 1.0) }
    }

    pub fn set_muted(&self, muted: bool) -> Result<(), String> {
        // SAFETY: `IMFMediaEngine::SetMuted` доступен с Windows 8.
        unsafe {
            self.engine
                .SetMuted(muted)
                .map_err(|e| format!("IMFMediaEngine::SetMuted({muted}) failed: {e}"))
        }
    }

    pub fn set_auto_play(&self, auto_play: bool) -> Result<(), String> {
        // SAFETY: `IMFMediaEngine::SetAutoPlay` доступен с Windows 8.
        unsafe {
            self.engine
                .SetAutoPlay(auto_play)
                .map_err(|e| format!("IMFMediaEngine::SetAutoPlay({auto_play}) failed: {e}"))
        }
    }

    pub fn is_muted(&self) -> bool {
        // SAFETY: `IMFMediaEngine::GetMuted` доступен с Windows 8.
        unsafe { self.engine.GetMuted().as_bool() }
    }

    /// Возвращает буферизованные диапазоны `IMFMediaEngine::GetBuffered()`.
    pub fn buffered_ranges(&self) -> Vec<mse::TimeRange> {
        // SAFETY: `IMFMediaEngine::GetBuffered` возвращает `IMFMediaTimeRange` (Windows 8+).
        let Ok(tr) = (unsafe { self.engine.GetBuffered() }) else {
            return Vec::new();
        };
        let len = unsafe { tr.GetLength() };
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            if let (Ok(start), Ok(end)) = (unsafe { tr.GetStart(i) }, unsafe { tr.GetEnd(i) }) {
                out.push(mse::TimeRange { start, end });
            }
        }
        out
    }

    /// Обновляет целевой прямоугольник вывода видео в Windowless Swapchain.
    pub fn update_video_rect(&self, width: u32, height: u32) -> Result<(), String> {
        let w = width.max(1) as i32;
        let h = height.max(1) as i32;
        let dst = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let border = MFARGB {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbAlpha: 255,
        };
        // SAFETY: `self.engine_ex` валиден; передаём валидные ссылки на `RECT` и `MFARGB`.
        unsafe {
            self.engine_ex
                .UpdateVideoStream(None, Some(&dst), Some(&border))
                .map_err(|e| format!("IMFMediaEngineEx::UpdateVideoStream failed: {e}"))
        }
    }

    /// Возвращает хэндл DirectComposition swapchain видеопотока.
    /// Владелец хэндла — сам Media Engine (вызывать `CloseHandle` НЕ нужно).
    pub fn video_swapchain_handle(&self) -> Result<HANDLE, String> {
        // SAFETY: `self.engine_ex` в режиме WindowlessSwapchainMode (Windows 8+).
        let handle = unsafe {
            self.engine_ex
                .GetVideoSwapchainHandle()
                .map_err(|e| format!("GetVideoSwapchainHandle failed: {e}"))?
        };
        if handle.is_invalid() || handle.0.is_null() {
            return Err("GetVideoSwapchainHandle returned null/invalid handle".to_string());
        }
        Ok(handle)
    }

    fn get_stat_u64(&self, id: MF_MEDIA_ENGINE_STATISTIC) -> u64 {
        // SAFETY: `self.engine_ex` валиден; `GetStatistics` возвращает `PROPVARIANT`.
        unsafe { self.engine_ex.GetStatistics(id) }
            .ok()
            .and_then(|pv| propvariant_to_u64(&pv))
            .unwrap_or(0)
    }

    /// Снимает текущую статистику воспроизведения и `IMFMediaEngineEx::GetStatistics`.
    pub fn query_stats(&self) -> PlayerStats {
        let mut w = 0u32;
        let mut h = 0u32;
        // SAFETY: `self.engine` валиден; указатели `w` и `h` валидны.
        let (current_time, duration, paused, ended, seeking, ready_state, network_state) = unsafe {
            let _ = self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h));
            (
                self.engine.GetCurrentTime(),
                self.engine.GetDuration(),
                self.engine.IsPaused().as_bool(),
                self.engine.IsEnded().as_bool(),
                self.engine.IsSeeking().as_bool(),
                self.engine.GetReadyState(),
                self.engine.GetNetworkState(),
            )
        };

        let frames_rendered = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_FRAMES_RENDERED);
        let frames_dropped = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_FRAMES_DROPPED);
        let frames_corrupted = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_FRAMES_CORRUPTED);
        let fps_raw = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_FRAMES_PER_SECOND);
        let bytes_downloaded = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_BYTES_DOWNLOADED);
        let buffer_progress = self.get_stat_u64(MF_MEDIA_ENGINE_STATISTIC_BUFFER_PROGRESS);

        PlayerStats {
            current_time,
            duration,
            paused,
            ended,
            seeking,
            ready_state,
            network_state,
            native_width: w,
            native_height: h,
            frames_rendered,
            frames_dropped,
            frames_corrupted,
            fps: if fps_raw > 1000 {
                fps_raw as f64 / 100.0
            } else {
                fps_raw as f64
            },
            bytes_downloaded,
            buffer_progress,
        }
    }

    /// Корректно останавливает Media Engine перед освобождением D3D11/DComp-ресурсов.
    pub fn shutdown(&mut self) {
        if !self.is_shutdown {
            self.is_shutdown = true;
            // SAFETY: явная остановка и завершение `IMFMediaEngine` до освобождения ресурсов.
            unsafe {
                let _ = self.engine.Pause();
                let _ = self.engine.Shutdown();
            }
        }
    }
}

impl Drop for MediaEnginePlayer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time_mmss_and_hmmss() {
        assert_eq!(format_time_mmss(0.0), "00:00");
        assert_eq!(format_time_mmss(65.4), "01:05");
        assert_eq!(format_time_mmss(3661.0), "1:01:01");
        assert_eq!(format_time_mmss(f64::NAN), "--:--");
        assert_eq!(format_time_mmss(-1.0), "--:--");
    }

    #[test]
    fn calculates_drop_rate_safely() {
        assert_eq!(drop_rate_percent(0, 0), 0.0);
        assert!((drop_rate_percent(99, 1) - 1.0).abs() < 1e-9);
        assert!((drop_rate_percent(1000, 0) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn maps_media_engine_error_event() {
        let ev = MediaEvent::from_raw(MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32, 2, 0x8007_0005);
        assert_eq!(
            ev,
            MediaEvent::Error {
                code: 2,
                extended_hr: 0x8007_0005u32 as i32,
            }
        );
    }
}
