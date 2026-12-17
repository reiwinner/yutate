//! Консольные режимы для проверок агентами (без окна):
//! - `--extract <id>` — видеодвижок: двухступенчатое извлечение, выбранные потоки, время (1.A1);
//! - `--probe-yt [запрос]` — новый клиент InnerTube: поиск → видео → канал → плейлист → RSS (1.B2);
//! - `--dump-innertube <папка>` — сохранить сырые ответы InnerTube как фикстуры для тестов;
//! - `--update-engine [--force]` — проверить и поставить свежий yt-dlp nightly (самотест, откат);
//! - `--rollback-engine` — откатить yt-dlp на предыдущую версию;
//! - `--login` — вход в Google по коду (device flow), токены под DPAPI (0.7);
//! - `--account-test [id видео]` — подписки, свои плейлисты, оценка видео через Data API;
//! - `--logout` — выйти и отозвать токены;
//! - `--extras-test [id видео]` — SponsorBlock, DeArrow, Return YouTube Dislike для одного видео;
//! - `--app-update [--prerelease] [--apply]` — проверить релизы GitHub, скачать и подготовить
//!   обновление клиента; с `--apply` — заменить файлы (без перезапуска);
//! - `--import-cookies <cookies.txt>` — вход через cookies (под DPAPI);
//! - `--cookies-test` — главная, «Смотреть позже» и история YouTube от имени аккаунта;
//! - `--forget-cookies` — забыть cookies;
//! - `--import-subscriptions <subscriptions.csv | .opml>` — подписки без входа (Google Takeout / OPML);
//! - `--about-test [id канала]` — раздел «О канале»;
//! - `--account-actions-test` — действия аккаунта туда и обратно: лайк → снять, «Смотреть позже» →
//!   убрать, подписка → отписка (cookies, иначе вход через Google; аккаунт остаётся как был);
//! - `--captions-test [id видео]` — субтитры и главы: дорожки, загрузка оригинала и русской, первые реплики;
//! - `--comments-test [id видео]` — комментарии: первая страница, сортировка «новые», ответы, подгрузка.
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
    } else if pos("--login").is_some() {
        "login"
    } else if pos("--account-test").is_some() {
        "account-test"
    } else if pos("--logout").is_some() {
        "logout"
    } else if pos("--extras-test").is_some() {
        "extras-test"
    } else if pos("--app-update").is_some() {
        "app-update"
    } else if pos("--import-cookies").is_some() {
        "import-cookies"
    } else if pos("--cookies-test").is_some() {
        "cookies-test"
    } else if pos("--forget-cookies").is_some() {
        "forget-cookies"
    } else if pos("--import-subscriptions").is_some() {
        "import-subscriptions"
    } else if pos("--comments-test").is_some() {
        "comments-test"
    } else if pos("--captions-test").is_some() {
        "captions-test"
    } else if pos("--about-test").is_some() {
        "about-test"
    } else if pos("--account-actions-test").is_some() {
        "account-actions-test"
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
        "login" => run_login(app_version),
        "account-test" => run_account_test(
            value("--account-test").filter(|v| !v.starts_with("--")),
            app_version,
        ),
        "logout" => run_logout(app_version),
        "import-cookies" => run_import_cookies(value("--import-cookies")),
        "import-subscriptions" => run_import_subscriptions(value("--import-subscriptions")),
        "account-actions-test" => run_account_actions_test(app_version),
        "about-test" => run_about_test(
            value("--about-test").filter(|v| !v.starts_with("--")),
            app_version,
        ),
        "captions-test" => run_captions_test(
            value("--captions-test").filter(|v| !v.starts_with("--")),
            app_version,
        ),
        "comments-test" => run_comments_test(
            value("--comments-test").filter(|v| !v.starts_with("--")),
            app_version,
        ),
        "cookies-test" => run_cookies_test(app_version),
        "forget-cookies" => match crate::account::forget_cookies() {
            Ok(()) => {
                println!("cookies forgotten=true");
                0
            }
            Err(e) => {
                println!("cookies forgotten=false err={e}");
                1
            }
        },
        "app-update" => run_app_update(
            pos("--prerelease").is_some(),
            pos("--apply").is_some(),
            value("--zip").filter(|v| !v.starts_with("--")),
            value("--version").filter(|v| !v.starts_with("--")),
            value("--sha256").filter(|v| !v.starts_with("--")),
            value("--notes").filter(|v| !v.starts_with("--")),
            app_version,
        ),
        "extras-test" => run_extras_test(
            value("--extras-test").filter(|v| !v.starts_with("--")),
            app_version,
        ),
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

/// Данные программы: `data` рядом с exe (переносной режим, D-026).
pub fn local_data_dir() -> PathBuf {
    platform::paths::data_dir()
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
    ExtractorConfig::with_paths(
        ytdlp
            .map(PathBuf::from)
            .unwrap_or_else(|| engine_layout().active().exe),
        qjs.map(PathBuf::from)
            .unwrap_or_else(|| tools.join("qjs.exe")),
        platform::paths::tmp_dir(),
        platform::paths::temp_root().join("yt-dlp-cache"),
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
                    // Пропускаем плейлисты с одними Shorts (их намеренно не показываем в Фазе 1),
                    // иначе берём первый доступный плейлист.
                    playlist_id = c
                        .items
                        .items
                        .iter()
                        .find_map(|i| match i {
                            Item::Playlist(p) if !p.title.eq_ignore_ascii_case("shorts") => {
                                Some(p.id.clone())
                            }
                            _ => None,
                        })
                        .or_else(|| {
                            c.items.items.iter().find_map(|i| match i {
                                Item::Playlist(p) => Some(p.id.clone()),
                                _ => None,
                            })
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
    let work = platform::paths::tmp_dir();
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

fn account_or_exit() -> Result<std::sync::Arc<yt_core::auth::AuthSession>, i32> {
    match crate::account::session() {
        Some(s) => Ok(s),
        None => {
            println!("account ok=false err=not_configured");
            println!(
                "Положите oauth.json (клиент «TVs and Limited Input devices») рядом с yutate.exe."
            );
            for p in crate::account::credential_candidates() {
                println!("  искал: {}", p.display());
            }
            Err(2)
        }
    }
}

fn run_login(app_version: &str) -> i32 {
    use yt_core::auth::{poll_token, start_device_flow, PollOutcome, SCOPE_YOUTUBE};
    let session = match account_or_exit() {
        Ok(s) => s,
        Err(c) => return c,
    };
    if let Some((_, src)) = crate::account::load_client_credentials() {
        println!("account client_source={src}");
    }
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("account ok=false err={e}");
            return 1;
        }
    };
    let rt = runtime();
    let code = match rt.block_on(start_device_flow(
        &http,
        session.credentials(),
        SCOPE_YOUTUBE,
    )) {
        Ok(c) => c,
        Err(e) => {
            println!("login ok=false stage=device_code err={e}");
            return 1;
        }
    };
    println!();
    println!(
        "  Откройте {} и введите код: {}",
        code.verification_url, code.user_code
    );
    println!("  (или ссылка для QR: {})", code.qr_url());
    println!("  Код действует {} мин.", code.expires_in_secs / 60);
    println!();
    let started = Instant::now();
    let mut interval = code.interval_secs;
    loop {
        if started.elapsed().as_secs() > code.expires_in_secs {
            println!("login ok=false err=code_expired");
            return 1;
        }
        std::thread::sleep(std::time::Duration::from_secs(interval));
        match rt.block_on(poll_token(&http, session.credentials(), &code, interval)) {
            Ok(PollOutcome::Pending) => {}
            Ok(PollOutcome::SlowDown(n)) => interval = n,
            Ok(PollOutcome::Granted(tokens)) => {
                let scope_ok = tokens.has_scope(SCOPE_YOUTUBE);
                return match session.sign_in(tokens) {
                    Ok(()) => {
                        println!(
                            "login ok=true scope_youtube={scope_ok} waited_s={} store={}",
                            started.elapsed().as_secs(),
                            crate::account::DpapiFileStore::default_path().display()
                        );
                        0
                    }
                    Err(e) => {
                        println!("login ok=false stage=store err={e}");
                        1
                    }
                };
            }
            Err(e) => {
                println!("login ok=false stage=poll err={e}");
                return 1;
            }
        }
    }
}

fn run_account_test(video_id: Option<String>, app_version: &str) -> i32 {
    use yt_core::dataapi::DataApi;
    let session = match account_or_exit() {
        Ok(s) => s,
        Err(c) => return c,
    };
    if !session.is_signed_in() {
        println!("account ok=false err=not_signed_in (сначала yutate --login)");
        return 1;
    }
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("account ok=false err={e}");
            return 1;
        }
    };
    let rt = runtime();
    let api = DataApi {
        http: &http,
        session: &session,
    };
    let mut failed = 0;
    let t = Instant::now();
    match rt.block_on(api.subscriptions(None)) {
        Ok(p) => {
            let names: Vec<_> = p
                .items
                .iter()
                .take(5)
                .map(|c| c.channel.name.as_str())
                .collect();
            println!(
                "account subscriptions ok=true first_page={} more={} ms={} sample={names:?}",
                p.items.len(),
                p.continuation.is_some(),
                t.elapsed().as_millis()
            );
        }
        Err(e) => {
            failed += 1;
            println!("account subscriptions ok=false err={e}");
        }
    }
    let t = Instant::now();
    match rt.block_on(api.my_playlists(None)) {
        Ok(p) => println!(
            "account playlists ok=true count={} ms={}",
            p.items.len(),
            t.elapsed().as_millis()
        ),
        Err(e) => {
            failed += 1;
            println!("account playlists ok=false err={e}");
        }
    }
    let vid = video_id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());
    match rt.block_on(api.rating(&vid)) {
        Ok(r) => println!("account rating ok=true video={vid} rating={}", r.as_str()),
        Err(e) => {
            failed += 1;
            println!("account rating ok=false err={e}");
        }
    }
    println!(
        "account quota_typical_day={} units (limit 10000/day per project)",
        yt_core::dataapi::typical_day_quota()
    );
    i32::from(failed > 0)
}

fn run_logout(app_version: &str) -> i32 {
    let session = match account_or_exit() {
        Ok(s) => s,
        Err(c) => return c,
    };
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("logout ok=false err={e}");
            return 1;
        }
    };
    match runtime().block_on(session.sign_out(&http)) {
        Ok(()) => {
            println!("logout ok=true");
            0
        }
        Err(e) => {
            println!("logout ok=false err={e}");
            1
        }
    }
}

fn run_extras_test(video_id: Option<String>, app_version: &str) -> i32 {
    use yt_core::extras::{dearrow, ryd, sponsorblock};
    // Любое видео; для проверки отрезков лучше передать ролик с интеграцией.
    let id = video_id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("extras ok=false err={e}");
            return 1;
        }
    };
    let rt = runtime();
    let mut failed = 0;
    let settings = sponsorblock::SponsorSettings::default();
    let t = Instant::now();
    match rt.block_on(sponsorblock::fetch_segments(&http, &id, &settings)) {
        Ok(segs) => {
            println!(
                "extras sponsorblock ok=true video={id} segments={} ms={}",
                segs.len(),
                t.elapsed().as_millis()
            );
            for s in segs.iter().take(8) {
                println!(
                    "  {:>8.1}–{:<8.1} {:?} {:?}",
                    s.start, s.end, s.category, s.action
                );
            }
        }
        Err(e) => {
            failed += 1;
            println!("extras sponsorblock ok=false err={e}");
        }
    }
    let t = Instant::now();
    match rt.block_on(dearrow::fetch_branding(&http, &id)) {
        Ok(b) => {
            println!(
                "extras dearrow ok=true title={:?} thumb_time={:?} ms={}",
                b.title,
                b.thumbnail_time,
                t.elapsed().as_millis()
            );
            if let Some(ts) = b.thumbnail_time {
                probe_dearrow_thumb(&rt, &http, &id, ts);
            }
        }
        Err(e) => {
            failed += 1;
            println!("extras dearrow ok=false err={e}");
        }
    }
    let t = Instant::now();
    match rt.block_on(ryd::fetch_votes(&http, &id)) {
        Ok(v) => println!(
            "extras ryd ok=true votes={v:?} ms={}",
            t.elapsed().as_millis()
        ),
        Err(e) => {
            failed += 1;
            println!("extras ryd ok=false err={e}");
        }
    }
    i32::from(failed > 0)
}

fn version_from_zip_path(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("Yutate-")?;
    let ver = rest.strip_suffix("-win-x86.zip")?;
    updater::app_update::version_from_tag(ver)
}

fn run_app_update(
    prerelease: bool,
    apply: bool,
    local_zip: Option<String>,
    version_override: Option<String>,
    sha256_arg: Option<String>,
    notes: Option<String>,
    app_version: &str,
) -> i32 {
    use updater::app_update::{check_latest, Channel};
    let Some(up) = crate::app_update::updater() else {
        println!("app_update ok=false err=no_exe_dir");
        return 1;
    };
    println!(
        "app_update current={app_version} install_dir={} writable={}",
        up.install_dir.display(),
        up.install_dir_writable()
    );

    if let Some(zip_path) = local_zip {
        let zip_p = Path::new(&zip_path);
        let bytes = match std::fs::read(zip_p) {
            Ok(b) => b,
            Err(e) => {
                println!("app_update ok=false stage=read_zip err={e}");
                return 1;
            }
        };
        let version = version_override
            .or_else(|| version_from_zip_path(zip_p))
            .unwrap_or_else(|| app_version.to_string());
        let expected_sha = if let Some(arg) = sha256_arg {
            let p = Path::new(&arg);
            if p.is_file() {
                let text = match std::fs::read_to_string(p) {
                    Ok(t) => t,
                    Err(e) => {
                        println!("app_update ok=false stage=read_sums err={e}");
                        return 1;
                    }
                };
                let fname = zip_p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                match updater::expected_sha256(&text, fname) {
                    Some(h) => h,
                    None => {
                        println!("app_update ok=false stage=sums err=missing entry for {fname}");
                        return 1;
                    }
                }
            } else {
                arg
            }
        } else {
            updater::sha256_hex(&bytes)
        };
        if let Err(e) = std::fs::create_dir_all(&up.work_dir) {
            println!("app_update ok=false stage=work_dir err={e}");
            return 1;
        }
        let t = Instant::now();
        let staged = match up.stage_bytes(&version, &bytes, &expected_sha) {
            Ok(s) => s,
            Err(e) => {
                println!("app_update ok=false stage=stage_bytes err={e}");
                return 1;
            }
        };
        if let Some(n) = notes.as_deref() {
            crate::app_update::save_staged_notes(&up, n);
        }
        println!(
            "app_update source=local staged={} dir={} ms={}",
            staged.version,
            staged.dir.display(),
            t.elapsed().as_millis()
        );
        if !apply {
            println!("app_update ok=true applied=false (добавьте --apply, чтобы заменить файлы)");
            return 0;
        }
        return match up.apply(&staged) {
            Ok(exe) => {
                println!(
                    "app_update ok=true applied=true exe={} (старые файлы — *.old, удалятся при запуске новой версии)",
                    exe.display()
                );
                0
            }
            Err(e) => {
                println!("app_update ok=false stage=apply err={e} (файлы возвращены)");
                1
            }
        };
    }

    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("app_update ok=false err={e}");
            return 1;
        }
    };
    let channel = if prerelease {
        Channel::PreRelease
    } else {
        Channel::Stable
    };
    let rt = runtime();
    let t = Instant::now();
    let rel = match rt.block_on(check_latest(&http, app_version, channel)) {
        Ok(Some(r)) => r,
        Ok(None) => {
            println!(
                "app_update ok=true up_to_date=true channel={channel:?} ms={}",
                t.elapsed().as_millis()
            );
            return 0;
        }
        Err(e) => {
            println!("app_update ok=false stage=check err={e}");
            return 1;
        }
    };
    println!(
        "app_update found={} prerelease={} zip={} ms={}",
        rel.version,
        rel.prerelease,
        rel.zip_name,
        t.elapsed().as_millis()
    );
    let t = Instant::now();
    let staged = match rt.block_on(up.download_and_stage(&http, &rel)) {
        Ok(s) => s,
        Err(e) => {
            println!("app_update ok=false stage=download err={e}");
            return 1;
        }
    };
    println!(
        "app_update staged={} dir={} ms={}",
        staged.version,
        staged.dir.display(),
        t.elapsed().as_millis()
    );
    if !apply {
        println!("app_update ok=true applied=false (добавьте --apply, чтобы заменить файлы)");
        return 0;
    }
    match up.apply(&staged) {
        Ok(exe) => {
            println!(
                "app_update ok=true applied=true exe={} (старые файлы — *.old, удалятся при запуске новой версии)",
                exe.display()
            );
            0
        }
        Err(e) => {
            println!("app_update ok=false stage=apply err={e} (файлы возвращены)");
            1
        }
    }
}

fn run_import_cookies(path: Option<String>) -> i32 {
    let Some(path) = path.filter(|p| !p.starts_with("--")) else {
        println!("cookies ok=false err=usage (yutate --import-cookies <путь к cookies.txt>)");
        return 2;
    };
    let text = match std::fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            println!("cookies ok=false err=read: {e}");
            return 1;
        }
    };
    match crate::account::import_cookies(&text) {
        Ok(jar) => {
            println!(
                "cookies ok=true count={} login_expires={:?} store={}",
                jar.cookies.len(),
                jar.login_expires(),
                local_data_dir().join("cookies.bin").display()
            );
            println!("  Файл {path} больше не нужен — удалите его: в нём сеанс браузера открытым текстом.");
            0
        }
        Err(key) => {
            println!("cookies ok=false err={key}");
            1
        }
    }
}

fn run_cookies_test(app_version: &str) -> i32 {
    use yt_core::{InnerTubeClient, Item, Locale};
    let Some(jar) = crate::account::cookie_jar() else {
        println!("cookies ok=false err=not_imported (сначала yutate --import-cookies <файл>)");
        return 1;
    };
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("cookies ok=false err={e}");
            return 1;
        }
    };
    let client = InnerTubeClient::new(http, Locale::default()).with_cookies(jar);
    let rt = runtime();
    let mut failed = 0;
    let count_videos =
        |items: &[Item]| items.iter().filter(|i| matches!(i, Item::Video(_))).count();
    for (name, id) in [
        ("home", "FEwhat_to_watch"),
        ("subscriptions", "FEsubscriptions"),
        ("history", "FEhistory"),
    ] {
        let t = Instant::now();
        match rt.block_on(client.account_feed(id)) {
            Ok(p) => {
                let sample: Vec<_> = p
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        Item::Video(v) => Some(v.title.chars().take(40).collect::<String>()),
                        _ => None,
                    })
                    .take(3)
                    .collect();
                println!(
                    "cookies {name} ok=true videos={} more={} ms={} sample={sample:?}",
                    count_videos(&p.items),
                    p.continuation.is_some(),
                    t.elapsed().as_millis()
                );
            }
            Err(e) => {
                failed += 1;
                println!("cookies {name} ok=false err={e}");
            }
        }
    }
    let t = Instant::now();
    match rt.block_on(client.watch_later()) {
        Ok(p) => println!(
            "cookies watch_later ok=true videos={} ms={}",
            p.items.items.len(),
            t.elapsed().as_millis()
        ),
        Err(e) => {
            failed += 1;
            println!("cookies watch_later ok=false err={e}");
        }
    }
    i32::from(failed > 0)
}

fn probe_dearrow_thumb(
    rt: &tokio::runtime::Runtime,
    http: &reqwest::Client,
    video_id: &str,
    ts: f64,
) {
    let url = yt_core::extras::dearrow::thumbnail_url(video_id, ts);
    let fetched = rt.block_on(async {
        let resp = http
            .get(&url)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("unknown")
            .to_string();
        let bytes = yt_core::net::read_capped(resp, 2 * 1024 * 1024).await?;
        Ok::<_, String>((status, ct, bytes))
    });
    match fetched {
        Ok((status, ct, bytes)) => {
            let magic = if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                "WEBP"
            } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
                "JPEG"
            } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                "PNG"
            } else {
                "OTHER"
            };
            let wic_res = std::thread::spawn(move || {
                let dec = metro_ui::WicDecoder::new_on_worker_thread()?;
                dec.decode_scaled_pbgra(&bytes, 160, 90)
                    .map(|b| (b.width, b.height))
            })
            .join()
            .unwrap_or_else(|_| Err("wic worker panicked".into()));
            match wic_res {
                Ok((w, h)) => println!(
                    "extras dearrow_thumb status={status} ct={ct} magic={magic} wic_decode=ok ({w}x{h})"
                ),
                Err(e) => println!(
                    "extras dearrow_thumb status={status} ct={ct} magic={magic} wic_decode=err detail=\"{e}\""
                ),
            }
        }
        Err(e) => println!("extras dearrow_thumb fetch_err=\"{e}\""),
    }
}
fn run_import_subscriptions(path: Option<String>) -> i32 {
    let Some(path) = path.filter(|p| !p.starts_with("--")) else {
        println!("subs ok=false err=usage (yutate --import-subscriptions <subscriptions.csv | файл.opml>)");
        return 2;
    };
    let text = match std::fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            println!("subs ok=false err=read: {e}");
            return 1;
        }
    };
    let found = yt_core::local_subs::parse_import(&text);
    let mut subs = crate::services::local_subs();
    let added = subs.import(found.clone(), yt_core::auth::now_unix());
    match subs.save() {
        Ok(()) => {
            println!(
                "subs ok=true found={} added={added} total={} file={}",
                found.len(),
                subs.len(),
                subs.path().display()
            );
            i32::from(found.is_empty())
        }
        Err(e) => {
            println!("subs ok=false err=save: {e}");
            1
        }
    }
}
fn run_account_actions_test(app_version: &str) -> i32 {
    use yt_core::dataapi::{DataApi, Rating};
    const VIDEO: &str = "dQw4w9WgXcQ";
    const CHANNEL: &str = "UCuAXFkgsw1L7xaCfnd5JJOw";
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("account_actions ok=false err={e}");
            return 1;
        }
    };
    let rt = runtime();
    let mut failed = 0;
    let mut step = |name: &str, res: Result<(), String>| match res {
        Ok(()) => println!("account_step {name} ok=true"),
        Err(e) => {
            failed += 1;
            println!("account_step {name} ok=false err={e}");
        }
    };
    if let Some(jar) = crate::account::cookie_jar() {
        println!("account_actions mode=cookies video={VIDEO} channel={CHANNEL}");
        let c = InnerTubeClient::new(http, Locale::default()).with_cookies(jar);
        let s = |r: yt_core::YtResult<()>| r.map_err(|e| e.to_string());
        step("like", s(rt.block_on(c.set_like(VIDEO, Rating::Like))));
        step(
            "like_remove",
            s(rt.block_on(c.set_like(VIDEO, Rating::None))),
        );
        step(
            "watch_later_add",
            s(rt.block_on(c.edit_playlist("WL", VIDEO, true))),
        );
        step(
            "watch_later_remove",
            s(rt.block_on(c.edit_playlist("WL", VIDEO, false))),
        );
        step("subscribe", s(rt.block_on(c.set_subscribed(CHANNEL, true))));
        step(
            "unsubscribe",
            s(rt.block_on(c.set_subscribed(CHANNEL, false))),
        );
    } else if let Some(session) = crate::account::session().filter(|s| s.is_signed_in()) {
        println!("account_actions mode=google video={VIDEO} channel={CHANNEL}");
        let api = DataApi {
            http: &http,
            session: &session,
        };
        let s = |r: Result<(), yt_core::auth::AuthError>| r.map_err(|e| e.to_string());
        let before = rt.block_on(api.rating(VIDEO));
        println!("account_rating_before {before:?}");
        step("like", s(rt.block_on(api.rate(VIDEO, Rating::Like))));
        step(
            "like_restore",
            s(rt.block_on(api.rate(VIDEO, before.unwrap_or(Rating::None)))),
        );
        match rt.block_on(api.find_subscription(CHANNEL)) {
            Ok(Some(_)) => println!("account_step subscribe skipped=already_subscribed"),
            Ok(None) => {
                let sub = rt.block_on(api.subscribe(CHANNEL));
                match sub {
                    Ok(id) => {
                        step("subscribe", Ok(()));
                        step("unsubscribe", s(rt.block_on(api.unsubscribe(&id))));
                    }
                    Err(e) => step("subscribe", Err(e.to_string())),
                }
            }
            Err(e) => step("find_subscription", Err(e.to_string())),
        }
    } else {
        println!(
            "account_actions ok=false err=not_signed_in (yutate --import-cookies <файл> или вход через Google)"
        );
        return 1;
    }
    println!("account_actions ok={}", failed == 0);
    if failed == 0 {
        0
    } else {
        1
    }
}

fn run_about_test(channel_id: Option<String>, app_version: &str) -> i32 {
    let id = channel_id.unwrap_or_else(|| "UCHnyfMqiRRG1u-2MsSQLbXA".to_string());
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("about ok=false err={e}");
            return 1;
        }
    };
    let c = InnerTubeClient::new(http, Locale::default());
    let t = Instant::now();
    match runtime().block_on(c.channel_about(&id)) {
        Ok(a) => {
            println!(
                "about ok=true id={id} ms={} desc_chars={} country={:?} joined={:?} subs={:?} views={:?} videos={:?} url={:?} links={}",
                t.elapsed().as_millis(),
                a.description.chars().count(),
                a.country,
                a.joined_text,
                a.subscribers_text,
                a.views_text,
                a.videos_text,
                a.canonical_url,
                a.links.len()
            );
            for l in a.links.iter().take(5) {
                println!(
                    "about_link title={:?} display={:?} url={:?}",
                    l.title, l.display, l.url
                );
            }
            0
        }
        Err(e) => {
            println!("about ok=false id={id} err={e}");
            1
        }
    }
}

fn run_captions_test(video_id: Option<String>, app_version: &str) -> i32 {
    use yt_core::captions::{self, CaptionKind};
    let id = video_id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());
    let ex = Extractor::new(default_extractor_config(None, None), CodecCaps::default());
    let streams = match ex.extract(&id) {
        Ok(r) => r.streams,
        Err(e) => {
            println!("captions ok=false stage=extract kind={:?}", e.kind);
            return 1;
        }
    };
    println!(
        "captions tracks={} chapters={} video={id}",
        streams.captions.len(),
        streams.chapters.len()
    );
    for t in &streams.captions {
        println!(
            "caption_track lang={} kind={:?} ext={} name={:?}",
            t.lang, t.kind, t.ext, t.name
        );
    }
    for c in streams.chapters.iter().take(5) {
        println!(
            "chapter start={:.0} end={:.0} title={:?}",
            c.start, c.end, c.title
        );
    }
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("captions ok=false err={e}");
            return 1;
        }
    };
    let rt = runtime();
    let ui = captions::tracks_for_ui(&streams.captions, "ru");
    // По одной дорожке каждого вида: ручная, автоматическая, автоперевод (видно, что именно ограничивает YouTube).
    let picks = [
        ui.iter().find(|t| t.kind == CaptionKind::Manual).copied(),
        ui.iter().find(|t| t.kind == CaptionKind::Auto).copied(),
        captions::preferred_track(&ui, "ru").filter(|t| t.kind == CaptionKind::AutoTranslated),
    ];
    let mut failed = 0;
    for t in picks.into_iter().flatten() {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let t0 = Instant::now();
        match rt.block_on(captions::fetch_cues(&http, t)) {
            Ok(cues) => {
                println!(
                    "captions fetch ok=true lang={} kind={:?} cues={} ms={}",
                    t.lang,
                    t.kind,
                    cues.len(),
                    t0.elapsed().as_millis()
                );
                for c in cues.iter().take(3) {
                    println!("cue {}..{} {:?}", c.start_ms, c.end_ms, c.text);
                }
                if let Some(mid) = cues.get(cues.len() / 2) {
                    println!(
                        "active_at_{} {:?}",
                        mid.start_ms,
                        captions::active_text(&cues, mid.start_ms + 1)
                    );
                }
            }
            Err(e) => {
                failed += 1;
                println!(
                    "captions fetch ok=false lang={} kind={:?} err={e}",
                    t.lang, t.kind
                );
            }
        }
    }
    if failed == 0 {
        0
    } else {
        1
    }
}

fn run_comments_test(video_id: Option<String>, app_version: &str) -> i32 {
    use yt_core::{InnerTubeClient, Locale};
    let id = video_id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());
    let http = match yt_core::net::build_http_client(app_version) {
        Ok(h) => h,
        Err(e) => {
            println!("comments ok=false err={e}");
            return 1;
        }
    };
    let c = InnerTubeClient::new(http, Locale::default());
    let rt = runtime();
    let t = Instant::now();
    let first = match rt.block_on(c.comments(&id)) {
        Ok(p) => p,
        Err(e) => {
            println!("comments ok=false stage=first err={e}");
            return 1;
        }
    };
    println!(
        "comments first ok=true video={id} disabled={} count={:?} sorts={:?} threads={} more={} ms={}",
        first.disabled,
        first.count_text,
        first.sort_options.iter().map(|o| o.title.as_str()).collect::<Vec<_>>(),
        first.comments.len(),
        first.continuation.is_some(),
        t.elapsed().as_millis()
    );
    for cm in first.comments.iter().take(3) {
        println!(
            "  {} | likes={:?} replies={:?} pinned={} creator={} | {}",
            cm.author,
            cm.like_count_text,
            cm.reply_count_text,
            cm.is_pinned,
            cm.is_creator,
            cm.text
                .chars()
                .take(60)
                .collect::<String>()
                .replace('\n', " ")
        );
    }
    let mut failed = i32::from(first.comments.is_empty() && !first.disabled);
    if let Some(newest) = first.sort_options.iter().find(|o| !o.selected) {
        match rt.block_on(c.comments_more(&newest.token)) {
            Ok(p) => println!(
                "comments sort={:?} ok=true threads={}",
                newest.title,
                p.comments.len()
            ),
            Err(e) => {
                failed = 1;
                println!("comments sort ok=false err={e}");
            }
        }
    }
    if let Some(tok) = first.comments.iter().find_map(|c| c.replies_token.clone()) {
        match rt.block_on(c.comments_more(&tok)) {
            Ok(p) => println!(
                "comments replies ok=true replies={} all_reply={}",
                p.comments.len(),
                p.comments.iter().all(|c| c.is_reply)
            ),
            Err(e) => {
                failed = 1;
                println!("comments replies ok=false err={e}");
            }
        }
    }
    if let Some(tok) = &first.continuation {
        match rt.block_on(c.comments_more(tok)) {
            Ok(p) => println!("comments more ok=true threads={}", p.comments.len()),
            Err(e) => {
                failed = 1;
                println!("comments more ok=false err={e}");
            }
        }
    }
    failed
}
