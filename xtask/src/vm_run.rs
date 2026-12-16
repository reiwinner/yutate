use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_SNAPSHOT: &str = "чистая Industry x86";

pub struct VmConfig {
    pub name: String,
    pub user: String,
    pub password: String,
}

pub struct VmRunOptions {
    pub release: bool,
    pub warp: bool,
    pub max_feature_level_9_3: bool,
    pub probe_net: bool,
    pub bench_scroll: bool,
    pub shell_selftest: bool,
    pub video_selftest: bool,
    pub video_selftest_cycles: Option<u32>,
    pub extras_selftest: Option<String>,
    pub legacy_hub: bool,
    pub cli: Option<String>,
    pub tools: Option<PathBuf>,
    pub oauth: Option<PathBuf>,
    pub open_login: bool,
    pub open_subscriptions: bool,
    pub open_settings: bool,
    pub exit_after_ms: Option<u32>,
    pub no_restore: bool,
    pub gui: bool,
    pub snapshot: String,
}

impl Default for VmRunOptions {
    fn default() -> Self {
        Self {
            release: false,
            warp: false,
            max_feature_level_9_3: true,
            probe_net: false,
            bench_scroll: false,
            shell_selftest: false,
            video_selftest: false,
            video_selftest_cycles: None,
            extras_selftest: None,
            legacy_hub: false,
            cli: None,
            tools: None,
            oauth: None,
            open_login: false,
            open_subscriptions: false,
            open_settings: false,
            exit_after_ms: None,
            no_restore: false,
            gui: false,
            snapshot: DEFAULT_SNAPSHOT.to_string(),
        }
    }
}

pub fn load_vm_config(path: &Path) -> Result<VmConfig, String> {
    let content =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mut name = None;
    let mut user = None;
    let mut password = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').to_string();
            match key {
                "name" => name = Some(val),
                "user" => user = Some(val),
                "password" => password = Some(val),
                _ => {}
            }
        }
    }

    Ok(VmConfig {
        name: name.ok_or("missing 'name' in vm.local.toml")?,
        user: user.ok_or("missing 'user' in vm.local.toml")?,
        password: password.ok_or("missing 'password' in vm.local.toml")?,
    })
}

fn find_vboxmanage() -> Result<PathBuf, String> {
    if let Ok(output) = Command::new("VBoxManage").arg("--version").output() {
        if output.status.success() {
            return Ok(PathBuf::from("VBoxManage"));
        }
    }
    let default_path = PathBuf::from(r"C:\Program Files\Oracle\VirtualBox\VBoxManage.exe");
    if default_path.exists() {
        return Ok(default_path);
    }
    Err("VBoxManage.exe not found in PATH or C:\\Program Files\\Oracle\\VirtualBox".to_string())
}

fn run_vbox(vbox: &Path, args: &[&str], redacting_label: &str) -> Result<String, String> {
    let output = Command::new(vbox)
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute VBoxManage ({redacting_label}): {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(format!(
            "VBoxManage ({redacting_label}) exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(stdout)
}

fn vm_state(vbox: &Path, vm_name: &str) -> Result<String, String> {
    let out = run_vbox(
        vbox,
        &["showvminfo", vm_name, "--machinereadable"],
        "showvminfo",
    )?;
    for line in out.lines() {
        if let Some(rest) = line.trim().strip_prefix("VMState=") {
            return Ok(rest.trim_matches('"').to_string());
        }
    }
    Ok("unknown".to_string())
}

fn logged_in_users_count(vbox: &Path, vm_name: &str) -> u32 {
    let Ok(out) = run_vbox(
        vbox,
        &[
            "guestproperty",
            "get",
            vm_name,
            "/VirtualBox/GuestInfo/OS/LoggedInUsers",
        ],
        "guestproperty get LoggedInUsers",
    ) else {
        return 0;
    };
    out.trim()
        .strip_prefix("Value:")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn wait_for_guest_ready(vbox: &Path, cfg: &VmConfig, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let status = Command::new(vbox)
            .args([
                "guestcontrol",
                &cfg.name,
                "run",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                "--exe",
                r"C:\Windows\System32\cmd.exe",
                "--",
                "cmd.exe",
                "/c",
                "echo ready",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        if let Ok(s) = status {
            if s.success() {
                return Ok(());
            }
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "timed out after {}s waiting for Guest Additions in VM '{}'",
                timeout.as_secs(),
                cfg.name
            ));
        }
        thread::sleep(Duration::from_secs(3));
    }
}

fn ensure_desktop_logged_in(vbox: &Path, cfg: &VmConfig) -> Result<(), String> {
    if logged_in_users_count(vbox, &cfg.name) > 0 {
        return Ok(());
    }

    // Даём экрану блокировки Windows 8.1 появиться после старта VBoxService.
    thread::sleep(Duration::from_secs(5));

    for attempt in 1..=3 {
        if logged_in_users_count(vbox, &cfg.name) > 0 {
            thread::sleep(Duration::from_secs(5));
            return Ok(());
        }
        println!("vm-run: logging into Windows 8.1 desktop session (attempt {attempt})...");
        // Space (scancode 0x39 make / 0xb9 break) — убрать экран блокировки.
        run_vbox(
            vbox,
            &["controlvm", &cfg.name, "keyboardputscancode", "39", "b9"],
            "keyboardputscancode space",
        )?;
        thread::sleep(Duration::from_secs(2));

        // Ввод пароля из vm.local.toml (нигде не логируется).
        run_vbox(
            vbox,
            &["controlvm", &cfg.name, "keyboardputstring", &cfg.password],
            "keyboardputstring [redacted]",
        )?;
        thread::sleep(Duration::from_millis(500));

        // Enter (scancode 0x1c make / 0x9c break).
        run_vbox(
            vbox,
            &["controlvm", &cfg.name, "keyboardputscancode", "1c", "9c"],
            "keyboardputscancode enter",
        )?;

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if logged_in_users_count(vbox, &cfg.name) > 0 {
                // Даём рабочему столу Explorer прогрузиться.
                thread::sleep(Duration::from_secs(6));
                return Ok(());
            }
            thread::sleep(Duration::from_secs(2));
        }
    }

    Err("timed out waiting for Windows 8.1 desktop login".to_string())
}

fn guest_cmd(vbox: &Path, cfg: &VmConfig, cmdline: &str, label: &str) -> Result<String, String> {
    run_vbox(
        vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "run",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            "--exe",
            r"C:\Windows\System32\cmd.exe",
            "--",
            "cmd.exe",
            "/c",
            cmdline,
        ],
        label,
    )
}

fn read_png_dimensions(path: &Path) -> Option<(u32, u32)> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

fn copy_tools_to_vm(
    vbox: &Path,
    cfg: &VmConfig,
    tools_dir: &Path,
    out_dir: &Path,
) -> Result<(), String> {
    if !tools_dir.is_dir() {
        return Err(format!(
            "--tools directory does not exist: {}",
            tools_dir.display()
        ));
    }
    let abs_tools = fs::canonicalize(tools_dir)
        .map_err(|e| format!("failed to canonicalize {}: {e}", tools_dir.display()))?;
    // Убираем префикс `\\?\` для PowerShell/.NET `ZipFile::CreateFromDirectory`.
    let tools_str = abs_tools
        .to_str()
        .ok_or("non-UTF-8 --tools path")?
        .trim_start_matches(r"\\?\");

    let host_zip = out_dir.join("vm-tools-stage.zip");
    let _ = fs::remove_file(&host_zip);
    let host_zip_str = host_zip.to_str().ok_or("non-UTF-8 tools stage zip path")?;

    println!("vm-run: staging tools archive from {tools_str}...");
    let ps_pack = format!(
        "Add-Type -AssemblyName System.IO.Compression.FileSystem; \
         [System.IO.Compression.ZipFile]::CreateFromDirectory('{}', '{}', [System.IO.Compression.CompressionLevel]::NoCompression, $false)",
        tools_str.replace('\'', "''"),
        host_zip_str.replace('\'', "''"),
    );
    let pack_out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps_pack])
        .output()
        .map_err(|e| format!("failed to run powershell zip pack: {e}"))?;
    if !pack_out.status.success() {
        return Err(format!(
            "powershell zip pack failed: {}",
            String::from_utf8_lossy(&pack_out.stderr).trim()
        ));
    }

    let guest_zip = format!(r"C:\Users\{}\tools.zip", cfg.user);
    let guest_tools = format!(r"C:\Users\{}\tools", cfg.user);

    println!("vm-run: copying tools.zip -> {guest_zip}");
    run_vbox(
        vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "copyto",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            host_zip_str,
            &guest_zip,
        ],
        "guestcontrol copyto tools.zip",
    )?;

    println!("vm-run: extracting tools.zip -> {guest_tools}");
    let host_unpack_ps1 = out_dir.join("unpack-tools.ps1");
    let unpack_ps1 = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         Add-Type -AssemblyName System.IO.Compression.FileSystem\r\n\
         if (Test-Path '{guest_tools}') {{ Remove-Item -Recurse -Force '{guest_tools}' }}\r\n\
         [System.IO.Compression.ZipFile]::ExtractToDirectory('{guest_zip}', '{guest_tools}')\r\n\
         Remove-Item -Force '{guest_zip}'\r\n"
    );
    fs::write(&host_unpack_ps1, unpack_ps1)
        .map_err(|e| format!("failed to write {}: {e}", host_unpack_ps1.display()))?;
    let guest_unpack_ps1 = format!(r"C:\Users\{}\unpack-tools.ps1", cfg.user);
    let host_unpack_str = host_unpack_ps1
        .to_str()
        .ok_or("non-UTF-8 unpack-tools.ps1 path")?;
    run_vbox(
        vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "copyto",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            host_unpack_str,
            &guest_unpack_ps1,
        ],
        "guestcontrol copyto unpack-tools.ps1",
    )?;
    run_vbox(
        vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "run",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            "--exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "--",
            "powershell.exe",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &guest_unpack_ps1,
        ],
        "extract tools.zip in VM",
    )?;
    Ok(())
}

pub fn run_vm(root: &Path, exe_path: &Path, opts: &VmRunOptions) -> Result<(), String> {
    let cfg = load_vm_config(&root.join("vm.local.toml"))?;
    let vbox = find_vboxmanage()?;

    let out_dir = root.join("target").join("vm-run");
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;

    let headless_cli = opts.probe_net || opts.cli.is_some();

    let suffix = if opts.cli.is_some() {
        "cli"
    } else if opts.probe_net {
        "probe-net"
    } else if opts.extras_selftest.is_some() {
        if opts.warp {
            "extras-selftest-warp-9_3"
        } else {
            "extras-selftest-default-9_3"
        }
    } else if opts.video_selftest {
        if opts.warp {
            "video-selftest-warp-9_3"
        } else {
            "video-selftest-default-9_3"
        }
    } else if opts.open_login {
        "login"
    } else if opts.open_subscriptions {
        "subscriptions"
    } else if opts.open_settings {
        "settings"
    } else if opts.shell_selftest {
        if opts.warp {
            "selftest-warp-9_3"
        } else {
            "selftest-default-9_3"
        }
    } else if opts.legacy_hub && opts.bench_scroll {
        if opts.warp {
            "legacy-bench-warp-9_3"
        } else {
            "legacy-bench-default-9_3"
        }
    } else if opts.bench_scroll {
        match (opts.warp, opts.max_feature_level_9_3) {
            (true, true) => "bench-warp-9_3",
            (true, false) => "bench-warp",
            (false, true) => "bench-default-9_3",
            (false, false) => "bench-default",
        }
    } else {
        match (opts.warp, opts.max_feature_level_9_3) {
            (true, true) => "warp-9_3",
            (true, false) => "warp",
            (false, true) => "default-9_3",
            (false, false) => "default",
        }
    };

    if !opts.no_restore {
        if vm_state(&vbox, &cfg.name)? == "running" {
            println!("vm-run: powering off running VM '{}'...", cfg.name);
            let _ = run_vbox(&vbox, &["controlvm", &cfg.name, "poweroff"], "poweroff");
            thread::sleep(Duration::from_secs(2));
        }
        println!(
            "vm-run: restoring snapshot '{}' (snapshot will NOT be modified)...",
            opts.snapshot
        );
        run_vbox(
            &vbox,
            &["snapshot", &cfg.name, "restore", &opts.snapshot],
            "snapshot restore",
        )?;

        // Если снимок был живым (saved state), сбрасываем только текущее RAM-состояние
        // (сам снимок не меняется), чтобы VBoxService стартовал с чистой сессией Guest Control.
        if vm_state(&vbox, &cfg.name)? == "saved" {
            println!("vm-run: discarding live RAM state for clean Guest Control cold boot...");
            run_vbox(&vbox, &["discardstate", &cfg.name], "discardstate")?;
        }
    }

    if vm_state(&vbox, &cfg.name)? != "running" {
        let vm_type = if opts.gui { "gui" } else { "headless" };
        println!("vm-run: starting VM '{}' ({vm_type})...", cfg.name);
        run_vbox(&vbox, &["startvm", &cfg.name, "--type", vm_type], "startvm")?;
    }

    println!("vm-run: waiting for Guest Additions in '{}'...", cfg.name);
    wait_for_guest_ready(&vbox, &cfg, Duration::from_secs(120))?;
    if !headless_cli {
        ensure_desktop_logged_in(&vbox, &cfg)?;
    }

    let guest_exe = format!(r"C:\Users\{}\yutate.exe", cfg.user);
    let guest_log = format!(r"C:\Users\{}\yutate.log", cfg.user);
    let exe_str = exe_path.to_str().ok_or("non-UTF-8 path to yutate.exe")?;

    // Удаляем прошлый лог, если он остался от предыдущего прогона (--no-restore).
    let _ = guest_cmd(
        &vbox,
        &cfg,
        &format!(r#"del /f /q "{guest_log}" 2>nul"#),
        "clean old log",
    );

    println!("vm-run: copying {} -> {}", exe_path.display(), guest_exe);
    run_vbox(
        &vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "copyto",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            exe_str,
            &guest_exe,
        ],
        "guestcontrol copyto",
    )?;

    if let Some(tools_dir) = opts.tools.as_deref() {
        copy_tools_to_vm(&vbox, &cfg, tools_dir, &out_dir)?;
    }

    if let Some(oauth_src) = opts.oauth.as_deref() {
        if !oauth_src.is_file() {
            return Err(format!(
                "--oauth file does not exist: {}",
                oauth_src.display()
            ));
        }
        let oauth_str = oauth_src.to_str().ok_or("non-UTF-8 --oauth path")?;
        let guest_oauth = format!(r"C:\Users\{}\oauth.json", cfg.user);
        println!("vm-run: copying oauth credentials -> {guest_oauth}");
        run_vbox(
            &vbox,
            &[
                "guestcontrol",
                &cfg.name,
                "copyto",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                oauth_str,
                &guest_oauth,
            ],
            "guestcontrol copyto oauth.json",
        )?;
    }

    if let Some(cli_args) = opts.cli.as_deref() {
        let host_cli_cmd = out_dir.join("run-cli.cmd");
        let cli_script = format!(
            "@echo off\r\n\"{guest_exe}\" {cli_args} > \"{guest_log}\" 2>&1\r\nexit /b %ERRORLEVEL%\r\n"
        );
        fs::write(&host_cli_cmd, cli_script)
            .map_err(|e| format!("failed to write {}: {e}", host_cli_cmd.display()))?;
        let guest_cli_cmd = format!(r"C:\Users\{}\run-cli.cmd", cfg.user);
        let host_cli_str = host_cli_cmd
            .to_str()
            .ok_or("non-UTF-8 path to run-cli.cmd")?;
        run_vbox(
            &vbox,
            &[
                "guestcontrol",
                &cfg.name,
                "copyto",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                host_cli_str,
                &guest_cli_cmd,
            ],
            "guestcontrol copyto run-cli.cmd",
        )?;

        println!("vm-run: running headless CLI in VM: yutate.exe {cli_args}");
        let cli_run_res = guest_cmd(&vbox, &cfg, &guest_cli_cmd, "guestcontrol run --cli");

        let host_log_path = out_dir.join(format!("yutate-{suffix}.log"));
        let _ = fs::remove_file(&host_log_path);
        let host_log_str = host_log_path.to_str().ok_or("non-UTF-8 log path")?;
        let copy_res = run_vbox(
            &vbox,
            &[
                "guestcontrol",
                &cfg.name,
                "copyfrom",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                &guest_log,
                host_log_str,
            ],
            "guestcontrol copyfrom cli log",
        );

        if copy_res.is_ok() {
            if let Ok(log_text) = fs::read_to_string(&host_log_path) {
                println!("--- VM CLI log ({}) ---", host_log_path.display());
                print!("{log_text}");
                if !log_text.ends_with('\n') {
                    println!();
                }
                println!("--- end VM CLI log ---");
            }
        }
        cli_run_res?;
        if copy_res.is_err() {
            return Err("failed to fetch yutate-cli.log from VM".to_string());
        }
        return Ok(());
    }

    if opts.probe_net {
        println!("vm-run: running headless yutate.exe --probe-net in VM...");
        let probe_run_res = run_vbox(
            &vbox,
            &[
                "guestcontrol",
                &cfg.name,
                "run",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                "--exe",
                &guest_exe,
                "--",
                "yutate.exe",
                "--probe-net",
                "--log-file",
                &guest_log,
            ],
            "guestcontrol run --probe-net",
        );

        let host_log_path = out_dir.join(format!("yutate-{suffix}.log"));
        let _ = fs::remove_file(&host_log_path);
        let host_log_str = host_log_path.to_str().ok_or("non-UTF-8 log path")?;
        let copy_res = run_vbox(
            &vbox,
            &[
                "guestcontrol",
                &cfg.name,
                "copyfrom",
                "--username",
                &cfg.user,
                "--password",
                &cfg.password,
                &guest_log,
                host_log_str,
            ],
            "guestcontrol copyfrom",
        );

        if let Ok(()) = copy_res.map(|_| ()) {
            if let Ok(log_text) = fs::read_to_string(&host_log_path) {
                println!("--- VM log ({}) ---", host_log_path.display());
                print!("{log_text}");
                println!("--- end VM log ---");
                probe_run_res?;
                if !log_text.contains("status=probe_net_ok") {
                    return Err(
                        "yutate.exe --probe-net did not report probe_net_ok in VM log".to_string(),
                    );
                }
                return Ok(());
            }
        }

        probe_run_res?;
        return Err("failed to fetch yutate-probe-net.log from VM".to_string());
    }

    let mut extra_flags = String::new();
    if opts.warp {
        extra_flags.push_str(" --warp");
    }
    if opts.max_feature_level_9_3 {
        extra_flags.push_str(" --max-feature-level=9_3");
    }
    if opts.legacy_hub {
        extra_flags.push_str(" --legacy-hub");
    }
    if opts.bench_scroll {
        extra_flags.push_str(" --bench-scroll");
    }
    if opts.shell_selftest {
        extra_flags.push_str(" --shell-selftest");
    }
    if opts.video_selftest {
        extra_flags.push_str(" --video-selftest");
        if let Some(c) = opts.video_selftest_cycles {
            extra_flags.push_str(&format!(" --video-selftest-cycles={c}"));
        }
    }
    if let Some(vid) = opts.extras_selftest.as_deref() {
        if vid.is_empty() {
            extra_flags.push_str(" --extras-selftest");
        } else {
            extra_flags.push_str(&format!(" --extras-selftest={vid}"));
        }
    }
    if opts.open_login {
        extra_flags.push_str(" --open-login");
    }
    if opts.open_subscriptions {
        extra_flags.push_str(" --open-subscriptions");
    }
    if opts.open_settings {
        extra_flags.push_str(" --open-settings");
    }
    let exit_ms = opts.exit_after_ms.unwrap_or(if opts.video_selftest {
        210_000
    } else if opts.extras_selftest.is_some() {
        150_000
    } else if opts.shell_selftest {
        42_000
    } else if opts.bench_scroll {
        18_000
    } else if opts.open_login || opts.open_subscriptions {
        14_000
    } else {
        10_000
    });

    // Запускаем yutate.exe в интерактивной сессии рабочего стола (Session 1) через .cmd и schtasks /it,
    // чтобы окно отобразилось на экране и попало на снимок экрана без проблем с экранированием кавычек.
    let host_launcher = out_dir.join("run-yutate.cmd");
    let launcher_content = format!(
        "@echo off\r\n\"{guest_exe}\" --log-file \"{guest_log}\" --exit-after-ms {exit_ms}{extra_flags}\r\n"
    );
    fs::write(&host_launcher, launcher_content)
        .map_err(|e| format!("failed to write {}: {e}", host_launcher.display()))?;
    let guest_launcher = format!(r"C:\Users\{}\run-yutate.cmd", cfg.user);
    let host_launcher_str = host_launcher
        .to_str()
        .ok_or("non-UTF-8 path to run-yutate.cmd")?;
    run_vbox(
        &vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "copyto",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            host_launcher_str,
            &guest_launcher,
        ],
        "guestcontrol copyto launcher",
    )?;

    let schtasks_create = format!(
        r#"schtasks /create /tn YutateVmRun /tr "{guest_launcher}" /sc once /st 23:59 /f && schtasks /run /tn YutateVmRun"#
    );

    println!("vm-run: launching yutate.exe interactively in VM (mode={suffix})...");
    guest_cmd(&vbox, &cfg, &schtasks_create, "schtasks launch yutate")?;

    let host_log_path = out_dir.join(format!("yutate-{suffix}.log"));
    let host_log_str = host_log_path.to_str().ok_or("non-UTF-8 log path")?;
    let _ = fs::remove_file(&host_log_path);

    if opts.shell_selftest || opts.video_selftest || opts.extras_selftest.is_some() {
        // В режиме живого самотеста 1.B3 / 1.A3 / 5.1 опрашиваем лог в ВМ и снимаем экран на каждом этапе.
        let stages: &[&str] = if opts.extras_selftest.is_some() {
            &[
                "extras_video_loaded",
                "extras_autoskip",
                "extras_undo",
                "extras_skip_button",
                "extras_settings",
                "extras_settings_saved",
            ]
        } else if opts.video_selftest {
            &[
                "video_search_results",
                "video_playing",
                "video_seeked",
                "video_quality_menu",
                "video_quality_switched",
                "video_fullscreen",
                "video_second",
                "video_home_history",
                "video_resumed",
            ]
        } else {
            &[
                "home_empty",
                "suggest",
                "search_results",
                "channel_videos",
                "channel_playlists",
                "playlist",
                "home_history",
            ]
        };
        let poll_timeout_s = if opts.video_selftest {
            225
        } else if opts.extras_selftest.is_some() {
            165
        } else {
            52
        };
        for stage in stages {
            let _ = fs::remove_file(out_dir.join(format!("screenshot-{suffix}-{stage}.png")));
        }
        let mut captured = vec![false; stages.len()];
        let poll_start = Instant::now();
        while poll_start.elapsed() < Duration::from_secs(poll_timeout_s) {
            thread::sleep(Duration::from_millis(300));
            // VirtualBox `guestcontrol copyfrom` не усекает существующий файл на хосте — удаляем перед копированием.
            let _ = fs::remove_file(&host_log_path);
            let copied = run_vbox(
                &vbox,
                &[
                    "guestcontrol",
                    &cfg.name,
                    "copyfrom",
                    "--username",
                    &cfg.user,
                    "--password",
                    &cfg.password,
                    &guest_log,
                    host_log_str,
                ],
                "guestcontrol copyfrom poll",
            );
            if copied.is_err() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&host_log_path) else {
                continue;
            };
            for (idx, stage) in stages.iter().enumerate() {
                if !captured[idx] && text.contains(&format!("selftest_stage={stage}")) {
                    captured[idx] = true;
                    let png = out_dir.join(format!("screenshot-{suffix}-{stage}.png"));
                    if let Some(png_str) = png.to_str() {
                        if run_vbox(
                            &vbox,
                            &["controlvm", &cfg.name, "screenshotpng", png_str],
                            "screenshotpng stage",
                        )
                        .is_ok()
                        {
                            if let Some((w, h)) = read_png_dimensions(&png) {
                                println!(
                                    "vm-run: saved stage screenshot -> {} ({w}x{h})",
                                    png.display()
                                );
                            }
                        }
                    }
                }
            }
            if text.contains("status=exited_cleanly") {
                break;
            }
        }
    } else {
        // Ждём отрисовки окна (в режиме --bench-scroll — загрузки миниатюр, в --open-login — получения QR-кода).
        let screenshot_wait_s = if opts.bench_scroll {
            11
        } else if opts.open_login || opts.open_subscriptions {
            7
        } else {
            5
        };
        thread::sleep(Duration::from_secs(screenshot_wait_s));
    }
    let screenshot_path = out_dir.join(format!("screenshot-{suffix}.png"));
    let screenshot_str = screenshot_path
        .to_str()
        .ok_or("non-UTF-8 screenshot path")?;
    run_vbox(
        &vbox,
        &["controlvm", &cfg.name, "screenshotpng", screenshot_str],
        "screenshotpng",
    )?;
    if let Some((w, h)) = read_png_dimensions(&screenshot_path) {
        println!(
            "vm-run: saved screenshot -> {} ({w}x{h})",
            screenshot_path.display()
        );
    } else {
        println!("vm-run: saved screenshot -> {}", screenshot_path.display());
    }

    // Ждём чистого завершения yutate.exe по таймеру (--exit-after-ms).
    let tail_wait_s = if opts.exit_after_ms.is_some() {
        let already_waited = if opts.open_login || opts.open_subscriptions {
            7
        } else {
            5
        };
        (u64::from(exit_ms) / 1000).saturating_sub(already_waited) + 3
    } else if opts.shell_selftest || opts.video_selftest || opts.extras_selftest.is_some() {
        3
    } else if opts.bench_scroll {
        10
    } else {
        9
    };
    thread::sleep(Duration::from_secs(tail_wait_s));
    let _ = guest_cmd(
        &vbox,
        &cfg,
        "schtasks /delete /tn YutateVmRun /f",
        "schtasks cleanup",
    );

    let _ = fs::remove_file(&host_log_path);
    run_vbox(
        &vbox,
        &[
            "guestcontrol",
            &cfg.name,
            "copyfrom",
            "--username",
            &cfg.user,
            "--password",
            &cfg.password,
            &guest_log,
            host_log_str,
        ],
        "guestcontrol copyfrom",
    )?;

    let log_text = fs::read_to_string(&host_log_path)
        .map_err(|e| format!("failed to read fetched log: {e}"))?;
    println!("--- VM log ({}) ---", host_log_path.display());
    print!("{log_text}");
    println!("--- end VM log ---");

    if !log_text.contains("status=first_frame_rendered") {
        return Err("yutate.exe did not report first_frame_rendered in VM log".to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_vm_run_enables_feature_level_9_3() {
        let opts = VmRunOptions::default();
        assert!(opts.max_feature_level_9_3);
        assert!(!opts.warp);
        assert!(!opts.probe_net);
    }

    #[test]
    fn parses_png_ihdr_dimensions() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1366u32.to_be_bytes());
        png.extend_from_slice(&768u32.to_be_bytes());

        let tmp = std::env::temp_dir().join("yutate-test-ihdr.png");
        fs::write(&tmp, &png).unwrap();
        assert_eq!(read_png_dimensions(&tmp), Some((1366, 768)));
        let _ = fs::remove_file(&tmp);
    }
}
