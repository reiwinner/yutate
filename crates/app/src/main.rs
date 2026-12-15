#![windows_subsystem = "windows"]

mod l10n;
mod net_probe;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use metro_ui::{run_hello_window, HelloWindowConfig};

const APP_VERSION: &str = env!("YUTATE_VERSION");
const DEFAULT_WIDTH: i32 = 1366;
const DEFAULT_HEIGHT: i32 = 768;

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    warp: bool,
    max_feature_level_9_3: bool,
    probe_net: bool,
    probe_innertube: bool,
    log_file: Option<PathBuf>,
    exit_after_ms: Option<u32>,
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
                "--probe-innertube" => args.probe_innertube = true,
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
                    }
                }
            }
        }
        args
    }
}

struct SimpleLogger {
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

    fn log(&self, line: &str) {
        if let Some(p) = &self.path {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

fn default_log_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Yutate").join("yutate.log"))
}

fn main() {
    let cli = CliArgs::parse(std::env::args().skip(1));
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
        "flags warp={} max_feature_level_9_3={} probe_net={} exit_after_ms={:?}",
        cli.warp, cli.max_feature_level_9_3, cli.probe_net, cli.exit_after_ms
    ));

    match platform::enable_per_monitor_dpi() {
        Ok(()) => logger.log("dpi_awareness=per_monitor"),
        Err(e) => logger.log(&format!("dpi_awareness_error={e}")),
    }

    let s = l10n::strings(l10n::Lang::Ru);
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
            "--probe-innertube",
            "--log-file=C:\\temp\\out.log",
            "--exit-after-ms",
            "2500",
        ]);
        assert!(cli.warp);
        assert!(cli.max_feature_level_9_3);
        assert!(cli.probe_net);
        assert!(cli.probe_innertube);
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
