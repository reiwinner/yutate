//! Разбор ответов InnerTube в модели. Без сети — проверяется тестами на фикстурах.
//!
//! YouTube (декабрь 2026) отдаёт карточки в трёх формах, их все и разбираем:
//! - `lockupViewModel` — похожие, видео и плейлисты каналов, плейлисты;
//! - `videoRenderer` / `compactVideoRenderer` / `playlistVideoRenderer` — поиск и старые ответы;
//! - `channelRenderer` / `playlistRenderer` — каналы и плейлисты в поиске.

use serde_json::Value;

use crate::json_util::{
    best_image_url, collect_key, find_channel_id, find_continuation, first_text,
    looks_like_duration, text, text_at,
};
use crate::models::{
    ChannelAbout, ChannelCard, ChannelHeader, ChannelLink, ChannelPage, ChannelRef, Item, Page,
    PlaylistCard, PlaylistPage, VideoCard, VideoDetails,
};
use crate::thumbs::avatar_jpeg;

const AVATAR_PX: u32 = 88;

fn avatar(arr: Option<&Value>) -> Option<String> {
    best_image_url(arr).map(|u| avatar_jpeg(&u, AVATAR_PX))
}

// ---------------------------------------------------------------- lockupViewModel

fn lockup_rows(lockup: &Value) -> Vec<Vec<String>> {
    let mut rows_out = Vec::new();
    if let Some(rows) = lockup
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array)
    {
        for row in rows {
            let parts: Vec<String> = row
                .get("metadataParts")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .map(|p| text_at(p, "/text"))
                        .filter(|s| !s.trim().is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if !parts.is_empty() {
                rows_out.push(parts);
            }
        }
    }
    rows_out
}

fn lockup_badges(lockup: &Value) -> Vec<String> {
    let mut badges = Vec::new();
    if let Some(img) = lockup.get("contentImage") {
        collect_key(img, "thumbnailBadgeViewModel", &mut badges);
    }
    badges
        .into_iter()
        .map(|b| text_at(b, "/text"))
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_lockup(lockup: &Value) -> Option<Item> {
    let id = lockup.get("contentId")?.as_str()?.to_string();
    let content_type = lockup
        .get("contentType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let title = text_at(lockup, "/metadata/lockupMetadataViewModel/title");
    let rows = lockup_rows(lockup);
    let badges = lockup_badges(lockup);
    let channel_id = lockup
        .get("metadata")
        .and_then(find_channel_id)
        .unwrap_or_default();
    let avatar_url = avatar(lockup.pointer(
        "/metadata/lockupMetadataViewModel/image/decoratedAvatarViewModel/avatar/avatarViewModel/image/sources",
    ));

    if content_type.contains("PLAYLIST") || content_type.contains("PODCAST") {
        let video_count_text = badges.first().cloned().unwrap_or_default();
        let channel_name = rows
            .first()
            .and_then(|r| r.first())
            .cloned()
            .unwrap_or_default();
        let thumbnail_video_id = {
            let mut eps = Vec::new();
            collect_key(lockup, "watchEndpoint", &mut eps);
            eps.into_iter()
                .find_map(|e| e.get("videoId").and_then(Value::as_str))
                .map(str::to_owned)
        };
        return Some(Item::Playlist(PlaylistCard {
            id,
            title,
            channel: ChannelRef {
                id: channel_id,
                name: channel_name,
                avatar_url,
            },
            video_count_text,
            thumbnail_video_id,
        }));
    }

    // Видео: строки метаданных обычно [канал] и [просмотры, дата]. На странице канала строки
    // канала нет — тогда первая строка уже [просмотры, дата].
    let (channel_name, stats) = match rows.len() {
        0 => (String::new(), Vec::new()),
        1 => (String::new(), rows[0].clone()),
        _ => (rows[0].join(" "), rows[1].clone()),
    };
    let duration_text = badges
        .iter()
        .find(|b| looks_like_duration(b))
        .cloned()
        .unwrap_or_default();
    let is_live = duration_text.is_empty()
        && badges
            .iter()
            .any(|b| b.eq_ignore_ascii_case("live") || b.contains("ЭФИР") || b.contains("ЕФІР"));
    Some(Item::Video(VideoCard {
        id,
        title,
        channel: ChannelRef {
            id: channel_id,
            name: channel_name,
            avatar_url,
        },
        duration_text,
        views_text: stats.first().cloned().unwrap_or_default(),
        published_text: stats.get(1).cloned().unwrap_or_default(),
        is_live,
    }))
}

// ---------------------------------------------------------------- *Renderer

fn renderer_is_live(r: &Value) -> bool {
    let mut styles = Vec::new();
    collect_key(r, "style", &mut styles);
    styles
        .into_iter()
        .any(|s| s.as_str().map(|s| s.contains("LIVE")).unwrap_or(false))
}

fn parse_video_renderer(r: &Value) -> Option<VideoCard> {
    let id = r.get("videoId")?.as_str()?.to_string();
    let title = first_text(r, &["/title"]).unwrap_or_default();
    let owner = r
        .get("ownerText")
        .or_else(|| r.get("longBylineText"))
        .or_else(|| r.get("shortBylineText"));
    let channel_name = owner.map(text).unwrap_or_default();
    let channel_id = owner.and_then(find_channel_id).unwrap_or_default();
    let avatar_url = avatar(r.pointer(
        "/channelThumbnailSupportedRenderers/channelThumbnailWithLinkRenderer/thumbnail/thumbnails",
    ))
    .or_else(|| avatar(r.pointer("/channelThumbnail/thumbnails")));
    let mut duration_text = first_text(r, &["/lengthText"]).unwrap_or_default();
    if duration_text.is_empty() {
        let mut overlays = Vec::new();
        collect_key(r, "thumbnailOverlayTimeStatusRenderer", &mut overlays);
        duration_text = overlays
            .into_iter()
            .map(|o| text_at(o, "/text"))
            .find(|t| looks_like_duration(t))
            .unwrap_or_default();
    }
    // У playlistVideoRenderer просмотры и дата лежат в videoInfo: «1,2 млн просмотров • 3 года назад».
    let (views_text, published_text) = match r.get("videoInfo") {
        Some(info) => {
            let runs: Vec<String> = info
                .get("runs")
                .and_then(Value::as_array)
                .map(|runs| {
                    runs.iter()
                        .filter_map(|r| r.get("text").and_then(Value::as_str))
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && s != "•")
                        .collect()
                })
                .unwrap_or_default();
            (
                runs.first().cloned().unwrap_or_default(),
                runs.get(1).cloned().unwrap_or_default(),
            )
        }
        None => (
            first_text(r, &["/shortViewCountText", "/viewCountText"]).unwrap_or_default(),
            first_text(r, &["/publishedTimeText"]).unwrap_or_default(),
        ),
    };
    Some(VideoCard {
        is_live: duration_text.is_empty() && renderer_is_live(r),
        id,
        title,
        channel: ChannelRef {
            id: channel_id,
            name: channel_name,
            avatar_url,
        },
        duration_text,
        views_text,
        published_text,
    })
}

fn parse_channel_renderer(r: &Value) -> Option<ChannelCard> {
    let id = r.get("channelId")?.as_str()?.to_string();
    Some(ChannelCard {
        channel: ChannelRef {
            id,
            name: first_text(r, &["/title"]).unwrap_or_default(),
            avatar_url: avatar(r.pointer("/thumbnail/thumbnails")),
        },
        // В 2024+ поиск кладёт число подписчиков в videoCountText, а @handle — в subscriberCountText.
        subscribers_text: [
            text_at(r, "/videoCountText"),
            text_at(r, "/subscriberCountText"),
        ]
        .into_iter()
        .find(|s| !s.is_empty() && !s.starts_with('@'))
        .unwrap_or_default(),
    })
}

fn parse_playlist_renderer(r: &Value) -> Option<PlaylistCard> {
    let id = r.get("playlistId")?.as_str()?.to_string();
    let owner = r.get("shortBylineText").or_else(|| r.get("longBylineText"));
    Some(PlaylistCard {
        id,
        title: first_text(r, &["/title"]).unwrap_or_default(),
        channel: ChannelRef {
            id: owner.and_then(find_channel_id).unwrap_or_default(),
            name: owner.map(text).unwrap_or_default(),
            avatar_url: None,
        },
        video_count_text: first_text(r, &["/videoCountText", "/videoCountShortText"])
            .or_else(|| {
                r.get("videoCount")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default(),
        thumbnail_video_id: r
            .pointer("/navigationEndpoint/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// Все элементы ленты в порядке появления, без дублей.
/// Порядок важен: обходим дерево один раз и смотрим ключи узлов.
pub fn collect_items(root: &Value) -> Vec<Item> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    walk_items(root, &mut out, &mut seen);
    out
}

fn push_item(item: Item, out: &mut Vec<Item>, seen: &mut std::collections::HashSet<String>) {
    let key = match &item {
        Item::Video(v) => format!("v:{}", v.id),
        Item::Playlist(p) => format!("p:{}", p.id),
        Item::Channel(c) => format!("c:{}", c.channel.id),
    };
    if seen.insert(key) {
        out.push(item);
    }
}

fn walk_items(v: &Value, out: &mut Vec<Item>, seen: &mut std::collections::HashSet<String>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                let parsed = match k.as_str() {
                    "lockupViewModel" => parse_lockup(val),
                    "videoRenderer"
                    | "compactVideoRenderer"
                    | "playlistVideoRenderer"
                    | "gridVideoRenderer" => parse_video_renderer(val).map(Item::Video),
                    "channelRenderer" => parse_channel_renderer(val).map(Item::Channel),
                    "playlistRenderer" | "gridPlaylistRenderer" => {
                        parse_playlist_renderer(val).map(Item::Playlist)
                    }
                    // Shorts и рекламу в подарочной версии не показываем.
                    "reelShelfRenderer"
                    | "adSlotRenderer"
                    | "promotedSparklesWebRenderer"
                    | "shortsLockupViewModel" => continue,
                    _ => None,
                };
                match parsed {
                    Some(item) => push_item(item, out, seen),
                    None => walk_items(val, out, seen),
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_items(item, out, seen);
            }
        }
        _ => {}
    }
}

/// Лента + продолжение (поиск, продолжения любых лент).
pub fn parse_feed(root: &Value) -> Page<Item> {
    Page {
        items: collect_items(root),
        continuation: find_continuation(root),
    }
}

// ---------------------------------------------------------------- next (страница видео)

pub fn parse_video_details(video_id: &str, root: &Value) -> VideoDetails {
    let mut primary = Vec::new();
    collect_key(root, "videoPrimaryInfoRenderer", &mut primary);
    let mut secondary = Vec::new();
    collect_key(root, "videoSecondaryInfoRenderer", &mut secondary);
    let p = primary.first().copied().unwrap_or(&Value::Null);
    let s = secondary.first().copied().unwrap_or(&Value::Null);
    let owner = s
        .pointer("/owner/videoOwnerRenderer")
        .unwrap_or(&Value::Null);

    let description = first_text(s, &["/attributedDescription", "/description"])
        .or_else(|| {
            // Запасной путь: описание в engagement-панели.
            let mut d = Vec::new();
            collect_key(root, "expandableVideoDescriptionBodyRenderer", &mut d);
            d.first().and_then(|b| {
                first_text(
                    b,
                    &["/attributedDescriptionBodyText", "/descriptionBodyText"],
                )
            })
        })
        .unwrap_or_default();

    let secondary_root = root
        .pointer("/contents/twoColumnWatchNextResults/secondaryResults")
        .unwrap_or(&Value::Null);
    let mut related = parse_feed(secondary_root);
    related.items.retain(|i| i.id() != video_id);

    VideoDetails {
        id: video_id.to_string(),
        title: first_text(p, &["/title"]).unwrap_or_default(),
        channel: ChannelRef {
            id: find_channel_id(owner).unwrap_or_default(),
            name: text_at(owner, "/title"),
            avatar_url: avatar(owner.pointer("/thumbnail/thumbnails")),
        },
        subscribers_text: text_at(owner, "/subscriberCountText"),
        views_text: first_text(
            p,
            &[
                "/viewCount/videoViewCountRenderer/viewCount",
                "/viewCount/videoViewCountRenderer/shortViewCount",
            ],
        )
        .unwrap_or_default(),
        date_text: first_text(p, &["/dateText", "/relativeDateText"]).unwrap_or_default(),
        description,
        related,
        comments_continuation: find_comments_continuation(root),
    }
}

fn find_comments_continuation(root: &Value) -> Option<String> {
    if let Some(panels) = root.get("engagementPanels").and_then(Value::as_array) {
        for panel in panels {
            if panel
                .pointer("/engagementPanelSectionListRenderer/targetId")
                .and_then(Value::as_str)
                == Some("engagement-panel-comments-section")
            {
                if let Some(t) = find_continuation(panel) {
                    return Some(t);
                }
            }
        }
    }
    let mut sections = Vec::new();
    collect_key(root, "itemSectionRenderer", &mut sections);
    sections
        .into_iter()
        .filter(|s| {
            s.get("sectionIdentifier").and_then(Value::as_str) == Some("comment-item-section")
        })
        .find_map(find_continuation)
}

// ---------------------------------------------------------------- browse (канал, плейлист)

pub fn parse_channel_header(root: &Value) -> ChannelHeader {
    let meta = root
        .pointer("/metadata/channelMetadataRenderer")
        .unwrap_or(&Value::Null);
    let phv = root
        .pointer("/header/pageHeaderRenderer/content/pageHeaderViewModel")
        .unwrap_or(&Value::Null);
    let c4 = root
        .pointer("/header/c4TabbedHeaderRenderer")
        .unwrap_or(&Value::Null);

    let mut parts: Vec<String> = Vec::new();
    if let Some(rows) = phv
        .pointer("/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array)
    {
        for row in rows {
            if let Some(ps) = row.get("metadataParts").and_then(Value::as_array) {
                for p in ps {
                    let t = text_at(p, "/text");
                    if !t.trim().is_empty() {
                        parts.push(t);
                    }
                }
            }
        }
    }
    let handle = parts
        .iter()
        .find(|p| p.starts_with('@'))
        .cloned()
        .or_else(|| first_text(c4, &["/channelHandleText"]))
        .unwrap_or_default();
    // После @handle идут «2,69 млн подписчиков», затем «6,1 тыс. видео».
    let rest: Vec<&String> = parts.iter().filter(|p| !p.starts_with('@')).collect();
    let subscribers_text = rest
        .first()
        .map(|s| s.to_string())
        .or_else(|| first_text(c4, &["/subscriberCountText"]))
        .unwrap_or_default();
    let videos_count_text = rest
        .get(1)
        .map(|s| s.to_string())
        .or_else(|| first_text(c4, &["/videosCountText"]))
        .unwrap_or_default();

    let id = meta
        .get("externalId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            c4.get("channelId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let name = first_text(meta, &["/title"])
        .or_else(|| first_text(phv, &["/title/dynamicTextViewModel/text"]))
        .or_else(|| first_text(root, &["/header/pageHeaderRenderer/pageTitle"]))
        .or_else(|| first_text(c4, &["/title"]))
        .unwrap_or_default();
    let avatar_url =
        avatar(phv.pointer("/image/decoratedAvatarViewModel/avatar/avatarViewModel/image/sources"))
            .or_else(|| avatar(meta.pointer("/avatar/thumbnails")))
            .or_else(|| avatar(c4.pointer("/avatar/thumbnails")));

    ChannelHeader {
        channel: ChannelRef {
            id,
            name,
            avatar_url,
        },
        handle,
        subscribers_text,
        videos_count_text,
        description: first_text(meta, &["/description"]).unwrap_or_default(),
        about_token: find_about_token(root),
    }
}

/// Токен панели «О канале»: продолжение внутри `descriptionPreviewViewModel` шапки
/// (запасной путь — любая панель с `aboutChannelRenderer`-подобным продолжением в шапке).
pub fn find_about_token(root: &Value) -> Option<String> {
    let header = root.get("header")?;
    let dpvm = crate::json_util::find_key(header, "descriptionPreviewViewModel")
        .or_else(|| crate::json_util::find_key(header, "channelTaglineRenderer"))?;
    let mut cmds = Vec::new();
    crate::json_util::collect_key(dpvm, "continuationCommand", &mut cmds);
    cmds.into_iter()
        .find_map(|c| c.get("token").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Настоящий адрес из `https://www.youtube.com/redirect?…&q=<адрес>`.
fn unwrap_redirect(url: &str) -> String {
    if url.contains("youtube.com/redirect") {
        if let Some(q) = url
            .split_once('?')
            .and_then(|(_, qs)| qs.split('&').find_map(|kv| kv.strip_prefix("q=")))
        {
            if let Ok(decoded) = urlencoding_decode(q) {
                return decoded;
            }
        }
    }
    url.to_string()
}

/// Минимальное URL-декодирование (`%XX` и `+`).
fn urlencoding_decode(s: &str) -> Result<String, ()> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| ())?;
                out.push(u8::from_str_radix(hex, 16).map_err(|_| ())?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// Разбор ответа на продолжение «О канале» (`aboutChannelViewModel`).
pub fn parse_channel_about(root: &Value) -> Option<ChannelAbout> {
    let vm = crate::json_util::find_key(root, "aboutChannelViewModel")?;
    let mut links = Vec::new();
    if let Some(arr) = vm.get("links").and_then(Value::as_array) {
        for l in arr {
            let Some(link) = l.get("channelExternalLinkViewModel") else {
                continue;
            };
            let title = text_at(link, "/title");
            let display = text_at(link, "/link");
            let mut urls = Vec::new();
            crate::json_util::collect_key(link, "urlEndpoint", &mut urls);
            let raw = urls
                .into_iter()
                .find_map(|u| u.get("url").and_then(Value::as_str))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if display.starts_with("http") {
                        display.clone()
                    } else {
                        format!("https://{display}")
                    }
                });
            if title.is_empty() && display.is_empty() {
                continue;
            }
            links.push(ChannelLink {
                title,
                display,
                url: unwrap_redirect(&raw),
            });
        }
    }
    Some(ChannelAbout {
        description: text_at(vm, "/description"),
        country: text_at(vm, "/country"),
        subscribers_text: text_at(vm, "/subscriberCountText"),
        views_text: text_at(vm, "/viewCountText"),
        videos_text: text_at(vm, "/videoCountText"),
        joined_text: text_at(vm, "/joinedDateText"),
        canonical_url: text_at(vm, "/canonicalChannelUrl"),
        links,
    })
}

pub fn parse_channel_page(root: &Value) -> ChannelPage {
    let header = parse_channel_header(root);
    let mut items = parse_feed(root.get("contents").unwrap_or(root));
    // На странице канала у видео и плейлистов в lockupViewModel нет имени канала — подставляем из шапки.
    for item in &mut items.items {
        match item {
            Item::Video(v) => {
                if v.channel.id.is_empty() {
                    v.channel = header.channel.clone();
                } else if v.channel.name.is_empty() && v.channel.id == header.channel.id {
                    v.channel.name = header.channel.name.clone();
                }
            }
            Item::Playlist(p) => {
                if p.channel.id.is_empty() || p.channel.id == header.channel.id {
                    p.channel = header.channel.clone();
                }
            }
            Item::Channel(_) => {}
        }
    }
    ChannelPage { header, items }
}

pub fn parse_playlist_page(playlist_id: &str, root: &Value) -> PlaylistPage {
    let meta = root
        .pointer("/metadata/playlistMetadataRenderer")
        .unwrap_or(&Value::Null);
    let phv = root
        .pointer("/header/pageHeaderRenderer/content/pageHeaderViewModel")
        .unwrap_or(&Value::Null);
    let legacy = root
        .pointer("/header/playlistHeaderRenderer")
        .unwrap_or(&Value::Null);

    let mut parts: Vec<String> = Vec::new();
    let mut avatar_stack_owner: Option<String> = None;
    if let Some(rows) = phv
        .pointer("/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array)
    {
        for row in rows {
            if let Some(ps) = row.get("metadataParts").and_then(Value::as_array) {
                for p in ps {
                    if avatar_stack_owner.is_none() {
                        let owner = text_at(p, "/avatarStack/avatarStackViewModel/text");
                        if !owner.trim().is_empty() {
                            avatar_stack_owner = Some(owner);
                        }
                    }
                    let t = text_at(p, "/text");
                    if !t.trim().is_empty() {
                        parts.push(t);
                    }
                }
            }
        }
    }
    let channel_name = first_text(legacy, &["/ownerText"])
        .or(avatar_stack_owner)
        .or_else(|| parts.first().cloned())
        .unwrap_or_default();
    let video_count_text = first_text(legacy, &["/numVideosText"])
        .or_else(|| {
            parts
                .iter()
                .find(|p| p.chars().any(|c| c.is_ascii_digit()))
                .cloned()
        })
        .unwrap_or_default();
    let channel_id = phv
        .get("metadata")
        .and_then(find_channel_id)
        .or_else(|| legacy.get("ownerText").and_then(find_channel_id))
        .unwrap_or_default();

    let mut items = parse_feed(root.get("contents").unwrap_or(root));
    items.items.retain(|i| matches!(i, Item::Video(_)));
    for item in &mut items.items {
        if let Item::Video(v) = item {
            if v.channel.name.is_empty() && (v.channel.id.is_empty() || v.channel.id == channel_id)
            {
                if v.channel.id.is_empty() {
                    v.channel.id = channel_id.clone();
                }
                v.channel.name = channel_name.clone();
            }
        }
    }
    PlaylistPage {
        id: playlist_id.to_string(),
        title: first_text(meta, &["/title"])
            .or_else(|| first_text(phv, &["/title/dynamicTextViewModel/text"]))
            .or_else(|| first_text(legacy, &["/title"]))
            .unwrap_or_default(),
        channel: ChannelRef {
            id: channel_id,
            name: channel_name,
            avatar_url: None,
        },
        video_count_text,
        items,
    }
}

// ---------------------------------------------------------------- подсказки поиска

/// Ответ `suggestqueries…?client=youtube&xhr=t`: `["запрос", [["подсказка", 0, …], …], …]`.
pub fn parse_suggestions(root: &Value) -> Vec<String> {
    root.get(1)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get(0).and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn video_lockup(id: &str, title: &str, rows: Value, badge: &str) -> Value {
        json!({"lockupViewModel": {
            "contentId": id,
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "contentImage": {"thumbnailViewModel": {
                "image": {"sources": [{"url": format!("https://i.ytimg.com/vi/{id}/hq720.jpg?sqp=x"), "width": 720}]},
                "overlays": [{"thumbnailOverlayBadgeViewModel": {"thumbnailBadges": [
                    {"thumbnailBadgeViewModel": {"text": badge}}]}}]
            }},
            "metadata": {"lockupMetadataViewModel": {
                "title": {"content": title},
                "image": {"decoratedAvatarViewModel": {
                    "avatar": {"avatarViewModel": {"image": {"sources": [{"url": "https://yt3.ggpht.com/a=s68-c-k-c0x00ffffff-no-rw", "width": 68}]}}},
                    "rendererContext": {"commandContext": {"onTap": {"innertubeCommand": {"browseEndpoint": {"browseId": "UCabc"}}}}}
                }},
                "metadata": {"contentMetadataViewModel": {"metadataRows": rows}}
            }}
        }})
    }

    #[test]
    fn lockup_video_with_channel_row() {
        let v = video_lockup(
            "AAAAAAAAAAA",
            "Видео",
            json!([
                {"metadataParts": [{"text": {"content": "Канал"}}]},
                {"metadataParts": [{"text": {"content": "1,2 млн просмотров"}}, {"text": {"content": "3 года назад"}}]}
            ]),
            "3:33",
        );
        let items = collect_items(&v);
        assert_eq!(items.len(), 1);
        let Item::Video(card) = &items[0] else {
            panic!()
        };
        assert_eq!(card.title, "Видео");
        assert_eq!(card.channel.name, "Канал");
        assert_eq!(card.channel.id, "UCabc");
        assert_eq!(card.views_text, "1,2 млн просмотров");
        assert_eq!(card.published_text, "3 года назад");
        assert_eq!(card.duration_text, "3:33");
        assert!(!card.is_live);
        assert!(card
            .channel
            .avatar_url
            .as_deref()
            .unwrap()
            .ends_with("-no-rj"));
        assert_eq!(
            card.thumbnail_url(),
            "https://i.ytimg.com/vi/AAAAAAAAAAA/mqdefault.jpg"
        );
    }

    #[test]
    fn lockup_video_on_channel_page_has_only_stats_row() {
        let v = video_lockup(
            "BBBBBBBBBBB",
            "Видео канала",
            json!([{"metadataParts": [{"text": {"content": "5 тыс. просмотров"}}, {"text": {"content": "2 дня назад"}}]}]),
            "10:01",
        );
        let Item::Video(card) = &collect_items(&v)[0] else {
            panic!()
        };
        assert_eq!(card.channel.name, "");
        assert_eq!(card.views_text, "5 тыс. просмотров");
    }

    #[test]
    fn lockup_live_video() {
        let v = video_lockup("CCCCCCCCCCC", "Эфир", json!([]), "LIVE");
        let Item::Video(card) = &collect_items(&v)[0] else {
            panic!()
        };
        assert!(card.is_live);
        assert_eq!(card.duration_text, "");
    }

    #[test]
    fn lockup_playlist() {
        let v = json!({"lockupViewModel": {
            "contentId": "PLxyz",
            "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
            "contentImage": {"collectionThumbnailViewModel": {"primaryThumbnail": {"thumbnailViewModel": {
                "overlays": [{"thumbnailOverlayBadgeViewModel": {"thumbnailBadges": [{"thumbnailBadgeViewModel": {"text": "16 видео"}}]}}]
            }}}},
            "metadata": {"lockupMetadataViewModel": {
                "title": {"content": "Плейлист"},
                "metadata": {"contentMetadataViewModel": {"metadataRows": [{"metadataParts": [{"text": {"content": "3Blue1Brown"}}]}]}}
            }},
            "rendererContext": {"commandContext": {"onTap": {"innertubeCommand": {"watchEndpoint": {"videoId": "fNk_zzaMoSs", "playlistId": "PLxyz"}}}}}
        }});
        let Item::Playlist(p) = &collect_items(&v)[0] else {
            panic!()
        };
        assert_eq!(p.title, "Плейлист");
        assert_eq!(p.video_count_text, "16 видео");
        assert_eq!(p.channel.name, "3Blue1Brown");
        assert_eq!(p.thumbnail_video_id.as_deref(), Some("fNk_zzaMoSs"));
    }

    #[test]
    fn search_video_renderer_and_continuation() {
        let v = json!({"contents": {"twoColumnSearchResultsRenderer": {"primaryContents": {"sectionListRenderer": {"contents": [
            {"itemSectionRenderer": {"contents": [
                {"videoRenderer": {
                    "videoId": "dQw4w9WgXcQ",
                    "title": {"runs": [{"text": "Rick"}]},
                    "ownerText": {"runs": [{"text": "Rick Astley", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCuAXFkgsw1L7xaCfnd5JJOw"}}}]},
                    "lengthText": {"simpleText": "3:34"},
                    "viewCountText": {"simpleText": "1 847 163 942 просмотра"},
                    "shortViewCountText": {"simpleText": "1,8 млрд просмотров"},
                    "publishedTimeText": {"simpleText": "16 лет назад"}
                }},
                {"reelShelfRenderer": {"items": [{"videoRenderer": {"videoId": "short123456"}}]}},
                {"channelRenderer": {"channelId": "UCx", "title": {"simpleText": "Канал"}, "subscriberCountText": {"simpleText": "@kanal"}, "videoCountText": {"simpleText": "1 млн подписчиков"}}}
            ]}},
            {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "TOKEN1"}}}}
        ]}}}}});
        let page = parse_feed(&v);
        assert_eq!(page.continuation.as_deref(), Some("TOKEN1"));
        assert_eq!(page.items.len(), 2, "shorts shelf skipped");
        let Item::Video(card) = &page.items[0] else {
            panic!()
        };
        assert_eq!(card.channel.id, "UCuAXFkgsw1L7xaCfnd5JJOw");
        assert_eq!(card.views_text, "1,8 млрд просмотров");
        assert_eq!(card.duration_text, "3:34");
        let Item::Channel(ch) = &page.items[1] else {
            panic!()
        };
        assert_eq!(ch.subscribers_text, "1 млн подписчиков");
    }

    #[test]
    fn playlist_video_renderer_video_info() {
        let v = json!({"playlistVideoRenderer": {
            "videoId": "DDDDDDDDDDD",
            "title": {"runs": [{"text": "Серия 1"}]},
            "shortBylineText": {"runs": [{"text": "Автор", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCauthor"}}}]},
            "lengthText": {"simpleText": "12:00"},
            "videoInfo": {"runs": [{"text": "1 тыс. просмотров"}, {"text": " • "}, {"text": "1 год назад"}]}
        }});
        let Item::Video(card) = &collect_items(&v)[0] else {
            panic!()
        };
        assert_eq!(card.views_text, "1 тыс. просмотров");
        assert_eq!(card.published_text, "1 год назад");
        assert_eq!(card.channel.id, "UCauthor");
    }

    #[test]
    fn video_details() {
        let v = json!({
            "contents": {"twoColumnWatchNextResults": {
                "results": {"results": {"contents": [
                    {"videoPrimaryInfoRenderer": {
                        "title": {"runs": [{"text": "Заголовок"}]},
                        "viewCount": {"videoViewCountRenderer": {"viewCount": {"simpleText": "100 просмотров"}}},
                        "dateText": {"simpleText": "1 янв. 2020 г."}
                    }},
                    {"videoSecondaryInfoRenderer": {
                        "owner": {"videoOwnerRenderer": {
                            "title": {"runs": [{"text": "Канал", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCowner"}}}]},
                            "subscriberCountText": {"simpleText": "10 подписчиков"},
                            "thumbnail": {"thumbnails": [{"url": "https://yt3.ggpht.com/o=s48-c-k-c0x00ffffff-no-rj", "width": 48}]}
                        }},
                        "attributedDescription": {"content": "Описание\nвторая строка"}
                    }}
                ]}},
                "secondaryResults": {"secondaryResults": {"results": [
                    {"lockupViewModel": {"contentId": "EEEEEEEEEEE", "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                        "metadata": {"lockupMetadataViewModel": {"title": {"content": "Похожее"}}}}},
                    {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "REL"}}}}
                ]}}
            }},
            "engagementPanels": [{"engagementPanelSectionListRenderer": {"targetId": "engagement-panel-comments-section",
                "content": {"sectionListRenderer": {"contents": [{"itemSectionRenderer": {"contents": [
                    {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "COMMENTS"}}}}]}}]}}}}]
        });
        let d = parse_video_details("ZZZZZZZZZZZ", &v);
        assert_eq!(d.title, "Заголовок");
        assert_eq!(d.channel.id, "UCowner");
        assert_eq!(d.channel.name, "Канал");
        assert_eq!(d.subscribers_text, "10 подписчиков");
        assert_eq!(d.views_text, "100 просмотров");
        assert_eq!(d.description, "Описание\nвторая строка");
        assert_eq!(d.related.items.len(), 1);
        assert_eq!(d.related.continuation.as_deref(), Some("REL"));
        assert_eq!(d.comments_continuation.as_deref(), Some("COMMENTS"));
    }

    #[test]
    fn channel_header_page_header_view_model() {
        let v = json!({
            "metadata": {"channelMetadataRenderer": {"title": "Veritasium", "externalId": "UCHnyfMqiRRG1u-2MsSQLbXA", "description": "Science"}},
            "header": {"pageHeaderRenderer": {"pageTitle": "Veritasium", "content": {"pageHeaderViewModel": {
                "image": {"decoratedAvatarViewModel": {"avatar": {"avatarViewModel": {"image": {"sources": [{"url": "https://yt3.googleusercontent.com/v=s160-c-k-c0x00ffffff-no-rj", "width": 160}]}}}}},
                "metadata": {"contentMetadataViewModel": {"metadataRows": [
                    {"metadataParts": [{"text": {"content": "@veritasium"}}]},
                    {"metadataParts": [{"text": {"content": "21,5 млн подписчиков"}}, {"text": {"content": "560 видео"}}]}
                ]}}
            }}}},
            "contents": {"twoColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"richGridRenderer": {"contents": [
                {"richItemRenderer": {"content": {"videoRenderer": {"videoId": "FFFFFFFFFFF", "title": {"runs": [{"text": "V"}]}, "lengthText": {"simpleText": "20:00"}}}}},
                {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "CH"}}}}
            ]}}}}]}}
        });
        let page = parse_channel_page(&v);
        assert_eq!(page.header.channel.id, "UCHnyfMqiRRG1u-2MsSQLbXA");
        assert_eq!(page.header.handle, "@veritasium");
        assert_eq!(page.header.subscribers_text, "21,5 млн подписчиков");
        assert_eq!(page.header.videos_count_text, "560 видео");
        assert_eq!(page.items.continuation.as_deref(), Some("CH"));
        let Item::Video(card) = &page.items.items[0] else {
            panic!()
        };
        assert_eq!(
            card.channel.name, "Veritasium",
            "channel filled from header"
        );
    }

    #[test]
    fn playlist_page_header_view_model_extracts_avatar_stack_owner() {
        let v = json!({
            "header": {"pageHeaderRenderer": {"content": {"pageHeaderViewModel": {
                "title": {"dynamicTextViewModel": {"text": {"content": "Земля"}}},
                "metadata": {"contentMetadataViewModel": {"metadataRows": [
                    {"metadataParts": [{"avatarStack": {"avatarStackViewModel": {
                        "text": {"content": "KOSMO"},
                        "rendererContext": {"commandContext": {"onTap": {"innertubeCommand": {"browseEndpoint": {"browseId": "UChfeK9NHpgHrO-4384Q9NjQ"}}}}}
                    }}}]},
                    {"metadataParts": [
                        {"text": {"content": "Плейлист"}},
                        {"text": {"content": "14 видео"}}
                    ]}
                ]}}
            }}}},
            "contents": {}
        });
        let pl = parse_playlist_page("PL123", &v);
        assert_eq!(pl.title, "Земля");
        assert_eq!(pl.channel.name, "KOSMO");
        assert_eq!(pl.channel.id, "UChfeK9NHpgHrO-4384Q9NjQ");
        assert_eq!(pl.video_count_text, "14 видео");
    }

    #[test]
    fn suggestions() {
        let v = json!(["rust prog", [["rust programming", 0, [512]], ["rust programming language", 0]], {"k": 1}]);
        assert_eq!(
            parse_suggestions(&v),
            vec!["rust programming", "rust programming language"]
        );
    }
}
