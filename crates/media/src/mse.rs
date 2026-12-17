//! Media Source Extensions (MSE) на Windows 8.1+:
//! `IMFMediaEngineClassFactoryEx::CreateMediaSourceExtension` + `IMFMediaEngineExtension`
//! + два `IMFSourceBuffer` (видео и аудио) + матрица `IsTypeSupported`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use windows::core::{implement, IUnknown, Interface, BSTR, HRESULT};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, E_NOTIMPL, HANDLE, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAsyncCallback, IMFAsyncResult, IMFAttributes,
    IMFByteStream, IMFDXGIDeviceManager, IMFMediaEngine, IMFMediaEngineClassFactory,
    IMFMediaEngineClassFactoryEx, IMFMediaEngineEx, IMFMediaEngineExtension,
    IMFMediaEngineExtension_Impl, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    IMFMediaSourceExtension, IMFMediaSourceExtensionNotify, IMFMediaSourceExtensionNotify_Impl,
    IMFShutdown, IMFSourceBuffer, IMFSourceBufferNotify, IMFSourceBufferNotify_Impl,
    MFCreateAsyncResult, MFCreateAttributes, MFInvokeCallback, MFARGB, MF_MEDIA_ENGINE_CALLBACK,
    MF_MEDIA_ENGINE_CANPLAY, MF_MEDIA_ENGINE_CANPLAY_MAYBE, MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED,
    MF_MEDIA_ENGINE_CANPLAY_PROBABLY, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EXTENSION,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_MSE_CALLBACK, MF_MSE_ERROR_NOERROR,
    MF_MSE_READY_CLOSED, MF_MSE_READY_ENDED, MF_MSE_READY_OPEN, MF_OBJECT_MEDIASOURCE,
    MF_OBJECT_TYPE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};

use crate::{create_dxgi_device_manager, propvariant_to_u64, MediaEvent, MfGuard, PlayerStats};
use windows::Win32::Media::MediaFoundation::{
    MF_MEDIA_ENGINE_STATISTIC, MF_MEDIA_ENGINE_STATISTIC_BUFFER_PROGRESS,
    MF_MEDIA_ENGINE_STATISTIC_BYTES_DOWNLOADED, MF_MEDIA_ENGINE_STATISTIC_FRAMES_CORRUPTED,
    MF_MEDIA_ENGINE_STATISTIC_FRAMES_DROPPED, MF_MEDIA_ENGINE_STATISTIC_FRAMES_PER_SECOND,
    MF_MEDIA_ENGINE_STATISTIC_FRAMES_RENDERED,
};

/// Идентификатор дорожки MSE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
}

/// События Media Engine + MSE + SourceBuffer, доставляемые в UI-поток.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MseEvent {
    Media(MediaEvent),
    SourceOpen,
    SourceEnded,
    SourceClose,
    BufferUpdateStart(TrackKind),
    BufferUpdate(TrackKind),
    BufferUpdateEnd(TrackKind),
    BufferAbort(TrackKind),
    BufferError(TrackKind, i32),
}

/// Буферизованный интервал времени `[start, end]` в секундах.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange {
    pub start: f64,
    pub end: f64,
}

/// Эталонный список MIME-строк для проверки матрицы кодеков (задача 0.5).
pub const CODEC_PROBE_LIST: &[(&str, &str)] = &[
    ("avc1_baseline", "video/mp4; codecs=\"avc1.42E01E\""),
    ("avc1_main_720p30", "video/mp4; codecs=\"avc1.4D401F\""),
    ("avc1_high_720p60", "video/mp4; codecs=\"avc1.640020\""),
    ("avc1_high_1080p", "video/mp4; codecs=\"avc1.640028\""),
    ("vp9_mp4", "video/mp4; codecs=\"vp09.00.31.08\""),
    ("vp9_webm", "video/webm; codecs=\"vp9\""),
    ("av01_mp4", "video/mp4; codecs=\"av01.0.05M.08\""),
    ("av01_mp4_10bit", "video/mp4; codecs=\"av01.0.08M.10\""),
    ("mp4a_aac_lc", "audio/mp4; codecs=\"mp4a.40.2\""),
    ("mp4a_he_aac", "audio/mp4; codecs=\"mp4a.40.5\""),
    ("opus_webm", "audio/webm; codecs=\"opus\""),
    ("opus_mp4", "audio/mp4; codecs=\"opus\""),
];

/// Результат проверки одного кодека через MSE `IsTypeSupported` и MediaEngine `CanPlayType`.
#[derive(Debug, Clone)]
pub struct CodecProbeRow {
    pub id: &'static str,
    pub mime: &'static str,
    pub mse_supported: bool,
    pub can_play_type: &'static str,
}

fn can_play_label(v: MF_MEDIA_ENGINE_CANPLAY) -> &'static str {
    if v == MF_MEDIA_ENGINE_CANPLAY_PROBABLY {
        "probably"
    } else if v == MF_MEDIA_ENGINE_CANPLAY_MAYBE {
        "maybe"
    } else if v == MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED {
        "no"
    } else {
        "unknown"
    }
}

static LIVE_ENGINE_NOTIFY: AtomicUsize = AtomicUsize::new(0);
static LIVE_SOURCE_NOTIFY: AtomicUsize = AtomicUsize::new(0);
static LIVE_BUFFER_NOTIFY: AtomicUsize = AtomicUsize::new(0);
static LIVE_EXT_BRIDGE: AtomicUsize = AtomicUsize::new(0);

/// Число активных COM-коллбэков MSE (engine, source, buffer, bridge) для диагностики утечек.
pub fn live_mse_com_counts() -> (usize, usize, usize, usize) {
    (
        LIVE_ENGINE_NOTIFY.load(Ordering::Relaxed),
        LIVE_SOURCE_NOTIFY.load(Ordering::Relaxed),
        LIVE_BUFFER_NOTIFY.load(Ordering::Relaxed),
        LIVE_EXT_BRIDGE.load(Ordering::Relaxed),
    )
}

#[implement(IMFMediaEngineNotify)]
struct MseEngineNotify {
    tx: Sender<MseEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl MseEngineNotify {
    fn new(tx: Sender<MseEvent>, wakeup: Arc<dyn Fn() + Send + Sync>) -> Self {
        LIVE_ENGINE_NOTIFY.fetch_add(1, Ordering::Relaxed);
        Self { tx, wakeup }
    }
}

impl Drop for MseEngineNotify {
    fn drop(&mut self) {
        LIVE_ENGINE_NOTIFY.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IMFMediaEngineNotify_Impl for MseEngineNotify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows_core::Result<()> {
        let _ = self
            .tx
            .send(MseEvent::Media(MediaEvent::from_raw(event, param1, param2)));
        (self.wakeup)();
        Ok(())
    }
}

#[implement(IMFMediaSourceExtensionNotify)]
struct MseSourceNotify {
    tx: Sender<MseEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl MseSourceNotify {
    fn new(tx: Sender<MseEvent>, wakeup: Arc<dyn Fn() + Send + Sync>) -> Self {
        LIVE_SOURCE_NOTIFY.fetch_add(1, Ordering::Relaxed);
        Self { tx, wakeup }
    }
}

impl Drop for MseSourceNotify {
    fn drop(&mut self) {
        LIVE_SOURCE_NOTIFY.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IMFMediaSourceExtensionNotify_Impl for MseSourceNotify_Impl {
    fn OnSourceOpen(&self) {
        let _ = self.tx.send(MseEvent::SourceOpen);
        (self.wakeup)();
    }

    fn OnSourceEnded(&self) {
        let _ = self.tx.send(MseEvent::SourceEnded);
        (self.wakeup)();
    }

    fn OnSourceClose(&self) {
        let _ = self.tx.send(MseEvent::SourceClose);
        (self.wakeup)();
    }
}

#[implement(IMFSourceBufferNotify)]
struct MseBufferNotify {
    kind: TrackKind,
    tx: Sender<MseEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl MseBufferNotify {
    fn new(kind: TrackKind, tx: Sender<MseEvent>, wakeup: Arc<dyn Fn() + Send + Sync>) -> Self {
        LIVE_BUFFER_NOTIFY.fetch_add(1, Ordering::Relaxed);
        Self { kind, tx, wakeup }
    }
}

impl Drop for MseBufferNotify {
    fn drop(&mut self) {
        LIVE_BUFFER_NOTIFY.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IMFSourceBufferNotify_Impl for MseBufferNotify_Impl {
    fn OnUpdateStart(&self) {
        let _ = self.tx.send(MseEvent::BufferUpdateStart(self.kind));
        (self.wakeup)();
    }

    fn OnAbort(&self) {
        let _ = self.tx.send(MseEvent::BufferAbort(self.kind));
        (self.wakeup)();
    }

    fn OnError(&self, hr: HRESULT) {
        let _ = self.tx.send(MseEvent::BufferError(self.kind, hr.0));
        (self.wakeup)();
    }

    fn OnUpdate(&self) {
        let _ = self.tx.send(MseEvent::BufferUpdate(self.kind));
        (self.wakeup)();
    }

    fn OnUpdateEnd(&self) {
        let _ = self.tx.send(MseEvent::BufferUpdateEnd(self.kind));
        (self.wakeup)();
    }
}

/// Потокобезопасный слот для передачи `IMFMediaSourceExtension` в `IMFMediaEngineExtension`
/// и гарантированного сброса ссылки при `shutdown()` (разрыв цикла COM-ссылок).
struct BridgeMseSlot(Mutex<Option<IUnknown>>);

// SAFETY: `IMFMediaSourceExtension` потокобезопасен (вызывается из рабочих потоков MF),
// а доступ к `Option<IUnknown>` сериализован через `Mutex`.
unsafe impl Send for BridgeMseSlot {}
unsafe impl Sync for BridgeMseSlot {}

/// Мост `IMFMediaEngineExtension`, передающий наш `IMFMediaSourceExtension` движку `IMFMediaEngine`
/// при вызове `SetSource("mse://dash")` (официальный шаблон Win32 MSE с Windows 8.1).
#[implement(IMFMediaEngineExtension)]
struct MseExtensionBridge {
    mse: Arc<BridgeMseSlot>,
}

impl MseExtensionBridge {
    fn new(mse: Arc<BridgeMseSlot>) -> Self {
        LIVE_EXT_BRIDGE.fetch_add(1, Ordering::Relaxed);
        Self { mse }
    }
}

impl Drop for MseExtensionBridge {
    fn drop(&mut self) {
        LIVE_EXT_BRIDGE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IMFMediaEngineExtension_Impl for MseExtensionBridge_Impl {
    fn CanPlayType(
        &self,
        _audioonly: BOOL,
        _mimetype: &BSTR,
    ) -> windows_core::Result<MF_MEDIA_ENGINE_CANPLAY> {
        // Возвращаем NOT_SUPPORTED, чтобы `IMFMediaEngine::CanPlayType` проверял реальные
        // системные кодеки, а не фиктивный ответ моста (на `SetSource` / `BeginCreateObject` не влияет).
        Ok(MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED)
    }

    fn BeginCreateObject(
        &self,
        _bstrurl: &BSTR,
        _pbytestream: Option<&IMFByteStream>,
        r#type: MF_OBJECT_TYPE,
        ppiunknowncancelcookie: *mut Option<IUnknown>,
        pcallback: Option<&IMFAsyncCallback>,
        punkstate: Option<&IUnknown>,
    ) -> windows_core::Result<()> {
        if !ppiunknowncancelcookie.is_null() {
            // SAFETY: обнуляем выходной cookie отмены по контракту COM.
            unsafe {
                *ppiunknowncancelcookie = None;
            }
        }
        if r#type != MF_OBJECT_MEDIASOURCE {
            return Err(E_NOTIMPL.into());
        }
        let Some(callback) = pcallback else {
            return Err(E_INVALIDARG.into());
        };
        let obj = self
            .mse
            .0
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| windows_core::Error::from(E_NOTIMPL))?;

        // SAFETY: `MFCreateAsyncResult` и `MFInvokeCallback` (`mfplat.dll`, Vista+)
        // асинхронно доставляют `IMFMediaSourceExtension` обратно в `IMFMediaEngine`.
        unsafe {
            let async_res: IMFAsyncResult = MFCreateAsyncResult(&obj, callback, punkstate)?;
            MFInvokeCallback(&async_res)?;
        }
        Ok(())
    }

    fn CancelObjectCreation(
        &self,
        _piunknowncancelcookie: Option<&IUnknown>,
    ) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EndCreateObject(&self, presult: Option<&IMFAsyncResult>) -> windows_core::Result<IUnknown> {
        let result = presult.ok_or_else(|| windows_core::Error::from(E_INVALIDARG))?;
        // SAFETY: извлекаем объект, ранее переданный в `MFCreateAsyncResult`.
        unsafe { result.GetObject() }
    }
}

/// Автономная (без окна) проверка матрицы `IsTypeSupported` / `CanPlayType` на текущей ОС.
/// Безопасно работает на Windows 8.1 x86 и Windows 10/11.
pub fn probe_codec_matrix_headless() -> Result<Vec<CodecProbeRow>, String> {
    // SAFETY: STA COM инициализируется на текущем потоке для создания MF-фабрики.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let _mf = MfGuard::startup()?;

    let res = (|| -> Result<Vec<CodecProbeRow>, String> {
        // SAFETY: `CLSID_MFMediaEngineClassFactory` (Windows 8+) + `IMFMediaEngineClassFactoryEx` (Windows 8.1+).
        let factory: IMFMediaEngineClassFactory = unsafe {
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(MFMediaEngineClassFactory): {e}"))?
        };
        let factory_ex: IMFMediaEngineClassFactoryEx = factory
            .cast()
            .map_err(|e| format!("QueryInterface(IMFMediaEngineClassFactoryEx): {e}"))?;

        let (tx, _rx) = mpsc::channel();
        let noop: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});

        let mse_notify: IMFMediaSourceExtensionNotify =
            MseSourceNotify::new(tx.clone(), Arc::clone(&noop)).into();
        let mut mse_attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: `MFCreateAttributes` (`mfplat.dll`, Vista+).
        unsafe {
            MFCreateAttributes(&mut mse_attrs_opt, 1)
                .map_err(|e| format!("MFCreateAttributes(mse): {e}"))?;
        }
        let mse_attrs = mse_attrs_opt.ok_or("MFCreateAttributes(mse) null")?;
        // SAFETY: задаём callback MSE.
        let mse: IMFMediaSourceExtension = unsafe {
            mse_attrs
                .SetUnknown(&MF_MSE_CALLBACK, &mse_notify)
                .map_err(|e| format!("SetUnknown(MF_MSE_CALLBACK): {e}"))?;
            factory_ex
                .CreateMediaSourceExtension(0, &mse_attrs)
                .map_err(|e| format!("CreateMediaSourceExtension: {e}"))?
        };

        let me_notify: IMFMediaEngineNotify = MseEngineNotify::new(tx, noop).into();
        let mut me_attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: `MFCreateAttributes` для `IMFMediaEngine`; на Windows 8.1 обязателен `VIDEO_OUTPUT_FORMAT`.
        unsafe {
            MFCreateAttributes(&mut me_attrs_opt, 2)
                .map_err(|e| format!("MFCreateAttributes(me): {e}"))?;
        }
        let me_attrs = me_attrs_opt.ok_or("MFCreateAttributes(me) null")?;
        // SAFETY: создаём минимальный `IMFMediaEngine` (с BGRA-форматом для совместимости с Windows 8.1).
        let engine: IMFMediaEngine = unsafe {
            me_attrs
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &me_notify)
                .map_err(|e| format!("SetUnknown(MF_MEDIA_ENGINE_CALLBACK): {e}"))?;
            me_attrs
                .SetUINT32(
                    &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                )
                .map_err(|e| format!("SetUINT32(VIDEO_OUTPUT_FORMAT): {e}"))?;
            factory
                .CreateInstance(0, &me_attrs)
                .map_err(|e| format!("CreateInstance(IMFMediaEngine): {e}"))?
        };

        let rows = query_codec_matrix(&mse, &engine);

        // SAFETY: закрываем Media Engine до освобождения COM/MF.
        let _ = unsafe { engine.Shutdown() };
        Ok(rows)
    })();

    drop(_mf);
    if com_ok {
        // SAFETY: парный `CoUninitialize`.
        unsafe { CoUninitialize() };
    }
    res
}

fn query_codec_matrix(
    mse: &IMFMediaSourceExtension,
    engine: &IMFMediaEngine,
) -> Vec<CodecProbeRow> {
    let mut rows = Vec::with_capacity(CODEC_PROBE_LIST.len());
    for &(id, mime) in CODEC_PROBE_LIST {
        let bstr = BSTR::from(mime);
        // SAFETY: `IsTypeSupported` (Windows 8.1+) и `CanPlayType` (Windows 8+) — read-only запросы.
        let (mse_ok, can_play) = unsafe {
            let ok = mse.IsTypeSupported(&bstr).as_bool();
            let cp = engine
                .CanPlayType(&bstr)
                .map(can_play_label)
                .unwrap_or("err");
            (ok, cp)
        };
        rows.push(CodecProbeRow {
            id,
            mime,
            mse_supported: mse_ok,
            can_play_type: can_play,
        });
    }
    rows
}

/// Определяет поддерживаемые кодеки на текущей ОС через `IMFMediaSourceExtension::IsTypeSupported`.
/// H.264 всегда ставится первым (D-008); на Windows 8.1 обычно доступны только H.264 + AAC.
pub fn codec_caps_from_rows(rows: &[CodecProbeRow]) -> yt_core::extract::CodecCaps {
    use yt_core::extract::{Codec, CodecCaps};

    let has = |prefix: &str| {
        rows.iter()
            .any(|r| r.id.starts_with(prefix) && r.mse_supported)
    };
    let mut video = Vec::new();
    if has("avc1") {
        video.push(Codec::H264);
    }
    if has("vp9") {
        video.push(Codec::Vp9);
    }
    if has("av01") {
        video.push(Codec::Av1);
    }
    if video.is_empty() {
        video.push(Codec::H264);
    }
    CodecCaps {
        video,
        opus_audio: has("opus"),
    }
}

/// Автономно определяет `CodecCaps` машины (результат кэшируется на время работы процесса);
/// при любой ошибке возвращает безопасный минимум 8.1 (H.264 + AAC).
pub fn detect_codec_caps_headless() -> yt_core::extract::CodecCaps {
    static CACHED_CAPS: std::sync::OnceLock<yt_core::extract::CodecCaps> =
        std::sync::OnceLock::new();
    CACHED_CAPS
        .get_or_init(|| {
            probe_codec_matrix_headless()
                .map(|rows| codec_caps_from_rows(&rows))
                .unwrap_or_default()
        })
        .clone()
}

/// Плеер DASH (раздельные видео и аудио потоки) на базе `IMFMediaEngine` + `IMFMediaSourceExtension`.
///
/// Порядок полей критичен для `Drop`: сначала освобождаются SourceBuffer, MSE, Engine, DXGI Manager,
/// и в последнюю очередь `_mf_guard` (`MFShutdown`).
pub struct MseMediaEnginePlayer {
    video_buffer: Option<IMFSourceBuffer>,
    audio_buffer: Option<IMFSourceBuffer>,
    bridge_mse: Arc<BridgeMseSlot>,
    mse: IMFMediaSourceExtension,
    engine_ex: IMFMediaEngineEx,
    engine: IMFMediaEngine,
    _dxgi_manager: IMFDXGIDeviceManager,
    _mf_guard: MfGuard,
    tx: Sender<MseEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
    is_shutdown: bool,
}

impl MseMediaEnginePlayer {
    /// Создаёт `IMFMediaEngine` в режиме DXGI + DirectComposition с подключённым `IMFMediaSourceExtension`.
    pub fn new(
        d3d_device: &ID3D11Device,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(Self, Receiver<MseEvent>), String> {
        let mf_guard = MfGuard::startup()?;
        let (dxgi_manager, _) = create_dxgi_device_manager(d3d_device)?;
        Self::create_with_dxgi_manager(dxgi_manager, mf_guard, on_event_wakeup, false)
    }

    /// `audio_only`: движок без видео (`MF_MEDIA_ENGINE_AUDIOONLY`, без swapchain) — режим «только звук».
    pub(crate) fn new_shared(
        dxgi_manager: IMFDXGIDeviceManager,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
        audio_only: bool,
    ) -> Result<(Self, Receiver<MseEvent>), String> {
        let mf_guard = MfGuard::startup()?;
        Self::create_with_dxgi_manager(dxgi_manager, mf_guard, on_event_wakeup, audio_only)
    }

    fn create_with_dxgi_manager(
        dxgi_manager: IMFDXGIDeviceManager,
        mf_guard: MfGuard,
        on_event_wakeup: Arc<dyn Fn() + Send + Sync>,
        audio_only: bool,
    ) -> Result<(Self, Receiver<MseEvent>), String> {
        let (tx, rx) = mpsc::channel();

        // SAFETY: `CLSID_MFMediaEngineClassFactory` (Windows 8+) + `IMFMediaEngineClassFactoryEx` (Windows 8.1+).
        let factory: IMFMediaEngineClassFactory = unsafe {
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(MFMediaEngineClassFactory) failed: {e}"))?
        };
        let factory_ex: IMFMediaEngineClassFactoryEx = factory
            .cast()
            .map_err(|e| format!("QueryInterface(IMFMediaEngineClassFactoryEx) failed: {e}"))?;

        let mse_notify: IMFMediaSourceExtensionNotify =
            MseSourceNotify::new(tx.clone(), Arc::clone(&on_event_wakeup)).into();

        let mut mse_attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: `MFCreateAttributes` (`mfplat.dll`).
        unsafe {
            MFCreateAttributes(&mut mse_attrs_opt, 1)
                .map_err(|e| format!("MFCreateAttributes(mse) failed: {e}"))?;
        }
        let mse_attrs = mse_attrs_opt.ok_or("MFCreateAttributes(mse) returned null")?;
        // SAFETY: создаём `IMFMediaSourceExtension` (Windows 8.1+).
        let mse: IMFMediaSourceExtension = unsafe {
            mse_attrs
                .SetUnknown(&MF_MSE_CALLBACK, &mse_notify)
                .map_err(|e| format!("SetUnknown(MF_MSE_CALLBACK) failed: {e}"))?;
            factory_ex
                .CreateMediaSourceExtension(0, &mse_attrs)
                .map_err(|e| format!("CreateMediaSourceExtension failed: {e}"))?
        };

        let mse_unk: IUnknown = mse
            .cast()
            .map_err(|e| format!("QueryInterface(IUnknown from MSE) failed: {e}"))?;
        let bridge_mse = Arc::new(BridgeMseSlot(Mutex::new(Some(mse_unk))));
        let ext_bridge: IMFMediaEngineExtension =
            MseExtensionBridge::new(Arc::clone(&bridge_mse)).into();

        let me_notify: IMFMediaEngineNotify =
            MseEngineNotify::new(tx.clone(), Arc::clone(&on_event_wakeup)).into();

        let mut attrs_opt: Option<IMFAttributes> = None;
        // SAFETY: `MFCreateAttributes` (`mfplat.dll`).
        unsafe {
            MFCreateAttributes(&mut attrs_opt, 5)
                .map_err(|e| format!("MFCreateAttributes(me) failed: {e}"))?;
        }
        let attrs = attrs_opt.ok_or("MFCreateAttributes(me) returned null")?;

        // SAFETY: подключаем callback, DXGI-менеджер, BGRA-формат и наш `IMFMediaEngineExtension` с MSE.
        unsafe {
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &me_notify)
                .map_err(|e| format!("SetUnknown(CALLBACK): {e}"))?;
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &dxgi_manager)
                .map_err(|e| format!("SetUnknown(DXGI_MANAGER): {e}"))?;
            attrs
                .SetUINT32(
                    &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                )
                .map_err(|e| format!("SetUINT32(VIDEO_OUTPUT_FORMAT): {e}"))?;
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_EXTENSION, &ext_bridge)
                .map_err(|e| format!("SetUnknown(MF_MEDIA_ENGINE_EXTENSION): {e}"))?;
        }

        // SAFETY: создаём `IMFMediaEngine`, включаем WindowlessSwapchainMode (DirectComposition).
        // `MF_MEDIA_ENGINE_AUDIOONLY` = 0x1 (mfmediaengine.h): видеопоток не нужен.
        let create_flags: u32 = if audio_only { 0x1 } else { 0 };
        let engine: IMFMediaEngine = unsafe {
            factory
                .CreateInstance(create_flags, &attrs)
                .map_err(|e| format!("IMFMediaEngineClassFactory::CreateInstance failed: {e}"))?
        };
        let engine_ex: IMFMediaEngineEx = engine
            .cast()
            .map_err(|e| format!("QueryInterface(IMFMediaEngineEx) failed: {e}"))?;

        unsafe {
            if !audio_only {
                engine_ex
                    .EnableWindowlessSwapchainMode(true)
                    .map_err(|e| format!("EnableWindowlessSwapchainMode(true) failed: {e}"))?;
            }
            let _ = engine.SetAutoPlay(true);
            let _ = engine_ex.EnableTimeUpdateTimer(true);
        }

        Ok((
            Self {
                video_buffer: None,
                audio_buffer: None,
                bridge_mse,
                mse,
                engine_ex,
                engine,
                _dxgi_manager: dxgi_manager,
                _mf_guard: mf_guard,
                tx,
                wakeup: on_event_wakeup,
                is_shutdown: false,
            },
            rx,
        ))
    }

    /// Возвращает матрицу поддержки кодеков для текущего MSE/MediaEngine.
    pub fn probe_codecs(&self) -> Vec<CodecProbeRow> {
        query_codec_matrix(&self.mse, &self.engine)
    }

    /// Запускает подключение MSE к `IMFMediaEngine` (вызывает `IMFMediaEngineExtension::BeginCreateObject`
    /// и затем `OnSourceOpen`).
    pub fn open_mse_source(&self) -> Result<(), String> {
        let bstr = BSTR::from("mse://yutate-dash");
        // SAFETY: `SetSource` инициирует резолвинг через наш `MseExtensionBridge`.
        unsafe {
            self.engine
                .SetSource(&bstr)
                .map_err(|e| format!("IMFMediaEngine::SetSource(mse) failed: {e}"))
        }
    }

    /// Проверяет поддержку конкретного MIME-типа в `IMFMediaSourceExtension::IsTypeSupported`.
    pub fn is_type_supported(&self, mime: &str) -> bool {
        let bstr = BSTR::from(mime);
        // SAFETY: read-only вызов `IsTypeSupported` (Windows 8.1+).
        unsafe { self.mse.IsTypeSupported(&bstr).as_bool() }
    }

    /// Возвращает строковое состояние `IMFMediaSourceExtension::GetReadyState`.
    pub fn mse_ready_state(&self) -> &'static str {
        // SAFETY: read-only вызов `GetReadyState`.
        let st = unsafe { self.mse.GetReadyState() };
        if st == MF_MSE_READY_OPEN {
            "open"
        } else if st == MF_MSE_READY_ENDED {
            "ended"
        } else if st == MF_MSE_READY_CLOSED {
            "closed"
        } else {
            "unknown"
        }
    }

    /// Создаёт `IMFSourceBuffer` для видео или аудио после события `OnSourceOpen`.
    pub fn add_source_buffer(&mut self, kind: TrackKind, mime: &str) -> Result<(), String> {
        let notify: IMFSourceBufferNotify =
            MseBufferNotify::new(kind, self.tx.clone(), Arc::clone(&self.wakeup)).into();
        let bstr = BSTR::from(mime);
        // SAFETY: `AddSourceBuffer` вызывается после `OnSourceOpen` (Windows 8.1+).
        let sb = unsafe {
            self.mse
                .AddSourceBuffer(&bstr, &notify)
                .map_err(|e| format!("AddSourceBuffer({kind:?}, {mime}) failed: {e}"))?
        };
        match kind {
            TrackKind::Video => self.video_buffer = Some(sb),
            TrackKind::Audio => self.audio_buffer = Some(sb),
        }
        Ok(())
    }

    /// Задаёт полную длительность медиапотока в MSE (вызывать, когда ни один SourceBuffer не `updating`).
    pub fn set_duration(&self, duration_secs: f64) -> Result<(), String> {
        if !duration_secs.is_finite() || duration_secs <= 0.0 {
            return Ok(());
        }
        // SAFETY: `IMFMediaSourceExtension::SetDuration` (Windows 8.1+).
        unsafe {
            self.mse
                .SetDuration(duration_secs)
                .map_err(|e| format!("MSE::SetDuration({duration_secs:.2}) failed: {e}"))
        }
    }

    /// Сигнализирует MSE о завершении подачи всех сегментов.
    pub fn set_end_of_stream(&self) -> Result<(), String> {
        // SAFETY: `SetEndOfStream` (Windows 8.1+).
        unsafe {
            self.mse
                .SetEndOfStream(MF_MSE_ERROR_NOERROR)
                .map_err(|e| format!("MSE::SetEndOfStream failed: {e}"))
        }
    }

    fn buffer(&self, kind: TrackKind) -> Option<&IMFSourceBuffer> {
        match kind {
            TrackKind::Video => self.video_buffer.as_ref(),
            TrackKind::Audio => self.audio_buffer.as_ref(),
        }
    }

    pub fn is_updating(&self, kind: TrackKind) -> bool {
        let Some(sb) = self.buffer(kind) else {
            return false;
        };
        // SAFETY: read-only `GetUpdating`.
        unsafe { sb.GetUpdating().as_bool() }
    }

    pub fn append_bytes(&self, kind: TrackKind, data: &[u8]) -> Result<(), String> {
        let sb = self
            .buffer(kind)
            .ok_or_else(|| format!("SourceBuffer({kind:?}) not created"))?;
        // SAFETY: `IMFSourceBuffer::Append` копирует буфер внутрь MSE до возврата (Windows 8.1+).
        unsafe {
            sb.Append(data).map_err(|e| {
                format!(
                    "SourceBuffer({kind:?})::Append({} B) failed: {e}",
                    data.len()
                )
            })
        }
    }

    pub fn remove_range(&self, kind: TrackKind, start: f64, end: f64) -> Result<(), String> {
        if end <= start {
            return Ok(());
        }
        let sb = self
            .buffer(kind)
            .ok_or_else(|| format!("SourceBuffer({kind:?}) not created"))?;
        // SAFETY: `IMFSourceBuffer::Remove` асинхронно удаляет старый диапазон `[start, end]`.
        unsafe {
            sb.Remove(start, end).map_err(|e| {
                format!("SourceBuffer({kind:?})::Remove({start:.2}..{end:.2}) failed: {e}")
            })
        }
    }

    pub fn abort_buffer(&self, kind: TrackKind) -> Result<(), String> {
        let sb = self
            .buffer(kind)
            .ok_or_else(|| format!("SourceBuffer({kind:?}) not created"))?;
        // SAFETY: `IMFSourceBuffer::Abort` сбрасывает текущий парсер при перемотке.
        unsafe {
            sb.Abort()
                .map_err(|e| format!("SourceBuffer({kind:?})::Abort failed: {e}"))
        }
    }

    /// Возвращает все буферизованные интервалы `IMFSourceBuffer::GetBuffered()`.
    pub fn buffered_ranges(&self, kind: TrackKind) -> Vec<TimeRange> {
        let Some(sb) = self.buffer(kind) else {
            return Vec::new();
        };
        // SAFETY: `GetBuffered` возвращает `IMFMediaTimeRange`.
        let Ok(tr) = (unsafe { sb.GetBuffered() }) else {
            return Vec::new();
        };
        let len = unsafe { tr.GetLength() };
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            if let (Ok(start), Ok(end)) = (unsafe { tr.GetStart(i) }, unsafe { tr.GetEnd(i) }) {
                out.push(TimeRange { start, end });
            }
        }
        out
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

    pub fn update_video_rect(&self, width: u32, height: u32) -> Result<(), String> {
        let dst = RECT {
            left: 0,
            top: 0,
            right: width.max(1) as i32,
            bottom: height.max(1) as i32,
        };
        let border = MFARGB {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbAlpha: 255,
        };
        // SAFETY: `UpdateVideoStream` (Windows 8+).
        unsafe {
            self.engine_ex
                .UpdateVideoStream(None, Some(&dst), Some(&border))
                .map_err(|e| format!("UpdateVideoStream failed: {e}"))
        }
    }

    pub fn video_swapchain_handle(&self) -> Result<HANDLE, String> {
        // SAFETY: `GetVideoSwapchainHandle` (Windows 8+); владельцем остаётся Media Engine.
        let handle = unsafe {
            self.engine_ex
                .GetVideoSwapchainHandle()
                .map_err(|e| format!("GetVideoSwapchainHandle failed: {e}"))?
        };
        if handle.is_invalid() || handle.0.is_null() {
            return Err("GetVideoSwapchainHandle returned null".to_string());
        }
        Ok(handle)
    }

    fn get_stat_u64(&self, id: MF_MEDIA_ENGINE_STATISTIC) -> u64 {
        // SAFETY: `GetStatistics` возвращает `PROPVARIANT`.
        unsafe { self.engine_ex.GetStatistics(id) }
            .ok()
            .and_then(|pv| propvariant_to_u64(&pv))
            .unwrap_or(0)
    }

    pub fn query_stats(&self) -> PlayerStats {
        let mut w = 0u32;
        let mut h = 0u32;
        // SAFETY: `self.engine` валиден.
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

    pub fn shutdown(&mut self) {
        if !self.is_shutdown {
            self.is_shutdown = true;
            // Разрываем возможный цикл COM-ссылок `MediaEngine -> MseExtensionBridge -> MSE`.
            if let Ok(mut guard) = self.bridge_mse.0.lock() {
                *guard = None;
            }
            // SAFETY: останавливаем движок, сбрасываем и удаляем буферы до освобождения COM и `MFShutdown`.
            unsafe {
                let _ = self.engine.Pause();
                if let Some(sb) = self.video_buffer.take() {
                    let _ = sb.Abort();
                    let _ = self.mse.RemoveSourceBuffer(&sb);
                }
                if let Some(sb) = self.audio_buffer.take() {
                    let _ = sb.Abort();
                    let _ = self.mse.RemoveSourceBuffer(&sb);
                }
                if let Ok(sd) = self.mse.cast::<IMFShutdown>() {
                    let _ = sd.Shutdown();
                }
                let _ = self.engine.Shutdown();
            }
        }
    }
}

impl Drop for MseMediaEnginePlayer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Возвращает конец буферизованного интервала, покрывающего `time_secs` (или `None`).
pub fn buffered_end_at(ranges: &[TimeRange], time_secs: f64) -> Option<f64> {
    ranges
        .iter()
        .find(|r| r.start <= time_secs + 0.5 && r.end >= time_secs)
        .map(|r| r.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_buffered_end_covering_playhead() {
        let ranges = vec![
            TimeRange {
                start: 0.0,
                end: 25.0,
            },
            TimeRange {
                start: 60.0,
                end: 90.0,
            },
        ];
        assert_eq!(buffered_end_at(&ranges, 10.0), Some(25.0));
        assert_eq!(buffered_end_at(&ranges, 40.0), None);
        assert_eq!(buffered_end_at(&ranges, 60.0), Some(90.0));
    }

    #[test]
    fn headless_codec_matrix_runs_and_supports_h264_and_aac() {
        let rows = probe_codec_matrix_headless().expect("MSE codec matrix probe");
        assert_eq!(rows.len(), CODEC_PROBE_LIST.len());
        let h264 = rows
            .iter()
            .find(|r| r.id == "avc1_main_720p30")
            .expect("h264 row");
        let aac = rows
            .iter()
            .find(|r| r.id == "mp4a_aac_lc")
            .expect("aac row");
        assert!(h264.mse_supported, "expected H.264 720p MSE support");
        assert!(aac.mse_supported, "expected AAC-LC MSE support");
    }
}
