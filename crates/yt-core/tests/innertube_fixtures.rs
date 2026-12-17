//! Тесты разбора реальных обезличенных ответов InnerTube (1.B2).
//! Фикстуры получены через `yutate --dump-innertube` и очищены от `responseContext`,
//! `trackingParams`, `clickTrackingParams` и служебных блоков (каждый файл ≤ 300 КиБ).

use serde_json::{json, Value};
use yt_core::innertube::parse::{
    parse_channel_page, parse_feed, parse_playlist_page, parse_video_details,
};
use yt_core::json_util::find_continuation;
use yt_core::Item;

fn load_fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/innertube/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"));
    assert!(
        raw.len() <= 300 * 1024,
        "fixture {name}.json exceeds 300 KiB ({} bytes)",
        raw.len()
    );
    let text = String::from_utf8(raw).expect("fixture must be valid UTF-8");
    for forbidden in ["responseContext", "trackingParams", "clickTrackingParams"] {
        assert!(
            !text.contains(forbidden),
            "fixture {name}.json must not contain {forbidden}"
        );
    }
    serde_json::from_str(&text).expect("fixture must be valid JSON")
}

#[test]
fn parses_live_search_fixture() {
    let v = load_fixture("search");
    let page = parse_feed(&v);
    assert!(
        page.continuation.is_some(),
        "search fixture must expose pagination continuation token"
    );
    let videos: Vec<_> = page
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Video(v) => Some(v),
            _ => None,
        })
        .collect();
    assert!(
        videos.len() >= 5,
        "expected >= 5 videos in search fixture, got {}",
        videos.len()
    );
    for video in &videos {
        assert_eq!(
            video.id.len(),
            11,
            "video id must be 11 chars: {}",
            video.id
        );
        assert!(!video.title.is_empty(), "video title must not be empty");
        assert!(
            !video.channel.name.is_empty(),
            "video channel name must not be empty for {}",
            video.id
        );
        assert!(
            video.channel.id.starts_with("UC"),
            "video channel id must start with UC: {}",
            video.channel.id
        );
        assert!(
            video.thumbnail_url().ends_with("/mqdefault.jpg"),
            "thumbnail must be direct JPEG mqdefault.jpg"
        );
    }
}

#[test]
fn parses_live_next_fixture() {
    let v = load_fixture("next");
    let details = parse_video_details("dQw4w9WgXcQ", &v);
    assert_eq!(details.id, "dQw4w9WgXcQ");
    assert!(!details.title.is_empty(), "video title missing");
    assert!(!details.channel.name.is_empty(), "channel name missing");
    assert!(
        details.channel.id.starts_with("UC"),
        "channel id missing: {}",
        details.channel.id
    );
    assert!(
        details
            .channel
            .avatar_url
            .as_deref()
            .map(|u| u.ends_with("-no-rj"))
            .unwrap_or(false),
        "channel avatar must be forced to JPEG (-rj)"
    );
    assert!(!details.views_text.is_empty(), "views text missing");
    assert!(!details.date_text.is_empty(), "date text missing");
    assert!(!details.description.is_empty(), "description missing");
    assert!(
        details.related.items.len() >= 5,
        "expected >= 5 related items, got {}",
        details.related.items.len()
    );
    assert!(
        details.related.continuation.is_some(),
        "related feed continuation missing"
    );
    assert!(
        details.comments_continuation.is_some(),
        "comments continuation missing"
    );
}

#[test]
fn parses_live_channel_videos_fixture() {
    let v = load_fixture("channel_videos");
    let page = parse_channel_page(&v);
    assert_eq!(page.header.channel.id, "UCHnyfMqiRRG1u-2MsSQLbXA");
    assert_eq!(page.header.channel.name, "Veritasium");
    assert_eq!(page.header.handle, "@veritasium");
    assert!(!page.header.subscribers_text.is_empty());
    assert!(!page.header.videos_count_text.is_empty());
    assert!(page
        .header
        .channel
        .avatar_url
        .as_deref()
        .map(|u| u.ends_with("-no-rj"))
        .unwrap_or(false));
    assert!(
        page.items.items.len() >= 10,
        "expected >= 10 channel videos, got {}",
        page.items.items.len()
    );
    assert!(page.items.continuation.is_some());
    for item in &page.items.items {
        let Item::Video(video) = item else {
            continue;
        };
        assert_eq!(video.channel.id, "UCHnyfMqiRRG1u-2MsSQLbXA");
        assert_eq!(video.channel.name, "Veritasium");
        assert!(!video.title.is_empty());
        assert!(!video.views_text.is_empty());
    }
}

#[test]
fn parses_live_channel_playlists_fixture() {
    let v = load_fixture("channel_playlists");
    let page = parse_channel_page(&v);
    assert_eq!(page.header.channel.id, "UCHnyfMqiRRG1u-2MsSQLbXA");
    assert_eq!(page.header.channel.name, "Veritasium");
    let playlists: Vec<_> = page
        .items
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Playlist(p) => Some(p),
            _ => None,
        })
        .collect();
    assert!(
        playlists.len() >= 5,
        "expected >= 5 channel playlists, got {}",
        playlists.len()
    );
    assert!(
        page.items.continuation.is_none(),
        "channel playlists fixture has no next page and must not pick header tokens"
    );
    for pl in &playlists {
        assert!(
            !pl.id.is_empty()
                && (pl.id.starts_with("PL")
                    || pl.id.starts_with("FL")
                    || pl.id.starts_with("UU")
                    || pl.id.starts_with("OL")),
            "unexpected playlist id: {}",
            pl.id
        );
        assert!(!pl.title.is_empty());
        assert_eq!(
            pl.channel.name, "Veritasium",
            "playlist channel name must come from channel header, not generic 'Плейлист'"
        );
        assert!(!pl.video_count_text.is_empty());
        assert!(
            pl.thumbnail_video_id.is_some(),
            "playlist {} missing thumbnail_video_id",
            pl.id
        );
    }
}

#[test]
fn parses_live_playlist_fixture() {
    let v = load_fixture("playlist");
    let page = parse_playlist_page("PLZHQObOWTQDPD3MizzM2xVFitgF8hE_ab", &v);
    assert_eq!(page.id, "PLZHQObOWTQDPD3MizzM2xVFitgF8hE_ab");
    assert_eq!(page.title, "Essence of linear algebra");
    assert_eq!(page.channel.name, "3Blue1Brown");
    assert_eq!(page.channel.id, "UCYO_jab_esuFRV4b17AJtAw");
    assert!(!page.video_count_text.is_empty());
    assert!(
        page.items.items.len() >= 15,
        "expected >= 15 playlist items, got {}",
        page.items.items.len()
    );
    for item in &page.items.items {
        let Item::Video(video) = item else {
            panic!("playlist must only contain videos");
        };
        assert_eq!(video.id.len(), 11);
        assert!(!video.title.is_empty());
        assert_eq!(
            video.channel.name, "3Blue1Brown",
            "playlist video channel name must be filled from playlist owner"
        );
        assert!(!video.duration_text.is_empty());
    }
}

#[test]
fn find_continuation_ignores_filter_chip_tokens() {
    let v = json!({
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "richGridRenderer": {
                                "header": {
                                    "chipBarViewModel": {
                                        "chips": [{
                                            "chipViewModel": {
                                                "tapCommand": {
                                                    "innertubeCommand": {
                                                        "continuationCommand": { "token": "SORT_CHIP_ONLY" }
                                                    }
                                                }
                                            }
                                        }]
                                    }
                                },
                                "contents": []
                            }
                        }
                    }
                }]
            }
        }
    });
    assert_eq!(find_continuation(&v), None);
}

#[test]
fn channel_about_token_from_header_and_about_parse() {
    use yt_core::innertube::parse::{find_about_token, parse_channel_about};
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/innertube/channel_videos.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    let token = find_about_token(&v).expect("about token");
    assert!(token.starts_with("4qmFsg"), "{token}");

    let about: serde_json::Value = serde_json::from_str(r#"{
      "onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{"continuationItems":[{"aboutChannelRenderer":{"metadata":{"aboutChannelViewModel":{
        "description":"An element of truth.\nSecond line",
        "country":"Австралия",
        "subscriberCountText":"21,5 млн подписчиков",
        "viewCountText":"4 567 890 123 просмотра",
        "videoCountText":"560 видео",
        "joinedDateText":{"content":"Дата регистрации: 21 июл. 2010 г."},
        "canonicalChannelUrl":"http://www.youtube.com/@veritasium",
        "links":[
          {"channelExternalLinkViewModel":{"title":{"content":"Patreon"},"link":{"content":"patreon.com/veritasium","commandRuns":[{"startIndex":0,"length":22,"onTap":{"innertubeCommand":{"urlEndpoint":{"url":"https://www.youtube.com/redirect?event=channel_description&q=https%3A%2F%2Fwww.patreon.com%2Fveritasium&v=x","target":"TARGET_NEW_WINDOW"}}}}]}}},
          {"channelExternalLinkViewModel":{"title":{"content":"Site"},"link":{"content":"example.org"}}}
        ]}}}}]}}]}"#).unwrap();
    let a = parse_channel_about(&about).expect("about");
    assert_eq!(a.country, "Австралия");
    assert_eq!(a.description, "An element of truth.\nSecond line");
    assert_eq!(a.joined_text, "Дата регистрации: 21 июл. 2010 г.");
    assert_eq!(a.videos_text, "560 видео");
    assert_eq!(a.links.len(), 2);
    assert_eq!(a.links[0].url, "https://www.patreon.com/veritasium");
    assert_eq!(a.links[0].display, "patreon.com/veritasium");
    assert_eq!(a.links[1].url, "https://example.org");
    assert!(parse_channel_about(&serde_json::json!({"x":1})).is_none());
}
