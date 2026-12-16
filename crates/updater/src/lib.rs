//! Видеодвижок yt-dlp: где лежит активная версия, обновление nightly с проверкой SHA-256,
//! самотест, откат (PLAN §4.2, D-020, D-025).
//!
//! Раскладка:
//! - `<exe>\tools\yt-dlp\` — версия из архива (может быть только для чтения);
//! - `%LOCALAPPDATA%\Yutate\engine\yt-dlp\<версия>\` — скачанные версии, `state.json` — что активно.
//!
//! Обновление скачивает `yt-dlp_win_x86.zip` (распакованная сборка стартует в 2–3 раза быстрее
//! однофайловой, 0.3) и копирует app-local UCRT из комплектной версии (R14).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub mod app_update;

const RELEASES_API: &str =
    "https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest";
const DOWNLOAD_BASE: &str = "https://github.com/yt-dlp/yt-dlp-nightly-builds/releases/download";
const ASSET: &str = "yt-dlp_win_x86.zip";
/// Имя exe в распакованной сборке `yt-dlp_win_x86.zip` — `yt-dlp_x86.exe`; `yt-dlp.exe` — на всякий случай.
pub const EXE_NAMES: [&str; 2] = ["yt-dlp_x86.exe", "yt-dlp.exe"];

/// Путь к exe yt-dlp в папке версии, если он там есть.
pub fn find_exe(dir: &Path) -> Option<PathBuf> {
    EXE_NAMES.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}
const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;
const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// После стольких подряд неудачных извлечений новой версией — откат.
pub const FAILURES_BEFORE_ROLLBACK: u32 = 3;

#[derive(Debug, Clone)]
pub struct EngineLayout {
    /// `<exe>\tools\yt-dlp`.
    pub bundled_dir: PathBuf,
    /// `%LOCALAPPDATA%\Yutate\engine\yt-dlp`.
    pub user_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSource {
    Bundled,
    Updated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveEngine {
    pub exe: PathBuf,
    pub version: String,
    pub source: EngineSource,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineState {
    pub last_check_unix: u64,
    /// Активная скачанная версия (пусто — комплектная).
    pub current: String,
    /// Предыдущая рабочая (для отката).
    pub previous: String,
    /// Подряд неудачных извлечений текущей версией.
    pub failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Проверка была недавно — не ходили в сеть.
    NotDue,
    UpToDate(String),
    Updated {
        from: String,
        to: String,
    },
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Сравнение версий yt-dlp вида `2026.12.14.235905` как кортежей чисел.
pub fn version_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    parse(candidate) > parse(current)
}

impl EngineLayout {
    pub fn new(bundled_dir: PathBuf, user_dir: PathBuf) -> Self {
        Self {
            bundled_dir,
            user_dir,
        }
    }

    fn state_path(&self) -> PathBuf {
        self.user_dir.join("state.json")
    }

    pub fn load_state(&self) -> EngineState {
        fs::read(self.state_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, st: &EngineState) -> Result<(), String> {
        fs::create_dir_all(&self.user_dir).map_err(|e| e.to_string())?;
        let tmp = self.user_dir.join("state.json.tmp");
        fs::write(
            &tmp,
            serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        fs::rename(&tmp, self.state_path()).map_err(|e| e.to_string())
    }

    /// Версия комплектного движка: `tools\yt-dlp\VERSION.txt` (пишет сборка релиза).
    pub fn bundled_version(&self) -> String {
        fs::read_to_string(self.bundled_dir.join("VERSION.txt"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    fn version_dir(&self, version: &str) -> PathBuf {
        self.user_dir.join(version)
    }

    /// Какой yt-dlp запускать сейчас.
    pub fn active(&self) -> ActiveEngine {
        let st = self.load_state();
        if !st.current.is_empty() {
            if let Some(exe) = find_exe(&self.version_dir(&st.current)) {
                return ActiveEngine {
                    exe,
                    version: st.current,
                    source: EngineSource::Updated,
                };
            }
        }
        ActiveEngine {
            exe: find_exe(&self.bundled_dir).unwrap_or_else(|| self.bundled_dir.join(EXE_NAMES[0])),
            version: self.bundled_version(),
            source: EngineSource::Bundled,
        }
    }

    /// Учесть результат извлечения. Возвращает `true`, если произошёл откат.
    pub fn report_extraction(&self, ok: bool) -> bool {
        let mut st = self.load_state();
        if st.current.is_empty() {
            return false;
        }
        if ok {
            if st.failures != 0 {
                st.failures = 0;
                let _ = self.save_state(&st);
            }
            return false;
        }
        st.failures += 1;
        if st.failures >= FAILURES_BEFORE_ROLLBACK {
            let _ = self.rollback_state(&mut st);
            let _ = self.save_state(&st);
            return true;
        }
        let _ = self.save_state(&st);
        false
    }

    /// Откат на предыдущую версию (или на комплектную).
    pub fn rollback(&self) -> Result<ActiveEngine, String> {
        let mut st = self.load_state();
        self.rollback_state(&mut st)?;
        self.save_state(&st)?;
        Ok(self.active())
    }

    fn rollback_state(&self, st: &mut EngineState) -> Result<(), String> {
        let prev_ok = !st.previous.is_empty()
            && find_exe(&self.version_dir(&st.previous)).is_some()
            && st.previous != st.current;
        st.current = if prev_ok {
            std::mem::take(&mut st.previous)
        } else {
            String::new()
        };
        st.previous.clear();
        st.failures = 0;
        Ok(())
    }

    /// Пора ли проверять обновление (раз в сутки; `force` — по кнопке или после ошибки).
    pub fn update_due(&self, force: bool) -> bool {
        force || now_unix().saturating_sub(self.load_state().last_check_unix) >= CHECK_INTERVAL_SECS
    }

    /// Проверить nightly и обновиться. `self_test` получает путь к новому `yt-dlp.exe`.
    pub async fn check_and_update<F>(
        &self,
        http: &reqwest::Client,
        force: bool,
        self_test: F,
    ) -> Result<UpdateOutcome, String>
    where
        F: FnOnce(&Path) -> Result<(), String> + Send + 'static,
    {
        if !self.update_due(force) {
            return Ok(UpdateOutcome::NotDue);
        }
        let current = self.active().version;
        let latest = latest_nightly_tag(http).await?;
        let mut st = self.load_state();
        st.last_check_unix = now_unix();
        let _ = self.save_state(&st);
        if !current.is_empty() && !version_newer(&latest, &current) {
            return Ok(UpdateOutcome::UpToDate(current));
        }

        let zip = get_capped(
            http,
            &format!("{DOWNLOAD_BASE}/{latest}/{ASSET}"),
            MAX_ZIP_BYTES,
            Duration::from_secs(15 * 60),
        )
        .await?;
        let sums = get_capped(
            http,
            &format!("{DOWNLOAD_BASE}/{latest}/SHA2-256SUMS"),
            64 * 1024,
            Duration::from_secs(30),
        )
        .await?;
        let expected = expected_sha256(&String::from_utf8_lossy(&sums), ASSET)
            .ok_or("SHA2-256SUMS: нет строки для yt-dlp_win_x86.zip")?;
        let actual = sha256_hex(&zip);
        if actual != expected {
            return Err(format!("SHA-256 mismatch: {actual} != {expected}"));
        }

        let layout = self.clone();
        let tag = latest.clone();
        tokio::task::spawn_blocking(move || layout.install(&tag, &zip, self_test))
            .await
            .map_err(|e| e.to_string())??;
        Ok(UpdateOutcome::Updated {
            from: current,
            to: latest,
        })
    }

    /// Распаковка, UCRT, самотест, переключение, уборка. Блокирующая.
    pub fn install<F>(&self, version: &str, zip_bytes: &[u8], self_test: F) -> Result<(), String>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        fs::create_dir_all(&self.user_dir).map_err(|e| e.to_string())?;
        let partial = self.user_dir.join(format!("{version}.partial"));
        let _ = fs::remove_dir_all(&partial);
        unzip(zip_bytes, &partial)?;
        // В архиве yt-dlp.exe может лежать в подпапке — поднимаем корень.
        let root = EXE_NAMES
            .iter()
            .find_map(|n| find_dir_with(&partial, n))
            .ok_or("в архиве нет yt-dlp_x86.exe")?;
        self.copy_ucrt(&root)?;
        let exe = find_exe(&root).ok_or("в архиве нет yt-dlp_x86.exe")?;
        if let Err(e) = self_test(&exe) {
            let _ = fs::remove_dir_all(&partial);
            return Err(format!("самотест новой версии не прошёл: {e}"));
        }
        let final_dir = self.version_dir(version);
        let _ = fs::remove_dir_all(&final_dir);
        if root == partial {
            fs::rename(&partial, &final_dir).map_err(|e| e.to_string())?;
        } else {
            fs::rename(&root, &final_dir).map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&partial);
        }
        let _ = fs::write(final_dir.join("VERSION.txt"), version);

        let mut st = self.load_state();
        if st.current != version {
            st.previous = std::mem::take(&mut st.current);
            st.current = version.to_string();
        }
        st.failures = 0;
        self.save_state(&st)?;
        self.cleanup(&st);
        Ok(())
    }

    /// Копирует app-local UCRT (`ucrtbase.dll`, `api-ms-win-*.dll`) из комплектной версии.
    fn copy_ucrt(&self, target_root: &Path) -> Result<(), String> {
        let Ok(entries) = fs::read_dir(&self.bundled_dir) else {
            return Ok(());
        };
        let internal = target_root.join("_internal");
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let is_ucrt = name == "ucrtbase.dll"
                || (name.starts_with("api-ms-win-") && name.ends_with(".dll"));
            if !is_ucrt {
                continue;
            }
            fs::copy(e.path(), target_root.join(e.file_name())).map_err(|err| err.to_string())?;
            if internal.is_dir() {
                fs::copy(e.path(), internal.join(e.file_name())).map_err(|err| err.to_string())?;
            }
        }
        Ok(())
    }

    /// Оставляет только текущую и предыдущую версии.
    fn cleanup(&self, st: &EngineState) {
        let Ok(entries) = fs::read_dir(&self.user_dir) else {
            return;
        };
        for e in entries.flatten() {
            if !e.path().is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name != st.current && name != st.previous {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}

/// Общий клиент оболочки ограничен 20 с на запрос, а архив yt-dlp (~25 МБ) по слабому Wi‑Fi
/// качается дольше — время задаём на каждый запрос отдельно.
pub(crate) async fn get_capped(
    http: &reqwest::Client,
    url: &str,
    cap: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut resp = http
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len() + chunk.len() > cap {
            return Err(format!("{url}: больше {cap} байт"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn latest_nightly_tag(http: &reqwest::Client) -> Result<String, String> {
    let body = get_capped(http, RELEASES_API, 1024 * 1024, Duration::from_secs(30)).await?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "GitHub API: нет tag_name".to_string())
}

/// Строка `<hex>  <имя>` из `SHA2-256SUMS`.
pub fn expected_sha256(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == asset).then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unzip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        // enclosed_name защищает от `..` и абсолютных путей в архиве.
        let Some(rel) = f.enclosed_name() else {
            return Err(format!("небезопасный путь в архиве: {:?}", f.name()));
        };
        let out = dest.join(rel);
        if f.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        fs::write(&out, buf).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn find_dir_with(root: &Path, file: &str) -> Option<PathBuf> {
    if root.join(file).is_file() {
        return Some(root.to_path_buf());
    }
    fs::read_dir(root).ok()?.flatten().find_map(|e| {
        let p = e.path();
        if p.is_dir() {
            find_dir_with(&p, file)
        } else {
            None
        }
    })
}

/// Самотест по умолчанию: `yt-dlp --version` отвечает за `timeout`.
pub fn self_test_version(exe: &Path, work_dir: &Path, timeout: Duration) -> Result<(), String> {
    let _ = fs::create_dir_all(work_dir);
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) if st.success() => return Ok(()),
            Some(st) => return Err(format!("exit {:?}", st.code())),
            None if started.elapsed() > timeout => {
                let _ = child.kill();
                return Err("timeout".into());
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("yutate-upd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_zip(nested: bool) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            let prefix = if nested { "yt-dlp_win_x86/" } else { "" };
            w.start_file(format!("{prefix}yt-dlp_x86.exe"), opts)
                .unwrap();
            w.write_all(b"fake exe").unwrap();
            w.start_file(format!("{prefix}_internal/python314.dll"), opts)
                .unwrap();
            w.write_all(b"fake dll").unwrap();
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(version_newer("2026.12.15.1", "2026.12.14.235905"));
        assert!(!version_newer("2026.12.14.235905", "2026.12.14.235905"));
        assert!(version_newer("2026.12.14.235905", ""));
    }

    #[test]
    fn sums_and_sha() {
        let sums = "abc123  yt-dlp_win_x86.zip\ndef  yt-dlp.exe\n";
        assert_eq!(expected_sha256(sums, ASSET).as_deref(), Some("abc123"));
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn install_switch_rollback_cleanup() {
        let root = tmp("flow");
        let bundled = root.join("tools/yt-dlp");
        fs::create_dir_all(&bundled).unwrap();
        fs::write(bundled.join("yt-dlp_x86.exe"), b"bundled").unwrap();
        fs::write(bundled.join("VERSION.txt"), "2026.12.14.1").unwrap();
        fs::write(bundled.join("ucrtbase.dll"), b"ucrt").unwrap();
        fs::write(bundled.join("api-ms-win-crt-runtime-l1-1-0.dll"), b"apiset").unwrap();
        let layout = EngineLayout::new(bundled.clone(), root.join("engine/yt-dlp"));

        assert_eq!(layout.active().source, EngineSource::Bundled);
        assert_eq!(layout.active().version, "2026.12.14.1");

        // Неудачный самотест — версия не ставится.
        let err = layout.install("2026.12.15.1", &make_zip(false), |_| Err("boom".into()));
        assert!(err.is_err());
        assert_eq!(layout.active().source, EngineSource::Bundled);

        layout
            .install("2026.12.15.1", &make_zip(true), |_| Ok(()))
            .unwrap();
        let a = layout.active();
        assert_eq!(a.source, EngineSource::Updated);
        assert_eq!(a.version, "2026.12.15.1");
        let dir = a.exe.parent().unwrap();
        assert!(dir.join("ucrtbase.dll").exists(), "UCRT copied to root");
        assert!(
            dir.join("_internal/api-ms-win-crt-runtime-l1-1-0.dll")
                .exists(),
            "UCRT copied to _internal"
        );

        layout
            .install("2026.12.16.1", &make_zip(false), |_| Ok(()))
            .unwrap();
        layout
            .install("2026.12.17.1", &make_zip(false), |_| Ok(()))
            .unwrap();
        let st = layout.load_state();
        assert_eq!(st.current, "2026.12.17.1");
        assert_eq!(st.previous, "2026.12.16.1");
        assert!(
            !layout.user_dir.join("2026.12.15.1").exists(),
            "old versions cleaned"
        );

        // Три неудачи подряд — откат на предыдущую.
        assert!(!layout.report_extraction(false));
        assert!(!layout.report_extraction(false));
        assert!(layout.report_extraction(false));
        assert_eq!(layout.active().version, "2026.12.16.1");
        // Ещё откат — на комплектную.
        assert_eq!(layout.rollback().unwrap().source, EngineSource::Bundled);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn update_due_respects_interval() {
        let root = tmp("due");
        let layout = EngineLayout::new(root.join("b"), root.join("u"));
        assert!(layout.update_due(false));
        let st = EngineState {
            last_check_unix: now_unix(),
            ..Default::default()
        };
        layout.save_state(&st).unwrap();
        assert!(!layout.update_due(false));
        assert!(layout.update_due(true));
        let _ = fs::remove_dir_all(&root);
    }
}
