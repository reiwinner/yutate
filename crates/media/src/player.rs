//! Переиспользуемый компонент видеоплеера `media::Player` без собственного окна (1.A2, D-004).
//!
//! - Работает на общем `ID3D11Device` оболочки и отдаёт `swapchain_handle()` для `VideoSurfaceHost`.
//! - По умолчанию играет DASH (раздельные видео и аудио дорожки) через Media Source Extensions (`MSE`),
//!   с сетевой подачей сегментов в фоновом `tokio` (буфер вперёд ≤ 60 с, очистка `Remove`).
//! - При ошибке MSE автоматически откатывается на прогрессивный `itag 18` (если он есть в `PlayableStreams`).
//! - Поддерживает смену качества с сохранением позиции, `play`/`pause`/`seek`/`seek_relative`/`volume`,
//!   восстановление после потери устройства (`reset_device`) и чистое освобождение ресурсов (`close`/`Drop`).
//! - UI-поток никогда не блокируется.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use tokio::task::JoinHandle;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
use yt_core::extract::{CodecCaps, PlayableStreams, QualityOption, StreamFormat};

use crate::dash_net::{
    behind_eviction_range, fetch_range_bytes, load_track_index, sanitize_url_for_log,
    segment_fits_buffer_window, stale_range_after_seek, DashTrackSource, FetchError,
    MAX_SEGMENT_BYTES,
};
use crate::mse::{
    buffered_end_at, detect_codec_caps_headless, MseEvent, MseMediaEnginePlayer, TrackKind,
};
use crate::sidx::DashTrackIndex;
use crate::{
    create_dxgi_device_manager, flush_d3d11_device, MediaEnginePlayer, MediaEvent, MfGuard,
    PlayerStats,
};

/// Режим воспроизведения текущей сессии.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackMode {
    None,
    DashMse,
    Progressive,
}

/// Высокоуровневое состояние плеера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Idle,
    Loading,
    Buffering,
    Playing,
    Paused,
    Ended,
    Error,
}

/// Категория ошибки воспроизведения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerErrorKind {
    Network,
    /// HTTP 403 — ссылки yt-dlp истекли или отклонены, нужно сбросить кэш и переизвлечь потоки.
    Forbidden,
    Decode,
    UnsupportedFormat,
    NoPlayableStreams,
    DeviceLost,
    Other,
}

/// Ошибка плеера: ключ локализации для пользователя (`l10n_key`) и подробности для лога (`detail`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerError {
    pub kind: PlayerErrorKind,
    /// Техническая причина (только в лог, URL очищены от query/подписей).
    pub detail: String,
    /// Ошибка произошла на MSE, а в текущих `PlayableStreams` не было `itag 18` —
    /// вызывающая сторона может выполнить `Extractor::extract_full` и открыть `ProgressiveFallback`.
    pub needs_progressive_reextract: bool,
}

impl PlayerError {
    pub fn new(kind: PlayerErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            needs_progressive_reextract: false,
        }
    }

    pub fn with_progressive_hint(mut self, hint: bool) -> Self {
        self.needs_progressive_reextract = hint;
        self
    }

    /// Ключ понятного текста для человека в таблице локализации (`metro_ui::Strings::error_text`).
    pub fn l10n_key(&self) -> &'static str {
        match self.kind {
            PlayerErrorKind::Network | PlayerErrorKind::Forbidden => "player_error_network",
            PlayerErrorKind::Decode => "player_error_decode",
            PlayerErrorKind::UnsupportedFormat => "player_error_format",
            PlayerErrorKind::NoPlayableStreams => "error_no_playable_formats",
            PlayerErrorKind::DeviceLost | PlayerErrorKind::Other => "player_error_generic",
        }
    }

    /// Нужно ли переизвлечь потоки (HTTP 403 или отказ MSE без `itag 18` в кэше).
    pub fn needs_reextract(&self) -> bool {
        matches!(self.kind, PlayerErrorKind::Forbidden) || self.needs_progressive_reextract
    }
}

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

/// Снимок буферизации текущей сессии.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BufferStatus {
    /// Конец непрерывного буфера от текущей позиции (в секундах).
    pub buffered_end_secs: f64,
    /// Запас буфера вперёд от текущей позиции (минимум по видео/аудио для DASH).
    pub ahead_secs: f64,
    pub video_ahead_secs: f64,
    pub audio_ahead_secs: f64,
    pub evict_count: u32,
}

/// Выбор качества для `Player::open` и `Player::set_quality`.
#[derive(Debug, Clone, PartialEq)]
pub enum QualityChoice {
    /// Автовыбор: лучший DASH не выше `max_height` (по D-008 на 8.1 — 720), иначе готовый файл.
    Auto { max_height: u32 },
    /// Явный вариант из `PlayableStreams::quality_options(...)`.
    Option(QualityOption),
    /// Принудительный готовый файл (`itag 18` или иной совместимый muxed).
    ProgressiveFallback,
}

impl Default for QualityChoice {
    fn default() -> Self {
        Self::Auto { max_height: 720 }
    }
}

/// События плеера, возвращаемые из `Player::poll()` строго на UI-потоке.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    StateChanged(PlayerState),
    PositionChanged {
        position_secs: f64,
        duration_secs: f64,
    },
    DurationChanged(f64),
    BufferChanged(BufferStatus),
    /// Изменение видеоповерхности DirectComposition:
    /// - `Some((w, h))` — готов новый swapchain, вызвать `player.swapchain_handle()` и передать в `VideoSurfaceHost::set_swapchain_handle`;
    /// - `None` — предыдущая сессия закрыта (смена видео/качества), вызвать `VideoSurfaceHost::clear_swapchain()`.
    SwapchainChanged(Option<(u32, u32)>),
    QualityChanged {
        quality: QualityOption,
        mode: PlaybackMode,
        fell_back: bool,
    },
    FirstFrameReady {
        elapsed_ms: u64,
    },
    Seeked {
        position_secs: f64,
    },
    Ended,
    Error(PlayerError),
}

enum DashNetMsg {
    TrackIndexLoaded {
        session_id: u64,
        kind: TrackKind,
        result: Result<DashTrackIndex, FetchError>,
    },
    SegmentLoaded {
        session_id: u64,
        kind: TrackKind,
        generation: u64,
        seg_index: usize,
        result: Result<(u16, Vec<u8>), FetchError>,
    },
}

struct DashTrackState {
    source: DashTrackSource,
    index: Option<DashTrackIndex>,
    buffer_added: bool,
    init_appended: bool,
    next_seg_idx: usize,
    in_flight: bool,
    pending_append: Option<(usize, Vec<u8>)>,
    needs_post_seek_evict: bool,
    bytes_appended: u64,
    segments_appended: u32,
    evict_count: u32,
}

impl DashTrackState {
    fn new(source: DashTrackSource) -> Self {
        Self {
            source,
            index: None,
            buffer_added: false,
            init_appended: false,
            next_seg_idx: 0,
            in_flight: false,
            pending_append: None,
            needs_post_seek_evict: false,
            bytes_appended: 0,
            segments_appended: 0,
            evict_count: 0,
        }
    }

    fn all_segments_appended(&self) -> bool {
        self.index
            .as_ref()
            .map(|idx| self.next_seg_idx >= idx.segments.len())
            .unwrap_or(false)
            && !self.in_flight
            && self.pending_append.is_none()
    }
}

struct MseSession {
    engine: MseMediaEnginePlayer,
    events: Receiver<MseEvent>,
    source_open: bool,
    duration_set: bool,
    eos_signaled: bool,
    seek_generation: u64,
    fallback_duration: f64,
    /// «Только звук»: видеодорожки нет (`video_track` — заглушка без буфера и индекса).
    audio_only: bool,
    video_track: DashTrackState,
    audio_track: DashTrackState,
}

struct ProgressiveSession {
    engine: MediaEnginePlayer,
    events: Receiver<MediaEvent>,
    #[allow(dead_code)]
    sanitized_url: String,
}

enum ActiveBackend {
    None,
    Mse(Box<MseSession>),
    Progressive(Box<ProgressiveSession>),
}

impl ActiveBackend {
    fn shutdown_and_clear(&mut self) {
        match std::mem::replace(self, Self::None) {
            Self::None => {}
            Self::Mse(mut s) => {
                s.engine.shutdown();
            }
            Self::Progressive(mut s) => {
                s.engine.shutdown();
            }
        }
    }

    fn mode(&self) -> PlaybackMode {
        match self {
            Self::None => PlaybackMode::None,
            Self::Mse(_) => PlaybackMode::DashMse,
            Self::Progressive(_) => PlaybackMode::Progressive,
        }
    }
}

/// Переиспользуемый видеоплеер без собственного окна на общем D3D11-устройстве оболочки.
pub struct Player {
    d3d_device: ID3D11Device,
    dxgi_manager: IMFDXGIDeviceManager,
    tokio_handle: tokio::runtime::Handle,
    http: reqwest::Client,
    wakeup: Arc<dyn Fn() + Send + Sync>,
    caps: CodecCaps,
    _mf_guard: MfGuard,

    backend: ActiveBackend,
    net_tx: Sender<DashNetMsg>,
    net_rx: Receiver<DashNetMsg>,
    net_tasks: Vec<JoinHandle<()>>,
    session_id: u64,

    streams: Option<PlayableStreams>,
    current_quality: Option<QualityOption>,
    attempted_progressive_fallback: bool,

    state: PlayerState,
    user_paused: bool,
    playback_started: bool,
    metadata_loaded: bool,
    surface_ready: bool,
    cached_swapchain_handle: Option<HANDLE>,
    pending_seek: Option<f64>,
    volume: f64,
    muted: bool,
    video_size: (u32, u32),

    opened_at: Instant,
    /// Играет вариант «только звук».
    audio_only: bool,
    first_frame_reported: bool,
    last_position: f64,
    last_duration: f64,
    last_buffer: BufferStatus,
    last_native_size: (u32, u32),
    last_stats: PlayerStats,
    pending_events: Vec<PlayerEvent>,

    force_mse_error_for_test: bool,
}

impl Player {
    /// Создаёт плеер на общем `ID3D11Device` оболочки.
    /// `on_wakeup` вызывается из фоновых потоков MF/tokio для пробуждения UI-потока.
    pub fn new(
        d3d_device: ID3D11Device,
        tokio_handle: tokio::runtime::Handle,
        http: reqwest::Client,
        on_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let mf_guard = MfGuard::startup()?;
        let (dxgi_manager, _) = create_dxgi_device_manager(&d3d_device)?;
        let caps = detect_codec_caps_headless();
        let (net_tx, net_rx) = mpsc::channel();
        Ok(Self {
            d3d_device,
            dxgi_manager,
            tokio_handle,
            http,
            wakeup: on_wakeup,
            caps,
            _mf_guard: mf_guard,
            backend: ActiveBackend::None,
            net_tx,
            net_rx,
            net_tasks: Vec::new(),
            session_id: 0,
            streams: None,
            current_quality: None,
            attempted_progressive_fallback: false,
            state: PlayerState::Idle,
            user_paused: false,
            playback_started: false,
            metadata_loaded: false,
            surface_ready: false,
            cached_swapchain_handle: None,
            pending_seek: None,
            volume: 1.0,
            muted: false,
            video_size: (1280, 720),
            opened_at: Instant::now(),
            first_frame_reported: false,
            audio_only: false,
            last_position: 0.0,
            last_duration: 0.0,
            last_buffer: BufferStatus::default(),
            last_native_size: (0, 0),
            last_stats: PlayerStats::default(),
            pending_events: Vec::new(),
            force_mse_error_for_test: false,
        })
    }

    /// Кодеки, поддерживаемые Media Foundation на этой машине (H.264 всегда первый, D-008).
    pub fn codec_caps(&self) -> &CodecCaps {
        &self.caps
    }

    /// Позволяет принудительно симулировать сбой MSE для проверки автоматического отката на `itag 18`.
    pub fn set_force_mse_error_for_test(&mut self, force: bool) {
        self.force_mse_error_for_test = force;
    }

    /// Открывает видео с выбранным качеством (по умолчанию DASH через MSE, при сбое — откат на `itag 18`).
    pub fn open(
        &mut self,
        streams: &PlayableStreams,
        choice: QualityChoice,
    ) -> Result<(), PlayerError> {
        self.open_at(streams, choice, 0.0)
    }

    /// Открывает видео с выбранным качеством, начиная с указанной позиции `start_at_secs`
    /// (для продолжения из истории или повторного открытия после обновления ссылок).
    pub fn open_at(
        &mut self,
        streams: &PlayableStreams,
        choice: QualityChoice,
        start_at_secs: f64,
    ) -> Result<(), PlayerError> {
        self.streams = Some(streams.clone());
        self.attempted_progressive_fallback = false;
        self.open_resolved(choice, start_at_secs.max(0.0), false)
    }

    /// Переключает качество текущего видео без перезапуска страницы с сохранением позиции и паузы.
    pub fn set_quality(&mut self, choice: QualityChoice) -> Result<(), PlayerError> {
        let Some(streams) = self.streams.as_ref() else {
            return Err(PlayerError::new(
                PlayerErrorKind::NoPlayableStreams,
                "set_quality called before open",
            ));
        };
        let target = resolve_quality_choice(streams, &self.caps, &choice).ok_or_else(|| {
            PlayerError::new(
                PlayerErrorKind::NoPlayableStreams,
                "requested quality is not available in PlayableStreams",
            )
        })?;
        if self.current_quality.as_ref() == Some(&target) && self.state != PlayerState::Error {
            return Ok(());
        }
        let resume_pos = self.position();
        let keep_paused = self.user_paused;
        self.attempted_progressive_fallback = target.progressive;
        self.open_resolved(QualityChoice::Option(target), resume_pos, keep_paused)
    }

    /// Доступные варианты качества для открытого видео (последним — «только звук», если есть AAC).
    pub fn available_qualities(&self) -> Vec<QualityOption> {
        self.streams
            .as_ref()
            .map(|s| {
                let mut v = s.quality_options(&self.caps);
                if !s.is_live {
                    if let Some(a) = s.audio_only_option() {
                        v.push(a);
                    }
                }
                v
            })
            .unwrap_or_default()
    }

    /// Сейчас играет только звук (видеоповерхности нет).
    pub fn is_audio_only(&self) -> bool {
        self.audio_only
    }

    pub fn current_quality(&self) -> Option<&QualityOption> {
        self.current_quality.as_ref()
    }

    pub fn mode(&self) -> PlaybackMode {
        self.backend.mode()
    }

    pub fn state(&self) -> PlayerState {
        self.state
    }

    pub fn stats(&self) -> PlayerStats {
        self.last_stats
    }

    pub fn position(&self) -> f64 {
        if let Some(p) = self.pending_seek {
            return p;
        }
        match &self.backend {
            ActiveBackend::Mse(s) => s.engine.query_stats().current_time.max(0.0),
            ActiveBackend::Progressive(s) => s.engine.query_stats().current_time.max(0.0),
            ActiveBackend::None => self.last_position,
        }
    }

    pub fn duration(&self) -> f64 {
        let d = match &self.backend {
            ActiveBackend::Mse(s) => s.engine.query_stats().duration,
            ActiveBackend::Progressive(s) => s.engine.query_stats().duration,
            ActiveBackend::None => self.last_duration,
        };
        if d.is_finite() && d > 0.0 {
            d
        } else if self.last_duration.is_finite() && self.last_duration > 0.0 {
            self.last_duration
        } else {
            self.streams
                .as_ref()
                .map(|s| s.duration_secs)
                .unwrap_or(0.0)
        }
    }

    pub fn buffer_status(&self) -> BufferStatus {
        self.last_buffer
    }

    pub fn play(&mut self) -> Result<(), PlayerError> {
        self.user_paused = false;
        match &self.backend {
            ActiveBackend::Mse(s) => s
                .engine
                .play()
                .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e)),
            ActiveBackend::Progressive(s) => s
                .engine
                .play()
                .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e)),
            ActiveBackend::None => Ok(()),
        }
    }

    pub fn pause(&mut self) -> Result<(), PlayerError> {
        self.user_paused = true;
        match &self.backend {
            ActiveBackend::Mse(s) => s
                .engine
                .pause()
                .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e)),
            ActiveBackend::Progressive(s) => s
                .engine
                .pause()
                .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e)),
            ActiveBackend::None => Ok(()),
        }
    }

    /// Переключает паузу и воспроизведение; возвращает `true`, если плеер поставлен на паузу.
    pub fn toggle_play_pause(&mut self) -> Result<bool, PlayerError> {
        if self.user_paused || self.state == PlayerState::Paused || self.state == PlayerState::Ended
        {
            self.play()?;
            Ok(false)
        } else {
            self.pause()?;
            Ok(true)
        }
    }

    /// Перематывает к позиции `target_secs` с ограничением в `[0, duration]`.
    pub fn seek(&mut self, target_secs: f64) -> Result<f64, PlayerError> {
        let dur = self.duration();
        let target = clamp_seek_target(target_secs, dur);

        if !self.metadata_loaded {
            self.pending_seek = Some(target);
            self.last_position = target;
            if let ActiveBackend::Mse(s) = &mut self.backend {
                s.seek_generation += 1;
                s.eos_signaled = false;
                for track in [&mut s.video_track, &mut s.audio_track] {
                    track.in_flight = false;
                    track.pending_append = None;
                    if let Some(idx) = &track.index {
                        track.next_seg_idx = idx.find_segment_for_time(target);
                    }
                }
            }
            return Ok(target);
        }

        match &mut self.backend {
            ActiveBackend::Mse(s) => {
                s.engine
                    .seek_to(target)
                    .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e))?;
                s.seek_generation += 1;
                s.eos_signaled = false;
                for kind in [TrackKind::Video, TrackKind::Audio] {
                    let buffered = s.engine.buffered_ranges(kind);
                    let covered = buffered
                        .iter()
                        .any(|r| r.start <= target + 0.1 && r.end >= target + 1.0);
                    let track = match kind {
                        TrackKind::Video => &mut s.video_track,
                        TrackKind::Audio => &mut s.audio_track,
                    };
                    if !covered {
                        track.in_flight = false;
                        track.pending_append = None;
                        track.needs_post_seek_evict = true;
                        if let Some(idx) = &track.index {
                            track.next_seg_idx = idx.find_segment_for_time(target);
                        }
                        if s.engine.is_updating(kind) {
                            let _ = s.engine.abort_buffer(kind);
                        }
                    }
                }
                self.pending_seek = None;
                self.last_position = target;
                self.pump_mse_tracks();
                Ok(target)
            }
            ActiveBackend::Progressive(s) => {
                s.engine
                    .seek_to(target)
                    .map_err(|e| PlayerError::new(PlayerErrorKind::Other, e))?;
                self.pending_seek = None;
                self.last_position = target;
                Ok(target)
            }
            ActiveBackend::None => Ok(0.0),
        }
    }

    /// Перематывает относительно текущей позиции на `delta_secs` секунд.
    pub fn seek_relative(&mut self, delta_secs: f64) -> Result<f64, PlayerError> {
        let cur = self.position();
        self.seek(cur + delta_secs)
    }

    /// Задаёт громкость в диапазоне `0.0..=1.0` (сохраняется при смене качества и переоткрытии).
    pub fn set_volume(&mut self, volume: f64) {
        let v = volume.clamp(0.0, 1.0);
        self.volume = v;
        match &self.backend {
            ActiveBackend::Mse(s) => {
                let _ = s.engine.set_volume(v);
            }
            ActiveBackend::Progressive(s) => {
                let _ = s.engine.set_volume(v);
            }
            ActiveBackend::None => {}
        }
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        match &self.backend {
            ActiveBackend::Mse(s) => {
                let _ = s.engine.set_muted(muted);
            }
            ActiveBackend::Progressive(s) => {
                let _ = s.engine.set_muted(muted);
            }
            ActiveBackend::None => {}
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Задаёт физический размер видеообласти (в пикселях, например `VideoSurfaceHost::physical_size()`).
    pub fn set_video_size(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        self.video_size = (w, h);
        match &self.backend {
            ActiveBackend::Mse(s) => {
                let _ = s.engine.update_video_rect(w, h);
            }
            ActiveBackend::Progressive(s) => {
                let _ = s.engine.update_video_rect(w, h);
            }
            ActiveBackend::None => {}
        }
    }

    /// Возвращает хэндл DirectComposition swapchain видеопотока для `VideoSurfaceHost::set_swapchain_handle`.
    /// Владельцем хэндла остаётся `Player` (закрывается через `CloseHandle` при смене формата/закрытии сессии).
    pub fn swapchain_handle(&self) -> Option<HANDLE> {
        self.cached_swapchain_handle
    }

    /// Пересоздаёт активную сессию на новом D3D11-устройстве после потери устройства (`Page::on_device_lost`).
    pub fn reset_device(&mut self, new_d3d_device: ID3D11Device) -> Result<(), PlayerError> {
        let resume_pos = self.position();
        let keep_paused = self.user_paused;
        let active_quality = self.current_quality.clone();
        let had_streams = self.streams.is_some();

        self.close_session();
        let (dxgi_manager, _) = create_dxgi_device_manager(&new_d3d_device)
            .map_err(|e| PlayerError::new(PlayerErrorKind::DeviceLost, e))?;
        self.d3d_device = new_d3d_device;
        self.dxgi_manager = dxgi_manager;

        if had_streams {
            let choice = active_quality
                .map(QualityChoice::Option)
                .unwrap_or_default();
            self.open_resolved(choice, resume_pos, keep_paused)?;
        }
        Ok(())
    }

    /// Полностью останавливает воспроизведение и освобождает все COM/MSE/сетевые ресурсы.
    /// Вызывать в `Page::on_leave` (перед или вместе с `video_host.clear_swapchain()`).
    pub fn close(&mut self) {
        self.close_session();
        self.streams = None;
        self.current_quality = None;
        self.attempted_progressive_fallback = false;
        self.last_position = 0.0;
        self.last_duration = 0.0;
        self.last_buffer = BufferStatus::default();
        self.last_stats = PlayerStats::default();
        self.transition_state(PlayerState::Idle);
    }

    /// Обрабатывает события Media Foundation и сетевых задач, качает сегменты DASH
    /// и возвращает накопленные `PlayerEvent`. Вызывать на UI-потоке при пробуждении и по таймеру.
    pub fn poll(&mut self) -> Vec<PlayerEvent> {
        self.drain_net_messages();
        self.drain_backend_events();

        if matches!(self.backend, ActiveBackend::Mse(_)) {
            self.pump_mse_tracks();
        }

        // Повторная попытка привязать swapchain, если MediaEngine выдал хэндл чуть позже.
        if !self.surface_ready && self.playback_started {
            self.check_swapchain_ready();
        }

        // Обновляем статистику позиции, длительности и буфера.
        self.refresh_telemetry();

        std::mem::take(&mut self.pending_events)
    }

    // ------------------------------------------------------------------ Внутренние методы

    fn release_cached_swapchain_handle(&mut self) {
        if let Some(h) = self.cached_swapchain_handle.take() {
            // SAFETY: `GetVideoSwapchainHandle` возвращает новый системный хэндл, который
            // нужно закрыть через `CloseHandle` (`kernel32.dll`), чтобы не утекали хэндлы swapchain.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }

    fn close_session(&mut self) {
        let had_backend = !matches!(self.backend, ActiveBackend::None);
        self.session_id = self.session_id.wrapping_add(1);
        for handle in self.net_tasks.drain(..) {
            handle.abort();
        }
        self.release_cached_swapchain_handle();
        self.backend.shutdown_and_clear();
        if had_backend {
            flush_d3d11_device(&self.d3d_device);
        }
        // Сливаем устаревшие буферы из канала, чтобы Vec<u8> освободились сразу.
        while self.net_rx.try_recv().is_ok() {}
        self.playback_started = false;
        self.metadata_loaded = false;
        self.surface_ready = false;
        self.first_frame_reported = false;
        self.pending_seek = None;
        self.last_native_size = (0, 0);
        if had_backend {
            self.pending_events
                .push(PlayerEvent::SwapchainChanged(None));
        }
    }

    fn open_resolved(
        &mut self,
        choice: QualityChoice,
        start_at_secs: f64,
        start_paused: bool,
    ) -> Result<(), PlayerError> {
        let streams = self
            .streams
            .clone()
            .ok_or_else(|| PlayerError::new(PlayerErrorKind::NoPlayableStreams, "no streams"))?;
        let quality = resolve_quality_choice(&streams, &self.caps, &choice).ok_or_else(|| {
            PlayerError::new(
                PlayerErrorKind::NoPlayableStreams,
                format!(
                    "no playable quality (video={}, audio={}, muxed={})",
                    streams.video.len(),
                    streams.audio.len(),
                    streams.muxed.len()
                ),
            )
        })?;

        self.close_session();
        self.user_paused = start_paused;
        self.opened_at = Instant::now();
        self.last_duration = streams.duration_secs;
        self.last_position = start_at_secs.max(0.0);
        self.pending_seek = if start_at_secs > 0.25 {
            Some(start_at_secs)
        } else {
            None
        };
        self.transition_state(PlayerState::Loading);

        self.audio_only = quality.is_audio_only();
        // «Только звук» идёт через MSE: DASH-дорожку m4a Media Foundation как обычный файл не открывает.
        if quality.progressive && !quality.is_audio_only() {
            let muxed = streams
                .format(&quality.video_itag)
                .ok_or_else(|| {
                    PlayerError::new(
                        PlayerErrorKind::NoPlayableStreams,
                        format!("missing muxed itag {}", quality.video_itag),
                    )
                })?
                .clone();
            self.start_progressive_session(&muxed, quality, false)?;
            return Ok(());
        }

        match self.start_dash_session(&streams, quality.clone()) {
            Ok(()) => Ok(()),
            Err(err) => {
                if self.try_fallback_to_progressive(start_at_secs, start_paused, &err) {
                    Ok(())
                } else {
                    self.fail_with(err.clone());
                    Err(err)
                }
            }
        }
    }

    fn start_dash_session(
        &mut self,
        streams: &PlayableStreams,
        quality: QualityOption,
    ) -> Result<(), PlayerError> {
        if self.force_mse_error_for_test {
            return Err(PlayerError::new(
                PlayerErrorKind::Decode,
                "forced MSE failure for fallback test",
            ));
        }

        let audio_only = quality.is_audio_only();
        let video_fmt = streams
            .format(&quality.video_itag)
            .ok_or_else(|| {
                PlayerError::new(
                    PlayerErrorKind::NoPlayableStreams,
                    format!("missing video itag {}", quality.video_itag),
                )
            })?
            .clone();
        // У «только звук» единственный itag — звуковой (лежит в `video_itag`).
        let audio_itag = if audio_only {
            Some(quality.video_itag.as_str())
        } else {
            quality.audio_itag.as_deref()
        };
        let audio_itag = audio_itag.ok_or_else(|| {
            PlayerError::new(
                PlayerErrorKind::NoPlayableStreams,
                "DASH quality missing audio itag",
            )
        })?;
        let audio_fmt = streams
            .format(audio_itag)
            .ok_or_else(|| {
                PlayerError::new(
                    PlayerErrorKind::NoPlayableStreams,
                    format!("missing audio itag {audio_itag}"),
                )
            })?
            .clone();

        let (engine, events) = MseMediaEnginePlayer::new_shared(
            self.dxgi_manager.clone(),
            Arc::clone(&self.wakeup),
            audio_only,
        )
        .map_err(|e| PlayerError::new(PlayerErrorKind::Decode, e))?;

        let v_mime = video_fmt.mime();
        let a_mime = audio_fmt.mime();
        if !audio_only && !engine.is_type_supported(&v_mime) {
            return Err(PlayerError::new(
                PlayerErrorKind::UnsupportedFormat,
                format!("MSE unsupported video MIME: {v_mime}"),
            ));
        }
        if !engine.is_type_supported(&a_mime) {
            return Err(PlayerError::new(
                PlayerErrorKind::UnsupportedFormat,
                format!("MSE unsupported audio MIME: {a_mime}"),
            ));
        }

        let _ = engine.set_auto_play(!self.user_paused);
        let _ = engine.set_volume(self.volume);
        let _ = engine.set_muted(self.muted);
        let _ = engine.update_video_rect(self.video_size.0, self.video_size.1);
        engine
            .open_mse_source()
            .map_err(|e| PlayerError::new(PlayerErrorKind::Decode, e))?;

        let v_src = DashTrackSource {
            itag: video_fmt.itag,
            mime: v_mime,
            url: video_fmt.url,
            headers: video_fmt.http_headers,
            filesize: video_fmt.filesize,
        };
        let a_src = DashTrackSource {
            itag: audio_fmt.itag,
            mime: a_mime,
            url: audio_fmt.url,
            headers: audio_fmt.http_headers,
            filesize: audio_fmt.filesize,
        };

        let fallback_duration = streams.duration_secs;
        if !audio_only {
            self.spawn_index_load(TrackKind::Video, v_src.clone(), fallback_duration);
        }
        self.spawn_index_load(TrackKind::Audio, a_src.clone(), fallback_duration);
        let mut video_track = DashTrackState::new(v_src);
        if audio_only {
            // Буфер видео не создаём: считаем, что он «уже добавлен».
            video_track.buffer_added = true;
        }

        self.backend = ActiveBackend::Mse(Box::new(MseSession {
            engine,
            events,
            source_open: false,
            duration_set: false,
            eos_signaled: false,
            seek_generation: 0,
            fallback_duration,
            audio_only,
            video_track,
            audio_track: DashTrackState::new(a_src),
        }));
        self.current_quality = Some(quality.clone());
        self.pending_events.push(PlayerEvent::QualityChanged {
            quality,
            mode: PlaybackMode::DashMse,
            fell_back: false,
        });
        Ok(())
    }

    fn start_progressive_session(
        &mut self,
        muxed: &StreamFormat,
        quality: QualityOption,
        fell_back: bool,
    ) -> Result<(), PlayerError> {
        let (engine, events) =
            MediaEnginePlayer::new_shared(self.dxgi_manager.clone(), Arc::clone(&self.wakeup))
                .map_err(|e| PlayerError::new(PlayerErrorKind::Decode, e))?;
        let _ = engine.set_auto_play(!self.user_paused);
        let _ = engine.set_volume(self.volume);
        let _ = engine.set_muted(self.muted);
        let _ = engine.update_video_rect(self.video_size.0, self.video_size.1);
        engine
            .set_source(&muxed.url)
            .map_err(|e| PlayerError::new(PlayerErrorKind::Network, e))?;

        self.backend = ActiveBackend::Progressive(Box::new(ProgressiveSession {
            engine,
            events,
            sanitized_url: sanitize_url_for_log(&muxed.url),
        }));
        self.current_quality = Some(quality.clone());
        self.pending_events.push(PlayerEvent::QualityChanged {
            quality,
            mode: PlaybackMode::Progressive,
            fell_back,
        });
        Ok(())
    }

    fn try_fallback_to_progressive(
        &mut self,
        resume_pos: f64,
        start_paused: bool,
        _trigger_err: &PlayerError,
    ) -> bool {
        if self.attempted_progressive_fallback {
            return false;
        }
        let Some(streams) = self.streams.clone() else {
            return false;
        };
        let Some((muxed, prog_opt)) = find_progressive_fallback(&streams, &self.caps) else {
            return false;
        };
        self.attempted_progressive_fallback = true;
        self.close_session();
        self.user_paused = start_paused;
        self.opened_at = Instant::now();
        self.last_position = resume_pos.max(0.0);
        self.pending_seek = if resume_pos > 0.25 {
            Some(resume_pos)
        } else {
            None
        };
        self.transition_state(PlayerState::Loading);
        self.start_progressive_session(&muxed, prog_opt, true)
            .is_ok()
    }

    fn handle_mse_failure(&mut self, err: PlayerError) {
        let resume_pos = self.position();
        let start_paused = self.user_paused;
        if self.try_fallback_to_progressive(resume_pos, start_paused, &err) {
            return;
        }
        let has_muxed = self
            .streams
            .as_ref()
            .and_then(|s| find_progressive_fallback(s, &self.caps))
            .is_some();
        let final_err = err.with_progressive_hint(!has_muxed);
        self.fail_with(final_err);
    }

    fn fail_with(&mut self, err: PlayerError) {
        self.transition_state(PlayerState::Error);
        self.pending_events.push(PlayerEvent::Error(err));
    }

    fn transition_state(&mut self, next: PlayerState) {
        if self.state != next {
            self.state = next;
            self.pending_events.push(PlayerEvent::StateChanged(next));
        }
    }

    fn spawn_index_load(&mut self, kind: TrackKind, src: DashTrackSource, fallback_dur: f64) {
        let client = self.http.clone();
        let tx = self.net_tx.clone();
        let wakeup = Arc::clone(&self.wakeup);
        let session_id = self.session_id;
        let handle = self.tokio_handle.spawn(async move {
            let res = load_track_index(client, src, fallback_dur).await;
            let _ = tx.send(DashNetMsg::TrackIndexLoaded {
                session_id,
                kind,
                result: res,
            });
            wakeup();
        });
        self.net_tasks.push(handle);
        self.prune_finished_tasks();
    }

    fn spawn_segment_load(
        &mut self,
        kind: TrackKind,
        src: &DashTrackSource,
        generation: u64,
        seg_index: usize,
        byte_start: u64,
        byte_end: u64,
    ) {
        let client = self.http.clone();
        let url = src.url.clone();
        let headers = src.headers.clone();
        let tx = self.net_tx.clone();
        let wakeup = Arc::clone(&self.wakeup);
        let session_id = self.session_id;
        let handle = self.tokio_handle.spawn(async move {
            let res = fetch_range_bytes(
                &client,
                &url,
                &headers,
                byte_start,
                byte_end,
                MAX_SEGMENT_BYTES,
            )
            .await;
            let _ = tx.send(DashNetMsg::SegmentLoaded {
                session_id,
                kind,
                generation,
                seg_index,
                result: res,
            });
            wakeup();
        });
        self.net_tasks.push(handle);
        self.prune_finished_tasks();
    }

    fn prune_finished_tasks(&mut self) {
        self.net_tasks.retain(|h| !h.is_finished());
    }

    fn drain_net_messages(&mut self) {
        let mut net_error: Option<PlayerError> = None;
        while let Ok(msg) = self.net_rx.try_recv() {
            match msg {
                DashNetMsg::TrackIndexLoaded {
                    session_id,
                    kind,
                    result,
                } => {
                    if session_id != self.session_id {
                        continue;
                    }
                    let start_anchor = self.pending_seek.unwrap_or(0.0);
                    let ActiveBackend::Mse(s) = &mut self.backend else {
                        continue;
                    };
                    match result {
                        Ok(idx) => {
                            let start_seg = if start_anchor > 0.25 {
                                idx.find_segment_for_time(start_anchor)
                            } else {
                                0
                            };
                            let track = match kind {
                                TrackKind::Video => &mut s.video_track,
                                TrackKind::Audio => &mut s.audio_track,
                            };
                            track.next_seg_idx = start_seg;
                            track.index = Some(idx);
                        }
                        Err(fe) => {
                            let sanitized = match kind {
                                TrackKind::Video => sanitize_url_for_log(&s.video_track.source.url),
                                TrackKind::Audio => sanitize_url_for_log(&s.audio_track.source.url),
                            };
                            net_error = Some(fetch_error_to_player_error(
                                fe,
                                &format!("sidx({kind:?}) {sanitized}"),
                            ));
                            break;
                        }
                    }
                }
                DashNetMsg::SegmentLoaded {
                    session_id,
                    kind,
                    generation,
                    seg_index,
                    result,
                } => {
                    if session_id != self.session_id {
                        continue;
                    }
                    let ActiveBackend::Mse(s) = &mut self.backend else {
                        continue;
                    };
                    if generation != s.seek_generation {
                        continue;
                    }
                    let track = match kind {
                        TrackKind::Video => &mut s.video_track,
                        TrackKind::Audio => &mut s.audio_track,
                    };
                    track.in_flight = false;
                    match result {
                        Ok((_status, bytes)) => {
                            track.pending_append = Some((seg_index, bytes));
                        }
                        Err(fe) => {
                            let sanitized = sanitize_url_for_log(&track.source.url);
                            net_error = Some(fetch_error_to_player_error(
                                fe,
                                &format!("seg({kind:?}#{seg_index}) {sanitized}"),
                            ));
                            break;
                        }
                    }
                }
            }
        }
        if let Some(err) = net_error {
            self.handle_mse_failure(err);
        }
    }

    fn drain_backend_events(&mut self) {
        enum PendingAction {
            None,
            MseError(PlayerError),
            ProgressiveError(PlayerError),
        }

        let mut action = PendingAction::None;
        let mut need_swapchain = false;
        let mut need_play = false;
        let mut apply_pending_seek = false;

        enum BackendBatch {
            None,
            Mse(Vec<MseEvent>),
            Progressive(Vec<MediaEvent>),
        }

        let batch = match &mut self.backend {
            ActiveBackend::None => BackendBatch::None,
            ActiveBackend::Mse(s) => {
                let mut drained = Vec::new();
                while let Ok(ev) = s.events.try_recv() {
                    drained.push(ev);
                }
                BackendBatch::Mse(drained)
            }
            ActiveBackend::Progressive(s) => {
                let mut drained = Vec::new();
                while let Ok(ev) = s.events.try_recv() {
                    drained.push(ev);
                }
                BackendBatch::Progressive(drained)
            }
        };

        match batch {
            BackendBatch::None => return,
            BackendBatch::Mse(drained) => {
                for ev in drained {
                    match ev {
                        MseEvent::SourceOpen => {
                            if let ActiveBackend::Mse(s) = &mut self.backend {
                                s.source_open = true;
                            }
                        }
                        MseEvent::BufferError(kind, hr) => {
                            action = PendingAction::MseError(PlayerError::new(
                                PlayerErrorKind::Decode,
                                format!("MSE BufferError({kind:?}) hr=0x{:08x}", hr as u32),
                            ));
                            break;
                        }
                        MseEvent::SourceEnded
                        | MseEvent::SourceClose
                        | MseEvent::BufferUpdateStart(_)
                        | MseEvent::BufferUpdate(_)
                        | MseEvent::BufferUpdateEnd(_)
                        | MseEvent::BufferAbort(_) => {}
                        MseEvent::Media(me) => {
                            if let Some(err) = self.handle_common_media_event(
                                me,
                                &mut need_swapchain,
                                &mut need_play,
                                &mut apply_pending_seek,
                            ) {
                                action = PendingAction::MseError(err);
                                break;
                            }
                        }
                    }
                }
            }
            BackendBatch::Progressive(drained) => {
                for ev in drained {
                    if let Some(err) = self.handle_common_media_event(
                        ev,
                        &mut need_swapchain,
                        &mut need_play,
                        &mut apply_pending_seek,
                    ) {
                        action = PendingAction::ProgressiveError(err);
                        break;
                    }
                }
            }
        }

        match action {
            PendingAction::MseError(err) => {
                self.handle_mse_failure(err);
                return;
            }
            PendingAction::ProgressiveError(err) => {
                self.fail_with(err);
                return;
            }
            PendingAction::None => {}
        }

        if apply_pending_seek {
            self.try_apply_pending_seek();
        }
        if need_swapchain {
            self.check_swapchain_ready();
        }
        if need_play && !self.user_paused {
            let _ = self.play();
        }
    }

    fn handle_common_media_event(
        &mut self,
        me: MediaEvent,
        need_swapchain: &mut bool,
        need_play: &mut bool,
        apply_pending_seek: &mut bool,
    ) -> Option<PlayerError> {
        match me {
            MediaEvent::LoadedMetadata => {
                self.metadata_loaded = true;
                *need_swapchain = true;
                if self.pending_seek.is_some() {
                    *apply_pending_seek = true;
                }
            }
            MediaEvent::LoadedData => {
                self.metadata_loaded = true;
                *need_swapchain = true;
                if self.pending_seek.is_some() {
                    *apply_pending_seek = true;
                }
            }
            MediaEvent::FirstFrameReady => {
                if !self.first_frame_reported {
                    self.first_frame_reported = true;
                    let elapsed_ms = self.opened_at.elapsed().as_millis() as u64;
                    self.pending_events
                        .push(PlayerEvent::FirstFrameReady { elapsed_ms });
                }
                *need_swapchain = true;
            }
            MediaEvent::FormatChange => {
                self.surface_ready = false;
                *need_swapchain = true;
            }
            MediaEvent::CanPlay | MediaEvent::CanPlayThrough => {
                self.metadata_loaded = true;
                if self.pending_seek.is_some() {
                    *apply_pending_seek = true;
                }
                if !self.surface_ready {
                    *need_swapchain = true;
                }
                if !self.user_paused && !self.playback_started {
                    *need_play = true;
                } else if self.user_paused && self.state == PlayerState::Loading {
                    self.transition_state(PlayerState::Paused);
                }
            }
            MediaEvent::Playing => {
                self.playback_started = true;
                // У звука нет кадров: «первый кадр» — начало воспроизведения.
                if self.audio_only && !self.first_frame_reported {
                    self.first_frame_reported = true;
                    let elapsed_ms = self.opened_at.elapsed().as_millis() as u64;
                    self.pending_events
                        .push(PlayerEvent::FirstFrameReady { elapsed_ms });
                }
                self.transition_state(PlayerState::Playing);
                if !self.surface_ready {
                    *need_swapchain = true;
                }
            }
            MediaEvent::Pause => {
                if self.state != PlayerState::Ended && self.state != PlayerState::Error {
                    self.transition_state(PlayerState::Paused);
                }
            }
            MediaEvent::Seeked => {
                let pos = self.position();
                self.pending_events
                    .push(PlayerEvent::Seeked { position_secs: pos });
                if !self.user_paused && !self.playback_started {
                    *need_play = true;
                }
            }
            MediaEvent::Waiting => {
                if self.state != PlayerState::Error && self.state != PlayerState::Ended {
                    self.transition_state(PlayerState::Buffering);
                }
            }
            MediaEvent::Stalled => {
                // В MSE событие `Stalled` срабатывает, когда подача сегментов приостановлена на потолке буфера (60 с) —
                // это не буферизация воспроизведения.
                if matches!(self.backend, ActiveBackend::Progressive(_))
                    && self.state != PlayerState::Error
                    && self.state != PlayerState::Ended
                    && self.last_buffer.ahead_secs < 1.0
                {
                    self.transition_state(PlayerState::Buffering);
                }
            }
            MediaEvent::Ended => {
                self.transition_state(PlayerState::Ended);
                self.pending_events.push(PlayerEvent::Ended);
            }
            MediaEvent::Error { code, extended_hr } => {
                return Some(media_error_to_player_error(code, extended_hr));
            }
            MediaEvent::LoadStart
            | MediaEvent::Seeking
            | MediaEvent::TimeUpdate
            | MediaEvent::DurationChange
            | MediaEvent::Play
            | MediaEvent::Other(_) => {}
        }
        None
    }

    fn try_apply_pending_seek(&mut self) {
        let Some(target) = self.pending_seek else {
            return;
        };
        let dur = self.duration();
        let clamped = clamp_seek_target(target, dur);
        let ok = match &self.backend {
            ActiveBackend::Mse(s) => s.engine.seek_to(clamped).is_ok(),
            ActiveBackend::Progressive(s) => s.engine.seek_to(clamped).is_ok(),
            ActiveBackend::None => false,
        };
        if ok {
            self.pending_seek = None;
            self.last_position = clamped;
        }
    }

    fn check_swapchain_ready(&mut self) {
        if self.audio_only {
            return;
        }
        let (w, h) = self.video_size;
        let native = match &self.backend {
            ActiveBackend::Mse(s) => {
                let _ = s.engine.update_video_rect(w, h);
                let st = s.engine.query_stats();
                (st.native_width, st.native_height)
            }
            ActiveBackend::Progressive(s) => {
                let _ = s.engine.update_video_rect(w, h);
                let st = s.engine.query_stats();
                (st.native_width, st.native_height)
            }
            ActiveBackend::None => return,
        };

        let need_fetch_handle =
            !self.surface_ready || (native != (0, 0) && native != self.last_native_size);
        if !need_fetch_handle {
            return;
        }

        let new_handle = match &self.backend {
            ActiveBackend::Mse(s) => s.engine.video_swapchain_handle().ok(),
            ActiveBackend::Progressive(s) => s.engine.video_swapchain_handle().ok(),
            ActiveBackend::None => None,
        };

        if let Some(handle) = new_handle {
            self.release_cached_swapchain_handle();
            self.cached_swapchain_handle = Some(handle);
            self.surface_ready = true;
            if native != (0, 0) {
                self.last_native_size = native;
            }
            self.pending_events
                .push(PlayerEvent::SwapchainChanged(Some(self.last_native_size)));
        }
    }

    fn pump_mse_tracks(&mut self) {
        if self.state == PlayerState::Error {
            return;
        }

        // 1. Создаём SourceBuffer и задаём длительность, когда MSE открыт и оба индекса загружены.
        let init_err: Option<PlayerError> = {
            let ActiveBackend::Mse(s) = &mut self.backend else {
                return;
            };
            if !s.source_open {
                return;
            }
            let mut err = None;
            if !s.video_track.buffer_added {
                match s
                    .engine
                    .add_source_buffer(TrackKind::Video, &s.video_track.source.mime)
                {
                    Ok(()) => s.video_track.buffer_added = true,
                    Err(e) => err = Some(PlayerError::new(PlayerErrorKind::UnsupportedFormat, e)),
                }
            }
            if err.is_none() && !s.audio_track.buffer_added {
                match s
                    .engine
                    .add_source_buffer(TrackKind::Audio, &s.audio_track.source.mime)
                {
                    Ok(()) => s.audio_track.buffer_added = true,
                    Err(e) => err = Some(PlayerError::new(PlayerErrorKind::UnsupportedFormat, e)),
                }
            }
            if err.is_none()
                && !s.duration_set
                && !s.engine.is_updating(TrackKind::Video)
                && !s.engine.is_updating(TrackKind::Audio)
            {
                let total = match (&s.video_track.index, &s.audio_track.index) {
                    (_, Some(ai)) if s.audio_only => Some(ai.total_duration_secs),
                    (Some(vi), Some(ai)) => {
                        Some(vi.total_duration_secs.max(ai.total_duration_secs))
                    }
                    _ => None,
                };
                if let Some(total) = total {
                    let dur = total.max(s.fallback_duration);
                    if s.engine.set_duration(dur).is_ok() {
                        s.duration_set = true;
                        self.last_duration = dur;
                    }
                }
            }
            err
        };

        if let Some(err) = init_err {
            self.handle_mse_failure(err);
            return;
        }

        let ready_to_pump = matches!(
            &self.backend,
            ActiveBackend::Mse(s)
                if s.source_open
                    && s.video_track.buffer_added
                    && s.audio_track.buffer_added
                    && s.duration_set
        );
        if !ready_to_pump {
            return;
        }

        let anchor_time = self.position();
        let allow_behind_evict = self.pending_seek.is_none();

        let audio_only = matches!(&self.backend, ActiveBackend::Mse(s) if s.audio_only);
        if !audio_only {
            if let Some(err) =
                self.pump_single_mse_track(TrackKind::Video, anchor_time, allow_behind_evict)
            {
                self.handle_mse_failure(err);
                return;
            }
        }
        if let Some(err) =
            self.pump_single_mse_track(TrackKind::Audio, anchor_time, allow_behind_evict)
        {
            self.handle_mse_failure(err);
            return;
        }

        if let ActiveBackend::Mse(s) = &mut self.backend {
            if !s.eos_signaled
                && (s.audio_only || s.video_track.all_segments_appended())
                && s.audio_track.all_segments_appended()
                && !s.engine.is_updating(TrackKind::Video)
                && !s.engine.is_updating(TrackKind::Audio)
                && s.engine.set_end_of_stream().is_ok()
            {
                s.eos_signaled = true;
            }
        }
    }

    fn pump_single_mse_track(
        &mut self,
        kind: TrackKind,
        anchor_time: f64,
        allow_behind_evict: bool,
    ) -> Option<PlayerError> {
        enum Action {
            None,
            AppendInit(Vec<u8>),
            RemoveRange(f64, f64),
            AppendSegment(usize, Vec<u8>),
            FetchSegment {
                src: DashTrackSource,
                generation: u64,
                seg_index: usize,
                byte_start: u64,
                byte_end: u64,
            },
        }

        let action = {
            let ActiveBackend::Mse(s) = &mut self.backend else {
                return None;
            };
            if s.engine.is_updating(kind) {
                return None;
            }
            let buffered = s.engine.buffered_ranges(kind);
            let buf_end = buffered_end_at(&buffered, anchor_time).unwrap_or(anchor_time);
            let buf_ahead = (buf_end - anchor_time).max(0.0);
            let generation = s.seek_generation;
            let track = match kind {
                TrackKind::Video => &mut s.video_track,
                TrackKind::Audio => &mut s.audio_track,
            };

            if !track.init_appended {
                if let Some(idx) = &track.index {
                    Action::AppendInit(idx.init_bytes.clone())
                } else {
                    Action::None
                }
            } else if track.needs_post_seek_evict {
                track.needs_post_seek_evict = false;
                if let Some((rs, re)) = stale_range_after_seek(&buffered, anchor_time) {
                    Action::RemoveRange(rs, re)
                } else {
                    Action::None
                }
            } else if allow_behind_evict {
                if let Some((rs, re)) = behind_eviction_range(&buffered, anchor_time) {
                    Action::RemoveRange(rs, re)
                } else {
                    pick_next_append_or_fetch(track, generation, anchor_time, buf_ahead)
                }
            } else {
                pick_next_append_or_fetch(track, generation, anchor_time, buf_ahead)
            }
        };

        fn pick_next_append_or_fetch(
            track: &mut DashTrackState,
            generation: u64,
            anchor_time: f64,
            buf_ahead: f64,
        ) -> Action {
            if let Some((seg_idx, bytes)) = track.pending_append.take() {
                return Action::AppendSegment(seg_idx, bytes);
            }
            if track.in_flight {
                return Action::None;
            }
            let Some(idx) = track.index.as_ref() else {
                return Action::None;
            };
            let Some(seg) = idx.segments.get(track.next_seg_idx) else {
                return Action::None;
            };
            if !segment_fits_buffer_window(seg.end_secs(), anchor_time, buf_ahead) {
                return Action::None;
            }
            track.in_flight = true;
            Action::FetchSegment {
                src: track.source.clone(),
                generation,
                seg_index: track.next_seg_idx,
                byte_start: seg.byte_start,
                byte_end: seg.byte_end,
            }
        }

        match action {
            Action::None => None,
            Action::AppendInit(init_bytes) => {
                let ActiveBackend::Mse(s) = &mut self.backend else {
                    return None;
                };
                match s.engine.append_bytes(kind, &init_bytes) {
                    Ok(()) => {
                        let track = match kind {
                            TrackKind::Video => &mut s.video_track,
                            TrackKind::Audio => &mut s.audio_track,
                        };
                        track.init_appended = true;
                        track.bytes_appended += init_bytes.len() as u64;
                        None
                    }
                    Err(e) => Some(PlayerError::new(PlayerErrorKind::Decode, e)),
                }
            }
            Action::RemoveRange(rs, re) => {
                let ActiveBackend::Mse(s) = &mut self.backend else {
                    return None;
                };
                if s.engine.remove_range(kind, rs, re).is_ok() {
                    let track = match kind {
                        TrackKind::Video => &mut s.video_track,
                        TrackKind::Audio => &mut s.audio_track,
                    };
                    track.evict_count += 1;
                }
                None
            }
            Action::AppendSegment(seg_idx, bytes) => {
                let ActiveBackend::Mse(s) = &mut self.backend else {
                    return None;
                };
                match s.engine.append_bytes(kind, &bytes) {
                    Ok(()) => {
                        let track = match kind {
                            TrackKind::Video => &mut s.video_track,
                            TrackKind::Audio => &mut s.audio_track,
                        };
                        track.next_seg_idx = seg_idx + 1;
                        track.bytes_appended += bytes.len() as u64;
                        track.segments_appended += 1;
                        None
                    }
                    Err(e) => {
                        // При переполнении квоты MSE освобождаем старый буфер и повторяем подачу.
                        let evict_to = (anchor_time - 5.0).max(0.0);
                        if evict_to > 1.0 && s.engine.remove_range(kind, 0.0, evict_to).is_ok() {
                            let track = match kind {
                                TrackKind::Video => &mut s.video_track,
                                TrackKind::Audio => &mut s.audio_track,
                            };
                            track.pending_append = Some((seg_idx, bytes));
                            track.evict_count += 1;
                            None
                        } else {
                            Some(PlayerError::new(PlayerErrorKind::Decode, e))
                        }
                    }
                }
            }
            Action::FetchSegment {
                src,
                generation,
                seg_index,
                byte_start,
                byte_end,
            } => {
                self.spawn_segment_load(kind, &src, generation, seg_index, byte_start, byte_end);
                None
            }
        }
    }

    fn refresh_telemetry(&mut self) {
        let (stats, buf) = match &self.backend {
            ActiveBackend::None => return,
            ActiveBackend::Mse(s) => {
                let st = s.engine.query_stats();
                let anchor = self.pending_seek.unwrap_or(st.current_time.max(0.0));
                let a_ranges = s.engine.buffered_ranges(TrackKind::Audio);
                let v_ranges = if s.audio_only {
                    a_ranges.clone()
                } else {
                    s.engine.buffered_ranges(TrackKind::Video)
                };
                let v_end = buffered_end_at(&v_ranges, anchor).unwrap_or(anchor);
                let a_end = buffered_end_at(&a_ranges, anchor).unwrap_or(anchor);
                let v_ahead = (v_end - anchor).max(0.0);
                let a_ahead = (a_end - anchor).max(0.0);
                let buf_end = v_end.min(a_end);
                (
                    st,
                    BufferStatus {
                        buffered_end_secs: buf_end,
                        ahead_secs: v_ahead.min(a_ahead),
                        video_ahead_secs: v_ahead,
                        audio_ahead_secs: a_ahead,
                        evict_count: s.video_track.evict_count + s.audio_track.evict_count,
                    },
                )
            }
            ActiveBackend::Progressive(s) => {
                let st = s.engine.query_stats();
                let anchor = self.pending_seek.unwrap_or(st.current_time.max(0.0));
                let ranges = s.engine.buffered_ranges();
                let end = buffered_end_at(&ranges, anchor).unwrap_or(anchor);
                let ahead = (end - anchor).max(0.0);
                (
                    st,
                    BufferStatus {
                        buffered_end_secs: end,
                        ahead_secs: ahead,
                        video_ahead_secs: ahead,
                        audio_ahead_secs: ahead,
                        evict_count: 0,
                    },
                )
            }
        };

        self.last_stats = stats;
        let pos = self.pending_seek.unwrap_or(stats.current_time.max(0.0));
        let dur = if stats.duration.is_finite() && stats.duration > 0.0 {
            stats.duration
        } else {
            self.last_duration
        };

        if dur.is_finite() && dur > 0.0 && (dur - self.last_duration).abs() >= 0.5 {
            self.last_duration = dur;
            self.pending_events.push(PlayerEvent::DurationChanged(dur));
        }
        if (pos - self.last_position).abs() >= 0.1 {
            if self.state == PlayerState::Buffering
                && !stats.paused
                && !stats.ended
                && stats.ready_state >= 3
                && pos > self.last_position
            {
                self.transition_state(PlayerState::Playing);
            }
            self.last_position = pos;
            self.pending_events.push(PlayerEvent::PositionChanged {
                position_secs: pos,
                duration_secs: dur,
            });
        }
        if (buf.buffered_end_secs - self.last_buffer.buffered_end_secs).abs() >= 0.25
            || (buf.ahead_secs - self.last_buffer.ahead_secs).abs() >= 0.25
            || buf.evict_count != self.last_buffer.evict_count
        {
            self.last_buffer = buf;
            self.pending_events.push(PlayerEvent::BufferChanged(buf));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.close();
    }
}

// ------------------------------------------------------------------ Чистые функции (тестируются без окна)

/// Ограничивает целевую позицию перемотки в `[0, duration - 0.5]`.
pub fn clamp_seek_target(target_secs: f64, duration_secs: f64) -> f64 {
    if !target_secs.is_finite() || target_secs <= 0.0 {
        return 0.0;
    }
    if duration_secs.is_finite() && duration_secs > 1.0 {
        target_secs.clamp(0.0, (duration_secs - 0.5).max(0.0))
    } else {
        target_secs
    }
}

/// Разрешает `QualityChoice` в конкретный `QualityOption` из `PlayableStreams`.
pub fn resolve_quality_choice(
    streams: &PlayableStreams,
    caps: &CodecCaps,
    choice: &QualityChoice,
) -> Option<QualityOption> {
    match choice {
        QualityChoice::Auto { max_height } => streams.default_quality(caps, *max_height),
        QualityChoice::Option(opt) => {
            streams.format(&opt.video_itag)?;
            if let Some(a) = &opt.audio_itag {
                streams.format(a)?;
            }
            Some(opt.clone())
        }
        QualityChoice::ProgressiveFallback => {
            find_progressive_fallback(streams, caps).map(|(_, opt)| opt)
        }
    }
}

/// Находит прогрессивный запасной поток (предпочитает `itag 18`, иначе любой совместимый `muxed`).
pub fn find_progressive_fallback(
    streams: &PlayableStreams,
    caps: &CodecCaps,
) -> Option<(StreamFormat, QualityOption)> {
    let pick = streams
        .muxed
        .iter()
        .find(|m| m.itag == "18" && caps.video.contains(&m.codec))
        .or_else(|| streams.muxed.iter().find(|m| caps.video.contains(&m.codec)))?;
    let opt = QualityOption {
        height: pick.height,
        fps: pick.fps,
        codec: pick.codec,
        video_itag: pick.itag.clone(),
        audio_itag: None,
        progressive: true,
    };
    Some((pick.clone(), opt))
}

fn fetch_error_to_player_error(fe: FetchError, context: &str) -> PlayerError {
    match fe {
        FetchError::Forbidden => {
            PlayerError::new(PlayerErrorKind::Forbidden, format!("{context}: HTTP 403"))
        }
        FetchError::HttpStatus(code) => {
            PlayerError::new(PlayerErrorKind::Network, format!("{context}: HTTP {code}"))
        }
        FetchError::Network(msg) => {
            PlayerError::new(PlayerErrorKind::Network, format!("{context}: {msg}"))
        }
        FetchError::InvalidContainer(msg) => {
            PlayerError::new(PlayerErrorKind::Decode, format!("{context}: {msg}"))
        }
    }
}

fn media_error_to_player_error(code: u16, extended_hr: i32) -> PlayerError {
    let detail = format!(
        "MFMediaEngine error code={code} hr=0x{:08x}",
        extended_hr as u32
    );
    let kind = match code {
        2 => PlayerErrorKind::Network,
        3 => PlayerErrorKind::Decode,
        4 => PlayerErrorKind::UnsupportedFormat,
        _ => PlayerErrorKind::Other,
    };
    PlayerError::new(kind, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yt_core::extract::parse_ytdlp_json;

    fn load_fixture(name: &str) -> PlayableStreams {
        let path = format!(
            "{}/../yt-core/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let raw = std::fs::read_to_string(&path).expect("fixture readable");
        parse_ytdlp_json(&raw).expect("fixture parsed")
    }

    #[test]
    fn resolves_auto_and_progressive_fallback_on_fixtures() {
        let caps = CodecCaps::default();

        let bbb = load_fixture("ytdlp-bbb-dash.json");
        let auto = resolve_quality_choice(&bbb, &caps, &QualityChoice::default()).unwrap();
        assert_eq!(auto.height, 720);
        assert!(!auto.progressive);
        assert!(find_progressive_fallback(&bbb, &caps).is_none());

        let rick = load_fixture("ytdlp-rick-default.json");
        let auto_rick = resolve_quality_choice(&rick, &caps, &QualityChoice::default()).unwrap();
        assert_eq!(auto_rick.height, 720);
        assert!(!auto_rick.progressive);

        let prog =
            resolve_quality_choice(&rick, &caps, &QualityChoice::ProgressiveFallback).unwrap();
        assert!(prog.progressive);
        assert_eq!(prog.video_itag, "18");
        assert_eq!(prog.height, 360);
    }

    #[test]
    fn clamps_seek_target_within_duration() {
        assert_eq!(clamp_seek_target(-5.0, 100.0), 0.0);
        assert_eq!(clamp_seek_target(f64::NAN, 100.0), 0.0);
        assert_eq!(clamp_seek_target(42.5, 100.0), 42.5);
        assert_eq!(clamp_seek_target(120.0, 100.0), 99.5);
    }

    #[test]
    fn maps_player_errors_to_l10n_keys() {
        assert_eq!(
            PlayerError::new(PlayerErrorKind::Network, "net").l10n_key(),
            "player_error_network"
        );
        let forb = PlayerError::new(PlayerErrorKind::Forbidden, "403");
        assert_eq!(forb.l10n_key(), "player_error_network");
        assert!(forb.needs_reextract());
        assert_eq!(
            PlayerError::new(PlayerErrorKind::Decode, "dec").l10n_key(),
            "player_error_decode"
        );
        assert_eq!(
            PlayerError::new(PlayerErrorKind::UnsupportedFormat, "fmt").l10n_key(),
            "player_error_format"
        );
        assert_eq!(
            PlayerError::new(PlayerErrorKind::NoPlayableStreams, "none").l10n_key(),
            "error_no_playable_formats"
        );
    }
}
