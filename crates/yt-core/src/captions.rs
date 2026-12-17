//! Субтитры и главы из ответа `yt-dlp -J` (бэклог PLAN: «субтитры и главы»).
//!
//! - Дорожки: `subtitles` (загруженные автором) и `automatic_captions` (распознанные YouTube
//!   и их машинный перевод). Переводов — сотни, поэтому в меню берём только автоматические
//!   дорожки на языке оригинала и на языке интерфейса (`select_tracks`).
//! - Формат: `json3` (у автоматических — «бегущие» строки с `aAppend`), запасной — `vtt`.
//! - Показ: в момент `t` — последние две активные реплики (`active_text`), этого хватает и для
//!   обычных, и для «бегущих» автоматических субтитров.
//! - Главы: `chapters` (`start_time`, `end_time`, `title`).

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// Откуда дорожка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionKind {
    /// Загружена автором видео.
    Manual,
    /// Распознана YouTube на языке оригинала.
    Auto,
    /// Машинный перевод автоматических субтитров.
    AutoTranslated,
}

/// Дорожка субтитров для меню плеера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionTrack {
    /// Код языка без суффиксов (`ru`, `en`, `pt-BR`).
    pub lang: String,
    /// Имя языка от yt-dlp (по-английски): запасная подпись, если своего названия нет.
    pub name: String,
    pub kind: CaptionKind,
    /// Ссылка на `json3` (или `vtt`, если `json3` нет).
    pub url: String,
    /// `json3` или `vtt`.
    pub ext: String,
}

/// Глава видео.
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub end: f64,
    pub title: String,
}

/// Одна реплика.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Deserialize)]
pub(crate) struct RawSub {
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
}

pub(crate) type RawSubs = BTreeMap<String, Vec<RawSub>>;

#[derive(Deserialize)]
pub(crate) struct RawChapter {
    #[serde(default)]
    start_time: Option<f64>,
    #[serde(default)]
    end_time: Option<f64>,
    #[serde(default)]
    title: Option<String>,
}

/// Предел ручных дорожек в меню (у некоторых видео их десятки).
const MAX_MANUAL_TRACKS: usize = 12;

/// Лучший файл дорожки: `json3`, иначе `vtt`.
fn pick_file(files: &[RawSub]) -> Option<(&str, &str, Option<&str>)> {
    for want in ["json3", "vtt"] {
        if let Some(f) = files.iter().find(|f| {
            f.ext.as_deref() == Some(want)
                && f.url.as_deref().is_some_and(|u| u.starts_with("https://"))
                && f.protocol.as_deref().is_none_or(|p| p.starts_with("http"))
        }) {
            return Some((f.url.as_deref()?, want, f.name.as_deref()));
        }
    }
    None
}

fn base_lang(key: &str) -> &str {
    key.strip_suffix("-orig").unwrap_or(key)
}

fn same_lang(a: &str, b: &str) -> bool {
    let pa = a.split(['-', '_']).next().unwrap_or(a);
    let pb = b.split(['-', '_']).next().unwrap_or(b);
    pa.eq_ignore_ascii_case(pb)
}

/// Языки интерфейса: для них сохраняем автоматический перевод (остальные сотни переводов не нужны).
pub const UI_LANGS: [&str; 3] = ["ru", "uk", "en"];

/// Дорожки: все ручные (до 12), автоматическая на языке оригинала и автоматические переводы
/// на языки `ui_langs` (кроме языка оригинала). Для меню — `tracks_for_ui`.
pub(crate) fn select_tracks(
    subtitles: Option<&RawSubs>,
    automatic: Option<&RawSubs>,
    ui_langs: &[&str],
) -> Vec<CaptionTrack> {
    let mut out = Vec::new();
    if let Some(subs) = subtitles {
        for (key, files) in subs {
            if key == "live_chat" || out.len() >= MAX_MANUAL_TRACKS {
                continue;
            }
            if let Some((url, ext, name)) = pick_file(files) {
                out.push(CaptionTrack {
                    lang: key.clone(),
                    name: name.unwrap_or(key).to_string(),
                    kind: CaptionKind::Manual,
                    url: url.to_string(),
                    ext: ext.to_string(),
                });
            }
        }
    }
    let Some(auto) = automatic else {
        return out;
    };
    // Язык оригинала: ключ `xx-orig`, иначе дорожка без `tlang=` в ссылке.
    let orig = auto.iter().find(|(k, _)| k.ends_with("-orig")).or_else(|| {
        auto.iter()
            .find(|(_, files)| pick_file(files).is_some_and(|(url, _, _)| !url.contains("tlang=")))
    });
    let mut orig_lang: Option<String> = None;
    if let Some((key, files)) = orig {
        if let Some((url, ext, name)) = pick_file(files) {
            let lang = base_lang(key).to_string();
            let name = name
                .map(|n| n.trim_end_matches(" (Original)").to_string())
                .unwrap_or_else(|| lang.clone());
            orig_lang = Some(lang.clone());
            out.push(CaptionTrack {
                lang,
                name,
                kind: CaptionKind::Auto,
                url: url.to_string(),
                ext: ext.to_string(),
            });
        }
    }
    let Some(orig_lang) = orig_lang else {
        return out;
    };
    for ui_lang in ui_langs {
        if same_lang(&orig_lang, ui_lang) {
            continue;
        }
        let translated = auto.iter().find(|(k, files)| {
            !k.ends_with("-orig")
                && same_lang(k, ui_lang)
                && k.split(['-', '_']).count() == 1
                && pick_file(files).is_some_and(|(url, _, _)| url.contains("tlang="))
        });
        if let Some((key, files)) = translated {
            if let Some((url, ext, name)) = pick_file(files) {
                out.push(CaptionTrack {
                    lang: key.clone(),
                    name: name.unwrap_or(key).to_string(),
                    kind: CaptionKind::AutoTranslated,
                    url: url.to_string(),
                    ext: ext.to_string(),
                });
            }
        }
    }
    out
}

/// Дорожки для меню при языке интерфейса `ui_lang`: перевод — только на этот язык,
/// и только если нет ручной дорожки на нём же.
pub fn tracks_for_ui<'a>(tracks: &'a [CaptionTrack], ui_lang: &str) -> Vec<&'a CaptionTrack> {
    let manual_ui = tracks
        .iter()
        .any(|t| t.kind == CaptionKind::Manual && same_lang(&t.lang, ui_lang));
    tracks
        .iter()
        .filter(|t| {
            t.kind != CaptionKind::AutoTranslated || (!manual_ui && same_lang(&t.lang, ui_lang))
        })
        .collect()
}

/// Дорожка по сохранённому выбору языка: ручная, затем автоматическая, затем перевод.
pub fn preferred_track<'a>(tracks: &[&'a CaptionTrack], lang: &str) -> Option<&'a CaptionTrack> {
    if lang.is_empty() {
        return None;
    }
    for kind in [
        CaptionKind::Manual,
        CaptionKind::Auto,
        CaptionKind::AutoTranslated,
    ] {
        if let Some(t) = tracks
            .iter()
            .find(|t| t.kind == kind && same_lang(&t.lang, lang))
        {
            return Some(t);
        }
    }
    None
}

pub(crate) fn chapters_from_raw(raw: Option<Vec<RawChapter>>, duration: f64) -> Vec<Chapter> {
    let mut out: Vec<Chapter> = raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| {
            let start = c.start_time?.max(0.0);
            let end = c.end_time.unwrap_or(duration).max(start);
            let title = c.title.unwrap_or_default().trim().to_string();
            Some(Chapter { start, end, title })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Одна «глава» на весь ролик — не главы.
    if out.len() < 2 {
        out.clear();
    }
    out
}

/// Глава, в которой находится позиция `pos` (секунды).
pub fn chapter_at(chapters: &[Chapter], pos: f64) -> Option<&Chapter> {
    let idx = chapters.partition_point(|c| c.start <= pos);
    idx.checked_sub(1).and_then(|i| chapters.get(i))
}

/// Разбор `json3`: события с `segs`; пустые (только перевод строки) пропускаются.
pub fn parse_json3(text: &str) -> Result<Vec<Cue>, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("json3: {e}"))?;
    let events = v
        .get("events")
        .and_then(Value::as_array)
        .ok_or("json3: no events")?;
    let mut out = Vec::new();
    for ev in events {
        let Some(segs) = ev.get("segs").and_then(Value::as_array) else {
            continue;
        };
        let text: String = segs
            .iter()
            .filter_map(|s| s.get("utf8").and_then(Value::as_str))
            .collect();
        let text = clean_text(&text);
        if text.is_empty() {
            continue;
        }
        let start = ev.get("tStartMs").and_then(Value::as_u64).unwrap_or(0);
        let dur = ev.get("dDurationMs").and_then(Value::as_u64).unwrap_or(0);
        out.push(Cue {
            start_ms: start,
            end_ms: start + dur.max(1),
            text,
        });
    }
    out.sort_by_key(|c| c.start_ms);
    Ok(out)
}

/// Разбор WebVTT (запасной формат).
pub fn parse_vtt(text: &str) -> Vec<Cue> {
    let mut out = Vec::new();
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((a, b)) = line.split_once("-->") else {
            continue;
        };
        let (Some(start), Some(end)) = (
            vtt_time(a.trim()),
            vtt_time(b.split_whitespace().next().unwrap_or("")),
        ) else {
            continue;
        };
        let mut body = Vec::new();
        while let Some(l) = lines.peek() {
            if l.trim().is_empty() {
                break;
            }
            body.push(strip_tags(l));
            lines.next();
        }
        let text = clean_text(&body.join("\n"));
        if !text.is_empty() {
            out.push(Cue {
                start_ms: start,
                end_ms: end.max(start + 1),
                text,
            });
        }
    }
    out.sort_by_key(|c| c.start_ms);
    // У автоматических VTT строка повторяется в следующей реплике — склеиваем точные повторы подряд.
    let mut merged: Vec<Cue> = Vec::with_capacity(out.len());
    for c in out {
        match merged.last_mut() {
            Some(prev) if prev.text == c.text && c.start_ms <= prev.end_ms + 50 => {
                prev.end_ms = prev.end_ms.max(c.end_ms);
            }
            _ => merged.push(c),
        }
    }
    merged
}

/// `чч:мм:сс.ммм` или `мм:сс.ммм` → миллисекунды.
fn vtt_time(s: &str) -> Option<u64> {
    let (hms, ms) = s.split_once('.').unwrap_or((s, "0"));
    let parts: Vec<u64> = hms
        .split(':')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    let secs = match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [m, s] => m * 60 + s,
        _ => return None,
    };
    let ms: u64 = format!("{:0<3}", &ms[..ms.len().min(3)]).parse().ok()?;
    Some(secs * 1000 + ms)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn clean_text(s: &str) -> String {
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Текст на экране в момент `t_ms`: последние две активные реплики (не больше трёх строк).
pub fn active_text(cues: &[Cue], t_ms: u64) -> Option<String> {
    let upto = cues.partition_point(|c| c.start_ms <= t_ms);
    let mut active: Vec<&str> = cues[..upto]
        .iter()
        .rev()
        .take(8)
        .filter(|c| c.end_ms > t_ms)
        .map(|c| c.text.as_str())
        .take(2)
        .collect();
    if active.is_empty() {
        return None;
    }
    active.reverse();
    let joined = active.join("\n");
    let lines: Vec<&str> = joined.lines().collect();
    let keep = lines.len().saturating_sub(3);
    Some(lines[keep..].join("\n"))
}

/// Паузы перед повтором при HTTP 429: автоперевод YouTube ограничивает чаще всего.
const RETRY_429_DELAYS_MS: [u64; 2] = [2000, 5000];

/// Скачать и разобрать дорожку (при 429 — до двух повторов с паузой).
pub async fn fetch_cues(http: &reqwest::Client, track: &CaptionTrack) -> Result<Vec<Cue>, String> {
    let mut attempt = 0;
    let resp = loop {
        let resp = http
            .get(&track.url)
            .send()
            .await
            .map_err(|e| format!("captions request: {e}"))?;
        let status = resp.status();
        if status.as_u16() == 429 && attempt < RETRY_429_DELAYS_MS.len() {
            tokio::time::sleep(std::time::Duration::from_millis(
                RETRY_429_DELAYS_MS[attempt],
            ))
            .await;
            attempt += 1;
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "captions http {} (attempts {})",
                status.as_u16(),
                attempt + 1
            ));
        }
        break resp;
    };
    let body = resp
        .text()
        .await
        .map_err(|e| format!("captions body: {e}"))?;
    if body.trim().is_empty() {
        return Err("captions: empty body".into());
    }
    if track.ext == "json3" {
        parse_json3(&body)
    } else {
        Ok(parse_vtt(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subs(json: &str) -> RawSubs {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn selects_manual_auto_orig_and_ui_translation() {
        let manual = subs(
            r#"{"de":[{"ext":"vtt","url":"https://y/t?lang=de&fmt=vtt","name":"German"}],
                "live_chat":[{"ext":"json","url":"https://y/chat","protocol":"youtube_live_chat"}]}"#,
        );
        let auto = subs(
            r#"{"ab":[{"ext":"json3","url":"https://y/t?lang=en&tlang=ab&fmt=json3","name":"Abkhazian"}],
                "en-orig":[{"ext":"srv1","url":"https://y/t?lang=en&fmt=srv1"},{"ext":"json3","url":"https://y/t?lang=en&fmt=json3","name":"English (Original)"}],
                "en":[{"ext":"json3","url":"https://y/t?lang=en&fmt=json3","name":"English"}],
                "ru":[{"ext":"json3","url":"https://y/t?lang=en&tlang=ru&fmt=json3","name":"Russian"}],
                "zh-Hans":[{"ext":"json3","url":"https://y/t?lang=en&tlang=zh-Hans&fmt=json3","name":"Chinese"}]}"#,
        );
        let all = select_tracks(Some(&manual), Some(&auto), &UI_LANGS);
        // de (ручная), en (оригинал), ru и uk — переводы (uk в примере нет).
        assert_eq!(all.len(), 3, "{all:?}");
        let t: Vec<CaptionTrack> = tracks_for_ui(&all, "ru").into_iter().cloned().collect();
        assert_eq!(t.len(), 3, "{t:?}");
        assert_eq!(
            (t[0].lang.as_str(), t[0].kind, t[0].ext.as_str()),
            ("de", CaptionKind::Manual, "vtt")
        );
        assert_eq!((t[1].lang.as_str(), t[1].kind), ("en", CaptionKind::Auto));
        assert_eq!(t[1].name, "English");
        assert!(t[1].url.ends_with("fmt=json3"));
        assert_eq!(
            (t[2].lang.as_str(), t[2].kind),
            ("ru", CaptionKind::AutoTranslated)
        );

        // Интерфейс на языке оригинала — перевода нет.
        let all = select_tracks(None, Some(&auto), &UI_LANGS);
        let t = tracks_for_ui(&all, "en");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].kind, CaptionKind::Auto);

        // Сохранённый выбор «ru»: ручной нет, оригинал английский → перевод.
        let ui = tracks_for_ui(&all, "ru");
        let p = preferred_track(&ui, "ru").unwrap();
        assert_eq!(p.kind, CaptionKind::AutoTranslated);
        assert!(preferred_track(&ui, "").is_none());
        assert_eq!(preferred_track(&ui, "en").unwrap().kind, CaptionKind::Auto);
    }

    #[test]
    fn auto_orig_without_suffix_found_by_missing_tlang() {
        let auto = subs(
            r#"{"ru":[{"ext":"json3","url":"https://y/t?lang=ru&fmt=json3","name":"Russian"}],
                "en":[{"ext":"json3","url":"https://y/t?lang=ru&tlang=en&fmt=json3","name":"English"}]}"#,
        );
        let all = select_tracks(None, Some(&auto), &UI_LANGS);
        assert_eq!(all.len(), 2, "{all:?}");
        let t = tracks_for_ui(&all, "ru");
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].lang.as_str(), t[0].kind), ("ru", CaptionKind::Auto));
        let t = tracks_for_ui(&all, "en");
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].kind, CaptionKind::AutoTranslated);
    }

    #[test]
    fn json3_rolling_auto_captions() {
        let j = r#"{"wireMagic":"pb3","events":[
            {"tStartMs":0,"dDurationMs":9000,"id":1,"wpWinPosId":1},
            {"tStartMs":100,"dDurationMs":4000,"wWinId":1,"segs":[{"utf8":"never"},{"utf8":" gonna","tOffsetMs":300}]},
            {"tStartMs":2000,"wWinId":1,"aAppend":1,"dDurationMs":10,"segs":[{"utf8":"\n"}]},
            {"tStartMs":2010,"dDurationMs":4000,"wWinId":1,"segs":[{"utf8":"give you up"}]},
            {"tStartMs":4100,"dDurationMs":2000,"wWinId":1,"segs":[{"utf8":"never  gonna let"}]}
        ]}"#;
        let cues = parse_json3(j).unwrap();
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].text, "never gonna");
        assert_eq!(active_text(&cues, 50), None);
        assert_eq!(active_text(&cues, 1000).as_deref(), Some("never gonna"));
        assert_eq!(
            active_text(&cues, 3000).as_deref(),
            Some("never gonna\ngive you up")
        );
        assert_eq!(
            active_text(&cues, 4200).as_deref(),
            Some("give you up\nnever gonna let")
        );
        assert_eq!(active_text(&cues, 7000), None);
    }

    #[test]
    fn vtt_with_tags_and_hours() {
        let v = "WEBVTT\nKind: captions\nLanguage: de\n\n00:00:01.000 --> 00:00:03.500 align:start position:0%\nHallo <c.colorE5E5E5>Welt</c>\n\n01:02:03.25 --> 01:02:05.000\nzweite &amp; Zeile\nnoch eine\n";
        let cues = parse_vtt(v);
        assert_eq!(cues.len(), 2);
        assert_eq!(
            cues[0],
            Cue {
                start_ms: 1000,
                end_ms: 3500,
                text: "Hallo Welt".into()
            }
        );
        assert_eq!(cues[1].start_ms, 3_723_250);
        assert_eq!(cues[1].text, "zweite & Zeile\nnoch eine");
    }

    #[test]
    fn chapters_sorted_and_single_dropped() {
        let raw: Vec<RawChapter> = serde_json::from_str(
            r#"[{"start_time":63.0,"end_time":120.0,"title":" Part 2 "},{"start_time":0.0,"end_time":63.0,"title":"Intro"}]"#,
        )
        .unwrap();
        let ch = chapters_from_raw(Some(raw), 120.0);
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0].title, "Intro");
        assert_eq!(ch[1].title, "Part 2");
        assert_eq!(
            chapter_at(&ch, 10.0).map(|c| c.title.as_str()),
            Some("Intro")
        );
        assert_eq!(
            chapter_at(&ch, 63.0).map(|c| c.title.as_str()),
            Some("Part 2")
        );
        let one: Vec<RawChapter> =
            serde_json::from_str(r#"[{"start_time":0.0,"end_time":120.0,"title":"All"}]"#).unwrap();
        assert!(chapters_from_raw(Some(one), 120.0).is_empty());
        assert!(chapters_from_raw(None, 1.0).is_empty());
    }
}
