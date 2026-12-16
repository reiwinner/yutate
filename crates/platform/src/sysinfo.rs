//! Сбор сведений о системе для «Отчёта для разработчика» (PLAN §5, R12, R14).
//! Все Win32-вызовы ограничены белым списком DLL Windows 8.1 (`kernel32`, `advapi32`, `ntdll`).

use std::mem::{size_of, transmute};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, MAX_PATH};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{
    GetNativeSystemInfo, PROCESSOR_ARCHITECTURE_AMD64, PROCESSOR_ARCHITECTURE_ARM,
    PROCESSOR_ARCHITECTURE_ARM64, PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
};

use crate::{logical_cpu_count, paths, query_memory_stats};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Снимок параметров графического конвейера, передаваемый из `metro-ui`.
#[derive(Debug, Clone, Default)]
pub struct GpuSnapshot {
    pub adapter_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_mib: u64,
    pub driver: String,
    pub feature_level: String,
    pub video_support: bool,
    pub dpi: u32,
}

/// Информация о фильтрах Windows Embedded (риск R12).
#[derive(Debug, Clone, Default)]
pub struct EmbeddedFiltersInfo {
    pub uwf_installed: bool,
    pub uwf_enabled: bool,
    pub uwf_volumes: Vec<String>,
    pub keyboard_filter_enabled: bool,
    pub edge_swipe_blocked: bool,
}

/// Статус Universal CRT (риск R14 — нужен Python внутри yt-dlp).
#[derive(Debug, Clone, Default)]
pub struct UcrtStatus {
    pub system_present: bool,
    pub system_path: Option<String>,
    pub app_local_present: bool,
}

/// Собранные сведения о системе (без персональных данных и секретов).
#[derive(Debug, Clone)]
pub struct SystemInfo {
    pub app_version: String,
    pub os_product_name: String,
    pub os_edition: String,
    pub os_version_numeric: String,
    pub os_build: String,
    pub os_arch: String,
    pub logical_cpus: u32,
    pub working_set_mib: f64,
    pub peak_working_set_mib: f64,
    pub commit_mib: f64,
    pub embedded: EmbeddedFiltersInfo,
    pub gpu: GpuSnapshot,
    pub ucrt: UcrtStatus,
    pub data_dir_free_mib: Option<u64>,
    pub exe_dir_free_mib: Option<u64>,
    pub ytdlp_version: String,
    pub qjs_version: String,
}

impl SystemInfo {
    /// Форматирует сведения в читаемый текстовый файл для включения в ZIP-отчёт.
    pub fn format_report(&self) -> String {
        let mut out = String::with_capacity(2048);
        let (_, ts) = paths::local_timestamp_parts();
        out.push_str("=== Yutate Developer Report ===\n");
        out.push_str(&format!("Generated: {ts}\n"));
        out.push_str(&format!("Yutate version: {}\n\n", self.app_version));

        out.push_str("[Windows]\n");
        out.push_str(&format!("ProductName: {}\n", self.os_product_name));
        out.push_str(&format!("EditionID: {}\n", self.os_edition));
        out.push_str(&format!("Version: {}\n", self.os_version_numeric));
        out.push_str(&format!("Build: {}\n", self.os_build));
        out.push_str(&format!(
            "Architecture: {} (logical CPUs: {})\n\n",
            self.os_arch, self.logical_cpus
        ));

        out.push_str("[Embedded Filters / R12]\n");
        out.push_str(&format!("UWF installed: {}\n", self.embedded.uwf_installed));
        out.push_str(&format!("UWF enabled: {}\n", self.embedded.uwf_enabled));
        if self.embedded.uwf_volumes.is_empty() {
            out.push_str("UWF protected volumes: none\n");
        } else {
            out.push_str(&format!(
                "UWF protected volumes: {}\n",
                self.embedded.uwf_volumes.join(", ")
            ));
        }
        out.push_str(&format!(
            "Keyboard filter enabled: {}\n",
            self.embedded.keyboard_filter_enabled
        ));
        out.push_str(&format!(
            "Edge swipe blocked: {}\n\n",
            self.embedded.edge_swipe_blocked
        ));

        out.push_str("[Graphics / Direct3D]\n");
        out.push_str(&format!(
            "Adapter: {} (vendor=0x{:04x}, device=0x{:04x}, dedicated={} MiB)\n",
            self.gpu.adapter_name,
            self.gpu.vendor_id,
            self.gpu.device_id,
            self.gpu.dedicated_video_mib
        ));
        out.push_str(&format!(
            "Driver: {}, FeatureLevel: {}, VideoSupport: {}, DPI: {}\n\n",
            self.gpu.driver, self.gpu.feature_level, self.gpu.video_support, self.gpu.dpi
        ));

        out.push_str("[Memory & Storage]\n");
        out.push_str(&format!(
            "Process RAM: WorkingSet={:.2} MiB, Peak={:.2} MiB, Commit={:.2} MiB\n",
            self.working_set_mib, self.peak_working_set_mib, self.commit_mib
        ));
        out.push_str(&format!(
            "Free space (LOCALAPPDATA): {}\n",
            format_mib_opt(self.data_dir_free_mib)
        ));
        out.push_str(&format!(
            "Free space (exe dir): {}\n\n",
            format_mib_opt(self.exe_dir_free_mib)
        ));

        out.push_str("[Runtime & Video Engine / R14]\n");
        out.push_str(&format!(
            "ucrtbase.dll (system): {} ({})\n",
            self.ucrt.system_present,
            self.ucrt.system_path.as_deref().unwrap_or("not found")
        ));
        out.push_str(&format!(
            "ucrtbase.dll (app-local): {}\n",
            self.ucrt.app_local_present
        ));
        out.push_str(&format!("yt-dlp: {}\n", self.ytdlp_version));
        out.push_str(&format!("qjs: {}\n", self.qjs_version));
        out
    }
}

fn format_mib_opt(v: Option<u64>) -> String {
    match v {
        Some(m) => format!("{m} MiB ({:.2} GiB)", m as f64 / 1024.0),
        None => "unknown".to_string(),
    }
}

/// Собирает полные сведения о системе. Запускать на фоновом потоке (может запускать `yt-dlp --version`).
pub fn collect_system_info(app_version: &str, gpu: GpuSnapshot) -> SystemInfo {
    let (os_product_name, os_edition, reg_build) = read_windows_registry_info();
    let (major, minor, rtl_build) = query_rtl_get_version();
    let os_version_numeric = format!("{major}.{minor}.{rtl_build}");
    let os_build = if reg_build.is_empty() {
        rtl_build.to_string()
    } else {
        reg_build
    };

    let mem = query_memory_stats().unwrap_or_default();
    let data_dir = paths::app_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);

    SystemInfo {
        app_version: app_version.to_string(),
        os_product_name,
        os_edition,
        os_version_numeric,
        os_build,
        os_arch: query_os_arch().to_string(),
        logical_cpus: logical_cpu_count(),
        working_set_mib: mem.working_set_mib(),
        peak_working_set_mib: mem.peak_working_set_mib(),
        commit_mib: mem.commit_mib(),
        embedded: detect_embedded_filters(),
        gpu,
        ucrt: check_ucrt_status(),
        data_dir_free_mib: query_free_space_mib(&data_dir),
        exe_dir_free_mib: paths::exe_dir().as_deref().and_then(query_free_space_mib),
        ytdlp_version: probe_ytdlp_version(),
        qjs_version: probe_qjs_version(),
    }
}

/// Быстрая проверка: включён ли Unified Write Filter (для предупреждения при старте, риск R12).
pub fn is_uwf_enabled() -> bool {
    detect_embedded_filters().uwf_enabled
}

/// Проверяет наличие `ucrtbase.dll` в системе и рядом с `tools\yt-dlp\` (риск R14).
pub fn check_ucrt_status() -> UcrtStatus {
    // SAFETY: `LoadLibraryW`, `GetModuleFileNameW`, `FreeLibrary` — стандартные API `kernel32.dll`.
    let (system_present, system_path) = unsafe {
        match LoadLibraryW(w!("ucrtbase.dll")) {
            Ok(module) => {
                let mut buf = [0u16; MAX_PATH as usize];
                let len = GetModuleFileNameW(module, &mut buf) as usize;
                let path = if len > 0 && len <= buf.len() {
                    Some(String::from_utf16_lossy(&buf[..len]))
                } else {
                    None
                };
                let _ = FreeLibrary(module);
                (true, path)
            }
            Err(_) => (false, None),
        }
    };

    let app_local_present = paths::exe_dir()
        .map(|d| {
            d.join("tools").join("yt-dlp").join("ucrtbase.dll").exists()
                || d.join("ucrtbase.dll").exists()
        })
        .unwrap_or(false);

    UcrtStatus {
        system_present,
        system_path,
        app_local_present,
    }
}

fn query_os_arch() -> &'static str {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: `GetNativeSystemInfo` доступен с Windows XP (`kernel32.dll`).
    unsafe { GetNativeSystemInfo(&mut info) };
    // SAFETY: читаем поле `wProcessorArchitecture` структуры `SYSTEM_INFO`.
    let arch = unsafe { info.Anonymous.Anonymous.wProcessorArchitecture };
    match arch {
        PROCESSOR_ARCHITECTURE_AMD64 => "x64",
        PROCESSOR_ARCHITECTURE_INTEL => "x86",
        PROCESSOR_ARCHITECTURE_ARM64 => "arm64",
        PROCESSOR_ARCHITECTURE_ARM => "arm",
        _ => "unknown",
    }
}

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

fn query_rtl_get_version() -> (u32, u32, u32) {
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    // SAFETY: `ntdll.dll!RtlGetVersion` доступен с Windows 2000 и возвращает реальную версию ОС.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("ntdll.dll")) else {
            return (0, 0, 0);
        };
        let res = (|| -> (u32, u32, u32) {
            let Some(proc) = GetProcAddress(module, s!("RtlGetVersion")) else {
                return (0, 0, 0);
            };
            let func: RtlGetVersionFn = transmute(proc);
            let mut info = RtlOsVersionInfoW {
                dw_os_version_info_size: size_of::<RtlOsVersionInfoW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
            };
            if func(&mut info) == 0 {
                (
                    info.dw_major_version,
                    info.dw_minor_version,
                    info.dw_build_number,
                )
            } else {
                (0, 0, 0)
            }
        })();
        let _ = FreeLibrary(module);
        res
    }
}

fn read_windows_registry_info() -> (String, String, String) {
    let subkey = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let product = reg_read_sz(HKEY_LOCAL_MACHINE, subkey, "ProductName")
        .unwrap_or_else(|| "Windows (unknown)".to_string());
    let edition = reg_read_sz(HKEY_LOCAL_MACHINE, subkey, "EditionID").unwrap_or_default();
    let build = reg_read_sz(HKEY_LOCAL_MACHINE, subkey, "CurrentBuildNumber").unwrap_or_default();
    let ubr = reg_read_dword(HKEY_LOCAL_MACHINE, subkey, "UBR");
    let display_ver = reg_read_sz(HKEY_LOCAL_MACHINE, subkey, "DisplayVersion")
        .or_else(|| reg_read_sz(HKEY_LOCAL_MACHINE, subkey, "ReleaseId"));

    let mut full_build = build;
    if let Some(u) = ubr {
        if !full_build.is_empty() {
            full_build.push('.');
        }
        full_build.push_str(&u.to_string());
    }
    if let Some(dv) = display_ver {
        if !dv.is_empty() {
            full_build.push_str(&format!(" ({dv})"));
        }
    }

    (product, edition, full_build)
}

pub fn detect_embedded_filters() -> EmbeddedFiltersInfo {
    let mut info = EmbeddedFiltersInfo::default();

    // UWF: сервис `uwfvol` (Start != 4) и `Parameters\Static\CurrentSettings\FilterEnabled`.
    if let Some(start) = reg_read_dword(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Services\uwfvol",
        "Start",
    ) {
        info.uwf_installed = true;
        let current_key = r"SYSTEM\CurrentControlSet\Services\uwfvol\Parameters\Static\CurrentSettings";
        let filter_enabled = reg_read_dword(HKEY_LOCAL_MACHINE, current_key, "FilterEnabled")
            .unwrap_or(0)
            != 0;
        // Start == 0/1/2/3 (не SERVICE_DISABLED = 4) + FilterEnabled == 1.
        info.uwf_enabled = start != 4 && filter_enabled;

        let volumes_key = format!(r"{current_key}\Volumes");
        for sub in reg_enum_subkeys(HKEY_LOCAL_MACHINE, &volumes_key) {
            let vol_key = format!(r"{volumes_key}\{sub}");
            let protected = reg_read_dword(HKEY_LOCAL_MACHINE, &vol_key, "Protected").unwrap_or(0);
            if protected != 0 {
                let drive = reg_read_sz(HKEY_LOCAL_MACHINE, &vol_key, "DriveLetter")
                    .unwrap_or_else(|| sub.clone());
                info.uwf_volumes.push(drive);
            }
        }
    }

    // Фильтр клавиатуры Embedded 8.1 (`MsKeyboardFilter`).
    if let Some(start) = reg_read_dword(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Services\MsKeyboardFilter",
        "Start",
    ) {
        info.keyboard_filter_enabled = start != 4;
    }

    // Политика блокировки жестов от краёв экрана (`AllowEdgeSwipe == 0`).
    if let Some(allow) = reg_read_dword(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Policies\Microsoft\Windows\EdgeUI",
        "AllowEdgeSwipe",
    ) {
        info.edge_swipe_blocked = allow == 0;
    }

    info
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_read_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey = HKEY::default();

    // SAFETY: `RegOpenKeyExW` / `RegQueryValueExW` / `RegCloseKey` — стандартные API `advapi32.dll` (Windows 2000+).
    unsafe {
        if RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut kind = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        let query_len = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut byte_len),
        );
        if query_len.is_err() || kind != REG_SZ || byte_len == 0 || byte_len > 8192 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; byte_len as usize];
        let query_data = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if query_data.is_err() {
            return None;
        }
        let u16_slice: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&ch| ch != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16_slice))
    }
}

fn reg_read_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let subkey_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey = HKEY::default();

    // SAFETY: `RegOpenKeyExW` / `RegQueryValueExW` / `RegCloseKey` из `advapi32.dll`.
    unsafe {
        if RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut kind = REG_VALUE_TYPE(0);
        let mut data: u32 = 0;
        let mut byte_len: u32 = size_of::<u32>() as u32;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && kind == REG_DWORD {
            Some(data)
        } else {
            None
        }
    }
}

fn reg_enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let subkey_w = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    let mut names = Vec::new();

    // SAFETY: `RegOpenKeyExW` / `RegEnumKeyExW` / `RegCloseKey` из `advapi32.dll`.
    unsafe {
        if RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return names;
        }
        let mut idx = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let res = RegEnumKeyExW(
                hkey,
                idx,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            );
            if res.is_err() {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
            if idx > 64 {
                break;
            }
        }
        let _ = RegCloseKey(hkey);
    }
    names
}

fn query_free_space_mib(path: &Path) -> Option<u64> {
    let wide = to_wide_null(&path.to_string_lossy());
    let mut free_avail: u64 = 0;
    // SAFETY: `GetDiskFreeSpaceExW` — стандартный API `kernel32.dll` (Windows 2000+).
    let res = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_avail),
            None,
            None,
        )
    };
    if res.is_ok() {
        Some(free_avail / (1024 * 1024))
    } else {
        None
    }
}

fn probe_ytdlp_version() -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(ed) = paths::exe_dir() {
        candidates.push(ed.join("tools").join("yt-dlp").join("yt-dlp.exe"));
        candidates.push(ed.join("tools").join("yt-dlp").join("yt-dlp_x86.exe"));
    }
    let app_data = paths::app_data_dir();
    candidates.push(app_data.join("yt-dlp").join("current").join("yt-dlp.exe"));
    candidates.push(
        app_data
            .join("yt-dlp")
            .join("current")
            .join("yt-dlp_x86.exe"),
    );

    for exe in candidates {
        if exe.exists() {
            return run_tool_version(&exe, &["--version"], Duration::from_secs(4));
        }
    }
    "not installed".to_string()
}

fn probe_qjs_version() -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(ed) = paths::exe_dir() {
        candidates.push(ed.join("tools").join("qjs.exe"));
    }
    candidates.push(paths::app_data_dir().join("tools").join("qjs.exe"));

    for exe in candidates {
        if exe.exists() {
            return run_tool_version(&exe, &["--version"], Duration::from_secs(3));
        }
    }
    "not installed".to_string()
}

fn run_tool_version(exe: &Path, args: &[&str], timeout: Duration) -> String {
    let tmp = paths::tmp_dir();
    let _ = std::fs::create_dir_all(&tmp);
    let Ok(mut child) = Command::new(exe)
        .args(args)
        .current_dir(&tmp)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return format!("present at {} (failed to spawn)", exe.display());
    };

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                if let Ok(out) = child.wait_with_output() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !s.is_empty() {
                        return s.lines().next().unwrap_or(&s).to_string();
                    }
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if !err.is_empty() {
                        return err.lines().next().unwrap_or(&err).to_string();
                    }
                }
                return format!("present at {}", exe.display());
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return format!("present at {} (version check timed out)", exe.display());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return format!("present at {}", exe.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_system_info_and_formats_report() {
        let info = collect_system_info(
            "26.12.16.1",
            GpuSnapshot {
                adapter_name: "Test GPU".to_string(),
                driver: "Hardware".to_string(),
                feature_level: "9_3".to_string(),
                video_support: true,
                dpi: 96,
                ..Default::default()
            },
        );
        assert!(!info.os_product_name.is_empty());
        assert!(info.logical_cpus >= 1);
        assert!(info.data_dir_free_mib.is_some());
        let text = info.format_report();
        assert!(text.contains("Yutate Developer Report"));
        assert!(text.contains("UWF enabled:"));
        assert!(text.contains("ucrtbase.dll (system):"));
        assert!(text.contains("FeatureLevel: 9_3"));
    }
}
