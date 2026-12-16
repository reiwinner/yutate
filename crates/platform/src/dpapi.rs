//! Шифрование секретов под учётную запись Windows (DPAPI, `crypt32.dll`), 0.7.
//!
//! `crypt32.dll` загружается динамически, как `dbghelp.dll` в `crash.rs`: в импортах exe
//! новой DLL не появляется (правило 11 AGENTS.md), а функция есть во всех Windows с XP.
//! Расшифровать данные может только тот же пользователь Windows на том же компьютере.

use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{null, null_mut};

use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, BOOL};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

/// Не показывать никаких окон DPAPI.
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
/// Дополнительная «соль»: чужая программа того же пользователя без неё не расшифрует блок вызовом по умолчанию.
const ENTROPY: &[u8] = b"Yutate/secrets/v1";

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

type CryptProtectDataFn = unsafe extern "system" fn(
    *const DataBlob,
    *const u16,
    *const DataBlob,
    *const c_void,
    *const c_void,
    u32,
    *mut DataBlob,
) -> BOOL;

type CryptUnprotectDataFn = unsafe extern "system" fn(
    *const DataBlob,
    *mut *mut u16,
    *const DataBlob,
    *const c_void,
    *const c_void,
    u32,
    *mut DataBlob,
) -> BOOL;

type LocalFreeFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;

/// Зашифровать байты для текущего пользователя Windows.
pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    call(plain, true)
}

/// Расшифровать то, что вернул `protect` (тот же пользователь, тот же компьютер).
pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    call(blob, false)
}

fn call(input: &[u8], encrypt: bool) -> Result<Vec<u8>, String> {
    let len = u32::try_from(input.len()).map_err(|_| "dpapi: input too large".to_string())?;
    // SAFETY: функции загружаются из системных DLL с сигнатурами из wincrypt.h / winbase.h;
    // входные буферы живут до конца вызова, выходной буфер освобождается через LocalFree.
    unsafe {
        let crypt32 =
            LoadLibraryW(w!("crypt32.dll")).map_err(|e| format!("LoadLibraryW(crypt32): {e}"))?;
        let result = (|| -> Result<Vec<u8>, String> {
            // kernel32 всегда загружена — счётчик ссылок не трогаем.
            let kernel32 = GetModuleHandleW(w!("kernel32.dll"))
                .map_err(|e| format!("GetModuleHandleW(kernel32): {e}"))?;
            let local_free: LocalFreeFn = transmute(
                GetProcAddress(kernel32, s!("LocalFree")).ok_or("GetProcAddress(LocalFree)")?,
            );
            let input_blob = DataBlob {
                cb_data: len,
                pb_data: input.as_ptr() as *mut u8,
            };
            let entropy = DataBlob {
                cb_data: ENTROPY.len() as u32,
                pb_data: ENTROPY.as_ptr() as *mut u8,
            };
            let mut out = DataBlob {
                cb_data: 0,
                pb_data: null_mut(),
            };
            let ok = if encrypt {
                let f: CryptProtectDataFn = transmute(
                    GetProcAddress(crypt32, s!("CryptProtectData"))
                        .ok_or("GetProcAddress(CryptProtectData)")?,
                );
                f(
                    &input_blob,
                    w!("Yutate").as_ptr(),
                    &entropy,
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                let f: CryptUnprotectDataFn = transmute(
                    GetProcAddress(crypt32, s!("CryptUnprotectData"))
                        .ok_or("GetProcAddress(CryptUnprotectData)")?,
                );
                f(
                    &input_blob,
                    null_mut(),
                    &entropy,
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            };
            if !ok.as_bool() {
                return Err(format!(
                    "{} failed: {}",
                    if encrypt {
                        "CryptProtectData"
                    } else {
                        "CryptUnprotectData"
                    },
                    windows::core::Error::from_win32()
                ));
            }
            let bytes = if out.pb_data.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec()
            };
            if !out.pb_data.is_null() {
                if !encrypt {
                    // Затираем расшифрованную копию в системном буфере перед освобождением.
                    std::ptr::write_bytes(out.pb_data, 0, out.cb_data as usize);
                }
                local_free(out.pb_data as *mut c_void);
            }
            Ok(bytes)
        })();
        let _ = FreeLibrary(crypt32);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let secret = br#"{"refresh_token":"1//test"}"#;
        let blob = protect(secret).expect("protect");
        assert_ne!(blob.as_slice(), secret.as_slice());
        assert!(!blob.windows(6).any(|w| w == b"1//tes"));
        assert_eq!(unprotect(&blob).expect("unprotect"), secret);
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(unprotect(b"definitely not a dpapi blob").is_err());
    }
}
