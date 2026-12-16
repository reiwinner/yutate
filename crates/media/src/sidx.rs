//! Разбор ISO-BMFF (fMP4) заголовков `ftyp` + `moov` + `sidx` (ISO/IEC 14496-12 §8.16.3)
//! для посегментной загрузки и точной перемотки DASH-потоков YouTube.
//! Полностью безопасный Rust (0 `unsafe`).

/// Один медиасегмент (`moof` + `mdat`) из бокса `sidx`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DashSegment {
    pub index: usize,
    /// Смещение первого байта (включительно).
    pub byte_start: u64,
    /// Смещение последнего байта (включительно, для HTTP `Range: bytes=start-end`).
    pub byte_end: u64,
    /// Время начала сегмента в секундах.
    pub start_secs: f64,
    /// Длительность сегмента в секундах.
    pub duration_secs: f64,
}

impl DashSegment {
    pub fn end_secs(&self) -> f64 {
        self.start_secs + self.duration_secs
    }

    pub fn byte_len(&self) -> u64 {
        self.byte_end.saturating_sub(self.byte_start) + 1
    }
}

/// Результат разбора начального буфера fMP4-потока.
#[derive(Debug, Clone)]
pub enum SidxParseOutcome {
    /// Нужны дополнительные байты с начала файла (до `needed_bytes`, включительно),
    /// чтобы дочитать полный `moov` / `sidx`.
    NeedMoreBytes { needed_bytes: u64 },
    /// Успешно извлечён init-сегмент (`0..init_end_exclusive`) и индекс сегментов `sidx`.
    Parsed(DashTrackIndex),
    /// Бокс `sidx` отсутствует (поток начался сразу с `moof`/`mdat` без `sidx`).
    NoSidx { init_end_exclusive: u64 },
}

/// Индекс DASH-дорожки: init-сегмент и таблица медиасегментов.
#[derive(Debug, Clone)]
pub struct DashTrackIndex {
    pub init_bytes: Vec<u8>,
    pub timescale: u32,
    pub total_duration_secs: f64,
    pub segments: Vec<DashSegment>,
}

impl DashTrackIndex {
    /// Возвращает индекс сегмента, покрывающего момент `time_secs` (или ближайшего к нему).
    pub fn find_segment_for_time(&self, time_secs: f64) -> usize {
        if self.segments.is_empty() || time_secs <= 0.0 {
            return 0;
        }
        let idx = self
            .segments
            .partition_point(|s| s.end_secs() <= time_secs + 0.001);
        idx.min(self.segments.len() - 1)
    }
}

fn read_be_u16(data: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_be_bytes(b))
}

fn read_be_u32(data: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

fn read_be_u64(data: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = data.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_be_bytes(b))
}

/// Разбирает начало fMP4-потока (`ftyp`, `moov`, `sidx`).
/// Ожидает срез, начинающийся с байта 0 файла.
pub fn parse_fmp4_init_and_sidx(prefix: &[u8]) -> Result<SidxParseOutcome, String> {
    let mut off = 0usize;
    let mut moov_end: Option<usize> = None;

    while off + 8 <= prefix.len() {
        let size32 = read_be_u32(prefix, off).ok_or("truncated box size")?;
        let box_type = &prefix[off + 4..off + 8];
        let (box_size, header_len): (u64, usize) = if size32 == 1 {
            if off + 16 > prefix.len() {
                return Ok(SidxParseOutcome::NeedMoreBytes {
                    needed_bytes: (off + 16) as u64,
                });
            }
            let sz64 = read_be_u64(prefix, off + 8).ok_or("truncated largesize")?;
            (sz64, 16)
        } else if size32 == 0 {
            return Err("unbounded ISO-BMFF box (size=0) before sidx".to_string());
        } else {
            (size32 as u64, 8)
        };

        if box_size < header_len as u64 {
            return Err(format!("invalid ISO-BMFF box size {box_size} at {off}"));
        }

        let box_end_u64 = (off as u64)
            .checked_add(box_size)
            .ok_or("box offset overflow")?;

        if box_end_u64 > prefix.len() as u64 {
            // Если это служебный бокс (`ftyp`, `moov`, `sidx`, `free`, `emsg`), просим догрузить его целиком.
            if matches!(box_type, b"ftyp" | b"moov" | b"sidx" | b"free" | b"skip") {
                return Ok(SidxParseOutcome::NeedMoreBytes {
                    needed_bytes: box_end_u64,
                });
            }
            // Дошли до `moof`/`mdat` без `sidx`.
            if let Some(end) = moov_end {
                return Ok(SidxParseOutcome::NoSidx {
                    init_end_exclusive: end as u64,
                });
            }
            return Err("reached media data before moov box".to_string());
        }

        let box_end = box_end_u64 as usize;

        if box_type == b"moov" {
            moov_end = Some(box_end);
        } else if box_type == b"sidx" {
            let init_end = moov_end.ok_or("found sidx before moov")?;
            let payload = &prefix[off + header_len..box_end];
            let (timescale, total_duration_secs, segments) =
                parse_sidx_payload(payload, box_end_u64)?;
            return Ok(SidxParseOutcome::Parsed(DashTrackIndex {
                init_bytes: prefix[..init_end].to_vec(),
                timescale,
                total_duration_secs,
                segments,
            }));
        } else if box_type == b"moof" || box_type == b"mdat" {
            if let Some(end) = moov_end {
                return Ok(SidxParseOutcome::NoSidx {
                    init_end_exclusive: end as u64,
                });
            }
            return Err("found moof/mdat before moov".to_string());
        }

        off = box_end;
    }

    // Не хватило байт до появления `sidx` (или `moof`).
    Ok(SidxParseOutcome::NeedMoreBytes {
        needed_bytes: (prefix.len() as u64).saturating_add(16 * 1024),
    })
}

fn parse_sidx_payload(
    payload: &[u8],
    sidx_end_offset: u64,
) -> Result<(u32, f64, Vec<DashSegment>), String> {
    if payload.len() < 12 {
        return Err("sidx payload too short".to_string());
    }
    let version = payload[0];
    let timescale = read_be_u32(payload, 8).ok_or("sidx missing timescale")?;
    if timescale == 0 {
        return Err("sidx timescale is 0".to_string());
    }

    let (earliest_pts, first_offset, mut pos) = if version == 0 {
        if payload.len() < 24 {
            return Err("sidx v0 payload too short".to_string());
        }
        let ept = read_be_u32(payload, 12).ok_or("sidx v0 ept")? as u64;
        let foff = read_be_u32(payload, 16).ok_or("sidx v0 first_offset")? as u64;
        (ept, foff, 20usize)
    } else if version == 1 {
        if payload.len() < 32 {
            return Err("sidx v1 payload too short".to_string());
        }
        let ept = read_be_u64(payload, 12).ok_or("sidx v1 ept")?;
        let foff = read_be_u64(payload, 20).ok_or("sidx v1 first_offset")?;
        (ept, foff, 28usize)
    } else {
        return Err(format!("unsupported sidx version {version}"));
    };

    // 2 байта reserved + 2 байта reference_count
    let ref_count = read_be_u16(payload, pos + 2).ok_or("sidx missing reference_count")? as usize;
    pos += 4;

    if payload.len() < pos + ref_count * 12 {
        return Err(format!(
            "sidx truncated: need {} bytes for {ref_count} refs, got {}",
            pos + ref_count * 12,
            payload.len()
        ));
    }

    let mut segments = Vec::with_capacity(ref_count);
    let mut byte_cursor = sidx_end_offset
        .checked_add(first_offset)
        .ok_or("sidx first_offset overflow")?;
    let mut pts_cursor = earliest_pts;

    for idx in 0..ref_count {
        let w0 = read_be_u32(payload, pos).ok_or("sidx ref w0")?;
        let sub_dur = read_be_u32(payload, pos + 4).ok_or("sidx ref duration")? as u64;
        pos += 12;

        let ref_type = (w0 >> 31) & 1;
        let ref_size = (w0 & 0x7FFF_FFFF) as u64;
        if ref_size == 0 {
            continue;
        }
        let byte_start = byte_cursor;
        let byte_end = byte_cursor + ref_size - 1;
        byte_cursor += ref_size;

        if ref_type == 0 {
            let start_secs = pts_cursor as f64 / timescale as f64;
            let duration_secs = sub_dur as f64 / timescale as f64;
            segments.push(DashSegment {
                index: idx,
                byte_start,
                byte_end,
                start_secs,
                duration_secs,
            });
        }
        pts_cursor = pts_cursor.saturating_add(sub_dur);
    }

    let total_duration_secs = segments.last().map(DashSegment::end_secs).unwrap_or(0.0);

    Ok((timescale, total_duration_secs, segments))
}

/// Строит запасной индекс из кусков фиксированного размера, если у потока нет `sidx`.
pub fn build_fixed_chunk_segments(
    init_end_exclusive: u64,
    total_filesize: u64,
    total_duration_secs: f64,
    chunk_bytes: u64,
) -> Vec<DashSegment> {
    if total_filesize <= init_end_exclusive || chunk_bytes == 0 {
        return Vec::new();
    }
    let media_bytes = total_filesize - init_end_exclusive;
    let mut segments = Vec::new();
    let mut cursor = init_end_exclusive;
    let mut idx = 0usize;
    while cursor < total_filesize {
        let end = (cursor + chunk_bytes - 1).min(total_filesize - 1);
        let frac_start = (cursor - init_end_exclusive) as f64 / media_bytes as f64;
        let frac_end = (end + 1 - init_end_exclusive) as f64 / media_bytes as f64;
        let start_secs = frac_start * total_duration_secs;
        let duration_secs = (frac_end - frac_start) * total_duration_secs;
        segments.push(DashSegment {
            index: idx,
            byte_start: cursor,
            byte_end: end,
            start_secs,
            duration_secs,
        });
        cursor = end + 1;
        idx += 1;
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_box(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn parses_synthetic_ftyp_moov_sidx_v0() {
        let mut data = Vec::new();
        data.extend_from_slice(&make_box(b"ftyp", &[0u8; 16]));
        data.extend_from_slice(&make_box(b"moov", &[1u8; 40]));
        let init_len = data.len();

        // sidx v0: timescale=1000, ept=0, first_offset=0, 2 segments (5s & 5s, 1000 & 2000 bytes)
        let mut sidx_body = Vec::new();
        sidx_body.extend_from_slice(&[0u8, 0, 0, 0]); // version=0, flags=0
        sidx_body.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        sidx_body.extend_from_slice(&1000u32.to_be_bytes()); // timescale
        sidx_body.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
        sidx_body.extend_from_slice(&0u32.to_be_bytes()); // first_offset
        sidx_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
        sidx_body.extend_from_slice(&2u16.to_be_bytes()); // reference_count
                                                          // ref 0: size=1000, dur=5000ms
        sidx_body.extend_from_slice(&1000u32.to_be_bytes());
        sidx_body.extend_from_slice(&5000u32.to_be_bytes());
        sidx_body.extend_from_slice(&0x8000_0000u32.to_be_bytes());
        // ref 1: size=2000, dur=5000ms
        sidx_body.extend_from_slice(&2000u32.to_be_bytes());
        sidx_body.extend_from_slice(&5000u32.to_be_bytes());
        sidx_body.extend_from_slice(&0x8000_0000u32.to_be_bytes());

        data.extend_from_slice(&make_box(b"sidx", &sidx_body));
        let sidx_end = data.len() as u64;

        let parsed = match parse_fmp4_init_and_sidx(&data).expect("parse ok") {
            SidxParseOutcome::Parsed(idx) => idx,
            other => panic!("expected Parsed, got {other:?}"),
        };

        assert_eq!(parsed.init_bytes.len(), init_len);
        assert_eq!(parsed.timescale, 1000);
        assert!((parsed.total_duration_secs - 10.0).abs() < 1e-6);
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].byte_start, sidx_end);
        assert_eq!(parsed.segments[0].byte_end, sidx_end + 999);
        assert_eq!(parsed.segments[1].byte_start, sidx_end + 1000);
        assert_eq!(parsed.segments[1].byte_end, sidx_end + 2999);
        assert_eq!(parsed.find_segment_for_time(0.0), 0);
        assert_eq!(parsed.find_segment_for_time(4.9), 0);
        assert_eq!(parsed.find_segment_for_time(5.0), 1);
        assert_eq!(parsed.find_segment_for_time(99.0), 1);
    }

    #[test]
    fn requests_more_bytes_when_sidx_truncated() {
        let mut data = Vec::new();
        data.extend_from_slice(&make_box(b"ftyp", &[0u8; 8]));
        data.extend_from_slice(&make_box(b"moov", &[1u8; 16]));
        // Начало заголовка sidx на 4000 байт, но в буфере только 16 байт.
        data.extend_from_slice(&4000u32.to_be_bytes());
        data.extend_from_slice(b"sidx");
        data.extend_from_slice(&[0u8; 8]);

        match parse_fmp4_init_and_sidx(&data).expect("parse") {
            SidxParseOutcome::NeedMoreBytes { needed_bytes } => {
                assert_eq!(needed_bytes, (16 + 24 + 4000) as u64);
            }
            other => panic!("expected NeedMoreBytes, got {other:?}"),
        }
    }
}
