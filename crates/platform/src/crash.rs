//! Обработка паник и необработанных исключений Windows: запись в лог и создание мини-дампа `.dmp`
//! через динамически загружаемую `dbghelp.dll!MiniDumpWriteDump` (Windows XP+, без новых статических DLL).

use std::backtrace::Backtrace;
use std::ffi::c_void;
use std::fs::{self, File};
use std::mem::{size_of, transmute};
use std::os::windows::io::AsRawHandle;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, BOOL, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
};

use crate::{logging, paths};

const MINI_DUMP_NORMAL: u32 = 0x0000_0000;

static CRASH_HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);

#[repr(C, packed(4))]
struct MiniDumpExceptionInformation {
    thread_id: u32,
    exception_pointers: *const EXCEPTION_POINTERS,
    client_pointers: BOOL,
}

/// Устанавливает глобальный хук паник Rust и `SetUnhandledExceptionFilter` (Windows XP+).
/// При панике записывает сообщение, бэктрейс в лог и создаёт мини-дамп в `%LOCALAPPDATA%\Yutate\logs\`.
pub fn install_crash_handlers() {
    if CRASH_HANDLER_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }

    std::panic::set_hook(Box::new(|info| {
        handle_panic(info);
    }));

    // SAFETY: `SetUnhandledExceptionFilter` — стандартный API `kernel32.dll` (Windows XP+).
    unsafe {
        let _ = SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

fn handle_panic(info: &PanicHookInfo<'_>) {
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        *s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "non-string panic payload"
    };

    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown>".to_string());

    let bt = Backtrace::force_capture();
    logging::error(&format!("PANIC at {location}: {payload}"));
    logging::error(&format!("BACKTRACE:\n{bt}"));

    match write_minidump(std::ptr::null()) {
        Ok(path) => logging::error(&format!("minidump written: {}", path.display())),
        Err(e) => logging::error(&format!("minidump failed: {e}")),
    }
}

/// Обработчик необработанных SEH-исключений (например, сбой драйвера GPU/COM).
///
/// # Safety
/// Вызывается Windows при необработанном исключении в процессе.
unsafe extern "system" fn unhandled_exception_filter(
    exception_info: *const EXCEPTION_POINTERS,
) -> i32 {
    let code = if !exception_info.is_null() {
        let rec = (*exception_info).ExceptionRecord;
        if !rec.is_null() {
            (*rec).ExceptionCode.0 as u32
        } else {
            0
        }
    } else {
        0
    };
    logging::error(&format!("UNHANDLED_EXCEPTION code=0x{code:08x}"));
    let _ = write_minidump(exception_info);
    EXCEPTION_CONTINUE_SEARCH
}

/// Записывает мини-дамп текущего процесса в `%LOCALAPPDATA%\Yutate\logs\crash-<ts>.dmp`.
/// `dbghelp.dll` загружается динамически (Windows XP+), не попадая в таблицу импорта `.exe`.
pub fn write_minidump(exception_pointers: *const EXCEPTION_POINTERS) -> Result<PathBuf, String> {
    let dir = paths::logs_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("create logs dir failed: {e}"))?;
    let (ts, _) = paths::local_timestamp_parts();
    let dump_path = dir.join(format!("crash-{ts}.dmp"));
    write_minidump_to_path(&dump_path, exception_pointers)?;
    Ok(dump_path)
}

pub fn write_minidump_to_path(
    dump_path: &PathBuf,
    exception_pointers: *const EXCEPTION_POINTERS,
) -> Result<(), String> {
    type MiniDumpWriteDumpFn = unsafe extern "system" fn(
        HANDLE,
        u32,
        HANDLE,
        u32,
        *const MiniDumpExceptionInformation,
        *const c_void,
        *const c_void,
    ) -> BOOL;

    let file =
        File::create(dump_path).map_err(|e| format!("create {}: {e}", dump_path.display()))?;
    let file_handle = HANDLE(file.as_raw_handle());

    // SAFETY: динамически загружаем `dbghelp.dll!MiniDumpWriteDump` (Windows XP+);
    // дескрипторы процесса и файла валидны на всё время вызова.
    unsafe {
        let module = LoadLibraryW(w!("dbghelp.dll"))
            .map_err(|e| format!("LoadLibraryW(dbghelp.dll) failed: {e}"))?;
        let call_res = (|| -> Result<(), String> {
            let proc = GetProcAddress(module, s!("MiniDumpWriteDump"))
                .ok_or_else(|| "GetProcAddress(MiniDumpWriteDump) returned null".to_string())?;
            let func: MiniDumpWriteDumpFn = transmute(proc);

            let exc_info = MiniDumpExceptionInformation {
                thread_id: GetCurrentThreadId(),
                exception_pointers,
                client_pointers: BOOL(0),
            };
            let exc_ptr = if exception_pointers.is_null() {
                std::ptr::null()
            } else {
                &exc_info as *const MiniDumpExceptionInformation
            };

            let _ = size_of::<MiniDumpExceptionInformation>();
            let ok = func(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                file_handle,
                MINI_DUMP_NORMAL,
                exc_ptr,
                std::ptr::null(),
                std::ptr::null(),
            );
            if ok.as_bool() {
                Ok(())
            } else {
                Err("MiniDumpWriteDump returned FALSE".to_string())
            }
        })();
        let _ = FreeLibrary(module);
        call_res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_minidump_via_dynamic_dbghelp() {
        let tmp =
            std::env::temp_dir().join(format!("yutate-test-crash-{}.dmp", std::process::id()));
        // Дамп собственного процесса, пока рядом идут другие тесты, иногда возвращает FALSE
        // (dbghelp не потокобезопасен, MSDN советует писать дамп из другого процесса) — до 3 попыток.
        let mut last = Err(String::new());
        for _ in 0..3 {
            let _ = fs::remove_file(&tmp);
            last = write_minidump_to_path(&tmp, std::ptr::null());
            if last.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        last.expect("MiniDumpWriteDump");
        let bytes = fs::read(&tmp).expect("read dump");
        assert!(bytes.len() > 32);
        assert_eq!(&bytes[0..4], b"MDMP", "minidump must start with MDMP magic");
        let _ = fs::remove_file(&tmp);
    }
}
