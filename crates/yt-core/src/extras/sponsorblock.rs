//! SponsorBlock: отрезки рекламы интеграций, самопиара, заставок и т. п. и автопропуск.
//!
//! API: `GET /api/skipSegments/<префикс sha256>?categories=[…]&actionTypes=[…]` →
//! массив `{videoID, segments: [{category, actionType, segment: [start, end], UUID, …}]}`.
//! Берём только отрезки нашего видео. `SkipTracker` решает в тике плеера, что делать.

use serde_json::Value;

use super::{get_json, hash_prefix, json_list_param, ExtrasError, SPONSORBLOCK_API};

/// Категории SponsorBlock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Sponsor,
    SelfPromo,
    Interaction,
    Intro,
    Outro,
    Preview,
    MusicOfftopic,
    Filler,
    /// «Самое интересное» — одна точка, не пропуск.
    Highlight,
}

impl Category {
    pub const ALL: [Category; 9] = [
        Category::Sponsor,
        Category::SelfPromo,
        Category::Interaction,
        Category::Intro,
        Category::Outro,
        Category::Preview,
        Category::MusicOfftopic,
        Category::Filler,
        Category::Highlight,
    ];

    pub fn api_name(self) -> &'static str {
        match self {
            Category::Sponsor => "sponsor",
            Category::SelfPromo => "selfpromo",
            Category::Interaction => "interaction",
            Category::Intro => "intro",
            Category::Outro => "outro",
            Category::Preview => "preview",
            Category::MusicOfftopic => "music_offtopic",
            Category::Filler => "filler",
            Category::Highlight => "poi_highlight",
        }
    }

    pub fn from_api(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.api_name() == s)
    }

    /// Ключ строки интерфейса (`sb_cat_sponsor` и т. д.).
    pub fn l10n_key(self) -> &'static str {
        match self {
            Category::Sponsor => "sb_cat_sponsor",
            Category::SelfPromo => "sb_cat_selfpromo",
            Category::Interaction => "sb_cat_interaction",
            Category::Intro => "sb_cat_intro",
            Category::Outro => "sb_cat_outro",
            Category::Preview => "sb_cat_preview",
            Category::MusicOfftopic => "sb_cat_music_offtopic",
            Category::Filler => "sb_cat_filler",
            Category::Highlight => "sb_cat_highlight",
        }
    }

    /// Цвет отрезка на дорожке перемотки (как в расширении SponsorBlock), 0xRRGGBB.
    pub fn color(self) -> u32 {
        match self {
            Category::Sponsor => 0x00d400,
            Category::SelfPromo => 0xffff00,
            Category::Interaction => 0xcc00ff,
            Category::Intro => 0x00ffff,
            Category::Outro => 0x0202ed,
            Category::Preview => 0x008fd6,
            Category::MusicOfftopic => 0xff9900,
            Category::Filler => 0x7300ff,
            Category::Highlight => 0xff1684,
        }
    }
}

/// Что делать с категорией.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipMode {
    /// Пропускать сразу (с тостом «Пропущено: …» и кнопкой «Вернуть»).
    Auto,
    /// Показать кнопку «Пропустить …» на время отрезка.
    Button,
    /// Только отметка на дорожке.
    MarkOnly,
    /// Не запрашивать и не показывать.
    Off,
}

/// Настройки по категориям. По умолчанию — как в расширении: спонсор пропускается сам,
/// самопиар и «подпишитесь» — кнопкой, остальное только отмечается.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SponsorSettings {
    pub enabled: bool,
    modes: [SkipMode; 9],
}

impl Default for SponsorSettings {
    fn default() -> Self {
        let mut s = Self {
            enabled: true,
            modes: [SkipMode::MarkOnly; 9],
        };
        s.set(Category::Sponsor, SkipMode::Auto);
        s.set(Category::SelfPromo, SkipMode::Button);
        s.set(Category::Interaction, SkipMode::Button);
        s.set(Category::MusicOfftopic, SkipMode::Button);
        s
    }
}

impl SponsorSettings {
    fn idx(c: Category) -> usize {
        Category::ALL.iter().position(|x| *x == c).unwrap_or(0)
    }

    pub fn mode(&self, c: Category) -> SkipMode {
        if self.enabled {
            self.modes[Self::idx(c)]
        } else {
            SkipMode::Off
        }
    }

    pub fn set(&mut self, c: Category, m: SkipMode) {
        self.modes[Self::idx(c)] = m;
    }

    /// Категории, которые стоит запрашивать.
    pub fn requested(&self) -> Vec<Category> {
        Category::ALL
            .into_iter()
            .filter(|c| self.mode(*c) != SkipMode::Off)
            .collect()
    }
}

/// Тип действия отрезка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionType {
    Skip,
    Mute,
    /// Точка «самое интересное».
    Poi,
    /// Всё видео целиком — реклама/интеграция (метка «Всё видео — спонсорское»).
    Full,
    Chapter,
}

impl ActionType {
    fn from_api(s: &str) -> Option<Self> {
        Some(match s {
            "skip" => ActionType::Skip,
            "mute" => ActionType::Mute,
            "poi" => ActionType::Poi,
            "full" => ActionType::Full,
            "chapter" => ActionType::Chapter,
            _ => return None,
        })
    }
}

/// Отрезок.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub category: Category,
    pub action: ActionType,
    pub start: f64,
    pub end: f64,
    pub uuid: String,
}

impl Segment {
    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && t < self.end
    }

    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }
}

/// Разбор ответа: отрезки только нашего видео, по времени начала.
pub fn parse_segments(v: &Value, video_id: &str) -> Vec<Segment> {
    let mut out: Vec<Segment> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e.get("videoID").and_then(Value::as_str) == Some(video_id))
        .flat_map(|e| {
            e.get("segments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|s| {
            let category = Category::from_api(s.get("category")?.as_str()?)?;
            let action = ActionType::from_api(s.get("actionType")?.as_str()?)?;
            let seg = s.get("segment")?.as_array()?;
            let start = seg.first()?.as_f64()?;
            let end = seg.get(1)?.as_f64()?;
            if !(start.is_finite() && end.is_finite()) || end < start || start < 0.0 {
                return None;
            }
            Some(Segment {
                category,
                action,
                start,
                end,
                uuid: s
                    .get("UUID")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Запросить отрезки (по хэш-префиксу). Нет данных — пустой список.
pub async fn fetch_segments(
    http: &reqwest::Client,
    video_id: &str,
    settings: &SponsorSettings,
) -> Result<Vec<Segment>, ExtrasError> {
    let cats = settings.requested();
    if cats.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = cats.iter().map(|c| c.api_name()).collect();
    let url = format!(
        "{SPONSORBLOCK_API}/api/skipSegments/{}?categories={}&actionTypes={}",
        hash_prefix(video_id, 4),
        json_list_param(&names),
        json_list_param(&["skip", "mute", "poi", "full"]),
    );
    Ok(get_json(http, &url)
        .await?
        .map(|v| parse_segments(&v, video_id))
        .unwrap_or_default())
}

/// Сообщить, что пропуск сработал (счётчик «сэкономлено времени» у автора отрезка).
/// Вызывать только для автопропуска, ошибки игнорировать.
pub async fn report_viewed(http: &reqwest::Client, uuid: &str) -> Result<(), ExtrasError> {
    let url = format!(
        "{SPONSORBLOCK_API}/api/viewedVideoSponsorTime?UUID={}",
        crate::innertube::url_encode(uuid)
    );
    let resp = http
        .post(url)
        .timeout(std::time::Duration::from_secs(10))
        .header(reqwest::header::CONTENT_LENGTH, "0")
        .send()
        .await
        .map_err(|e| ExtrasError::Network(e.to_string()))?;
    match resp.status().as_u16() {
        200 => Ok(()),
        c => Err(ExtrasError::Http(c)),
    }
}

/// Что сделать плееру в этот тик.
#[derive(Debug, Clone, PartialEq)]
pub enum SkipAction {
    /// Перемотать на `to` и показать тост «Пропущено: <категория>» с кнопкой «Вернуть».
    AutoSkip { to: f64, segment: Segment },
    /// Показать кнопку «Пропустить <категория>» (перемотка на `segment.end`).
    ShowButton(Segment),
    /// Убрать кнопку.
    HideButton,
    /// Включить / выключить звук (отрезок типа «mute»).
    Mute(bool),
}

/// Решения по отрезкам в тике плеера. Каждый отрезок автопропускается один раз:
/// если пользователь вернулся назад, повторно не прыгаем.
#[derive(Debug, Clone, Default)]
pub struct SkipTracker {
    segments: Vec<Segment>,
    skipped: Vec<String>,
    button_for: Option<String>,
    muted_by: Option<String>,
    /// Отрезки короче этого не трогаем (шум разметки).
    pub min_len: f64,
}

impl SkipTracker {
    pub fn new(segments: Vec<Segment>) -> Self {
        Self {
            segments,
            min_len: 1.0,
            ..Default::default()
        }
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Метка «Всё видео — <категория>» (например, целиком спонсорский ролик).
    pub fn full_video_label(&self) -> Option<Category> {
        self.segments
            .iter()
            .find(|s| s.action == ActionType::Full)
            .map(|s| s.category)
    }

    /// Точка «самое интересное».
    pub fn highlight(&self) -> Option<f64> {
        self.segments
            .iter()
            .find(|s| s.action == ActionType::Poi)
            .map(|s| s.start)
    }

    /// Отрезки для дорожки перемотки (без точек и «всего видео»).
    pub fn bar_marks(&self, settings: &SponsorSettings) -> Vec<(f64, f64, u32)> {
        self.segments
            .iter()
            .filter(|s| matches!(s.action, ActionType::Skip | ActionType::Mute))
            .filter(|s| settings.mode(s.category) != SkipMode::Off)
            .map(|s| (s.start, s.end, s.category.color()))
            .collect()
    }

    /// Пользователь нажал «Вернуть» после автопропуска — разрешить досмотреть отрезок.
    pub fn undo(&mut self, uuid: &str) {
        if !self.skipped.iter().any(|u| u == uuid) {
            self.skipped.push(uuid.to_string());
        }
    }

    /// Тик плеера (позиция `pos`, длительность `duration`). Возвращает действия по порядку.
    pub fn tick(&mut self, pos: f64, duration: f64, settings: &SponsorSettings) -> Vec<SkipAction> {
        let mut out = Vec::new();
        let mut button: Option<Segment> = None;
        let mut mute_seg: Option<String> = None;
        for s in &self.segments {
            if !s.contains(pos) || s.len() < self.min_len {
                continue;
            }
            let mode = settings.mode(s.category);
            match (s.action, mode) {
                (_, SkipMode::Off | SkipMode::MarkOnly) => {}
                (ActionType::Mute, _) => mute_seg = Some(s.uuid.clone()),
                (ActionType::Skip, SkipMode::Auto) => {
                    if self.skipped.contains(&s.uuid) {
                        continue;
                    }
                    self.skipped.push(s.uuid.clone());
                    // Отрезок до самого конца — прыгаем почти в конец, чтобы сработало «видео закончилось».
                    let to = if duration > 0.0 && s.end >= duration - 0.5 {
                        (duration - 0.3).max(0.0)
                    } else {
                        s.end
                    };
                    out.push(SkipAction::AutoSkip {
                        to,
                        segment: s.clone(),
                    });
                    return out;
                }
                (ActionType::Skip, SkipMode::Button) if button.is_none() => {
                    button = Some(s.clone());
                }
                _ => {}
            }
        }
        match (&button, &self.button_for) {
            (Some(seg), cur) if cur.as_deref() != Some(seg.uuid.as_str()) => {
                self.button_for = Some(seg.uuid.clone());
                out.push(SkipAction::ShowButton(seg.clone()));
            }
            (None, Some(_)) => {
                self.button_for = None;
                out.push(SkipAction::HideButton);
            }
            _ => {}
        }
        match (&mute_seg, &self.muted_by) {
            (Some(u), None) => {
                self.muted_by = Some(u.clone());
                out.push(SkipAction::Mute(true));
            }
            (None, Some(_)) => {
                self.muted_by = None;
                out.push(SkipAction::Mute(false));
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!([
            {"videoID": "other", "segments": [{"category": "sponsor", "actionType": "skip", "segment": [1.0, 2.0], "UUID": "x"}]},
            {"videoID": "vid", "segments": [
                {"category": "selfpromo", "actionType": "skip", "segment": [100.0, 110.0], "UUID": "s2"},
                {"category": "sponsor", "actionType": "skip", "segment": [10.0, 40.5], "UUID": "s1"},
                {"category": "poi_highlight", "actionType": "poi", "segment": [200.0, 200.0], "UUID": "h"},
                {"category": "music_offtopic", "actionType": "mute", "segment": [300.0, 320.0], "UUID": "m"},
                {"category": "unknown_future", "actionType": "skip", "segment": [5.0, 6.0], "UUID": "u"},
                {"category": "sponsor", "actionType": "skip", "segment": [50.0, 40.0], "UUID": "bad"}
            ]}
        ])
    }

    #[test]
    fn parses_only_our_video_sorted() {
        let segs = parse_segments(&sample(), "vid");
        let ids: Vec<_> = segs.iter().map(|s| s.uuid.as_str()).collect();
        assert_eq!(ids, ["s1", "s2", "h", "m"]);
        assert_eq!(segs[0].category, Category::Sponsor);
        assert!(parse_segments(&json!({"not": "array"}), "vid").is_empty());
    }

    #[test]
    fn default_settings() {
        let s = SponsorSettings::default();
        assert_eq!(s.mode(Category::Sponsor), SkipMode::Auto);
        assert_eq!(s.mode(Category::SelfPromo), SkipMode::Button);
        assert_eq!(s.mode(Category::Intro), SkipMode::MarkOnly);
        assert_eq!(s.requested().len(), 9);
        let mut off = s.clone();
        off.enabled = false;
        assert!(off.requested().is_empty());
        assert_eq!(
            Category::from_api("music_offtopic"),
            Some(Category::MusicOfftopic)
        );
    }

    #[test]
    fn auto_skip_once_then_button_then_mute() {
        let settings = SponsorSettings::default();
        let mut t = SkipTracker::new(parse_segments(&sample(), "vid"));
        assert!(t.tick(5.0, 600.0, &settings).is_empty());
        let a = t.tick(10.2, 600.0, &settings);
        assert!(matches!(&a[..], [SkipAction::AutoSkip { to, .. }] if (*to - 40.5).abs() < 1e-9));
        // пользователь вернулся назад — второй раз не прыгаем
        assert!(t.tick(12.0, 600.0, &settings).is_empty());
        // самопиар — кнопка, один раз
        assert!(
            matches!(&t.tick(101.0, 600.0, &settings)[..], [SkipAction::ShowButton(s)] if s.uuid == "s2")
        );
        assert!(t.tick(102.0, 600.0, &settings).is_empty());
        assert_eq!(
            t.tick(111.0, 600.0, &settings),
            vec![SkipAction::HideButton]
        );
        // «музыка не по теме» с действием mute
        assert_eq!(
            t.tick(301.0, 600.0, &settings),
            vec![SkipAction::Mute(true)]
        );
        assert_eq!(
            t.tick(321.0, 600.0, &settings),
            vec![SkipAction::Mute(false)]
        );
        assert_eq!(t.highlight(), Some(200.0));
        assert_eq!(t.bar_marks(&settings).len(), 3);
    }

    #[test]
    fn undo_and_end_of_video() {
        let settings = SponsorSettings::default();
        let segs = vec![Segment {
            category: Category::Sponsor,
            action: ActionType::Skip,
            start: 90.0,
            end: 100.0,
            uuid: "end".into(),
        }];
        let mut t = SkipTracker::new(segs.clone());
        match &t.tick(95.0, 100.0, &settings)[..] {
            [SkipAction::AutoSkip { to, .. }] => assert!((*to - 99.7).abs() < 1e-9),
            other => panic!("{other:?}"),
        }
        let mut t2 = SkipTracker::new(segs);
        t2.undo("end");
        assert!(t2.tick(95.0, 100.0, &settings).is_empty());
    }

    #[test]
    fn short_and_disabled_segments_are_ignored() {
        let mut settings = SponsorSettings::default();
        let segs = vec![Segment {
            category: Category::Sponsor,
            action: ActionType::Skip,
            start: 10.0,
            end: 10.4,
            uuid: "tiny".into(),
        }];
        let mut t = SkipTracker::new(segs.clone());
        assert!(t.tick(10.1, 100.0, &settings).is_empty());
        settings.set(Category::Sponsor, SkipMode::Off);
        let mut t = SkipTracker::new(vec![Segment {
            end: 20.0,
            ..segs[0].clone()
        }]);
        assert!(t.tick(12.0, 100.0, &settings).is_empty());
        assert!(t.bar_marks(&settings).is_empty());
    }

    #[test]
    fn full_video_label() {
        let v = json!([{"videoID": "v", "segments": [{"category": "sponsor", "actionType": "full", "segment": [0, 0], "UUID": "f"}]}]);
        let t = SkipTracker::new(parse_segments(&v, "v"));
        assert_eq!(t.full_video_label(), Some(Category::Sponsor));
    }
}
