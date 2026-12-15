use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_offset: u32,
    raw_size: u32,
}

impl Section {
    fn rva_to_offset(self, rva: u32) -> Option<usize> {
        let span = self.virtual_size.max(self.raw_size);
        if rva >= self.virtual_address && rva < self.virtual_address.saturating_add(span) {
            let delta = rva - self.virtual_address;
            if delta < self.raw_size {
                return Some((self.raw_offset + delta) as usize);
            }
        }
        None
    }
}

fn read_u16(data: &[u8], off: usize) -> Result<u16, String> {
    let bytes: [u8; 2] = data
        .get(off..off + 2)
        .ok_or_else(|| format!("unexpected EOF reading u16 at 0x{off:x}"))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let bytes: [u8; 4] = data
        .get(off..off + 4)
        .ok_or_else(|| format!("unexpected EOF reading u32 at 0x{off:x}"))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_cstr(data: &[u8], off: usize) -> Result<String, String> {
    let slice = data
        .get(off..)
        .ok_or_else(|| format!("string offset 0x{off:x} out of bounds"))?;
    let len = slice
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| format!("unterminated string at 0x{off:x}"))?;
    Ok(String::from_utf8_lossy(&slice[..len]).into_owned())
}

fn rva_to_offset(sections: &[Section], rva: u32) -> Option<usize> {
    sections.iter().find_map(|s| s.rva_to_offset(rva))
}

/// Разбирает таблицы импорта (обычную и delay-load) PE32/PE32+ файла
/// и возвращает отсортированный список имён импортируемых DLL (в нижнем регистре).
pub fn parse_pe_imports(data: &[u8]) -> Result<BTreeSet<String>, String> {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return Err("not a valid PE file (missing MZ header)".to_string());
    }

    let pe_off = read_u32(data, 0x3C)? as usize;
    if data.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Err("not a valid PE file (missing PE signature)".to_string());
    }

    let coff_off = pe_off + 4;
    let num_sections = read_u16(data, coff_off + 2)? as usize;
    let opt_header_size = read_u16(data, coff_off + 16)? as usize;
    let opt_off = coff_off + 20;

    let magic = read_u16(data, opt_off)?;
    let (data_dir_off, num_rva_off, image_base) = match magic {
        0x10B => (
            opt_off + 96,
            opt_off + 92,
            read_u32(data, opt_off + 28)? as u64,
        ),
        0x20B => {
            let lo = read_u32(data, opt_off + 24)? as u64;
            let hi = read_u32(data, opt_off + 28)? as u64;
            (opt_off + 112, opt_off + 108, lo | (hi << 32))
        }
        _ => return Err(format!("unsupported PE optional header magic 0x{magic:x}")),
    };

    let num_rva = read_u32(data, num_rva_off)? as usize;
    let sec_table_off = opt_off + opt_header_size;

    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let off = sec_table_off + i * 40;
        sections.push(Section {
            virtual_size: read_u32(data, off + 8)?,
            virtual_address: read_u32(data, off + 12)?,
            raw_size: read_u32(data, off + 16)?,
            raw_offset: read_u32(data, off + 20)?,
        });
    }

    let mut imports = BTreeSet::new();

    // 1. Обычная таблица импорта (Data Directory index 1).
    if num_rva > 1 {
        let import_rva = read_u32(data, data_dir_off + 8)?;
        let import_size = read_u32(data, data_dir_off + 12)?;
        if import_rva != 0 && import_size != 0 {
            let mut desc_off = rva_to_offset(&sections, import_rva).ok_or_else(|| {
                format!("import directory RVA 0x{import_rva:x} not in any section")
            })?;
            loop {
                let orig_first_thunk = read_u32(data, desc_off)?;
                let time_date = read_u32(data, desc_off + 4)?;
                let forwarder = read_u32(data, desc_off + 8)?;
                let name_rva = read_u32(data, desc_off + 12)?;
                let first_thunk = read_u32(data, desc_off + 16)?;
                if orig_first_thunk == 0
                    && time_date == 0
                    && forwarder == 0
                    && name_rva == 0
                    && first_thunk == 0
                {
                    break;
                }
                if name_rva != 0 {
                    let name_off = rva_to_offset(&sections, name_rva).ok_or_else(|| {
                        format!("import DLL name RVA 0x{name_rva:x} not in any section")
                    })?;
                    imports.insert(read_cstr(data, name_off)?.to_ascii_lowercase());
                }
                desc_off += 20;
            }
        }
    }

    // 2. Delay-load таблица импорта (Data Directory index 13).
    if num_rva > 13 {
        let delay_rva = read_u32(data, data_dir_off + 13 * 8)?;
        let delay_size = read_u32(data, data_dir_off + 13 * 8 + 4)?;
        if delay_rva != 0 && delay_size != 0 {
            let mut desc_off = rva_to_offset(&sections, delay_rva).ok_or_else(|| {
                format!("delay-import directory RVA 0x{delay_rva:x} not in any section")
            })?;
            loop {
                let attrs = read_u32(data, desc_off)?;
                let name_val = read_u32(data, desc_off + 4)?;
                let hmod = read_u32(data, desc_off + 8)?;
                let iat = read_u32(data, desc_off + 12)?;
                if attrs == 0 && name_val == 0 && hmod == 0 && iat == 0 {
                    break;
                }
                if name_val != 0 {
                    let name_rva = if attrs & 1 != 0 {
                        name_val
                    } else {
                        (name_val as u64).saturating_sub(image_base) as u32
                    };
                    if let Some(name_off) = rva_to_offset(&sections, name_rva) {
                        imports.insert(read_cstr(data, name_off)?.to_ascii_lowercase());
                    }
                }
                desc_off += 32;
            }
        }
    }

    Ok(imports)
}

pub fn parse_whitelist(content: &str) -> BTreeSet<String> {
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_ascii_lowercase)
        .collect()
}

pub fn check_imports_against_whitelist(
    imports: &BTreeSet<String>,
    whitelist: &BTreeSet<String>,
) -> Vec<String> {
    imports
        .iter()
        .filter(|dll| !whitelist.contains(*dll))
        .cloned()
        .collect()
}

pub fn run_deps_check(exe_path: &Path, whitelist_path: &Path) -> Result<(), String> {
    let exe_bytes =
        fs::read(exe_path).map_err(|e| format!("failed to read {}: {e}", exe_path.display()))?;
    let whitelist_raw = fs::read_to_string(whitelist_path)
        .map_err(|e| format!("failed to read {}: {e}", whitelist_path.display()))?;

    let imports = parse_pe_imports(&exe_bytes)?;
    let whitelist = parse_whitelist(&whitelist_raw);
    let forbidden = check_imports_against_whitelist(&imports, &whitelist);

    println!(
        "deps-check: {} ({} bytes)",
        exe_path.display(),
        exe_bytes.len()
    );
    println!("Imported DLLs ({}):", imports.len());
    for dll in &imports {
        let status = if whitelist.contains(dll) {
            "OK"
        } else {
            "FORBIDDEN"
        };
        println!("  [{status}] {dll}");
    }

    if !forbidden.is_empty() {
        return Err(format!(
            "forbidden DLL imports detected: {}. Check static CRT (+crt-static) or discuss with orchestrator.",
            forbidden.join(", ")
        ));
    }

    println!("deps-check: PASS");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_ignores_comments_and_case() {
        let wl = parse_whitelist("# comment\nKERNEL32.dll\n  User32.DLL \n\n");
        assert!(wl.contains("kernel32.dll"));
        assert!(wl.contains("user32.dll"));
        assert_eq!(wl.len(), 2);
    }

    #[test]
    fn catches_vcruntime_and_ucrt_dlls() {
        let wl = parse_whitelist("kernel32.dll\nuser32.dll\n");
        let imports: BTreeSet<String> = [
            "kernel32.dll",
            "vcruntime140.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let forbidden = check_imports_against_whitelist(&imports, &wl);
        assert_eq!(
            forbidden,
            vec![
                "api-ms-win-crt-runtime-l1-1-0.dll".to_string(),
                "vcruntime140.dll".to_string(),
            ]
        );
    }
}
