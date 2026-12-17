//! Разбор `yt-dlp -J` в проигрываемые потоки и варианты качества (D-020, D-008).

use serde::Deserialize;

/// Видеокодек / аудиокодек, как его понимает Media Foundation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Vp9,
    Av1,
    Aac,
    Opus,
    Other,
}

impl Codec {
    pub fn from_codec_string(s: &str) -> Self {
        let s = s.to_ascii_lowercase();
        if s.starts_with("avc1") || s.starts_with("avc3") || s == "h264" {
            Codec::H264
        } else if s.starts_with("vp09") || s.starts_with("vp9") {
            Codec::Vp9
        } else if s.starts_with("av01") {
            Codec::Av1
        } else if s.starts_with("mp4a") || s == "aac" {
            Codec::Aac
        } else if s.starts_with("opus") {
            Codec::Opus
        } else {
            Codec::Other
        }
    }

    /// Короткое имя для подписи качества («720p · H.264»).
    pub fn display(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Vp9 => "VP9",
            Codec::Av1 => "AV1",
            Codec::Aac => "AAC",
            Codec::Opus => "Opus",
            Codec::Other => "?",
        }
    }
}

/// Что умеет воспроизводить эта машина (заполняет плеер по `IsTypeSupported`, задача 0.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecCaps {
    /// Видеокодеки в порядке предпочтения пользователя; неподдерживаемые не включать.
    pub video: Vec<Codec>,
    pub opus_audio: bool,
}

impl Default for CodecCaps {
    /// Windows 8.1 без расширений: только H.264 + AAC.
    fn default() -> Self {
        Self {
            video: vec![Codec::H264],
            opus_audio: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// Только видео (DASH).
    Video,
    /// Только звук (DASH).
    Audio,
    /// Готовый файл видео + звук (itag 18).
    Muxed,
}

/// Один поток из ответа yt-dlp.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamFormat {
    pub itag: String,
    pub kind: StreamKind,
    pub url: String,
    /// `mp4` / `webm` / `m4a`.
    pub ext: String,
    pub codec: Codec,
    /// Точная строка для MSE: `avc1.4D401F`, `mp4a.40.2`.
    pub codec_string: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// кбит/с.
    pub tbr: f64,
    pub filesize: Option<u64>,
    /// Заголовки, которые yt-dlp требует отправлять на CDN.
    pub http_headers: Vec<(String, String)>,
    /// Дорожка с «уменьшенным динамическим диапазоном» — не выбираем по умолчанию.
    pub drc: bool,
    /// Число аудиоканалов (для предпочтения стерео AAC 140 вместо 5.1 itag 258 на 8.1).
    pub audio_channels: Option<u32>,
    pub language: Option<String>,
}

impl StreamFormat {
    /// MIME для `IMFMediaSourceExtension::AddSourceBuffer`.
    pub fn mime(&self) -> String {
        let container = match (self.kind, self.ext.as_str()) {
            (StreamKind::Audio, "webm") => "audio/webm",
            (StreamKind::Audio, _) => "audio/mp4",
            (_, "webm") => "video/webm",
            _ => "video/mp4",
        };
        format!("{container}; codecs=\"{}\"", self.codec_string)
    }
}

/// Всё, что нужно плееру и странице видео.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayableStreams {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: String,
    pub duration_secs: f64,
    pub is_live: bool,
    /// Unix-время истечения ссылок (параметр `expire`).
    pub expires_at: Option<u64>,
    pub video: Vec<StreamFormat>,
    pub audio: Vec<StreamFormat>,
    pub muxed: Vec<StreamFormat>,
    /// Субтитры: ручные, автоматические на языке оригинала и переводы на языки интерфейса.
    pub captions: Vec<crate::captions::CaptionTrack>,
    /// Главы (пусто, если автор их не разметил).
    pub chapters: Vec<crate::captions::Chapter>,
}

/// Вариант качества в меню плеера.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityOption {
    pub height: u32,
    pub fps: u32,
    pub codec: Codec,
    /// DASH: itag видео + itag звука. Готовый файл: только `video_itag`.
    pub video_itag: String,
    pub audio_itag: Option<String>,
    pub progressive: bool,
}

impl QualityOption {
    /// «720p · H.264», «720p60 · H.264», «360p · H.264» + суффикс для готового файла.
    /// Суффикс передаёт интерфейс из таблицы локализации (например « · запасной»).
    /// Вариант «только звук»: аудиодорожка `m4a` как готовый файл, без видео.
    pub fn is_audio_only(&self) -> bool {
        self.progressive && self.height == 0
    }

    pub fn label(&self, progressive_suffix: &str) -> String {
        if self.is_audio_only() {
            return format!("♪ {}", self.codec.display());
        }
        let fps = if self.fps > 30 {
            self.fps.to_string()
        } else {
            String::new()
        };
        let base = format!("{}p{} · {}", self.height, fps, self.codec.display());
        if self.progressive {
            format!("{base}{progressive_suffix}")
        } else {
            base
        }
    }
}

// ------------------------------------------------------------------ JSON yt-dlp

#[derive(Deserialize)]
struct RawInfo {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    uploader: Option<String>,
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    is_live: Option<bool>,
    #[serde(default)]
    formats: Vec<RawFormat>,
    #[serde(default)]
    subtitles: Option<crate::captions::RawSubs>,
    #[serde(default)]
    automatic_captions: Option<crate::captions::RawSubs>,
    #[serde(default)]
    chapters: Option<Vec<crate::captions::RawChapter>>,
}

#[derive(Deserialize)]
struct RawFormat {
    format_id: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    vcodec: Option<String>,
    #[serde(default)]
    acodec: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    fps: Option<f64>,
    #[serde(default)]
    tbr: Option<f64>,
    #[serde(default)]
    filesize: Option<u64>,
    #[serde(default)]
    filesize_approx: Option<u64>,
    #[serde(default)]
    http_headers: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    audio_channels: Option<u32>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    has_drm: Option<bool>,
}

fn real_codec(c: &Option<String>) -> Option<&str> {
    c.as_deref().filter(|c| !c.is_empty() && *c != "none")
}

/// Разбирает вывод `yt-dlp -J` (BOM допускается).
pub fn parse_ytdlp_json(json: &str) -> Result<PlayableStreams, String> {
    let json = json.trim_start_matches('\u{feff}');
    let info: RawInfo = serde_json::from_str(json).map_err(|e| format!("yt-dlp JSON: {e}"))?;
    let mut out = PlayableStreams {
        video_id: info.id,
        title: info.title,
        channel: info.channel.or(info.uploader).unwrap_or_default(),
        channel_id: info.channel_id.unwrap_or_default(),
        duration_secs: info.duration.unwrap_or(0.0),
        is_live: info.is_live.unwrap_or(false),
        expires_at: None,
        video: Vec::new(),
        audio: Vec::new(),
        muxed: Vec::new(),
        captions: crate::captions::select_tracks(
            info.subtitles.as_ref(),
            info.automatic_captions.as_ref(),
            &crate::captions::UI_LANGS,
        ),
        chapters: crate::captions::chapters_from_raw(info.chapters, info.duration.unwrap_or(0.0)),
    };
    for f in info.formats {
        // Только прямые https-ссылки: HLS/SABR/storyboard плеер не умеет (D-004).
        if f.protocol.as_deref() != Some("https") || f.has_drm == Some(true) {
            continue;
        }
        let Some(url) = f.url else { continue };
        let v = real_codec(&f.vcodec);
        let a = real_codec(&f.acodec);
        let (kind, codec_string) = match (v, a) {
            (Some(v), Some(_)) => (StreamKind::Muxed, v.to_string()),
            (Some(v), None) => (StreamKind::Video, v.to_string()),
            (None, Some(a)) => (StreamKind::Audio, a.to_string()),
            (None, None) => continue,
        };
        if out.expires_at.is_none() {
            out.expires_at = url_param(&url, "expire").and_then(|s| s.parse().ok());
        }
        let fmt = StreamFormat {
            drc: f.format_id.contains("drc"),
            itag: f.format_id,
            kind,
            ext: f.ext.unwrap_or_default(),
            codec: Codec::from_codec_string(&codec_string),
            codec_string,
            width: f.width.unwrap_or(0),
            height: f.height.unwrap_or(0),
            fps: f.fps.map(|x| x.round() as u32).unwrap_or(0),
            tbr: f.tbr.unwrap_or(0.0),
            filesize: f.filesize.or(f.filesize_approx),
            http_headers: f
                .http_headers
                .map(|h| h.into_iter().collect())
                .unwrap_or_default(),
            audio_channels: f.audio_channels,
            language: f.language,
            url,
        };
        match kind {
            StreamKind::Video => out.video.push(fmt),
            StreamKind::Audio => out.audio.push(fmt),
            StreamKind::Muxed => out.muxed.push(fmt),
        }
    }
    Ok(out)
}

fn url_param<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == name).then_some(v)
    })
}

impl PlayableStreams {
    /// «Только звук»: лучшая AAC-дорожка (m4a играет Media Foundation на 8.1 как обычный файл).
    pub fn audio_only_option(&self) -> Option<QualityOption> {
        let a = self
            .audio
            .iter()
            .filter(|a| a.codec == Codec::Aac && a.ext != "webm")
            .max_by(|x, y| {
                let key = |f: &StreamFormat| {
                    (
                        !f.drc,
                        f.audio_channels.unwrap_or(2) <= 2,
                        (f.tbr * 10.0) as i64,
                    )
                };
                key(x).cmp(&key(y))
            })?;
        Some(QualityOption {
            height: 0,
            fps: 0,
            codec: a.codec,
            video_itag: a.itag.clone(),
            audio_itag: None,
            progressive: true,
        })
    }

    /// Лучшая аудиодорожка: AAC 128k без DRC; Opus — только если умеем.
    pub fn best_audio(&self, caps: &CodecCaps) -> Option<&StreamFormat> {
        self.audio
            .iter()
            .filter(|a| a.codec == Codec::Aac || (a.codec == Codec::Opus && caps.opus_audio))
            .max_by(|x, y| {
                let key = |f: &StreamFormat| {
                    (
                        !f.drc,
                        f.audio_channels.unwrap_or(2) <= 2,
                        f.codec == Codec::Aac,
                        // 140 (128k) лучше 139 (48k); слишком жирное не нужно
                        (f.tbr.min(160.0) * 10.0) as i64,
                    )
                };
                key(x).cmp(&key(y))
            })
    }

    /// Варианты качества для меню: по одному на высоту (и fps), кодек — первый подходящий из `caps`.
    /// Отсортированы от лучшего к худшему; в конце — готовый файл (itag 18), если есть.
    pub fn quality_options(&self, caps: &CodecCaps) -> Vec<QualityOption> {
        let mut opts: Vec<QualityOption> = Vec::new();
        if let Some(audio) = self.best_audio(caps) {
            let mut heights: Vec<(u32, u32)> = self
                .video
                .iter()
                .filter(|v| caps.video.contains(&v.codec) && v.height > 0)
                .map(|v| (v.height, v.fps))
                .collect();
            heights.sort_unstable_by(|a, b| b.cmp(a));
            heights.dedup();
            for (h, fps) in heights {
                // Кодек по порядку предпочтения пользователя.
                let pick = caps.video.iter().find_map(|c| {
                    self.video
                        .iter()
                        .filter(|v| v.height == h && v.fps == fps && v.codec == *c)
                        .max_by(|a, b| {
                            a.tbr
                                .partial_cmp(&b.tbr)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });
                if let Some(v) = pick {
                    opts.push(QualityOption {
                        height: h,
                        fps,
                        codec: v.codec,
                        video_itag: v.itag.clone(),
                        audio_itag: Some(audio.itag.clone()),
                        progressive: false,
                    });
                }
            }
        }
        for m in &self.muxed {
            if caps.video.contains(&m.codec) {
                opts.push(QualityOption {
                    height: m.height,
                    fps: m.fps,
                    codec: m.codec,
                    video_itag: m.itag.clone(),
                    audio_itag: None,
                    progressive: true,
                });
            }
        }
        opts
    }

    /// Качество по умолчанию: лучшее DASH не выше `max_height`, иначе готовый файл.
    pub fn default_quality(&self, caps: &CodecCaps, max_height: u32) -> Option<QualityOption> {
        let opts = self.quality_options(caps);
        opts.iter()
            .find(|o| !o.progressive && o.height <= max_height)
            .or_else(|| opts.iter().find(|o| o.progressive))
            .or_else(|| opts.last())
            .cloned()
    }

    /// Можно ли что-то проиграть на этой машине. Если нет — нужен полный путь извлечения (D-020).
    pub fn is_playable(&self, caps: &CodecCaps) -> bool {
        !self.quality_options(caps).is_empty()
    }

    pub fn format(&self, itag: &str) -> Option<&StreamFormat> {
        self.video
            .iter()
            .chain(&self.audio)
            .chain(&self.muxed)
            .find(|f| f.itag == itag)
    }

    /// Свежи ли ссылки: истекают не раньше чем через `margin_secs`.
    pub fn is_fresh(&self, now_unix: u64, margin_secs: u64) -> bool {
        match self.expires_at {
            Some(exp) => exp > now_unix.saturating_add(margin_secs),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PlayableStreams {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let s = std::fs::read_to_string(&path).expect("fixture");
        parse_ytdlp_json(&s).expect("parse")
    }

    #[test]
    fn audio_only_option_is_aac_progressive() {
        for name in ["ytdlp-bbb-dash.json", "ytdlp-rick-default.json"] {
            let p = fixture(name);
            let a = p.audio_only_option().expect("aac audio");
            assert!(a.is_audio_only());
            assert_eq!(a.codec, Codec::Aac);
            assert!(p.format(&a.video_itag).is_some());
            assert!(a.label("").starts_with('♪'));
        }
    }

    #[test]
    fn parses_visionos_like_dash_without_muxed() {
        let p = fixture("ytdlp-bbb-dash.json");
        assert_eq!(p.video_id, "YE7VzlLtp-4");
        assert_eq!(p.channel, "Blender");
        assert!(p.muxed.is_empty());
        assert!(p
            .video
            .iter()
            .any(|v| v.itag == "136" && v.codec == Codec::H264));
        assert!(p.expires_at.is_some());
        let caps = CodecCaps::default();
        let audio = p.best_audio(&caps).unwrap();
        assert_eq!(audio.itag, "140", "AAC 128k, not DRC");
        let opts = p.quality_options(&caps);
        assert_eq!(opts[0].height, 720);
        assert!(opts.iter().all(|o| o.codec == Codec::H264));
        let def = p.default_quality(&caps, 720).unwrap();
        assert_eq!(def.video_itag, "136");
        assert_eq!(def.audio_itag.as_deref(), Some("140"));
        assert_eq!(def.label(" · файл"), "720p · H.264");
    }

    #[test]
    fn parses_default_clients_with_itag18_and_skips_hls() {
        let p = fixture("ytdlp-rick-default.json");
        assert_eq!(p.muxed.len(), 1);
        assert_eq!(p.muxed[0].itag, "18");
        assert!(
            p.video.iter().all(|v| !v.url.contains("manifest")),
            "HLS skipped"
        );
        let caps = CodecCaps::default();
        let opts = p.quality_options(&caps);
        let last = opts.last().unwrap();
        assert!(last.progressive);
        assert_eq!(last.label(" · запасной"), "360p · H.264 · запасной");
        // Ограничение 720p даже когда есть 1080p H.264.
        assert_eq!(p.default_quality(&caps, 720).unwrap().height, 720);
        assert_eq!(p.default_quality(&caps, 1080).unwrap().height, 1080);
    }

    #[test]
    fn codec_preference_on_newer_windows() {
        let p = fixture("ytdlp-rick-default.json");
        let caps = CodecCaps {
            video: vec![Codec::Av1, Codec::Vp9, Codec::H264],
            opus_audio: true,
        };
        let def = p.default_quality(&caps, 1080).unwrap();
        assert_eq!(def.codec, Codec::Av1);
        assert_eq!(def.label(""), "1080p · AV1");
    }

    #[test]
    fn mime_strings_for_mse() {
        let p = fixture("ytdlp-bbb-dash.json");
        assert_eq!(
            p.format("136").unwrap().mime(),
            "video/mp4; codecs=\"avc1.4D401F\""
        );
        assert_eq!(
            p.format("140").unwrap().mime(),
            "audio/mp4; codecs=\"mp4a.40.2\""
        );
    }

    #[test]
    fn freshness() {
        let mut p = fixture("ytdlp-bbb-dash.json");
        p.expires_at = Some(1_000);
        assert!(p.is_fresh(100, 600));
        assert!(!p.is_fresh(500, 600));
    }

    #[test]
    fn nothing_playable_without_h264() {
        let mut p = fixture("ytdlp-bbb-dash.json");
        p.video.retain(|v| v.codec != Codec::H264);
        assert!(!p.is_playable(&CodecCaps::default()));
    }
}
