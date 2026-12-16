//! Асинхронный кэш изображений `ImageCache` (PLAN §4.4, AGENTS.md правило 4):
//! - построение URL миниатюр YouTube (`i.ytimg.com/vi/<id>/mqdefault.jpg` / `hqdefault.jpg`)
//!   и нормализация аватарок (`-rw` -> `-rj`) для получения настоящего JPEG (без WebP);
//! - загрузка через общий `reqwest::Client` (`rustls`/`ring` + `webpki-roots`, до 6 параллельных загрузок);
//! - фоновый декод и масштабирование через 2 MTA-потока WIC (`WicDecoder`, ≤ 4096 px);
//! - LRU-кэш в памяти с жёстким лимитом ~40 МиБ (`Arc<DecodedBitmap>`);
//! - LRU-кэш сырых JPEG/PNG на диске в `%LOCALAPPDATA%\Yutate\cache\images\` с лимитом ~200 МиБ.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use crate::wic::{DecodedBitmap, WicDecoder, MAX_TEXTURE_DIM};

/// Лимит LRU-кэша декодированных битмапов в ОЗУ (~40 МиБ, PLAN §4.4).
pub const MEMORY_CACHE_MAX_BYTES: usize = 40 * 1024 * 1024;
/// Лимит дискового кэша (~200 МиБ, PLAN §4.4).
pub const DISK_CACHE_MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Целевой порог при очистке дискового кэша (~160 МиБ, гистерезис).
const DISK_CACHE_EVICT_TARGET_BYTES: u64 = 160 * 1024 * 1024;
/// Максимальный размер одного скачиваемого изображения (1 МиБ).
const MAX_IMAGE_DOWNLOAD_BYTES: usize = 1024 * 1024;
/// Максимум параллельных HTTP-загрузок картинок.
const DOWNLOAD_WORKERS: usize = 6;
/// Количество фоновых MTA-потоков декодирования WIC.
const WIC_WORKERS: usize = 2;
/// Ёмкость очереди сырых байт на декодирование (явный лимит буфера, AGENTS.md правило 4).
const RAW_DECODE_QUEUE_CAP: usize = 24;

/// Ключ изображения в кэше: URL и целевой размер декодирования (в пикселях, ≤ 4096).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

impl ImageKey {
    pub fn new(url: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            url: url.into(),
            width: width.clamp(1, MAX_TEXTURE_DIM),
            height: height.clamp(1, MAX_TEXTURE_DIM),
        }
    }

    /// Удобный конструктор для миниатюры видео YouTube (`mqdefault.jpg` / `hqdefault.jpg`).
    pub fn youtube_thumb(video_id: &str, high_quality: bool, width: u32, height: u32) -> Self {
        Self::new(youtube_thumb_url(video_id, high_quality), width, height)
    }
}

/// Строит прямой JPEG-URL миниатюры YouTube (PLAN §4.4: избегаем `?sqp=` WebP).
pub fn youtube_thumb_url(video_id: &str, high_quality: bool) -> String {
    let clean = video_id.trim();
    let variant = if high_quality {
        "hqdefault.jpg"
    } else {
        "mqdefault.jpg"
    };
    format!("https://i.ytimg.com/vi/{clean}/{variant}")
}

/// Нормализует URL аватарки Google/YouTube на JPEG (`-rj` вместо `-rw` WebP, PLAN §4.4).
pub fn normalize_avatar_url(url: &str) -> String {
    if let Some((base, suffix)) = url.rsplit_once('=') {
        if suffix.contains("-rw") {
            return format!("{base}={}", suffix.replace("-rw", "-rj"));
        }
        if !suffix.contains("-rj") && !suffix.is_empty() {
            return format!("{base}={suffix}-rj");
        }
    }
    url.to_string()
}

/// Диагностическая статистика `ImageCache`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ImageCacheStats {
    pub memory_bytes: usize,
    pub memory_entries: usize,
    pub in_flight: usize,
    pub memory_hits: u64,
    pub memory_misses: u64,
    pub disk_hits: u64,
    pub network_fetches: u64,
    pub decode_failures: u64,
}

struct MemEntry {
    bitmap: Arc<DecodedBitmap>,
    bytes: usize,
    last_used: u64,
}

struct MemoryLru {
    map: HashMap<ImageKey, MemEntry>,
    total_bytes: usize,
    max_bytes: usize,
    tick: u64,
}

impl MemoryLru {
    fn new(max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            total_bytes: 0,
            max_bytes,
            tick: 0,
        }
    }

    fn get(&mut self, key: &ImageKey) -> Option<Arc<DecodedBitmap>> {
        self.tick = self.tick.wrapping_add(1);
        let entry = self.map.get_mut(key)?;
        entry.last_used = self.tick;
        Some(Arc::clone(&entry.bitmap))
    }

    fn insert(&mut self, key: ImageKey, bitmap: Arc<DecodedBitmap>) {
        let bytes = bitmap.bgra_premul.len();
        if bytes > self.max_bytes {
            return;
        }
        self.tick = self.tick.wrapping_add(1);
        if let Some(old) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        while self.total_bytes.saturating_add(bytes) > self.max_bytes && !self.map.is_empty() {
            let Some(oldest_key) = self
                .map
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.map.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
        self.total_bytes += bytes;
        self.map.insert(
            key,
            MemEntry {
                bitmap,
                bytes,
                last_used: self.tick,
            },
        );
    }

    fn len(&self) -> usize {
        self.map.len()
    }
}

/// Простая асинхронная очередь задач без фичи `tokio/sync` (не требует новых зависимостей).
struct AsyncJobQueue<T> {
    state: Mutex<AsyncJobQueueState<T>>,
}

struct AsyncJobQueueState<T> {
    items: VecDeque<T>,
    wakers: VecDeque<Waker>,
    closed: bool,
}

impl<T> AsyncJobQueue<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(AsyncJobQueueState {
                items: VecDeque::new(),
                wakers: VecDeque::new(),
                closed: false,
            }),
        }
    }

    fn push(&self, item: T) {
        if let Ok(mut st) = self.state.lock() {
            if st.closed {
                return;
            }
            st.items.push_back(item);
            if let Some(w) = st.wakers.pop_front() {
                w.wake();
            }
        }
    }

    fn close(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.closed = true;
            while let Some(w) = st.wakers.pop_front() {
                w.wake();
            }
        }
    }

    fn pop_async(self: &Arc<Self>) -> PopFuture<T> {
        PopFuture {
            queue: Arc::clone(self),
        }
    }
}

struct PopFuture<T> {
    queue: Arc<AsyncJobQueue<T>>,
}

impl<T> Future for PopFuture<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut st) = self.queue.state.lock() else {
            return Poll::Ready(None);
        };
        if let Some(item) = st.items.pop_front() {
            return Poll::Ready(Some(item));
        }
        if st.closed {
            return Poll::Ready(None);
        }
        st.wakers.push_back(cx.waker().clone());
        Poll::Pending
    }
}

struct DecodeJob {
    key: ImageKey,
    raw_bytes: Vec<u8>,
}

struct CacheInner {
    mem: Mutex<MemoryLru>,
    in_flight: Mutex<HashSet<ImageKey>>,
    failed_recent: Mutex<HashSet<ImageKey>>,
    disk_dir: PathBuf,
    disk_bytes_approx: AtomicU64,
    job_queue: Arc<AsyncJobQueue<ImageKey>>,
    shutdown: AtomicBool,
    on_ready: Arc<dyn Fn(ImageKey, bool) + Send + Sync>,
    hits: AtomicU64,
    misses: AtomicU64,
    disk_hits: AtomicU64,
    net_fetches: AtomicU64,
    decode_failures: AtomicU64,
    in_flight_count: AtomicUsize,
}

/// Кэш изображений с фоновой загрузкой, дисковым LRU (~200 МиБ) и ОЗУ LRU (~40 МиБ).
/// Ни один метод не блокирует UI-поток.
pub struct ImageCache {
    inner: Arc<CacheInner>,
    decode_tx: Mutex<Option<mpsc::SyncSender<DecodeJob>>>,
    wic_threads: Mutex<Vec<JoinHandle<()>>>,
}

impl ImageCache {
    /// Запускает фоновые пулы загрузки (на переданном `tokio::runtime::Handle`) и декодирования WIC.
    pub fn new(
        tokio_handle: &tokio::runtime::Handle,
        http: reqwest::Client,
        disk_dir: PathBuf,
        on_ready: Arc<dyn Fn(ImageKey, bool) + Send + Sync>,
    ) -> Self {
        let _ = fs::create_dir_all(&disk_dir);
        let (decode_tx, decode_rx) = mpsc::sync_channel::<DecodeJob>(RAW_DECODE_QUEUE_CAP);
        let shared_rx = Arc::new(Mutex::new(decode_rx));

        let inner = Arc::new(CacheInner {
            mem: Mutex::new(MemoryLru::new(MEMORY_CACHE_MAX_BYTES)),
            in_flight: Mutex::new(HashSet::new()),
            failed_recent: Mutex::new(HashSet::new()),
            disk_dir: disk_dir.clone(),
            disk_bytes_approx: AtomicU64::new(0),
            job_queue: Arc::new(AsyncJobQueue::new()),
            shutdown: AtomicBool::new(false),
            on_ready,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            disk_hits: AtomicU64::new(0),
            net_fetches: AtomicU64::new(0),
            decode_failures: AtomicU64::new(0),
            in_flight_count: AtomicUsize::new(0),
        });

        // Фоновый пересчёт и очистка дискового кэша при старте.
        {
            let inner_scan = Arc::clone(&inner);
            tokio_handle.spawn_blocking(move || {
                let total = enforce_disk_cache_limit(&inner_scan.disk_dir, DISK_CACHE_MAX_BYTES);
                inner_scan.disk_bytes_approx.store(total, Ordering::Relaxed);
            });
        }

        // 2 MTA-потока WIC декодирования.
        let mut wic_threads = Vec::with_capacity(WIC_WORKERS);
        for idx in 0..WIC_WORKERS {
            let rx = Arc::clone(&shared_rx);
            let inner_w = Arc::clone(&inner);
            if let Ok(handle) = thread::Builder::new()
                .name(format!("yutate-img-wic-{idx}"))
                .spawn(move || {
                    let Ok(decoder) = WicDecoder::new_on_worker_thread() else {
                        platform::logging::warn("ImageCache: failed to init WIC worker");
                        return;
                    };
                    loop {
                        let job = {
                            let Ok(guard) = rx.lock() else {
                                break;
                            };
                            guard.recv().ok()
                        };
                        let Some(job) = job else {
                            break;
                        };
                        if inner_w.shutdown.load(Ordering::Acquire) {
                            break;
                        }
                        match decoder.decode_scaled_pbgra(
                            &job.raw_bytes,
                            job.key.width,
                            job.key.height,
                        ) {
                            Ok(bmp) => {
                                if let Ok(mut lru) = inner_w.mem.lock() {
                                    lru.insert(job.key.clone(), Arc::new(bmp));
                                }
                                finish_in_flight(&inner_w, &job.key, true);
                            }
                            Err(_) => {
                                inner_w.decode_failures.fetch_add(1, Ordering::Relaxed);
                                if let Ok(mut fail) = inner_w.failed_recent.lock() {
                                    if fail.len() < 1024 {
                                        fail.insert(job.key.clone());
                                    }
                                }
                                finish_in_flight(&inner_w, &job.key, false);
                            }
                        }
                    }
                })
            {
                wic_threads.push(handle);
            }
        }

        // 6 параллельных async-воркеров загрузки (сначала проверяют диск, затем HTTP).
        for _ in 0..DOWNLOAD_WORKERS {
            let inner_dl = Arc::clone(&inner);
            let http_c = http.clone();
            let dtx = decode_tx.clone();
            tokio_handle.spawn(async move {
                while let Some(key) = inner_dl.job_queue.pop_async().await {
                    if inner_dl.shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let disk_path = disk_cache_path(&inner_dl.disk_dir, &key.url);
                    let disk_bytes = read_valid_cached_file(&disk_path);
                    let raw = if let Some(b) = disk_bytes {
                        inner_dl.disk_hits.fetch_add(1, Ordering::Relaxed);
                        Some(b)
                    } else {
                        inner_dl.net_fetches.fetch_add(1, Ordering::Relaxed);
                        match fetch_image_bytes(&http_c, &key.url).await {
                            Some(b) => {
                                write_disk_cache_file(&inner_dl, &disk_path, &b);
                                Some(b)
                            }
                            None => None,
                        }
                    };

                    if let Some(raw_bytes) = raw {
                        let tx_clone = dtx.clone();
                        let send_res = tokio::task::spawn_blocking(move || {
                            tx_clone.send(DecodeJob { key, raw_bytes })
                        })
                        .await;
                        if let Ok(Err(send_err)) = send_res {
                            finish_in_flight(&inner_dl, &send_err.0.key, false);
                        }
                    } else {
                        if let Ok(mut fail) = inner_dl.failed_recent.lock() {
                            if fail.len() < 1024 {
                                fail.insert(key.clone());
                            }
                        }
                        finish_in_flight(&inner_dl, &key, false);
                    }
                }
            });
        }

        Self {
            inner,
            decode_tx: Mutex::new(Some(decode_tx)),
            wic_threads: Mutex::new(wic_threads),
        }
    }

    /// Быстрая проверка памяти без запуска загрузки.
    pub fn get(&self, key: &ImageKey) -> Option<Arc<DecodedBitmap>> {
        let mut lru = self.inner.mem.lock().ok()?;
        let found = lru.get(key);
        if found.is_some() {
            self.inner.hits.fetch_add(1, Ordering::Relaxed);
        }
        found
    }

    /// Возвращает битмап из ОЗУ, если он уже готов; иначе ставит фоновую загрузку/декод
    /// (с дедупликацией) и возвращает `None`. По готовности придёт `AppMessage::ImageReady(key)`.
    pub fn request(&self, key: ImageKey) -> Option<Arc<DecodedBitmap>> {
        if let Ok(mut lru) = self.inner.mem.lock() {
            if let Some(bmp) = lru.get(&key) {
                self.inner.hits.fetch_add(1, Ordering::Relaxed);
                return Some(bmp);
            }
        }
        self.inner.misses.fetch_add(1, Ordering::Relaxed);

        if let Ok(fail) = self.inner.failed_recent.lock() {
            if fail.contains(&key) {
                return None;
            }
        }

        if let Ok(mut inflight) = self.inner.in_flight.lock() {
            if inflight.contains(&key) {
                return None;
            }
            inflight.insert(key.clone());
            self.inner
                .in_flight_count
                .store(inflight.len(), Ordering::Relaxed);
        }

        self.inner.job_queue.push(key);
        None
    }

    /// Сбрасывает список неудавшихся URL (например, при нажатии «Повторить»).
    pub fn clear_failures(&self) {
        if let Ok(mut fail) = self.inner.failed_recent.lock() {
            fail.clear();
        }
    }

    pub fn stats(&self) -> ImageCacheStats {
        let (memory_bytes, memory_entries) = self
            .inner
            .mem
            .lock()
            .map(|m| (m.total_bytes, m.len()))
            .unwrap_or((0, 0));
        ImageCacheStats {
            memory_bytes,
            memory_entries,
            in_flight: self.inner.in_flight_count.load(Ordering::Relaxed),
            memory_hits: self.inner.hits.load(Ordering::Relaxed),
            memory_misses: self.inner.misses.load(Ordering::Relaxed),
            disk_hits: self.inner.disk_hits.load(Ordering::Relaxed),
            network_fetches: self.inner.net_fetches.load(Ordering::Relaxed),
            decode_failures: self.inner.decode_failures.load(Ordering::Relaxed),
        }
    }

    /// Корректно останавливает фоновые потоки WIC и загрузчики.
    pub fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Release);
        self.inner.job_queue.close();
        if let Ok(mut tx) = self.decode_tx.lock() {
            *tx = None;
        }
        if let Ok(mut threads) = self.wic_threads.lock() {
            for h in threads.drain(..) {
                let _ = h.join();
            }
        }
    }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn finish_in_flight(inner: &CacheInner, key: &ImageKey, ok: bool) {
    if let Ok(mut inflight) = inner.in_flight.lock() {
        inflight.remove(key);
        inner
            .in_flight_count
            .store(inflight.len(), Ordering::Relaxed);
    }
    if !inner.shutdown.load(Ordering::Acquire) {
        (inner.on_ready)(key.clone(), ok);
    }
}

async fn fetch_image_bytes(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    let mut resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut buf = Vec::with_capacity(24 * 1024);
    while let Some(chunk) = resp.chunk().await.ok()? {
        if buf.len().saturating_add(chunk.len()) > MAX_IMAGE_DOWNLOAD_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    if is_supported_image_magic(&buf) {
        Some(buf)
    } else {
        None
    }
}

fn is_supported_image_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    // JPEG (FF D8 FF), PNG (89 50 4E 47), GIF (47 49 46 38), BMP (42 4D)
    (bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF)
        || bytes.starts_with(b"\x89PNG")
        || bytes.starts_with(b"GIF8")
        || bytes.starts_with(b"BM")
}

fn read_valid_cached_file(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() <= MAX_IMAGE_DOWNLOAD_BYTES && is_supported_image_magic(&bytes) {
        Some(bytes)
    } else {
        let _ = fs::remove_file(path);
        None
    }
}

fn write_disk_cache_file(inner: &CacheInner, path: &Path, data: &[u8]) {
    let _ = fs::create_dir_all(&inner.disk_dir);
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if fs::write(&tmp, data).is_ok() {
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
            return;
        }
        let approx = inner
            .disk_bytes_approx
            .fetch_add(data.len() as u64, Ordering::Relaxed)
            + data.len() as u64;
        if approx > DISK_CACHE_MAX_BYTES {
            let after = enforce_disk_cache_limit(&inner.disk_dir, DISK_CACHE_EVICT_TARGET_BYTES);
            inner.disk_bytes_approx.store(after, Ordering::Relaxed);
        }
    }
}

/// Удаляет старейшие файлы кэша на диске, пока суммарный размер не станет ≤ `target_bytes`.
pub fn enforce_disk_cache_limit(dir: &Path, target_bytes: u64) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;

    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((p, len, modified));
    }

    if total <= target_bytes {
        return total;
    }

    // Старые файлы удаляем первыми (LRU по mtime).
    files.sort_by_key(|(_, _, t)| *t);
    for (path, len, _) in files {
        if total <= target_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    total
}

/// Детерминированный 128-битный хэш FNV-1a для имени файла в дисковом кэше.
fn fnv1a_128_hex(input: &str) -> String {
    const OFFSET: u128 = 0x6c62272e07bb0142_62b821756295c58d;
    const PRIME: u128 = 0x0000000001000000_000000000000013b;
    let mut hash = OFFSET;
    for &b in input.as_bytes() {
        hash ^= b as u128;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

fn disk_cache_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.img", fnv1a_128_hex(url)))
}

/// Строит общий HTTPS-клиент по D-009 (`reqwest` + `rustls`/`ring` + `webpki-roots`).
pub fn build_shared_http_client(app_version: &str) -> Result<reqwest::Client, String> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let mut tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls protocol versions failed: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("reqwest client build failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_jpeg_thumbnail_and_avatar_urls() {
        assert_eq!(
            youtube_thumb_url("dQw4w9WgXcQ", false),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
        );
        assert_eq!(
            youtube_thumb_url("dQw4w9WgXcQ", true),
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        );
        assert_eq!(
            normalize_avatar_url("https://yt3.ggpht.com/abc=s88-c-k-c0x00ffffff-no-rj-rw"),
            "https://yt3.ggpht.com/abc=s88-c-k-c0x00ffffff-no-rj-rj"
        );
        assert_eq!(
            normalize_avatar_url("https://yt3.ggpht.com/abc=s88-c-k-c0x00ffffff-no-rw"),
            "https://yt3.ggpht.com/abc=s88-c-k-c0x00ffffff-no-rj"
        );
    }

    #[test]
    fn memory_lru_evicts_oldest_entries_above_limit() {
        let mut lru = MemoryLru::new(100);
        let mk_bmp = |sz: usize| {
            Arc::new(DecodedBitmap {
                width: 1,
                height: 1,
                stride: 4,
                bgra_premul: vec![0u8; sz],
            })
        };
        let k1 = ImageKey::new("https://a", 1, 1);
        let k2 = ImageKey::new("https://b", 1, 1);
        let k3 = ImageKey::new("https://c", 1, 1);

        lru.insert(k1.clone(), mk_bmp(40));
        lru.insert(k2.clone(), mk_bmp(40));
        assert!(lru.get(&k1).is_some()); // освежаем k1 -> теперь k2 старейший
        lru.insert(k3.clone(), mk_bmp(40));

        assert!(lru.get(&k1).is_some(), "recently touched k1 must stay");
        assert!(
            lru.get(&k2).is_none(),
            "least recently used k2 must be evicted"
        );
        assert!(lru.get(&k3).is_some());
        assert_eq!(lru.total_bytes, 80);
    }

    #[test]
    fn disk_cache_evicts_oldest_files_to_target() {
        let dir = std::env::temp_dir().join(format!("yutate-img-disk-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(dir.join("old.img"), vec![1u8; 60]).unwrap();
        thread::sleep(Duration::from_millis(20));
        fs::write(dir.join("new.img"), vec![2u8; 60]).unwrap();

        let after = enforce_disk_cache_limit(&dir, 70);
        assert!(after <= 70);
        assert!(!dir.join("old.img").exists());
        assert!(dir.join("new.img").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
