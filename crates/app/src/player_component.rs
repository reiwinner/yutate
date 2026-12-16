//! Проверка компонента `media::Player` через флаг `--play <id>` (задача 1.A2).
//!
//! Использует временное окно `metro_ui::run_player_window` на общем D3D11-устройстве,
//! фоновое извлечение `yt_core::extract::Extractor`, DASH через MSE с откатом на `itag 18`,
//! переключение качества с сохранением позиции и проверку 10 открытий подряд без утечек памяти.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use media::{
    format_time_mmss, BufferStatus, PlaybackMode, Player, PlayerEvent, PlayerState, QualityChoice,
};
use metro_ui::{
    run_player_window, PlayerCallbacks, PlayerHost, PlayerHudState, PlayerKey, PlayerWindowConfig,
    RenderInfo,
};
use platform::CpuUsageSampler;
use yt_core::extract::{CodecCaps, Extractor, PlayableStreams, Stage};

use crate::cli_tools::default_extractor_config;
use crate::l10n::{self, Lang, Strings};
use crate::SimpleLogger;

const SEEK_STEP_SECS: f64 = 10.0;
const REOPEN_CYCLE_HOLD_MS: u128 = 1500;
const REOPEN_CYCLE_TIMEOUT_MS: u128 = 20_000;

/// Запрошенное качество из CLI (`--play-quality` / `--switch-quality-after-ms`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestedQuality {
    Height(u32),
    Progressive,
}

impl RequestedQuality {
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "progressive" | "itag18" | "18" | "file") {
            return Some(Self::Progressive);
        }
        let digits = lower.trim_end_matches('p');
        let h = digits.parse::<u32>().ok()?;
        if (144..=4320).contains(&h) {
            Some(Self::Height(h))
        } else {
            None
        }
    }

    pub fn to_choice(&self, streams: &PlayableStreams, caps: &CodecCaps) -> QualityChoice {
        match self {
            Self::Progressive => QualityChoice::ProgressiveFallback,
            Self::Height(target_h) => {
                let opts = streams.quality_options(caps);
                if let Some(exact) = opts
                    .iter()
                    .find(|o| !o.progressive && o.height == *target_h)
                    .cloned()
                {
                    QualityChoice::Option(exact)
                } else {
                    QualityChoice::Auto {
                        max_height: *target_h,
                    }
                }
            }
        }
    }
}

pub struct PlayIdArgs {
    pub app_version: &'static str,
    /// Один или несколько ID через запятую (для `--reopen-cycles`).
    pub video_ids: Vec<String>,
    pub ytdlp: Option<String>,
    pub qjs: Option<String>,
    pub initial_quality: RequestedQuality,
    pub switch_quality_after: Option<(u32, RequestedQuality)>,
    pub force_mse_fallback: bool,
    pub reopen_cycles: Option<u32>,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
    pub seek_after: Option<(u32, f64)>,
}

type ExtractedItem = (String, Result<(PlayableStreams, Stage, u128), String>);

enum BgMsg {
    InitialExtracted {
        results: Vec<ExtractedItem>,
    },
    ProgressiveFallbackExtracted {
        generation: u64,
        video_id: String,
        result: Box<Result<(PlayableStreams, u128), String>>,
    },
}

pub fn run_play_id(args: PlayIdArgs, logger: SimpleLogger) -> Result<(), String> {
    if args.video_ids.is_empty() {
        return Err("--play requires at least one video id".to_string());
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("yutate-play-bg")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))?;
    let http = yt_core::net::build_http_client(args.app_version)?;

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

    logger.log(&format!(
        "player_mode=component ids={} initial_quality={:?} switch_after={:?} force_mse_fallback={} reopen_cycles={:?}",
        args.video_ids.join(","),
        args.initial_quality,
        args.switch_quality_after,
        args.force_mse_fallback,
        args.reopen_cycles
    ));

    let (bg_tx, bg_rx) = mpsc::channel();
    let controller = ComponentPlayController {
        strings: s,
        logger,
        rt,
        http,
        ytdlp_override: args.ytdlp,
        qjs_override: args.qjs,
        video_ids: args.video_ids,
        initial_quality: args.initial_quality,
        switch_quality_after: args.switch_quality_after,
        force_mse_fallback: args.force_mse_fallback,
        reopen_cycles: args.reopen_cycles,
        seek_after: args.seek_after,
        bg_tx,
        bg_rx,
        wakeup: None,
        player: None,
        render_info: None,
        video_support: false,
        surface_attached: false,
        extracted_streams: Vec::new(),
        active_video_idx: 0,
        error_text: None,
        open_generation: 0,
        reextract_in_flight: false,
        reextract_attempted: false,
        started_at: Instant::now(),
        first_frame_at: None,
        first_frame_ms: None,
        auto_seek_done: false,
        switch_requested: false,
        switch_before_pos: None,
        switch_verified: false,
        reopen_current_cycle: 0,
        reopen_cycle_started: Instant::now(),
        reopen_cycle_first_frame: None,
        reopen_ws_samples: Vec::new(),
        reopen_commit_samples: Vec::new(),
        reopen_close_pending_ticks: 0,
        reopen_done: false,
        cpu_sampler: CpuUsageSampler::new(),
        cpu_samples: Vec::new(),
        tick_count: 0,
        seeked_count: 0,
    };

    run_player_window(window_cfg, controller)
}

struct ComponentPlayController {
    strings: &'static Strings,
    logger: SimpleLogger,
    rt: tokio::runtime::Runtime,
    http: reqwest::Client,
    ytdlp_override: Option<String>,
    qjs_override: Option<String>,
    video_ids: Vec<String>,
    initial_quality: RequestedQuality,
    switch_quality_after: Option<(u32, RequestedQuality)>,
    force_mse_fallback: bool,
    reopen_cycles: Option<u32>,
    seek_after: Option<(u32, f64)>,

    bg_tx: Sender<BgMsg>,
    bg_rx: Receiver<BgMsg>,
    wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    player: Option<Player>,
    render_info: Option<RenderInfo>,
    video_support: bool,
    surface_attached: bool,

    extracted_streams: Vec<PlayableStreams>,
    active_video_idx: usize,
    error_text: Option<&'static str>,
    open_generation: u64,
    reextract_in_flight: bool,
    reextract_attempted: bool,

    started_at: Instant,
    first_frame_at: Option<Instant>,
    first_frame_ms: Option<u64>,
    auto_seek_done: bool,
    switch_requested: bool,
    switch_before_pos: Option<f64>,
    switch_verified: bool,

    reopen_current_cycle: u32,
    reopen_cycle_started: Instant,
    reopen_cycle_first_frame: Option<Instant>,
    reopen_ws_samples: Vec<f64>,
    reopen_commit_samples: Vec<f64>,
    reopen_close_pending_ticks: u8,
    reopen_done: bool,

    cpu_sampler: CpuUsageSampler,
    cpu_samples: Vec<f64>,
    tick_count: u64,
    seeked_count: u32,
}

impl ComponentPlayController {
    fn spawn_initial_extract(&self, caps: CodecCaps) {
        let cfg = default_extractor_config(self.ytdlp_override.clone(), self.qjs_override.clone());
        let ids = self.video_ids.clone();
        let need_full = self.force_mse_fallback
            || matches!(self.initial_quality, RequestedQuality::Progressive);
        let tx = self.bg_tx.clone();
        let wakeup = self.wakeup.clone();

        self.rt.spawn_blocking(move || {
            let ex = Extractor::new(cfg, caps);
            let mut results = Vec::with_capacity(ids.len());
            for id in ids {
                let t = Instant::now();
                let res = if need_full {
                    ex.extract_full(&id)
                } else {
                    ex.extract(&id)
                };
                let mapped = match res {
                    Ok(r) => Ok((r.streams, r.stage, t.elapsed().as_millis())),
                    Err(e) => Err(format!("{:?} ({}): {}", e.kind, e.l10n_key(), e.detail)),
                };
                results.push((id, mapped));
            }
            let _ = tx.send(BgMsg::InitialExtracted { results });
            if let Some(w) = wakeup {
                w();
            }
        });
    }

    fn spawn_full_extract_for_fallback(&mut self, video_id: String, caps: CodecCaps) {
        if self.reextract_in_flight || self.reextract_attempted {
            return;
        }
        self.reextract_in_flight = true;
        self.reextract_attempted = true;
        let generation = self.open_generation;
        self.logger.log(&format!(
            "play_fallback_reextract start id={video_id} gen={generation} reason=mse_failed_no_muxed"
        ));
        let cfg = default_extractor_config(self.ytdlp_override.clone(), self.qjs_override.clone());
        let tx = self.bg_tx.clone();
        let wakeup = self.wakeup.clone();
        self.rt.spawn_blocking(move || {
            let ex = Extractor::new(cfg, caps);
            let t = Instant::now();
            let result = match ex.extract_full(&video_id) {
                Ok(r) => Ok((r.streams, t.elapsed().as_millis())),
                Err(e) => Err(format!("{:?} ({}): {}", e.kind, e.l10n_key(), e.detail)),
            };
            let _ = tx.send(BgMsg::ProgressiveFallbackExtracted {
                generation,
                video_id,
                result: Box::new(result),
            });
            if let Some(w) = wakeup {
                w();
            }
        });
    }

    fn open_current_video(&mut self, host: &mut PlayerHost) {
        let Some(streams) = self.extracted_streams.get(self.active_video_idx).cloned() else {
            return;
        };
        let Some(player) = self.player.as_mut() else {
            return;
        };
        host.clear_video_surface();
        self.surface_attached = false;
        self.open_generation += 1;

        let choice = if self.reopen_cycles.is_some() {
            // В цикле 10 открытий проверяем чередование 720p / 360p (или лучшего качества второго видео).
            let target_h = if self.reopen_current_cycle % 2 == 1 {
                720
            } else {
                360
            };
            RequestedQuality::Height(target_h).to_choice(&streams, player.codec_caps())
        } else {
            self.initial_quality
                .to_choice(&streams, player.codec_caps())
        };

        let (w, h) = host.client_size();
        player.set_video_size(w, h);
        player.set_force_mse_error_for_test(self.force_mse_fallback);

        self.logger.log(&format!(
            "play_open id={} cycle={} choice={:?}",
            streams.video_id, self.reopen_current_cycle, choice
        ));
        if let Err(err) = player.open(&streams, choice) {
            self.logger.log(&format!("play_open_error={err}"));
            self.error_text = Some(self.strings.error_text(err.l10n_key()));
        }
    }

    fn drain_bg(&mut self, host: &mut PlayerHost) {
        let mut msgs = Vec::new();
        while let Ok(m) = self.bg_rx.try_recv() {
            msgs.push(m);
        }
        for msg in msgs {
            match msg {
                BgMsg::InitialExtracted { results } => {
                    for (id, res) in results {
                        match res {
                            Ok((streams, stage, ms)) => {
                                self.logger.log(&format!(
                                    "play_extracted id={} stage={:?} ms={} title_len={} duration_s={:.0} video={} audio={} muxed={}",
                                    streams.video_id,
                                    stage,
                                    ms,
                                    streams.title.len(),
                                    streams.duration_secs,
                                    streams.video.len(),
                                    streams.audio.len(),
                                    streams.muxed.len()
                                ));
                                self.extracted_streams.push(streams);
                            }
                            Err(e) => {
                                self.logger
                                    .log(&format!("play_extract_error id={id} err={e}"));
                            }
                        }
                    }
                    if self.extracted_streams.is_empty() {
                        self.error_text = Some(self.strings.error_extract_generic);
                        return;
                    }
                    if self.reopen_cycles.is_some() {
                        self.reopen_current_cycle = 1;
                        self.reopen_cycle_started = Instant::now();
                        self.reopen_cycle_first_frame = None;
                    }
                    self.active_video_idx = 0;
                    self.open_current_video(host);
                }
                BgMsg::ProgressiveFallbackExtracted {
                    generation,
                    video_id,
                    result,
                } => {
                    self.reextract_in_flight = false;
                    if generation != self.open_generation {
                        self.logger.log(&format!(
                            "play_fallback_reextract ignored_stale id={video_id} gen={generation} cur_gen={}",
                            self.open_generation
                        ));
                        continue;
                    }
                    match *result {
                        Ok((streams, ms)) => {
                            self.logger.log(&format!(
                                "play_fallback_reextract ok=true id={video_id} ms={} muxed={}",
                                ms,
                                streams.muxed.len()
                            ));
                            if let Some(slot) =
                                self.extracted_streams.get_mut(self.active_video_idx)
                            {
                                *slot = streams.clone();
                            }
                            if let Some(player) = self.player.as_mut() {
                                player.set_force_mse_error_for_test(false);
                                host.clear_video_surface();
                                self.surface_attached = false;
                                if let Err(e) =
                                    player.open(&streams, QualityChoice::ProgressiveFallback)
                                {
                                    self.logger.log(&format!("play_fallback_open_error={e}"));
                                    self.error_text = Some(self.strings.error_text(e.l10n_key()));
                                } else {
                                    self.error_text = None;
                                }
                            }
                        }
                        Err(e) => {
                            self.logger.log(&format!(
                                "play_fallback_reextract ok=false id={video_id} err={e}"
                            ));
                            self.error_text = Some(self.strings.player_error_generic);
                        }
                    }
                }
            }
        }
    }

    fn poll_player_events(&mut self, host: &mut PlayerHost) {
        let events = {
            let Some(player) = self.player.as_mut() else {
                return;
            };
            player.poll()
        };

        let mut need_reextract_fallback: Option<(String, CodecCaps)> = None;

        for ev in events {
            match ev {
                PlayerEvent::StateChanged(st) => {
                    self.logger.log(&format!("play_state={st:?}"));
                    if st == PlayerState::Playing && self.switch_requested && !self.switch_verified
                    {
                        self.record_quality_switch_verified();
                    }
                }
                PlayerEvent::SwapchainChanged(Some((nw, nh))) => {
                    if let Some(handle) = self.player.as_ref().and_then(Player::swapchain_handle) {
                        if let Err(e) = host.attach_video_handle(handle) {
                            self.logger.log(&format!("attach_video_handle_error={e}"));
                        } else {
                            self.surface_attached = true;
                            self.logger.log(&format!(
                                "video_surface=attached handle={:?} native={}x{}",
                                handle.0, nw, nh
                            ));
                        }
                    }
                }
                PlayerEvent::SwapchainChanged(None) => {
                    host.clear_video_surface();
                    self.surface_attached = false;
                }
                PlayerEvent::QualityChanged {
                    quality,
                    mode,
                    fell_back,
                } => {
                    let label = quality.label(self.strings.quality_progressive_suffix);
                    self.logger.log(&format!(
                        "play_quality label=\"{label}\" mode={mode:?} fell_back={fell_back} video_itag={} audio_itag={:?}",
                        quality.video_itag, quality.audio_itag
                    ));
                }
                PlayerEvent::FirstFrameReady { elapsed_ms } => {
                    if self.first_frame_ms.is_none() {
                        self.first_frame_ms = Some(elapsed_ms);
                        self.first_frame_at = Some(Instant::now());
                    }
                    if self.reopen_cycles.is_some() && self.reopen_cycle_first_frame.is_none() {
                        self.reopen_cycle_first_frame = Some(Instant::now());
                    }
                    self.logger.log(&format!(
                        "play_first_frame elapsed_ms={elapsed_ms} cycle={}",
                        self.reopen_current_cycle
                    ));
                    if self.switch_requested && !self.switch_verified {
                        self.record_quality_switch_verified();
                    }
                }
                PlayerEvent::Seeked { position_secs } => {
                    self.seeked_count += 1;
                    self.logger.log(&format!(
                        "play_seeked pos={position_secs:.2} count={}",
                        self.seeked_count
                    ));
                }
                PlayerEvent::Ended => {
                    self.logger.log("play_event=Ended");
                }
                PlayerEvent::Error(err) => {
                    self.logger.log(&format!(
                        "play_error kind={:?} l10n={} needs_prog={} detail=\"{}\"",
                        err.kind,
                        err.l10n_key(),
                        err.needs_progressive_reextract,
                        err.detail
                    ));
                    if err.needs_progressive_reextract && !self.reextract_attempted {
                        if let (Some(streams), Some(player)) = (
                            self.extracted_streams.get(self.active_video_idx),
                            self.player.as_ref(),
                        ) {
                            need_reextract_fallback =
                                Some((streams.video_id.clone(), player.codec_caps().clone()));
                        }
                    } else {
                        self.error_text = Some(self.strings.error_text(err.l10n_key()));
                    }
                }
                PlayerEvent::PositionChanged { .. }
                | PlayerEvent::DurationChanged(_)
                | PlayerEvent::BufferChanged(_) => {}
            }
        }

        if let Some((vid, caps)) = need_reextract_fallback {
            self.spawn_full_extract_for_fallback(vid, caps);
        }
    }

    fn record_quality_switch_verified(&mut self) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let after_pos = player.position();
        let before_pos = self.switch_before_pos.unwrap_or(0.0);
        let stats = player.stats();
        let label = player
            .current_quality()
            .map(|q| q.label(self.strings.quality_progressive_suffix))
            .unwrap_or_else(|| "?".to_string());
        self.switch_verified = true;
        self.logger.log(&format!(
            "quality_switch_verified before_pos={before_pos:.2} after_pos={after_pos:.2} drift={:+.2} quality=\"{label}\" mode={:?} native={}x{}",
            after_pos - before_pos,
            player.mode(),
            stats.native_width,
            stats.native_height
        ));
    }

    fn maybe_advance_reopen_cycle(&mut self, host: &mut PlayerHost) {
        let Some(total_cycles) = self.reopen_cycles else {
            return;
        };
        if self.reopen_close_pending_ticks > 0 {
            self.reopen_close_pending_ticks -= 1;
            if self.reopen_close_pending_ticks == 0 {
                let after_close = platform::query_memory_stats().unwrap_or_default();
                let ws_first = self.reopen_ws_samples.first().copied().unwrap_or(0.0);
                let ws_last = self.reopen_ws_samples.last().copied().unwrap_or(0.0);
                let ws_delta = ws_last - ws_first;
                let ws_warm_delta = if self.reopen_ws_samples.len() >= 4 {
                    ws_last - self.reopen_ws_samples[1]
                } else {
                    ws_delta
                };
                let commit_first = self.reopen_commit_samples.first().copied().unwrap_or(0.0);
                let commit_last = self.reopen_commit_samples.last().copied().unwrap_or(0.0);
                let commit_delta = commit_last - commit_first;
                let pass_10mib = ws_delta <= 10.0;

                let (e_cnt, s_cnt, b_cnt, x_cnt) = media::mse::live_mse_com_counts();
                self.logger.log(&format!(
                    "reopen_summary cycles={total_cycles} ws_first_mib={ws_first:.2} ws_last_mib={ws_last:.2} ws_delta_mib={ws_delta:+.2} ws_warm_delta_mib={ws_warm_delta:+.2} ws_after_close_mib={:.2} commit_first_mib={commit_first:.2} commit_last_mib={commit_last:.2} commit_delta_mib={commit_delta:+.2} commit_after_close_mib={:.2} peak_ws_mib={:.2} live_com={e_cnt}/{s_cnt}/{b_cnt}/{x_cnt} pass_10mib={pass_10mib}",
                    after_close.working_set_mib(),
                    after_close.commit_mib(),
                    after_close.peak_working_set_mib(),
                ));
                host.request_close();
            }
            return;
        }
        if self.reopen_done || self.reopen_current_cycle == 0 || self.extracted_streams.is_empty() {
            return;
        }
        let elapsed_since_start = self.reopen_cycle_started.elapsed().as_millis();
        let ready = self
            .reopen_cycle_first_frame
            .map(|t| t.elapsed().as_millis() >= REOPEN_CYCLE_HOLD_MS)
            .unwrap_or(false)
            || elapsed_since_start >= REOPEN_CYCLE_TIMEOUT_MS;
        if !ready {
            return;
        }

        let (mode, stats, quality_label) = self
            .player
            .as_ref()
            .map(|p| {
                (
                    p.mode(),
                    p.stats(),
                    p.current_quality()
                        .map(|q| q.label(self.strings.quality_progressive_suffix))
                        .unwrap_or_else(|| "?".to_string()),
                )
            })
            .unwrap_or((PlaybackMode::None, Default::default(), "?".to_string()));
        let mem = platform::query_memory_stats().unwrap_or_default();
        let vid = self
            .extracted_streams
            .get(self.active_video_idx)
            .map(|s| s.video_id.as_str())
            .unwrap_or("?");

        self.reopen_ws_samples.push(mem.working_set_mib());
        self.reopen_commit_samples.push(mem.commit_mib());
        self.logger.log(&format!(
            "reopen_cycle idx={}/{total_cycles} id={vid} quality=\"{quality_label}\" mode={mode:?} native={}x{} rendered={} t={:.2} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2}",
            self.reopen_current_cycle,
            stats.native_width,
            stats.native_height,
            stats.frames_rendered,
            stats.current_time,
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
            mem.commit_mib(),
        ));

        if self.reopen_current_cycle >= total_cycles {
            self.reopen_done = true;
            if let Some(player) = self.player.as_mut() {
                player.close();
            }
            host.clear_video_surface();
            self.surface_attached = false;
            // Ждём 2 тика (1 с) для асинхронного освобождения воркеров MF/DComp перед финальным замером.
            self.reopen_close_pending_ticks = 2;
            return;
        }

        self.reopen_current_cycle += 1;
        self.active_video_idx =
            (self.reopen_current_cycle as usize - 1) % self.extracted_streams.len();
        self.reopen_cycle_started = Instant::now();
        self.reopen_cycle_first_frame = None;
        self.open_current_video(host);
    }

    fn cycle_quality_manual(&mut self, host: &mut PlayerHost) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let opts = player.available_qualities();
        if opts.len() < 2 {
            return;
        }
        let cur_idx = player
            .current_quality()
            .and_then(|c| opts.iter().position(|o| o == c))
            .unwrap_or(0);
        let next = opts[(cur_idx + 1) % opts.len()].clone();
        let before_pos = player.position();
        self.switch_requested = true;
        self.switch_verified = false;
        self.switch_before_pos = Some(before_pos);
        self.open_generation += 1;
        host.clear_video_surface();
        self.surface_attached = false;
        self.logger.log(&format!(
            "manual_quality_switch before_pos={before_pos:.2} next=\"{}\"",
            next.label(self.strings.quality_progressive_suffix)
        ));
        if let Err(e) = player.set_quality(QualityChoice::Option(next)) {
            self.logger.log(&format!("manual_quality_switch_error={e}"));
        }
    }

    fn update_hud(&mut self, host: &mut PlayerHost, log_stats: bool) {
        let (state, mode, stats, buf, quality_label) = self
            .player
            .as_ref()
            .map(|p| {
                (
                    p.state(),
                    p.mode(),
                    p.stats(),
                    p.buffer_status(),
                    p.current_quality()
                        .map(|q| q.label(self.strings.quality_progressive_suffix))
                        .unwrap_or_else(|| "—".to_string()),
                )
            })
            .unwrap_or((
                PlayerState::Idle,
                PlaybackMode::None,
                Default::default(),
                BufferStatus::default(),
                "—".to_string(),
            ));

        let cpu = self.cpu_sampler.sample();
        if state == PlayerState::Playing && self.tick_count > 1 {
            self.cpu_samples.push(cpu.total_percent);
        }
        let mem = platform::query_memory_stats().unwrap_or_default();

        let (driver, fl) = self
            .render_info
            .as_ref()
            .map(|r| (r.driver, r.feature_level))
            .unwrap_or(("?", "?"));

        let res_str = if stats.native_width > 0 && stats.native_height > 0 {
            format!("{}x{}", stats.native_width, stats.native_height)
        } else {
            "—".to_string()
        };

        let header = format!(
            "media::Player ({mode:?}) · {quality_label} · {driver} · D3D {fl} · DXVA={} · {res_str}",
            if self.video_support { "on" } else { "off" }
        );

        let state_text = if let Some(err) = self.error_text {
            err
        } else {
            match state {
                PlayerState::Playing => self.strings.player_playing,
                PlayerState::Paused => self.strings.player_paused,
                PlayerState::Buffering => self.strings.player_buffering,
                PlayerState::Ended => self.strings.player_ended,
                PlayerState::Error => self.strings.player_error_generic,
                PlayerState::Idle | PlayerState::Loading => self.strings.player_loading,
            }
        };

        let pos = self
            .player
            .as_ref()
            .map(Player::position)
            .unwrap_or(stats.current_time);
        let dur = self
            .player
            .as_ref()
            .map(Player::duration)
            .unwrap_or(stats.duration);

        let status_line = format!(
            "{state_text}   {} / {}   {}: V {:.0}s / A {:.0}s",
            format_time_mmss(pos),
            format_time_mmss(dur),
            self.strings.stats_buf,
            buf.video_ahead_secs,
            buf.audio_ahead_secs,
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

        let progress = if dur.is_finite() && dur > 0.0 {
            (pos / dur) as f32
        } else {
            0.0
        };

        host.set_hud(PlayerHudState {
            header,
            status_line,
            stats_line,
            controls_hint: self.strings.player_controls_hint.to_string(),
            progress,
            has_video_surface: self.surface_attached && self.error_text.is_none(),
        });

        if log_stats {
            self.logger.log(&format!(
                "play_stats state={state:?} mode={mode:?} quality=\"{quality_label}\" t={pos:.2}/{dur:.2} native={}x{} rendered={} dropped={} drop_pct={:.2} fps={:.2} v_buf={:.1}s a_buf={:.1}s evicts={} cpu_total={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2}",
                stats.native_width,
                stats.native_height,
                stats.frames_rendered,
                stats.frames_dropped,
                stats.dropped_percent(),
                stats.fps,
                buf.video_ahead_secs,
                buf.audio_ahead_secs,
                buf.evict_count,
                cpu.total_percent,
                mem.working_set_mib(),
                mem.peak_working_set_mib(),
                mem.commit_mib(),
            ));
        }
    }
}

impl PlayerCallbacks for ComponentPlayController {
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

        let mut player = Player::new(
            host.d3d_device().clone(),
            self.rt.handle().clone(),
            self.http.clone(),
            wakeup,
        )?;
        player.set_video_size(info.width, info.height);
        let caps = player.codec_caps().clone();
        self.logger.log(&format!(
            "player_caps video={:?} opus_audio={}",
            caps.video, caps.opus_audio
        ));
        self.player = Some(player);
        self.spawn_initial_extract(caps);
        self.update_hud(host, false);
        Ok(())
    }

    fn on_media_wakeup(&mut self, host: &mut PlayerHost) {
        self.drain_bg(host);
        self.poll_player_events(host);
        self.update_hud(host, false);
    }

    fn on_tick(&mut self, host: &mut PlayerHost) {
        self.tick_count += 1;
        self.drain_bg(host);
        self.poll_player_events(host);

        if let Some(first_at) = self.first_frame_at {
            // Автоперемотка, если задан --seek-after-ms.
            if !self.auto_seek_done {
                if let Some((after_ms, target_sec)) = self.seek_after {
                    if first_at.elapsed().as_millis() >= after_ms as u128 {
                        self.auto_seek_done = true;
                        if let Some(player) = self.player.as_mut() {
                            match player.seek(target_sec) {
                                Ok(t) => self.logger.log(&format!("auto_seek target={t:.2}")),
                                Err(e) => self.logger.log(&format!("auto_seek_error={e}")),
                            }
                        }
                    }
                }
            }

            // Автопереключение качества, если задан --switch-quality-after-ms.
            if !self.switch_requested {
                if let Some((after_ms, req_q)) = self.switch_quality_after.clone() {
                    if first_at.elapsed().as_millis() >= after_ms as u128 {
                        self.switch_requested = true;
                        if let (Some(streams), Some(player)) = (
                            self.extracted_streams.get(self.active_video_idx).cloned(),
                            self.player.as_mut(),
                        ) {
                            let before_pos = player.position();
                            self.switch_before_pos = Some(before_pos);
                            let choice = req_q.to_choice(&streams, player.codec_caps());
                            self.open_generation += 1;
                            host.clear_video_surface();
                            self.surface_attached = false;
                            self.logger.log(&format!(
                                "auto_quality_switch before_pos={before_pos:.2} choice={choice:?}"
                            ));
                            if let Err(e) = player.set_quality(choice) {
                                self.logger.log(&format!("auto_quality_switch_error={e}"));
                            }
                        }
                    }
                }
            }
        }

        self.maybe_advance_reopen_cycle(host);

        let log_now = self.tick_count % 6 == 0 || self.tick_count == 4;
        self.update_hud(host, log_now);
    }

    fn on_key(&mut self, host: &mut PlayerHost, key: PlayerKey) {
        match key {
            PlayerKey::Space => {
                if let Some(player) = self.player.as_mut() {
                    if let Ok(paused) = player.toggle_play_pause() {
                        self.logger.log(&format!("key=Space paused={paused}"));
                    }
                }
            }
            PlayerKey::Left => {
                if let Some(player) = self.player.as_mut() {
                    if let Ok(t) = player.seek_relative(-SEEK_STEP_SECS) {
                        self.logger.log(&format!("key=Left seek_to={t:.2}"));
                    }
                }
            }
            PlayerKey::Right => {
                if let Some(player) = self.player.as_mut() {
                    if let Ok(t) = player.seek_relative(SEEK_STEP_SECS) {
                        self.logger.log(&format!("key=Right seek_to={t:.2}"));
                    }
                }
            }
            PlayerKey::Quality => {
                self.cycle_quality_manual(host);
            }
        }
        self.update_hud(host, false);
    }

    fn on_resize(&mut self, _host: &mut PlayerHost, width: u32, height: u32) {
        if let Some(player) = self.player.as_mut() {
            player.set_video_size(width, height);
        }
    }

    fn on_shutdown(&mut self) {
        let (mode, stats, buf, quality_label) = self
            .player
            .as_ref()
            .map(|p| {
                (
                    p.mode(),
                    p.stats(),
                    p.buffer_status(),
                    p.current_quality()
                        .map(|q| q.label(self.strings.quality_progressive_suffix))
                        .unwrap_or_else(|| "—".to_string()),
                )
            })
            .unwrap_or((
                PlaybackMode::None,
                Default::default(),
                BufferStatus::default(),
                "—".to_string(),
            ));
        let mem = platform::query_memory_stats().unwrap_or_default();
        let avg_cpu = if self.cpu_samples.is_empty() {
            0.0
        } else {
            self.cpu_samples.iter().sum::<f64>() / self.cpu_samples.len() as f64
        };
        let max_cpu = self.cpu_samples.iter().copied().fold(0.0f64, f64::max);

        self.logger.log(&format!(
            "play_summary mode={mode:?} quality=\"{quality_label}\" native={}x{} t={:.2}/{:.2} rendered={} dropped={} drop_pct={:.2} fps={:.2} first_frame_ms={:?} seeked={} evicts={} avg_cpu_total={:.1} max_cpu_total={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2} switch_verified={} surface_attached={} had_error={}",
            stats.native_width,
            stats.native_height,
            stats.current_time,
            if stats.duration.is_finite() { stats.duration } else { -1.0 },
            stats.frames_rendered,
            stats.frames_dropped,
            stats.dropped_percent(),
            stats.fps,
            self.first_frame_ms,
            self.seeked_count,
            buf.evict_count,
            avg_cpu,
            max_cpu,
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
            mem.commit_mib(),
            self.switch_verified,
            self.surface_attached,
            self.error_text.is_some(),
        ));

        if let Some(mut player) = self.player.take() {
            player.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_requested_quality_variants() {
        assert_eq!(
            RequestedQuality::parse("720p"),
            Some(RequestedQuality::Height(720))
        );
        assert_eq!(
            RequestedQuality::parse("360"),
            Some(RequestedQuality::Height(360))
        );
        assert_eq!(
            RequestedQuality::parse("progressive"),
            Some(RequestedQuality::Progressive)
        );
        assert_eq!(
            RequestedQuality::parse("itag18"),
            Some(RequestedQuality::Progressive)
        );
        assert_eq!(RequestedQuality::parse("bad"), None);
    }
}
