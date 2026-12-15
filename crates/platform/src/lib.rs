//! Платформенные обёртки Windows 8.1+ (DPI, память процесса, пути и т.д.).

use std::mem::{size_of, transmute};

use windows::core::{s, w, HRESULT};
use windows::Win32::Foundation::{E_ACCESSDENIED, INVALID_HANDLE_VALUE, S_OK};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;

const PROCESS_PER_MONITOR_DPI_AWARE: i32 = 2;

/// Включает per-monitor DPI awareness (Windows 8.1+: `SetProcessDpiAwareness` из `shcore.dll`).
/// Загружается динамически через `LoadLibraryW`/`GetProcAddress`, чтобы не тянуть `api-ms-win-shcore-*`.
/// Возвращает `Ok(())`, даже если DPI awareness уже был установлен ранее (`E_ACCESSDENIED`).
pub fn enable_per_monitor_dpi() -> Result<(), String> {
    type SetProcessDpiAwarenessFn = unsafe extern "system" fn(i32) -> HRESULT;

    // SAFETY: `LoadLibraryW` и `GetProcAddress` получают указатель на стандартную функцию
    // `SetProcessDpiAwareness` из системной `shcore.dll` (Windows 8.1+).
    unsafe {
        let module = LoadLibraryW(w!("shcore.dll"))
            .map_err(|e| format!("LoadLibraryW(shcore.dll) failed: {e}"))?;
        let proc = GetProcAddress(module, s!("SetProcessDpiAwareness"))
            .ok_or_else(|| "GetProcAddress(SetProcessDpiAwareness) returned null".to_string())?;
        let func: SetProcessDpiAwarenessFn = transmute(proc);
        let hr = func(PROCESS_PER_MONITOR_DPI_AWARE);
        if hr == S_OK || hr == E_ACCESSDENIED {
            Ok(())
        } else {
            Err(format!(
                "SetProcessDpiAwareness failed with HRESULT 0x{:08x}",
                hr.0
            ))
        }
    }
}

/// Снимок потребления памяти текущего процесса (в байтах).
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryStats {
    /// Текущий Working Set (резидентная память в ОЗУ).
    pub working_set_bytes: usize,
    /// Пиковый Working Set.
    pub peak_working_set_bytes: usize,
    /// Зафиксированные приватные страницы (PagefileUsage / Commit).
    pub commit_bytes: usize,
}

impl MemoryStats {
    pub fn working_set_mib(self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn peak_working_set_mib(self) -> f64 {
        self.peak_working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn commit_mib(self) -> f64 {
        self.commit_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// Подключает консоль родительского процесса (Windows XP+: `AttachConsole` из `kernel32.dll`),
/// если stdout ещё не перенаправлен. Нужно для CLI-режимов (`--probe-net`) в GUI-бинарнике.
pub fn attach_parent_console() -> bool {
    // SAFETY: `GetStdHandle` и `AttachConsole` — стандартные функции `kernel32.dll` (Windows XP+).
    unsafe {
        if let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) {
            if !handle.is_invalid() && handle != INVALID_HANDLE_VALUE {
                return false;
            }
        }
        AttachConsole(ATTACH_PARENT_PROCESS).is_ok()
    }
}

/// Возвращает статистику памяти текущего процесса через `K32GetProcessMemoryInfo` (Windows 7+).
pub fn query_memory_stats() -> Option<MemoryStats> {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };

    // SAFETY: `GetCurrentProcess` возвращает псевдо-хендл текущего процесса; `counters` валиден и его размер задан в `cb`.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };

    if ok.as_bool() {
        Some(MemoryStats {
            working_set_bytes: counters.WorkingSetSize,
            peak_working_set_bytes: counters.PeakWorkingSetSize,
            commit_bytes: counters.PagefileUsage,
        })
    } else {
        None
    }
}
