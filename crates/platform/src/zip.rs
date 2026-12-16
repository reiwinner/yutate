//! Чистый Rust-писатель стандартных ZIP-архивов (PKZIP STORE + CRC-32 IEEE) для «Отчёта для разработчика».
//! Не добавляет внешних зависимостей и системных DLL; архивы открываются Проводником Windows 8.1+,
//! PowerShell `Expand-Archive`, 7-Zip и Python `zipfile`.

use std::io::Write;

const LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4B50;
const CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4B50;
const EOCD_SIG: u32 = 0x0605_4B50;
const UTF8_FLAG: u16 = 0x0800;

struct ZipEntryMeta {
    name: Vec<u8>,
    crc32: u32,
    size: u32,
    local_header_offset: u32,
}

/// Простой потоковый писатель ZIP-архива (метод STORE, UTF-8 имена файлов).
pub struct ZipWriter<W: Write> {
    out: W,
    offset: u32,
    entries: Vec<ZipEntryMeta>,
}

impl<W: Write> ZipWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            offset: 0,
            entries: Vec::new(),
        }
    }

    /// Добавляет файл `name` (с разделителями `/`) и данными `data` в архив.
    pub fn add_file(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let norm_name = name.replace('\\', "/");
        let name_bytes = norm_name.into_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| "zip entry name too long".to_string())?;
        let data_len =
            u32::try_from(data.len()).map_err(|_| "zip entry exceeds 4 GiB limit".to_string())?;
        let crc = crc32_ieee(data);
        let local_offset = self.offset;

        // Local file header (30 bytes + name)
        let mut header = [0u8; 30];
        header[0..4].copy_from_slice(&LOCAL_FILE_HEADER_SIG.to_le_bytes());
        header[4..6].copy_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        header[6..8].copy_from_slice(&UTF8_FLAG.to_le_bytes()); // general purpose bit flag
        header[8..10].copy_from_slice(&0u16.to_le_bytes()); // method: STORE
        header[10..12].copy_from_slice(&0u16.to_le_bytes()); // mod time
        header[12..14].copy_from_slice(&0x5990u16.to_le_bytes()); // mod date (2026-12-16)
        header[14..18].copy_from_slice(&crc.to_le_bytes());
        header[18..22].copy_from_slice(&data_len.to_le_bytes());
        header[22..26].copy_from_slice(&data_len.to_le_bytes());
        header[26..28].copy_from_slice(&name_len.to_le_bytes());
        header[28..30].copy_from_slice(&0u16.to_le_bytes()); // extra len

        self.write_all_tracked(&header)?;
        self.write_all_tracked(&name_bytes)?;
        self.write_all_tracked(data)?;

        self.entries.push(ZipEntryMeta {
            name: name_bytes,
            crc32: crc,
            size: data_len,
            local_header_offset: local_offset,
        });
        Ok(())
    }

    /// Записывает Central Directory и End of Central Directory record.
    pub fn finish(mut self) -> Result<W, String> {
        let cd_start = self.offset;
        let entry_count = u16::try_from(self.entries.len())
            .map_err(|_| "too many zip entries".to_string())?;

        // Собираем метаданные перед записью, чтобы не держать заимствование `self.entries`.
        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            let name_len = entry.name.len() as u16;
            let mut cd = [0u8; 46];
            cd[0..4].copy_from_slice(&CENTRAL_DIR_HEADER_SIG.to_le_bytes());
            cd[4..6].copy_from_slice(&20u16.to_le_bytes()); // version made by
            cd[6..8].copy_from_slice(&20u16.to_le_bytes()); // version needed
            cd[8..10].copy_from_slice(&UTF8_FLAG.to_le_bytes());
            cd[10..12].copy_from_slice(&0u16.to_le_bytes()); // STORE
            cd[12..14].copy_from_slice(&0u16.to_le_bytes()); // mod time
            cd[14..16].copy_from_slice(&0x5990u16.to_le_bytes()); // mod date
            cd[16..20].copy_from_slice(&entry.crc32.to_le_bytes());
            cd[20..24].copy_from_slice(&entry.size.to_le_bytes());
            cd[24..28].copy_from_slice(&entry.size.to_le_bytes());
            cd[28..30].copy_from_slice(&name_len.to_le_bytes());
            cd[30..32].copy_from_slice(&0u16.to_le_bytes()); // extra len
            cd[32..34].copy_from_slice(&0u16.to_le_bytes()); // comment len
            cd[34..36].copy_from_slice(&0u16.to_le_bytes()); // disk number
            cd[36..38].copy_from_slice(&0u16.to_le_bytes()); // internal attrs
            cd[38..42].copy_from_slice(&0u32.to_le_bytes()); // external attrs
            cd[42..46].copy_from_slice(&entry.local_header_offset.to_le_bytes());

            self.write_all_tracked(&cd)?;
            self.write_all_tracked(&entry.name)?;
        }

        let cd_size = self.offset.saturating_sub(cd_start);
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&EOCD_SIG.to_le_bytes());
        eocd[4..6].copy_from_slice(&0u16.to_le_bytes());
        eocd[6..8].copy_from_slice(&0u16.to_le_bytes());
        eocd[8..10].copy_from_slice(&entry_count.to_le_bytes());
        eocd[10..12].copy_from_slice(&entry_count.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_start.to_le_bytes());
        eocd[20..22].copy_from_slice(&0u16.to_le_bytes());

        self.write_all_tracked(&eocd)?;
        self.out
            .flush()
            .map_err(|e| format!("zip flush failed: {e}"))?;
        Ok(self.out)
    }

    fn write_all_tracked(&mut self, buf: &[u8]) -> Result<(), String> {
        self.out
            .write_all(buf)
            .map_err(|e| format!("zip write failed: {e}"))?;
        self.offset = self
            .offset
            .checked_add(buf.len() as u32)
            .ok_or_else(|| "zip archive exceeds 4 GiB".to_string())?;
        Ok(())
    }
}

/// Стандартный IEEE 802.3 CRC-32 (полином `0xEDB88320`).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_standard_check_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
    }

    #[test]
    fn builds_valid_pkzip_structure() {
        let mut zw = ZipWriter::new(Vec::new());
        zw.add_file("system-info.txt", b"hello yutate").unwrap();
        zw.add_file("logs/yutate.log", b"line1\nline2\n").unwrap();
        let bytes = zw.finish().unwrap();

        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        let eocd_pos = bytes.len() - 22;
        assert_eq!(&bytes[eocd_pos..eocd_pos + 4], b"PK\x05\x06");
        let count = u16::from_le_bytes([bytes[eocd_pos + 10], bytes[eocd_pos + 11]]);
        assert_eq!(count, 2);
    }
}
