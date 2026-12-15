//! Минимальная проверка YouTube InnerTube (`search`, `browse`, `next`) и Atom RSS без входа
//! (Задача 0.6, DECISIONS D-006).
//!
//! Работает поверх D-009 (`reqwest` + `rustls`/`ring` + `webpki-roots` + `tokio` с 2 потоками)
//! и чистых Rust-зависимостей (`serde`, `serde_json`), без `unsafe` и без C-зависимостей.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::{ClientConfig, RootCertStore};
use serde_json::{json, Value};

const NET_WORKER_THREADS: usize = 2;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POOL_MAX_IDLE_PER_HOST: usize = 4;
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

const INNERTUBE_BASE: &str = "https://www.youtube.com/youtubei/v1";
const INNERTUBE_CLIENT_NAME: &str = "WEB";
const INNERTUBE_CLIENT_VERSION: &str = "2.20261201.00.00";
const WEB_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";

const TEST_SEARCH_QUERY: &str = "rust programming";
const TEST_SUGGEST_QUERY: &str = "rust prog";
const TEST_VIDEO_IDS: [&str; 2] = ["dQw4w9WgXcQ", "M7lc1UVf-VE"];
const TEST_CHANNEL_IDS: [&str; 2] = [
    "UC_x5XG1OV2P6uZZ5FSM9Ttw", // Google for Developers
    "UCHnyfMqiRRG1u-2MsSQLbXA", // Veritasium
];
const TEST_PLAYLIST_IDS: [&str; 2] = [
    "PLZHQObOWTQDPD3MizzM2xVFitgF8hE_ab", // 3Blue1Brown: Essence of linear algebra
    "UU_x5XG1OV2P6uZZ5FSM9Ttw",           // Google for Developers: Uploads
];
const TEST_RSS_CHANNELS: [&str; 3] = [
    "UC_x5XG1OV2P6uZZ5FSM9Ttw", // Google for Developers
    "UCHnyfMqiRRG1u-2MsSQLbXA", // Veritasium
    "UCuAXFkgsw1L7xaCfnd5JJOw", // Rick Astley
];
const CHANNEL_VIDEOS_PARAMS: &str = "EgZ2aWRlb3PyBgQKAjoA";
const CHANNEL_PLAYLISTS_PARAMS: &str = "EglwbGF5bGlzdHPyBgQKAkIA";

const DIRECT_JPEG_THUMB_URLS: [(&str, &str); 2] = [
    (
        "direct_mqdefault_jpg",
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg",
    ),
    (
        "direct_hqdefault_jpg",
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
    ),
];

/// Итоги прогона проверки InnerTube.
#[derive(Debug, Default, Clone)]
pub struct ProbeSummary {
    pub passed: usize,
    pub total: usize,
}

#[derive(Debug, Clone)]
struct ParsedItem {
    id: String,
    title: String,
    kind: &'static str,
    thumbnail_url: Option<String>,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
struct ParsedComment {
    author: String,
    text: String,
    likes: String,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RssEntry {
    pub video_id: String,
    pub title: String,
    pub published: String,
    pub thumbnail_url: String,
    pub views: Option<u64>,
    pub likes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RssFeed {
    pub channel_title: String,
    pub entries: Vec<RssEntry>,
}

fn build_tls_config() -> Result<ClientConfig, String> {
    // D-009: криптопровайдер `ring` + встроенные корневые сертификаты `webpki-roots`.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let mut tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls protocol versions failed: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(tls_config)
}

fn build_http_client(app_version: &str) -> Result<reqwest::Client, String> {
    let tls_config = build_tls_config()?;
    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .gzip(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .build()
        .map_err(|e| format!("reqwest client build failed: {e}"))
}

fn build_net_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(NET_WORKER_THREADS)
        .thread_name("yutate-yt")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))
}

fn innertube_context() -> Value {
    json!({
        "client": {
            "clientName": INNERTUBE_CLIENT_NAME,
            "clientVersion": INNERTUBE_CLIENT_VERSION,
            "hl": "en",
            "gl": "US",
            "platform": "DESKTOP"
        }
    })
}

async fn read_capped_bytes(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len().saturating_add(chunk.len()) > cap {
            return Err(format!("response exceeded {cap} byte safety cap"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn post_innertube(
    client: &reqwest::Client,
    endpoint: &str,
    mut payload: Value,
) -> Result<(Value, usize), String> {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("context".to_string(), innertube_context());
    }
    let body_bytes =
        serde_json::to_vec(&payload).map_err(|e| format!("json serialize failed: {e}"))?;
    let url = format!("{INNERTUBE_BASE}/{endpoint}?prettyPrint=false");

    let resp = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, WEB_UA)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ORIGIN, "https://www.youtube.com")
        .header(reqwest::header::REFERER, "https://www.youtube.com/")
        .header(reqwest::header::COOKIE, "SOCS=CAISAiAD")
        .body(body_bytes)
        .send()
        .await
        .map_err(|e| format!("POST {endpoint} failed: {e}"))?;

    let status = resp.status();
    let bytes = read_capped_bytes(resp, MAX_RESPONSE_BYTES).await?;
    if !status.is_success() {
        return Err(format!("POST {endpoint} returned HTTP {status}"));
    }
    let raw_len = bytes.len();
    let parsed: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("JSON parse error: {e}"))?;
    Ok((parsed, raw_len))
}

fn sanitize_inline(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.chars().count() >= max_chars {
            out.push_str("...");
            break;
        }
        match ch {
            '\r' | '\n' | '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn extract_text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let mut s = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(Value::as_str) {
                s.push_str(t);
            }
        }
        return s;
    }
    String::new()
}

fn last_url_in_array(arr: Option<&Vec<Value>>) -> Option<String> {
    arr?.iter()
        .rev()
        .find_map(|item| item.get("url").and_then(Value::as_str))
        .map(normalize_protocol_url)
}

fn normalize_protocol_url(url: &str) -> String {
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    }
}

fn collect_key<'a>(v: &'a Value, target_key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if k == target_key {
                    out.push(val);
                }
                collect_key(val, target_key, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_key(item, target_key, out);
            }
        }
        _ => {}
    }
}

fn parse_lockup_item(lockup: &Value) -> Option<ParsedItem> {
    let id = lockup.get("contentId")?.as_str()?.to_string();
    let content_type = lockup
        .get("contentType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = if content_type.contains("PLAYLIST") {
        "playlist"
    } else {
        "video"
    };
    let title = lockup
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let thumbnail_url = last_url_in_array(
        lockup
            .pointer("/contentImage/thumbnailViewModel/image/sources")
            .and_then(Value::as_array),
    )
    .or_else(|| {
        last_url_in_array(
            lockup
                .pointer("/contentImage/collectionThumbnailViewModel/primaryThumbnail/thumbnailViewModel/image/sources")
                .and_then(Value::as_array),
        )
    });
    let avatar_url = last_url_in_array(
        lockup
            .pointer(
                "/metadata/lockupMetadataViewModel/image/decoratedAvatarViewModel/avatar/avatarViewModel/image/sources",
            )
            .and_then(Value::as_array),
    );
    Some(ParsedItem {
        id,
        title,
        kind,
        thumbnail_url,
        avatar_url,
    })
}

fn parse_video_renderer(vr: &Value) -> Option<ParsedItem> {
    let id = vr.get("videoId")?.as_str()?.to_string();
    let title = vr.get("title").map(extract_text).unwrap_or_default();
    let thumbnail_url = last_url_in_array(
        vr.pointer("/thumbnail/thumbnails")
            .and_then(Value::as_array),
    );
    let avatar_url = last_url_in_array(
        vr.pointer("/channelThumbnailSupportedRenderers/channelThumbnailWithLinkRenderer/thumbnail/thumbnails")
            .and_then(Value::as_array),
    );
    Some(ParsedItem {
        id,
        title,
        kind: "video",
        thumbnail_url,
        avatar_url,
    })
}

fn collect_items(root: &Value) -> Vec<ParsedItem> {
    let mut items = Vec::new();
    let mut seen_ids = Vec::new();

    let mut lockups = Vec::new();
    collect_key(root, "lockupViewModel", &mut lockups);
    for l in lockups {
        if let Some(item) = parse_lockup_item(l) {
            if !seen_ids.contains(&item.id) {
                seen_ids.push(item.id.clone());
                items.push(item);
            }
        }
    }

    let mut video_renderers = Vec::new();
    collect_key(root, "videoRenderer", &mut video_renderers);
    for vr in video_renderers {
        if let Some(item) = parse_video_renderer(vr) {
            if !seen_ids.contains(&item.id) {
                seen_ids.push(item.id.clone());
                items.push(item);
            }
        }
    }

    let mut playlist_videos = Vec::new();
    collect_key(root, "playlistVideoRenderer", &mut playlist_videos);
    for pv in playlist_videos {
        if let Some(item) = parse_video_renderer(pv) {
            if !seen_ids.contains(&item.id) {
                seen_ids.push(item.id.clone());
                items.push(item);
            }
        }
    }

    items
}

fn find_first_continuation_token(v: &Value) -> Option<String> {
    let mut cmds = Vec::new();
    collect_key(v, "continuationCommand", &mut cmds);
    cmds.into_iter()
        .find_map(|c| c.get("token").and_then(Value::as_str).map(str::to_owned))
}

fn find_comments_continuation_token(next_json: &Value) -> Option<String> {
    // 1. В `engagementPanels` находим панель `engagement-panel-comments-section`.
    if let Some(panels) = next_json.get("engagementPanels").and_then(Value::as_array) {
        for panel in panels {
            let target_id = panel
                .pointer("/engagementPanelSectionListRenderer/targetId")
                .and_then(Value::as_str);
            if target_id == Some("engagement-panel-comments-section") {
                if let Some(tok) = find_first_continuation_token(panel) {
                    return Some(tok);
                }
            }
        }
    }
    // 2. Запасной путь: `itemSectionRenderer` с `sectionIdentifier == "comment-item-section"`.
    let mut sections = Vec::new();
    collect_key(next_json, "itemSectionRenderer", &mut sections);
    for sec in sections {
        let ident = sec.get("sectionIdentifier").and_then(Value::as_str);
        if ident == Some("comment-item-section") {
            if let Some(tok) = find_first_continuation_token(sec) {
                return Some(tok);
            }
        }
    }
    None
}

fn parse_comments(comments_json: &Value) -> Vec<ParsedComment> {
    let mut out = Vec::new();

    // Современный формат (2024–2026): `frameworkUpdates.entityBatchUpdate.mutations[].payload.commentEntityPayload`.
    let mut payloads = Vec::new();
    collect_key(comments_json, "commentEntityPayload", &mut payloads);
    for p in payloads {
        let text = p
            .pointer("/properties/content/content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if text.is_empty() {
            continue;
        }
        let author = p
            .pointer("/author/displayName")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>")
            .to_string();
        let avatar_url = p
            .pointer("/author/avatarThumbnailUrl")
            .and_then(Value::as_str)
            .map(normalize_protocol_url);
        let likes = p
            .pointer("/toolbar/likeCountNotliked")
            .and_then(Value::as_str)
            .unwrap_or("0")
            .to_string();
        out.push(ParsedComment {
            author,
            text,
            likes,
            avatar_url,
        });
    }

    if !out.is_empty() {
        return out;
    }

    // Классический формат (`commentRenderer`).
    let mut legacy = Vec::new();
    collect_key(comments_json, "commentRenderer", &mut legacy);
    for c in legacy {
        let text = c.get("contentText").map(extract_text).unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let author = c
            .get("authorText")
            .map(extract_text)
            .unwrap_or_else(|| "<unknown>".to_string());
        let avatar_url = last_url_in_array(
            c.pointer("/authorThumbnail/thumbnails")
                .and_then(Value::as_array),
        );
        let likes = c.get("voteCount").map(extract_text).unwrap_or_default();
        out.push(ParsedComment {
            author,
            text,
            likes,
            avatar_url,
        });
    }

    out
}

fn extract_tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(&xml[start..end])
}

fn extract_tag_attr<'a>(xml: &'a str, tag: &str, attr: &str) -> Option<&'a str> {
    let open = format!("<{tag} ");
    let start = xml.find(&open)? + open.len();
    let tag_end = xml[start..].find('>')? + start;
    let header = &xml[start..tag_end];
    let pat = format!("{attr}=\"");
    let a_start = header.find(&pat)? + pat.len();
    let a_end = header[a_start..].find('"')? + a_start;
    Some(&header[a_start..a_end])
}

fn decode_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Минимальный парсер Atom RSS-фида YouTube (`https://www.youtube.com/feeds/videos.xml?channel_id=...`).
pub fn parse_youtube_rss(xml: &str) -> Result<RssFeed, String> {
    let before_entries = xml.split("<entry>").next().unwrap_or(xml);
    let channel_title = extract_tag_text(before_entries, "title")
        .map(decode_xml_entities)
        .ok_or_else(|| "missing channel <title> in Atom XML".to_string())?;

    let mut entries = Vec::new();
    for chunk in xml.split("<entry>").skip(1) {
        let Some(entry_xml) = chunk.split("</entry>").next() else {
            continue;
        };
        let Some(video_id) = extract_tag_text(entry_xml, "yt:videoId") else {
            continue;
        };
        let title = extract_tag_text(entry_xml, "title")
            .map(decode_xml_entities)
            .unwrap_or_default();
        let published = extract_tag_text(entry_xml, "published")
            .unwrap_or("")
            .to_string();
        let thumbnail_url = extract_tag_attr(entry_xml, "media:thumbnail", "url")
            .unwrap_or("")
            .to_string();
        let views = extract_tag_attr(entry_xml, "media:statistics", "views")
            .and_then(|s| s.parse::<u64>().ok());
        let likes = extract_tag_attr(entry_xml, "media:starRating", "count")
            .and_then(|s| s.parse::<u64>().ok());

        entries.push(RssEntry {
            video_id: video_id.to_string(),
            title,
            published,
            thumbnail_url,
            views,
            likes,
        });
    }

    Ok(RssFeed {
        channel_title,
        entries,
    })
}

/// Определяет реальный формат изображения по первым байтам тела ответа.
pub fn detect_image_magic(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        "JPEG"
    } else if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "PNG"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "WEBP"
    } else if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        "GIF"
    } else {
        "UNKNOWN"
    }
}

/// Подменяет суффикс Google Image CDN (`-rw` -> `-rj` или добавляет `-rj`) для принудительного JPEG.
pub fn force_google_avatar_jpeg_url(url: &str) -> String {
    if url.contains("-rw") {
        url.replacen("-rw", "-rj", 1)
    } else if url.contains("-rj") {
        url.to_string()
    } else if url.contains("=s") {
        format!("{url}-rj")
    } else {
        format!("{url}=s176-c-k-c0x00ffffff-no-rj")
    }
}

/// Подменяет суффикс Google Image CDN на `-rw` (WebP) для контрольной проверки.
pub fn force_google_avatar_webp_url(url: &str) -> String {
    if url.contains("-rj") {
        url.replacen("-rj", "-rw", 1)
    } else if url.contains("-rw") {
        url.to_string()
    } else if url.contains("=s") {
        format!("{url}-rw")
    } else {
        format!("{url}=s176-c-k-c0x00ffffff-no-rw")
    }
}

async fn fetch_image_sample(
    client: &reqwest::Client,
    url: &str,
    accept: Option<&str>,
) -> Result<(u16, String, &'static str, usize), String> {
    let mut req = client.get(url);
    if let Some(a) = accept {
        req = req.header(reqwest::header::ACCEPT, a);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("missing")
        .to_string();
    let bytes = read_capped_bytes(resp, MAX_IMAGE_BYTES).await?;
    let magic = detect_image_magic(&bytes);
    Ok((status, content_type, magic, bytes.len()))
}

/// Запускает диагностическую проверку минимального клиента InnerTube + Atom RSS без входа.
pub fn run_probe_innertube<F>(app_version: &str, mut emit: F) -> Result<ProbeSummary, String>
where
    F: FnMut(&str),
{
    emit(&format!(
        "probe_innertube_config backend=custom_minimal_innertube client={INNERTUBE_CLIENT_NAME}/{INNERTUBE_CLIENT_VERSION} tls=rustls+ring+webpki-roots tokio_workers={NET_WORKER_THREADS}"
    ));

    let rt = build_net_runtime()?;
    let http = build_http_client(app_version)?;

    let mut summary = ProbeSummary::default();
    let mut record = |ok: bool| {
        summary.total += 1;
        if ok {
            summary.passed += 1;
        }
    };

    let mut collected_avatars: Vec<(&'static str, String)> = Vec::new();
    let mut collected_thumbs: Vec<(&'static str, String)> = Vec::new();

    // 1. Поиск (`search`) + пагинация + подсказки (`suggestqueries`).
    {
        let started = Instant::now();
        let res = rt.block_on(post_innertube(
            &http,
            "search",
            json!({ "query": TEST_SEARCH_QUERY }),
        ));
        let ms = started.elapsed().as_millis();
        match res {
            Ok((val, raw_bytes)) => {
                let items = collect_items(&val);
                let ctoken = find_first_continuation_token(&val);
                for it in &items {
                    if collected_thumbs.is_empty() {
                        if let Some(t) = &it.thumbnail_url {
                            collected_thumbs.push(("search_video_thumb", t.clone()));
                        }
                    }
                    if collected_avatars.is_empty() {
                        if let Some(a) = &it.avatar_url {
                            collected_avatars.push(("search_channel_avatar", a.clone()));
                        }
                    }
                }
                let ok = !items.is_empty();
                record(ok);
                emit(&format!(
                    "probe_search ok={ok} query=\"{TEST_SEARCH_QUERY}\" elapsed_ms={ms} json_bytes={raw_bytes} items={} has_ctoken={}",
                    items.len(),
                    ctoken.is_some()
                ));

                if let Some(tok) = ctoken {
                    let s2 = Instant::now();
                    let next_res = rt.block_on(post_innertube(
                        &http,
                        "search",
                        json!({ "continuation": tok }),
                    ));
                    let ms2 = s2.elapsed().as_millis();
                    match next_res {
                        Ok((val2, bytes2)) => {
                            let items2 = collect_items(&val2);
                            let ok2 = !items2.is_empty();
                            record(ok2);
                            emit(&format!(
                                "probe_search_next ok={ok2} elapsed_ms={ms2} json_bytes={bytes2} page2_items={} has_ctoken={}",
                                items2.len(),
                                find_first_continuation_token(&val2).is_some()
                            ));
                        }
                        Err(e) => {
                            record(false);
                            emit(&format!(
                                "probe_search_next ok=false elapsed_ms={ms2} err={}",
                                sanitize_inline(&e, 180)
                            ));
                        }
                    }
                }
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_search ok=false elapsed_ms={ms} err={}",
                    sanitize_inline(&e, 180)
                ));
            }
        }

        let s_start = Instant::now();
        let sugg_url = format!(
            "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&xhr=t&hl=en&gl=US&q={}",
            TEST_SUGGEST_QUERY.replace(' ', "%20")
        );
        let sugg_res = rt.block_on(async {
            let resp = http
                .get(&sugg_url)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status()));
            }
            let bytes = read_capped_bytes(resp, 512 * 1024).await?;
            let json: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let list: Vec<String> = json
                .get(1)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| e.get(0).and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            Ok::<Vec<String>, String>(list)
        });
        let s_ms = s_start.elapsed().as_millis();
        match sugg_res {
            Ok(list) => {
                let ok = !list.is_empty();
                record(ok);
                let sample = list
                    .iter()
                    .take(3)
                    .map(|s| sanitize_inline(s, 36))
                    .collect::<Vec<_>>()
                    .join(" | ");
                emit(&format!(
                    "probe_search_suggestion ok={ok} query=\"{TEST_SUGGEST_QUERY}\" elapsed_ms={s_ms} count={} sample=\"{sample}\"",
                    list.len()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_search_suggestion ok=false elapsed_ms={s_ms} err={}",
                    sanitize_inline(&e, 180)
                ));
            }
        }
    }

    // 2. Страница видео (`next`) + 3. Комментарии (`next` с continuation token).
    let mut comment_token: Option<(String, String)> = None;
    for video_id in TEST_VIDEO_IDS {
        let started = Instant::now();
        let res = rt.block_on(post_innertube(
            &http,
            "next",
            json!({ "videoId": video_id }),
        ));
        let ms = started.elapsed().as_millis();
        match res {
            Ok((val, raw_bytes)) => {
                let mut primary_list = Vec::new();
                collect_key(&val, "videoPrimaryInfoRenderer", &mut primary_list);
                let mut secondary_list = Vec::new();
                collect_key(&val, "videoSecondaryInfoRenderer", &mut secondary_list);

                let title = primary_list
                    .first()
                    .and_then(|p| p.get("title"))
                    .map(extract_text)
                    .unwrap_or_default();
                let views = primary_list
                    .first()
                    .and_then(|p| p.pointer("/viewCount/videoViewCountRenderer/viewCount"))
                    .map(extract_text)
                    .unwrap_or_default();
                let channel_name = secondary_list
                    .first()
                    .and_then(|s| s.pointer("/owner/videoOwnerRenderer/title"))
                    .map(extract_text)
                    .unwrap_or_default();
                let subs = secondary_list
                    .first()
                    .and_then(|s| s.pointer("/owner/videoOwnerRenderer/subscriberCountText"))
                    .map(extract_text)
                    .unwrap_or_default();
                let desc_len = secondary_list
                    .first()
                    .and_then(|s| s.pointer("/attributedDescription/content"))
                    .and_then(Value::as_str)
                    .map(str::len)
                    .unwrap_or(0);
                if let Some(av) = secondary_list.first().and_then(|s| {
                    last_url_in_array(
                        s.pointer("/owner/videoOwnerRenderer/thumbnail/thumbnails")
                            .and_then(Value::as_array),
                    )
                }) {
                    collected_avatars.push(("video_details_channel_avatar", av));
                }

                let secondary_root = val
                    .pointer("/contents/twoColumnWatchNextResults/secondaryResults")
                    .unwrap_or(&Value::Null);
                let related = collect_items(secondary_root);
                let ctok = find_comments_continuation_token(&val);
                if comment_token.is_none() {
                    if let Some(t) = ctok.clone() {
                        comment_token = Some((video_id.to_string(), t));
                    }
                }

                let ok = !title.is_empty() && !channel_name.is_empty() && !related.is_empty();
                record(ok);
                emit(&format!(
                    "probe_video_details ok={ok} id={video_id} elapsed_ms={ms} json_bytes={raw_bytes} title=\"{}\" channel=\"{}\" subs=\"{}\" views=\"{}\" desc_len={} related={} has_comments_ctoken={}",
                    sanitize_inline(&title, 55),
                    sanitize_inline(&channel_name, 35),
                    sanitize_inline(&subs, 24),
                    sanitize_inline(&views, 24),
                    desc_len,
                    related.len(),
                    ctok.is_some()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_video_details ok=false id={video_id} elapsed_ms={ms} err={}",
                    sanitize_inline(&e, 180)
                ));
            }
        }
    }

    if let Some((video_id, ctok)) = comment_token {
        let started = Instant::now();
        let res = rt.block_on(post_innertube(
            &http,
            "next",
            json!({ "continuation": ctok }),
        ));
        let ms = started.elapsed().as_millis();
        match res {
            Ok((val, raw_bytes)) => {
                let comments = parse_comments(&val);
                if let Some(first) = comments.first() {
                    if let Some(av) = &first.avatar_url {
                        collected_avatars.push(("comment_author_avatar", av.clone()));
                    }
                }
                let ok = !comments.is_empty();
                record(ok);
                let sample = comments
                    .first()
                    .map(|c| {
                        format!(
                            "author=\"{}\" likes=\"{}\" text=\"{}\"",
                            sanitize_inline(&c.author, 28),
                            sanitize_inline(&c.likes, 16),
                            sanitize_inline(&c.text, 55)
                        )
                    })
                    .unwrap_or_default();
                emit(&format!(
                    "probe_comments ok={ok} id={video_id} elapsed_ms={ms} json_bytes={raw_bytes} count={} has_next={} {sample}",
                    comments.len(),
                    find_first_continuation_token(&val).is_some()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_comments ok=false id={video_id} elapsed_ms={ms} err={}",
                    sanitize_inline(&e, 180)
                ));
            }
        }
    } else {
        record(false);
        emit("probe_comments ok=false err=no_comments_token");
    }

    // 4. Каналы (`browse`: вкладка Видео + вкладка Плейлисты через lockupViewModel).
    for ch_id in TEST_CHANNEL_IDS {
        let s1 = Instant::now();
        match rt.block_on(post_innertube(
            &http,
            "browse",
            json!({ "browseId": ch_id, "params": CHANNEL_VIDEOS_PARAMS }),
        )) {
            Ok((val, raw_bytes)) => {
                let ms = s1.elapsed().as_millis();
                let name = val
                    .pointer("/header/pageHeaderRenderer/pageTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut meta_parts = Vec::new();
                if let Some(rows) = val
                    .pointer("/header/pageHeaderRenderer/content/pageHeaderViewModel/metadata/contentMetadataViewModel/metadataRows")
                    .and_then(Value::as_array)
                {
                    for row in rows {
                        if let Some(parts) = row.get("metadataParts").and_then(Value::as_array) {
                            for p in parts {
                                let t = p
                                    .pointer("/text/content")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if !t.is_empty() {
                                    meta_parts.push(t.to_string());
                                }
                            }
                        }
                    }
                }
                if let Some(av) = last_url_in_array(
                    val.pointer(
                        "/header/pageHeaderRenderer/content/pageHeaderViewModel/image/decoratedAvatarViewModel/avatar/avatarViewModel/image/sources",
                    )
                    .and_then(Value::as_array),
                ) {
                    collected_avatars.push(("channel_header_avatar", av));
                }
                let items = collect_items(&val);
                if let Some(first) = items.first() {
                    if let Some(t) = &first.thumbnail_url {
                        collected_thumbs.push(("channel_video_thumb", t.clone()));
                    }
                }
                let ok = !name.is_empty() && !items.is_empty();
                record(ok);
                emit(&format!(
                    "probe_channel_videos ok={ok} id={ch_id} elapsed_ms={ms} json_bytes={raw_bytes} name=\"{}\" header_meta=\"{}\" items={} has_next={}",
                    sanitize_inline(&name, 36),
                    sanitize_inline(&meta_parts.join(" | "), 80),
                    items.len(),
                    find_first_continuation_token(&val).is_some()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_channel_videos ok=false id={ch_id} elapsed_ms={} err={}",
                    s1.elapsed().as_millis(),
                    sanitize_inline(&e, 180)
                ));
            }
        }

        let s2 = Instant::now();
        match rt.block_on(post_innertube(
            &http,
            "browse",
            json!({ "browseId": ch_id, "params": CHANNEL_PLAYLISTS_PARAMS }),
        )) {
            Ok((val, raw_bytes)) => {
                let ms = s2.elapsed().as_millis();
                let playlists: Vec<ParsedItem> = collect_items(&val)
                    .into_iter()
                    .filter(|i| i.kind == "playlist")
                    .collect();
                let ok = !playlists.is_empty();
                record(ok);
                let first_pl = playlists
                    .first()
                    .map(|p| {
                        format!(
                            "first_id={} first_title=\"{}\"",
                            p.id,
                            sanitize_inline(&p.title, 40)
                        )
                    })
                    .unwrap_or_default();
                emit(&format!(
                    "probe_channel_playlists ok={ok} id={ch_id} elapsed_ms={ms} json_bytes={raw_bytes} playlists={} {first_pl}",
                    playlists.len()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_channel_playlists ok=false id={ch_id} elapsed_ms={} err={}",
                    s2.elapsed().as_millis(),
                    sanitize_inline(&e, 180)
                ));
            }
        }
    }

    // 5. Плейлисты (`browse` с `VL<id>` — работает через `lockupViewModel`, где RustyPipe падает).
    for pl_id in TEST_PLAYLIST_IDS {
        let started = Instant::now();
        let browse_id = format!("VL{pl_id}");
        match rt.block_on(post_innertube(
            &http,
            "browse",
            json!({ "browseId": browse_id }),
        )) {
            Ok((val, raw_bytes)) => {
                let ms = started.elapsed().as_millis();
                let title = val
                    .pointer("/header/playlistHeaderRenderer/title")
                    .map(extract_text)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        val.pointer("/header/pageHeaderRenderer/pageTitle")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let items = collect_items(&val);
                let ok = !title.is_empty() && !items.is_empty();
                record(ok);
                emit(&format!(
                    "probe_playlist ok={ok} id={pl_id} elapsed_ms={ms} json_bytes={raw_bytes} title=\"{}\" items={} has_next={}",
                    sanitize_inline(&title, 50),
                    items.len(),
                    find_first_continuation_token(&val).is_some()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_playlist ok=false id={pl_id} elapsed_ms={} err={}",
                    started.elapsed().as_millis(),
                    sanitize_inline(&e, 180)
                ));
            }
        }
    }

    // 6. RSS-фиды каналов (`feeds/videos.xml`).
    for ch_id in TEST_RSS_CHANNELS {
        let started = Instant::now();
        let url = format!("https://www.youtube.com/feeds/videos.xml?channel_id={ch_id}");
        let res = rt.block_on(async {
            let resp = http.get(&url).send().await.map_err(|e| e.to_string())?;
            let status = resp.status();
            let bytes = read_capped_bytes(resp, 1024 * 1024).await?;
            if !status.is_success() {
                return Err(format!("HTTP {status}"));
            }
            let xml = String::from_utf8_lossy(&bytes);
            parse_youtube_rss(&xml).map(|feed| (feed, bytes.len()))
        });
        let ms = started.elapsed().as_millis();
        match res {
            Ok((feed, xml_bytes)) => {
                let ok = !feed.entries.is_empty();
                record(ok);
                let latest = feed
                    .entries
                    .first()
                    .map(|v| {
                        format!(
                            "latest_id={} views={:?} likes={:?} thumb={}",
                            v.video_id, v.views, v.likes, v.thumbnail_url
                        )
                    })
                    .unwrap_or_default();
                emit(&format!(
                    "probe_rss ok={ok} id={ch_id} elapsed_ms={ms} xml_bytes={xml_bytes} name=\"{}\" videos={} {latest}",
                    sanitize_inline(&feed.channel_title, 40),
                    feed.entries.len()
                ));
            }
            Err(e) => {
                record(false);
                emit(&format!(
                    "probe_rss ok=false id={ch_id} elapsed_ms={ms} err={}",
                    sanitize_inline(&e, 180)
                ));
            }
        }
    }

    // 7. Проверка формата URL аватарок и миниатюр (реальный Content-Type и magic bytes).
    if let Some((source, avatar_url)) = collected_avatars.first() {
        emit(&format!(
            "probe_avatar_sample source={source} total_collected={} raw_url={avatar_url}",
            collected_avatars.len()
        ));
        let jpeg_url = force_google_avatar_jpeg_url(avatar_url);
        let webp_url = force_google_avatar_webp_url(avatar_url);
        let variants: [(&str, &str, Option<&str>); 4] = [
            ("raw_default", avatar_url.as_str(), None),
            ("raw_accept_jpeg", avatar_url.as_str(), Some("image/jpeg")),
            ("force_rj", jpeg_url.as_str(), None),
            ("force_rw", webp_url.as_str(), Some("image/webp,*/*")),
        ];
        let mut jpeg_verified = false;
        for (label, url, accept) in variants {
            let started = Instant::now();
            match rt.block_on(fetch_image_sample(&http, url, accept)) {
                Ok((status, ct, magic, bytes)) => {
                    if status == 200 && magic == "JPEG" && label != "force_rw" {
                        jpeg_verified = true;
                    }
                    emit(&format!(
                        "probe_avatar_fetch variant={label} status={status} content_type={ct} magic={magic} bytes={bytes} elapsed_ms={} url={url}",
                        started.elapsed().as_millis()
                    ));
                }
                Err(e) => {
                    emit(&format!(
                        "probe_avatar_fetch variant={label} status=ERR elapsed_ms={} err={}",
                        started.elapsed().as_millis(),
                        sanitize_inline(&e, 160)
                    ));
                }
            }
        }
        record(jpeg_verified);
        emit(&format!("probe_avatar_jpeg_possible ok={jpeg_verified}"));
    } else {
        record(false);
        emit("probe_avatar_jpeg_possible ok=false err=no_avatar_urls_collected");
    }

    for (source, thumb_url) in &collected_thumbs {
        let started = Instant::now();
        match rt.block_on(fetch_image_sample(&http, thumb_url, None)) {
            Ok((status, ct, magic, bytes)) => {
                emit(&format!(
                    "probe_thumb_fetch source={source} status={status} content_type={ct} magic={magic} bytes={bytes} elapsed_ms={} url={thumb_url}",
                    started.elapsed().as_millis()
                ));
            }
            Err(e) => {
                emit(&format!(
                    "probe_thumb_fetch source={source} status=ERR elapsed_ms={} err={}",
                    started.elapsed().as_millis(),
                    sanitize_inline(&e, 160)
                ));
            }
        }
    }

    let mut direct_jpeg_ok = true;
    for (source, thumb_url) in DIRECT_JPEG_THUMB_URLS {
        let started = Instant::now();
        match rt.block_on(fetch_image_sample(&http, thumb_url, None)) {
            Ok((status, ct, magic, bytes)) => {
                if status != 200 || magic != "JPEG" {
                    direct_jpeg_ok = false;
                }
                emit(&format!(
                    "probe_thumb_fetch source={source} status={status} content_type={ct} magic={magic} bytes={bytes} elapsed_ms={} url={thumb_url}",
                    started.elapsed().as_millis()
                ));
            }
            Err(e) => {
                direct_jpeg_ok = false;
                emit(&format!(
                    "probe_thumb_fetch source={source} status=ERR elapsed_ms={} err={}",
                    started.elapsed().as_millis(),
                    sanitize_inline(&e, 160)
                ));
            }
        }
    }
    record(direct_jpeg_ok);
    emit(&format!("probe_direct_thumb_jpeg ok={direct_jpeg_ok}"));

    drop(http);
    drop(rt);

    emit(&format!(
        "status=probe_innertube_done passed={}/{}",
        summary.passed, summary.total
    ));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_image_magic_headers() {
        assert_eq!(detect_image_magic(&[0xFF, 0xD8, 0xFF, 0xE0]), "JPEG");
        assert_eq!(
            detect_image_magic(b"\x89PNG\r\n\x1a\n\x00\x00\x00\r"),
            "PNG"
        );
        assert_eq!(detect_image_magic(b"RIFF\x12\x34\x56\x78WEBP"), "WEBP");
        assert_eq!(detect_image_magic(b"GIF89a"), "GIF");
        assert_eq!(detect_image_magic(b"<html>"), "UNKNOWN");
    }

    #[test]
    fn rewrites_google_avatar_url_to_jpeg() {
        let rw = "https://yt3.ggpht.com/abc=s176-c-k-c0x00ffffff-no-rw";
        assert_eq!(
            force_google_avatar_jpeg_url(rw),
            "https://yt3.ggpht.com/abc=s176-c-k-c0x00ffffff-no-rj"
        );
        let rj = "https://yt3.ggpht.com/abc=s176-c-k-c0x00ffffff-no-rj";
        assert_eq!(force_google_avatar_jpeg_url(rj), rj);
    }

    #[test]
    fn parses_sample_atom_rss_feed() {
        let sample = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/">
  <title>Test &amp; Channel</title>
  <entry>
    <yt:videoId>dQw4w9WgXcQ</yt:videoId>
    <title>Sample &quot;Video&quot;</title>
    <published>2026-12-01T12:00:00+00:00</published>
    <media:group>
      <media:thumbnail url="https://i2.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg" width="480" height="360"/>
      <media:community>
        <media:starRating count="1234" average="5.00"/>
        <media:statistics views="56789"/>
      </media:community>
    </media:group>
  </entry>
</feed>"#;
        let feed = parse_youtube_rss(sample).expect("parse atom xml");
        assert_eq!(feed.channel_title, "Test & Channel");
        assert_eq!(feed.entries.len(), 1);
        assert_eq!(feed.entries[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(feed.entries[0].title, "Sample \"Video\"");
        assert_eq!(feed.entries[0].views, Some(56789));
        assert_eq!(feed.entries[0].likes, Some(1234));
    }

    #[test]
    fn builds_http_client_with_ring_webpki_tls() {
        let _client = build_http_client("26.12.16.1").expect("build http client");
    }
}
