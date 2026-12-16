mod deps_check;
mod package;
mod vm_run;
mod ytdlp_probe;

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const TARGET_TRIPLE: &str = "i686-win7-windows-msvc";
const TARGET_RUSTFLAGS: &str = "-C target-feature=+crt-static";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live directly under workspace root")
        .to_path_buf()
}

fn target_exe_path(root: &Path, release: bool) -> PathBuf {
    let profile = if release { "release" } else { "debug" };
    root.join("target")
        .join(TARGET_TRIPLE)
        .join(profile)
        .join("yutate.exe")
}

fn run_cmd(cmd: &mut Command, label: &str) -> Result<(), String> {
    println!("==> {label}");
    let status = cmd
        .status()
        .map_err(|e| format!("failed to start '{label}': {e}"))?;
    if !status.success() {
        return Err(format!("command '{label}' failed with {status}"));
    }
    Ok(())
}

fn cargo_cmd(root: &Path) -> Command {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root);
    cmd
}

fn cmd_build(root: &Path, release: bool) -> Result<PathBuf, String> {
    let mut cmd = cargo_cmd(root);
    cmd.env(
        "CARGO_TARGET_I686_WIN7_WINDOWS_MSVC_RUSTFLAGS",
        TARGET_RUSTFLAGS,
    );
    cmd.args([
        "build",
        "-p",
        "app",
        "--bin",
        "yutate",
        "--target",
        TARGET_TRIPLE,
        "-Z",
        "build-std=std,panic_abort",
    ]);
    if release {
        cmd.arg("--release");
    }
    let label = if release {
        "cargo build --release (i686-win7-windows-msvc, +crt-static)"
    } else {
        "cargo build (i686-win7-windows-msvc, +crt-static)"
    };
    run_cmd(&mut cmd, label)?;

    let exe = target_exe_path(root, release);
    if !exe.exists() {
        return Err(format!("expected binary not found at {}", exe.display()));
    }
    Ok(exe)
}

fn cmd_run(root: &Path, release: bool, app_args: &[String]) -> Result<(), String> {
    let exe = cmd_build(root, release)?;
    let mut cmd = Command::new(&exe);
    cmd.args(app_args);
    run_cmd(&mut cmd, &format!("run {}", exe.display()))
}

fn cmd_deps_check(root: &Path, release: bool) -> Result<(), String> {
    let exe = target_exe_path(root, release);
    if !exe.exists() {
        cmd_build(root, release)?;
    }
    let whitelist = root.join("xtask").join("allowed-dlls.txt");
    deps_check::run_deps_check(&exe, &whitelist)
}

fn cmd_check(root: &Path) -> Result<(), String> {
    // 1. Форматирование.
    let mut fmt = cargo_cmd(root);
    fmt.args(["fmt", "--all", "--", "--check"]);
    run_cmd(&mut fmt, "cargo fmt --all -- --check")?;

    // 2. Clippy на хосте (включая xtask).
    let mut clippy_host = cargo_cmd(root);
    clippy_host.args([
        "clippy",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]);
    run_cmd(&mut clippy_host, "cargo clippy --workspace --all-targets")?;

    // 3. Юнит-тесты.
    let mut test = cargo_cmd(root);
    test.args(["test", "--workspace"]);
    run_cmd(&mut test, "cargo test --workspace")?;

    // 4. Сборка под целевой таргет i686-win7-windows-msvc (+crt-static).
    cmd_build(root, false)?;

    // 5. Проверка таблицы импорта .exe по белому списку DLL.
    cmd_deps_check(root, false)?;

    println!("ALL CHECKS PASSED");
    Ok(())
}

fn print_help() {
    println!(
        "\
Usage: cargo xtask <command> [options]

Commands:
  check                     Run fmt, clippy (-D warnings), tests, target build, and deps-check
  build [--release]         Build yutate.exe for {TARGET_TRIPLE} (+crt-static)
  run [--release] [-- args] Build and run yutate.exe on the host
  deps-check [--release]    Verify PE import table against xtask/allowed-dlls.txt
  package [options]         Stage dist\\Yutate\\ and build release zip + SHA256SUMS.txt locally
      --tools=<dir>         Directory with qjs.exe and yt-dlp\\ (default: target\\vm-tools)
      --out=<dir>           Output directory (default: dist)
      --skip-build          Use existing release yutate.exe without rebuilding
  vm-run [options]          Build, copy and run yutate.exe in VirtualBox VM (vm.local.toml)
      --release             Use release build
      --warp                Pass --warp to yutate.exe
      --max-feature-level=9_3  Pass --max-feature-level=9_3 (enabled by default)
      --no-max-feature-level   Disable default --max-feature-level=9_3
      --probe-net           Run headless --probe-net check (no window/screenshot)
      --bench-scroll        Run inertial scroll FPS benchmark (--exit-after-ms 18000)
      --shell-selftest      Run 1.B3 shell navigation self-test (search, channel, playlist, history)
      --video-selftest      Run 1.A3 video page self-test (search, play, seek, quality, fullscreen, history, 10x leak)
      --video-selftest-cycles=<n>  Override transition cycles for --video-selftest (default: 10)
      --extras-selftest[=<id>]  Run 5.1 community add-ons self-test (SponsorBlock, RYD, DeArrow, Settings)
      --legacy-hub          Run Phase 0.8 60-tile hub prototype (for A/B comparison)
      --cli=<args>          Run headless CLI mode with stdout/stderr saved to target/vm-run/yutate-cli.log
      --tools=<dir>         Copy local directory to tools\\ next to yutate.exe in VM
      --oauth[=<file>]      Copy OAuth client JSON (default: oauth.local.json) to oauth.json next to yutate.exe in VM
      --open-login          Open Google QR sign-in page on launch
      --open-subscriptions  Open All Subscriptions page on launch (when signed in)
      --open-settings       Open Settings page on launch
      --exit-after-ms=<ms>  Override automatic exit timeout for GUI launch
      --no-restore          Do not restore snapshot before run
      --gui                 Start VM with GUI instead of headless
  ytdlp-probe [options]     Run Phase 0.3 yt-dlp + QuickJS probe over tests/videos.toml
      --videos <path>       Path to videos.toml (default: tests/videos.toml)
      --ytdlp <path>        Path to unpacked yt-dlp_x86.exe
      --ytdlp-onefile <p>   Path to one-file yt-dlp_x86.exe for startup comparison
      --qjs <path>          Path to qjs.exe (quickjs-ng >= 0.12)
      --cookies <path>      Optional cookies.txt of test account (runs both modes)
      --extractor-args <s>  Extra --extractor-args passed to yt-dlp (repeatable)
      --out <dir>           Output directory for JSON/MD results
      --label <name>        Run label for output filenames (default: probe)
      --limit <n>           Limit number of videos from videos.toml
      --skip-warm           Skip second (warm cache) extraction pass
      --skip-startup        Skip --version startup benchmark
"
    );
}

fn parse_package_args(root: &Path, args: &[String]) -> Result<package::PackageOptions, String> {
    let mut opts = package::PackageOptions::with_defaults(root);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--skip-build" => opts.skip_build = true,
            "--tools" => {
                if let Some(p) = it.next() {
                    opts.tools_dir = PathBuf::from(p);
                }
            }
            "--out" => {
                if let Some(p) = it.next() {
                    opts.out_dir = PathBuf::from(p);
                }
            }
            other => {
                if let Some(p) = other.strip_prefix("--tools=") {
                    opts.tools_dir = PathBuf::from(p);
                } else if let Some(p) = other.strip_prefix("--out=") {
                    opts.out_dir = PathBuf::from(p);
                } else {
                    return Err(format!("unknown package option '{other}'"));
                }
            }
        }
    }
    Ok(opts)
}

fn parse_ytdlp_probe_args(
    root: &Path,
    args: &[String],
) -> Result<ytdlp_probe::ProbeOptions, String> {
    let mut opts = ytdlp_probe::ProbeOptions::with_defaults(root);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--videos" => {
                if let Some(p) = it.next() {
                    opts.videos_path = PathBuf::from(p);
                }
            }
            "--ytdlp" => {
                if let Some(p) = it.next() {
                    opts.ytdlp_unpacked = PathBuf::from(p);
                }
            }
            "--ytdlp-onefile" => {
                if let Some(p) = it.next() {
                    opts.ytdlp_onefile = Some(PathBuf::from(p));
                }
            }
            "--qjs" => {
                if let Some(p) = it.next() {
                    opts.qjs_path = PathBuf::from(p);
                }
            }
            "--cookies" => {
                if let Some(p) = it.next() {
                    opts.cookies_path = Some(PathBuf::from(p));
                }
            }
            "--extractor-args" => {
                if let Some(s) = it.next() {
                    opts.extractor_args.push(s.clone());
                }
            }
            "--out" => {
                if let Some(p) = it.next() {
                    opts.out_dir = PathBuf::from(p);
                }
            }
            "--label" => {
                if let Some(s) = it.next() {
                    opts.label = s.clone();
                }
            }
            "--limit" => {
                if let Some(s) = it.next() {
                    opts.limit = s.parse::<usize>().ok();
                }
            }
            "--skip-warm" => opts.skip_warm = true,
            "--skip-startup" => opts.skip_startup = true,
            other => {
                return Err(format!("unknown ytdlp-probe option '{other}'"));
            }
        }
    }
    Ok(opts)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let root = workspace_root();
    let res = match args[0].as_str() {
        "check" => cmd_check(&root),
        "build" => {
            let release = args[1..].iter().any(|a| a == "--release");
            cmd_build(&root, release).map(|_| ())
        }
        "run" => {
            let mut release = false;
            let mut app_args = Vec::new();
            let mut after_sep = false;
            for arg in &args[1..] {
                if after_sep {
                    app_args.push(arg.clone());
                } else if arg == "--" {
                    after_sep = true;
                } else if arg == "--release" {
                    release = true;
                } else {
                    app_args.push(arg.clone());
                }
            }
            cmd_run(&root, release, &app_args)
        }
        "deps-check" => {
            let release = args[1..].iter().any(|a| a == "--release");
            cmd_deps_check(&root, release)
        }
        "package" => parse_package_args(&root, &args[1..]).and_then(|opts| {
            let exe = if opts.skip_build {
                target_exe_path(&root, true)
            } else {
                cmd_build(&root, true)?
            };
            cmd_deps_check(&root, true)?;
            package::run_package(&root, &exe, &opts)
        }),
        "vm-run" => {
            let mut opts = vm_run::VmRunOptions::default();
            let mut it = args[1..].iter();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--release" => opts.release = true,
                    "--warp" => opts.warp = true,
                    "--max-feature-level=9_3" => opts.max_feature_level_9_3 = true,
                    "--no-max-feature-level" => opts.max_feature_level_9_3 = false,
                    "--probe-net" => opts.probe_net = true,
                    "--bench-scroll" => opts.bench_scroll = true,
                    "--shell-selftest" => opts.shell_selftest = true,
                    "--video-selftest" => opts.video_selftest = true,
                    "--video-selftest-cycles" => {
                        if let Some(s) = it.next() {
                            opts.video_selftest_cycles = s.parse::<u32>().ok();
                        }
                    }
                    "--extras-selftest" => {
                        opts.extras_selftest = Some(String::new());
                    }
                    "--legacy-hub" => opts.legacy_hub = true,
                    "--no-restore" => opts.no_restore = true,
                    "--gui" => opts.gui = true,
                    "--cli" => {
                        if let Some(s) = it.next() {
                            opts.cli = Some(s.clone());
                        }
                    }
                    "--tools" => {
                        if let Some(s) = it.next() {
                            opts.tools = Some(PathBuf::from(s));
                        }
                    }
                    "--oauth" => {
                        opts.oauth = Some(root.join("oauth.local.json"));
                    }
                    "--open-login" => opts.open_login = true,
                    "--open-subscriptions" => opts.open_subscriptions = true,
                    "--open-settings" => opts.open_settings = true,
                    "--exit-after-ms" => {
                        if let Some(s) = it.next() {
                            opts.exit_after_ms = s.parse::<u32>().ok();
                        }
                    }
                    other => {
                        if let Some(s) = other.strip_prefix("--snapshot=") {
                            opts.snapshot = s.to_string();
                        } else if let Some(s) = other.strip_prefix("--cli=") {
                            opts.cli = Some(s.to_string());
                        } else if let Some(s) = other.strip_prefix("--tools=") {
                            opts.tools = Some(PathBuf::from(s));
                        } else if let Some(s) = other.strip_prefix("--video-selftest-cycles=") {
                            opts.video_selftest_cycles = s.parse::<u32>().ok();
                        } else if let Some(s) = other.strip_prefix("--extras-selftest=") {
                            opts.extras_selftest = Some(s.to_string());
                        } else if let Some(s) = other.strip_prefix("--oauth=") {
                            opts.oauth = Some(PathBuf::from(s));
                        } else if let Some(s) = other.strip_prefix("--exit-after-ms=") {
                            opts.exit_after_ms = s.parse::<u32>().ok();
                        }
                    }
                }
            }
            cmd_build(&root, opts.release).and_then(|exe| vm_run::run_vm(&root, &exe, &opts))
        }
        "ytdlp-probe" => {
            parse_ytdlp_probe_args(&root, &args[1..]).and_then(|o| ytdlp_probe::run_probe(&o))
        }
        other => Err(format!(
            "unknown xtask subcommand '{other}'. Run `cargo xtask help`."
        )),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
