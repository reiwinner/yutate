//! Подписки без входа (Фаза 2): список каналов на этом компьютере, лента — через RSS каналов.
//!
//! Файл `%LOCALAPPDATA%\Yutate\subscriptions.json`. Можно перенести подписки из Google Takeout
//! (`subscriptions.csv`: `Channel Id,Channel Url,Channel Title`) или из OPML (старый экспорт YouTube
//! и RSS-читалок). Запись атомарная, битый файл → пустой список и копия `.bad`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{ChannelCard, ChannelRef};

/// Сколько каналов держим (RSS-лента всё равно опрашивает не больше `MAX_RSS_CHANNELS`).
pub const MAX_LOCAL_SUBS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSub {
    pub channel_id: String,
    pub name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    /// Когда подписались (секунды Unix).
    #[serde(default)]
    pub added_at: u64,
}

impl LocalSub {
    pub fn to_card(&self) -> ChannelCard {
        ChannelCard {
            channel: ChannelRef {
                id: self.channel_id.clone(),
                name: self.name.clone(),
                avatar_url: self.avatar_url.clone(),
            },
            subscribers_text: String::new(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileFormat {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    channels: Vec<LocalSub>,
}

/// `UC` + 22 символа base64url.
pub fn is_channel_id(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug)]
pub struct LocalSubs {
    path: PathBuf,
    subs: Vec<LocalSub>,
}

impl LocalSubs {
    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
            subs: Vec::new(),
        }
    }

    pub fn load(path: PathBuf) -> Self {
        let subs = match fs::read(&path) {
            Ok(b) => {
                let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
                match serde_json::from_slice::<FileFormat>(b) {
                    Ok(f) => f.channels,
                    Err(_) => {
                        let _ = fs::copy(&path, path.with_extension("json.bad"));
                        Vec::new()
                    }
                }
            }
            Err(_) => Vec::new(),
        };
        let mut s = Self { path, subs };
        s.normalize();
        s
    }

    fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.subs
            .retain(|c| is_channel_id(&c.channel_id) && seen.insert(c.channel_id.clone()));
        self.subs.truncate(MAX_LOCAL_SUBS);
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// По алфавиту без учёта регистра (для страницы «Все подписки»).
    pub fn sorted(&self) -> Vec<LocalSub> {
        let mut v = self.subs.clone();
        v.sort_by_key(|c| c.name.to_lowercase());
        v
    }

    pub fn len(&self) -> usize {
        self.subs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.subs.is_empty()
    }

    pub fn contains(&self, channel_id: &str) -> bool {
        self.subs.iter().any(|c| c.channel_id == channel_id)
    }

    /// Подписаться. `false` — уже подписан, неверный id или достигнут предел.
    pub fn subscribe(&mut self, ch: &ChannelRef, now: u64) -> bool {
        if !is_channel_id(&ch.id) || self.contains(&ch.id) || self.subs.len() >= MAX_LOCAL_SUBS {
            return false;
        }
        self.subs.push(LocalSub {
            channel_id: ch.id.clone(),
            name: ch.name.clone(),
            avatar_url: ch.avatar_url.clone(),
            added_at: now,
        });
        true
    }

    pub fn unsubscribe(&mut self, channel_id: &str) -> bool {
        let before = self.subs.len();
        self.subs.retain(|c| c.channel_id != channel_id);
        before != self.subs.len()
    }

    /// Обновить имя / аватар (канал переименовали), не меняя порядок.
    pub fn refresh(&mut self, ch: &ChannelRef) {
        if let Some(c) = self.subs.iter_mut().find(|c| c.channel_id == ch.id) {
            if !ch.name.is_empty() {
                c.name = ch.name.clone();
            }
            if ch.avatar_url.is_some() {
                c.avatar_url = ch.avatar_url.clone();
            }
        }
    }

    /// Каналы для RSS-ленты.
    pub fn cards(&self) -> Vec<ChannelCard> {
        self.subs.iter().map(LocalSub::to_card).collect()
    }

    /// Добавить импортированные каналы; вернуть, сколько новых.
    pub fn import(&mut self, chans: Vec<ChannelRef>, now: u64) -> usize {
        chans.iter().filter(|c| self.subscribe(c, now)).count()
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let data = FileFormat {
            version: 1,
            channels: self.subs.clone(),
        };
        let json = serde_json::to_vec(&data).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path)
    }
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Google Takeout `subscriptions.csv` (заголовок на любом языке; берём столбец с `UC…`).
pub fn parse_takeout_csv(text: &str) -> Vec<ChannelRef> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines()
        .filter_map(|line| {
            let f = split_csv_line(line.trim_end_matches('\r'));
            let id_idx = f.iter().position(|x| is_channel_id(x.trim()))?;
            let id = f[id_idx].trim().to_string();
            let name = f
                .iter()
                .enumerate()
                .rev()
                .find(|(i, x)| *i != id_idx && !x.trim().is_empty() && !x.contains("://"))
                .map(|(_, x)| x.trim().to_string())
                .unwrap_or_else(|| id.clone());
            Some(ChannelRef {
                id,
                name,
                avatar_url: None,
            })
        })
        .collect()
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let start = tag.find(&key)? + key.len();
    let end = tag[start..].find('"')? + start;
    Some(
        tag[start..end]
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&apos;", "'"),
    )
}

/// OPML: `<outline title="…" xmlUrl="https://www.youtube.com/feeds/videos.xml?channel_id=UC…"/>`.
pub fn parse_opml(text: &str) -> Vec<ChannelRef> {
    text.split('<')
        .filter(|t| t.starts_with("outline"))
        .filter_map(|tag| {
            let url = xml_attr(tag, "xmlUrl")?;
            let id = url
                .split("channel_id=")
                .nth(1)?
                .split('&')
                .next()?
                .to_string();
            if !is_channel_id(&id) {
                return None;
            }
            let name = xml_attr(tag, "title")
                .or_else(|| xml_attr(tag, "text"))
                .unwrap_or_else(|| id.clone());
            Some(ChannelRef {
                id,
                name,
                avatar_url: None,
            })
        })
        .collect()
}

/// Распознать формат по содержимому: OPML или CSV Takeout.
pub fn parse_import(text: &str) -> Vec<ChannelRef> {
    if text.contains("<opml") || text.contains("<outline") {
        parse_opml(text)
    } else {
        parse_takeout_csv(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "UCsXVk37bltHxD1rDPwtNM8Q";
    const B: &str = "UCHnyfMqiRRG1u-2MsSQLbXA";

    fn ch(id: &str, name: &str) -> ChannelRef {
        ChannelRef {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
        }
    }

    #[test]
    fn subscribe_unsubscribe_sorted() {
        let mut s = LocalSubs::empty(PathBuf::from("x"));
        assert!(s.subscribe(&ch(A, "Kurzgesagt"), 1));
        assert!(!s.subscribe(&ch(A, "dup"), 2));
        assert!(!s.subscribe(&ch("UCshort", "bad"), 2));
        assert!(s.subscribe(&ch(B, "veritasium"), 3));
        let names: Vec<_> = s.sorted().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["Kurzgesagt", "veritasium"]);
        s.refresh(&ChannelRef {
            id: B.into(),
            name: "Veritasium".into(),
            avatar_url: Some("https://yt3/x".into()),
        });
        assert_eq!(s.cards()[1].channel.name, "Veritasium");
        assert!(s.unsubscribe(A));
        assert!(!s.contains(A));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn takeout_csv() {
        let csv = format!(
            "\u{feff}Channel Id,Channel Url,Channel Title\r\n{A},http://www.youtube.com/channel/{A},\"Kurzgesagt – In a Nutshell\"\r\n{B},http://www.youtube.com/channel/{B},\"Name, with comma\"\r\n\r\n"
        );
        let v = parse_import(&csv);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "Kurzgesagt – In a Nutshell");
        assert_eq!(v[1].name, "Name, with comma");
        let ru = format!("Идентификатор канала,URL канала,Название канала\n{A},https://youtube.com/channel/{A},Канал\n");
        assert_eq!(parse_takeout_csv(&ru)[0].name, "Канал");
    }

    #[test]
    fn opml() {
        let x = format!(
            r#"<opml version="1.1"><body><outline text="YouTube Subscriptions"><outline text="K &amp; Co" title="K &amp; Co" type="rss" xmlUrl="https://www.youtube.com/feeds/videos.xml?channel_id={A}"/><outline title="bad" xmlUrl="https://example.com/rss"/></outline></body></opml>"#
        );
        let v = parse_import(&x);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].id, A);
        assert_eq!(v[0].name, "K & Co");
    }

    #[test]
    fn save_load_import() {
        let dir = std::env::temp_dir().join(format!("yutate-subs-{}", std::process::id()));
        let p = dir.join("subscriptions.json");
        let mut s = LocalSubs::empty(p.clone());
        assert_eq!(s.import(vec![ch(A, "a"), ch(A, "a"), ch(B, "b")], 5), 2);
        s.save().unwrap();
        s.save().unwrap();
        let back = LocalSubs::load(p.clone());
        assert_eq!(back.len(), 2);
        assert!(back.contains(B));
        fs::write(&p, b"{broken").unwrap();
        assert!(LocalSubs::load(p.clone()).is_empty());
        assert!(p.with_extension("json.bad").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
