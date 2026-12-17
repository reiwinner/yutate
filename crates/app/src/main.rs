#![windows_subsystem = "windows"]

mod account;
mod app_update;
mod cli_tools;
mod hub_demo;
mod l10n;
mod net_probe;
mod pages;
mod player_component;
mod player_dash;
mod player_file;
mod services;
mod shell_pages;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc;

use metro_ui::{
    run_hello_window, run_hub_window, run_shell, AccentColor, HelloWindowConfig, HubOverlayLabels,
    HubWindowConfig, MemorySnapshot, Page, ShellConfig, ThemeMode, UiWakeHandle,
};
use pages::{HomePage, LiveSelftest};
use player_component::{PlayIdArgs, RequestedQuality};
use player_dash::DashPlayerArgs;
use player_file::FilePlayerArgs;
use shell_pages::{HomeStubOptions, HomeStubPage};

const APP_VERSION: &str = env!("YUTATE_VERSION");
const DEFAULT_WIDTH: i32 = 1366;
const DEFAULT_HEIGHT: i32 = 768;
const DEFAULT_EXTRAS_SELFTEST_VIDEO: &str = "b-MVZQAdhwE";

#[derive(Debug, Default, PartialEq)]
struct CliArgs {
    warp: bool,
    max_feature_level_9_3: bool,
    probe_net: bool,
    probe_codecs: bool,
    play_id: Option<String>,
    play_quality: Option<RequestedQuality>,
    switch_quality_after: Option<(u32, RequestedQuality)>,
    force_mse_fallback: bool,
    reopen_cycles: Option<u32>,
    ytdlp: Option<String>,
    qjs: Option<String>,
    play_url: Option<String>,
    play_url_file: Option<PathBuf>,
    play_dash_json: Option<PathBuf>,
    seek_after: Option<(u32, f64)>,
    probe_innertube: bool,
    hello: bool,
    legacy_hub: bool,
    bench_scroll: bool,
    shell_selftest: bool,
    shell_selftest_demo: bool,
    video_selftest: bool,
    video_selftest_cycles: Option<u32>,
    extras_selftest: Option<String>,
    cookies_selftest: bool,
    update_selftest: bool,
    after_update: bool,
    open_login: bool,
    open_cookies_login: bool,
    open_subscriptions: bool,
    open_settings: bool,
    /// `--subs-selftest`: подписки без входа (канал → «Подписаться» → главная → лента).
    subs_selftest: bool,
    /// `--open-video=<id>`: сразу страница видео (проверка плеера и HUD).
    open_video: Option<String>,
    /// `--open-channel-about=<id>`: сразу вкладка «О канале» (проверка).
    open_channel_about: Option<String>,
    /// `--audio-only`: с `--open-video` — сразу «только звук».
    audio_only: bool,
    /// `--captions=<язык>`: включить субтитры на этот запуск (проверка; в настройки не пишется).
    captions_lang: Option<String>,
    /// `--comments-selftest[=<id>]`: страница комментариев с автопроверкой (4.3).
    comments_selftest: Option<String>,
    log_file: Option<PathBuf>,
    exit_after_ms: Option<u32>,
}

fn parse_switch_quality_after(raw: &str) -> Option<(u32, RequestedQuality)> {
    let (ms_s, q_s) = raw.split_once(':')?;
    let ms = ms_s.parse::<u32>().ok()?;
    let q = RequestedQuality::parse(q_s)?;
    Some((ms, q))
}

fn parse_seek_after(raw: &str) -> Option<(u32, f64)> {
    let (ms_s, sec_s) = raw.split_once(':')?;
    let ms = ms_s.parse::<u32>().ok()?;
    let sec = sec_s.parse::<f64>().ok()?;
    if sec.is_finite() && sec >= 0.0 {
        Some((ms, sec))
    } else {
        None
    }
}

impl CliArgs {
    fn parse<I, S>(iter: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut args = Self::default();
        let mut it = iter.into_iter();
        while let Some(raw) = it.next() {
            let arg = raw.as_ref();
            match arg {
                "--warp" => args.warp = true,
                "--max-feature-level=9_3" => args.max_feature_level_9_3 = true,
                "--probe-net" => args.probe_net = true,
                "--probe-codecs" => args.probe_codecs = true,
                "--probe-innertube" => args.probe_innertube = true,
                "--play" => {
                    if let Some(id) = it.next() {
                        args.play_id = Some(id.as_ref().to_string());
                    }
                }
                "--play-quality" => {
                    if let Some(q) = it.next() {
                        args.play_quality = RequestedQuality::parse(q.as_ref());
                    }
                }
                "--switch-quality-after-ms" => {
                    if let Some(v) = it.next() {
                        args.switch_quality_after = parse_switch_quality_after(v.as_ref());
                    }
                }
                "--force-mse-fallback" => args.force_mse_fallback = true,
                "--reopen-cycles" => {
                    if let Some(n) = it.next() {
                        args.reopen_cycles = n.as_ref().parse::<u32>().ok().filter(|&v| v > 0);
                    }
                }
                "--ytdlp" => {
                    if let Some(p) = it.next() {
                        args.ytdlp = Some(p.as_ref().to_string());
                    }
                }
                "--qjs" => {
                    if let Some(p) = it.next() {
                        args.qjs = Some(p.as_ref().to_string());
                    }
                }
                "--play-url" => {
                    if let Some(u) = it.next() {
                        args.play_url = Some(u.as_ref().to_string());
                    }
                }
                "--play-url-file" => {
                    if let Some(p) = it.next() {
                        args.play_url_file = Some(PathBuf::from(p.as_ref()));
                    }
                }
                "--play-dash-json" => {
                    if let Some(p) = it.next() {
                        args.play_dash_json = Some(PathBuf::from(p.as_ref()));
                    }
                }
                "--seek-after-ms" => {
                    if let Some(v) = it.next() {
                        args.seek_after = parse_seek_after(v.as_ref());
                    }
                }
                "--hello" => args.hello = true,
                "--legacy-hub" => args.legacy_hub = true,
                "--bench-scroll" => args.bench_scroll = true,
                "--shell-selftest" => args.shell_selftest = true,
                "--shell-selftest-demo" => args.shell_selftest_demo = true,
                "--video-selftest" => args.video_selftest = true,
                "--video-selftest-cycles" => {
                    if let Some(n) = it.next() {
                        args.video_selftest_cycles = n.as_ref().parse::<u32>().ok();
                    }
                }
                "--extras-selftest" => {
                    args.extras_selftest = Some(DEFAULT_EXTRAS_SELFTEST_VIDEO.to_string());
                }
                "--cookies-selftest" => args.cookies_selftest = true,
                "--update-selftest" => args.update_selftest = true,
                "--after-update" => args.after_update = true,
                "--open-login" => args.open_login = true,
                "--open-cookies-login" => args.open_cookies_login = true,
                "--open-subscriptions" => args.open_subscriptions = true,
                "--open-settings" => args.open_settings = true,
                "--subs-selftest" => args.subs_selftest = true,
                "--audio-only" => args.audio_only = true,
                "--comments-selftest" => args.comments_selftest = Some("dQw4w9WgXcQ".to_string()),
                "--log-file" => {
                    if let Some(p) = it.next() {
                        args.log_file = Some(PathBuf::from(p.as_ref()));
                    }
                }
                "--exit-after-ms" => {
                    if let Some(v) = it.next() {
                        args.exit_after_ms = v.as_ref().parse::<u32>().ok();
                    }
                }
                _ => {
                    if let Some(p) = arg.strip_prefix("--log-file=") {
                        args.log_file = Some(PathBuf::from(p));
                    } else if let Some(v) = arg.strip_prefix("--exit-after-ms=") {
                        args.exit_after_ms = v.parse::<u32>().ok();
                    } else if let Some(u) = arg.strip_prefix("--play-url=") {
                        args.play_url = Some(u.to_string());
                    } else if let Some(p) = arg.strip_prefix("--play-url-file=") {
                        args.play_url_file = Some(PathBuf::from(p));
                    } else if let Some(p) = arg.strip_prefix("--play-dash-json=") {
                        args.play_dash_json = Some(PathBuf::from(p));
                    } else if let Some(v) = arg.strip_prefix("--seek-after-ms=") {
                        args.seek_after = parse_seek_after(v);
                    } else if let Some(id) = arg.strip_prefix("--play=") {
                        args.play_id = Some(id.to_string());
                    } else if let Some(q) = arg.strip_prefix("--play-quality=") {
                        args.play_quality = RequestedQuality::parse(q);
                    } else if let Some(v) = arg.strip_prefix("--switch-quality-after-ms=") {
                        args.switch_quality_after = parse_switch_quality_after(v);
                    } else if let Some(n) = arg.strip_prefix("--reopen-cycles=") {
                        args.reopen_cycles = n.parse::<u32>().ok().filter(|&v| v > 0);
                    } else if let Some(p) = arg.strip_prefix("--ytdlp=") {
                        args.ytdlp = Some(p.to_string());
                    } else if let Some(p) = arg.strip_prefix("--qjs=") {
                        args.qjs = Some(p.to_string());
                    } else if let Some(n) = arg.strip_prefix("--video-selftest-cycles=") {
                        args.video_selftest_cycles = n.parse::<u32>().ok();
                    } else if let Some(id) = arg.strip_prefix("--open-channel-about=") {
                        args.open_channel_about = Some(id.trim().to_string());
                    } else if let Some(lang) = arg.strip_prefix("--captions=") {
                        args.captions_lang = Some(lang.trim().to_string());
                    } else if let Some(vid) = arg.strip_prefix("--open-video=") {
                        args.open_video = Some(vid.trim().to_string());
                    } else if let Some(vid) = arg.strip_prefix("--comments-selftest=") {
                        args.comments_selftest = Some(vid.trim().to_string());
                    } else if let Some(vid) = arg.strip_prefix("--extras-selftest=") {
                        let trimmed = vid.trim();
                        args.extras_selftest = Some(if trimmed.is_empty() {
                            DEFAULT_EXTRAS_SELFTEST_VIDEO.to_string()
                        } else {
                            trimmed.to_string()
                        });
                    }
                }
            }
        }
        args
    }
}

pub(crate) struct SimpleLogger {
    path: Option<PathBuf>,
}

impl SimpleLogger {
    fn new(explicit_path: Option<PathBuf>) -> Self {
        let path = explicit_path.or_else(default_log_path);
        if let Some(p) = &path {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(p, "");
        }
        Self { path }
    }

    pub(crate) fn log(&self, line: &str) {
        if let Some(p) = &self.path {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

fn default_log_path() -> Option<PathBuf> {
    Some(platform::paths::logs_dir().join("probe.log"))
}

fn resolve_play_url(cli: &CliArgs) -> Result<Option<String>, String> {
    if let Some(url) = &cli.play_url {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }
    if let Some(path) = &cli.play_url_file {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read --play-url-file {}: {e}", path.display()))?;
        let trimmed = raw.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            return Err(format!("--play-url-file {} is empty", path.display()));
        }
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

fn query_memory_snapshot() -> Option<MemorySnapshot> {
    let mem = platform::query_memory_stats()?;
    Some(MemorySnapshot {
        working_set_mib: mem.working_set_mib(),
        peak_working_set_mib: mem.peak_working_set_mib(),
        commit_mib: mem.commit_mib(),
    })
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli_tools::try_run(&raw_args, APP_VERSION) {
        std::process::exit(code);
    }
    let cli = CliArgs::parse(raw_args);
    let _rotating_log = platform::logging::init(cli.log_file.clone());
    platform::crash::install_crash_handlers();
    let logger = SimpleLogger::new(cli.log_file.clone());

    if cli.probe_net {
        let _ = platform::attach_parent_console();
        let mut emit = |line: &str| {
            logger.log(line);
            println!("{line}");
        };
        emit(&format!("yutate version={APP_VERSION}"));
        emit(&format!(
            "flags mode=probe_net warp={} max_feature_level_9_3={} exit_after_ms={:?}",
            cli.warp, cli.max_feature_level_9_3, cli.exit_after_ms
        ));
        if let Err(e) = net_probe::run_probe_net(APP_VERSION, &mut emit) {
            emit(&format!("error={e}"));
            std::process::exit(1);
        }
        return;
    }

    if cli.probe_codecs {
        let _ = platform::attach_parent_console();
        let mut emit = |line: &str| {
            logger.log(line);
            println!("{line}");
        };
        emit(&format!("yutate version={APP_VERSION}"));
        emit("flags mode=probe_codecs");
        if let Err(e) = player_dash::run_probe_codecs(&mut emit) {
            emit(&format!("error={e}"));
            std::process::exit(1);
        }
        return;
    }

    if cli.probe_innertube {
        let _ = platform::attach_parent_console();
        let mut emit = |line: &str| {
            logger.log(line);
            println!("{line}");
        };
        emit(&format!("yutate version={APP_VERSION}"));
        emit("flags mode=probe_innertube");
        if let Some(mem) = platform::query_memory_stats() {
            emit(&format!(
                "memory_before working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                mem.working_set_mib(),
                mem.peak_working_set_mib(),
                mem.commit_mib()
            ));
        }
        match yt_core::run_probe_innertube(APP_VERSION, &mut emit) {
            Ok(summary) => {
                if let Some(mem) = platform::query_memory_stats() {
                    emit(&format!(
                        "memory_after working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                        mem.working_set_mib(),
                        mem.peak_working_set_mib(),
                        mem.commit_mib()
                    ));
                }
                if summary.passed == 0 {
                    std::process::exit(1);
                }
            }
            Err(e) => {
                emit(&format!("error={e}"));
                std::process::exit(1);
            }
        }
        return;
    }

    logger.log(&format!("yutate version={APP_VERSION}"));
    logger.log(&format!(
        "flags warp={} max_feature_level_9_3={} probe_net={} play_file={} play_dash={} hello={} bench_scroll={} exit_after_ms={:?}",
        cli.warp,
        cli.max_feature_level_9_3,
        cli.probe_net,
        cli.play_url.is_some() || cli.play_url_file.is_some(),
        cli.play_dash_json.is_some(),
        cli.hello,
        cli.bench_scroll,
        cli.exit_after_ms
    ));

    match platform::enable_per_monitor_dpi() {
        Ok(()) => logger.log("dpi_awareness=per_monitor"),
        Err(e) => logger.log(&format!("dpi_awareness_error={e}")),
    }

    if let Some(play_spec) = cli.play_id.clone() {
        let video_ids: Vec<String> = play_spec
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let res = player_component::run_play_id(
            PlayIdArgs {
                app_version: APP_VERSION,
                video_ids,
                ytdlp: cli.ytdlp.clone(),
                qjs: cli.qjs.clone(),
                initial_quality: cli
                    .play_quality
                    .clone()
                    .unwrap_or(RequestedQuality::Height(720)),
                switch_quality_after: cli.switch_quality_after.clone(),
                force_mse_fallback: cli.force_mse_fallback,
                reopen_cycles: cli.reopen_cycles,
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                force_warp: cli.warp,
                max_feature_level_9_3: cli.max_feature_level_9_3,
                exit_after_ms: cli.exit_after_ms,
                seek_after: cli.seek_after,
            },
            logger,
        );
        if let Err(e) = res {
            let err_logger = SimpleLogger {
                path: cli.log_file.or_else(default_log_path),
            };
            err_logger.log(&format!("error={e}"));
            std::process::exit(1);
        }
        return;
    }

    if let Some(json_path) = cli.play_dash_json.clone() {
        let res = player_dash::run_dash_player(
            DashPlayerArgs {
                app_version: APP_VERSION,
                json_path,
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                force_warp: cli.warp,
                max_feature_level_9_3: cli.max_feature_level_9_3,
                exit_after_ms: cli.exit_after_ms,
                seek_after: cli.seek_after,
            },
            logger,
        );
        if let Err(e) = res {
            let err_logger = SimpleLogger {
                path: cli.log_file.or_else(default_log_path),
            };
            err_logger.log(&format!("error={e}"));
            std::process::exit(1);
        }
        return;
    }

    match resolve_play_url(&cli) {
        Ok(Some(source_url)) => {
            let res = player_file::run_file_player(
                FilePlayerArgs {
                    app_version: APP_VERSION,
                    source_url,
                    width: DEFAULT_WIDTH,
                    height: DEFAULT_HEIGHT,
                    force_warp: cli.warp,
                    max_feature_level_9_3: cli.max_feature_level_9_3,
                    exit_after_ms: cli.exit_after_ms,
                    seek_after: cli.seek_after,
                },
                logger,
            );
            if let Err(e) = res {
                let err_logger = SimpleLogger {
                    path: cli.log_file.or_else(default_log_path),
                };
                err_logger.log(&format!("error={e}"));
                std::process::exit(1);
            }
            return;
        }
        Ok(None) => {}
        Err(e) => {
            logger.log(&format!("error={e}"));
            std::process::exit(1);
        }
    }

    let s = l10n::strings(l10n::Lang::Ru);

    if cli.hello {
        let config = HelloWindowConfig {
            title: format!("{} {}", s.app_title, APP_VERSION),
            heading: s.hello_heading.to_string(),
            subtitle_prefix: format!("{} {}", s.version_label, APP_VERSION),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            force_warp: cli.warp,
            max_feature_level_9_3: cli.max_feature_level_9_3,
            exit_after_ms: cli.exit_after_ms,
        };

        let result = run_hello_window(config, |info| {
            logger.log(&format!(
                "renderer driver={} feature_level={} client={}x{}",
                info.driver, info.feature_level, info.width, info.height
            ));
            if let Some(mem) = platform::query_memory_stats() {
                logger.log(&format!(
                    "memory working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2} working_set_bytes={}",
                    mem.working_set_mib(),
                    mem.peak_working_set_mib(),
                    mem.commit_mib(),
                    mem.working_set_bytes
                ));
            }
            logger.log("status=first_frame_rendered");
        });

        match result {
            Ok(()) => logger.log("status=exited_cleanly"),
            Err(e) => {
                logger.log(&format!("error={e}"));
                std::process::exit(1);
            }
        }
        return;
    }

    if cli.legacy_hub {
        // Прототип Фазы 0.8 (60 плиток, 3 секции) — оставлен для прямого сравнения замеров в ВМ.
        let (decoded_tx, decoded_rx) = mpsc::sync_channel(hub_demo::UI_DECODED_QUEUE_CAP);
        let (wake_tx, wake_rx) = mpsc::channel::<UiWakeHandle>();
        let loader = hub_demo::ThumbnailLoader::start(APP_VERSION.to_string(), wake_rx, decoded_tx);

        let sections = hub_demo::build_demo_sections(s);
        let config = HubWindowConfig {
            title: format!("{} {}", s.app_title, APP_VERSION),
            heading: s.hub_heading.to_string(),
            subtitle_prefix: format!("{} {}", s.version_label, APP_VERSION),
            sections,
            overlay_labels: HubOverlayLabels {
                fps_label: s.overlay_fps.to_string(),
                ram_label: s.overlay_ram.to_string(),
                peak_label: s.overlay_peak.to_string(),
                tiles_label: s.overlay_tiles.to_string(),
                hint_text: s.hub_input_hint.to_string(),
                bench_tag: s.hub_bench_tag.to_string(),
            },
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            force_warp: cli.warp,
            max_feature_level_9_3: cli.max_feature_level_9_3,
            exit_after_ms: cli.exit_after_ms,
            bench_scroll: cli.bench_scroll,
            tile_rx: decoded_rx,
            on_wake_ready: Some(Box::new(move |wake_handle| {
                let _ = wake_tx.send(wake_handle);
            })),
            query_memory: query_memory_snapshot,
        };

        let result = run_hub_window(config, |first| {
            logger.log(&format!(
                "renderer driver={} feature_level={} alpha_ignore={} dcomp_rate_hz={:.2} client={}x{}",
                first.driver,
                first.feature_level,
                first.alpha_ignore,
                first.dcomp_rate_hz,
                first.width,
                first.height
            ));
            if let Some(m) = first.mem_first_frame {
                logger.log(&format!(
                    "memory_first_frame working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                    m.working_set_mib, m.peak_working_set_mib, m.commit_mib
                ));
            }
            logger.log("status=first_frame_rendered");
        });

        loader.join();

        match result {
            Ok(metrics) => {
                logger.log(&format!(
                    "hub_tiles loaded={}/{} thumbs_load_ms={:?}",
                    metrics.tiles_loaded, metrics.tiles_total, metrics.thumbs_load_ms
                ));
                if let Some(m) = metrics.mem_after_thumbs {
                    logger.log(&format!(
                        "memory_after_thumbs working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                        m.working_set_mib, m.peak_working_set_mib, m.commit_mib
                    ));
                }
                if let Some(m) = metrics.mem_end {
                    logger.log(&format!(
                        "memory_end working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                        m.working_set_mib, m.peak_working_set_mib, m.commit_mib
                    ));
                }
                logger.log(&format!(
                    "hub_perf total_frames={} scroll_frames={} scroll_sec={:.2} scroll_avg_fps={:.2} scroll_min_fps_1s={:.2} scroll_max_fps_1s={:.2} avg_frame_ms={:.2} p95_frame_ms={:.2} avg_draw_ms={:.2} avg_present_ms={:.2}",
                    metrics.total_frames,
                    metrics.scroll_frames,
                    metrics.scroll_duration_sec,
                    metrics.scroll_avg_fps,
                    metrics.scroll_min_fps_1s,
                    metrics.scroll_max_fps_1s,
                    metrics.avg_frame_ms,
                    metrics.p95_frame_ms,
                    metrics.avg_draw_ms,
                    metrics.avg_present_ms
                ));
                logger.log("status=exited_cleanly");
            }
            Err(e) => {
                logger.log(&format!("error={e}"));
                std::process::exit(1);
            }
        }
        return;
    }

    // Заранее читаем `oauth.json`, DPAPI-токены, cookies и `settings.json` до входа в цикл окна, чтобы UI-поток не трогал диск.
    // Переносной режим (D-026): данные старых версий из %LOCALAPPDATA%\Yutate — в `data` рядом с exe.
    let migrated = platform::paths::migrate_legacy_data();
    if migrated > 0 {
        platform::logging::info(&format!(
            "data: migrated {migrated} files from %LOCALAPPDATA%"
        ));
    }
    if !platform::paths::data_dir_is_portable() {
        platform::logging::warn(&format!(
            "data: program folder is read-only, using {}",
            platform::paths::data_dir().display()
        ));
    }
    let _ = account::session();
    let _ = account::cookie_jar();
    // После самообновления удаляем `*.old` в фоне.
    app_update::cleanup_in_background();

    if let Some(lang) = &cli.captions_lang {
        services::settings().captions_lang = lang.clone();
    }

    // Основной режим (Фаза 1, 1.B3/1.B4): однооконная оболочка Modern UI + реальные страницы YouTube.
    // Демо-страницы 1.B1 (`HomeStubPage`, `DemoDetailPage`, `DemoErrorPage`, 200 тестовых плиток)
    // доступны только за `--shell-selftest-demo` или `--bench-scroll`.
    services::set_extractor_overrides(cli.ytdlp.clone(), cli.qjs.clone());
    let shell_config = ShellConfig {
        app_version: APP_VERSION.to_string(),
        lang: l10n::Lang::Ru,
        theme_mode: ThemeMode::Dark,
        accent: AccentColor::MetroBlue,
        force_warp: cli.warp,
        max_feature_level_9_3: cli.max_feature_level_9_3,
        reduced_motion: None,
        exit_after_ms: cli.exit_after_ms,
        query_memory: query_memory_snapshot,
        open_settings: Some(|s| Box::new(pages::SettingsPage::new(s))),
    };
    let initial_page: Box<dyn Page> = if let Some(id) = cli.open_channel_about.clone() {
        Box::new(pages::ChannelPage::new(s, id, String::new(), None).with_open_about())
    } else if let Some(vid) = cli.open_video.clone() {
        let card = yt_core::VideoCard {
            id: vid,
            ..Default::default()
        };
        let page = pages::VideoPage::new(s, card, None);
        Box::new(if cli.audio_only {
            page.with_audio_only()
        } else {
            page
        })
    } else if let Some(vid) = cli.comments_selftest.clone() {
        Box::new(pages::CommentsPage::new(s, vid, String::new()).with_selftest())
    } else if cli.shell_selftest_demo || cli.bench_scroll {
        Box::new(HomeStubPage::new(
            s,
            HomeStubOptions {
                bench_scroll: cli.bench_scroll,
                shell_selftest: cli.shell_selftest_demo,
            },
        ))
    } else {
        let selftest = if let Some(video_id) = cli.extras_selftest.clone() {
            Some(LiveSelftest::new_extras_flow(video_id))
        } else if cli.cookies_selftest {
            Some(LiveSelftest::new_cookies_flow())
        } else if cli.update_selftest {
            Some(LiveSelftest::new_update_flow())
        } else if cli.video_selftest {
            Some(LiveSelftest::new_video_flow(
                cli.video_selftest_cycles.unwrap_or(10),
            ))
        } else if cli.shell_selftest {
            Some(LiveSelftest::new())
        } else {
            None
        };
        let mut home = HomePage::new(s, selftest);
        if cli.after_update {
            home = home.with_after_update();
        }
        if cli.open_login {
            home = home.with_open_login();
        }
        if cli.open_cookies_login {
            home = home.with_open_cookies_login();
        }
        if cli.open_subscriptions {
            home = home.with_open_subscriptions();
        }
        if cli.open_settings {
            home = home.with_open_settings();
        }
        if cli.subs_selftest {
            home = home.with_subs_selftest();
        }
        Box::new(home)
    };

    let result = run_shell(shell_config, initial_page, |first| {
        platform::logging::info(&format!(
            "renderer adapter=\"{}\" driver={} feature_level={} video_support={} dpi={} client={}x{}",
            first.gpu.adapter_name,
            first.gpu.driver,
            first.gpu.feature_level,
            first.gpu.video_support,
            first.gpu.dpi,
            first.width,
            first.height
        ));
        if let Some(m) = first.mem_first_frame {
            platform::logging::info(&format!(
                "memory_first_frame working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                m.working_set_mib, m.peak_working_set_mib, m.commit_mib
            ));
        }
        platform::logging::info("status=first_frame_rendered");
    });

    match result {
        Ok(metrics) => {
            if let Some(m) = metrics.mem_end {
                platform::logging::info(&format!(
                    "memory_end working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2}",
                    m.working_set_mib, m.peak_working_set_mib, m.commit_mib
                ));
            }
            platform::logging::info(&format!(
                "image_cache entries={} mem_mib={:.2} hits={} misses={} disk_hits={} net_fetches={} decode_failures={}",
                metrics.image_stats.memory_entries,
                metrics.image_stats.memory_bytes as f64 / (1024.0 * 1024.0),
                metrics.image_stats.memory_hits,
                metrics.image_stats.memory_misses,
                metrics.image_stats.disk_hits,
                metrics.image_stats.network_fetches,
                metrics.image_stats.decode_failures
            ));
            platform::logging::info(&format!(
                "shell_perf total_frames={} active_frames={} active_sec={:.2} avg_fps={:.2} min_fps_1s={:.2} max_fps_1s={:.2} avg_frame_ms={:.2} p95_frame_ms={:.2} avg_draw_ms={:.2} avg_present_ms={:.2}",
                metrics.total_frames,
                metrics.active_frames,
                metrics.active_duration_sec,
                metrics.avg_fps,
                metrics.min_fps_1s,
                metrics.max_fps_1s,
                metrics.avg_frame_ms,
                metrics.p95_frame_ms,
                metrics.avg_draw_ms,
                metrics.avg_present_ms
            ));
            platform::logging::info("status=exited_cleanly");
        }
        Err(e) => {
            platform::logging::error(&format!("error={e}"));
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags() {
        let cli = CliArgs::parse([
            "--warp",
            "--max-feature-level=9_3",
            "--probe-net",
            "--probe-codecs",
            "--play=YE7VzlLtp-4",
            "--play-quality=720p",
            "--switch-quality-after-ms=8000:360p",
            "--force-mse-fallback",
            "--reopen-cycles=10",
            "--play-url=https://example.com/v.mp4",
            "--play-dash-json=C:\\temp\\dash.json",
            "--seek-after-ms=6000:30",
            "--probe-innertube",
            "--hello",
            "--legacy-hub",
            "--bench-scroll",
            "--shell-selftest",
            "--shell-selftest-demo",
            "--video-selftest",
            "--video-selftest-cycles=10",
            "--extras-selftest=b-MVZQAdhwE",
            "--cookies-selftest",
            "--update-selftest",
            "--after-update",
            "--open-login",
            "--open-cookies-login",
            "--open-subscriptions",
            "--open-settings",
            "--log-file=C:\\temp\\out.log",
            "--exit-after-ms",
            "2500",
        ]);
        assert!(cli.warp);
        assert!(cli.max_feature_level_9_3);
        assert!(cli.probe_net);
        assert!(cli.probe_codecs);
        assert_eq!(cli.play_id.as_deref(), Some("YE7VzlLtp-4"));
        assert_eq!(cli.play_quality, Some(RequestedQuality::Height(720)));
        assert_eq!(
            cli.switch_quality_after,
            Some((8000, RequestedQuality::Height(360)))
        );
        assert!(cli.force_mse_fallback);
        assert_eq!(cli.reopen_cycles, Some(10));
        assert_eq!(cli.play_url.as_deref(), Some("https://example.com/v.mp4"));
        assert_eq!(
            cli.play_dash_json,
            Some(PathBuf::from("C:\\temp\\dash.json"))
        );
        assert_eq!(cli.seek_after, Some((6000, 30.0)));
        assert!(cli.probe_innertube);
        assert!(cli.hello);
        assert!(cli.legacy_hub);
        assert!(cli.bench_scroll);
        assert!(cli.shell_selftest);
        assert!(cli.shell_selftest_demo);
        assert!(cli.video_selftest);
        assert_eq!(cli.video_selftest_cycles, Some(10));
        assert_eq!(cli.extras_selftest.as_deref(), Some("b-MVZQAdhwE"));
        assert!(cli.cookies_selftest);
        assert!(cli.update_selftest);
        assert!(cli.after_update);
        assert!(cli.open_login);
        assert!(cli.open_cookies_login);
        assert!(cli.open_subscriptions);
        assert!(cli.open_settings);
        assert_eq!(cli.log_file, Some(PathBuf::from("C:\\temp\\out.log")));
        assert_eq!(cli.exit_after_ms, Some(2500));
    }

    #[test]
    fn version_has_four_numeric_parts() {
        let parts: Vec<u16> = APP_VERSION
            .split('.')
            .map(|p| p.parse::<u16>().expect("numeric version part"))
            .collect();
        assert_eq!(parts.len(), 4);
    }
}
