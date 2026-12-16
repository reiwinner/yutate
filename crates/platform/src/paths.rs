//! Стандартные каталоги данных приложения Yutate (`%LOCALAPPDATA%\Yutate\`, Рабочий стол).
//! Использует динамическую загрузку `shell32.dll!SHGetKnownFolderPath`, чтобы не расширять
//! статическую таблицу импорта `.exe` (AGENTS.md, правило 11).

use std::ffi::c_void;
use std::mem::transmute;
use std::path::PathBuf;

use windows::core::{s, w, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{FreeLibrary, S_OK};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// `FOLDERID_Desktop` (`{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}`, Windows Vista+).
const FOLDERID_DESKTOP: GUID = GUID::from_u128(0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641);

/// Корневой каталог данных пользователя: `%LOCALAPPDATA%\Yutate`.
pub fn app_data_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Yutate")
    } else if let Some(profile) = std::env::var_os("USERPROFILE") {
        PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("Yutate")
    } else {
        std::env::temp_dir().join("Yutate")
    }
}

/// Каталог логов с ротацией: `%LOCALAPPDATA%\Yutate\logs`.
pub fn logs_dir() -> PathBuf {
    app_data_dir().join("logs")
}

/// Каталог дискового кэша изображений: `%LOCALAPPDATA%\Yutate\cache\images`.
pub fn image_cache_dir() -> PathBuf {
    app_data_dir().join("cache").join("images")
}

/// Рабочий временный каталог (в том числе `current_dir` для yt-dlp): `%LOCALAPPDATA%\Yutate\tmp`.
pub fn tmp_dir() -> PathBuf {
    app_data_dir().join("tmp")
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
        assert!(app_data_dir().ends_with("Yutate"));
        assert!(logs_dir().ends_with("logs"));
        assert!(image_cache_dir().ends_with("images"));
        assert!(!desktop_dir().as_os_str().is_empty());
        let (compact, readable) = local_timestamp_parts();
        assert_eq!(compact.len(), 15);
        assert_eq!(readable.len(), 23);
    }
}
