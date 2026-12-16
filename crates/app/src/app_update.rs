//! Самообновление клиента (Фаза 4): проверка релизов GitHub, загрузка, установка при перезапуске.
//! Ядро — `updater::app_update`; здесь пути, канал из настроек и перезапуск.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use updater::app_update::{AppUpdater, Channel};

use crate::cli_tools::local_data_dir;

const MAX_NOTES_BYTES: usize = 32 * 1024;
const NOTES_FILE: &str = "notes.txt";

/// Папки обновления: программа — рядом с exe, рабочая — `%LOCALAPPDATA%\Yutate\update`.
pub fn updater() -> Option<AppUpdater> {
    let install = platform::paths::exe_dir()?;
    Some(AppUpdater::new(install, local_data_dir().join("update")))
}

/// Канал из настроек.
pub fn channel() -> Channel {
    if crate::services::settings().prerelease_updates {
        Channel::PreRelease
    } else {
        Channel::Stable
    }
}

/// Сохранить описание подготовленного выпуска рядом со `staged.json` (для «Что нового» после перезапуска).
pub fn save_staged_notes(up: &AppUpdater, notes: &str) {
    if let Err(e) = fs::create_dir_all(&up.work_dir) {
        platform::logging::warn(&format!("app update: create work_dir failed: {e}"));
        return;
    }
    let trimmed = if notes.len() > MAX_NOTES_BYTES {
        let mut end = MAX_NOTES_BYTES;
        while end > 0 && !notes.is_char_boundary(end) {
            end -= 1;
        }
        &notes[..end]
    } else {
        notes
    };
    let _ = fs::write(up.work_dir.join(NOTES_FILE), trimmed.as_bytes());
}

/// Прочитать сохранённое описание подготовленного выпуска (если есть).
pub fn load_staged_notes(up: &AppUpdater) -> String {
    let Ok(bytes) = fs::read(up.work_dir.join(NOTES_FILE)) else {
        return String::new();
    };
    let slice = if bytes.len() > MAX_NOTES_BYTES {
        &bytes[..MAX_NOTES_BYTES]
    } else {
        &bytes[..]
    };
    String::from_utf8_lossy(slice).into_owned()
}

/// Убирает лёгкую разметку Markdown из заметок релиза GitHub, оставляя читаемый простой текст.
pub fn format_release_notes_plain(raw: &str) -> String {
    let mut out = Vec::new();
    let mut blank_run = 0usize;

    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !out.is_empty() && blank_run == 0 {
                out.push(String::new());
            }
            blank_run += 1;
            continue;
        }
        blank_run = 0;

        let without_heading = trimmed.trim_start_matches('#').trim_start();
        let line_text = if let Some(rest) = without_heading
            .strip_prefix("- ")
            .or_else(|| without_heading.strip_prefix("* "))
            .or_else(|| without_heading.strip_prefix("+ "))
        {
            format!("• {}", strip_inline_markdown(rest.trim()))
        } else {
            strip_inline_markdown(without_heading)
        };
        if !line_text.is_empty() {
            out.push(line_text);
        }
    }

    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out.join("\n")
}

fn strip_inline_markdown(s: &str) -> String {
    // Преобразует `[текст](url)` → `текст` и убирает `**`, `__`, `` ` ``.
    let mut res = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close_br) = s[i + 1..].find(']') {
                let label_end = i + 1 + close_br;
                if bytes.get(label_end + 1) == Some(&b'(') {
                    if let Some(close_par) = s[label_end + 2..].find(')') {
                        res.push_str(&s[i + 1..label_end]);
                        i = label_end + 2 + close_par + 1;
                        continue;
                    }
                }
            }
        }
        if s[i..].starts_with("**") || s[i..].starts_with("__") {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            i += 1;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        res.push(ch);
        i += ch.len_utf8();
    }
    res
}

fn any_old_remaining(up: &AppUpdater, replaced: &[PathBuf]) -> bool {
    replaced.iter().any(|rel| {
        let mut os = up.install_dir.join(rel).into_os_string();
        os.push(".old");
        Path::new(&os).exists()
    })
}

/// При старте: если только что обновились — удалить `*.old` (в фоне, UI не ждёт).
/// Старый exe при перезапуске может освобождать файл 100–500 мс, поэтому делаем несколько коротких попыток.
pub fn cleanup_in_background() {
    std::thread::spawn(|| {
        let Some(up) = updater() else { return };
        let mut last_log = None;
        for delay_ms in [0u64, 250, 500, 1000, 2000] {
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            match up.cleanup_after_update() {
                Some(log) => {
                    let still_left = any_old_remaining(&up, &log.replaced);
                    last_log = Some(log);
                    if !still_left {
                        let _ = fs::remove_file(up.work_dir.join(NOTES_FILE));
                        break;
                    }
                }
                None => break,
            }
        }
        if let Some(log) = last_log {
            platform::logging::info(&format!(
                "app update: now running {} (replaced {}, added {})",
                log.version,
                log.replaced.len(),
                log.added.len()
            ));
        }
    });
}

/// Установить подготовленное обновление и запустить новую версию. После `Ok` вызывающий
/// должен сразу закрыть приложение (`ctx.request_exit()`).
pub fn apply_and_relaunch() -> Result<String, String> {
    let up = updater().ok_or("не найдена папка программы")?;
    let staged = up.staged().ok_or("нет подготовленного обновления")?;
    let exe: PathBuf = up.apply(&staged)?;
    Command::new(&exe)
        .arg("--after-update")
        .current_dir(&up.install_dir)
        .spawn()
        .map_err(|e| format!("не запустить {}: {e}", exe.display()))?;
    platform::logging::info(&format!(
        "app update: applied {}, relaunching",
        staged.version
    ));
    Ok(staged.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_markdown_release_notes_as_plain_text() {
        let md = "## Yutate 26.12.20.1\r\n\r\n- **Новое:** [Самообновление](https://example.com)\r\n* Исправлен `yt-dlp`\r\n\r\n\r\nГотово.";
        let plain = format_release_notes_plain(md);
        assert_eq!(
            plain,
            "Yutate 26.12.20.1\n\n• Новое: Самообновление\n• Исправлен yt-dlp\n\nГотово."
        );
    }
}
