//! Обновление самого клиента из релизов GitHub (Фаза 4).
//!
//! 1. `check_latest` — список релизов `reiwinner/yutate`, самый новый по версии `yy.mm.dd.vv`
//!    (предварительные — только если включён канал `PreRelease`), новее текущей?
//! 2. `AppUpdater::download_and_stage` — архив `Yutate-<версия>-win-x86.zip` + `SHA256SUMS.txt`,
//!    проверка SHA-256, распаковка в `%TEMP%\Yutate\update\<версия>\`, `staged.json`.
//! 3. `AppUpdater::apply` — при перезапуске: каждый файл папки программы, который меняется,
//!    переименовывается в `*.old` (Windows разрешает переименовать даже запущенный exe),
//!    новый копируется на его место. Сбой посередине — всё возвращается из `*.old`.
//!    Затем приложение запускает новый `yutate.exe --after-update` и закрывается.
//! 4. `AppUpdater::cleanup_after_update` — новая версия при старте удаляет `*.old`.
//!
//! Файлы пользователя (`oauth.json`, история, токены, настройки) лежат не в архиве и не
//! трогаются. Папку `tools\yt-dlp` архив тоже обновляет — это комплектная версия движка,
//! скачанные версии в `data\\engine` остаются как были.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{expected_sha256, find_dir_with, get_capped, sha256_hex, unzip, version_newer};

pub const REPO: &str = "reiwinner/yutate";
const MAX_APP_ZIP: usize = 96 * 1024 * 1024;
const EXE: &str = "yutate.exe";
const SUMS: &str = "SHA256SUMS.txt";

/// Канал обновлений.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    /// Стабильные + предварительные выпуски.
    PreRelease,
}

/// Найденный выпуск.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub prerelease: bool,
    pub zip_name: String,
    pub zip_url: String,
    pub sums_url: String,
    /// Описание выпуска (Markdown) — для окна «Что нового».
    pub notes: String,
}

/// `v26.12.16.1` → `26.12.16.1`; не похоже на нашу версию — `None`.
pub fn version_from_tag(tag: &str) -> Option<String> {
    let v = tag.strip_prefix('v').unwrap_or(tag);
    let parts: Vec<&str> = v.split('.').collect();
    (parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
    .then(|| v.to_string())
}

/// Самый новый подходящий выпуск из ответа `GET /repos/{repo}/releases`.
pub fn pick_release(releases: &Value, channel: Channel) -> Option<ReleaseInfo> {
    releases
        .as_array()?
        .iter()
        .filter(|r| !r.get("draft").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|r| {
            let prerelease = r
                .get("prerelease")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if prerelease && channel == Channel::Stable {
                return None;
            }
            let tag = r.get("tag_name")?.as_str()?;
            let version = version_from_tag(tag)?;
            let zip_name = format!("Yutate-{version}-win-x86.zip");
            let assets = r.get("assets")?.as_array()?;
            let url_of = |name: &str| {
                assets
                    .iter()
                    .find(|a| a.get("name").and_then(Value::as_str) == Some(name))
                    .and_then(|a| a.get("browser_download_url")?.as_str())
                    .map(str::to_string)
            };
            Some(ReleaseInfo {
                zip_url: url_of(&zip_name)?,
                sums_url: url_of(SUMS)?,
                zip_name,
                tag: tag.to_string(),
                version,
                prerelease,
                notes: r
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .reduce(|best, r| {
            if version_newer(&r.version, &best.version) {
                r
            } else {
                best
            }
        })
}

/// Есть ли выпуск новее `current`.
pub async fn check_latest(
    http: &reqwest::Client,
    current: &str,
    channel: Channel,
) -> Result<Option<ReleaseInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=20");
    let body = get_capped(http, &url, 2 * 1024 * 1024, Duration::from_secs(30)).await?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(pick_release(&v, channel).filter(|r| version_newer(&r.version, current)))
}

/// Подготовленное к установке обновление.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedUpdate {
    pub version: String,
    /// Папка с `yutate.exe` внутри распакованного архива.
    pub dir: PathBuf,
}

/// Что сделал `apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApplyLog {
    pub version: String,
    /// Заменённые файлы (их старые копии лежат рядом как `*.old`).
    pub replaced: Vec<PathBuf>,
    /// Новые файлы, которых раньше не было.
    pub added: Vec<PathBuf>,
}

pub struct AppUpdater {
    /// Папка, где лежит запущенный `yutate.exe`.
    pub install_dir: PathBuf,
    /// `%TEMP%\Yutate\update`.
    pub work_dir: PathBuf,
}

fn old_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out.sort();
    out
}

impl AppUpdater {
    pub fn new(install_dir: PathBuf, work_dir: PathBuf) -> Self {
        Self {
            install_dir,
            work_dir,
        }
    }

    fn staged_file(&self) -> PathBuf {
        self.work_dir.join("staged.json")
    }

    fn log_file(&self) -> PathBuf {
        self.work_dir.join("applied.json")
    }

    /// Можно ли писать в папку программы (из «Program Files» без прав администратора — нельзя).
    pub fn install_dir_writable(&self) -> bool {
        let probe = self.install_dir.join(".yutate-write-test");
        let ok = fs::write(&probe, b"x").is_ok();
        let _ = fs::remove_file(&probe);
        ok
    }

    /// Скачать, проверить SHA-256 и распаковать выпуск.
    pub async fn download_and_stage(
        &self,
        http: &reqwest::Client,
        rel: &ReleaseInfo,
    ) -> Result<StagedUpdate, String> {
        let sums = get_capped(http, &rel.sums_url, 64 * 1024, Duration::from_secs(30)).await?;
        let sums = String::from_utf8_lossy(&sums);
        let expected = expected_sha256(&sums, &rel.zip_name)
            .ok_or_else(|| format!("в {SUMS} нет строки для {}", rel.zip_name))?;
        let zip = get_capped(
            http,
            &rel.zip_url,
            MAX_APP_ZIP,
            Duration::from_secs(20 * 60),
        )
        .await?;
        self.stage_bytes(&rel.version, &zip, &expected)
    }

    /// Распаковать уже скачанный архив (отдельно — чтобы проверять без сети).
    pub fn stage_bytes(
        &self,
        version: &str,
        zip: &[u8],
        expected_sha: &str,
    ) -> Result<StagedUpdate, String> {
        let actual = sha256_hex(zip);
        if !actual.eq_ignore_ascii_case(expected_sha.trim()) {
            return Err(format!(
                "SHA-256 архива не совпал: ожидали {expected_sha}, получили {actual}"
            ));
        }
        let dest = self.work_dir.join(version);
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        unzip(zip, &dest)?;
        let dir = find_dir_with(&dest, EXE).ok_or("в архиве нет yutate.exe")?;
        for secret in [
            "oauth.json",
            "account.bin",
            "cookies.bin",
            "settings.json",
            "history.json",
            "data",
        ] {
            if dir.join(secret).exists() {
                return Err(format!(
                    "в архиве неожиданно есть {secret} — не устанавливаю"
                ));
            }
        }
        let staged = StagedUpdate {
            version: version.to_string(),
            dir,
        };
        let json = serde_json::to_vec_pretty(&staged).map_err(|e| e.to_string())?;
        fs::write(self.staged_file(), json).map_err(|e| e.to_string())?;
        Ok(staged)
    }

    /// Подготовленное обновление, если оно есть и цело.
    pub fn staged(&self) -> Option<StagedUpdate> {
        let s: StagedUpdate = serde_json::from_slice(&fs::read(self.staged_file()).ok()?).ok()?;
        s.dir.join(EXE).is_file().then_some(s)
    }

    /// Заменить файлы программы. Вызывать прямо перед перезапуском; возвращает путь к новому exe.
    pub fn apply(&self, staged: &StagedUpdate) -> Result<PathBuf, String> {
        if !self.install_dir_writable() {
            return Err("папка программы только для чтения".into());
        }
        let mut log = ApplyLog {
            version: staged.version.clone(),
            ..Default::default()
        };
        let result = (|| -> Result<(), String> {
            for rel in files_under(&staged.dir) {
                let src = staged.dir.join(&rel);
                let dst = self.install_dir.join(&rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                if dst.exists() {
                    if fs::read(&dst).ok() == fs::read(&src).ok() {
                        continue; // файл не изменился
                    }
                    let old = old_path(&dst);
                    let _ = fs::remove_file(&old);
                    fs::rename(&dst, &old)
                        .map_err(|e| format!("{}: не переименовать: {e}", dst.display()))?;
                    log.replaced.push(rel.clone());
                } else {
                    log.added.push(rel.clone());
                }
                fs::copy(&src, &dst)
                    .map_err(|e| format!("{}: не скопировать: {e}", dst.display()))?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.rollback(&log);
            return Err(e);
        }
        let json = serde_json::to_vec_pretty(&log).map_err(|e| e.to_string())?;
        let _ = fs::write(self.log_file(), json);
        let _ = fs::remove_file(self.staged_file());
        Ok(self.install_dir.join(EXE))
    }

    /// Вернуть старые файлы (сбой посередине `apply` или новая версия не запускается).
    pub fn rollback(&self, log: &ApplyLog) {
        for rel in &log.added {
            let _ = fs::remove_file(self.install_dir.join(rel));
        }
        for rel in &log.replaced {
            let dst = self.install_dir.join(rel);
            let old = old_path(&dst);
            if old.exists() {
                let _ = fs::remove_file(&dst);
                let _ = fs::rename(&old, &dst);
            }
        }
    }

    /// Новая версия запустилась: удалить `*.old` и распакованный архив.
    /// Запущенный старый exe ещё может держать файл — тогда удалим в следующий раз.
    pub fn cleanup_after_update(&self) -> Option<ApplyLog> {
        let log: ApplyLog = serde_json::from_slice(&fs::read(self.log_file()).ok()?).ok()?;
        let mut all_gone = true;
        for rel in &log.replaced {
            let old = old_path(&self.install_dir.join(rel));
            if old.exists() && fs::remove_file(&old).is_err() {
                all_gone = false;
            }
        }
        if all_gone {
            let _ = fs::remove_file(self.log_file());
            let _ = fs::remove_dir_all(self.work_dir.join(&log.version));
        }
        Some(log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn asset(name: &str) -> Value {
        json!({"name": name, "browser_download_url": format!("https://github.com/{REPO}/releases/download/x/{name}")})
    }

    fn releases() -> Value {
        json!([
            {"tag_name": "v26.12.20.1", "draft": false, "prerelease": false, "body": "final",
             "assets": [asset("Yutate-26.12.20.1-win-x86.zip"), asset("SHA256SUMS.txt")]},
            {"tag_name": "v26.12.22.1", "draft": false, "prerelease": true, "body": "beta",
             "assets": [asset("Yutate-26.12.22.1-win-x86.zip"), asset("SHA256SUMS.txt")]},
            {"tag_name": "v26.12.30.1", "draft": true, "prerelease": false,
             "assets": [asset("Yutate-26.12.30.1-win-x86.zip"), asset("SHA256SUMS.txt")]},
            {"tag_name": "v26.12.25.1", "draft": false, "prerelease": false,
             "assets": [asset("SHA256SUMS.txt")]},
            {"tag_name": "nightly", "draft": false, "prerelease": false, "assets": []}
        ])
    }

    #[test]
    fn tags() {
        assert_eq!(
            version_from_tag("v26.12.16.1").as_deref(),
            Some("26.12.16.1")
        );
        assert_eq!(
            version_from_tag("26.12.16.10").as_deref(),
            Some("26.12.16.10")
        );
        assert_eq!(version_from_tag("v1.2.3"), None);
        assert_eq!(version_from_tag("vX.12.16.1"), None);
    }

    #[test]
    fn picks_by_channel() {
        let stable = pick_release(&releases(), Channel::Stable).unwrap();
        assert_eq!(stable.version, "26.12.20.1");
        assert_eq!(stable.notes, "final");
        assert!(stable.zip_url.ends_with("Yutate-26.12.20.1-win-x86.zip"));
        let beta = pick_release(&releases(), Channel::PreRelease).unwrap();
        assert_eq!(beta.version, "26.12.22.1");
        assert!(beta.prerelease);
        assert!(version_newer("26.12.20.1", "26.12.16.1"));
        assert!(!version_newer("26.12.16.1", "26.12.16.1"));
        assert!(version_newer("26.12.16.10", "26.12.16.9"));
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in files {
                w.start_file(*name, opts).unwrap();
                w.write_all(data).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("yutate-appupd-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn stage_apply_cleanup() {
        let root = tmp("full");
        let install = root.join("Yutate");
        fs::create_dir_all(install.join("tools")).unwrap();
        fs::write(install.join(EXE), b"old exe").unwrap();
        fs::write(install.join("README.txt"), b"same").unwrap();
        fs::write(install.join("oauth.json"), b"user secret").unwrap();
        fs::write(install.join("tools/qjs.exe"), b"old qjs").unwrap();
        let up = AppUpdater::new(install.clone(), root.join("update"));
        fs::create_dir_all(&up.work_dir).unwrap();

        let zip = make_zip(&[
            ("Yutate/yutate.exe", b"new exe"),
            ("Yutate/README.txt", b"same"),
            ("Yutate/tools/qjs.exe", b"new qjs"),
            ("Yutate/tools/yt-dlp/VERSION.txt", b"2026.12.20"),
        ]);
        assert!(up.stage_bytes("26.12.20.1", &zip, "00").is_err());
        let staged = up
            .stage_bytes("26.12.20.1", &zip, &sha256_hex(&zip))
            .unwrap();
        assert_eq!(up.staged(), Some(staged.clone()));

        let exe = up.apply(&staged).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new exe");
        assert_eq!(fs::read(install.join("tools/qjs.exe")).unwrap(), b"new qjs");
        assert!(install.join("tools/yt-dlp/VERSION.txt").exists());
        assert_eq!(
            fs::read(install.join("oauth.json")).unwrap(),
            b"user secret"
        );
        assert!(install.join("yutate.exe.old").exists());
        assert!(
            !install.join("README.txt.old").exists(),
            "неизменённый файл не трогаем"
        );
        assert!(up.staged().is_none());

        let log = up.cleanup_after_update().unwrap();
        assert_eq!(log.replaced.len(), 2);
        assert!(!install.join("yutate.exe.old").exists());
        assert!(up.cleanup_after_update().is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rollback_restores_old_files() {
        let root = tmp("rollback");
        let install = root.join("app");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join(EXE), b"old").unwrap();
        let up = AppUpdater::new(install.clone(), root.join("upd"));
        let dst = install.join(EXE);
        fs::rename(&dst, old_path(&dst)).unwrap();
        fs::write(&dst, b"half-written").unwrap();
        fs::write(install.join("new.txt"), b"n").unwrap();
        up.rollback(&ApplyLog {
            version: "x".into(),
            replaced: vec![PathBuf::from(EXE)],
            added: vec![PathBuf::from("new.txt")],
        });
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert!(!install.join("new.txt").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_archive_with_user_files() {
        let root = tmp("secret");
        let up = AppUpdater::new(root.join("app"), root.join("upd"));
        fs::create_dir_all(&up.work_dir).unwrap();
        let zip = make_zip(&[("Yutate/yutate.exe", b"x"), ("Yutate/oauth.json", b"{}")]);
        assert!(up.stage_bytes("1.1.1.1", &zip, &sha256_hex(&zip)).is_err());
        let _ = fs::remove_dir_all(root);
    }
}
