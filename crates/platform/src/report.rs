//! Генерация «Отчёта для разработчика»: ZIP на Рабочий стол со сведениями о системе и логами
//! (все секреты вырезаются перед упаковкой, AGENTS.md правило 6).

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use crate::logging::{self, sanitize_secrets};
use crate::paths;
use crate::sysinfo::{collect_system_info, GpuSnapshot};
use crate::zip::ZipWriter;

/// Лимит объёма логов в одном ZIP-отчёте (4 МиБ), чтобы архив оставался компактным.
const MAX_REPORT_LOG_BYTES: usize = 4 * 1024 * 1024;
/// Максимальный размер одного включаемого мини-дампа (2 МиБ).
const MAX_REPORT_DUMP_BYTES: u64 = 2 * 1024 * 1024;

/// Создаёт ZIP-архив `Yutate-report-YYYYMMDD-HHMMSS.zip` на Рабочем столе (или в `<папка exe>\data\Yutate\reports`
/// при недоступности Рабочего стола). Выполнять на фоновом потоке, чтобы не блокировать UI!
pub fn create_developer_report(app_version: &str, gpu: GpuSnapshot) -> Result<PathBuf, String> {
    let target_dir = resolve_report_dir();
    create_developer_report_in(app_version, gpu, &target_dir)
}

pub fn create_developer_report_in(
    app_version: &str,
    gpu: GpuSnapshot,
    target_dir: &Path,
) -> Result<PathBuf, String> {
    fs::create_dir_all(target_dir).map_err(|e| {
        format!(
            "failed to prepare report directory {}: {e}",
            target_dir.display()
        )
    })?;

    let (ts, _) = paths::local_timestamp_parts();
    let zip_path = target_dir.join(format!("Yutate-report-{ts}.zip"));
    let info = collect_system_info(app_version, gpu);
    let sysinfo_text = sanitize_secrets(&info.format_report());

    let file = File::create(&zip_path)
        .map_err(|e| format!("failed to create {}: {e}", zip_path.display()))?;
    let mut zw = ZipWriter::new(BufWriter::new(file));

    zw.add_file("system-info.txt", sysinfo_text.as_bytes())?;

    // Упаковываем файлы логов с фильтрацией секретов и жёстким лимитом размера (без дублирования имён в ZIP).
    let mut log_budget = MAX_REPORT_LOG_BYTES;
    let mut used_names = std::collections::HashSet::new();
    let mut log_paths = logging::collect_log_files();
    if let Some(mirror) = logging::mirror_log_path() {
        if mirror.exists() && !log_paths.iter().any(|p| p == &mirror) {
            log_paths.push(mirror);
        }
    }

    for path in log_paths {
        if log_budget == 0 {
            break;
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let slice = if raw.len() > log_budget {
            &raw[raw.len() - log_budget..]
        } else {
            &raw[..]
        };
        let text = String::from_utf8_lossy(slice);
        let clean = sanitize_secrets(&text);
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "yutate.log".to_string());
        let mut entry_name = format!("logs/{fname}");
        if !used_names.insert(entry_name.clone()) {
            entry_name = format!("logs/session-{fname}");
            used_names.insert(entry_name.clone());
        }
        zw.add_file(&entry_name, clean.as_bytes())?;
        log_budget = log_budget.saturating_sub(clean.len());
    }

    // При наличии свежих мини-дампов включаем последний (если он укладывается в лимит).
    if let Ok(entries) = fs::read_dir(paths::logs_dir()) {
        let mut dumps: Vec<(PathBuf, u64)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
                if ext == "dmp" {
                    let len = e.metadata().ok()?.len();
                    Some((p, len))
                } else {
                    None
                }
            })
            .collect();
        dumps.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((latest_dump, size)) = dumps.first() {
            if *size > 0 && *size <= MAX_REPORT_DUMP_BYTES {
                if let Ok(bytes) = fs::read(latest_dump) {
                    let fname = latest_dump
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "crash.dmp".to_string());
                    let _ = zw.add_file(&format!("crashes/{fname}"), &bytes);
                }
            }
        }
    }

    zw.finish()?;
    logging::info(&format!("developer report saved: {}", zip_path.display()));
    Ok(zip_path)
}

fn resolve_report_dir() -> PathBuf {
    let desktop = paths::desktop_dir();
    if desktop.exists() {
        return desktop;
    }
    paths::app_data_dir().join("reports")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_sanitized_developer_report_zip() {
        let dir = std::env::temp_dir().join(format!("yutate-report-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mirror = dir.join("test-mirror.log");
        let _ = logging::init(Some(mirror.clone()));
        logging::info("hello report Cookie: SID=secret999");

        let zip_path = create_developer_report_in(
            "26.12.16.1",
            GpuSnapshot {
                adapter_name: "WARP".to_string(),
                driver: "WARP".to_string(),
                feature_level: "9_3".to_string(),
                video_support: false,
                dpi: 96,
                ..Default::default()
            },
            &dir,
        )
        .expect("create developer report zip");

        assert!(zip_path.exists());
        let bytes = fs::read(&zip_path).unwrap();
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        let as_text = String::from_utf8_lossy(&bytes);
        assert!(as_text.contains("system-info.txt"));
        assert!(as_text.contains("Yutate Developer Report"));
        assert!(
            !as_text.contains("secret999"),
            "secrets must never leak into report"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
