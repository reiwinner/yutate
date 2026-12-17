//! Последняя загруженная лента подписок на диске (Фаза 4: «уже загруженные списки доступны без сети»).
//!
//! Файл — кэш (`%TEMP%\Yutate\cache\subs_feed.json`, D-026): может пропасть, тогда без сети
//! просто показывается ошибка, как раньше. Формат свой и маленький: модели без serde.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::{json, Value};

use crate::models::{ChannelRef, VideoCard};

/// Сохранённая лента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFeed {
    pub channels_count: usize,
    pub videos: Vec<VideoCard>,
    /// Unix-время сохранения.
    pub saved_at: u64,
}

fn card_to_json(v: &VideoCard) -> Value {
    json!({
        "id": v.id,
        "title": v.title,
        "channel_id": v.channel.id,
        "channel_name": v.channel.name,
        "avatar": v.channel.avatar_url,
        "duration": v.duration_text,
        "views": v.views_text,
        "published": v.published_text,
        "live": v.is_live,
    })
}

fn card_from_json(v: &Value) -> Option<VideoCard> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let id = s("id");
    if id.is_empty() {
        return None;
    }
    Some(VideoCard {
        id,
        title: s("title"),
        channel: ChannelRef {
            id: s("channel_id"),
            name: s("channel_name"),
            avatar_url: v.get("avatar").and_then(Value::as_str).map(str::to_owned),
        },
        duration_text: s("duration"),
        views_text: s("views"),
        published_text: s("published"),
        is_live: v.get("live").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Атомарно записать ленту (временный файл + переименование).
pub fn save_feed(path: &Path, feed: &SavedFeed) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let v = json!({
        "version": 1,
        "saved_at": feed.saved_at,
        "channels_count": feed.channels_count,
        "videos": feed.videos.iter().map(card_to_json).collect::<Vec<_>>(),
    });
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&v).unwrap_or_default())?;
    fs::rename(&tmp, path)
}

/// Прочитать ленту; нет файла или он битый — `None`.
pub fn load_feed(path: &Path) -> Option<SavedFeed> {
    let bytes = fs::read(path).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let videos: Vec<VideoCard> = v
        .get("videos")?
        .as_array()?
        .iter()
        .filter_map(card_from_json)
        .collect();
    Some(SavedFeed {
        channels_count: v.get("channels_count").and_then(Value::as_u64).unwrap_or(0) as usize,
        videos,
        saved_at: v.get("saved_at").and_then(Value::as_u64).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_corrupt() {
        let dir = std::env::temp_dir().join(format!("yutate-offline-{}", std::process::id()));
        let path = dir.join("subs_feed.json");
        let feed = SavedFeed {
            channels_count: 3,
            videos: vec![VideoCard {
                id: "dQw4w9WgXcQ".into(),
                title: "Никогда".into(),
                channel: ChannelRef {
                    id: "UCuAXFkgsw1L7xaCfnd5JJOw".into(),
                    name: "Rick".into(),
                    avatar_url: None,
                },
                duration_text: "3:33".into(),
                views_text: "1 млрд".into(),
                published_text: "16 лет назад".into(),
                is_live: false,
            }],
            saved_at: 1_797_000_000,
        };
        save_feed(&path, &feed).unwrap();
        assert_eq!(load_feed(&path), Some(feed));
        fs::write(&path, b"{not json").unwrap();
        assert_eq!(load_feed(&path), None);
        assert_eq!(load_feed(&dir.join("missing.json")), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
