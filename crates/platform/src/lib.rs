//! Платформенные обёртки Windows 8.1+ (DPI, память процесса, CPU, логи, мини-дампы, отчёты, сенсорная клавиатура).

pub mod crash;
pub mod dpapi;
pub mod file_dialog;
pub mod logging;
pub mod paths;
pub mod report;
pub mod sysinfo;
pub mod zip;

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use windows::core::{s, w, GUID, HRESULT};
use windows::Win32::Foundation::{
    FreeLibrary, E_ACCESSDENIED, FILETIME, INVALID_HANDLE_VALUE, S_OK,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CONVERTIBLESLATEMODE, SM_DIGITIZER,
};

const PROCESS_PER_MONITOR_DPI_AWARE: i32 = 2;
const MDT_EFFECTIVE_DPI: u32 = 0;
const NID_INTEGRATED_TOUCH: i32 = 0x01;
const NID_READY: i32 = 0x80;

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
        let res = (|| -> Result<(), String> {
            let proc = GetProcAddress(module, s!("SetProcessDpiAwareness")).ok_or_else(|| {
                "GetProcAddress(SetProcessDpiAwareness) returned null".to_string()
            })?;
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
        })();
        let _ = FreeLibrary(module);
        res
    }
}

/// Возвращает эффективный DPI монитора (`GetDpiForMonitor` из `shcore.dll`, Windows 8.1+).
/// При недоступности `shcore.dll` возвращает стандартный `96`.
pub fn get_dpi_for_monitor(hmonitor_raw: isize) -> u32 {
    if hmonitor_raw == 0 {
        return 96;
    }
    type GetDpiForMonitorFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut u32) -> HRESULT;

    // SAFETY: динамически загружаем `shcore.dll!GetDpiForMonitor` (Windows 8.1+)
    // с откатом к 96 DPI, не добавляя статических импортов `shcore.dll`.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("shcore.dll")) else {
            return 96;
        };
        let dpi = (|| -> u32 {
            let Some(proc) = GetProcAddress(module, s!("GetDpiForMonitor")) else {
                return 96;
            };
            let func: GetDpiForMonitorFn = transmute(proc);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let hr = func(
                hmonitor_raw as *mut c_void,
                MDT_EFFECTIVE_DPI,
                &mut dpi_x,
                &mut dpi_y,
            );
            if hr == S_OK && (72..=480).contains(&dpi_x) {
                dpi_x
            } else {
                96
            }
        })();
        let _ = FreeLibrary(module);
        dpi
    }
}

/// Возвращает `true`, если устройство работает в режиме планшета без подключённой клавиатуры
/// (`SM_CONVERTIBLESLATEMODE == 0`, Windows 8+, плюс наличие встроенного сенсора).
pub fn is_tablet_slate_mode() -> bool {
    // SAFETY: `GetSystemMetrics` (`user32.dll`, Windows 8+ для `SM_CONVERTIBLESLATEMODE`).
    unsafe {
        let slate = GetSystemMetrics(SM_CONVERTIBLESLATEMODE) == 0;
        let digitizer = GetSystemMetrics(SM_DIGITIZER);
        let has_touch =
            (digitizer & (NID_INTEGRATED_TOUCH | NID_READY)) == (NID_INTEGRATED_TOUCH | NID_READY);
        slate && has_touch
    }
}

/// Показывает сенсорную клавиатуру при фокусе на поле ввода в режиме планшета (docs/DESIGN.md).
/// На Windows 8.1 у настольных приложений клавиатура сама не появляется, поэтому запускаем `TabTip.exe`.
/// На Windows 10/11 сначала пробуем COM-интерфейс `ITipInvocation`, затем `TabTip.exe`.
pub fn maybe_show_touch_keyboard(hwnd_raw: isize) {
    if !is_tablet_slate_mode() {
        return;
    }

    // win10+: ITipInvocation COM (`CLSID_UIHostNoLaunch`); fallback: TabTip.exe на Windows 8.1 в режиме планшета.
    if try_toggle_tip_invocation_win10(hwnd_raw) {
        return;
    }

    if let Some(tabtip) = find_tabtip_exe() {
        let _ = Command::new(tabtip)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn find_tabtip_exe() -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(3);
    if let Some(w64) = std::env::var_os("CommonProgramW6432") {
        candidates.push(
            PathBuf::from(w64)
                .join("Microsoft Shared")
                .join("Ink")
                .join("TabTip.exe"),
        );
    }
    if let Some(common) = std::env::var_os("CommonProgramFiles") {
        candidates.push(
            PathBuf::from(common)
                .join("Microsoft Shared")
                .join("Ink")
                .join("TabTip.exe"),
        );
    }
    candidates.push(PathBuf::from(
        r"C:\Program Files\Common Files\Microsoft Shared\Ink\TabTip.exe",
    ));
    candidates.into_iter().find(|p| p.exists())
}

// win10+: вызов `ITipInvocation::Toggle(hwnd)` через COM `CLSID_UIHostNoLaunch`; fallback: `TabTip.exe`.
fn try_toggle_tip_invocation_win10(hwnd_raw: isize) -> bool {
    use windows::core::Interface;
    use windows::Win32::System::Com::{
        CoCreateInstance, CLSCTX_INPROC_HANDLER, CLSCTX_LOCAL_SERVER,
    };

    // CLSID_UIHostNoLaunch = {4CE576FA-83DC-4F88-951C-9D0782B4E376}
    // IID_ITipInvocation   = {37C994E7-432B-4834-A2F7-DCE1F13B834B}
    const CLSID_UI_HOST_NO_LAUNCH: GUID = GUID::from_u128(0x4CE576FA_83DC_4F88_951C_9D0782B4E376);
    const IID_ITIP_INVOCATION: GUID = GUID::from_u128(0x37C994E7_432B_4834_A2F7_DCE1F13B834B);

    #[repr(C)]
    struct ITipInvocationVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        toggle: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    }

    if hwnd_raw == 0 {
        return false;
    }

    // SAFETY: на Windows 8.1 `CLSID_UIHostNoLaunch` отсутствует и `CoCreateInstance` возвращает ошибку,
    // после чего срабатывает fallback на `TabTip.exe`. На Windows 10+ интерфейс имеет стандартный vtable
    // `IUnknown` + `Toggle(HWND)`.
    unsafe {
        let Ok(unk): Result<windows::core::IUnknown, _> = CoCreateInstance(
            &CLSID_UI_HOST_NO_LAUNCH,
            None,
            CLSCTX_INPROC_HANDLER | CLSCTX_LOCAL_SERVER,
        ) else {
            return false;
        };
        let mut tip_ptr: *mut c_void = std::ptr::null_mut();
        let hr = unk.query(&IID_ITIP_INVOCATION, &mut tip_ptr);
        if hr.is_err() || tip_ptr.is_null() {
            return false;
        }
        let vtbl = *(tip_ptr as *const *const ITipInvocationVtbl);
        let toggle_hr = ((*vtbl).toggle)(tip_ptr, hwnd_raw as *mut c_void);
        ((*vtbl).release)(tip_ptr);
        toggle_hr == S_OK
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
