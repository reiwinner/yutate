//! Каталоги Yutate. Программа переносная и ничего не пишет в профиль пользователя:
//! - данные (история, настройки, токены, подписки, скачанный yt-dlp, логи) — в папке `data`
//!   рядом с `yutate.exe`; если туда нельзя писать (например, «Program Files») — в
//!   `%TEMP%\Yutate\data` (с записью в лог);
//! - кэши и временные файлы (картинки, кэш yt-dlp, распаковка обновлений) — в `%TEMP%\Yutate`;
//! - на Рабочий стол — только «Отчёт для разработчика», когда пользователь сам его просит.
//!
//! Использует динамическую загрузку `shell32.dll!SHGetKnownFolderPath`, чтобы не расширять
//! статическую таблицу импорта `.exe` (AGENTS.md, правило 11).

use std::ffi::c_void;
use std::mem::transmute;
use std::path::{Path, PathBuf};

use windows::core::{s, w, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{FreeLibrary, S_OK};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// `FOLDERID_Desktop` (`{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}`, Windows Vista+).
const FOLDERID_DESKTOP: GUID = GUID::from_u128(0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641);

static DATA_DIR: std::sync::OnceLock<(PathBuf, bool)> = std::sync::OnceLock::new();

fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".yutate-write-test");
    let ok = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn resolve_data_dir() -> (PathBuf, bool) {
    if let Some(dir) = exe_dir().map(|d| d.join("data")) {
        if writable(&dir) {
            return (dir, true);
        }
    }
    (temp_root().join("data"), false)
}

/// Данные пользователя: `<папка exe>\data` (или `%TEMP%\Yutate\data`, если папка программы
/// только для чтения — см. `data_dir_is_portable`).
pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve_data_dir).0.clone()
}

/// `true`, если данные лежат рядом с exe; `false` — пришлось уйти во временную папку.
pub fn data_dir_is_portable() -> bool {
    DATA_DIR.get_or_init(resolve_data_dir).1
}

/// Старое имя `data_dir` (до перехода на переносной режим).
pub fn app_data_dir() -> PathBuf {
    data_dir()
}

/// Корень временных файлов: `%TEMP%\Yutate`.
pub fn temp_root() -> PathBuf {
    std::env::temp_dir().join("Yutate")
}

/// Каталог логов с ротацией и дампов: `<data>\logs`.
pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// Дисковый кэш изображений: `%TEMP%\Yutate\cache\images`.
pub fn image_cache_dir() -> PathBuf {
    temp_root().join("cache").join("images")
}

/// Рабочий временный каталог (в том числе `current_dir` для yt-dlp): `%TEMP%\Yutate\tmp`.
pub fn tmp_dir() -> PathBuf {
    temp_root().join("tmp")
}

/// Старый каталог данных `%LOCALAPPDATA%\Yutate` (версии до 17.12.2026) — только для переноса.
pub fn legacy_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Yutate"))
}

/// Перенести данные из `%LOCALAPPDATA%\Yutate` в `data_dir()` один раз и убрать старую папку.
/// Переносятся только файлы пользователя (история, настройки, токены, подписки); кэши,
/// логи и скачанный yt-dlp не переносятся — они создадутся заново. Возвращает число файлов.
pub fn migrate_legacy_data() -> usize {
    const USER_FILES: [&str; 6] = [
        "history.json",
        "settings.json",
        "account.bin",
        "cookies.bin",
        "subscriptions.json",
        "oauth.json",
    ];
    let Some(old) = legacy_data_dir() else {
        return 0;
    };
    let new = data_dir();
    // Во временную папку (программа в «Program Files») не переносим — там данные недолговечны.
    if !data_dir_is_portable() || !old.is_dir() || old == new {
        return 0;
    }
    let _ = std::fs::create_dir_all(&new);
    let mut moved = 0;
    for f in USER_FILES {
        let src = old.join(f);
        let dst = new.join(f);
        if src.is_file() && !dst.exists() && std::fs::copy(&src, &dst).is_ok() {
            moved += 1;
        }
    }
    // Всё в старой папке создано только Yutate: после копирования файлов пользователя удаляем её.
    let _ = std::fs::remove_dir_all(&old);
    moved
}

/// Каталог, в котором лежит текущий `yutate.exe`.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
}

/// Путь к Рабочему столу текущего пользователя.
/// Сначала запрашивает `SHGetKnownFolderPath(FOLDERID_Desktop)` через динамическую загрузку `shell32.dll`,
/// при неудаче откатывается к `%USERPROFILE%\Desktop`.
pub fn desktop_dir() -> PathBuf {
    if let Some(known) = query_known_folder(&FOLDERID_DESKTOP) {
        return known;
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Desktop");
    }
    app_data_dir()
}

fn query_known_folder(folder_id: &GUID) -> Option<PathBuf> {
    type ShGetKnownFolderPathFn =
        unsafe extern "system" fn(*const GUID, u32, *mut c_void, *mut PWSTR) -> HRESULT;

    // SAFETY: динамически загружаем `shell32.dll!SHGetKnownFolderPath` (Windows Vista+),
    // корректно освобождаем строку через `CoTaskMemFree` и модуль через `FreeLibrary`.
    unsafe {
        let module = LoadLibraryW(w!("shell32.dll")).ok()?;
        let res = (|| -> Option<PathBuf> {
            let proc = GetProcAddress(module, s!("SHGetKnownFolderPath"))?;
            let func: ShGetKnownFolderPathFn = transmute(proc);
            let mut raw_path = PWSTR::null();
            let hr = func(
                folder_id as *const GUID,
                0,
                std::ptr::null_mut(),
                &mut raw_path,
            );
            if hr != S_OK || raw_path.is_null() {
                if !raw_path.is_null() {
                    CoTaskMemFree(Some(raw_path.0 as *const c_void));
                }
                return None;
            }
            let path_str = raw_path.to_string().ok();
            CoTaskMemFree(Some(raw_path.0 as *const c_void));
            path_str.filter(|s| !s.is_empty()).map(PathBuf::from)
        })();
        let _ = FreeLibrary(module);
        res
    }
}

/// Возвращает форматированную локальную метку времени `YYYYMMDD-HHMMSS` и `YYYY-MM-DD HH:MM:SS.mmm`
/// через `GetLocalTime` (`kernel32.dll`, Windows 2000+).
pub fn local_timestamp_parts() -> (String, String) {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: `GetLocalTime` записывает локальное время в структуру `SYSTEMTIME`.
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    let compact = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    let readable = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    );
    (compact, readable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_standard_dirs() {
        // Переносной режим (D-026): данные рядом с exe, кэши — во временной папке.
        let data = data_dir();
        assert!(data.ends_with("data"));
        if data_dir_is_portable() {
            assert_eq!(data.parent(), exe_dir().as_deref());
        } else {
            assert!(data.starts_with(std::env::temp_dir()));
        }
        assert!(logs_dir().starts_with(&data));
        assert!(image_cache_dir().starts_with(std::env::temp_dir()));
        assert!(tmp_dir().starts_with(std::env::temp_dir()));
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        if let Some(local) = local {
            for p in [data_dir(), logs_dir(), image_cache_dir(), tmp_dir()] {
                // %TEMP% обычно лежит внутри %LOCALAPPDATA%\Temp — это разрешено; остальное — нет.
                assert!(
                    !p.starts_with(&local) || p.starts_with(std::env::temp_dir()),
                    "{} в профиле",
                    p.display()
                );
            }
        }
        assert!(!desktop_dir().as_os_str().is_empty());
        let (compact, readable) = local_timestamp_parts();
        assert_eq!(compact.len(), 15);
        assert_eq!(readable.len(), 23);
    }
}
