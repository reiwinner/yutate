//! Прототип DASH-плеера (720p H.264 + AAC) через Media Foundation MSE (`IMFMediaSourceExtension`).
//! Сеть работает строго на фоновом tokio-рантайме (2 потока, `reqwest` + `rustls` + `webpki-roots`),
//! UI-поток никогда не блокируется.

use std::fs;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use media::mse::{buffered_end_at, MseEvent, MseMediaEnginePlayer, TimeRange, TrackKind};
use media::sidx::{
    build_fixed_chunk_segments, parse_fmp4_init_and_sidx, DashTrackIndex, SidxParseOutcome,
};
use media::{format_time_mmss, MediaEvent, PlayerStats};
use metro_ui::{
    run_player_window, PlayerCallbacks, PlayerHost, PlayerHudState, PlayerKey, PlayerWindowConfig,
    RenderInfo,
};
use platform::CpuUsageSampler;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use rustls::{ClientConfig, RootCertStore};
use serde_json::Value;

use crate::l10n::{self, Lang, Strings};
use crate::player_file::sanitize_source_for_log;
use crate::SimpleLogger;

const NET_WORKER_THREADS: usize = 2;
const SEEK_STEP_SECS: f64 = 10.0;
const INITIAL_PREFIX_BYTES: u64 = 16 * 1024;
const MAX_INIT_SIDX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SEGMENT_BYTES: usize = 8 * 1024 * 1024;
const FALLBACK_CHUNK_BYTES: u64 = 512 * 1024;
/// Жёсткий потолок буфера вперёд (PLAN.md §4.1, карточка 0.5: ≤ 60 с).
const MAX_BUFFER_AHEAD_SECS: f64 = 60.0;
/// Порог удаления старых диапазонов позади текущей позиции.
const EVICT_TRIGGER_BEHIND_SECS: f64 = 25.0;
const EVICT_KEEP_BEHIND_SECS: f64 = 15.0;

pub struct DashPlayerArgs {
    pub app_version: &'static str,
    pub json_path: std::path::PathBuf,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
    pub seek_after: Option<(u32, f64)>,
}

#[derive(Debug, Clone)]
pub struct DashStreamSpec {
    pub format_id: String,
    pub mime: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub filesize: Option<u64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub fps: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct DashSelection {
    pub title: String,
    pub duration_secs: f64,
    pub video: DashStreamSpec,
    pub audio: DashStreamSpec,
}

/// Выбирает лучшую пару DASH-потоков из JSON `yt-dlp -J`:
/// видео `avc1 ≤ 720p` по `https` (`acodec == "none"`) и аудио `mp4a` по `https` (`vcodec == "none"`).
pub fn parse_dash_selection_from_ytdlp_json(raw: &str) -> Result<DashSelection, String> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let doc: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("failed to parse yt-dlp JSON: {e}"))?;

    let title = doc
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("DASH")
        .to_string();
    let duration_secs = doc.get("duration").and_then(Value::as_f64).unwrap_or(0.0);

    let formats = doc
        .get("formats")
        .and_then(Value::as_array)
        .ok_or("yt-dlp JSON missing 'formats' array")?;

    let mut best_video: Option<(u64, u64, u64, DashStreamSpec)> = None;
    let mut best_audio: Option<(u8, u64, DashStreamSpec)> = None;

    for f in formats {
        let Some(url) = f.get("url").and_then(Value::as_str) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        let protocol = f.get("protocol").and_then(Value::as_str).unwrap_or("");
        if protocol != "https" {
            continue;
        }
        let format_id = f
            .get("format_id")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let vcodec = f.get("vcodec").and_then(Value::as_str).unwrap_or("none");
        let acodec = f.get("acodec").and_then(Value::as_str).unwrap_or("none");
        let width = f.get("width").and_then(Value::as_u64);
        let height = f.get("height").and_then(Value::as_u64);
        let fps = f.get("fps").and_then(Value::as_f64);
        let filesize = f
            .get("filesize")
            .and_then(Value::as_u64)
            .or_else(|| f.get("filesize_approx").and_then(Value::as_u64));
        let tbr = f
            .get("tbr")
            .and_then(Value::as_f64)
            .or_else(|| f.get("abr").and_then(Value::as_f64))
            .unwrap_or(0.0);

        let mut headers = Vec::new();
        if let Some(obj) = f.get("http_headers").and_then(Value::as_object) {
            for (k, val) in obj {
                if let Some(s) = val.as_str() {
                    headers.push((k.clone(), s.to_string()));
                }
            }
        }

        if vcodec.starts_with("avc1") && acodec == "none" {
            let (w, h) = (width.unwrap_or(0), height.unwrap_or(0));
            let short_side = w.min(h);
            let long_side = w.max(h);
            let fits_720p = if w > 0 && h > 0 {
                short_side <= 720 && long_side <= 1280
            } else {
                h > 0 && h <= 720
            };
            if fits_720p {
                let key = (
                    short_side,
                    fps.unwrap_or(0.0).round() as u64,
                    tbr.round() as u64,
                );
                let replace = best_video
                    .as_ref()
                    .map(|(s, fr, br, _)| key > (*s, *fr, *br))
                    .unwrap_or(true);
                if replace {
                    best_video = Some((
                        key.0,
                        key.1,
                        key.2,
                        DashStreamSpec {
                            format_id: format_id.clone(),
                            mime: format!("video/mp4; codecs=\"{vcodec}\""),
                            url: url.to_string(),
                            headers: headers.clone(),
                            filesize,
                            width,
                            height,
                            fps,
                        },
                    ));
                }
            }
        }

        if acodec.starts_with("mp4a") && vcodec == "none" {
            // Предпочитаем стандартный mp4a.40.2 (AAC-LC) без DRC.
            let is_aac_lc = acodec == "mp4a.40.2";
            let is_non_drc = !format_id.contains("drc");
            let pref = ((is_aac_lc as u8) << 1) | (is_non_drc as u8);
            // Для стабильности 128k (itag 140) предпочтительнее 6-канального 258 (может иметь нестандартный layout на 8.1).
            let channels = f.get("audio_channels").and_then(Value::as_u64).unwrap_or(2);
            let stereo_bonus = if channels <= 2 { 1u8 } else { 0u8 };
            let rank = (stereo_bonus << 2) | pref;
            let br_key = tbr.round() as u64;
            let replace = best_audio
                .as_ref()
                .map(|(r, br, _)| (rank, br_key) > (*r, *br))
                .unwrap_or(true);
            if replace {
                best_audio = Some((
                    rank,
                    br_key,
                    DashStreamSpec {
                        format_id,
                        mime: format!("audio/mp4; codecs=\"{acodec}\""),
                        url: url.to_string(),
                        headers,
                        filesize,
                        width: None,
                        height: None,
                        fps: None,
                    },
                ));
            }
        }
    }

    let video = best_video
        .map(|(_, _, _, s)| s)
        .ok_or("no avc1 <= 720p https DASH video format found in JSON")?;
    let audio = best_audio
        .map(|(_, _, s)| s)
        .ok_or("no mp4a https DASH audio format found in JSON")?;

    Ok(DashSelection {
        title,
        duration_secs,
        video,
        audio,
    })
}

fn build_dash_http_client(app_version: &str) -> Result<reqwest::Client, String> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let mut tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls protocol versions failed: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("reqwest client build failed: {e}"))
}

async fn fetch_range_bytes(
    client: &reqwest::Client,
    url: &str,
    base_headers: &[(String, String)],
    start: u64,
    end_inclusive: u64,
    max_cap: usize,
) -> Result<(u16, Vec<u8>), String> {
    let mut last_err = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(400 * attempt as u64)).await;
        }
        let mut headers = HeaderMap::new();
        for (k, v) in base_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }
        let range_str = format!("bytes={start}-{end_inclusive}");
        if let Ok(hv) = HeaderValue::from_str(&range_str) {
            headers.insert(RANGE, hv);
        }

        let resp = match client.get(url).headers(headers).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let status = resp.status().as_u16();
        if status != 200 && status != 206 {
            last_err = format!("HTTP {status}");
            if status == 403 || status == 404 {
                return Err(last_err);
            }
            continue;
        }

        let expected = (end_inclusive.saturating_sub(start) + 1) as usize;
        let mut buf = Vec::with_capacity(expected.min(max_cap));
        let mut resp = resp;
        let mut read_err = None;
        while let Some(chunk_res) = resp.chunk().await.transpose() {
            match chunk_res {
                Ok(chunk) => {
                    let remaining = max_cap.saturating_sub(buf.len());
                    if remaining == 0 {
                        break;
                    }
                    let take = chunk.len().min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if buf.len() >= expected && status == 200 {
                        break;
                    }
                }
                Err(e) => {
                    read_err = Some(e.to_string());
                    break;
                }
            }
        }
        if let Some(e) = read_err {
            last_err = e;
            continue;
        }
        return Ok((status, buf));
    }
    Err(format!("range fetch failed after retries: {last_err}"))
}

async fn load_track_index(
    client: reqwest::Client,
    spec: DashStreamSpec,
    fallback_duration: f64,
) -> Result<DashTrackIndex, String> {
    let (_, prefix) = fetch_range_bytes(
        &client,
        &spec.url,
        &spec.headers,
        0,
        INITIAL_PREFIX_BYTES - 1,
        MAX_INIT_SIDX_BYTES as usize,
    )
    .await?;

    match parse_fmp4_init_and_sidx(&prefix)? {
        SidxParseOutcome::Parsed(idx) => Ok(idx),
        SidxParseOutcome::NeedMoreBytes { needed_bytes } => {
            let capped = needed_bytes.min(MAX_INIT_SIDX_BYTES);
            let (_, bigger) = fetch_range_bytes(
                &client,
                &spec.url,
                &spec.headers,
                0,
                capped.saturating_sub(1),
                MAX_INIT_SIDX_BYTES as usize,
            )
            .await?;
            match parse_fmp4_init_and_sidx(&bigger)? {
                SidxParseOutcome::Parsed(idx) => Ok(idx),
                SidxParseOutcome::NoSidx { init_end_exclusive } => {
                    let init_bytes = bigger[..init_end_exclusive as usize].to_vec();
                    let total_size = spec.filesize.unwrap_or(bigger.len() as u64);
                    let segments = build_fixed_chunk_segments(
                        init_end_exclusive,
                        total_size,
                        fallback_duration,
                        FALLBACK_CHUNK_BYTES,
                    );
                    Ok(DashTrackIndex {
                        init_bytes,
                        timescale: 1000,
                        total_duration_secs: fallback_duration,
                        segments,
                    })
                }
                SidxParseOutcome::NeedMoreBytes { needed_bytes: nb } => Err(format!(
                    "init+sidx exceeded safety cap ({nb} > {MAX_INIT_SIDX_BYTES})"
                )),
            }
        }
        SidxParseOutcome::NoSidx { init_end_exclusive } => {
            let init_bytes = prefix[..init_end_exclusive as usize].to_vec();
            let total_size = spec.filesize.unwrap_or(prefix.len() as u64);
            let segments = build_fixed_chunk_segments(
                init_end_exclusive,
                total_size,
                fallback_duration,
                FALLBACK_CHUNK_BYTES,
            );
            Ok(DashTrackIndex {
                init_bytes,
                timescale: 1000,
                total_duration_secs: fallback_duration,
                segments,
            })
        }
    }
}

enum DashNetMsg {
    TrackIndexLoaded {
        kind: TrackKind,
        result: Result<DashTrackIndex, String>,
    },
    SegmentLoaded {
        kind: TrackKind,
        generation: u64,
        seg_index: usize,
        result: Result<(u16, Vec<u8>), String>,
    },
}

struct TrackFeedState {
    spec: DashStreamSpec,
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

impl TrackFeedState {
    fn new(spec: DashStreamSpec) -> Self {
        Self {
            spec,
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

/// Запускает headless-диагностику матрицы кодеков (`--probe-codecs`).
pub fn run_probe_codecs<F>(mut emit: F) -> Result<(), String>
where
    F: FnMut(&str),
{
    let rows = media::mse::probe_codec_matrix_headless()?;
    emit(&format!("codec_matrix count={}", rows.len()));
    for r in &rows {
        emit(&format!(
            "codec id={} mse_supported={} can_play={} mime={}",
            r.id, r.mse_supported, r.can_play_type, r.mime
        ));
    }
    emit("status=probe_codecs_ok");
    Ok(())
}

pub fn run_dash_player(args: DashPlayerArgs, logger: SimpleLogger) -> Result<(), String> {
    let raw_json = fs::read_to_string(&args.json_path)
        .map_err(|e| format!("failed to read {}: {e}", args.json_path.display()))?;
    let selection = parse_dash_selection_from_ytdlp_json(&raw_json)?;

    logger.log(&format!(
        "player_mode=dash title_len={} video_id={} video_mime={} video_res={}x{}@{:.0} video_url={} audio_id={} audio_mime={} audio_url={} duration={:.2}",
        selection.title.len(),
        selection.video.format_id,
        selection.video.mime,
        selection.video.width.unwrap_or(0),
        selection.video.height.unwrap_or(0),
        selection.video.fps.unwrap_or(0.0),
        sanitize_source_for_log(&selection.video.url),
        selection.audio.format_id,
        selection.audio.mime,
        sanitize_source_for_log(&selection.audio.url),
        selection.duration_secs,
    ));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(NET_WORKER_THREADS)
        .thread_name("yutate-dash-net")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))?;
    let http = build_dash_http_client(args.app_version)?;

    let s = l10n::strings(Lang::Ru);
    let window_cfg = PlayerWindowConfig {
        title: format!(
            "{} {} — {}",
            s.app_title, args.app_version, s.player_title_dash
        ),
        width: args.width,
        height: args.height,
        force_warp: args.force_warp,
        max_feature_level_9_3: args.max_feature_level_9_3,
        exit_after_ms: args.exit_after_ms,
    };

    let (net_tx, net_rx) = mpsc::channel();
    let controller = DashPlayerController {
        strings: s,
        logger,
        rt,
        http,
        net_tx,
        net_rx,
        wakeup: None,
        player: None,
        mse_events: None,
        render_info: None,
        video_support: false,
        source_open: false,
        duration_set: false,
        eos_signaled: false,
        video_surface_attached: false,
        user_paused: false,
        playback_started: false,
        error_message: None,
        fallback_duration: selection.duration_secs,
        video_track: TrackFeedState::new(selection.video),
        audio_track: TrackFeedState::new(selection.audio),
        seek_generation: 0,
        started_at: Instant::now(),
        first_frame_ms: None,
        play_started_wall: None,
        play_started_media_t: None,
        cpu_sampler: CpuUsageSampler::new(),
        cpu_samples: Vec::new(),
        tick_count: 0,
        last_stats: PlayerStats::default(),
        seek_after: args.seek_after,
        auto_seek_done: false,
        seeked_count: 0,
        stall_count: 0,
        max_v_buf_ahead: 0.0,
        max_a_buf_ahead: 0.0,
    };

    run_player_window(window_cfg, controller)
}

struct DashPlayerController {
    strings: &'static Strings,
    logger: SimpleLogger,
    rt: tokio::runtime::Runtime,
    http: reqwest::Client,
    net_tx: Sender<DashNetMsg>,
    net_rx: Receiver<DashNetMsg>,
    wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    player: Option<MseMediaEnginePlayer>,
    mse_events: Option<Receiver<MseEvent>>,
    render_info: Option<RenderInfo>,
    video_support: bool,
    source_open: bool,
    duration_set: bool,
    eos_signaled: bool,
    video_surface_attached: bool,
    user_paused: bool,
    playback_started: bool,
    error_message: Option<&'static str>,
    fallback_duration: f64,
    video_track: TrackFeedState,
    audio_track: TrackFeedState,
    seek_generation: u64,
    started_at: Instant,
    first_frame_ms: Option<u128>,
    play_started_wall: Option<Instant>,
    play_started_media_t: Option<f64>,
    cpu_sampler: CpuUsageSampler,
    cpu_samples: Vec<f64>,
    tick_count: u64,
    last_stats: PlayerStats,
    seek_after: Option<(u32, f64)>,
    auto_seek_done: bool,
    seeked_count: u32,
    stall_count: u32,
    max_v_buf_ahead: f64,
    max_a_buf_ahead: f64,
}

impl DashPlayerController {
    fn spawn_index_load(&self, kind: TrackKind, spec: DashStreamSpec) {
        let client = self.http.clone();
        let tx = self.net_tx.clone();
        let wakeup = self.wakeup.clone();
        let fallback_dur = self.fallback_duration;
        self.rt.spawn(async move {
            let res = load_track_index(client, spec, fallback_dur).await;
            let _ = tx.send(DashNetMsg::TrackIndexLoaded { kind, result: res });
            if let Some(w) = wakeup {
                w();
            }
        });
    }

    fn spawn_segment_load(
        &self,
        kind: TrackKind,
        spec: &DashStreamSpec,
        seg_index: usize,
        byte_start: u64,
        byte_end: u64,
    ) {
        let client = self.http.clone();
        let url = spec.url.clone();
        let headers = spec.headers.clone();
        let tx = self.net_tx.clone();
        let wakeup = self.wakeup.clone();
        let generation = self.seek_generation;
        self.rt.spawn(async move {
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
                kind,
                generation,
                seg_index,
                result: res,
            });
            if let Some(w) = wakeup {
                w();
            }
        });
    }

    fn try_attach_video_surface(&mut self, host: &mut PlayerHost) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let (w, h) = host.client_size();
        let _ = player.update_video_rect(w, h);
        if let Ok(handle) = player.video_swapchain_handle() {
            if let Err(e) = host.attach_video_handle(handle) {
                self.logger.log(&format!("attach_video_handle_error={e}"));
            } else {
                if !self.video_surface_attached {
                    self.logger.log("video_surface=attached");
                }
                self.video_surface_attached = true;
            }
        }
    }

    fn initialize_source_buffers_if_ready(&mut self) {
        if !self.source_open {
            return;
        }
        let Some(player) = self.player.as_mut() else {
            return;
        };

        if !self.video_track.buffer_added {
            match player.add_source_buffer(TrackKind::Video, &self.video_track.spec.mime) {
                Ok(()) => {
                    self.video_track.buffer_added = true;
                    self.logger.log(&format!(
                        "mse_source_buffer_added kind=Video mime={}",
                        self.video_track.spec.mime
                    ));
                }
                Err(e) => {
                    self.logger.log(&format!("mse_add_video_buffer_error={e}"));
                    self.error_message = Some(self.strings.player_error_format);
                    return;
                }
            }
        }

        if !self.audio_track.buffer_added {
            match player.add_source_buffer(TrackKind::Audio, &self.audio_track.spec.mime) {
                Ok(()) => {
                    self.audio_track.buffer_added = true;
                    self.logger.log(&format!(
                        "mse_source_buffer_added kind=Audio mime={}",
                        self.audio_track.spec.mime
                    ));
                }
                Err(e) => {
                    self.logger.log(&format!("mse_add_audio_buffer_error={e}"));
                    self.error_message = Some(self.strings.player_error_format);
                    return;
                }
            }
        }

        if !self.duration_set
            && !player.is_updating(TrackKind::Video)
            && !player.is_updating(TrackKind::Audio)
        {
            if let (Some(vi), Some(ai)) = (&self.video_track.index, &self.audio_track.index) {
                let dur = vi
                    .total_duration_secs
                    .max(ai.total_duration_secs)
                    .max(self.fallback_duration);
                if let Err(e) = player.set_duration(dur) {
                    self.logger.log(&format!("mse_set_duration_warn={e}"));
                } else {
                    self.logger.log(&format!("mse_duration={dur:.2}"));
                    self.duration_set = true;
                }
            }
        }
    }

    fn pump_tracks(&mut self) {
        if self.error_message.is_some() {
            return;
        }
        self.initialize_source_buffers_if_ready();
        if !self.source_open || !self.video_track.buffer_added || !self.audio_track.buffer_added {
            return;
        }
        if !self.duration_set {
            // Ждём загрузки обоих индексов sidx перед первой подачей, чтобы успеть вызвать SetDuration.
            return;
        }

        let current_time = self
            .player
            .as_ref()
            .map(|p| p.query_stats().current_time)
            .unwrap_or(0.0);

        self.pump_single_track(TrackKind::Video, current_time);
        self.pump_single_track(TrackKind::Audio, current_time);

        if !self.eos_signaled
            && self.video_track.all_segments_appended()
            && self.audio_track.all_segments_appended()
        {
            if let Some(player) = self.player.as_ref() {
                if !player.is_updating(TrackKind::Video) && !player.is_updating(TrackKind::Audio) {
                    match player.set_end_of_stream() {
                        Ok(()) => {
                            self.eos_signaled = true;
                            self.logger.log("mse_end_of_stream=ok");
                        }
                        Err(e) => self.logger.log(&format!("mse_end_of_stream_warn={e}")),
                    }
                }
            }
        }
    }

    fn pump_single_track(&mut self, kind: TrackKind, current_time: f64) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if player.is_updating(kind) {
            return;
        }

        let buffered = player.buffered_ranges(kind);
        let buf_end = buffered_end_at(&buffered, current_time).unwrap_or(current_time);
        let buf_ahead = (buf_end - current_time).max(0.0);
        match kind {
            TrackKind::Video => self.max_v_buf_ahead = self.max_v_buf_ahead.max(buf_ahead),
            TrackKind::Audio => self.max_a_buf_ahead = self.max_a_buf_ahead.max(buf_ahead),
        }

        // Извлекаем действие для трека, не удерживая mutable borrow во время `spawn_segment_load`.
        enum Action {
            None,
            AppendInit(Vec<u8>),
            RemoveRange(f64, f64),
            AppendSegment(usize, Vec<u8>),
            FetchSegment {
                spec: DashStreamSpec,
                seg_index: usize,
                byte_start: u64,
                byte_end: u64,
            },
        }

        let action = {
            let track = match kind {
                TrackKind::Video => &mut self.video_track,
                TrackKind::Audio => &mut self.audio_track,
            };

            if !track.init_appended {
                if let Some(idx) = &track.index {
                    Action::AppendInit(idx.init_bytes.clone())
                } else {
                    Action::None
                }
            } else if track.needs_post_seek_evict {
                track.needs_post_seek_evict = false;
                // Удаляем старые диапазоны, не покрывающие новую позицию `current_time`.
                if let Some(stale) = buffered.iter().find(|r| {
                    r.end < current_time - 5.0 || r.start > current_time + MAX_BUFFER_AHEAD_SECS
                }) {
                    Action::RemoveRange(stale.start, stale.end)
                } else {
                    Action::None
                }
            } else if let Some(first_range) = buffered.first() {
                if current_time > EVICT_TRIGGER_BEHIND_SECS
                    && first_range.start < current_time - EVICT_TRIGGER_BEHIND_SECS
                {
                    let evict_end = (current_time - EVICT_KEEP_BEHIND_SECS).max(0.0);
                    if evict_end > first_range.start + 1.0 {
                        Action::RemoveRange(0.0, evict_end)
                    } else {
                        match Self::next_append_or_fetch(track, current_time, buf_ahead) {
                            NextStep::None => Action::None,
                            NextStep::AppendSegment(i, b) => Action::AppendSegment(i, b),
                            NextStep::FetchSegment {
                                spec,
                                seg_index,
                                byte_start,
                                byte_end,
                            } => Action::FetchSegment {
                                spec,
                                seg_index,
                                byte_start,
                                byte_end,
                            },
                        }
                    }
                } else {
                    match Self::next_append_or_fetch(track, current_time, buf_ahead) {
                        NextStep::None => Action::None,
                        NextStep::AppendSegment(i, b) => Action::AppendSegment(i, b),
                        NextStep::FetchSegment {
                            spec,
                            seg_index,
                            byte_start,
                            byte_end,
                        } => Action::FetchSegment {
                            spec,
                            seg_index,
                            byte_start,
                            byte_end,
                        },
                    }
                }
            } else {
                match Self::next_append_or_fetch(track, current_time, buf_ahead) {
                    NextStep::None => Action::None,
                    NextStep::AppendSegment(i, b) => Action::AppendSegment(i, b),
                    NextStep::FetchSegment {
                        spec,
                        seg_index,
                        byte_start,
                        byte_end,
                    } => Action::FetchSegment {
                        spec,
                        seg_index,
                        byte_start,
                        byte_end,
                    },
                }
            }
        };

        match action {
            Action::None => {}
            Action::AppendInit(init_bytes) => {
                if let Err(e) = player.append_bytes(kind, &init_bytes) {
                    self.logger
                        .log(&format!("mse_append_init_error kind={kind:?} err={e}"));
                    self.error_message = Some(self.strings.player_error_decode);
                } else {
                    let track = match kind {
                        TrackKind::Video => &mut self.video_track,
                        TrackKind::Audio => &mut self.audio_track,
                    };
                    track.init_appended = true;
                    track.bytes_appended += init_bytes.len() as u64;
                    self.logger.log(&format!(
                        "mse_init_appended kind={kind:?} bytes={}",
                        init_bytes.len()
                    ));
                }
            }
            Action::RemoveRange(start, end) => {
                if let Err(e) = player.remove_range(kind, start, end) {
                    self.logger.log(&format!(
                        "mse_evict_warn kind={kind:?} {start:.2}..{end:.2} err={e}"
                    ));
                } else {
                    let track = match kind {
                        TrackKind::Video => &mut self.video_track,
                        TrackKind::Audio => &mut self.audio_track,
                    };
                    track.evict_count += 1;
                    self.logger.log(&format!(
                        "mse_evict kind={kind:?} range={start:.2}..{end:.2} count={}",
                        track.evict_count
                    ));
                }
            }
            Action::AppendSegment(seg_idx, bytes) => {
                match player.append_bytes(kind, &bytes) {
                    Ok(()) => {
                        let track = match kind {
                            TrackKind::Video => &mut self.video_track,
                            TrackKind::Audio => &mut self.audio_track,
                        };
                        track.next_seg_idx = seg_idx + 1;
                        track.bytes_appended += bytes.len() as u64;
                        track.segments_appended += 1;
                    }
                    Err(e) => {
                        self.logger.log(&format!(
                            "mse_append_seg_error kind={kind:?} seg={seg_idx} bytes={} err={e}",
                            bytes.len()
                        ));
                        // При переполнении квоты MSE пробуем освободить старый буфер и повторить.
                        let evict_to = (current_time - 5.0).max(0.0);
                        if evict_to > 1.0 && player.remove_range(kind, 0.0, evict_to).is_ok() {
                            let track = match kind {
                                TrackKind::Video => &mut self.video_track,
                                TrackKind::Audio => &mut self.audio_track,
                            };
                            track.pending_append = Some((seg_idx, bytes));
                            track.evict_count += 1;
                        } else {
                            self.error_message = Some(self.strings.player_error_decode);
                        }
                    }
                }
            }
            Action::FetchSegment {
                spec,
                seg_index,
                byte_start,
                byte_end,
            } => {
                self.spawn_segment_load(kind, &spec, seg_index, byte_start, byte_end);
            }
        }
    }

    fn next_append_or_fetch(
        track: &mut TrackFeedState,
        current_time: f64,
        buf_ahead: f64,
    ) -> NextStep {
        if let Some((seg_idx, bytes)) = track.pending_append.take() {
            return NextStep::AppendSegment(seg_idx, bytes);
        }
        if track.in_flight {
            return NextStep::None;
        }
        let Some(idx) = track.index.as_ref() else {
            return NextStep::None;
        };
        let Some(seg) = idx.segments.get(track.next_seg_idx) else {
            return NextStep::None;
        };

        // Жёсткий контроль бюджета буфера вперёд ≤ 60 с.
        let fits_window =
            seg.end_secs() <= current_time + MAX_BUFFER_AHEAD_SECS || buf_ahead < 10.0;
        if !fits_window {
            return NextStep::None;
        }

        track.in_flight = true;
        NextStep::FetchSegment {
            spec: track.spec.clone(),
            seg_index: track.next_seg_idx,
            byte_start: seg.byte_start,
            byte_end: seg.byte_end,
        }
    }

    fn perform_seek(&mut self, target_secs: f64) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let dur = player.query_stats().duration;
        let max_t = if dur.is_finite() && dur > 1.0 {
            dur - 0.5
        } else if self.fallback_duration > 1.0 {
            self.fallback_duration - 0.5
        } else {
            target_secs
        };
        let target = target_secs.clamp(0.0, max_t.max(0.0));

        if let Err(e) = player.seek_to(target) {
            self.logger
                .log(&format!("dash_seek_error target={target:.2} err={e}"));
            return;
        }

        self.seek_generation += 1;
        self.eos_signaled = false;
        self.play_started_wall = None;
        self.play_started_media_t = None;

        for kind in [TrackKind::Video, TrackKind::Audio] {
            let buffered = player.buffered_ranges(kind);
            let covered = buffered
                .iter()
                .any(|r| r.start <= target + 0.1 && r.end >= target + 1.0);
            let track = match kind {
                TrackKind::Video => &mut self.video_track,
                TrackKind::Audio => &mut self.audio_track,
            };
            if !covered {
                track.in_flight = false;
                track.pending_append = None;
                track.needs_post_seek_evict = true;
                if let Some(idx) = &track.index {
                    track.next_seg_idx = idx.find_segment_for_time(target);
                }
                if player.is_updating(kind) {
                    let _ = player.abort_buffer(kind);
                }
            }
        }
        self.logger.log(&format!(
            "dash_seek target={target:.2} gen={}",
            self.seek_generation
        ));
    }

    fn drain_net_messages(&mut self) {
        while let Ok(msg) = self.net_rx.try_recv() {
            match msg {
                DashNetMsg::TrackIndexLoaded { kind, result } => match result {
                    Ok(idx) => {
                        self.logger.log(&format!(
                            "sidx_loaded kind={kind:?} init_bytes={} segments={} timescale={} duration={:.2}",
                            idx.init_bytes.len(),
                            idx.segments.len(),
                            idx.timescale,
                            idx.total_duration_secs
                        ));
                        match kind {
                            TrackKind::Video => self.video_track.index = Some(idx),
                            TrackKind::Audio => self.audio_track.index = Some(idx),
                        }
                    }
                    Err(e) => {
                        self.logger
                            .log(&format!("sidx_load_error kind={kind:?} err={e}"));
                        self.error_message = Some(self.strings.player_error_network);
                    }
                },
                DashNetMsg::SegmentLoaded {
                    kind,
                    generation,
                    seg_index,
                    result,
                } => {
                    if generation != self.seek_generation {
                        continue;
                    }
                    let track = match kind {
                        TrackKind::Video => &mut self.video_track,
                        TrackKind::Audio => &mut self.audio_track,
                    };
                    track.in_flight = false;
                    match result {
                        Ok((_status, bytes)) => {
                            track.pending_append = Some((seg_index, bytes));
                        }
                        Err(e) => {
                            self.logger.log(&format!(
                                "dash_seg_fetch_error kind={kind:?} seg={seg_index} err={e}"
                            ));
                            self.error_message = Some(self.strings.player_error_network);
                        }
                    }
                }
            }
        }
    }

    fn update_hud(&mut self, host: &mut PlayerHost, log_stats: bool) {
        let stats = self
            .player
            .as_ref()
            .map(MseMediaEnginePlayer::query_stats)
            .unwrap_or_default();
        self.last_stats = stats;

        let (v_ranges, a_ranges) = self
            .player
            .as_ref()
            .map(|p| {
                (
                    p.buffered_ranges(TrackKind::Video),
                    p.buffered_ranges(TrackKind::Audio),
                )
            })
            .unwrap_or_default();
        let v_ahead = (buffered_end_at(&v_ranges, stats.current_time)
            .unwrap_or(stats.current_time)
            - stats.current_time)
            .max(0.0);
        let a_ahead = (buffered_end_at(&a_ranges, stats.current_time)
            .unwrap_or(stats.current_time)
            - stats.current_time)
            .max(0.0);

        let cpu = self.cpu_sampler.sample();
        if self.playback_started && !stats.paused && self.tick_count > 1 {
            self.cpu_samples.push(cpu.total_percent);
        }
        let mem = platform::query_memory_stats().unwrap_or_default();

        // Оценка дрейфа часов (рассинхрон / проскальзывание относительно реального времени).
        let drift_secs = if self.playback_started && !stats.paused {
            if let (Some(w0), Some(t0)) = (self.play_started_wall, self.play_started_media_t) {
                (stats.current_time - t0) - w0.elapsed().as_secs_f64()
            } else {
                self.play_started_wall = Some(Instant::now());
                self.play_started_media_t = Some(stats.current_time);
                0.0
            }
        } else {
            0.0
        };

        let (driver, fl) = self
            .render_info
            .as_ref()
            .map(|r| (r.driver, r.feature_level))
            .unwrap_or(("?", "?"));

        let res_str = if stats.native_width > 0 && stats.native_height > 0 {
            format!("{}x{}", stats.native_width, stats.native_height)
        } else {
            format!(
                "{}x{}",
                self.video_track.spec.width.unwrap_or(0),
                self.video_track.spec.height.unwrap_or(0)
            )
        };

        let header = format!(
            "{} · {} · Direct3D {} · DXVA-flag={} · {} · v={} a={}",
            self.strings.player_title_dash,
            driver,
            fl,
            if self.video_support { "on" } else { "off" },
            res_str,
            self.video_track.spec.format_id,
            self.audio_track.spec.format_id,
        );

        let state_text = if let Some(err) = self.error_message {
            err
        } else if stats.ended {
            self.strings.player_ended
        } else if stats.paused && self.playback_started {
            self.strings.player_paused
        } else if self.playback_started {
            self.strings.player_playing
        } else if stats.ready_state >= 2 {
            self.strings.player_buffering
        } else {
            self.strings.player_loading
        };

        let status_line = format!(
            "{state_text}   {} / {}   {}: V {:.0}s / A {:.0}s",
            format_time_mmss(stats.current_time),
            format_time_mmss(stats.duration),
            self.strings.stats_buf,
            v_ahead,
            a_ahead,
        );

        let stats_line = format!(
            "{}: {} ({} {}, {:.2}%) · {:.1} {} · {}: {:.1}% (1c {:.1}%) · {}: {:.1} MiB (peak {:.1})",
            self.strings.stats_frames,
            stats.frames_rendered,
            self.strings.stats_dropped,
            stats.frames_dropped,
            stats.dropped_percent(),
            stats.fps,
            self.strings.stats_fps,
            self.strings.stats_cpu,
            cpu.total_percent,
            cpu.single_core_percent,
            self.strings.stats_ram,
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
        );

        let progress = if stats.duration.is_finite() && stats.duration > 0.0 {
            (stats.current_time / stats.duration) as f32
        } else {
            0.0
        };

        host.set_hud(PlayerHudState {
            header,
            status_line,
            stats_line,
            controls_hint: self.strings.player_controls_hint.to_string(),
            progress,
            has_video_surface: self.video_surface_attached && self.error_message.is_none(),
        });

        if log_stats {
            self.logger.log(&format!(
                "dash_stats t={:.2}/{:.2} paused={} rendered={} dropped={} drop_pct={:.2} corrupted={} fps={:.2} v_buf={:.1}s a_buf={:.1}s v_ranges={} a_ranges={} evicts={}/{} drift={:+.2}s cpu_total={:.1} cpu_1c={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2}",
                stats.current_time,
                if stats.duration.is_finite() { stats.duration } else { -1.0 },
                stats.paused,
                stats.frames_rendered,
                stats.frames_dropped,
                stats.dropped_percent(),
                stats.frames_corrupted,
                stats.fps,
                v_ahead,
                a_ahead,
                format_ranges(&v_ranges),
                format_ranges(&a_ranges),
                self.video_track.evict_count,
                self.audio_track.evict_count,
                drift_secs,
                cpu.total_percent,
                cpu.single_core_percent,
                mem.working_set_mib(),
                mem.peak_working_set_mib(),
                mem.commit_mib(),
            ));
        }
    }

    fn map_error_to_user_text(&self, code: u16) -> &'static str {
        match code {
            2 => self.strings.player_error_network,
            3 => self.strings.player_error_decode,
            4 => self.strings.player_error_format,
            _ => self.strings.player_error_generic,
        }
    }
}

enum NextStep {
    None,
    AppendSegment(usize, Vec<u8>),
    FetchSegment {
        spec: DashStreamSpec,
        seg_index: usize,
        byte_start: u64,
        byte_end: u64,
    },
}

fn format_ranges(ranges: &[TimeRange]) -> String {
    if ranges.is_empty() {
        return "[]".to_string();
    }
    let parts: Vec<String> = ranges
        .iter()
        .map(|r| format!("{:.1}-{:.1}", r.start, r.end))
        .collect();
    format!("[{}]", parts.join(","))
}

impl PlayerCallbacks for DashPlayerController {
    fn on_ready(&mut self, host: &mut PlayerHost, info: &RenderInfo) -> Result<(), String> {
        self.started_at = Instant::now();
        self.render_info = Some(info.clone());
        self.video_support = host.has_video_support_flag();
        self.logger.log(&format!(
            "renderer driver={} feature_level={} video_support={} client={}x{}",
            info.driver, info.feature_level, self.video_support, info.width, info.height
        ));
        self.logger.log("status=first_frame_rendered");

        let wakeup = host.wakeup_fn();
        self.wakeup = Some(Arc::clone(&wakeup));

        let (player, rx) = MseMediaEnginePlayer::new(host.d3d_device(), wakeup)?;
        for row in player.probe_codecs() {
            self.logger.log(&format!(
                "codec id={} mse_supported={} can_play={} mime={}",
                row.id, row.mse_supported, row.can_play_type, row.mime
            ));
        }

        if !player.is_type_supported(&self.video_track.spec.mime) {
            self.logger.log(&format!(
                "mse_unsupported_video_mime={}",
                self.video_track.spec.mime
            ));
        }
        if !player.is_type_supported(&self.audio_track.spec.mime) {
            self.logger.log(&format!(
                "mse_unsupported_audio_mime={}",
                self.audio_track.spec.mime
            ));
        }

        player.update_video_rect(info.width, info.height)?;
        player.open_mse_source()?;

        self.player = Some(player);
        self.mse_events = Some(rx);

        // Параллельно на фоне грузим init + sidx для видео и аудио.
        self.spawn_index_load(TrackKind::Video, self.video_track.spec.clone());
        self.spawn_index_load(TrackKind::Audio, self.audio_track.spec.clone());

        self.update_hud(host, false);
        Ok(())
    }

    fn on_media_wakeup(&mut self, host: &mut PlayerHost) {
        self.drain_net_messages();

        let mut drained = Vec::new();
        if let Some(rx) = self.mse_events.as_ref() {
            while let Ok(ev) = rx.try_recv() {
                drained.push(ev);
            }
        }

        let mut need_attach = false;
        let mut need_play = false;
        let mut refresh_hud = false;

        for ev in drained {
            match ev {
                MseEvent::SourceOpen => {
                    self.source_open = true;
                    let state = self
                        .player
                        .as_ref()
                        .map(MseMediaEnginePlayer::mse_ready_state)
                        .unwrap_or("?");
                    self.logger
                        .log(&format!("mse_event=SourceOpen state={state}"));
                }
                MseEvent::SourceEnded => {
                    self.logger.log("mse_event=SourceEnded");
                }
                MseEvent::SourceClose => {
                    self.logger.log("mse_event=SourceClose");
                }
                MseEvent::BufferError(kind, hr) => {
                    self.logger.log(&format!(
                        "mse_event=BufferError kind={kind:?} hr=0x{:08x}",
                        hr as u32
                    ));
                    self.error_message = Some(self.strings.player_error_decode);
                    refresh_hud = true;
                }
                MseEvent::BufferUpdateEnd(_) | MseEvent::BufferAbort(_) => {}
                MseEvent::BufferUpdateStart(_) | MseEvent::BufferUpdate(_) => {}
                MseEvent::Media(me) => match me {
                    MediaEvent::LoadedMetadata => {
                        self.logger.log("media_event=LoadedMetadata");
                        need_attach = true;
                        refresh_hud = true;
                    }
                    MediaEvent::LoadedData => {
                        self.logger.log("media_event=LoadedData");
                        need_attach = true;
                    }
                    MediaEvent::FirstFrameReady => {
                        if self.first_frame_ms.is_none() {
                            let ms = self.started_at.elapsed().as_millis();
                            self.first_frame_ms = Some(ms);
                            self.logger
                                .log(&format!("media_event=FirstFrameReady elapsed_ms={ms}"));
                        }
                        need_attach = true;
                        refresh_hud = true;
                    }
                    MediaEvent::FormatChange => {
                        self.logger.log("media_event=FormatChange");
                        need_attach = true;
                    }
                    MediaEvent::CanPlay | MediaEvent::CanPlayThrough => {
                        self.logger.log(&format!("media_event={me:?}"));
                        if !self.video_surface_attached {
                            need_attach = true;
                        }
                        if !self.user_paused && !self.playback_started {
                            need_play = true;
                        }
                        refresh_hud = true;
                    }
                    MediaEvent::Playing => {
                        self.playback_started = true;
                        if let Some(p) = self.player.as_ref() {
                            self.play_started_wall = Some(Instant::now());
                            self.play_started_media_t = Some(p.query_stats().current_time);
                        }
                        self.logger.log(&format!(
                            "media_event=Playing elapsed_ms={}",
                            self.started_at.elapsed().as_millis()
                        ));
                        if !self.video_surface_attached {
                            need_attach = true;
                        }
                        refresh_hud = true;
                    }
                    MediaEvent::Pause => {
                        self.play_started_wall = None;
                        self.play_started_media_t = None;
                        self.logger.log("media_event=Pause");
                        refresh_hud = true;
                    }
                    MediaEvent::Seeked => {
                        self.seeked_count += 1;
                        self.logger
                            .log(&format!("media_event=Seeked count={}", self.seeked_count));
                        refresh_hud = true;
                    }
                    MediaEvent::Waiting => {
                        if self.playback_started {
                            self.stall_count += 1;
                        }
                        self.logger.log("media_event=Waiting");
                    }
                    MediaEvent::Stalled => {}
                    MediaEvent::Ended => {
                        self.logger.log("media_event=Ended");
                        refresh_hud = true;
                    }
                    MediaEvent::Error { code, extended_hr } => {
                        self.logger.log(&format!(
                            "media_event=Error code={code} extended_hr=0x{:08x}",
                            extended_hr as u32
                        ));
                        self.error_message = Some(self.map_error_to_user_text(code));
                        refresh_hud = true;
                    }
                    MediaEvent::LoadStart
                    | MediaEvent::Seeking
                    | MediaEvent::TimeUpdate
                    | MediaEvent::DurationChange
                    | MediaEvent::Play
                    | MediaEvent::Other(_) => {}
                },
            }
        }

        self.pump_tracks();

        if need_attach {
            self.try_attach_video_surface(host);
        }
        if need_play {
            if let Some(player) = self.player.as_ref() {
                if let Err(e) = player.play() {
                    self.logger.log(&format!("dash_play_error={e}"));
                }
            }
        }
        if refresh_hud {
            self.update_hud(host, false);
        }
    }

    fn on_tick(&mut self, host: &mut PlayerHost) {
        self.tick_count += 1;
        self.drain_net_messages();
        self.pump_tracks();

        if !self.video_surface_attached && self.playback_started {
            self.try_attach_video_surface(host);
        }

        if !self.auto_seek_done {
            if let Some((after_ms, target_sec)) = self.seek_after {
                if self.started_at.elapsed().as_millis() >= after_ms as u128
                    && self.playback_started
                {
                    self.auto_seek_done = true;
                    self.perform_seek(target_sec);
                    self.pump_tracks();
                }
            }
        }

        let log_now = self.tick_count % 8 == 0 || self.tick_count == 4;
        self.update_hud(host, log_now);
    }

    fn on_key(&mut self, host: &mut PlayerHost, key: PlayerKey) {
        match key {
            PlayerKey::Space => {
                if let Some(player) = self.player.as_ref() {
                    if let Ok(now_paused) = player.toggle_play_pause() {
                        self.user_paused = now_paused;
                        self.logger.log(&format!("key=Space paused={now_paused}"));
                    }
                }
            }
            PlayerKey::Left => {
                let cur = self
                    .player
                    .as_ref()
                    .map(|p| p.query_stats().current_time)
                    .unwrap_or(0.0);
                self.perform_seek((cur - SEEK_STEP_SECS).max(0.0));
                self.pump_tracks();
            }
            PlayerKey::Right => {
                let cur = self
                    .player
                    .as_ref()
                    .map(|p| p.query_stats().current_time)
                    .unwrap_or(0.0);
                self.perform_seek(cur + SEEK_STEP_SECS);
                self.pump_tracks();
            }
            PlayerKey::Quality => {}
        }
        self.update_hud(host, false);
    }

    fn on_resize(&mut self, _host: &mut PlayerHost, width: u32, height: u32) {
        if let Some(player) = self.player.as_ref() {
            let _ = player.update_video_rect(width, height);
        }
    }

    fn on_shutdown(&mut self) {
        let stats = self
            .player
            .as_ref()
            .map(MseMediaEnginePlayer::query_stats)
            .unwrap_or(self.last_stats);
        let mem = platform::query_memory_stats().unwrap_or_default();
        let avg_cpu = if self.cpu_samples.is_empty() {
            0.0
        } else {
            self.cpu_samples.iter().sum::<f64>() / self.cpu_samples.len() as f64
        };
        let max_cpu = self.cpu_samples.iter().copied().fold(0.0f64, f64::max);

        self.logger.log(&format!(
            "dash_summary native={}x{} t={:.2}/{:.2} rendered={} dropped={} drop_pct={:.2} corrupted={} fps={:.2} first_frame_ms={:?} seeked={} stalls={} max_v_buf_ahead={:.1}s max_a_buf_ahead={:.1}s evicts={}/{} segs={}/{} bytes={}/{} avg_cpu_total={:.1} max_cpu_total={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2} surface_attached={} had_error={}",
            stats.native_width,
            stats.native_height,
            stats.current_time,
            if stats.duration.is_finite() { stats.duration } else { -1.0 },
            stats.frames_rendered,
            stats.frames_dropped,
            stats.dropped_percent(),
            stats.frames_corrupted,
            stats.fps,
            self.first_frame_ms,
            self.seeked_count,
            self.stall_count,
            self.max_v_buf_ahead,
            self.max_a_buf_ahead,
            self.video_track.evict_count,
            self.audio_track.evict_count,
            self.video_track.segments_appended,
            self.audio_track.segments_appended,
            self.video_track.bytes_appended,
            self.audio_track.bytes_appended,
            avg_cpu,
            max_cpu,
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
            mem.commit_mib(),
            self.video_surface_attached,
            self.error_message.is_some(),
        ));

        if let Some(mut player) = self.player.take() {
            player.shutdown();
        }
        self.mse_events = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_720p_avc1_and_stereo_aac_lc_from_ytdlp_json() {
        let sample = r#"{
            "title": "Test DASH",
            "duration": 600,
            "formats": [
                {"format_id": "136", "protocol": "https", "vcodec": "avc1.4D401F", "acodec": "none", "width": 1280, "height": 720, "fps": 24, "tbr": 1000.0, "url": "https://cdn/v136", "http_headers": {"User-Agent": "UA"}},
                {"format_id": "137", "protocol": "https", "vcodec": "avc1.640028", "acodec": "none", "width": 1920, "height": 1080, "fps": 24, "tbr": 2500.0, "url": "https://cdn/v137"},
                {"format_id": "140", "protocol": "https", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.0, "audio_channels": 2, "url": "https://cdn/a140"},
                {"format_id": "258", "protocol": "https", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 388.0, "audio_channels": 6, "url": "https://cdn/a258"}
            ]
        }"#;
        let sel = parse_dash_selection_from_ytdlp_json(sample).expect("parse dash");
        assert_eq!(sel.video.format_id, "136");
        assert_eq!(sel.video.mime, "video/mp4; codecs=\"avc1.4D401F\"");
        assert_eq!(sel.audio.format_id, "140");
        assert_eq!(sel.audio.mime, "audio/mp4; codecs=\"mp4a.40.2\"");
    }
}
