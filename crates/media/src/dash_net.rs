//! Сетевая подача DASH-сегментов для MSE (`reqwest` + `rustls`, заголовки yt-dlp,
//! буфер вперёд ≤ 60 с, очистка позади воспроизведения через `Remove`).
//!
//! Полностью безопасный Rust (0 `unsafe`). Все сетевые запросы выполняются на фоновом
//! `tokio`-рантайме и никогда не блокируют UI-поток.

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};

use crate::mse::TimeRange;
use crate::sidx::{
    build_fixed_chunk_segments, parse_fmp4_init_and_sidx, DashTrackIndex, SidxParseOutcome,
};

/// Начальный диапазон для разбора `ftyp` + `moov` + `sidx`.
pub const INITIAL_PREFIX_BYTES: u64 = 16 * 1024;
/// Верхний предел загрузки init + sidx (защита памяти, AGENTS.md правило 4).
pub const MAX_INIT_SIDX_BYTES: u64 = 2 * 1024 * 1024;
/// Максимальный размер одного DASH-сегмента (защита памяти, AGENTS.md правило 4).
pub const MAX_SEGMENT_BYTES: usize = 8 * 1024 * 1024;
/// Размер фиксированного чанка, если у потока отсутствует бокс `sidx`.
pub const FALLBACK_CHUNK_BYTES: u64 = 512 * 1024;
/// Жёсткий потолок буфера вперёд (PLAN.md §4.1, 1.A2: ≤ 60 с).
pub const MAX_BUFFER_AHEAD_SECS: f64 = 60.0;
/// Порог запуска удаления старых буферизованных данных позади текущей позиции.
pub const EVICT_TRIGGER_BEHIND_SECS: f64 = 25.0;
/// Сколько секунд буфера оставлять позади текущей позиции после `Remove`.
pub const EVICT_KEEP_BEHIND_SECS: f64 = 15.0;
/// Таймаут одного HTTP Range-запроса сегмента.
const RANGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

/// Ошибка сетевой загрузки сегмента / индекса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Сервер вернул HTTP 403 (чаще всего истекла или отклонена подпись URL).
    Forbidden,
    /// Другой неуспешный HTTP-статус (например 404, 5xx).
    HttpStatus(u16),
    /// Сетевая ошибка, таймаут, TLS или сбой чтения потока.
    Network(String),
    /// Ошибка разбора fMP4 / `sidx`.
    InvalidContainer(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden => write!(f, "HTTP 403"),
            Self::HttpStatus(code) => write!(f, "HTTP {code}"),
            Self::Network(msg) => write!(f, "network: {msg}"),
            Self::InvalidContainer(msg) => write!(f, "container: {msg}"),
        }
    }
}

/// Убирает query и fragment из URL перед записью в лог (AGENTS.md правило 6).
pub fn sanitize_url_for_log(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        if let Ok(mut parsed) = reqwest::Url::parse(url) {
            parsed.set_query(None);
            parsed.set_fragment(None);
            return parsed.to_string();
        }
    }
    url.split('?').next().unwrap_or(url).to_string()
}

/// Спецификация одной DASH-дорожки для фонового загрузчика.
#[derive(Debug, Clone)]
pub struct DashTrackSource {
    pub itag: String,
    pub mime: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub filesize: Option<u64>,
}

/// Скачивает диапазон байт `start..=end_inclusive` с заголовками yt-dlp и повтором при временных сбоях.
pub async fn fetch_range_bytes(
    client: &reqwest::Client,
    url: &str,
    base_headers: &[(String, String)],
    start: u64,
    end_inclusive: u64,
    max_cap: usize,
) -> Result<(u16, Vec<u8>), FetchError> {
    let mut last_err = FetchError::Network("no attempts".to_string());
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(400 * attempt as u64)).await;
        }
        let mut headers = HeaderMap::new();
        for (k, v) in base_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }
        let range_str = format!("bytes={start}-{end_inclusive}");
        if let Ok(hv) = HeaderValue::from_str(&range_str) {
            headers.insert(RANGE, hv);
        }

        let resp = match client
            .get(url)
            .headers(headers)
            .timeout(RANGE_REQUEST_TIMEOUT)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = FetchError::Network(e.to_string());
                continue;
            }
        };

        let status = resp.status().as_u16();
        if status == 403 {
            return Err(FetchError::Forbidden);
        }
        if status == 404 {
            return Err(FetchError::HttpStatus(404));
        }
        if status != 200 && status != 206 {
            last_err = FetchError::HttpStatus(status);
            continue;
        }

        let expected = (end_inclusive.saturating_sub(start) + 1) as usize;
        let mut buf = Vec::with_capacity(expected.min(max_cap));
        let mut resp = resp;
        let mut read_err = None;
        while let Some(chunk_res) = resp.chunk().await.transpose() {
            match chunk_res {
                Ok(chunk) => {
                    let remaining = max_cap.saturating_sub(buf.len());
                    if remaining == 0 {
                        break;
                    }
                    let take = chunk.len().min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if buf.len() >= expected && status == 200 {
                        break;
                    }
                }
                Err(e) => {
                    read_err = Some(e.to_string());
                    break;
                }
            }
        }
        if let Some(e) = read_err {
            last_err = FetchError::Network(e);
            continue;
        }
        return Ok((status, buf));
    }
    Err(last_err)
}

/// Загружает init-сегмент и таблицу сегментов `sidx` (или строит запасной индекс чанков).
pub async fn load_track_index(
    client: reqwest::Client,
    src: DashTrackSource,
    fallback_duration: f64,
) -> Result<DashTrackIndex, FetchError> {
    let (_, prefix) = fetch_range_bytes(
        &client,
        &src.url,
        &src.headers,
        0,
        INITIAL_PREFIX_BYTES - 1,
        MAX_INIT_SIDX_BYTES as usize,
    )
    .await?;

    match parse_fmp4_init_and_sidx(&prefix).map_err(FetchError::InvalidContainer)? {
        SidxParseOutcome::Parsed(idx) => Ok(idx),
        SidxParseOutcome::NeedMoreBytes { needed_bytes } => {
            let capped = needed_bytes.min(MAX_INIT_SIDX_BYTES);
            let (_, bigger) = fetch_range_bytes(
                &client,
                &src.url,
                &src.headers,
                0,
                capped.saturating_sub(1),
                MAX_INIT_SIDX_BYTES as usize,
            )
            .await?;
            match parse_fmp4_init_and_sidx(&bigger).map_err(FetchError::InvalidContainer)? {
                SidxParseOutcome::Parsed(idx) => Ok(idx),
                SidxParseOutcome::NoSidx { init_end_exclusive } => {
                    let init_bytes = bigger[..init_end_exclusive as usize].to_vec();
                    let total_size = src.filesize.unwrap_or(bigger.len() as u64);
                    let segments = build_fixed_chunk_segments(
                        init_end_exclusive,
                        total_size,
                        fallback_duration,
                        FALLBACK_CHUNK_BYTES,
                    );
                    Ok(DashTrackIndex {
                        init_bytes,
                        timescale: 1000,
                        total_duration_secs: fallback_duration,
                        segments,
                    })
                }
                SidxParseOutcome::NeedMoreBytes { needed_bytes: nb } => {
                    Err(FetchError::InvalidContainer(format!(
                        "init+sidx exceeded safety cap ({nb} > {MAX_INIT_SIDX_BYTES})"
                    )))
                }
            }
        }
        SidxParseOutcome::NoSidx { init_end_exclusive } => {
            let init_bytes = prefix[..init_end_exclusive as usize].to_vec();
            let total_size = src.filesize.unwrap_or(prefix.len() as u64);
            let segments = build_fixed_chunk_segments(
                init_end_exclusive,
                total_size,
                fallback_duration,
                FALLBACK_CHUNK_BYTES,
            );
            Ok(DashTrackIndex {
                init_bytes,
                timescale: 1000,
                total_duration_secs: fallback_duration,
                segments,
            })
        }
    }
}

/// Вычисляет устаревший диапазон для удаления сразу после перемотки.
pub fn stale_range_after_seek(ranges: &[TimeRange], anchor_secs: f64) -> Option<(f64, f64)> {
    ranges
        .iter()
        .find(|r| r.end < anchor_secs - 5.0 || r.start > anchor_secs + MAX_BUFFER_AHEAD_SECS)
        .map(|r| (r.start, r.end))
}

/// Вычисляет диапазон позади воспроизведения, который пора удалить через `IMFSourceBuffer::Remove`.
pub fn behind_eviction_range(ranges: &[TimeRange], current_time: f64) -> Option<(f64, f64)> {
    let first = ranges.first()?;
    if current_time > EVICT_TRIGGER_BEHIND_SECS
        && first.start < current_time - EVICT_TRIGGER_BEHIND_SECS
    {
        let evict_end = (current_time - EVICT_KEEP_BEHIND_SECS).max(0.0);
        if evict_end > first.start + 1.0 {
            return Some((0.0, evict_end));
        }
    }
    None
}

/// Проверяет, укладывается ли следующий сегмент в потолок буфера вперёд (`≤ 60 с`).
pub fn segment_fits_buffer_window(
    seg_end_secs: f64,
    anchor_secs: f64,
    buffered_ahead_secs: f64,
) -> bool {
    seg_end_secs <= anchor_secs + MAX_BUFFER_AHEAD_SECS || buffered_ahead_secs < 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_url_stripping_query_and_fragment() {
        assert_eq!(
            sanitize_url_for_log(
                "https://rr1---sn.googlevideo.com/videoplayback?expire=123&sig=secret#frag"
            ),
            "https://rr1---sn.googlevideo.com/videoplayback"
        );
        assert_eq!(
            sanitize_url_for_log("C:\\tmp\\v.mp4?tok=1"),
            "C:\\tmp\\v.mp4"
        );
    }

    #[test]
    fn enforces_60s_buffer_ahead_cap() {
        assert!(segment_fits_buffer_window(55.0, 0.0, 50.0));
        assert!(segment_fits_buffer_window(60.0, 0.0, 55.0));
        assert!(!segment_fits_buffer_window(65.0, 0.0, 55.0));
        // Если текущий запас меньше 10 с, разрешаем докачать длинный сегмент, чтобы не заикаться.
        assert!(segment_fits_buffer_window(80.0, 0.0, 5.0));
    }

    #[test]
    fn computes_behind_eviction_and_post_seek_stale_ranges() {
        let ranges = vec![TimeRange {
            start: 0.0,
            end: 50.0,
        }];
        assert_eq!(behind_eviction_range(&ranges, 20.0), None);
        assert_eq!(behind_eviction_range(&ranges, 40.0), Some((0.0, 25.0)));

        let post_seek = vec![
            TimeRange {
                start: 0.0,
                end: 30.0,
            },
            TimeRange {
                start: 120.0,
                end: 135.0,
            },
        ];
        assert_eq!(stale_range_after_seek(&post_seek, 125.0), Some((0.0, 30.0)));
    }
}
