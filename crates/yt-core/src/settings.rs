//! Настройки пользователя (`<папка exe>\data\settings.json`).
//!
//! Пока здесь дополнения сообщества (Фаза 5) и обновления клиента; остальные настройки (качество, кодек,
//! язык, тема) добавляются сюда же. Неизвестные и битые поля не роняют приложение:
//! берётся значение по умолчанию, файл перезаписывается при следующем сохранении.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::extras::sponsorblock::{Category, SkipMode, SponsorSettings};

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sponsorblock: SponsorSettings,
    /// Названия DeArrow вместо кликбейта.
    pub dearrow_titles: bool,
    /// Число дизлайков от Return YouTube Dislike (запрос по id видео — отдельный переключатель).
    pub show_dislikes: bool,
    /// Проверять обновления клиента раз в сутки.
    pub auto_update: bool,
    /// Получать и предварительные выпуски.
    pub prerelease_updates: bool,
    /// Громкость плеера: положение ползунка 0..1 (в движок уходит квадрат — так громкость на слух ровнее).
    pub volume: f32,
    /// Язык субтитров, выбранный в плеере (`ru`, `en`…); пусто — субтитры выключены.
    pub captions_lang: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sponsorblock: SponsorSettings::default(),
            dearrow_titles: true,
            show_dislikes: true,
            auto_update: true,
            prerelease_updates: false,
            volume: 1.0,
            captions_lang: String::new(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileFormat {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    sponsorblock_enabled: Option<bool>,
    /// `категория → auto|button|mark|off`.
    #[serde(default)]
    sponsorblock_modes: BTreeMap<String, String>,
    #[serde(default)]
    dearrow_titles: Option<bool>,
    #[serde(default)]
    show_dislikes: Option<bool>,
    #[serde(default)]
    auto_update: Option<bool>,
    #[serde(default)]
    prerelease_updates: Option<bool>,
    #[serde(default)]
    volume: Option<f32>,
    #[serde(default)]
    captions_lang: Option<String>,
}

fn mode_name(m: SkipMode) -> &'static str {
    match m {
        SkipMode::Auto => "auto",
        SkipMode::Button => "button",
        SkipMode::MarkOnly => "mark",
        SkipMode::Off => "off",
    }
}

fn mode_from(s: &str) -> Option<SkipMode> {
    Some(match s {
        "auto" => SkipMode::Auto,
        "button" => SkipMode::Button,
        "mark" => SkipMode::MarkOnly,
        "off" => SkipMode::Off,
        _ => return None,
    })
}

impl Settings {
    pub fn from_json(bytes: &[u8]) -> Self {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let f: FileFormat = serde_json::from_slice(bytes).unwrap_or_default();
        let mut s = Settings::default();
        if let Some(e) = f.sponsorblock_enabled {
            s.sponsorblock.enabled = e;
        }
        for (cat, mode) in &f.sponsorblock_modes {
            if let (Some(c), Some(m)) = (Category::from_api(cat), mode_from(mode)) {
                s.sponsorblock.set(c, m);
            }
        }
        if let Some(v) = f.dearrow_titles {
            s.dearrow_titles = v;
        }
        if let Some(v) = f.show_dislikes {
            s.show_dislikes = v;
        }
        if let Some(v) = f.auto_update {
            s.auto_update = v;
        }
        if let Some(v) = f.prerelease_updates {
            s.prerelease_updates = v;
        }
        if let Some(v) = f.captions_lang {
            // Код языка: буквы, цифры и `-`, не длиннее 16 символов.
            if v.len() <= 16 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                s.captions_lang = v;
            }
        }
        if let Some(v) = f.volume {
            if v.is_finite() {
                s.volume = v.clamp(0.0, 1.0);
            }
        }
        s
    }

    pub fn to_json(&self) -> Vec<u8> {
        let mut modes = BTreeMap::new();
        for c in Category::ALL {
            // Сохраняем режим как есть, даже если SponsorBlock целиком выключен.
            let mut probe = self.sponsorblock.clone();
            probe.enabled = true;
            modes.insert(
                c.api_name().to_string(),
                mode_name(probe.mode(c)).to_string(),
            );
        }
        let f = FileFormat {
            version: 1,
            sponsorblock_enabled: Some(self.sponsorblock.enabled),
            sponsorblock_modes: modes,
            dearrow_titles: Some(self.dearrow_titles),
            show_dislikes: Some(self.show_dislikes),
            auto_update: Some(self.auto_update),
            prerelease_updates: Some(self.prerelease_updates),
            volume: Some(self.volume),
            captions_lang: Some(self.captions_lang.clone()),
        };
        serde_json::to_vec_pretty(&f).unwrap_or_default()
    }

    /// Прочитать файл; нет файла или он битый — настройки по умолчанию.
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .map(|b| Self::from_json(&b))
            .unwrap_or_default()
    }

    /// Атомарно записать (временный файл + переименование).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp: PathBuf = path.with_extension("json.tmp");
        fs::write(&tmp, self.to_json())?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn volume_roundtrip_and_clamp() {
        let mut st = Settings::default();
        assert_eq!(st.volume, 1.0);
        st.volume = 0.35;
        let back = Settings::from_json(&st.to_json());
        assert!((back.volume - 0.35).abs() < 1e-6);
        let wild = Settings::from_json(br#"{"volume": 7.5}"#);
        assert_eq!(wild.volume, 1.0);
        let old = Settings::from_json(br#"{"version":1}"#);
        assert_eq!(old.volume, 1.0);
    }
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let mut s = Settings::default();
        s.sponsorblock.set(Category::Intro, SkipMode::Auto);
        s.sponsorblock.enabled = false;
        s.show_dislikes = false;
        s.prerelease_updates = true;
        let back = Settings::from_json(&s.to_json());
        assert_eq!(back, s);
        assert_eq!(Settings::from_json(b"garbage"), Settings::default());
        assert_eq!(Settings::from_json(b"{}"), Settings::default());
    }

    #[test]
    fn unknown_values_are_ignored() {
        let j = br#"{"sponsorblock_modes":{"sponsor":"button","nope":"auto","intro":"weird"},"future":1}"#;
        let s = Settings::from_json(j);
        assert_eq!(s.sponsorblock.mode(Category::Sponsor), SkipMode::Button);
        assert_eq!(s.sponsorblock.mode(Category::Intro), SkipMode::MarkOnly);
    }

    #[test]
    fn save_load() {
        let dir = std::env::temp_dir().join(format!("yutate-settings-{}", std::process::id()));
        let p = dir.join("settings.json");
        let s = Settings {
            dearrow_titles: false,
            ..Default::default()
        };
        s.save(&p).unwrap();
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        let _ = fs::remove_dir_all(dir);
    }
}
