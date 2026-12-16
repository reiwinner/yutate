//! Платформенные обёртки Windows 8.1+ (DPI, память процесса, CPU, консоль).

use std::mem::{size_of, transmute};
use std::time::Instant;

use windows::core::{s, w, HRESULT};
use windows::Win32::Foundation::{E_ACCESSDENIED, FILETIME, INVALID_HANDLE_VALUE, S_OK};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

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

fn filetime_to_u64_100ns(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Возвращает число логических ядер CPU (`GetSystemInfo`, Windows 2000+).
pub fn logical_cpu_count() -> u32 {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: `GetSystemInfo` записывает системные параметры в валидную структуру `SYSTEM_INFO`.
    unsafe { GetSystemInfo(&mut info) };
    info.dwNumberOfProcessors.max(1)
}

/// Возвращает суммарное процессорное время текущего процесса (kernel + user) в единицах 100 нс
/// через `GetProcessTimes` (`kernel32.dll`, Windows XP+).
pub fn query_process_cpu_100ns() -> Option<u64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();

    // SAFETY: `GetCurrentProcess` валиден; все 4 указателя `FILETIME` валидны.
    let res = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if res.is_ok() {
        Some(filetime_to_u64_100ns(kernel).saturating_add(filetime_to_u64_100ns(user)))
    } else {
        None
    }
}

/// Результат замера загрузки CPU текущего процесса за интервал.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuSample {
    /// Загрузка относительно всех логических ядер (0..100%, как в Диспетчере задач).
    pub total_percent: f64,
    /// Загрузка в пересчёте на одно ядро (0..100*N%).
    pub single_core_percent: f64,
    pub logical_cpus: u32,
}

/// Замеряет загрузку CPU текущего процесса между последовательными вызовами `sample()`.
pub struct CpuUsageSampler {
    logical_cpus: u32,
    last_wall: Instant,
    last_cpu_100ns: u64,
}

impl CpuUsageSampler {
    pub fn new() -> Self {
        Self {
            logical_cpus: logical_cpu_count(),
            last_wall: Instant::now(),
            last_cpu_100ns: query_process_cpu_100ns().unwrap_or(0),
        }
    }

    pub fn sample(&mut self) -> CpuSample {
        let now = Instant::now();
        let cpu_now = query_process_cpu_100ns().unwrap_or(self.last_cpu_100ns);
        let wall_100ns = now.duration_since(self.last_wall).as_nanos() as f64 / 100.0;
        let delta_cpu = cpu_now.saturating_sub(self.last_cpu_100ns) as f64;

        self.last_wall = now;
        self.last_cpu_100ns = cpu_now;

        if wall_100ns <= 1.0 {
            return CpuSample {
                total_percent: 0.0,
                single_core_percent: 0.0,
                logical_cpus: self.logical_cpus,
            };
        }

        let single_core = (delta_cpu / wall_100ns) * 100.0;
        let total = (single_core / self.logical_cpus as f64).clamp(0.0, 100.0);
        CpuSample {
            total_percent: total,
            single_core_percent: single_core.max(0.0),
            logical_cpus: self.logical_cpus,
        }
    }
}

impl Default for CpuUsageSampler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_cpu_count_and_process_times() {
        assert!(logical_cpu_count() >= 1);
        assert!(query_process_cpu_100ns().is_some());
        let mut sampler = CpuUsageSampler::new();
        let s = sampler.sample();
        assert!(s.logical_cpus >= 1);
        assert!((0.0..=100.0).contains(&s.total_percent));
    }
}
