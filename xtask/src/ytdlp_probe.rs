//! Автоматический прогон `yt-dlp -J --js-runtimes quickjs:<path>` по эталонному списку видео
//! (Фаза 0, задача 0.3). Не зависит от системного TLS Windows 8.1 (использует rustls + webpki-roots).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use rustls::{ClientConfig, RootCertStore};
use serde_json::{json, Value};

const DEFAULT_DOWNLOAD_CAP_BYTES: usize = 2 * 1024 * 1024;
const STARTUP_RUNS: usize = 5;
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone)]
pub struct ProbeOptions {
    pub videos_path: PathBuf,
    pub ytdlp_unpacked: PathBuf,
    pub ytdlp_onefile: Option<PathBuf>,
    pub qjs_path: PathBuf,
    pub cookies_path: Option<PathBuf>,
    pub extractor_args: Vec<String>,
    pub out_dir: PathBuf,
    pub label: String,
    pub limit: Option<usize>,
    pub skip_warm: bool,
    pub skip_startup: bool,
    pub download_bytes: usize,
}

impl ProbeOptions {
    pub fn with_defaults(root: &Path) -> Self {
        let onefile = root.join(r"target\tools\ytdlp-onefile\yt-dlp_x86.exe");
        Self {
            videos_path: root.join(r"tests\videos.toml"),
            ytdlp_unpacked: root.join(r"target\tools\ytdlp-unpacked\yt-dlp_x86.exe"),
            ytdlp_onefile: onefile.exists().then_some(onefile),
            qjs_path: root.join(r"target\tools\qjs.exe"),
            cookies_path: None,
            extractor_args: Vec::new(),
            out_dir: root.join(r"target\ytdlp-probe"),
            label: "probe".to_string(),
            limit: None,
            skip_warm: false,
            skip_startup: false,
            download_bytes: DEFAULT_DOWNLOAD_CAP_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoEntry {
    pub id: String,
    pub category: String,
    pub note: String,
    pub expect_error_no_cookies: bool,
}

#[derive(Debug, Clone)]
struct StartupStats {
    label: String,
    version: String,
    samples_ms: Vec<u128>,
    min_ms: u128,
    median_ms: u128,
    max_ms: u128,
}

#[derive(Debug, Clone)]
struct SelectedFormat {
    format_id: String,
    protocol: String,
    ext: String,
    vcodec: String,
    acodec: String,
    width: Option<u64>,
    height: Option<u64>,
    fps: Option<f64>,
    tbr_kbps: Option<f64>,
    url: String,
    headers: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct DownloadResult {
    role: &'static str,
    format_id: String,
    status: String,
    bytes: usize,
    elapsed_ms: u128,
    speed_kbps: f64,
    error: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct StderrAnalysis {
    clients_attempted: Vec<String>,
    clients_with_issues: Vec<String>,
    qjs_invoked: bool,
    cache_saved: bool,
    cache_loaded: bool,
    pot_notes: Vec<String>,
    sabr_notes: Vec<String>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

#[derive(Debug, Clone)]
struct VideoProbeResult {
    entry: VideoEntry,
    exit_code: Option<i32>,
    cold_ms: u128,
    warm_ms: Option<u128>,
    cold_qjs: bool,
    warm_qjs: Option<bool>,
    warm_cache_loaded: Option<bool>,
    title: String,
    duration_sec: Option<u64>,
    clients_attempted: Vec<String>,
    clients_with_issues: Vec<String>,
    best_avc1_dash: Option<SelectedFormat>,
    best_mp4a_dash: Option<SelectedFormat>,
    itag18: Option<SelectedFormat>,
    has_av01: bool,
    has_hls_avc1: bool,
    pot_notes: Vec<String>,
    sabr_notes: Vec<String>,
    warnings: Vec<String>,
    errors: Vec<String>,
    downloads: Vec<DownloadResult>,
}

/// Разбирает `tests/videos.toml` (простой массив таблиц `[[video]]`).
pub fn parse_videos_toml(content: &str) -> Result<Vec<VideoEntry>, String> {
    let mut entries = Vec::new();
    let mut cur_id: Option<String> = None;
    let mut cur_cat: Option<String> = None;
    let mut cur_note: Option<String> = None;
    let mut cur_expect_err = false;
    let mut in_table = false;

    let flush = |entries: &mut Vec<VideoEntry>,
                 in_table: bool,
                 id: &mut Option<String>,
                 cat: &mut Option<String>,
                 note: &mut Option<String>,
                 expect_err: &mut bool|
     -> Result<(), String> {
        if !in_table {
            return Ok(());
        }
        let id_val = id
            .take()
            .ok_or_else(|| "[[video]] entry missing 'id'".to_string())?;
        let cat_val = cat.take().unwrap_or_else(|| "unknown".to_string());
        let note_val = note.take().unwrap_or_default();
        entries.push(VideoEntry {
            id: id_val,
            category: cat_val,
            note: note_val,
            expect_error_no_cookies: *expect_err,
        });
        *expect_err = false;
        Ok(())
    };

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[video]]" {
            flush(
                &mut entries,
                in_table,
                &mut cur_id,
                &mut cur_cat,
                &mut cur_note,
                &mut cur_expect_err,
            )?;
            in_table = true;
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "id" => cur_id = Some(unquote_toml_string(val)),
                "category" => cur_cat = Some(unquote_toml_string(val)),
                "note" => cur_note = Some(unquote_toml_string(val)),
                "expect_error_no_cookies" => cur_expect_err = val == "true",
                _ => {}
            }
        }
    }

    flush(
        &mut entries,
        in_table,
        &mut cur_id,
        &mut cur_cat,
        &mut cur_note,
        &mut cur_expect_err,
    )?;

    Ok(entries)
}

fn unquote_toml_string(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

fn redact_sensitive(line: &str) -> String {
    // Вырезаем возможные cookie/token значения, если когда-либо появятся в stderr.
    let lower = line.to_ascii_lowercase();
    if lower.contains("cookie:") || lower.contains("authorization:") || lower.contains("po_token=")
    {
        return "[redacted sensitive line]".to_string();
    }
    line.to_string()
}

/// Извлекает сведения о player-клиентах, QuickJS, кэше, PO Token и SABR из verbose stderr yt-dlp.
fn analyze_stderr(stderr: &str) -> StderrAnalysis {
    let mut out = StderrAnalysis::default();
    let mut attempted_set = BTreeSet::new();
    let mut issue_set = BTreeSet::new();
    let mut pot_set = BTreeSet::new();
    let mut sabr_set = BTreeSet::new();

    for raw in stderr.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();

        if lower.contains("running quickjs:")
            || lower.contains("solving js challenges using quickjs")
        {
            out.qjs_invoked = true;
        }
        if lower.contains("saving youtube-sigfuncs") {
            out.cache_saved = true;
        }
        if lower.contains("loading youtube-sigfuncs") {
            out.cache_loaded = true;
        }

        // Формат yt-dlp: `[youtube] <id>: Downloading <client> player API JSON`
        if let Some(idx) = line.find("Downloading ") {
            let rest = &line[idx + "Downloading ".len()..];
            if let Some(client) = rest.strip_suffix(" player API JSON") {
                let c = client.trim();
                if !c.is_empty() && attempted_set.insert(c.to_string()) {
                    out.clients_attempted.push(c.to_string());
                }
            }
        }

        if let Some(idx) = line.find("Detected a ") {
            if let Some(for_idx) = line[idx..].find(" ad for ") {
                let client = line[idx + for_idx + " ad for ".len()..].trim();
                let note = format!("{client} (ad)");
                if issue_set.insert(note.clone()) {
                    out.clients_with_issues.push(note);
                }
            }
        }

        if lower.contains("sabr") {
            let safe = redact_sensitive(line);
            if sabr_set.insert(safe.clone()) {
                out.sabr_notes.push(safe);
            }
            if let Some(client) = extract_client_from_warning(line) {
                let note = format!("{client} (SABR)");
                if issue_set.insert(note.clone()) {
                    out.clients_with_issues.push(note);
                }
            }
        }

        let is_pot_boilerplate = lower.contains("po token providers: none")
            || lower.contains("po token cache providers:")
            || lower.contains("po token cache spec providers:");
        if (lower.contains("po token") || lower.contains("gvs po")) && !is_pot_boilerplate {
            let safe = redact_sensitive(line);
            if pot_set.insert(safe.clone()) {
                out.pot_notes.push(safe);
            }
            if let Some(client) = extract_client_from_warning(line) {
                let note = format!("{client} (PO Token)");
                if issue_set.insert(note.clone()) {
                    out.clients_with_issues.push(note);
                }
            }
        }

        if line.starts_with("WARNING:") {
            out.warnings.push(redact_sensitive(line));
        } else if line.starts_with("ERROR:") {
            out.errors.push(redact_sensitive(line));
        }
    }

    out
}

fn extract_client_from_warning(line: &str) -> Option<String> {
    // Например: `WARNING: [youtube] id: android_vr client https formats require...`
    // или `Some ios client https formats have been skipped...`
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[1] == "client" {
            let name = pair[0].trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if !name.is_empty() && name != "the" && name != "this" {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn parse_format(v: &Value) -> Option<SelectedFormat> {
    let url = v.get("url")?.as_str()?.to_string();
    if url.is_empty() {
        return None;
    }
    let format_id = v.get("format_id")?.as_str()?.to_string();
    let protocol = v
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ext = v
        .get("ext")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let vcodec = v
        .get("vcodec")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_string();
    let acodec = v
        .get("acodec")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_string();
    let width = v.get("width").and_then(Value::as_u64);
    let height = v.get("height").and_then(Value::as_u64);
    let fps = v.get("fps").and_then(Value::as_f64);
    let tbr_kbps = v
        .get("tbr")
        .and_then(Value::as_f64)
        .or_else(|| v.get("abr").and_then(Value::as_f64))
        .or_else(|| v.get("vbr").and_then(Value::as_f64));

    let mut headers = Vec::new();
    if let Some(obj) = v.get("http_headers").and_then(Value::as_object) {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                headers.push((k.clone(), s.to_string()));
            }
        }
    }

    Some(SelectedFormat {
        format_id,
        protocol,
        ext,
        vcodec,
        acodec,
        width,
        height,
        fps,
        tbr_kbps,
        url,
        headers,
    })
}

struct FormatSelection {
    best_avc1_dash: Option<SelectedFormat>,
    best_mp4a_dash: Option<SelectedFormat>,
    itag18: Option<SelectedFormat>,
    has_av01: bool,
    has_hls_avc1: bool,
}

fn select_formats(info: &Value) -> FormatSelection {
    let mut best_avc1: Option<SelectedFormat> = None;
    let mut best_mp4a: Option<SelectedFormat> = None;
    let mut itag18: Option<SelectedFormat> = None;
    let mut has_av01 = false;
    let mut has_hls_avc1 = false;

    let Some(formats) = info.get("formats").and_then(Value::as_array) else {
        return FormatSelection {
            best_avc1_dash: None,
            best_mp4a_dash: None,
            itag18: None,
            has_av01: false,
            has_hls_avc1: false,
        };
    };

    for raw in formats {
        let Some(fmt) = parse_format(raw) else {
            continue;
        };

        if fmt.vcodec.starts_with("av01") {
            has_av01 = true;
        }
        if fmt.vcodec.starts_with("avc1") && fmt.protocol.contains("m3u8") {
            has_hls_avc1 = true;
        }

        if fmt.format_id == "18" && fmt.protocol == "https" {
            itag18 = Some(fmt.clone());
        }

        // DASH video: https, avc1, video-only (acodec == "none"), <= 720p.
        // Для вертикальных роликов (например 720x1280) проверяем короткую сторону <= 720 и длинную <= 1280.
        if fmt.protocol == "https" && fmt.vcodec.starts_with("avc1") && fmt.acodec == "none" {
            let (w, h) = (fmt.width.unwrap_or(0), fmt.height.unwrap_or(0));
            let short_side = w.min(h);
            let long_side = w.max(h);
            let fits_720p = if w > 0 && h > 0 {
                short_side <= 720 && long_side <= 1280
            } else {
                h > 0 && h <= 720
            };
            if fits_720p {
                let replace = match &best_avc1 {
                    None => true,
                    Some(prev) => {
                        let prev_key = (
                            prev.width.unwrap_or(0).min(prev.height.unwrap_or(0)),
                            prev.fps.unwrap_or(0.0).round() as u64,
                            prev.tbr_kbps.unwrap_or(0.0).round() as u64,
                        );
                        let cur_key = (
                            short_side,
                            fmt.fps.unwrap_or(0.0).round() as u64,
                            fmt.tbr_kbps.unwrap_or(0.0).round() as u64,
                        );
                        cur_key > prev_key
                    }
                };
                if replace {
                    best_avc1 = Some(fmt.clone());
                }
            }
        }

        // DASH audio: https, mp4a, audio-only (vcodec == "none"). Предпочитаем стандартный (не -drc) при равном битрейте.
        if fmt.protocol == "https" && fmt.acodec.starts_with("mp4a") && fmt.vcodec == "none" {
            let replace = match &best_mp4a {
                None => true,
                Some(prev) => {
                    let prev_non_drc = !prev.format_id.contains("drc");
                    let cur_non_drc = !fmt.format_id.contains("drc");
                    let prev_key = (
                        prev.tbr_kbps.unwrap_or(0.0).round() as u64,
                        prev_non_drc as u8,
                    );
                    let cur_key = (
                        fmt.tbr_kbps.unwrap_or(0.0).round() as u64,
                        cur_non_drc as u8,
                    );
                    cur_key > prev_key
                }
            };
            if replace {
                best_mp4a = Some(fmt);
            }
        }
    }

    FormatSelection {
        best_avc1_dash: best_avc1,
        best_mp4a_dash: best_mp4a,
        itag18,
        has_av01,
        has_hls_avc1,
    }
}

fn build_http_client() -> Result<reqwest::Client, String> {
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
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .timeout(HTTP_REQUEST_TIMEOUT)
        .pool_max_idle_per_host(4)
        .build()
        .map_err(|e| format!("reqwest client build failed: {e}"))
}

async fn download_prefix(
    client: &reqwest::Client,
    role: &'static str,
    fmt: &SelectedFormat,
    max_bytes: usize,
) -> DownloadResult {
    let mut headers = HeaderMap::new();
    for (k, v) in &fmt.headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    if max_bytes > 0 {
        let range_val = format!("bytes=0-{}", max_bytes - 1);
        if let Ok(hv) = HeaderValue::from_str(&range_val) {
            headers.insert(RANGE, hv);
        }
    }

    let started = Instant::now();
    let resp = match client.get(&fmt.url).headers(headers).send().await {
        Ok(r) => r,
        Err(e) => {
            return DownloadResult {
                role,
                format_id: fmt.format_id.clone(),
                status: "ERR".to_string(),
                bytes: 0,
                elapsed_ms: started.elapsed().as_millis(),
                speed_kbps: 0.0,
                error: Some(e.to_string()),
            };
        }
    };

    let status_code = resp.status().as_u16();
    if status_code != 200 && status_code != 206 {
        return DownloadResult {
            role,
            format_id: fmt.format_id.clone(),
            status: status_code.to_string(),
            bytes: 0,
            elapsed_ms: started.elapsed().as_millis(),
            speed_kbps: 0.0,
            error: Some(format!("HTTP {status_code}")),
        };
    }

    let mut total = 0usize;
    let mut resp = resp;
    while total < max_bytes {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                total = total.saturating_add(chunk.len()).min(max_bytes);
            }
            Ok(None) => break,
            Err(e) => {
                let ms = started.elapsed().as_millis();
                return DownloadResult {
                    role,
                    format_id: fmt.format_id.clone(),
                    status: format!("{status_code}/ERR"),
                    bytes: total,
                    elapsed_ms: ms,
                    speed_kbps: calc_kbps(total, ms),
                    error: Some(e.to_string()),
                };
            }
        }
    }

    let ms = started.elapsed().as_millis();
    DownloadResult {
        role,
        format_id: fmt.format_id.clone(),
        status: status_code.to_string(),
        bytes: total,
        elapsed_ms: ms,
        speed_kbps: calc_kbps(total, ms),
        error: None,
    }
}

fn calc_kbps(bytes: usize, elapsed_ms: u128) -> f64 {
    if elapsed_ms == 0 {
        return 0.0;
    }
    (bytes as f64 / 1024.0) / (elapsed_ms as f64 / 1000.0)
}

fn bench_startup(label: &str, exe: &Path, args: &[&str]) -> Result<StartupStats, String> {
    let mut samples = Vec::with_capacity(STARTUP_RUNS);
    let mut version = String::new();
    for _ in 0..STARTUP_RUNS {
        let t0 = Instant::now();
        let out = Command::new(exe)
            .args(args)
            .output()
            .map_err(|e| format!("failed to run {}: {e}", exe.display()))?;
        let ms = t0.elapsed().as_millis();
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "{} exited with {}: {}",
                exe.display(),
                out.status,
                err.trim()
            ));
        }
        if version.is_empty() {
            version = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        samples.push(ms);
    }

    let mut sorted = samples.clone();
    sorted.sort_unstable();
    let min_ms = sorted[0];
    let median_ms = sorted[sorted.len() / 2];
    let max_ms = *sorted.last().unwrap_or(&0);

    Ok(StartupStats {
        label: label.to_string(),
        version,
        samples_ms: samples,
        min_ms,
        median_ms,
        max_ms,
    })
}

fn invoke_ytdlp(
    ytdlp: &Path,
    qjs: &Path,
    cache_dir: &Path,
    cookies: Option<&Path>,
    extractor_args: &[String],
    video_id: &str,
) -> Result<(Option<i32>, u128, String, String), String> {
    let mut cmd = Command::new(ytdlp);
    cmd.current_dir(cache_dir);
    let qjs_arg = format!("quickjs:{}", qjs.display());
    cmd.args(["-J", "-v", "--no-playlist", "--cache-dir"]);
    cmd.arg(cache_dir);
    cmd.args(["--js-runtimes", &qjs_arg]);
    if let Some(c) = cookies {
        cmd.arg("--cookies").arg(c);
    }
    for ea in extractor_args {
        cmd.arg("--extractor-args").arg(ea);
    }
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));

    let t0 = Instant::now();
    let output = cmd
        .output()
        .map_err(|e| format!("failed to execute {}: {e}", ytdlp.display()))?;
    let elapsed_ms = t0.elapsed().as_millis();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((output.status.code(), elapsed_ms, stdout, stderr))
}

fn format_short_desc(fmt: &Option<SelectedFormat>) -> String {
    match fmt {
        None => "—".to_string(),
        Some(f) => {
            let res = match (f.width, f.height) {
                (Some(w), Some(h)) => format!("{w}x{h}"),
                (_, Some(h)) => format!("{h}p"),
                _ => String::new(),
            };
            let fps = f
                .fps
                .map(|v| format!("@{}fps", v.round() as u64))
                .unwrap_or_default();
            let br = f
                .tbr_kbps
                .map(|v| format!(" {:.0}k", v))
                .unwrap_or_default();
            if res.is_empty() {
                format!("{} ({}{})", f.format_id, f.acodec, br)
            } else {
                format!("{} ({}{}{})", f.format_id, res, fps, br)
            }
        }
    }
}

fn render_markdown(
    opts: &ProbeOptions,
    mode_name: &str,
    startup: &[StartupStats],
    results: &[VideoProbeResult],
) -> String {
    let mut md = String::new();
    md.push_str(&format!(
        "# yt-dlp probe: {} ({})\n\n",
        opts.label, mode_name
    ));
    if !opts.extractor_args.is_empty() {
        md.push_str(&format!(
            "- Extractor args: `{}`\n",
            opts.extractor_args.join(" ")
        ));
    }
    md.push_str(&format!("- yt-dlp: `{}`\n", opts.ytdlp_unpacked.display()));
    md.push_str(&format!("- qjs: `{}`\n\n", opts.qjs_path.display()));

    if !startup.is_empty() {
        md.push_str("## Время старта (`--version`, 5 прогонов)\n\n");
        md.push_str("| Бинарник | Версия | Мин (мс) | Медиана (мс) | Макс (мс) | Прогоны (мс) |\n");
        md.push_str("|---|---|---:|---:|---:|---|\n");
        for s in startup {
            let samples: Vec<String> = s.samples_ms.iter().map(u128::to_string).collect();
            md.push_str(&format!(
                "| {} | `{}` | {} | **{}** | {} | {} |\n",
                s.label,
                s.version,
                s.min_ms,
                s.median_ms,
                s.max_ms,
                samples.join(", ")
            ));
        }
        md.push('\n');
    }

    let ok_count = results.iter().filter(|r| r.exit_code == Some(0)).count();
    let expected_err_count = results
        .iter()
        .filter(|r| r.entry.expect_error_no_cookies)
        .count();
    let avc_count = results
        .iter()
        .filter(|r| r.best_avc1_dash.is_some())
        .count();
    let mp4a_count = results
        .iter()
        .filter(|r| r.best_mp4a_dash.is_some())
        .count();
    let itag18_count = results.iter().filter(|r| r.itag18.is_some()).count();
    let dl_total: usize = results.iter().map(|r| r.downloads.len()).sum();
    let dl_403: usize = results
        .iter()
        .flat_map(|r| &r.downloads)
        .filter(|d| d.status == "403")
        .count();
    let dl_ok: usize = results
        .iter()
        .flat_map(|r| &r.downloads)
        .filter(|d| (d.status == "200" || d.status == "206") && d.error.is_none())
        .count();

    let mut cold_ok: Vec<u128> = results
        .iter()
        .filter(|r| r.exit_code == Some(0))
        .map(|r| r.cold_ms)
        .collect();
    cold_ok.sort_unstable();
    let mut warm_ok: Vec<u128> = results
        .iter()
        .filter(|r| r.exit_code == Some(0))
        .filter_map(|r| r.warm_ms)
        .collect();
    warm_ok.sort_unstable();

    let cold_med = cold_ok.get(cold_ok.len() / 2).copied().unwrap_or(0);
    let warm_med = warm_ok.get(warm_ok.len() / 2).copied().unwrap_or(0);

    md.push_str("## Сводка\n\n");
    md.push_str(&format!(
        "- Всего видео: **{}** (успешно извлечено: **{}**, ожидаемо недоступны без cookies/geo: **{}**)\n",
        results.len(),
        ok_count,
        expected_err_count
    ));
    md.push_str(&format!(
        "- Медиана извлечения (успешные): холодный кэш **{:.2} с** ({cold_med} мс), тёплый кэш **{:.2} с** ({warm_med} мс)\n",
        cold_med as f64 / 1000.0,
        warm_med as f64 / 1000.0
    ));
    md.push_str(&format!(
        "- Форматы (среди {} успешных): `avc1 <= 720p https` DASH = **{avc_count}/{ok_count}**, `mp4a https` = **{mp4a_count}/{ok_count}**, `itag 18` = **{itag18_count}/{ok_count}**\n",
        ok_count
    ));
    md.push_str(&format!(
        "- Загрузка первых 2 МБ: успешно **{dl_ok}/{dl_total}**, HTTP 403 = **{dl_403}**\n\n"
    ));

    md.push_str("## Таблица по видео\n\n");
    md.push_str("| ID | Категория | Статус | Холод (с) | Тепло (с) | qjs (х/т) | Клиенты | avc1 ≤720p https | mp4a https | itag 18 | 2 МБ (статус / КБ/с) | PO Token / SABR / Ошибка |\n");
    md.push_str("|---|---|---|---:|---:|---|---|---|---|---|---|---|\n");

    for r in results {
        let status = match r.exit_code {
            Some(0) => "OK".to_string(),
            Some(c) => format!("ERR({c})"),
            None => "SIG".to_string(),
        };
        let cold_s = format!("{:.2}", r.cold_ms as f64 / 1000.0);
        let warm_s = r
            .warm_ms
            .map(|m| format!("{:.2}", m as f64 / 1000.0))
            .unwrap_or_else(|| "—".to_string());
        let qjs_col = format!(
            "{}/{}",
            if r.cold_qjs { "да" } else { "нет" },
            match r.warm_qjs {
                Some(true) => "да",
                Some(false) => "нет",
                None => "—",
            }
        );
        let mut clients = r.clients_attempted.join(", ");
        if !r.clients_with_issues.is_empty() {
            clients.push_str(&format!(" [{}]", r.clients_with_issues.join("; ")));
        }
        if clients.is_empty() {
            clients = "—".to_string();
        }

        let dl_col = if r.downloads.is_empty() {
            "—".to_string()
        } else {
            r.downloads
                .iter()
                .map(|d| {
                    format!(
                        "{}({}): {} {:.0}KB {:.0}KB/s",
                        d.role,
                        d.format_id,
                        d.status,
                        d.bytes as f64 / 1024.0,
                        d.speed_kbps
                    )
                })
                .collect::<Vec<_>>()
                .join("<br>")
        };

        let mut notes = Vec::new();
        if !r.pot_notes.is_empty() {
            notes.push(format!("POT: {}", r.pot_notes.len()));
        }
        if !r.sabr_notes.is_empty() {
            notes.push(format!("SABR: {}", r.sabr_notes.len()));
        }
        if let Some(first_err) = r.errors.first() {
            let short = first_err.chars().take(80).collect::<String>();
            notes.push(short.replace('|', "/"));
        }
        let notes_col = if notes.is_empty() {
            "нет".to_string()
        } else {
            notes.join("; ")
        };

        md.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.entry.id,
            r.entry.category,
            status,
            cold_s,
            warm_s,
            qjs_col,
            clients.replace('|', "/"),
            format_short_desc(&r.best_avc1_dash),
            format_short_desc(&r.best_mp4a_dash),
            format_short_desc(&r.itag18),
            dl_col,
            notes_col,
        ));
    }

    md
}

pub fn run_probe(opts: &ProbeOptions) -> Result<(), String> {
    if !opts.ytdlp_unpacked.exists() {
        return Err(format!(
            "yt-dlp unpacked binary not found at {}",
            opts.ytdlp_unpacked.display()
        ));
    }
    if !opts.qjs_path.exists() {
        return Err(format!("qjs.exe not found at {}", opts.qjs_path.display()));
    }

    let toml_text = fs::read_to_string(&opts.videos_path)
        .map_err(|e| format!("failed to read {}: {e}", opts.videos_path.display()))?;
    let mut videos = parse_videos_toml(&toml_text)?;
    if let Some(limit) = opts.limit {
        videos.truncate(limit);
    }
    if videos.is_empty() {
        return Err("no videos in videos.toml".to_string());
    }

    fs::create_dir_all(&opts.out_dir)
        .map_err(|e| format!("failed to create {}: {e}", opts.out_dir.display()))?;

    let mut startup_stats = Vec::new();
    if !opts.skip_startup {
        println!("ytdlp-probe: benchmarking startup ({STARTUP_RUNS} runs each)...");
        let s_unpacked = bench_startup("yt-dlp unpacked", &opts.ytdlp_unpacked, &["--version"])?;
        println!(
            "  unpacked: version={} min={}ms median={}ms max={}ms",
            s_unpacked.version, s_unpacked.min_ms, s_unpacked.median_ms, s_unpacked.max_ms
        );
        startup_stats.push(s_unpacked);

        if let Some(onefile) = &opts.ytdlp_onefile {
            if onefile.exists() {
                let s_onefile = bench_startup("yt-dlp onefile", onefile, &["--version"])?;
                println!(
                    "  onefile:  version={} min={}ms median={}ms max={}ms",
                    s_onefile.version, s_onefile.min_ms, s_onefile.median_ms, s_onefile.max_ms
                );
                startup_stats.push(s_onefile);
            }
        }

        let s_qjs = bench_startup("qjs.exe (x86)", &opts.qjs_path, &["--version"])?;
        println!(
            "  qjs.exe:  version={} min={}ms median={}ms max={}ms",
            s_qjs.version, s_qjs.min_ms, s_qjs.median_ms, s_qjs.max_ms
        );
        startup_stats.push(s_qjs);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("xtask-probe-net")
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime failed: {e}"))?;
    let http = build_http_client()?;

    let mut modes: Vec<(&str, Option<&Path>)> = vec![("no-cookies", None)];
    if let Some(cookies) = &opts.cookies_path {
        modes.push(("with-cookies", Some(cookies.as_path())));
    }

    let work_cache = opts.out_dir.join("_cache_tmp");

    for (mode_name, cookies) in modes {
        println!(
            "ytdlp-probe: starting pass '{}' ({} videos, label={})...",
            mode_name,
            videos.len(),
            opts.label
        );
        let mut results = Vec::with_capacity(videos.len());

        for (idx, entry) in videos.iter().enumerate() {
            println!(
                "[{}/{}] {} ({}) ...",
                idx + 1,
                videos.len(),
                entry.id,
                entry.category
            );

            // 1. Холодный кэш: полностью очищаем каталог кэша перед запуском.
            let _ = fs::remove_dir_all(&work_cache);
            fs::create_dir_all(&work_cache)
                .map_err(|e| format!("failed to create {}: {e}", work_cache.display()))?;

            let (cold_code, cold_ms, cold_stdout, cold_stderr) = invoke_ytdlp(
                &opts.ytdlp_unpacked,
                &opts.qjs_path,
                &work_cache,
                cookies,
                &opts.extractor_args,
                &entry.id,
            )?;
            let cold_meta = analyze_stderr(&cold_stderr);

            // 2. Тёплый кэш: повторяем сразу с тем же `work_cache`, если холодный запуск успешен.
            let (warm_ms, warm_qjs, warm_cache_loaded, active_stdout, active_meta) =
                if !opts.skip_warm && cold_code == Some(0) {
                    let (w_code, w_ms, w_stdout, w_stderr) = invoke_ytdlp(
                        &opts.ytdlp_unpacked,
                        &opts.qjs_path,
                        &work_cache,
                        cookies,
                        &opts.extractor_args,
                        &entry.id,
                    )?;
                    let w_meta = analyze_stderr(&w_stderr);
                    let use_stdout = if w_code == Some(0) && !w_stdout.trim().is_empty() {
                        w_stdout
                    } else {
                        cold_stdout
                    };
                    (
                        Some(w_ms),
                        Some(w_meta.qjs_invoked),
                        Some(w_meta.cache_loaded),
                        use_stdout,
                        cold_meta,
                    )
                } else {
                    (None, None, None, cold_stdout, cold_meta)
                };

            let mut title = String::new();
            let mut duration_sec = None;
            let mut selection = FormatSelection {
                best_avc1_dash: None,
                best_mp4a_dash: None,
                itag18: None,
                has_av01: false,
                has_hls_avc1: false,
            };

            if cold_code == Some(0) && !active_stdout.trim().is_empty() {
                if let Ok(parsed) = serde_json::from_str::<Value>(&active_stdout) {
                    title = parsed
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    duration_sec = parsed.get("duration").and_then(Value::as_u64);
                    selection = select_formats(&parsed);
                }
            }

            // 3. Проверка загрузки первых 2 МБ выбранных форматов (нет ли HTTP 403 / троттлинга).
            let mut downloads = Vec::new();
            let mut targets: Vec<(&'static str, &SelectedFormat)> = Vec::new();
            if let Some(ref f) = selection.best_avc1_dash {
                targets.push(("avc1", f));
            }
            if let Some(ref f) = selection.best_mp4a_dash {
                targets.push(("mp4a", f));
            }
            if let Some(ref f) = selection.itag18 {
                targets.push(("18", f));
            }

            for (role, fmt) in targets {
                let dl = rt.block_on(download_prefix(&http, role, fmt, opts.download_bytes));
                downloads.push(dl);
            }

            let dl_summary = downloads
                .iter()
                .map(|d| format!("{}={}({:.0}KB/s)", d.role, d.status, d.speed_kbps))
                .collect::<Vec<_>>()
                .join(" ");
            println!(
                "  rc={:?} cold={:.2}s warm={} qjs={} avc1={} mp4a={} i18={} dl=[{}]",
                cold_code,
                cold_ms as f64 / 1000.0,
                warm_ms
                    .map(|m| format!("{:.2}s", m as f64 / 1000.0))
                    .unwrap_or_else(|| "-".to_string()),
                active_meta.qjs_invoked,
                selection
                    .best_avc1_dash
                    .as_ref()
                    .map(|f| f.format_id.as_str())
                    .unwrap_or("-"),
                selection
                    .best_mp4a_dash
                    .as_ref()
                    .map(|f| f.format_id.as_str())
                    .unwrap_or("-"),
                selection
                    .itag18
                    .as_ref()
                    .map(|f| f.format_id.as_str())
                    .unwrap_or("-"),
                dl_summary
            );

            results.push(VideoProbeResult {
                entry: entry.clone(),
                exit_code: cold_code,
                cold_ms,
                warm_ms,
                cold_qjs: active_meta.qjs_invoked,
                warm_qjs,
                warm_cache_loaded,
                title,
                duration_sec,
                clients_attempted: active_meta.clients_attempted,
                clients_with_issues: active_meta.clients_with_issues,
                best_avc1_dash: selection.best_avc1_dash,
                best_mp4a_dash: selection.best_mp4a_dash,
                itag18: selection.itag18,
                has_av01: selection.has_av01,
                has_hls_avc1: selection.has_hls_avc1,
                pot_notes: active_meta.pot_notes,
                sabr_notes: active_meta.sabr_notes,
                warnings: active_meta.warnings,
                errors: active_meta.errors,
                downloads,
            });
        }

        let _ = fs::remove_dir_all(&work_cache);

        let stem = format!("{}-{mode_name}", opts.label);
        let md_path = opts.out_dir.join(format!("{stem}.md"));
        let json_path = opts.out_dir.join(format!("{stem}.json"));

        let md = render_markdown(opts, mode_name, &startup_stats, &results);
        fs::write(&md_path, md)
            .map_err(|e| format!("failed to write {}: {e}", md_path.display()))?;

        let json_doc = serialize_results_json(opts, mode_name, &startup_stats, &results);
        let json_pretty = serde_json::to_string_pretty(&json_doc)
            .map_err(|e| format!("json serialize failed: {e}"))?;
        fs::write(&json_path, json_pretty)
            .map_err(|e| format!("failed to write {}: {e}", json_path.display()))?;

        println!(
            "ytdlp-probe: saved {} and {}",
            md_path.display(),
            json_path.display()
        );
    }

    Ok(())
}

fn format_to_json(f: &SelectedFormat) -> Value {
    // URL не сохраняем в отчёт, чтобы не хранить временные подписи/параметры.
    json!({
        "format_id": f.format_id,
        "protocol": f.protocol,
        "ext": f.ext,
        "vcodec": f.vcodec,
        "acodec": f.acodec,
        "width": f.width,
        "height": f.height,
        "fps": f.fps,
        "tbr_kbps": f.tbr_kbps,
    })
}

fn serialize_results_json(
    opts: &ProbeOptions,
    mode_name: &str,
    startup: &[StartupStats],
    results: &[VideoProbeResult],
) -> Value {
    let startup_json: Vec<Value> = startup
        .iter()
        .map(|s| {
            json!({
                "label": s.label,
                "version": s.version,
                "samples_ms": s.samples_ms,
                "min_ms": s.min_ms,
                "median_ms": s.median_ms,
                "max_ms": s.max_ms,
            })
        })
        .collect();

    let videos_json: Vec<Value> = results
        .iter()
        .map(|r| {
            let dls: Vec<Value> = r
                .downloads
                .iter()
                .map(|d| {
                    json!({
                        "role": d.role,
                        "format_id": d.format_id,
                        "status": d.status,
                        "bytes": d.bytes,
                        "elapsed_ms": d.elapsed_ms,
                        "speed_kbps": d.speed_kbps,
                        "error": d.error,
                    })
                })
                .collect();
            json!({
                "id": r.entry.id,
                "category": r.entry.category,
                "note": r.entry.note,
                "expect_error_no_cookies": r.entry.expect_error_no_cookies,
                "exit_code": r.exit_code,
                "cold_ms": r.cold_ms,
                "warm_ms": r.warm_ms,
                "cold_qjs": r.cold_qjs,
                "warm_qjs": r.warm_qjs,
                "warm_cache_loaded": r.warm_cache_loaded,
                "title": r.title,
                "duration_sec": r.duration_sec,
                "clients_attempted": r.clients_attempted,
                "clients_with_issues": r.clients_with_issues,
                "best_avc1_dash": r.best_avc1_dash.as_ref().map(format_to_json),
                "best_mp4a_dash": r.best_mp4a_dash.as_ref().map(format_to_json),
                "itag18": r.itag18.as_ref().map(format_to_json),
                "has_av01": r.has_av01,
                "has_hls_avc1": r.has_hls_avc1,
                "pot_notes": r.pot_notes,
                "sabr_notes": r.sabr_notes,
                "warnings": r.warnings,
                "errors": r.errors,
                "downloads": dls,
            })
        })
        .collect();

    json!({
        "label": opts.label,
        "mode": mode_name,
        "extractor_args": opts.extractor_args,
        "startup": startup_json,
        "videos": videos_json,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_videos_toml_entries() {
        let sample = r#"
# comment
[[video]]
id = "dQw4w9WgXcQ"
category = "music"
note = "Test \"quoted\""

[[video]]
id = "07FYdnEawAQ"
category = "age_restricted"
note = "18+"
expect_error_no_cookies = true
"#;
        let items = parse_videos_toml(sample).expect("parse toml");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "dQw4w9WgXcQ");
        assert_eq!(items[0].note, "Test \"quoted\"");
        assert!(!items[0].expect_error_no_cookies);
        assert_eq!(items[1].id, "07FYdnEawAQ");
        assert!(items[1].expect_error_no_cookies);
    }

    #[test]
    fn analyzes_ytdlp_stderr_clients_pot_sabr_and_qjs() {
        let stderr = "\
[debug] [youtube] [pot] PO Token Providers: none
[youtube] dQw4w9WgXcQ: Downloading tv samsung player API JSON
[debug] [youtube] dQw4w9WgXcQ: Detected a 6s ad for tv_samsung
[youtube] dQw4w9WgXcQ: Downloading visionos player API JSON
[debug] Loading youtube-sigfuncs.fa0822aa-tcl-105 from cache
[youtube] [jsc:quickjs] Solving JS challenges using quickjs
WARNING: [youtube] dQw4w9WgXcQ: android_vr client https formats require a GVS PO Token which was not provided.
WARNING: [youtube] dQw4w9WgXcQ: Some ios client https formats have been skipped. SABR-only streaming experiment.
";
        let a = analyze_stderr(stderr);
        assert!(a.qjs_invoked);
        assert!(a.cache_loaded);
        assert_eq!(a.clients_attempted, vec!["tv samsung", "visionos"]);
        assert_eq!(a.pot_notes.len(), 1);
        assert_eq!(a.sabr_notes.len(), 1);
        assert!(a
            .clients_with_issues
            .iter()
            .any(|s| s.contains("tv_samsung")));
        assert!(a
            .clients_with_issues
            .iter()
            .any(|s| s.contains("android_vr")));
        assert!(a.clients_with_issues.iter().any(|s| s.contains("ios")));
    }

    #[test]
    fn selects_best_720p_avc1_mp4a_and_itag18() {
        let doc = json!({
            "formats": [
                {"format_id": "18", "protocol": "https", "ext": "mp4", "vcodec": "avc1.42001E", "acodec": "mp4a.40.2", "width": 640, "height": 360, "fps": 30, "url": "https://ex/18"},
                {"format_id": "136", "protocol": "https", "ext": "mp4", "vcodec": "avc1.4D401F", "acodec": "none", "width": 1280, "height": 720, "fps": 30, "tbr": 1500.0, "url": "https://ex/136"},
                {"format_id": "137", "protocol": "https", "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "width": 1920, "height": 1080, "fps": 30, "tbr": 3000.0, "url": "https://ex/137"},
                {"format_id": "140", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.0, "url": "https://ex/140"},
                {"format_id": "140-drc", "protocol": "https", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.0, "url": "https://ex/140drc"},
                {"format_id": "398", "protocol": "https", "ext": "mp4", "vcodec": "av01.0.05M.08", "acodec": "none", "width": 1280, "height": 720, "url": "https://ex/398"}
            ]
        });
        let sel = select_formats(&doc);
        assert_eq!(sel.best_avc1_dash.unwrap().format_id, "136");
        assert_eq!(sel.best_mp4a_dash.unwrap().format_id, "140");
        assert_eq!(sel.itag18.unwrap().format_id, "18");
        assert!(sel.has_av01);
    }
}
