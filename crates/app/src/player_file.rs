//! Прототип плеера готового файла (`itag 18`) через `IMFMediaEngine` + DirectComposition (задача 0.4).

use std::sync::mpsc::Receiver;
use std::time::Instant;

use media::{format_time_mmss, MediaEnginePlayer, MediaEvent, PlayerStats};
use metro_ui::{
    run_player_window, PlayerCallbacks, PlayerHost, PlayerHudState, PlayerKey, PlayerWindowConfig,
    RenderInfo,
};
use platform::CpuUsageSampler;

use crate::l10n::{self, Lang, Strings};
use crate::SimpleLogger;

const SEEK_STEP_SECS: f64 = 10.0;

pub struct FilePlayerArgs {
    pub app_version: &'static str,
    pub source_url: String,
    pub width: i32,
    pub height: i32,
    pub force_warp: bool,
    pub max_feature_level_9_3: bool,
    pub exit_after_ms: Option<u32>,
    pub seek_after: Option<(u32, f64)>,
}

/// Убирает query и fragment из URL перед записью в лог (правило 6 — никаких подписей/токенов в логах).
pub fn sanitize_source_for_log(source: &str) -> String {
    if let Ok(mut u) = reqwest::Url::parse(source) {
        u.set_query(None);
        u.set_fragment(None);
        u.to_string()
    } else {
        // Локальный путь к файлу: убираем всё после `?` на всякий случай.
        source.split('?').next().unwrap_or(source).to_string()
    }
}

pub fn run_file_player(args: FilePlayerArgs, logger: SimpleLogger) -> Result<(), String> {
    let s = l10n::strings(Lang::Ru);
    logger.log(&format!(
        "player_mode=file source={}",
        sanitize_source_for_log(&args.source_url)
    ));

    let window_cfg = PlayerWindowConfig {
        title: format!(
            "{} {} — {}",
            s.app_title, args.app_version, s.player_title_file
        ),
        width: args.width,
        height: args.height,
        force_warp: args.force_warp,
        max_feature_level_9_3: args.max_feature_level_9_3,
        exit_after_ms: args.exit_after_ms,
    };

    let controller = FilePlayerController {
        strings: s,
        source_url: args.source_url,
        logger,
        player: None,
        events: None,
        render_info: None,
        video_support: false,
        video_surface_attached: false,
        user_paused: false,
        playback_started: false,
        error_message: None,
        started_at: Instant::now(),
        first_frame_ms: None,
        cpu_sampler: CpuUsageSampler::new(),
        cpu_samples: Vec::new(),
        tick_count: 0,
        last_stats: PlayerStats::default(),
        seek_after: args.seek_after,
        auto_seek_done: false,
        seeked_count: 0,
    };

    run_player_window(window_cfg, controller)
}

struct FilePlayerController {
    strings: &'static Strings,
    source_url: String,
    logger: SimpleLogger,
    player: Option<MediaEnginePlayer>,
    events: Option<Receiver<MediaEvent>>,
    render_info: Option<RenderInfo>,
    video_support: bool,
    video_surface_attached: bool,
    user_paused: bool,
    playback_started: bool,
    error_message: Option<&'static str>,
    started_at: Instant,
    first_frame_ms: Option<u128>,
    cpu_sampler: CpuUsageSampler,
    cpu_samples: Vec<f64>,
    tick_count: u64,
    last_stats: PlayerStats,
    seek_after: Option<(u32, f64)>,
    auto_seek_done: bool,
    seeked_count: u32,
}

impl FilePlayerController {
    fn try_attach_video_surface(&mut self, host: &mut PlayerHost) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let (w, h) = host.client_size();
        if let Err(e) = player.update_video_rect(w, h) {
            self.logger.log(&format!("update_video_rect_warn={e}"));
        }
        match player.video_swapchain_handle() {
            Ok(handle) => {
                if let Err(e) = host.attach_video_handle(handle) {
                    self.logger.log(&format!("attach_video_handle_error={e}"));
                } else {
                    if !self.video_surface_attached {
                        self.logger.log("video_surface=attached");
                    }
                    self.video_surface_attached = true;
                }
            }
            Err(e) => {
                self.logger
                    .log(&format!("video_swapchain_handle_pending={e}"));
            }
        }
    }

    fn update_hud(&mut self, host: &mut PlayerHost, log_stats: bool) {
        let stats = self
            .player
            .as_ref()
            .map(MediaEnginePlayer::query_stats)
            .unwrap_or_default();
        self.last_stats = stats;

        let cpu = self.cpu_sampler.sample();
        if self.playback_started && !stats.paused && self.tick_count > 1 {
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
            "{} · {} · Direct3D {} · DXVA-flag={} · {}",
            self.strings.player_title_file,
            driver,
            fl,
            if self.video_support { "on" } else { "off" },
            res_str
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

        let time_text = format!(
            "{} / {}",
            format_time_mmss(stats.current_time),
            format_time_mmss(stats.duration)
        );
        let status_line = format!("{state_text}   {time_text}");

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
                "player_stats t={:.2}/{:.2} paused={} rendered={} dropped={} drop_pct={:.2} corrupted={} fps={:.2} bytes={} cpu_total={:.1} cpu_1c={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2}",
                stats.current_time,
                if stats.duration.is_finite() { stats.duration } else { -1.0 },
                stats.paused,
                stats.frames_rendered,
                stats.frames_dropped,
                stats.dropped_percent(),
                stats.frames_corrupted,
                stats.fps,
                stats.bytes_downloaded,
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

impl PlayerCallbacks for FilePlayerController {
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
        let (player, rx) = MediaEnginePlayer::new(host.d3d_device(), wakeup)?;
        player.update_video_rect(info.width, info.height)?;
        player.set_source(&self.source_url)?;
        self.player = Some(player);
        self.events = Some(rx);
        self.update_hud(host, false);
        Ok(())
    }

    fn on_media_wakeup(&mut self, host: &mut PlayerHost) {
        let mut drained = Vec::new();
        if let Some(rx) = self.events.as_ref() {
            while let Ok(ev) = rx.try_recv() {
                drained.push(ev);
            }
        }

        let mut need_attach = false;
        let mut need_play = false;
        let mut refresh_hud = false;

        for ev in drained {
            match ev {
                MediaEvent::LoadStart => {
                    self.logger.log("media_event=LoadStart");
                }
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
                    refresh_hud = true;
                }
                MediaEvent::CanPlay | MediaEvent::CanPlayThrough => {
                    self.logger.log(&format!("media_event={ev:?}"));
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
                    self.logger.log("media_event=Pause");
                    refresh_hud = true;
                }
                MediaEvent::Seeked => {
                    self.seeked_count += 1;
                    self.logger
                        .log(&format!("media_event=Seeked count={}", self.seeked_count));
                    refresh_hud = true;
                }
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
                MediaEvent::Waiting | MediaEvent::Stalled | MediaEvent::Seeking => {
                    self.logger.log(&format!("media_event={ev:?}"));
                }
                MediaEvent::TimeUpdate
                | MediaEvent::DurationChange
                | MediaEvent::Play
                | MediaEvent::Other(_) => {}
            }
        }

        if need_attach {
            self.try_attach_video_surface(host);
        }
        if need_play {
            if let Some(player) = self.player.as_ref() {
                if let Err(e) = player.play() {
                    self.logger.log(&format!("play_error={e}"));
                }
            }
        }
        if refresh_hud {
            self.update_hud(host, false);
        }
    }

    fn on_tick(&mut self, host: &mut PlayerHost) {
        self.tick_count += 1;

        if !self.video_surface_attached && self.playback_started {
            self.try_attach_video_surface(host);
        }

        if !self.auto_seek_done {
            if let Some((after_ms, target_sec)) = self.seek_after {
                if self.started_at.elapsed().as_millis() >= after_ms as u128
                    && self.playback_started
                {
                    self.auto_seek_done = true;
                    if let Some(player) = self.player.as_ref() {
                        match player.seek_to(target_sec) {
                            Ok(()) => self
                                .logger
                                .log(&format!("auto_seek target={target_sec:.2}")),
                            Err(e) => self.logger.log(&format!("auto_seek_error={e}")),
                        }
                    }
                }
            }
        }

        let log_now = self.tick_count % 4 == 0;
        self.update_hud(host, log_now);
    }

    fn on_key(&mut self, host: &mut PlayerHost, key: PlayerKey) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        match key {
            PlayerKey::Space => match player.toggle_play_pause() {
                Ok(now_paused) => {
                    self.user_paused = now_paused;
                    self.logger.log(&format!("key=Space paused={now_paused}"));
                }
                Err(e) => self.logger.log(&format!("toggle_pause_error={e}")),
            },
            PlayerKey::Left => match player.seek_relative(-SEEK_STEP_SECS) {
                Ok(target) => self.logger.log(&format!("key=Left seek_to={target:.2}")),
                Err(e) => self.logger.log(&format!("seek_left_error={e}")),
            },
            PlayerKey::Right => match player.seek_relative(SEEK_STEP_SECS) {
                Ok(target) => self.logger.log(&format!("key=Right seek_to={target:.2}")),
                Err(e) => self.logger.log(&format!("seek_right_error={e}")),
            },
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
            .map(MediaEnginePlayer::query_stats)
            .unwrap_or(self.last_stats);
        let mem = platform::query_memory_stats().unwrap_or_default();
        let avg_cpu = if self.cpu_samples.is_empty() {
            0.0
        } else {
            self.cpu_samples.iter().sum::<f64>() / self.cpu_samples.len() as f64
        };
        let max_cpu = self.cpu_samples.iter().copied().fold(0.0f64, f64::max);

        self.logger.log(&format!(
            "player_summary native={}x{} t={:.2}/{:.2} rendered={} dropped={} drop_pct={:.2} corrupted={} fps={:.2} first_frame_ms={:?} seeked={} avg_cpu_total={:.1} max_cpu_total={:.1} ws_mib={:.2} peak_ws_mib={:.2} commit_mib={:.2} surface_attached={} had_error={}",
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
        self.events = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_url_query_params_before_logging() {
        let s = sanitize_source_for_log(
            "https://rr1---sn.googlevideo.com/videoplayback?expire=12345&sig=secret&n=abc",
        );
        assert_eq!(s, "https://rr1---sn.googlevideo.com/videoplayback");
    }
}
