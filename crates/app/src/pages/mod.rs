//! Страницы приложения Yutate (задачи 1.B3, 1.B4):
//! - `HomePage`: крупный поиск с подсказками, секция «Подписки» (при входе) и «Недавно просмотренные»;
//! - `LoginPage`: вход через Google по QR-коду и короткому коду (device flow);
//! - `SubscriptionsPage`: «Все подписки» — список каналов → `ChannelPage`;
//! - `SearchPage`: поиск с подсказками, результатами (сетка плиток с подгрузкой) и карточками каналов;
//! - `ChannelPage`: шапка канала (аватар, название, подписчики) и вкладки «Видео» / «Плейлисты»;
//! - `PlaylistPage`: шапка плейлиста и вертикальный список видео с подгрузкой;
//! - `VideoStubPage`: временная страница-заглушка до готовности 1.A3 (запись истории + переход на канал + «Далее»).
//!
//! Без `unsafe`; все данные только через `crate::services`, ленты через `yt_core::feed::FeedState`,
//! подсказки через `yt_core::feed::Debouncer`, тексты ошибок через `ctx.strings().error_text(..)`.

pub mod channel;
pub mod home;
pub mod login;
pub mod playlist;
pub mod search;
pub mod search_bar;
pub mod subscriptions;
pub mod video_stub;

use std::sync::{Arc, Mutex};

pub use channel::ChannelPage;
pub use home::HomePage;
pub use login::LoginPage;
pub use playlist::PlaylistPage;
pub use search::SearchPage;
pub use subscriptions::SubscriptionsPage;
pub use video_stub::VideoStubPage;

/// Левое поле страницы по гайдлайнам Windows 8.1 Modern UI (`docs/DESIGN.md`: 120 DIP при ≥ 1000 DIP).
pub(crate) fn page_left_margin(width: f32) -> f32 {
    if width >= 1000.0 {
        120.0
    } else {
        (width * 0.08).max(24.0)
    }
}

/// Этапы живого сквозного самотеста (`--shell-selftest`):
/// «главная → подсказки → поиск → результаты → подгрузка → видео(история) → канал (видео + плейлисты) → плейлист → назад → назад → главная с историей».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelftestStep {
    HomeEmpty,
    HomeSuggest,
    SearchFirst,
    SearchLoadMore,
    VideoToChannel,
    ChannelVideos,
    ChannelPlaylists,
    PlaylistView,
    BackToChannel,
    BackToVideo,
    BackToSearch,
    BackToHomeHistory,
    Done,
}

#[derive(Debug)]
struct SelftestInner {
    step: SelftestStep,
    ticks_in_step: u32,
    initial_search_count: usize,
    suggestions_count: usize,
    load_more_total: usize,
    channel_videos_count: usize,
    channel_playlists_count: usize,
    playlist_items_count: usize,
}

/// Необязательный драйвер живого самотеста 1.B3 (в обычном режиме не создаётся — `Option::None`).
#[derive(Clone)]
pub struct LiveSelftest {
    inner: Arc<Mutex<SelftestInner>>,
}

impl LiveSelftest {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SelftestInner {
                step: SelftestStep::HomeEmpty,
                ticks_in_step: 0,
                initial_search_count: 0,
                suggestions_count: 0,
                load_more_total: 0,
                channel_videos_count: 0,
                channel_playlists_count: 0,
                playlist_items_count: 0,
            })),
        }
    }

    pub fn step(&self) -> SelftestStep {
        self.inner
            .lock()
            .map(|g| g.step)
            .unwrap_or(SelftestStep::Done)
    }

    pub fn tick(&self) -> (SelftestStep, u32) {
        let Ok(mut g) = self.inner.lock() else {
            return (SelftestStep::Done, 0);
        };
        g.ticks_in_step = g.ticks_in_step.saturating_add(1);
        (g.step, g.ticks_in_step)
    }

    pub fn set_step(&self, next: SelftestStep) {
        if let Ok(mut g) = self.inner.lock() {
            g.step = next;
            g.ticks_in_step = 0;
        }
    }

    pub fn record_suggestions(&self, count: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.suggestions_count = count;
        }
    }

    pub fn record_search_initial(&self, count: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.initial_search_count = count;
        }
    }

    pub fn initial_search_count(&self) -> usize {
        self.inner
            .lock()
            .map(|g| g.initial_search_count)
            .unwrap_or(0)
    }

    pub fn record_load_more(&self, total: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.load_more_total = total;
        }
    }

    pub fn record_channel_videos(&self, count: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.channel_videos_count = count;
        }
    }

    pub fn record_channel_playlists(&self, count: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.channel_playlists_count = count;
        }
    }

    pub fn record_playlist(&self, count: usize) {
        if let Ok(mut g) = self.inner.lock() {
            g.playlist_items_count = count;
        }
    }

    pub fn finish(&self, history_count: usize) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if g.step == SelftestStep::Done {
            return;
        }
        g.step = SelftestStep::Done;
        let passed = g.suggestions_count > 0
            && g.initial_search_count > 0
            && g.load_more_total > g.initial_search_count
            && g.channel_videos_count > 0
            && g.channel_playlists_count > 0
            && g.playlist_items_count > 0
            && history_count > 0;
        platform::logging::info(&format!(
            "selftest_summary suggest={} search={} load_more={} ch_videos={} ch_playlists={} playlist={} history={}",
            g.suggestions_count,
            g.initial_search_count,
            g.load_more_total,
            g.channel_videos_count,
            g.channel_playlists_count,
            g.playlist_items_count,
            history_count
        ));
        if passed {
            platform::logging::info("selftest_status=PASS");
        } else {
            platform::logging::warn("selftest_status=PARTIAL");
        }
    }
}

impl Default for LiveSelftest {
    fn default() -> Self {
        Self::new()
    }
}
