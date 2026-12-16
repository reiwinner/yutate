//! Локальная история просмотров (1.B3): `%LOCALAPPDATA%\Yutate\history.json`, последние 200 видео.
//!
//! JSON, а не SQLite: 200 записей — это ~60 КиБ, читается целиком за миллисекунды, без новых DLL и крейтов.
//! Запись атомарная (временный файл + переименование), битый файл не роняет приложение — история
//! просто начинается заново, а старый файл сохраняется рядом как `history.json.bad`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::models::{ChannelRef, VideoCard};

/// Сколько видео храним.
pub const MAX_ENTRIES: usize = 200;

/// Одна запись истории.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_name: String,
    #[serde(default)]
    pub duration_text: String,
    /// Когда смотрели последний раз (секунды Unix).
    pub watched_at: u64,
    /// Где остановились (секунды), чтобы продолжить с того же места.
    #[serde(default)]
    pub position_secs: f64,
    /// Длительность (секунды), если известна; 0 — неизвестна.
    #[serde(default)]
    pub duration_secs: f64,
}

impl HistoryEntry {
    /// Карточка для плиток «Недавно просмотренные».
    pub fn to_card(&self) -> VideoCard {
        VideoCard {
            id: self.id.clone(),
            title: self.title.clone(),
            channel: ChannelRef {
                id: self.channel_id.clone(),
                name: self.channel_name.clone(),
                avatar_url: None,
            },
            duration_text: self.duration_text.clone(),
            ..Default::default()
        }
    }

    /// Доля просмотренного 0..1 (для полоски на плитке); 0 — неизвестно.
    pub fn progress(&self) -> f32 {
        if self.duration_secs > 0.0 {
            (self.position_secs / self.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileFormat {
    version: u32,
    entries: Vec<HistoryEntry>,
}

/// История в памяти + путь к файлу. Новые записи — в начале.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
    entries: Vec<HistoryEntry>,
}

impl History {
    /// Пустая история (без чтения диска).
    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
            entries: Vec::new(),
        }
    }

    /// Прочитать файл. Нет файла — пустая история; битый файл — пустая история и копия `.bad`.
    pub fn load(path: PathBuf) -> Self {
        let entries = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<FileFormat>(strip_bom(&bytes)) {
                Ok(f) => f.entries,
                Err(_) => {
                    let _ = fs::copy(&path, path.with_extension("json.bad"));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        let mut h = Self { path, entries };
        h.normalize();
        h
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Последние `n` записей (самые свежие первыми).
    pub fn recent(&self, n: usize) -> &[HistoryEntry] {
        &self.entries[..n.min(self.entries.len())]
    }

    pub fn get(&self, video_id: &str) -> Option<&HistoryEntry> {
        self.entries.iter().find(|e| e.id == video_id)
    }

    /// Записать просмотр: поднять видео наверх, обновить время и позицию. Не пишет на диск — см. `save`.
    pub fn record(&mut self, card: &VideoCard, position_secs: f64, duration_secs: f64) {
        self.record_at(card, position_secs, duration_secs, now_unix());
    }

    pub fn record_at(&mut self, card: &VideoCard, position_secs: f64, duration_secs: f64, at: u64) {
        let old = self
            .entries
            .iter()
            .position(|e| e.id == card.id)
            .map(|i| self.entries.remove(i));
        let pick = |new: &str, old_val: Option<&String>| {
            if new.is_empty() {
                old_val.cloned().unwrap_or_default()
            } else {
                new.to_string()
            }
        };
        let entry = HistoryEntry {
            id: card.id.clone(),
            title: pick(&card.title, old.as_ref().map(|o| &o.title)),
            channel_id: pick(&card.channel.id, old.as_ref().map(|o| &o.channel_id)),
            channel_name: pick(&card.channel.name, old.as_ref().map(|o| &o.channel_name)),
            duration_text: pick(&card.duration_text, old.as_ref().map(|o| &o.duration_text)),
            watched_at: at,
            position_secs: position_secs.max(0.0),
            duration_secs: if duration_secs > 0.0 {
                duration_secs
            } else {
                old.as_ref().map(|o| o.duration_secs).unwrap_or(0.0)
            },
        };
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_ENTRIES);
    }

    /// Обновить только позицию (тик плеера раз в несколько секунд), не меняя порядок.
    pub fn update_position(&mut self, video_id: &str, position_secs: f64) -> bool {
        match self.entries.iter_mut().find(|e| e.id == video_id) {
            Some(e) => {
                e.position_secs = position_secs.max(0.0);
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, video_id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != video_id);
        before != self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Атомарно записать на диск (временный файл рядом + переименование).
    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let data = FileFormat {
            version: 1,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec(&data).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        // На Windows rename не заменяет существующий файл — удаляем его сначала.
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path)
    }

    fn normalize(&mut self) {
        self.entries.retain(|e| !e.id.is_empty());
        self.entries
            .sort_by_key(|e| std::cmp::Reverse(e.watched_at));
        let mut seen = std::collections::HashSet::new();
        self.entries.retain(|e| seen.insert(e.id.clone()));
        self.entries.truncate(MAX_ENTRIES);
    }
}

fn strip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, title: &str) -> VideoCard {
        VideoCard {
            id: id.into(),
            title: title.into(),
            channel: ChannelRef {
                id: "UC1".into(),
                name: "Канал".into(),
                avatar_url: None,
            },
            duration_text: "3:33".into(),
            ..Default::default()
        }
    }

    fn tmp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yutate-hist-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("history.json")
    }

    #[test]
    fn newest_first_and_no_duplicates() {
        let mut h = History::empty(PathBuf::from("x"));
        h.record_at(&card("a", "A"), 0.0, 0.0, 1);
        h.record_at(&card("b", "B"), 0.0, 0.0, 2);
        h.record_at(&card("a", "A"), 30.0, 100.0, 3);
        let ids: Vec<_> = h.entries().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!((h.get("a").unwrap().progress() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn keeps_known_fields_when_card_is_sparse() {
        let mut h = History::empty(PathBuf::from("x"));
        h.record_at(&card("a", "Название"), 0.0, 212.0, 1);
        let sparse = VideoCard {
            id: "a".into(),
            ..Default::default()
        };
        h.record_at(&sparse, 50.0, 0.0, 2);
        let e = h.get("a").unwrap();
        assert_eq!(e.title, "Название");
        assert_eq!(e.channel_name, "Канал");
        assert_eq!(e.duration_secs, 212.0);
        assert_eq!(e.position_secs, 50.0);
    }

    #[test]
    fn capped_at_max_entries() {
        let mut h = History::empty(PathBuf::from("x"));
        for i in 0..(MAX_ENTRIES + 25) {
            h.record_at(&card(&format!("v{i}"), "t"), 0.0, 0.0, i as u64);
        }
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_eq!(h.entries()[0].id, format!("v{}", MAX_ENTRIES + 24));
        assert_eq!(h.recent(5).len(), 5);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let path = tmp_path("roundtrip");
        let mut h = History::empty(path.clone());
        h.record_at(&card("a", "Космос"), 12.5, 100.0, 10);
        h.record_at(&card("b", "Ёлка"), 0.0, 0.0, 20);
        h.save().unwrap();
        h.record_at(&card("c", "C"), 0.0, 0.0, 30);
        h.save().unwrap(); // перезапись существующего файла
        let back = History::load(path.clone());
        let ids: Vec<_> = back.entries().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["c", "b", "a"]);
        assert_eq!(back.get("a").unwrap().title, "Космос");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_file_starts_fresh_and_keeps_backup() {
        let path = tmp_path("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{not json").unwrap();
        let h = History::load(path.clone());
        assert!(h.is_empty());
        assert!(path.with_extension("json.bad").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bom_and_unknown_fields_are_tolerated() {
        let path = tmp_path("bom");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let json = "\u{FEFF}{\"version\":2,\"future\":1,\"entries\":[{\"id\":\"a\",\"title\":\"T\",\"watched_at\":5,\"extra\":true}]}";
        fs::write(&path, json).unwrap();
        let h = History::load(path.clone());
        assert_eq!(h.entries().len(), 1);
        assert_eq!(h.entries()[0].channel_name, "");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn update_position_and_remove() {
        let mut h = History::empty(PathBuf::from("x"));
        h.record_at(&card("a", "A"), 0.0, 0.0, 1);
        assert!(h.update_position("a", 42.0));
        assert!(!h.update_position("zzz", 1.0));
        assert_eq!(h.get("a").unwrap().position_secs, 42.0);
        assert!(h.remove("a"));
        assert!(h.is_empty());
    }
}
