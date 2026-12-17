//! Стандартный диалог выбора файла Windows (`comdlg32.dll!GetOpenFileNameW`, Windows 2000+).
//!
//! `comdlg32.dll` загружается динамически через `LoadLibraryW` / `GetProcAddress`, как `crypt32.dll`
//! и `shcore.dll`: таблица статических импортов `yutate.exe` не меняется (AGENTS.md, правило 11).
//! Вызывать из фонового потока (например, `std::thread::spawn`), чтобы не блокировать UI-поток.

use std::ffi::{c_void, OsString};
use std::mem::{size_of, transmute};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, BOOL};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;
/// Не добавлять выбранный файл в «Недавние документы» (программа не оставляет следов в профиле, D-026).
const OFN_DONTADDTORECENT: u32 = 0x0200_0000;

/// Размер буфера пути к выбранному файлу (UTF-16 символов).
const FILE_BUF_LEN: usize = 4096;

/// Точная раскладка `OPENFILENAMEW` из `commdlg.h` (88 байт на x86, 152 байта на x64).
#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: *mut c_void,
    h_instance: *mut c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *const c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

type GetOpenFileNameWFn = unsafe extern "system" fn(*mut OpenFileNameW) -> BOOL;
type CommDlgExtendedErrorFn = unsafe extern "system" fn() -> u32;

fn encode_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn encode_path_nul(p: &Path) -> Vec<u16> {
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Кодирует пары `(подпись, шаблон)` в формат фильтра `OPENFILENAMEW` (с двойным `\0\0` в конце).
fn encode_filter(pairs: &[(&str, &str)]) -> Vec<u16> {
    let mut out = Vec::new();
    for (label, pattern) in pairs {
        out.extend(label.encode_utf16());
        out.push(0);
        out.extend(pattern.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

/// Папка «Загрузки» пользователя, если существует (туда браузеры обычно сохраняют `cookies.txt`).
pub fn default_downloads_dir() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    let dl = PathBuf::from(profile).join("Downloads");
    dl.is_dir().then_some(dl)
}

/// Открывает стандартный диалог выбора файла (`GetOpenFileNameW`).
///
/// Возвращает `Ok(Some(path))`, если файл выбран, `Ok(None)`, если пользователь нажал «Отмена»,
/// или `Err(...)` при системной ошибке диалога.
///
/// **Важно:** вызывать с выделенного фонового потока (не с UI-потока).
pub fn open_file_dialog(
    title: &str,
    filters: &[(&str, &str)],
    initial_dir: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let title_w = encode_wide_nul(title);
    let filter_w = if filters.is_empty() {
        Vec::new()
    } else {
        encode_filter(filters)
    };
    let initial_dir_w = initial_dir.filter(|p| p.is_dir()).map(encode_path_nul);
    let mut file_buf = vec![0u16; FILE_BUF_LEN];

    // SAFETY: `CoInitializeEx`, `LoadLibraryW`, `GetProcAddress`, `GetOpenFileNameW` и
    // `CommDlgExtendedError` — стандартные системные функции Windows 2000+/8.1+; все буферы
    // (`title_w`, `filter_w`, `initial_dir_w`, `file_buf`) живут до конца вызова.
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let com_init = com_hr.is_ok();

        let result = (|| -> Result<Option<PathBuf>, String> {
            let comdlg = LoadLibraryW(w!("comdlg32.dll"))
                .map_err(|e| format!("LoadLibraryW(comdlg32.dll): {e}"))?;
            let call_res = (|| -> Result<Option<PathBuf>, String> {
                let get_open: GetOpenFileNameWFn = transmute(
                    GetProcAddress(comdlg, s!("GetOpenFileNameW"))
                        .ok_or("GetProcAddress(GetOpenFileNameW)")?,
                );
                let ext_err: Option<CommDlgExtendedErrorFn> =
                    GetProcAddress(comdlg, s!("CommDlgExtendedError")).map(|p| transmute(p));

                let mut ofn = OpenFileNameW {
                    l_struct_size: size_of::<OpenFileNameW>() as u32,
                    hwnd_owner: null_mut(),
                    h_instance: null_mut(),
                    lpstr_filter: if filter_w.is_empty() {
                        null()
                    } else {
                        filter_w.as_ptr()
                    },
                    lpstr_custom_filter: null_mut(),
                    n_max_cust_filter: 0,
                    n_filter_index: 1,
                    lpstr_file: file_buf.as_mut_ptr(),
                    n_max_file: file_buf.len() as u32,
                    lpstr_file_title: null_mut(),
                    n_max_file_title: 0,
                    lpstr_initial_dir: initial_dir_w.as_ref().map(|v| v.as_ptr()).unwrap_or(null()),
                    lpstr_title: title_w.as_ptr(),
                    flags: OFN_EXPLORER
                        | OFN_FILEMUSTEXIST
                        | OFN_PATHMUSTEXIST
                        | OFN_NOCHANGEDIR
                        | OFN_HIDEREADONLY
                        | OFN_DONTADDTORECENT,
                    n_file_offset: 0,
                    n_file_extension: 0,
                    lpstr_def_ext: null(),
                    l_cust_data: 0,
                    lpfn_hook: null(),
                    lp_template_name: null(),
                    pv_reserved: null_mut(),
                    dw_reserved: 0,
                    flags_ex: 0,
                };

                if get_open(&mut ofn).as_bool() {
                    let end = file_buf
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(file_buf.len());
                    if end == 0 {
                        return Ok(None);
                    }
                    let os = OsString::from_wide(&file_buf[..end]);
                    Ok(Some(PathBuf::from(os)))
                } else {
                    let code = ext_err.map(|f| f()).unwrap_or(0);
                    if code == 0 {
                        Ok(None)
                    } else {
                        Err(format!("GetOpenFileNameW failed: 0x{code:04x}"))
                    }
                }
            })();
            let _ = FreeLibrary(comdlg);
            call_res
        })();

        if com_init {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_file_name_struct_size_matches_win32_abi() {
        #[cfg(target_pointer_width = "32")]
        assert_eq!(size_of::<OpenFileNameW>(), 88);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<OpenFileNameW>(), 152);
    }

    #[test]
    fn filter_encoding_ends_with_double_nul() {
        let f = encode_filter(&[("Text (*.txt)", "*.txt"), ("All (*.*)", "*.*")]);
        assert!(f.len() >= 4);
        assert_eq!(&f[f.len() - 2..], &[0, 0]);
        assert_eq!(f.iter().filter(|&&c| c == 0).count(), 5);
    }
}
