//! Консольные режимы для проверок агентами (без окна):
//! - `--extract <id>` — видеодвижок: двухступенчатое извлечение, выбранные потоки, время (1.A1);
//! - `--probe-yt [запрос]` — новый клиент InnerTube: поиск → видео → канал → плейлист → RSS (1.B2);
//! - `--dump-innertube <папка>` — сохранить сырые ответы InnerTube как фикстуры для тестов;
//! - `--update-engine [--force]` — проверить и поставить свежий yt-dlp nightly (самотест, откат);
//! - `--rollback-engine` — откатить yt-dlp на предыдущую версию.
//!
//! Флаги `--ytdlp <путь>` и `--qjs <путь>` переопределяют раскладку `tools\` рядом с exe.

use std::path::{Path, PathBuf};
use std::time::Instant;

use yt_core::extract::{CodecCaps, Extractor, ExtractorConfig};
use yt_core::{ChannelTab, InnerTubeClient, Item, Locale};

/// Если в аргументах есть консольный режим — выполняет его и возвращает код выхода.
pub fn try_run(args: &[String], app_version: &str) -> Option<i32> {
    let pos = |flag: &str| args.iter().position(|a| a == flag);
    let value = |flag: &str| pos(flag).and_then(|i| args.get(i + 1)).cloned();
    let mode = if pos("--extract").is_some() {
        "extract"
    } else if pos("--probe-yt").is_some() {
        "probe-yt"
    } else if pos("--dump-innertube").is_some() {
        "dump-innertube"
    } else if pos("--update-engine").is_some() {
        "update-engine"
    } else if pos("--rollback-engine").is_some() {
        "rollback-engine"
    } else {
        return None;
    };
    let _ = platform::attach_parent_console();
    let code = match mode {
        "extract" => match value("--extract") {
            Some(id) => run_extract(&id, value("--ytdlp"), value("--qjs")),
            None => {
                println!("usage: yutate --extract <video_id> [--ytdlp <exe>] [--qjs <exe>]");
                2
            }
        },
        "probe-yt" => {
            let q = value("--probe-yt")
                .filter(|v| !v.starts_with("--"))
                .unwrap_or_else(|| "кот".to_string());
            run_probe_yt(&q, app_version)
        }
        "update-engine" => run_update_engine(pos("--force").is_some(), app_version),
        "rollback-engine" => match engine_layout().rollback() {
            Ok(a) => {
                println!(
                    "rollback ok=true version={} source={:?}",
                    a.version, a.source
                );
                0
            }
            Err(e) => {
                println!("rollback ok=false err={e}");
                1
            }
        },
        _ => match value("--dump-innertube") {
            Some(dir) => run_dump(Path::new(&dir), app_version),
            None => 2,
        },
    };
    Some(code)
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn local_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Yutate")
}

/// Где лежит комплектный и скачанные yt-dlp.
pub fn engine_layout() -> updater::EngineLayout {
    updater::EngineLayout::new(
        exe_dir().join("tools").join("yt-dlp"),
        local_data_dir().join("engine").join("yt-dlp"),
    )
}

/// Раскладка по умолчанию: активный yt-dlp (скачанный или комплектный) и `tools\qjs.exe`.
pub fn default_extractor_config(ytdlp: Option<String>, qjs: Option<String>) -> ExtractorConfig {
    let tools = exe_dir().join("tools");
    let data = local_data_dir();
    ExtractorConfig::with_paths(
        ytdlp
            .map(PathBuf::from)
            .unwrap_or_else(|| engine_layout().active().exe),
        qjs.map(PathBuf::from)
            .unwrap_or_else(|| tools.join("qjs.exe")),
        data.join("tmp"),
        data.join("yt-dlp-cache"),
    )
}

fn run_extract(video_id: &str, ytdlp: Option<String>, qjs: Option<String>) -> i32 {
    let custom_ytdlp = ytdlp.is_some();
    let cfg = default_extractor_config(ytdlp, qjs);
    println!(
        "extract_config ytdlp={} qjs={} work={}",
        cfg.ytdlp_exe.display(),
        cfg.qjs_exe.display(),
        cfg.work_dir.display()
    );
    let caps = CodecCaps::default();
    let ex = Extractor::new(cfg, caps.clone());
    match ex.extract(video_id) {
        Ok(r) => {
            if !custom_ytdlp {
                let _ = engine_layout().report_extraction(true);
            }
            let s = &r.streams;
            println!(
                "extract ok=true id={} stage={:?} elapsed_ms={} title=\"{}\" channel=\"{}\" duration_s={:.0} video={} audio={} muxed={} expires_at={:?}",
                s.video_id,
                r.stage,
                r.elapsed.as_millis(),
                s.title,
                s.channel,
                s.duration_secs,
                s.video.len(),
                s.audio.len(),
                s.muxed.len(),
                s.expires_at
            );
            for o in s.quality_options(&caps) {
                println!(
                    "quality label=\"{}\" video_itag={} audio_itag={:?}",
                    o.label(" · file"),
                    o.video_itag,
                    o.audio_itag
                );
            }
            if let Some(d) = s.default_quality(&caps, 720) {
                println!("default label=\"{}\"", d.label(" · file"));
            }
            // Второй вызов должен прийти из кэша.
            let t = Instant::now();
            if let Ok(again) = ex.extract(video_id) {
                println!(
                    "extract_cache from_cache={} elapsed_ms={}",
                    again.from_cache,
                    t.elapsed().as_millis()
                );
            }
            0
        }
        Err(e) => {
            let rolled_back = if !custom_ytdlp && e.suggests_engine_update() {
                engine_layout().report_extraction(false)
            } else {
                false
            };
            println!(
                "extract ok=false kind={:?} l10n_key={} update_suggested={} rolled_back={} detail=\"{}\"",
                e.kind,
                e.l10n_key(),
                e.suggests_engine_update(),
                rolled_back,
                e.detail
            );
            if rolled_back {
                let active = engine_layout().active();
                println!(
                    "engine_rollback version={} source={:?} exe={}",
                    active.version,
                    active.source,
                    active.exe.display()
                );
            }
            1
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn summarize(items: &[Item]) -> String {
    let (mut v, mut p, mut c) = (0, 0, 0);
    for i in items {
        match i {
            Item::Video(_) => v += 1,
            Item::Playlist(_) => p += 1,
            Item::Channel(_) => c += 1,
        }
    }
    format!("videos={v} playlists={p} channels={c}")
}

fn run_probe_yt(query: &str, app_version: &str) -> i32 {
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("error={e}");
            return 1;
        }
    };
    let client = InnerTubeClient::new(http, Locale::default());
    let rt = runtime();
    let mut failed = 0;
    let mut check = |name: &str, ok: bool, info: String| {
        if !ok {
            failed += 1;
        }
        println!("probe_yt {name} ok={ok} {info}");
    };

    let t = Instant::now();
    let search = rt.block_on(client.search(query));
    let mut first_video = None;
    let mut first_channel = None;
    match &search {
        Ok(page) => {
            for i in &page.items {
                if let Item::Video(v) = i {
                    first_video.get_or_insert_with(|| v.clone());
                    if !v.channel.id.is_empty() {
                        first_channel.get_or_insert_with(|| v.channel.id.clone());
                    }
                }
            }
            check(
                "search",
                !page.items.is_empty(),
                format!(
                    "ms={} {} next={}",
                    t.elapsed().as_millis(),
                    summarize(&page.items),
                    page.continuation.is_some()
                ),
            );
            if let Some(tok) = &page.continuation {
                let t = Instant::now();
                let more =
                    rt.block_on(client.continuation_at(yt_core::ContinuationKind::Search, tok));
                check(
                    "search_more",
                    more.as_ref().map(|p| !p.items.is_empty()).unwrap_or(false),
                    format!(
                        "ms={} {}",
                        t.elapsed().as_millis(),
                        more.map(|p| summarize(&p.items))
                            .unwrap_or_else(|e| e.to_string())
                    ),
                );
            }
        }
        Err(e) => check("search", false, e.to_string()),
    }
    if let Some(v) = &first_video {
        println!(
            "probe_yt card id={} title=\"{}\" channel=\"{}\" channel_id={} duration=\"{}\" views=\"{}\" published=\"{}\" thumb={}",
            v.id, v.title, v.channel.name, v.channel.id, v.duration_text, v.views_text, v.published_text, v.thumbnail_url()
        );
    }

    let t = Instant::now();
    match rt.block_on(client.suggest(query)) {
        Ok(s) => check(
            "suggest",
            !s.is_empty(),
            format!(
                "ms={} count={} first=\"{}\"",
                t.elapsed().as_millis(),
                s.len(),
                s.first().cloned().unwrap_or_default()
            ),
        ),
        Err(e) => check("suggest", false, e.to_string()),
    }

    let video_id = first_video
        .as_ref()
        .map(|v| v.id.clone())
        .unwrap_or_else(|| "dQw4w9WgXcQ".into());
    let t = Instant::now();
    let mut playlist_id = None;
    match rt.block_on(client.video(&video_id)) {
        Ok(d) => {
            check(
                "video",
                !d.title.is_empty() && !d.channel.id.is_empty() && !d.related.items.is_empty(),
                format!(
                    "ms={} title=\"{}\" channel=\"{}\" subs=\"{}\" views=\"{}\" date=\"{}\" desc_chars={} related=({}) related_next={} comments_token={}",
                    t.elapsed().as_millis(), d.title, d.channel.name, d.subscribers_text, d.views_text, d.date_text,
                    d.description.chars().count(), summarize(&d.related.items), d.related.continuation.is_some(), d.comments_continuation.is_some()
                ),
            );
            if first_channel.is_none() {
                first_channel = Some(d.channel.id.clone());
            }
        }
        Err(e) => check("video", false, e.to_string()),
    }

    let channel_id = first_channel.unwrap_or_else(|| "UCHnyfMqiRRG1u-2MsSQLbXA".into());
    for tab in [ChannelTab::Videos, ChannelTab::Playlists] {
        let t = Instant::now();
        match rt.block_on(client.channel(&channel_id, tab)) {
            Ok(c) => {
                if tab == ChannelTab::Playlists {
                    playlist_id = c.items.items.iter().find_map(|i| match i {
                        Item::Playlist(p) => Some(p.id.clone()),
                        _ => None,
                    });
                }
                check(
                    &format!("channel_{tab:?}").to_lowercase(),
                    !c.header.channel.name.is_empty() && !c.items.items.is_empty(),
                    format!(
                        "ms={} name=\"{}\" handle=\"{}\" subs=\"{}\" videos=\"{}\" avatar={} items=({}) next={}",
                        t.elapsed().as_millis(), c.header.channel.name, c.header.handle, c.header.subscribers_text,
                        c.header.videos_count_text, c.header.channel.avatar_url.is_some(), summarize(&c.items.items), c.items.continuation.is_some()
                    ),
                );
            }
            Err(e) => check(
                &format!("channel_{tab:?}").to_lowercase(),
                false,
                e.to_string(),
            ),
        }
    }

    let pl = playlist_id.unwrap_or_else(|| "PLZHQObOWTQDPD3MizzM2xVFitgF8hE_ab".into());
    let t = Instant::now();
    match rt.block_on(client.playlist(&pl)) {
        Ok(p) => check(
            "playlist",
            !p.items.items.is_empty(),
            format!(
                "ms={} id={} title=\"{}\" count=\"{}\" items={} next={}",
                t.elapsed().as_millis(),
                pl,
                p.title,
                p.video_count_text,
                p.items.items.len(),
                p.items.continuation.is_some()
            ),
        ),
        Err(e) => check("playlist", false, e.to_string()),
    }

    let t = Instant::now();
    match rt.block_on(client.rss(&channel_id)) {
        Ok(f) => check(
            "rss",
            !f.entries.is_empty(),
            format!(
                "ms={} channel=\"{}\" entries={}",
                t.elapsed().as_millis(),
                f.channel_title,
                f.entries.len()
            ),
        ),
        Err(e) => check("rss", false, e.to_string()),
    }

    if let Some(mem) = platform::query_memory_stats() {
        println!(
            "memory working_set_mib={:.2} peak_mib={:.2}",
            mem.working_set_mib(),
            mem.peak_working_set_mib()
        );
    }
    println!("probe_yt done failed={failed}");
    if failed == 0 {
        0
    } else {
        1
    }
}

/// Сохраняет сырые ответы InnerTube (для фикстур в `crates/yt-core/tests/fixtures/innertube/`).
fn run_dump(dir: &Path, app_version: &str) -> i32 {
    use serde_json::json;
    let _ = std::fs::create_dir_all(dir);
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("error={e}");
            return 1;
        }
    };
    let client = InnerTubeClient::new(http, Locale::default());
    let rt = runtime();
    let requests = [
        ("search", "search", json!({"query": "кот"})),
        ("next", "next", json!({"videoId": "dQw4w9WgXcQ"})),
        (
            "channel_videos",
            "browse",
            json!({"browseId": "UCHnyfMqiRRG1u-2MsSQLbXA", "params": "EgZ2aWRlb3PyBgQKAjoA"}),
        ),
        (
            "channel_playlists",
            "browse",
            json!({"browseId": "UCHnyfMqiRRG1u-2MsSQLbXA", "params": "EglwbGF5bGlzdHPyBgQKAkIA"}),
        ),
        (
            "playlist",
            "browse",
            json!({"browseId": "VLPLZHQObOWTQDPD3MizzM2xVFitgF8hE_ab"}),
        ),
    ];
    let mut failed = 0;
    for (name, endpoint, payload) in requests {
        match rt.block_on(client.post(endpoint, payload)) {
            Ok(v) => {
                let path = dir.join(format!("{name}.json"));
                let ok = std::fs::write(&path, serde_json::to_vec(&v).unwrap_or_default()).is_ok();
                println!("dump {name} ok={ok} path={}", path.display());
            }
            Err(e) => {
                failed += 1;
                println!("dump {name} ok=false err={e}");
            }
        }
    }
    if failed == 0 {
        0
    } else {
        1
    }
}

fn run_update_engine(force: bool, app_version: &str) -> i32 {
    let layout = engine_layout();
    let before = layout.active();
    println!(
        "engine_before version={} source={:?} exe={}",
        before.version,
        before.source,
        before.exe.display()
    );
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("error={e}");
            return 1;
        }
    };
    let work = local_data_dir().join("tmp");
    let t = Instant::now();
    let res = runtime().block_on(layout.check_and_update(&http, force, move |exe| {
        updater::self_test_version(exe, &work, std::time::Duration::from_secs(90))
    }));
    match res {
        Ok(outcome) => {
            let after = layout.active();
            println!(
                "update ok=true outcome={outcome:?} ms={} version={} source={:?}",
                t.elapsed().as_millis(),
                after.version,
                after.source
            );
            0
        }
        Err(e) => {
            println!("update ok=false ms={} err={e}", t.elapsed().as_millis());
            1
        }
    }
}
