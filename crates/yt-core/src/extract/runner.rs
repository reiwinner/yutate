//! Запуск yt-dlp: двухступенчатое извлечение (D-020), таймауты, кэш, классификация ошибок.
//!
//! API блокирующий: вызывать из фоновой задачи (`tokio::task::spawn_blocking`), не из UI-потока.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::formats::{parse_ytdlp_json, CodecCaps, PlayableStreams};

/// Запас до истечения ссылок, после которого извлекаем заново.
const FRESH_MARGIN_SECS: u64 = 15 * 60;
const MAX_CACHE_ENTRIES: usize = 32;
/// Лимит вывода yt-dlp (JSON одного видео ~0,5–1 МБ).
const MAX_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct ExtractorConfig {
    /// `…\tools\yt-dlp\yt-dlp_x86.exe` (распакованная сборка `yt-dlp_win_x86.zip`).
    pub ytdlp_exe: PathBuf,
    /// `…\tools\qjs.exe`.
    pub qjs_exe: PathBuf,
    /// Рабочий каталог процесса: `%LOCALAPPDATA%\Yutate\tmp` (иначе yt-dlp падает в system32, 0.3).
    pub work_dir: PathBuf,
    /// `%LOCALAPPDATA%\Yutate\yt-dlp-cache`.
    pub cache_dir: PathBuf,
    /// Файл cookies (Фаза 3). Без входа — `None`.
    pub cookies: Option<PathBuf>,
    pub fast_timeout: Duration,
    pub full_timeout: Duration,
}

impl ExtractorConfig {
    /// Таймауты с запасом под Atom: быстрый путь ~4 с в ВМ, полный ~38 с (0.3).
    pub fn with_paths(
        ytdlp_exe: PathBuf,
        qjs_exe: PathBuf,
        work_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            ytdlp_exe,
            qjs_exe,
            work_dir,
            cache_dir,
            cookies: None,
            fast_timeout: Duration::from_secs(45),
            full_timeout: Duration::from_secs(180),
        }
    }
}

/// Ступень извлечения (D-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// `player_client=visionos` без QuickJS.
    Fast,
    /// Клиенты по умолчанию + QuickJS.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractErrorKind {
    /// yt-dlp или qjs не найдены рядом с программой.
    EngineMissing,
    /// yt-dlp упал / не запускается (нет UCRT, сломанное обновление) — предложить обновить движок.
    EngineBroken,
    Timeout,
    Network,
    AgeRestricted,
    GeoBlocked,
    /// Удалено, приватное, недоступно.
    Unavailable,
    /// Нашлись форматы, но ни один не проигрывается на этой машине.
    NoPlayableFormats,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractError {
    pub kind: ExtractErrorKind,
    /// Для лога (последние строки stderr), без cookies.
    pub detail: String,
}

impl ExtractError {
    fn new(kind: ExtractErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// Ключ строки в таблице локализации.
    pub fn l10n_key(&self) -> &'static str {
        match self.kind {
            ExtractErrorKind::EngineMissing => "error_engine_missing",
            ExtractErrorKind::EngineBroken => "error_engine_broken",
            ExtractErrorKind::Timeout => "error_extract_timeout",
            ExtractErrorKind::Network => "error_network",
            ExtractErrorKind::AgeRestricted => "error_age_restricted",
            ExtractErrorKind::GeoBlocked => "error_geo_blocked",
            ExtractErrorKind::Unavailable => "error_video_unavailable",
            ExtractErrorKind::NoPlayableFormats => "error_no_playable_formats",
            ExtractErrorKind::Other => "error_extract_generic",
        }
    }

    /// Имеет ли смысл предложить «Обновить видеодвижок».
    pub fn suggests_engine_update(&self) -> bool {
        matches!(
            self.kind,
            ExtractErrorKind::EngineBroken
                | ExtractErrorKind::NoPlayableFormats
                | ExtractErrorKind::Other
        )
    }
}

/// Аргументы командной строки yt-dlp для ступени (без имени программы).
pub fn build_args(cfg: &ExtractorConfig, stage: Stage, video_id: &str) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        "-J".into(),
        "--no-playlist".into(),
        "--ignore-config".into(),
        "--no-progress".into(),
        "--socket-timeout".into(),
        "15".into(),
        "--cache-dir".into(),
        cfg.cache_dir.clone().into_os_string(),
    ];
    let mut qjs = OsString::from("quickjs:");
    qjs.push(cfg.qjs_exe.as_os_str());
    a.push("--js-runtimes".into());
    a.push(qjs);
    a.push("--extractor-args".into());
    a.push(match stage {
        // android_vr не добавлять: его itag 18 отдаёт 403 (0.3).
        Stage::Fast => "youtube:player_client=visionos;skip=hls".into(),
        Stage::Full => "youtube:skip=hls".into(),
    });
    if let Some(c) = &cfg.cookies {
        a.push("--cookies".into());
        a.push(c.clone().into_os_string());
    }
    a.push("--".into());
    a.push(format!("https://www.youtube.com/watch?v={video_id}").into());
    a
}

/// Классификация ошибки по stderr yt-dlp.
pub fn classify_stderr(stderr: &str) -> ExtractErrorKind {
    let s = stderr.to_ascii_lowercase();
    if s.contains("confirm your age")
        || s.contains("age-restricted")
        || s.contains("inappropriate for some users")
    {
        ExtractErrorKind::AgeRestricted
    } else if s.contains("available in your country")
        || s.contains("geo restrict")
        || s.contains("blocked it in your country")
    {
        ExtractErrorKind::GeoBlocked
    } else if s.contains("private video")
        || s.contains("video unavailable")
        || s.contains("video is unavailable")
        || s.contains("has been removed")
        || s.contains("account associated with this video has been terminated")
        || s.contains("members-only")
    {
        ExtractErrorKind::Unavailable
    } else if s.contains("unable to download api page")
        || s.contains("getaddrinfo")
        || s.contains("timed out")
        || s.contains("connection")
        || s.contains("network is unreachable")
    {
        ExtractErrorKind::Network
    } else if s.contains("traceback") || s.contains("dll") || s.contains("is not recognized") {
        ExtractErrorKind::EngineBroken
    } else {
        ExtractErrorKind::Other
    }
}

fn tail(s: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

fn read_capped<R: Read + Send + 'static>(mut r: R, cap: usize) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out.len() < cap {
                        let take = n.min(cap - out.len());
                        out.extend_from_slice(&buf[..take]);
                    }
                }
            }
        }
        out
    })
}

/// Запускает одну ступень; возвращает JSON или ошибку.
pub fn run_stage(
    cfg: &ExtractorConfig,
    stage: Stage,
    video_id: &str,
) -> Result<String, ExtractError> {
    if !cfg.ytdlp_exe.exists() {
        return Err(ExtractError::new(
            ExtractErrorKind::EngineMissing,
            format!("not found: {}", cfg.ytdlp_exe.display()),
        ));
    }
    let _ = std::fs::create_dir_all(&cfg.work_dir);
    let _ = std::fs::create_dir_all(&cfg.cache_dir);

    let mut cmd = Command::new(&cfg.ytdlp_exe);
    cmd.args(build_args(cfg, stage, video_id))
        .current_dir(&cfg.work_dir)
        // Python в пайп пишет в кодировке ANSI (cp1251) — кириллица в названиях ломается.
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| ExtractError::new(ExtractErrorKind::EngineBroken, format!("spawn: {e}")))?;
    let out_h = read_capped(child.stdout.take().expect("piped"), MAX_STDOUT_BYTES);
    let err_h = read_capped(child.stderr.take().expect("piped"), MAX_STDERR_BYTES);

    let timeout = match stage {
        Stage::Fast => cfg.fast_timeout,
        Stage::Full => cfg.full_timeout,
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ExtractError::new(
                    ExtractErrorKind::Timeout,
                    format!("{stage:?} > {}s", timeout.as_secs()),
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                return Err(ExtractError::new(
                    ExtractErrorKind::EngineBroken,
                    e.to_string(),
                ))
            }
        }
    };
    let stdout = out_h.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&err_h.join().unwrap_or_default()).into_owned();

    if !status.success() || stdout.is_empty() {
        let kind = classify_stderr(&stderr);
        return Err(ExtractError::new(
            kind,
            format!("{stage:?} exit={:?}: {}", status.code(), tail(&stderr, 4)),
        ));
    }
    String::from_utf8(stdout)
        .map_err(|e| ExtractError::new(ExtractErrorKind::EngineBroken, format!("utf-8: {e}")))
}

/// Итог извлечения с указанием, какая ступень сработала (для лога и замеров).
#[derive(Debug, Clone)]
pub struct Extracted {
    pub streams: PlayableStreams,
    pub stage: Stage,
    pub elapsed: Duration,
    pub from_cache: bool,
}

/// Извлекатель с кэшем. Один на приложение; потокобезопасен.
pub struct Extractor {
    cfg: Mutex<ExtractorConfig>,
    caps: Mutex<CodecCaps>,
    cache: Mutex<HashMap<String, PlayableStreams>>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Extractor {
    pub fn new(cfg: ExtractorConfig, caps: CodecCaps) -> Self {
        Self {
            cfg: Mutex::new(cfg),
            caps: Mutex::new(caps),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Новые пути (после обновления yt-dlp) — кэш ссылок остаётся.
    pub fn set_config(&self, cfg: ExtractorConfig) {
        *self.cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    pub fn set_caps(&self, caps: CodecCaps) {
        *self.caps.lock().unwrap_or_else(|e| e.into_inner()) = caps;
    }

    /// Забыть ссылки видео (после 403 от CDN).
    pub fn invalidate(&self, video_id: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(video_id);
    }

    /// Двухступенчатое извлечение (D-020) с кэшем до истечения ссылок.
    pub fn extract(&self, video_id: &str) -> Result<Extracted, ExtractError> {
        let started = Instant::now();
        let caps = self.caps.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(video_id)
            .filter(|p| p.is_fresh(now_unix(), FRESH_MARGIN_SECS))
            .cloned()
        {
            return Ok(Extracted {
                streams: hit,
                stage: Stage::Fast,
                elapsed: started.elapsed(),
                from_cache: true,
            });
        }
        let cfg = self.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();

        let fast = run_stage(&cfg, Stage::Fast, video_id).and_then(|json| {
            parse_ytdlp_json(&json).map_err(|e| ExtractError::new(ExtractErrorKind::Other, e))
        });
        let (streams, stage) = match fast {
            Ok(s) if s.is_playable(&caps) => (s, Stage::Fast),
            Ok(_) | Err(_) => {
                if let Err(e) = &fast {
                    if e.kind == ExtractErrorKind::EngineMissing {
                        return Err(e.clone());
                    }
                }
                let json = run_stage(&cfg, Stage::Full, video_id)?;
                let s = parse_ytdlp_json(&json)
                    .map_err(|e| ExtractError::new(ExtractErrorKind::Other, e))?;
                if !s.is_playable(&caps) {
                    return Err(ExtractError::new(
                        ExtractErrorKind::NoPlayableFormats,
                        format!(
                            "video={} audio={} muxed={}",
                            s.video.len(),
                            s.audio.len(),
                            s.muxed.len()
                        ),
                    ));
                }
                (s, Stage::Full)
            }
        };

        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHE_ENTRIES {
            let now = now_unix();
            cache.retain(|_, p| p.is_fresh(now, FRESH_MARGIN_SECS));
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.clear();
            }
        }
        cache.insert(video_id.to_string(), streams.clone());
        Ok(Extracted {
            streams,
            stage,
            elapsed: started.elapsed(),
            from_cache: false,
        })
    }

    /// Принудительно запускает полную ступень (`Stage::Full` с QuickJS), чтобы получить
    /// прогрессивный `itag 18` при отказе DASH/MSE на видео, ранее извлечённом через `visionos`.
    pub fn extract_full(&self, video_id: &str) -> Result<Extracted, ExtractError> {
        let started = Instant::now();
        let caps = self.caps.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let cfg = self.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();

        let json = run_stage(&cfg, Stage::Full, video_id)?;
        let streams =
            parse_ytdlp_json(&json).map_err(|e| ExtractError::new(ExtractErrorKind::Other, e))?;
        if !streams.is_playable(&caps) {
            return Err(ExtractError::new(
                ExtractErrorKind::NoPlayableFormats,
                format!(
                    "video={} audio={} muxed={}",
                    streams.video.len(),
                    streams.audio.len(),
                    streams.muxed.len()
                ),
            ));
        }
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHE_ENTRIES {
            let now = now_unix();
            cache.retain(|_, p| p.is_fresh(now, FRESH_MARGIN_SECS));
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.clear();
            }
        }
        cache.insert(video_id.to_string(), streams.clone());
        Ok(Extracted {
            streams,
            stage: Stage::Full,
            elapsed: started.elapsed(),
            from_cache: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ExtractorConfig {
        ExtractorConfig::with_paths(
            PathBuf::from("/nonexistent/yt-dlp.exe"),
            PathBuf::from("C:/app/tools/qjs.exe"),
            PathBuf::from("/tmp/yutate-test-work"),
            PathBuf::from("/tmp/yutate-test-cache"),
        )
    }

    #[test]
    fn fast_stage_args() {
        let a: Vec<String> = build_args(&cfg(), Stage::Fast, "-abcdefghij")
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(a
            .iter()
            .any(|x| x == "youtube:player_client=visionos;skip=hls"));
        assert!(a.iter().any(|x| x == "quickjs:C:/app/tools/qjs.exe"));
        assert_eq!(a[a.len() - 2], "--");
        assert_eq!(
            a.last().unwrap(),
            "https://www.youtube.com/watch?v=-abcdefghij"
        );
        assert!(!a.iter().any(|x| x.contains("android_vr")));
    }

    #[test]
    fn full_stage_args_with_cookies() {
        let mut c = cfg();
        c.cookies = Some(PathBuf::from("/x/cookies.txt"));
        let a: Vec<String> = build_args(&c, Stage::Full, "id")
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(a.iter().any(|x| x == "youtube:skip=hls"));
        let i = a.iter().position(|x| x == "--cookies").unwrap();
        assert_eq!(a[i + 1], "/x/cookies.txt");
    }

    #[test]
    fn classifies_known_errors() {
        assert_eq!(
            classify_stderr(
                "ERROR: [youtube] x: Sign in to confirm your age. This video may be inappropriate"
            ),
            ExtractErrorKind::AgeRestricted
        );
        assert_eq!(
            classify_stderr("ERROR: [youtube] x: The uploader has not made this video available in your country"),
            ExtractErrorKind::GeoBlocked
        );
        assert_eq!(
            classify_stderr("ERROR: [youtube] x: Private video"),
            ExtractErrorKind::Unavailable
        );
        assert_eq!(
            classify_stderr("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable"),
            ExtractErrorKind::Unavailable
        );
        assert_eq!(
            classify_stderr("ERROR: Unable to download API page: <urlopen error [Errno 11001] getaddrinfo failed>"),
            ExtractErrorKind::Network
        );
        assert_eq!(classify_stderr("something odd"), ExtractErrorKind::Other);
    }

    #[test]
    fn missing_engine_is_reported() {
        let ex = Extractor::new(cfg(), CodecCaps::default());
        let err = ex.extract("dQw4w9WgXcQ").unwrap_err();
        assert_eq!(err.kind, ExtractErrorKind::EngineMissing);
        assert_eq!(err.l10n_key(), "error_engine_missing");
    }

    /// Ненастоящий «yt-dlp»: shell-скрипт, который отдаёт фикстуру на быстрой ступени.
    #[cfg(unix)]
    #[test]
    fn fast_stage_with_fake_engine_and_cache() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("yutate-fake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = format!(
            "{}/tests/fixtures/ytdlp-bbb-dash.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let script = dir.join("yt-dlp.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ncase \"$*\" in *visionos*) cat '{fixture}';; *) echo 'ERROR: full' >&2; exit 1;; esac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut c = cfg();
        c.ytdlp_exe = script;
        c.work_dir = dir.join("work");
        c.cache_dir = dir.join("cache");
        let ex = Extractor::new(c, CodecCaps::default());
        let first = ex.extract("YE7VzlLtp-4").unwrap();
        assert_eq!(first.stage, Stage::Fast);
        assert!(!first.from_cache);
        // Фикстура с expire в прошлом — кэш не используется, но запрос снова успешен.
        let second = ex.extract("YE7VzlLtp-4").unwrap();
        assert_eq!(second.stage, Stage::Fast);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
