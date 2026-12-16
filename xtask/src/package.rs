use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct PackageOptions {
    pub tools_dir: PathBuf,
    pub out_dir: PathBuf,
    pub skip_build: bool,
}

impl PackageOptions {
    pub fn with_defaults(root: &Path) -> Self {
        Self {
            tools_dir: root.join("target").join("vm-tools"),
            out_dir: root.join("dist"),
            skip_build: false,
        }
    }
}

/// Нормализует переводы строк к CRLF (`\r\n`), чтобы Блокнот Windows 8.1
/// отображал текстовые файлы с переносами строк, а не одной длинной строкой.
pub fn normalize_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 32);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push_str("\r\n");
        } else if ch == '\n' {
            out.push_str("\r\n");
        } else {
            out.push(ch);
        }
    }
    out
}

/// Кодирует текст в UTF-8 с BOM (`EF BB BF`) и CRLF для Блокнота Windows 8.1.
pub fn encode_utf8_bom_crlf(text: &str) -> Vec<u8> {
    let stripped = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let normalized = normalize_crlf(stripped);
    let mut bytes = Vec::with_capacity(3 + normalized.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(normalized.as_bytes());
    bytes
}

/// Возвращает `true` для файлов, которые ни при каких обстоятельствах не должны попасть в релизный архив.
pub fn is_forbidden_package_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("oauth") && lower.ends_with(".json"))
        || (lower.starts_with("client_secret") && lower.ends_with(".json"))
        || lower.ends_with(".local.json")
        || lower.ends_with(".local.toml")
        || lower == "account.bin"
        || lower == "cookies.txt"
}

pub fn format_sha256sums_line(hash_hex: &str, filename: &str) -> String {
    format!("{}  {}\r\n", hash_hex.to_ascii_lowercase(), filename)
}

fn copy_dir_recursive_filtered(src: &Path, dst: &Path) -> Result<usize, String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("failed to create directory {}: {e}", dst.display()))?;
    let mut copied = 0usize;
    let entries =
        fs::read_dir(src).map_err(|e| format!("failed to read {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry error in {}: {e}", src.display()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_forbidden_package_file(&name_str) {
            println!(
                "package: skipping forbidden file {}",
                entry.path().display()
            );
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = entry
            .metadata()
            .map_err(|e| format!("failed to stat {}: {e}", src_path.display()))?;
        if meta.is_dir() {
            copied += copy_dir_recursive_filtered(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "failed to copy {} -> {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
            copied += 1;
        }
    }
    Ok(copied)
}

fn find_windows_sdk_ucrt_x86() -> Option<PathBuf> {
    let pf86 = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let redist_root = pf86.join("Windows Kits").join("10").join("Redist");
    let entries = fs::read_dir(&redist_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.reverse();
    for dir in dirs {
        let candidate = dir.join("ucrt").join("DLLs").join("x86");
        if candidate.join("ucrtbase.dll").is_file() {
            return Some(candidate);
        }
    }
    None
}

fn copy_ucrt_dlls(redist_dir: &Path, target_dir: &Path) -> Result<usize, String> {
    let mut count = 0usize;
    let entries = fs::read_dir(redist_dir)
        .map_err(|e| format!("failed to read UCRT redist {}: {e}", redist_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir UCRT error: {e}"))?;
        let path = entry.path();
        let is_dll = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("dll"))
            .unwrap_or(false);
        if is_dll && path.is_file() {
            let dst = target_dir.join(entry.file_name());
            fs::copy(&path, &dst).map_err(|e| {
                format!(
                    "failed to copy UCRT DLL {} -> {}: {e}",
                    path.display(),
                    dst.display()
                )
            })?;
            count += 1;
        }
    }
    Ok(count)
}

fn audit_no_forbidden_files(dir: &Path) -> Result<usize, String> {
    let mut total_files = 0usize;
    let entries =
        fs::read_dir(dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("audit read_dir error: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if is_forbidden_package_file(&name_str) {
            return Err(format!(
                "forbidden secret/local file found in staging directory: {}",
                path.display()
            ));
        }
        let meta = entry
            .metadata()
            .map_err(|e| format!("audit stat error on {}: {e}", path.display()))?;
        if meta.is_dir() {
            total_files += audit_no_forbidden_files(&path)?;
        } else if meta.is_file() {
            total_files += 1;
        }
    }
    Ok(total_files)
}

fn smoke_test_qjs(qjs_exe: &Path) -> Result<String, String> {
    let out = Command::new(qjs_exe)
        .args(["-e", "console.log(2 + 2)"])
        .output()
        .map_err(|e| format!("failed to run {}: {e}", qjs_exe.display()))?;
    if !out.status.success() {
        return Err(format!(
            "qjs smoke test exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if stdout != "4" {
        return Err(format!("qjs smoke test expected '4', got '{stdout}'"));
    }

    let ver_out = Command::new(qjs_exe)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() {
                String::from_utf8_lossy(&o.stderr).trim().to_string()
            } else {
                s
            }
        })
        .unwrap_or_else(|| "unknown".to_string());
    Ok(ver_out)
}

fn find_ytdlp_exe(dir: &Path) -> Option<PathBuf> {
    for name in ["yt-dlp_x86.exe", "yt-dlp.exe"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn ensure_ytdlp_version_file(ytdlp_dir: &Path, ytdlp_exe: &Path) -> Result<String, String> {
    let version_file = ytdlp_dir.join("VERSION.txt");
    if version_file.is_file() {
        let existing = fs::read_to_string(&version_file)
            .map_err(|e| format!("failed to read {}: {e}", version_file.display()))?;
        let trimmed = existing.trim().to_string();
        if !trimmed.is_empty() {
            // Пишем в ASCII без переноса строки (как в release.yml).
            fs::write(&version_file, trimmed.as_bytes())
                .map_err(|e| format!("failed to write {}: {e}", version_file.display()))?;
            return Ok(trimmed);
        }
    }

    let out = Command::new(ytdlp_exe)
        .arg("--version")
        .output()
        .map_err(|e| format!("failed to run {} --version: {e}", ytdlp_exe.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} --version failed with {}: {}",
            ytdlp_exe.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if version.is_empty() {
        return Err(format!(
            "{} --version returned empty output",
            ytdlp_exe.display()
        ));
    }
    fs::write(&version_file, version.as_bytes())
        .map_err(|e| format!("failed to write {}: {e}", version_file.display()))?;
    Ok(version)
}

fn strip_unc_prefix(path: &Path) -> Result<String, String> {
    let s = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 path: {}", path.display()))?;
    Ok(s.trim_start_matches(r"\\?\").to_string())
}

fn create_release_zip(stage_dir: &Path, zip_path: &Path) -> Result<(), String> {
    let _ = fs::remove_file(zip_path);
    let abs_stage = fs::canonicalize(stage_dir)
        .map_err(|e| format!("failed to canonicalize {}: {e}", stage_dir.display()))?;
    let abs_out_parent = fs::canonicalize(
        zip_path
            .parent()
            .ok_or_else(|| format!("zip path has no parent: {}", zip_path.display()))?,
    )
    .map_err(|e| format!("failed to canonicalize zip parent: {e}"))?;
    let abs_zip = abs_out_parent.join(
        zip_path
            .file_name()
            .ok_or_else(|| format!("zip path has no file name: {}", zip_path.display()))?,
    );

    let stage_str = strip_unc_prefix(&abs_stage)?;
    let zip_str = strip_unc_prefix(&abs_zip)?;

    // Используем .NET `ZipFile::CreateFromDirectory(..., Optimal, $true)` — в корне ZIP лежит `Yutate\`,
    // точно как после `Compress-Archive -Path dist/Yutate -CompressionLevel Optimal` в release.yml.
    let ps = format!(
        "$ErrorActionPreference = 'Stop'; \
         Add-Type -AssemblyName System.IO.Compression.FileSystem; \
         [System.IO.Compression.ZipFile]::CreateFromDirectory('{}', '{}', [System.IO.Compression.CompressionLevel]::Optimal, $true)",
        stage_str.replace('\'', "''"),
        zip_str.replace('\'', "''"),
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .output()
        .map_err(|e| format!("failed to launch powershell for zip packing: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "powershell zip packing failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let abs = fs::canonicalize(path)
        .map_err(|e| format!("failed to canonicalize {}: {e}", path.display()))?;
    let path_str = strip_unc_prefix(&abs)?;
    let ps = format!(
        "$ErrorActionPreference = 'Stop'; (Get-FileHash -LiteralPath '{}' -Algorithm SHA256).Hash.ToLowerInvariant()",
        path_str.replace('\'', "''")
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .output()
        .map_err(|e| format!("failed to launch powershell Get-FileHash: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "powershell Get-FileHash failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("unexpected SHA-256 output: '{hash}'"));
    }
    Ok(hash.to_ascii_lowercase())
}

pub fn run_package(root: &Path, exe_path: &Path, opts: &PackageOptions) -> Result<(), String> {
    let version_raw = fs::read_to_string(root.join("VERSION"))
        .map_err(|e| format!("failed to read VERSION: {e}"))?;
    let version = version_raw.trim();
    if version.is_empty() {
        return Err("VERSION file is empty".to_string());
    }

    if !exe_path.is_file() {
        return Err(format!(
            "release binary not found at {}",
            exe_path.display()
        ));
    }

    let tools_dir = if opts.tools_dir.is_absolute() {
        opts.tools_dir.clone()
    } else {
        root.join(&opts.tools_dir)
    };
    let src_qjs = tools_dir.join("qjs.exe");
    let src_ytdlp_dir = tools_dir.join("yt-dlp");
    if !src_qjs.is_file() {
        return Err(format!(
            "QuickJS binary not found at {} (pass --tools=<dir>)",
            src_qjs.display()
        ));
    }
    if !src_ytdlp_dir.is_dir() {
        return Err(format!(
            "yt-dlp directory not found at {} (pass --tools=<dir>)",
            src_ytdlp_dir.display()
        ));
    }

    let out_dir = if opts.out_dir.is_absolute() {
        opts.out_dir.clone()
    } else {
        root.join(&opts.out_dir)
    };
    let stage_dir = out_dir.join("Yutate");
    if stage_dir.exists() {
        fs::remove_dir_all(&stage_dir)
            .map_err(|e| format!("failed to clean {}: {e}", stage_dir.display()))?;
    }
    let stage_tools_dir = stage_dir.join("tools");
    let stage_ytdlp_dir = stage_tools_dir.join("yt-dlp");
    fs::create_dir_all(&stage_ytdlp_dir)
        .map_err(|e| format!("failed to create {}: {e}", stage_ytdlp_dir.display()))?;

    // 1. yutate.exe, LICENSE.txt, README.txt (UTF-8 с BOM + CRLF для Блокнота Windows 8.1).
    println!("==> Staging {}", stage_dir.display());
    fs::copy(exe_path, stage_dir.join("yutate.exe"))
        .map_err(|e| format!("failed to copy yutate.exe: {e}"))?;

    let license_raw = fs::read_to_string(root.join("LICENSE"))
        .map_err(|e| format!("failed to read LICENSE: {e}"))?;
    fs::write(
        stage_dir.join("LICENSE.txt"),
        normalize_crlf(&license_raw).as_bytes(),
    )
    .map_err(|e| format!("failed to write LICENSE.txt: {e}"))?;

    let readme_src = root.join("docs").join("release").join("README-ru.txt");
    let readme_raw = fs::read_to_string(&readme_src)
        .map_err(|e| format!("failed to read {}: {e}", readme_src.display()))?;
    fs::write(
        stage_dir.join("README.txt"),
        encode_utf8_bom_crlf(&readme_raw),
    )
    .map_err(|e| format!("failed to write README.txt: {e}"))?;

    // 2. tools\qjs.exe + smoke test.
    let dst_qjs = stage_tools_dir.join("qjs.exe");
    fs::copy(&src_qjs, &dst_qjs).map_err(|e| format!("failed to copy qjs.exe: {e}"))?;
    let qjs_ver = smoke_test_qjs(&dst_qjs)?;
    println!("package: qjs.exe OK ({qjs_ver})");

    // 3. tools\yt-dlp\ + VERSION.txt.
    let copied_yt = copy_dir_recursive_filtered(&src_ytdlp_dir, &stage_ytdlp_dir)?;
    let stage_ytdlp_exe = find_ytdlp_exe(&stage_ytdlp_dir).ok_or_else(|| {
        format!(
            "yt-dlp_x86.exe / yt-dlp.exe not found in {}",
            stage_ytdlp_dir.display()
        )
    })?;
    let ytdlp_ver = ensure_ytdlp_version_file(&stage_ytdlp_dir, &stage_ytdlp_exe)?;
    println!(
        "package: yt-dlp {ytdlp_ver} ({copied_yt} files copied from {})",
        src_ytdlp_dir.display()
    );

    // 4. App-local UCRT (R14): если уже есть в target\vm-tools\yt-dlp — сохраняем;
    //    если отсутствует в корне yt-dlp или _internal — добираем из локального Windows SDK.
    let internal_dir = stage_ytdlp_dir.join("_internal");
    let mut ucrt_targets = vec![stage_ytdlp_dir.clone()];
    if internal_dir.is_dir() {
        ucrt_targets.push(internal_dir);
    }
    let missing_ucrt = ucrt_targets
        .iter()
        .any(|t| !t.join("ucrtbase.dll").is_file());
    if missing_ucrt {
        let redist = find_windows_sdk_ucrt_x86().ok_or_else(|| {
            "app-local UCRT (ucrtbase.dll) is missing in tools/yt-dlp and Windows 10 SDK x86 UCRT redist was not found"
                .to_string()
        })?;
        println!(
            "package: copying app-local UCRT DLLs from {}",
            redist.display()
        );
        for target in &ucrt_targets {
            if !target.join("ucrtbase.dll").is_file() {
                let n = copy_ucrt_dlls(&redist, target)?;
                println!("package: copied {n} UCRT DLLs -> {}", target.display());
            }
        }
    } else {
        println!(
            "package: app-local UCRT present in {} location(s)",
            ucrt_targets.len()
        );
    }

    // 5. Проверка отсутствия секретов (oauth.json и т.п.) перед упаковкой.
    let total_files = audit_no_forbidden_files(&stage_dir)?;

    // 6. ZIP + SHA256SUMS.txt.
    let zip_name = format!("Yutate-{version}-win-x86.zip");
    let zip_path = out_dir.join(&zip_name);
    println!("==> Creating {}", zip_path.display());
    create_release_zip(&stage_dir, &zip_path)?;

    let zip_len = fs::metadata(&zip_path)
        .map_err(|e| format!("failed to stat {}: {e}", zip_path.display()))?
        .len();
    let hash = compute_file_sha256(&zip_path)?;
    let sums_path = out_dir.join("SHA256SUMS.txt");
    fs::write(
        &sums_path,
        format_sha256sums_line(&hash, &zip_name).as_bytes(),
    )
    .map_err(|e| format!("failed to write {}: {e}", sums_path.display()))?;

    println!(
        "package: READY {} ({} bytes, {:.2} MiB, {} files)",
        zip_path.display(),
        zip_len,
        zip_len as f64 / (1024.0 * 1024.0),
        total_files
    );
    println!("package: SHA256 {hash}  {zip_name}");
    println!("package: sums -> {}", sums_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_encoding_has_utf8_bom_and_crlf() {
        let input = "\u{FEFF}Привет\nстрока 2\r\nстрока 3\rстрока 4";
        let bytes = encode_utf8_bom_crlf(input);
        assert_eq!(&bytes[0..3], &[0xEF, 0xBB, 0xBF]);
        let decoded = std::str::from_utf8(&bytes[3..]).expect("valid utf8");
        assert_eq!(decoded, "Привет\r\nстрока 2\r\nстрока 3\r\nстрока 4");
        assert!(!decoded.starts_with('\u{FEFF}'), "must not double BOM");
    }

    #[test]
    fn forbidden_file_filter_blocks_oauth_and_local_secrets() {
        assert!(is_forbidden_package_file("oauth.json"));
        assert!(is_forbidden_package_file("OAUTH.LOCAL.JSON"));
        assert!(is_forbidden_package_file("client_secret_abc.json"));
        assert!(is_forbidden_package_file("vm.local.toml"));
        assert!(is_forbidden_package_file("account.bin"));
        assert!(is_forbidden_package_file("cookies.txt"));

        assert!(!is_forbidden_package_file("yutate.exe"));
        assert!(!is_forbidden_package_file("README.txt"));
        assert!(!is_forbidden_package_file("VERSION.txt"));
        assert!(!is_forbidden_package_file("ucrtbase.dll"));
    }

    #[test]
    fn sha256sums_line_matches_release_format() {
        let line = format_sha256sums_line("ABCDEF", "Yutate-26.12.16.1-win-x86.zip");
        assert_eq!(line, "abcdef  Yutate-26.12.16.1-win-x86.zip\r\n");
    }
}
