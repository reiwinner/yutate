//! Самообновление клиента (Фаза 4): проверка релизов GitHub, загрузка, установка при перезапуске.
//! Ядро — `updater::app_update`; здесь пути, канал из настроек и перезапуск.

use std::path::PathBuf;
use std::process::Command;

use updater::app_update::{AppUpdater, Channel};

use crate::cli_tools::local_data_dir;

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

/// При старте: если только что обновились — удалить `*.old` (в фоне, UI не ждёт).
pub fn cleanup_in_background() {
    std::thread::spawn(|| {
        if let Some(log) = updater().and_then(|u| u.cleanup_after_update()) {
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
#[allow(dead_code)] // кнопка «Перезапустить» — карточка 4.1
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
