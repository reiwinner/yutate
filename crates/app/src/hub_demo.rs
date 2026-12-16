//! Демо-хаб для Задачи 0.8: 3 секции × 20 плиток с настоящими JPEG-миниатюрами YouTube
//! (`https://i.ytimg.com/vi/<id>/mqdefault.jpg`), фоновой загрузкой (`tokio` 2 потока,
//! `reqwest` + `rustls`/`ring` + `webpki-roots`) и фоновым декодированием через WIC.
//!
//! Без `unsafe`: вся работа с WIC/Win32 изолирована в `metro-ui` и `platform`.

use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use metro_ui::{
    HubDecodedTile, HubSectionSpec, HubTileSpec, UiWakeHandle, WicDecoder, TILE_THUMB_HEIGHT,
    TILE_THUMB_WIDTH,
};
use rustls::{ClientConfig, RootCertStore};

use crate::l10n::Strings;

const NET_WORKER_THREADS: usize = 2;
const DOWNLOAD_CONCURRENCY: usize = 6;
const WIC_DECODE_THREADS: usize = 2;
const RAW_JPEG_QUEUE_CAP: usize = 16;
const DECODED_TILE_QUEUE_CAP: usize = 12;
const MAX_THUMB_BYTES: usize = 512 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const POOL_MAX_IDLE_PER_HOST: usize = 6;
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

struct DemoVideo {
    id: &'static str,
    channel: &'static str,
    views: u64,
    duration: &'static str,
    title: &'static str,
}

/// 60 реальных публичных видео YouTube (4 канала × 15 видео из свежих Atom RSS-фидов).
/// Разбиваются на 3 секции по 20 плиток с перемешиванием каналов для визуального разнообразия.
const DEMO_VIDEOS: [DemoVideo; 60] = [
    DemoVideo {
        id: "QazQbr7aFWo",
        channel: "Veritasium",
        views: 212_910,
        duration: "24:18",
        title: "Why does everything important run on Linux?",
    },
    DemoVideo {
        id: "FRxrnyYaNuc",
        channel: "3Blue1Brown",
        views: 350_476,
        duration: "12:04",
        title: "16 ants on a circle",
    },
    DemoVideo {
        id: "h_eoe--f5Jk",
        channel: "Kurzgesagt",
        views: 2_336_104,
        duration: "11:42",
        title: "The Most Terrifying Virus on Earth",
    },
    DemoVideo {
        id: "UEAH--23bSs",
        channel: "Google for Developers",
        views: 340,
        duration: "04:15",
        title: "Multimodal snap decisions with Gemini Decision 2",
    },
    DemoVideo {
        id: "2i-S2N7cENw",
        channel: "Veritasium",
        views: 501_656,
        duration: "16:30",
        title: "What produces most of the oxygen on Earth?",
    },
    DemoVideo {
        id: "PjoqI7yKpec",
        channel: "3Blue1Brown",
        views: 62_890,
        duration: "18:22",
        title: "Unfathomable intricacy arising from simple expressions",
    },
    DemoVideo {
        id: "_ak28Nr7JAU",
        channel: "Kurzgesagt",
        views: 1_293_801,
        duration: "10:55",
        title: "Could You Have Two Hearts?",
    },
    DemoVideo {
        id: "-TdPrW_yVek",
        channel: "Google for Developers",
        views: 2_142,
        duration: "06:10",
        title: "Turning everyday sounds into music with Gemini 4",
    },
    DemoVideo {
        id: "A_5xGnBny0k",
        channel: "Veritasium",
        views: 9_345_320,
        duration: "32:44",
        title: "Stealth is so much weirder than I thought...",
    },
    DemoVideo {
        id: "tJM1wvycAXg",
        channel: "3Blue1Brown",
        views: 106_054,
        duration: "09:12",
        title: "The music of 3Blue1Brown",
    },
    DemoVideo {
        id: "Lz9FwIaCNIE",
        channel: "Kurzgesagt",
        views: 279_413,
        duration: "12:19",
        title: "There Is a Secret World Beneath Your Feet!",
    },
    DemoVideo {
        id: "E02Hngge0zI",
        channel: "Google for Developers",
        views: 21_935,
        duration: "07:45",
        title: "Make fast multimodal decisions with the Gemini Decisions API",
    },
    DemoVideo {
        id: "Cg6ROOBmBOk",
        channel: "Veritasium",
        views: 441_234,
        duration: "21:05",
        title: "This gemstone contains one of Earth's most dangerous minerals",
    },
    DemoVideo {
        id: "jDa0PE8k-5o",
        channel: "3Blue1Brown",
        views: 287_897,
        duration: "14:50",
        title: "The three fruits puzzle",
    },
    DemoVideo {
        id: "_Jm620Z6wyo",
        channel: "Kurzgesagt",
        views: 10_609_187,
        duration: "13:26",
        title: "This AI Company Has No Shame",
    },
    DemoVideo {
        id: "U-h2B8L5haQ",
        channel: "Google for Developers",
        views: 7_057,
        duration: "05:32",
        title: "Introducing Nano Banana 3: What's new in image generation",
    },
    DemoVideo {
        id: "EAuscabJPAk",
        channel: "Veritasium",
        views: 995_554,
        duration: "15:11",
        title: "Why do astronauts on the International Space Station float?",
    },
    DemoVideo {
        id: "zqzk43bSdDI",
        channel: "3Blue1Brown",
        views: 4_039_004,
        duration: "27:30",
        title: "What if AI solved the Riemann Hypothesis?",
    },
    DemoVideo {
        id: "or7HNFrK3Lg",
        channel: "Kurzgesagt",
        views: 8_090_440,
        duration: "11:08",
        title: "Something Is Very Wrong Inside Neptune",
    },
    DemoVideo {
        id: "FGd_XePbvM8",
        channel: "Google for Developers",
        views: 96_769,
        duration: "08:19",
        title: "5 Cool Things You Can Build with Nano Banana 3",
    },
    // Секция 2 (индексы 20..40)
    DemoVideo {
        id: "t81DrYDi3As",
        channel: "Veritasium",
        views: 513_785,
        duration: "19:40",
        title: "Can a roll of tape really make X-rays?",
    },
    DemoVideo {
        id: "qbsb9DpdZ6s",
        channel: "3Blue1Brown",
        views: 2_030_710,
        duration: "25:16",
        title: "This algorithm changed how I think about compression",
    },
    DemoVideo {
        id: "3X0UcSRQOY4",
        channel: "Kurzgesagt",
        views: 333_433,
        duration: "10:41",
        title: "Something in Your Kitchen Could Save Millions of Lives!",
    },
    DemoVideo {
        id: "wr_RP850CIY",
        channel: "Google for Developers",
        views: 2_658_216,
        duration: "04:52",
        title: "What Googlers built with Gemini 4 Neon",
    },
    DemoVideo {
        id: "WbM7GP7QoEM",
        channel: "Veritasium",
        views: 14_525_872,
        duration: "28:15",
        title: "Are Rogue Waves Real?",
    },
    DemoVideo {
        id: "0IZcjWtWmDA",
        channel: "3Blue1Brown",
        views: 946_685,
        duration: "16:08",
        title: "Encoding the encyclopedia on a rod",
    },
    DemoVideo {
        id: "hCkyIuXEGGk",
        channel: "Kurzgesagt",
        views: 389_534,
        duration: "11:22",
        title: "What Happens If We Spin the Earth Twice as Fast?",
    },
    DemoVideo {
        id: "GaPpzKrdoLk",
        channel: "Google for Developers",
        views: 15_926,
        duration: "06:40",
        title: "How doctors and developers are using MedGemma",
    },
    DemoVideo {
        id: "HZjRoKgDnow",
        channel: "Veritasium",
        views: 610_320,
        duration: "13:55",
        title: "Does adding helium reduce a balloon's mass?",
    },
    DemoVideo {
        id: "V_uq3v6xK-4",
        channel: "3Blue1Brown",
        views: 378_308,
        duration: "17:44",
        title: "The Sphere Intersection Puzzle",
    },
    DemoVideo {
        id: "39Hc0MZtE4w",
        channel: "Kurzgesagt",
        views: 469_958,
        duration: "12:05",
        title: "How Many People Can You Feed with a Dollar?",
    },
    DemoVideo {
        id: "aZBP6Ay8YX4",
        channel: "Google for Developers",
        views: 168_412,
        duration: "05:18",
        title: "Introducing MedGemma 2",
    },
    DemoVideo {
        id: "uXuQF_PPg5U",
        channel: "Veritasium",
        views: 6_174_447,
        duration: "26:12",
        title: "Randomness is a lie. Let me explain",
    },
    DemoVideo {
        id: "LKrwhjOI8Nc",
        channel: "3Blue1Brown",
        views: 2_981_901,
        duration: "22:30",
        title: "There's never been a better time to go into math",
    },
    DemoVideo {
        id: "NKeZ_HRk_O8",
        channel: "Kurzgesagt",
        views: 497_195,
        duration: "10:15",
        title: "Cool Down Your Room... With a FRIDGE?",
    },
    DemoVideo {
        id: "WN5O4vWCa54",
        channel: "Google for Developers",
        views: 43_155,
        duration: "07:22",
        title: "5 developer tips for working with Gemini 4",
    },
    DemoVideo {
        id: "LDloLvb3yno",
        channel: "Veritasium",
        views: 1_500_612,
        duration: "20:03",
        title: "This is not a thread...",
    },
    DemoVideo {
        id: "ausLKMojXaY",
        channel: "3Blue1Brown",
        views: 796_468,
        duration: "14:17",
        title: "The Phone Number puzzle",
    },
    DemoVideo {
        id: "Y1vEGsnNYek",
        channel: "Kurzgesagt",
        views: 577_148,
        duration: "11:48",
        title: "What Is Food Fortification?",
    },
    DemoVideo {
        id: "fpQcDQJQLhg",
        channel: "Google for Developers",
        views: 197_087,
        duration: "09:05",
        title: "Google Antigravity in action: Offline wildlife field guide",
    },
    // Секция 3 (индексы 40..60)
    DemoVideo {
        id: "V8rT6UI3Crg",
        channel: "Veritasium",
        views: 1_060_714,
        duration: "23:49",
        title: "Making Gunpowder From Scratch",
    },
    DemoVideo {
        id: "bRQEWPA832A",
        channel: "3Blue1Brown",
        views: 788_745,
        duration: "19:14",
        title: "The last IMO problem AI could not solve (part 1)",
    },
    DemoVideo {
        id: "fEjvSbI_PT4",
        channel: "Kurzgesagt",
        views: 7_278_103,
        duration: "12:51",
        title: "Dying Is Complicated",
    },
    DemoVideo {
        id: "WN-JK-hMAyg",
        channel: "Google for Developers",
        views: 49_726,
        duration: "06:28",
        title: "Interactive MIDI mapped 3D world with Gemini 4",
    },
    DemoVideo {
        id: "2QSkkhbl3v4",
        channel: "Veritasium",
        views: 1_777_904,
        duration: "18:36",
        title: "Why you can't trust a test that's 99% accurate",
    },
    DemoVideo {
        id: "Nbwv5wHQoj0",
        channel: "3Blue1Brown",
        views: 3_218_274,
        duration: "24:09",
        title: "The last IMO problem AI could not solve",
    },
    DemoVideo {
        id: "KBfIo9sZbC4",
        channel: "Kurzgesagt",
        views: 1_072_124,
        duration: "11:37",
        title: "How Does Ketamine Work?",
    },
    DemoVideo {
        id: "f2bpv9mFUeE",
        channel: "Google for Developers",
        views: 22_751,
        duration: "08:44",
        title: "Building a custom groovebox on a 40-dollar macro pad",
    },
    DemoVideo {
        id: "rL0qEmTRI-I",
        channel: "Veritasium",
        views: 2_121_003,
        duration: "15:28",
        title: "Why do deserts get cold at night?",
    },
    DemoVideo {
        id: "rYyJm1tD3d0",
        channel: "3Blue1Brown",
        views: 589_666,
        duration: "13:15",
        title: "The jumping pegs puzzle",
    },
    DemoVideo {
        id: "5_Fayfx2NUM",
        channel: "Kurzgesagt",
        views: 9_188_349,
        duration: "14:02",
        title: "How I Survived Late-Stage Cancer (A Fun Story)",
    },
    DemoVideo {
        id: "aRIFzzr_Mi0",
        channel: "Google for Developers",
        views: 4_887_074,
        duration: "07:11",
        title: "EmbeddingGemma 2: How natively multimodal embeddings work",
    },
    DemoVideo {
        id: "KfODG5REyss",
        channel: "Veritasium",
        views: 25_162_260,
        duration: "31:14",
        title: "I finally saw quantum physics with my own eyes...",
    },
    DemoVideo {
        id: "6XPlmCDNLNc",
        channel: "3Blue1Brown",
        views: 358_792,
        duration: "15:47",
        title: "The 64 sugar cubes puzzle",
    },
    DemoVideo {
        id: "35No369rmq0",
        channel: "Kurzgesagt",
        views: 1_141_133,
        duration: "11:16",
        title: "What If We Cool Down the Sun?",
    },
    DemoVideo {
        id: "vLAegkGGWrM",
        channel: "Google for Developers",
        views: 26_176,
        duration: "05:50",
        title: "Building with Gemini in Google Antigravity",
    },
    DemoVideo {
        id: "xlNKNnXdtN4",
        channel: "Veritasium",
        views: 589_581,
        duration: "22:07",
        title: "These ponds help support half the people on Earth",
    },
    DemoVideo {
        id: "GlYgs6v2YfU",
        channel: "3Blue1Brown",
        views: 1_026_767,
        duration: "21:40",
        title: "Cross-entropy: Compression ratios as loss functions",
    },
    DemoVideo {
        id: "PXbVn-f_wuM",
        channel: "Kurzgesagt",
        views: 5_998_176,
        duration: "10:29",
        title: "You Will Only Like Half of This Video",
    },
    DemoVideo {
        id: "rsOiZE19RVo",
        channel: "Google for Developers",
        views: 15_273,
        duration: "06:03",
        title: "Accelerate shipping to scale with Google Antigravity",
    },
];

fn format_views(views: u64, suffix: &str) -> String {
    if views >= 1_000_000 {
        format!("{:.1}M {suffix}", views as f64 / 1_000_000.0)
    } else if views >= 1_000 {
        format!("{:.0}K {suffix}", views as f64 / 1_000.0)
    } else {
        format!("{views} {suffix}")
    }
}

/// Строит `count` плиток видео (по умолчанию 200 для витрины 1.B1) из реальных публичных видео YouTube.
pub fn build_demo_video_tiles(
    s: &Strings,
    offset: usize,
    count: usize,
) -> Vec<metro_ui::widgets::VideoTileData> {
    (0..count)
        .map(|i| {
            let idx = offset + i;
            let v = &DEMO_VIDEOS[idx % DEMO_VIDEOS.len()];
            let title = if idx < DEMO_VIDEOS.len() {
                v.title.to_string()
            } else {
                format!("#{} · {}", idx + 1, v.title)
            };
            metro_ui::widgets::VideoTileData::from_youtube_id(
                v.id,
                title,
                v.channel,
                format_views(v.views, s.views_suffix),
                v.duration,
            )
        })
        .collect()
}

/// Строит 3 секции по 20 плиток для хаба.
pub fn build_demo_sections(s: &Strings) -> Vec<HubSectionSpec> {
    let section_titles = [
        s.hub_section_recommended,
        s.hub_section_subscriptions,
        s.hub_section_watch_later,
    ];
    section_titles
        .iter()
        .enumerate()
        .map(|(sec_idx, &title)| {
            let start = sec_idx * 20;
            let tiles = DEMO_VIDEOS[start..start + 20]
                .iter()
                .map(|v| HubTileSpec {
                    title: v.title.to_string(),
                    subtitle: format!("{} · {}", v.channel, format_views(v.views, s.views_suffix)),
                    duration_badge: v.duration.to_string(),
                })
                .collect();
            HubSectionSpec {
                title: title.to_string(),
                tiles,
            }
        })
        .collect()
}

/// Фоновый конвейер: загрузка 60 JPEG-миниатюр (`tokio`) + декод/масштабирование в WIC (2 потока).
pub struct ThumbnailLoader {
    threads: Vec<JoinHandle<()>>,
}

impl ThumbnailLoader {
    pub fn start(
        app_version: String,
        wake_rx: mpsc::Receiver<UiWakeHandle>,
        decoded_tx: mpsc::SyncSender<HubDecodedTile>,
    ) -> Self {
        let (raw_tx, raw_rx) = mpsc::sync_channel::<(usize, Vec<u8>)>(RAW_JPEG_QUEUE_CAP);
        let shared_raw_rx = Arc::new(Mutex::new(raw_rx));
        let wake_slot: Arc<Mutex<Option<UiWakeHandle>>> = Arc::new(Mutex::new(None));

        let mut threads = Vec::with_capacity(WIC_DECODE_THREADS + 2);

        // Поток, ожидающий готовности HWND и сохраняющий `UiWakeHandle` для воркеров WIC.
        let wake_slot_setter = Arc::clone(&wake_slot);
        threads.push(
            thread::Builder::new()
                .name("yutate-wake-wait".to_string())
                .spawn(move || {
                    if let Ok(handle) = wake_rx.recv() {
                        if let Ok(mut guard) = wake_slot_setter.lock() {
                            *guard = Some(handle);
                        }
                        handle.wake_tile_ready();
                    }
                })
                .expect("spawn wake waiter"),
        );

        // 2 фоновых потока декодирования WIC (каждый со своей MTA COM-фабрикой).
        for idx in 0..WIC_DECODE_THREADS {
            let rx = Arc::clone(&shared_raw_rx);
            let tx = decoded_tx.clone();
            let wake = Arc::clone(&wake_slot);
            threads.push(
                thread::Builder::new()
                    .name(format!("yutate-wic-{idx}"))
                    .spawn(move || {
                        let Ok(decoder) = WicDecoder::new_on_worker_thread() else {
                            return;
                        };
                        loop {
                            let item = {
                                let Ok(guard) = rx.lock() else {
                                    break;
                                };
                                guard.recv().ok()
                            };
                            let Some((tile_idx, jpeg_bytes)) = item else {
                                break;
                            };
                            if let Ok(bitmap) = decoder.decode_scaled_pbgra(
                                &jpeg_bytes,
                                TILE_THUMB_WIDTH,
                                TILE_THUMB_HEIGHT,
                            ) {
                                if tx
                                    .send(HubDecodedTile {
                                        tile_global_idx: tile_idx,
                                        bitmap,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                if let Ok(guard) = wake.lock() {
                                    if let Some(h) = *guard {
                                        h.wake_tile_ready();
                                    }
                                }
                            }
                        }
                    })
                    .expect("spawn wic worker"),
            );
        }

        // Фоновый сетевой поток (tokio с 2 рабочими потоками, 6 параллельных загрузок JPEG).
        threads.push(
            thread::Builder::new()
                .name("yutate-thumb-net".to_string())
                .spawn(move || {
                    run_thumbnail_downloader(&app_version, raw_tx);
                })
                .expect("spawn thumbnail downloader"),
        );

        Self { threads }
    }

    pub fn join(self) {
        for h in self.threads {
            let _ = h.join();
        }
    }
}

fn build_thumb_http_client(app_version: &str) -> Result<reqwest::Client, String> {
    // D-009: rustls + ring + webpki-roots.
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

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .build()
        .map_err(|e| format!("thumb reqwest build failed: {e}"))
}

fn run_thumbnail_downloader(app_version: &str, raw_tx: mpsc::SyncSender<(usize, Vec<u8>)>) {
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(NET_WORKER_THREADS)
        .thread_name("yutate-net")
        .enable_all()
        .build()
    else {
        return;
    };
    let Ok(client) = build_thumb_http_client(app_version) else {
        return;
    };

    let jobs: VecDeque<(usize, &'static str)> = DEMO_VIDEOS
        .iter()
        .enumerate()
        .map(|(idx, v)| (idx, v.id))
        .collect();
    let queue = Arc::new(Mutex::new(jobs));

    rt.block_on(async move {
        let mut handles = Vec::with_capacity(DOWNLOAD_CONCURRENCY);
        for _ in 0..DOWNLOAD_CONCURRENCY {
            let q = Arc::clone(&queue);
            let http = client.clone();
            let tx = raw_tx.clone();
            handles.push(tokio::spawn(async move {
                loop {
                    let next = {
                        let Ok(mut guard) = q.lock() else {
                            break;
                        };
                        guard.pop_front()
                    };
                    let Some((tile_idx, video_id)) = next else {
                        break;
                    };
                    let url = format!("https://i.ytimg.com/vi/{video_id}/mqdefault.jpg");
                    if let Some(bytes) = fetch_jpeg(&http, &url).await {
                        if tx.send((tile_idx, bytes)).is_err() {
                            break;
                        }
                    }
                }
            }));
        }
        drop(raw_tx);
        for h in handles {
            let _ = h.await;
        }
    });
}

async fn fetch_jpeg(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let mut resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut buf = Vec::with_capacity(16 * 1024);
    while let Some(chunk) = resp.chunk().await.ok()? {
        if buf.len().saturating_add(chunk.len()) > MAX_THUMB_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    if buf.len() >= 3 && buf[0] == 0xFF && buf[1] == 0xD8 && buf[2] == 0xFF {
        Some(buf)
    } else {
        None
    }
}

/// Ёмкость очереди декодированных плиток в UI-поток (явный лимит памяти, правило 4).
pub const UI_DECODED_QUEUE_CAP: usize = DECODED_TILE_QUEUE_CAP;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n;

    #[test]
    fn demo_hub_has_three_sections_of_twenty_unique_tiles() {
        let sections = build_demo_sections(l10n::strings(l10n::Lang::Ru));
        assert_eq!(sections.len(), 3);
        let total: usize = sections.iter().map(|s| s.tiles.len()).sum();
        assert_eq!(total, 60);
        for s in &sections {
            assert_eq!(s.tiles.len(), 20);
        }
        let mut ids: Vec<&str> = DEMO_VIDEOS.iter().map(|v| v.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 60, "all 60 video IDs must be unique");
    }
}
