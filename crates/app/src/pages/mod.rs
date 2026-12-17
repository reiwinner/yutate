//! Страницы приложения Yutate (задачи 1.B3, 1.A3, 1.B4):
//! - `HomePage`: крупный поиск с подсказками, секция «Подписки» (при входе) и «Недавно просмотренные»;
//! - `LoginPage`: вход через Google по QR-коду и короткому коду (device flow);
//! - `SubscriptionsPage`: «Все подписки» — список каналов → `ChannelPage`;
//! - `SearchPage`: поиск с подсказками, результатами (сетка плиток с подгрузкой) и карточками каналов;
//! - `ChannelPage`: шапка канала (аватар, название, подписчики) и вкладки «Видео» / «Плейлисты»;
//! - `PlaylistPage`: шапка плейлиста и вертикальный список видео с подгрузкой;
//! - `VideoPage`: полноценная страница видео с `media::Player` (`VideoSurfaceHost`), HUD (`hud_logic`),
//!   кнопкой качества с кодеком, полным экраном, историей, раскрываемым описанием и колонкой «Далее».
//!
//! Без `unsafe`; все данные только через `crate::services`, ленты через `yt_core::feed::FeedState`,
//! подсказки через `yt_core::feed::Debouncer`, тексты ошибок через `ctx.strings().error_text(..)`.

pub mod channel;
pub mod comments;
pub mod cookie_login;
pub mod dearrow_ui;
pub mod home;
pub mod login;
pub mod playlist;
pub mod search;
pub mod search_bar;
pub mod settings;
pub mod subscriptions;
pub mod video;

use std::sync::{Arc, Mutex};

use yt_core::VideoCard;

pub use channel::ChannelPage;
pub use comments::CommentsPage;
pub use cookie_login::CookieLoginPage;
pub use home::HomePage;
pub use login::LoginPage;
pub use playlist::PlaylistPage;
pub use search::SearchPage;
pub use settings::SettingsPage;
pub use subscriptions::SubscriptionsPage;
pub use video::VideoPage;

/// Левое поле страницы по гайдлайнам Windows 8.1 Modern UI (`docs/DESIGN.md`: 120 DIP при ≥ 1000 DIP).
pub(crate) fn page_left_margin(width: f32) -> f32 {
    if width >= 1000.0 {
        120.0
    } else {
        (width * 0.08).max(24.0)
    }
}

/// Режим живого сквозного автотеста оболочки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelftestMode {
    /// 1.B3: главная → подсказки → поиск → подгрузка → видео → канал → плейлист → назад → главная.
    ShellNav,
    /// 1.A3: поиск → видео 1 → перемотка → качество → полный экран → назад → видео 2 → главная (история)
    /// → повторный вход из истории (продолжение) → N переходов видео ↔ результаты (контроль памяти ≤ 10 МиБ).
    VideoFlow { leak_cycles: u32 },
    /// 5.1: видео со SponsorBlock/DeArrow/RYD → автопропуск + «Вернуть» → кнопка саморекламы → страница «Настройки».
    ExtrasFlow { video_id: String },
    /// 3.1: мастер cookies (шаги 1..5, 4 ошибочных файла, валидный импорт, удаление исходника, вкладки + напоминание, выход).
    CookiesFlow,
    /// 4.1: главная с подготовленным обновлением → полоса → «Что нового» → «Перезапустить».
    UpdateFlow,
}

/// Этапы живого сквозного самотеста (`--shell-selftest` и `--video-selftest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelftestStep {
    // 1.B3 (`--shell-selftest`)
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

    // 1.A3 (`--video-selftest`)
    VideoSearchSubmit,
    VideoSearchLoaded,
    Video1Play,
    Video1Seek,
    Video1QualityMenu,
    Video1QualitySwitch,
    Video1Fullscreen,
    Video1ExitFullscreen,
    VideoBackToSearchForSecond,
    Video2Play,
    VideoBackToSearchForHome,
    VideoHomeHistory,
    VideoResumeCheck,
    VideoLeakEnterSearch,
    VideoLeakOnSearch,
    VideoLeakInVideo,

    // 5.1 (`--extras-selftest`)
    ExtrasOpenVideo,
    ExtrasWaitVideo,
    ExtrasAutoSkip,
    ExtrasUndo,
    ExtrasSkipButton,
    ExtrasSettings,

    // 3.1 (`--cookies-selftest`)
    CookiesOpenWizard,
    CookiesWizardSteps,
    CookiesErrFormat,
    CookiesErrNoYoutube,
    CookiesErrNotSignedIn,
    CookiesErrExpired,
    CookiesImportValid,
    CookiesDeleteSource,
    CookiesHomeTabs,
    CookiesForget,

    // 4.1 (`--update-selftest`)
    UpdateWaitBanner,
    UpdateWhatsNew,
    UpdateApply,

    Done,
}

#[derive(Debug)]
struct SelftestInner {
    mode: SelftestMode,
    step: SelftestStep,
    ticks_in_step: u32,

    // Метрики 1.B3
    initial_search_count: usize,
    suggestions_count: usize,
    load_more_total: usize,
    channel_videos_count: usize,
    channel_playlists_count: usize,
    playlist_items_count: usize,

    // Метрики и состояние 1.A3
    video1: Option<VideoCard>,
    video2: Option<VideoCard>,
    video1_height: u32,
    video1_ws_mib: f64,
    video1_seek_pos: f64,
    video1_quality_switched: String,
    video1_switch_drift: f64,
    video1_fullscreen_ok: bool,
    video1_saved_pos: f64,
    video1_saved_dur: f64,
    video2_played: bool,
    history_progress_ok: bool,
    resume_expected_pos: f64,
    resume_actual_pos: f64,
    resume_ok: bool,
    peak_ws_mib: f64,

    // 10 переходов видео ↔ результаты
    leak_current_cycle: u32,
    leak_completed_cycles: u32,
    leak_video_ws: Vec<f64>,
    leak_video_commit: Vec<f64>,
    leak_search_ws: Vec<f64>,
    leak_search_commit: Vec<f64>,

    // Метрики 5.1 (`--extras-selftest`)
    extras_video_loaded: bool,
    extras_autoskip_ok: bool,
    extras_undo_ok: bool,
    extras_skip_button_ok: bool,
    extras_ryd_ok: bool,
    extras_dearrow_ok: bool,
    extras_settings_saved: bool,

    // Метрики 3.1 (`--cookies-selftest`)
    cookies_wizard_steps_ok: bool,
    cookies_errors_ok: [bool; 4],
    cookies_imported_ok: bool,
    cookies_deleted_ok: bool,
    cookies_home_tabs_ok: bool,
    cookies_expiry_warn_ok: bool,
    cookies_forgotten_ok: bool,
}

/// Необязательный драйвер живого самотеста 1.B3 / 1.A3 (в обычном режиме не создаётся — `Option::None`).
#[derive(Clone)]
pub struct LiveSelftest {
    inner: Arc<Mutex<SelftestInner>>,
}

impl LiveSelftest {
    pub fn new() -> Self {
        Self::with_mode(SelftestMode::ShellNav)
    }

    pub fn new_video_flow(leak_cycles: u32) -> Self {
        Self::with_mode(SelftestMode::VideoFlow { leak_cycles })
    }

    pub fn new_extras_flow(video_id: String) -> Self {
        Self::with_mode(SelftestMode::ExtrasFlow { video_id })
    }

    pub fn new_cookies_flow() -> Self {
        Self::with_mode(SelftestMode::CookiesFlow)
    }

    pub fn new_update_flow() -> Self {
        Self::with_mode(SelftestMode::UpdateFlow)
    }

    fn with_mode(mode: SelftestMode) -> Self {
        let initial_step = match &mode {
            SelftestMode::ShellNav => SelftestStep::HomeEmpty,
            SelftestMode::VideoFlow { .. } => SelftestStep::VideoSearchSubmit,
            SelftestMode::ExtrasFlow { .. } => SelftestStep::ExtrasOpenVideo,
            SelftestMode::CookiesFlow => SelftestStep::CookiesOpenWizard,
            SelftestMode::UpdateFlow => SelftestStep::UpdateWaitBanner,
        };
        Self {
            inner: Arc::new(Mutex::new(SelftestInner {
                mode,
                step: initial_step,
                ticks_in_step: 0,
                initial_search_count: 0,
                suggestions_count: 0,
                load_more_total: 0,
                channel_videos_count: 0,
                channel_playlists_count: 0,
                playlist_items_count: 0,
                video1: None,
                video2: None,
                video1_height: 0,
                video1_ws_mib: 0.0,
                video1_seek_pos: 0.0,
                video1_quality_switched: String::new(),
                video1_switch_drift: 0.0,
                video1_fullscreen_ok: false,
                video1_saved_pos: 0.0,
                video1_saved_dur: 0.0,
                video2_played: false,
                history_progress_ok: false,
                resume_expected_pos: 0.0,
                resume_actual_pos: 0.0,
                resume_ok: false,
                peak_ws_mib: 0.0,
                leak_current_cycle: 0,
                leak_completed_cycles: 0,
                leak_video_ws: Vec::new(),
                leak_video_commit: Vec::new(),
                leak_search_ws: Vec::new(),
                leak_search_commit: Vec::new(),
                extras_video_loaded: false,
                extras_autoskip_ok: false,
                extras_undo_ok: false,
                extras_skip_button_ok: false,
                extras_ryd_ok: false,
                extras_dearrow_ok: false,
                extras_settings_saved: false,
                cookies_wizard_steps_ok: false,
                cookies_errors_ok: [false; 4],
                cookies_imported_ok: false,
                cookies_deleted_ok: false,
                cookies_home_tabs_ok: false,
                cookies_expiry_warn_ok: false,
                cookies_forgotten_ok: false,
            })),
        }
    }

    pub fn mode(&self) -> SelftestMode {
        self.inner
            .lock()
            .map(|g| g.mode.clone())
            .unwrap_or(SelftestMode::ShellNav)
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

    // --- Методы 1.B3 ---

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

    // --- Методы 1.A3 (`--video-selftest`) ---

    pub fn set_video_pair(&self, v1: VideoCard, v2: VideoCard) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1 = Some(v1);
            g.video2 = Some(v2);
        }
    }

    pub fn video1_card(&self) -> Option<VideoCard> {
        self.inner.lock().ok().and_then(|g| g.video1.clone())
    }

    pub fn video2_card(&self) -> Option<VideoCard> {
        self.inner.lock().ok().and_then(|g| g.video2.clone())
    }

    pub fn record_video1_play(&self, height: u32, ws_mib: f64, peak_mib: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1_height = height;
            g.video1_ws_mib = ws_mib;
            if peak_mib > g.peak_ws_mib {
                g.peak_ws_mib = peak_mib;
            }
        }
    }

    pub fn record_video1_seek(&self, pos: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1_seek_pos = pos;
        }
    }

    pub fn record_video1_quality_switched(&self, label: String, drift: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1_quality_switched = label;
            g.video1_switch_drift = drift;
        }
    }

    pub fn record_video1_fullscreen(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1_fullscreen_ok = ok;
        }
    }

    pub fn record_video1_saved_pos(&self, _id: String, pos: f64, dur: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.video1_saved_pos = pos;
            g.video1_saved_dur = dur;
        }
    }

    pub fn video1_expected_resume_pos(&self) -> f64 {
        self.inner
            .lock()
            .map(|g| video::compute_resume_position(g.video1_saved_pos, g.video1_saved_dur))
            .unwrap_or(0.0)
    }

    pub fn record_video2_play(&self, ws_mib: f64, peak_mib: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.video2_played = true;
            if ws_mib > g.peak_ws_mib {
                g.peak_ws_mib = ws_mib;
            }
            if peak_mib > g.peak_ws_mib {
                g.peak_ws_mib = peak_mib;
            }
        }
    }

    pub fn record_history_progress_ok(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.history_progress_ok = ok;
        }
    }

    pub fn record_resume_check(&self, expected: f64, actual: f64, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.resume_expected_pos = expected;
            g.resume_actual_pos = actual;
            g.resume_ok = ok;
        }
    }

    pub fn leak_target_cycles(&self) -> u32 {
        match self.mode() {
            SelftestMode::VideoFlow { leak_cycles } => leak_cycles,
            _ => 0,
        }
    }

    pub fn leak_current_cycle(&self) -> u32 {
        self.inner.lock().map(|g| g.leak_current_cycle).unwrap_or(0)
    }

    pub fn leak_completed_cycles(&self) -> u32 {
        self.inner
            .lock()
            .map(|g| g.leak_completed_cycles)
            .unwrap_or(0)
    }

    pub fn begin_next_leak_cycle(&self) -> u32 {
        let Ok(mut g) = self.inner.lock() else {
            return 0;
        };
        g.leak_current_cycle = g.leak_current_cycle.saturating_add(1);
        g.leak_current_cycle
    }

    pub fn record_leak_video_sample(&self, ws_mib: f64, peak_mib: f64, commit_mib: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.leak_video_ws.push(ws_mib);
            g.leak_video_commit.push(commit_mib);
            g.leak_completed_cycles = g.leak_completed_cycles.saturating_add(1);
            if peak_mib > g.peak_ws_mib {
                g.peak_ws_mib = peak_mib;
            }
        }
    }

    pub fn record_leak_search_sample(&self, ws_mib: f64, commit_mib: f64) {
        if let Ok(mut g) = self.inner.lock() {
            g.leak_search_ws.push(ws_mib);
            g.leak_search_commit.push(commit_mib);
        }
    }

    pub fn finish_video_flow(&self) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if g.step == SelftestStep::Done {
            return;
        }
        g.step = SelftestStep::Done;

        let target_cycles = match g.mode {
            SelftestMode::VideoFlow { leak_cycles } => leak_cycles,
            _ => 0,
        };

        // Считаем рост памяти на одинаковых видео (нечётные vs нечётные, чётные vs чётные) и на экране поиска после `go_back`.
        let odd_ws: Vec<f64> = g
            .leak_video_ws
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == 0)
            .map(|(_, &v)| v)
            .collect();
        let even_ws: Vec<f64> = g
            .leak_video_ws
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == 1)
            .map(|(_, &v)| v)
            .collect();
        let odd_delta = odd_ws
            .first()
            .zip(odd_ws.last())
            .map(|(a, b)| b - a)
            .unwrap_or(0.0);
        let even_delta = even_ws
            .first()
            .zip(even_ws.last())
            .map(|(a, b)| b - a)
            .unwrap_or(0.0);
        let search_delta = g
            .leak_search_ws
            .first()
            .zip(g.leak_search_ws.last())
            .map(|(a, b)| b - a)
            .unwrap_or(0.0);
        let search_commit_delta = g
            .leak_search_commit
            .first()
            .zip(g.leak_search_commit.last())
            .map(|(a, b)| b - a)
            .unwrap_or(0.0);

        let (c_eng, c_src, c_buf, c_ext) = media::mse::live_mse_com_counts();
        let leak_pass = target_cycles == 0
            || (g.leak_completed_cycles >= target_cycles
                && odd_delta <= 10.0
                && even_delta <= 10.0
                && search_delta <= 10.0);
        let mem_250_pass = g.peak_ws_mib > 0.0 && g.peak_ws_mib <= 250.0;

        let resume_required =
            video::compute_resume_position(g.video1_saved_pos, g.video1_saved_dur) > 1.0;
        let flow_pass = g.video1_height > 0
            && g.video1_seek_pos >= 5.0
            && !g.video1_quality_switched.is_empty()
            && g.video1_fullscreen_ok
            && g.video2_played
            && g.history_progress_ok
            && (!resume_required || g.resume_ok)
            && mem_250_pass
            && leak_pass;

        platform::logging::info(&format!(
            "video_selftest_summary v1_h={} v1_ws={:.2} seek_pos={:.1} q_switched=\"{}\" q_drift={:.2} fs={} v2={} history_prog={} resume_ok={} ({:.1}->{:.1}) peak_ws={:.2} pass_250mib={}",
            g.video1_height,
            g.video1_ws_mib,
            g.video1_seek_pos,
            g.video1_quality_switched,
            g.video1_switch_drift,
            g.video1_fullscreen_ok,
            g.video2_played,
            g.history_progress_ok,
            g.resume_ok,
            g.resume_expected_pos,
            g.resume_actual_pos,
            g.peak_ws_mib,
            mem_250_pass
        ));
        if target_cycles > 0 {
            platform::logging::info(&format!(
                "video_leak_summary cycles={}/{} odd_ws_delta={:+.2} even_ws_delta={:+.2} search_ws_first={:.2} search_ws_last={:.2} search_ws_delta={:+.2} search_commit_delta={:+.2} live_com={}/{}/{}/{} pass_10mib={}",
                g.leak_completed_cycles,
                target_cycles,
                odd_delta,
                even_delta,
                g.leak_search_ws.first().copied().unwrap_or(0.0),
                g.leak_search_ws.last().copied().unwrap_or(0.0),
                search_delta,
                search_commit_delta,
                c_eng,
                c_src,
                c_buf,
                c_ext,
                leak_pass
            ));
        }

        if flow_pass {
            platform::logging::info("selftest_status=PASS");
        } else {
            platform::logging::warn("selftest_status=PARTIAL");
        }
    }

    // --- Методы 5.1 (`--extras-selftest`) ---

    pub fn extras_video_id(&self) -> Option<String> {
        match self.mode() {
            SelftestMode::ExtrasFlow { video_id } => Some(video_id),
            _ => None,
        }
    }

    pub fn record_extras_loaded(&self, ryd_ok: bool, dearrow_ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.extras_video_loaded = true;
            g.extras_ryd_ok = ryd_ok;
            g.extras_dearrow_ok = dearrow_ok;
        }
    }

    pub fn record_extras_autoskip(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.extras_autoskip_ok = ok;
        }
    }

    pub fn record_extras_undo(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.extras_undo_ok = ok;
        }
    }

    pub fn record_extras_skip_button(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.extras_skip_button_ok = ok;
        }
    }

    pub fn finish_extras_flow(&self, settings_saved: bool) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if g.step == SelftestStep::Done {
            return;
        }
        g.step = SelftestStep::Done;
        g.extras_settings_saved = settings_saved;
        let pass = g.extras_video_loaded
            && g.extras_autoskip_ok
            && g.extras_undo_ok
            && g.extras_skip_button_ok
            && g.extras_ryd_ok
            && g.extras_settings_saved;
        platform::logging::info(&format!(
            "extras_selftest_summary loaded={} autoskip={} undo={} skip_btn={} ryd={} dearrow={} settings_saved={}",
            g.extras_video_loaded,
            g.extras_autoskip_ok,
            g.extras_undo_ok,
            g.extras_skip_button_ok,
            g.extras_ryd_ok,
            g.extras_dearrow_ok,
            g.extras_settings_saved
        ));
        if pass {
            platform::logging::info("selftest_status=PASS");
        } else {
            platform::logging::warn("selftest_status=PARTIAL");
        }
    }

    // --- Методы 3.1 (`--cookies-selftest`) ---

    pub fn record_cookies_wizard_steps(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.cookies_wizard_steps_ok = ok;
        }
    }

    pub fn record_cookies_error_check(&self, idx: usize, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(slot) = g.cookies_errors_ok.get_mut(idx) {
                *slot = ok;
            }
        }
    }

    pub fn record_cookies_imported(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.cookies_imported_ok = ok;
        }
    }

    pub fn record_cookies_deleted(&self, ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.cookies_deleted_ok = ok;
        }
    }

    pub fn record_cookies_home(&self, tabs_ok: bool, warn_ok: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.cookies_home_tabs_ok = tabs_ok;
            g.cookies_expiry_warn_ok = warn_ok;
        }
    }

    pub fn finish_cookies_flow(&self, forgotten_ok: bool) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if g.step == SelftestStep::Done {
            return;
        }
        g.step = SelftestStep::Done;
        g.cookies_forgotten_ok = forgotten_ok;
        let errs_all = g.cookies_errors_ok.iter().all(|&b| b);
        let pass = g.cookies_wizard_steps_ok
            && errs_all
            && g.cookies_imported_ok
            && g.cookies_deleted_ok
            && g.cookies_home_tabs_ok
            && g.cookies_expiry_warn_ok
            && g.cookies_forgotten_ok;
        platform::logging::info(&format!(
            "cookies_selftest_summary steps={} errs={:?} imported={} deleted={} tabs={} warn={} forgotten={}",
            g.cookies_wizard_steps_ok,
            g.cookies_errors_ok,
            g.cookies_imported_ok,
            g.cookies_deleted_ok,
            g.cookies_home_tabs_ok,
            g.cookies_expiry_warn_ok,
            g.cookies_forgotten_ok
        ));
        if pass {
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
