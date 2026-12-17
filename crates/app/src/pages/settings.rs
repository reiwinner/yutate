//! Страница «Настройки» (задачи 5.1 и 4.1, панель команд → «Настройки»):
//! - Подписки без входа: число каналов и «Импортировать…» (Google Takeout `subscriptions.csv` или OPML);
//! - Обновления клиента: «Проверять обновления автоматически», «Получать предварительные версии», «Проверить сейчас» (4.1);
//! - SponsorBlock: общий переключатель и режим по каждой из 9 категорий (Автопропуск / Кнопка / Отметка / Выкл.);
//! - DeArrow: замена кликбейтных названий от сообщества (вкл/выкл);
//! - Return YouTube Dislike: оценка числа дизлайков и полоска соотношения (вкл/выкл);
//! - каждое изменение немедленно сохраняется в `<папка exe>\data\settings.json` через `services::save_settings_async`.
//!
//! Без `unsafe`; UI-поток не блокируется.

use metro_ui::widgets::ProgressRing;
use metro_ui::{
    AppMessage, Color, InputEvent, Key, Page, PageContext, Point, PointerButton, Rect,
    RenderContext, Size, Strings, TextAlign, TextStyle,
};
use updater::app_update::ReleaseInfo;
use yt_core::extras::sponsorblock::{Category, SkipMode, SponsorSettings};
use yt_core::settings::Settings;
use yt_core::ChannelRef;

/// Результат выбора и разбора файла подписок (фоновый поток диалога).
/// `Ok(None)` — пользователь закрыл диалог.
struct SubsFilePicked(Result<Option<Vec<ChannelRef>>, String>);

/// Предел размера файла подписок (Takeout с 1000 каналов — около 100 КБ).
const SUBS_FILE_MAX_BYTES: u64 = 4 * 1024 * 1024;

use crate::pages::{page_left_margin, LiveSelftest, SelftestStep};
use crate::services::{self, AppUpdateApplyReply, AppUpdateReply, SettingsSaved};

const TOGGLE_W: f32 = 128.0;
const TOGGLE_H: f32 = 40.0;
const CAT_ROW_H: f32 = 52.0;
const CAT_GAP: f32 = 8.0;
const SCROLLBAR_W: f32 = 5.0;
const SELFTEST_TIMER_ID: u32 = 206;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsHit {
    ImportSubs,
    ToggleAutoUpdate,
    TogglePrerelease,
    CheckUpdateNow,
    RestartUpdate,
    ToggleSponsorBlock,
    ToggleDeArrow,
    ToggleDislikes,
    CategoryMode(usize, SkipMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateCheckUi {
    Idle,
    Checking,
    UpToDate,
    Ready,
    ReadOnly,
    Failed,
    Applying,
}

/// Читает сохранённый режим категории независимо от общего флага `enabled`.
pub fn raw_category_mode(sb: &SponsorSettings, cat: Category) -> SkipMode {
    let mut probe = sb.clone();
    probe.enabled = true;
    probe.mode(cat)
}

/// Преобразует 0xRRGGBB из `Category::color()` в `metro_ui::Color`.
pub fn rgb_u32_to_color(rgb: u32) -> Color {
    Color::from_rgb_u8(
        ((rgb >> 16) & 0xFF) as u8,
        ((rgb >> 8) & 0xFF) as u8,
        (rgb & 0xFF) as u8,
    )
}

/// Доступные режимы для конкретной категории: «Самое интересное» — точка на дорожке (Отметка / Выкл.).
fn modes_for_category(cat: Category) -> &'static [SkipMode] {
    if cat == Category::Highlight {
        &[SkipMode::MarkOnly, SkipMode::Off]
    } else {
        &[
            SkipMode::Auto,
            SkipMode::Button,
            SkipMode::MarkOnly,
            SkipMode::Off,
        ]
    }
}

pub struct SettingsPage {
    settings: Settings,
    size: Size,
    scroll_y: f32,
    max_scroll_y: f32,
    content_height: f32,
    drag: Option<(u32, f32, f32)>,
    hovered: Option<SettingsHit>,
    pressed: Option<(SettingsHit, u32)>,

    // Кешированные прямоугольники интерактивных элементов (в координатах контента, до вычета `scroll_y`).
    col_x: f32,
    col_w: f32,
    updates_heading_y: f32,
    auto_update_card_rect: Rect,
    auto_update_toggle_rect: Rect,
    prerelease_card_rect: Rect,
    prerelease_toggle_rect: Rect,
    update_action_card_rect: Rect,
    check_now_rect: Rect,
    restart_update_rect: Rect,
    update_ring: ProgressRing,
    update_ui: UpdateCheckUi,
    ready_update: Option<ReleaseInfo>,

    subs_heading_y: f32,
    subs_card_rect: Rect,
    import_subs_rect: Rect,
    subs_count: usize,
    import_busy: bool,
    import_status: String,
    str_section_subs: String,
    str_subs_count_prefix: String,
    str_subs_import_desc: String,
    str_subs_import_button: String,
    str_subs_import_dialog: String,
    str_subs_import_filter: String,
    str_subs_import_done: String,
    str_subs_import_none: String,
    str_subs_import_failed: String,

    community_heading_y: f32,
    dearrow_card_rect: Rect,
    dearrow_toggle_rect: Rect,
    ryd_card_rect: Rect,
    ryd_toggle_rect: Rect,
    sb_card_rect: Rect,
    sb_toggle_rect: Rect,
    sb_cats_heading_y: f32,
    cat_row_rects: Vec<Rect>,
    cat_mode_rects: Vec<Vec<(SkipMode, Rect)>>,

    // Локализованные строки.
    title: String,
    str_version_label: String,
    str_section_updates: String,
    str_auto_update_title: String,
    str_auto_update_desc: String,
    str_prerelease_title: String,
    str_prerelease_desc: String,
    str_check_now_button: String,
    str_restart_button: String,
    str_applying_label: String,
    str_update_checking: String,
    str_update_up_to_date: String,
    str_update_ready_prefix: String,
    str_update_readonly: String,
    str_update_failed: String,
    str_section_community: String,
    str_dearrow_title: String,
    str_dearrow_desc: String,
    str_ryd_title: String,
    str_ryd_desc: String,
    str_sb_title: String,
    str_sb_desc: String,
    str_sb_categories_heading: String,
    str_mode_auto: String,
    str_mode_button: String,
    str_mode_mark: String,
    str_mode_off: String,
    str_toggle_on: String,
    str_toggle_off: String,
    cat_names: Vec<String>,

    selftest: Option<LiveSelftest>,
    selftest_logged_view: bool,
    selftest_toggled: bool,
    selftest_saved: bool,
    selftest_saved_tick: Option<u32>,
}

impl SettingsPage {
    pub fn new(s: &Strings) -> Self {
        Self::with_selftest(s, None)
    }

    pub fn with_selftest(s: &Strings, selftest: Option<LiveSelftest>) -> Self {
        let mut page = Self {
            settings: services::settings().clone(),
            size: Size::default(),
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            content_height: 0.0,
            drag: None,
            hovered: None,
            pressed: None,
            col_x: 120.0,
            col_w: 800.0,
            updates_heading_y: 8.0,
            auto_update_card_rect: Rect::default(),
            auto_update_toggle_rect: Rect::default(),
            prerelease_card_rect: Rect::default(),
            prerelease_toggle_rect: Rect::default(),
            update_action_card_rect: Rect::default(),
            check_now_rect: Rect::default(),
            restart_update_rect: Rect::default(),
            update_ring: ProgressRing::new(false),
            update_ui: UpdateCheckUi::Idle,
            ready_update: None,
            subs_heading_y: 0.0,
            subs_card_rect: Rect::default(),
            import_subs_rect: Rect::default(),
            subs_count: 0,
            import_busy: false,
            import_status: String::new(),
            str_section_subs: String::new(),
            str_subs_count_prefix: String::new(),
            str_subs_import_desc: String::new(),
            str_subs_import_button: String::new(),
            str_subs_import_dialog: String::new(),
            str_subs_import_filter: String::new(),
            str_subs_import_done: String::new(),
            str_subs_import_none: String::new(),
            str_subs_import_failed: String::new(),
            community_heading_y: 0.0,
            dearrow_card_rect: Rect::default(),
            dearrow_toggle_rect: Rect::default(),
            ryd_card_rect: Rect::default(),
            ryd_toggle_rect: Rect::default(),
            sb_card_rect: Rect::default(),
            sb_toggle_rect: Rect::default(),
            sb_cats_heading_y: 0.0,
            cat_row_rects: Vec::new(),
            cat_mode_rects: Vec::new(),
            title: String::new(),
            str_version_label: String::new(),
            str_section_updates: String::new(),
            str_auto_update_title: String::new(),
            str_auto_update_desc: String::new(),
            str_prerelease_title: String::new(),
            str_prerelease_desc: String::new(),
            str_check_now_button: String::new(),
            str_restart_button: String::new(),
            str_applying_label: String::new(),
            str_update_checking: String::new(),
            str_update_up_to_date: String::new(),
            str_update_ready_prefix: String::new(),
            str_update_readonly: String::new(),
            str_update_failed: String::new(),
            str_section_community: String::new(),
            str_dearrow_title: String::new(),
            str_dearrow_desc: String::new(),
            str_ryd_title: String::new(),
            str_ryd_desc: String::new(),
            str_sb_title: String::new(),
            str_sb_desc: String::new(),
            str_sb_categories_heading: String::new(),
            str_mode_auto: String::new(),
            str_mode_button: String::new(),
            str_mode_mark: String::new(),
            str_mode_off: String::new(),
            str_toggle_on: String::new(),
            str_toggle_off: String::new(),
            cat_names: Vec::new(),
            selftest,
            selftest_logged_view: false,
            selftest_toggled: false,
            selftest_saved: false,
            selftest_saved_tick: None,
        };
        page.sync_strings(s);
        page
    }

    fn sync_strings(&mut self, s: &Strings) {
        self.title = s.settings_title.to_string();
        self.str_section_subs = s.settings_section_subs.to_string();
        self.str_subs_count_prefix = s.settings_subs_count_prefix.to_string();
        self.str_subs_import_desc = s.settings_subs_import_desc.to_string();
        self.str_subs_import_button = s.settings_subs_import_button.to_string();
        self.str_subs_import_dialog = s.settings_subs_import_dialog.to_string();
        self.str_subs_import_filter = s.settings_subs_import_filter.to_string();
        self.str_subs_import_done = s.settings_subs_import_done.to_string();
        self.str_subs_import_none = s.settings_subs_import_none.to_string();
        self.str_subs_import_failed = s.settings_subs_import_failed.to_string();
        self.str_version_label = s.version_label.to_string();
        self.str_section_updates = s.settings_section_updates.to_string();
        self.str_auto_update_title = s.settings_auto_update_title.to_string();
        self.str_auto_update_desc = s.settings_auto_update_desc.to_string();
        self.str_prerelease_title = s.settings_prerelease_title.to_string();
        self.str_prerelease_desc = s.settings_prerelease_desc.to_string();
        self.str_check_now_button = s.settings_check_now_button.to_string();
        self.str_restart_button = s.update_restart_button.to_string();
        self.str_applying_label = s.update_applying_label.to_string();
        self.str_update_checking = s.settings_update_checking.to_string();
        self.str_update_up_to_date = s.settings_update_up_to_date.to_string();
        self.str_update_ready_prefix = s.settings_update_ready_prefix.to_string();
        self.str_update_readonly = s.settings_update_readonly.to_string();
        self.str_update_failed = s.settings_update_failed.to_string();
        self.str_section_community = s.settings_section_community.to_string();
        self.str_dearrow_title = s.settings_dearrow_title.to_string();
        self.str_dearrow_desc = s.settings_dearrow_desc.to_string();
        self.str_ryd_title = s.settings_ryd_title.to_string();
        self.str_ryd_desc = s.settings_ryd_desc.to_string();
        self.str_sb_title = s.settings_sb_title.to_string();
        self.str_sb_desc = s.settings_sb_desc.to_string();
        self.str_sb_categories_heading = s.settings_sb_categories_heading.to_string();
        self.str_mode_auto = s.settings_mode_auto.to_string();
        self.str_mode_button = s.settings_mode_button.to_string();
        self.str_mode_mark = s.settings_mode_mark.to_string();
        self.str_mode_off = s.settings_mode_off.to_string();
        self.str_toggle_on = s.settings_toggle_on.to_string();
        self.str_toggle_off = s.settings_toggle_off.to_string();
        self.cat_names = Category::ALL
            .iter()
            .map(|c| s.sponsor_category_name(c.l10n_key()).to_string())
            .collect();
    }

    fn mode_label(&self, m: SkipMode) -> &str {
        match m {
            SkipMode::Auto => &self.str_mode_auto,
            SkipMode::Button => &self.str_mode_button,
            SkipMode::MarkOnly => &self.str_mode_mark,
            SkipMode::Off => &self.str_mode_off,
        }
    }

    fn recalc_layout(&mut self) {
        let left = page_left_margin(self.size.width);
        let right_pad = 48.0;
        self.col_x = left;
        self.col_w = (self.size.width - left - right_pad).clamp(480.0, 960.0);

        let mut y = 8.0;

        // Раздел «Подписки» (без входа): число каналов и импорт.
        self.subs_heading_y = y;
        y += 40.0;
        let subs_card_h = 96.0;
        self.subs_card_rect = Rect::new(self.col_x, y, self.col_w, subs_card_h);
        let import_w = 186.0;
        self.import_subs_rect = Rect::new(
            self.subs_card_rect.right() - import_w - 18.0,
            y + (subs_card_h - 40.0) * 0.5,
            import_w,
            40.0,
        );
        y += subs_card_h + 24.0;

        // Раздел «Обновления» (4.1).
        self.updates_heading_y = y;
        y += 40.0;

        let upd_card_h = 74.0;
        self.auto_update_card_rect = Rect::new(self.col_x, y, self.col_w, upd_card_h);
        self.auto_update_toggle_rect = Rect::new(
            self.auto_update_card_rect.right() - TOGGLE_W - 18.0,
            y + (upd_card_h - TOGGLE_H) * 0.5,
            TOGGLE_W,
            TOGGLE_H,
        );
        y += upd_card_h + 10.0;

        self.prerelease_card_rect = Rect::new(self.col_x, y, self.col_w, upd_card_h);
        self.prerelease_toggle_rect = Rect::new(
            self.prerelease_card_rect.right() - TOGGLE_W - 18.0,
            y + (upd_card_h - TOGGLE_H) * 0.5,
            TOGGLE_W,
            TOGGLE_H,
        );
        y += upd_card_h + 10.0;

        let act_card_h = 66.0;
        self.update_action_card_rect = Rect::new(self.col_x, y, self.col_w, act_card_h);
        let btn_h = 40.0;
        let btn_y = y + (act_card_h - btn_h) * 0.5;
        let check_w = 186.0;
        if self.ready_update.is_some() {
            let restart_w = 166.0;
            self.restart_update_rect = Rect::new(
                self.update_action_card_rect.right() - restart_w - 18.0,
                btn_y,
                restart_w,
                btn_h,
            );
            self.check_now_rect = Rect::new(
                self.restart_update_rect.x - check_w - 10.0,
                btn_y,
                check_w,
                btn_h,
            );
        } else {
            self.restart_update_rect = Rect::default();
            self.check_now_rect = Rect::new(
                self.update_action_card_rect.right() - check_w - 18.0,
                btn_y,
                check_w,
                btn_h,
            );
        }
        y += act_card_h + 24.0;

        // Заголовок раздела «Дополнения сообщества» (5.1).
        self.community_heading_y = y;
        y += 42.0;

        // 1. DeArrow
        let card_h = 84.0;
        self.dearrow_card_rect = Rect::new(self.col_x, y, self.col_w, card_h);
        self.dearrow_toggle_rect = Rect::new(
            self.dearrow_card_rect.right() - TOGGLE_W - 18.0,
            y + (card_h - TOGGLE_H) * 0.5,
            TOGGLE_W,
            TOGGLE_H,
        );
        y += card_h + 12.0;

        // 2. Return YouTube Dislike
        self.ryd_card_rect = Rect::new(self.col_x, y, self.col_w, card_h);
        self.ryd_toggle_rect = Rect::new(
            self.ryd_card_rect.right() - TOGGLE_W - 18.0,
            y + (card_h - TOGGLE_H) * 0.5,
            TOGGLE_W,
            TOGGLE_H,
        );
        y += card_h + 18.0;

        // 3. SponsorBlock
        let sb_header_h = 86.0;
        self.sb_card_rect = Rect::new(self.col_x, y, self.col_w, sb_header_h);
        self.sb_toggle_rect = Rect::new(
            self.sb_card_rect.right() - TOGGLE_W - 18.0,
            y + (sb_header_h - TOGGLE_H) * 0.5,
            TOGGLE_W,
            TOGGLE_H,
        );
        y += sb_header_h + 16.0;

        self.sb_cats_heading_y = y;
        y += 30.0;

        // 9 категорий SponsorBlock.
        self.cat_row_rects.clear();
        self.cat_mode_rects.clear();
        let seg_area_w = (self.col_w * 0.54).clamp(320.0, 480.0);
        let seg_gap = 6.0;
        let seg_w = (seg_area_w - seg_gap * 3.0) / 4.0;
        let seg_h = 40.0;

        for cat in Category::ALL {
            let row_rect = Rect::new(self.col_x, y, self.col_w, CAT_ROW_H);
            self.cat_row_rects.push(row_rect);

            let modes = modes_for_category(cat);
            let mut mode_rects = Vec::with_capacity(modes.len());
            let total_w =
                modes.len() as f32 * seg_w + modes.len().saturating_sub(1) as f32 * seg_gap;
            let start_x = row_rect.right() - 14.0 - total_w;
            let btn_y = y + (CAT_ROW_H - seg_h) * 0.5;
            for (i, &m) in modes.iter().enumerate() {
                let bx = start_x + i as f32 * (seg_w + seg_gap);
                mode_rects.push((m, Rect::new(bx, btn_y, seg_w, seg_h)));
            }
            self.cat_mode_rects.push(mode_rects);
            y += CAT_ROW_H + CAT_GAP;
        }

        self.content_height = y + 28.0;
        self.max_scroll_y = (self.content_height - self.size.height).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y);
    }

    fn hit_test(&self, page_pos: Point) -> Option<SettingsHit> {
        let content_pos = Point::new(page_pos.x, page_pos.y + self.scroll_y);
        if !self.import_busy && self.import_subs_rect.contains(content_pos) {
            return Some(SettingsHit::ImportSubs);
        }
        if self.auto_update_toggle_rect.contains(content_pos) {
            return Some(SettingsHit::ToggleAutoUpdate);
        }
        if self.prerelease_toggle_rect.contains(content_pos) {
            return Some(SettingsHit::TogglePrerelease);
        }
        if self.check_now_rect.contains(content_pos)
            && !matches!(
                self.update_ui,
                UpdateCheckUi::Checking | UpdateCheckUi::Applying
            )
        {
            return Some(SettingsHit::CheckUpdateNow);
        }
        if self.ready_update.is_some()
            && self.restart_update_rect.contains(content_pos)
            && self.update_ui != UpdateCheckUi::Applying
        {
            return Some(SettingsHit::RestartUpdate);
        }
        if self.dearrow_toggle_rect.contains(content_pos) {
            return Some(SettingsHit::ToggleDeArrow);
        }
        if self.ryd_toggle_rect.contains(content_pos) {
            return Some(SettingsHit::ToggleDislikes);
        }
        if self.sb_toggle_rect.contains(content_pos) {
            return Some(SettingsHit::ToggleSponsorBlock);
        }
        if self.settings.sponsorblock.enabled {
            for (cat_idx, btns) in self.cat_mode_rects.iter().enumerate() {
                for &(mode, rect) in btns {
                    if rect.contains(content_pos) {
                        return Some(SettingsHit::CategoryMode(cat_idx, mode));
                    }
                }
            }
        }
        None
    }

    /// Стандартный диалог открытия файла в отдельном потоке; там же чтение и разбор.
    fn start_import_subs(&mut self, ctx: &mut PageContext<'_>) {
        if self.import_busy {
            return;
        }
        self.import_busy = true;
        self.import_status.clear();
        let title = self.str_subs_import_dialog.clone();
        let filter = self.str_subs_import_filter.clone();
        let filter_all = ctx.strings().cookies_dialog_filter_all.to_string();
        let sender = ctx.message_sender();
        std::thread::spawn(move || {
            let init_dir = platform::file_dialog::default_downloads_dir();
            let filters = [
                (filter.as_str(), "*.csv;*.opml;*.xml"),
                (filter_all.as_str(), "*.*"),
            ];
            let res =
                platform::file_dialog::open_file_dialog(&title, &filters, init_dir.as_deref())
                    .and_then(|picked| match picked {
                        None => Ok(None),
                        Some(path) => {
                            let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
                            if len > SUBS_FILE_MAX_BYTES {
                                return Err(format!("file too large: {len} bytes"));
                            }
                            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                            let text = String::from_utf8_lossy(&bytes);
                            Ok(Some(yt_core::local_subs::parse_import(&text)))
                        }
                    });
            let _ = sender.send(AppMessage::custom(SubsFilePicked(res)));
        });
        ctx.request_redraw();
    }

    fn finish_import_subs(
        &mut self,
        ctx: &mut PageContext<'_>,
        res: &Result<Option<Vec<ChannelRef>>, String>,
    ) {
        self.import_busy = false;
        match res {
            Ok(None) => {}
            Ok(Some(chans)) if chans.is_empty() => {
                self.import_status = self.str_subs_import_none.clone();
                platform::logging::warn("subs import: no channels in file");
            }
            Ok(Some(chans)) => {
                let found = chans.len();
                let added = {
                    let mut subs = services::local_subs();
                    let n = subs.import(chans.clone(), yt_core::auth::now_unix());
                    self.subs_count = subs.len();
                    n
                };
                services::invalidate_subscription_feed_cache();
                services::save_local_subs_async(ctx);
                self.import_status = format!("{} {added}", self.str_subs_import_done);
                platform::logging::info(&format!(
                    "subs import: found={found} added={added} total={}",
                    self.subs_count
                ));
            }
            Err(e) => {
                self.import_status = self.str_subs_import_failed.clone();
                platform::logging::warn(&format!("subs import failed: {e}"));
            }
        }
        ctx.request_redraw();
    }

    fn apply_hit(&mut self, ctx: &mut PageContext<'_>, hit: SettingsHit) {
        match hit {
            SettingsHit::ImportSubs => {
                self.start_import_subs(ctx);
                return;
            }
            SettingsHit::ToggleAutoUpdate => {
                self.settings.auto_update = !self.settings.auto_update;
            }
            SettingsHit::TogglePrerelease => {
                self.settings.prerelease_updates = !self.settings.prerelease_updates;
            }
            SettingsHit::CheckUpdateNow => {
                self.update_ui = UpdateCheckUi::Checking;
                self.update_ring.set_active(true);
                services::maybe_check_app_update(ctx, true);
                ctx.set_animating(true);
                ctx.request_redraw();
                return;
            }
            SettingsHit::RestartUpdate => {
                self.update_ui = UpdateCheckUi::Applying;
                self.update_ring.set_active(true);
                services::apply_app_update_async(ctx);
                ctx.set_animating(true);
                ctx.request_redraw();
                return;
            }
            SettingsHit::ToggleDeArrow => {
                self.settings.dearrow_titles = !self.settings.dearrow_titles;
            }
            SettingsHit::ToggleDislikes => {
                self.settings.show_dislikes = !self.settings.show_dislikes;
            }
            SettingsHit::ToggleSponsorBlock => {
                self.settings.sponsorblock.enabled = !self.settings.sponsorblock.enabled;
            }
            SettingsHit::CategoryMode(idx, mode) => {
                if let Some(&cat) = Category::ALL.get(idx) {
                    self.settings.sponsorblock.set(cat, mode);
                }
            }
        }
        {
            // Громкость и язык субтитров меняет плеер, а не эта страница: не затираем их старой копией.
            let mut global = services::settings();
            self.settings.volume = global.volume;
            self.settings.captions_lang = global.captions_lang.clone();
            *global = self.settings.clone();
        }
        services::save_settings_async(ctx);
        platform::logging::info(&format!(
            "settings_updated auto_update={} prerelease={} sb_enabled={} dearrow={} dislikes={}",
            self.settings.auto_update,
            self.settings.prerelease_updates,
            self.settings.sponsorblock.enabled,
            self.settings.dearrow_titles,
            self.settings.show_dislikes
        ));
        ctx.request_redraw();
    }

    fn render_flat_button(
        &self,
        ctx: &mut RenderContext<'_>,
        raw_rect: Rect,
        label: &str,
        accent: bool,
        enabled: bool,
        hit_id: SettingsHit,
    ) {
        let theme = *ctx.theme();
        let r = Rect::new(
            raw_rect.x,
            raw_rect.y - self.scroll_y,
            raw_rect.width,
            raw_rect.height,
        );
        if r.is_empty() {
            return;
        }
        let hov = enabled && self.hovered == Some(hit_id);
        let prs = enabled && matches!(self.pressed, Some((h, _)) if h == hit_id);
        let bg = if !enabled {
            theme.surface.with_alpha(0.55)
        } else if accent {
            if prs || hov {
                theme.accent_hover
            } else {
                theme.accent
            }
        } else if prs {
            theme.accent
        } else if hov {
            theme.card_hover
        } else {
            theme.surface
        };
        let border = if !enabled {
            theme.border.with_alpha(0.4)
        } else if accent || hov || prs {
            theme.accent
        } else {
            theme.border_strong
        };
        let fg = if !enabled {
            theme.text_secondary.with_alpha(0.6)
        } else if accent || prs {
            theme.accent_text
        } else {
            theme.text_primary
        };
        ctx.fill_rect(r, bg);
        ctx.stroke_rect(r, border, if accent { 2.0 } else { 1.5 });
        ctx.draw_text(
            label,
            Rect::new(
                r.x + 8.0,
                r.y + (r.height - 20.0) * 0.5,
                (r.width - 16.0).max(20.0),
                20.0,
            ),
            TextStyle::BodyStrong,
            fg,
            TextAlign::Center,
            false,
        );
    }

    fn render_toggle_card(
        &self,
        ctx: &mut RenderContext<'_>,
        card: Rect,
        toggle: Rect,
        text: (&str, &str),
        on: bool,
        hit_id: SettingsHit,
    ) {
        let (title, desc) = text;
        let theme = *ctx.theme();
        let shift = |r: Rect| Rect::new(r.x, r.y - self.scroll_y, r.width, r.height);
        let c = shift(card);
        let t = shift(toggle);

        ctx.fill_rect(c, theme.card);
        ctx.stroke_rect(c, theme.border.with_alpha(0.6), 1.0);

        let text_w = (t.x - c.x - 32.0).max(120.0);
        ctx.draw_text(
            title,
            Rect::new(c.x + 18.0, c.y + 12.0, text_w, 24.0),
            TextStyle::Subheading,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        ctx.draw_text(
            desc,
            Rect::new(c.x + 18.0, c.y + 39.0, text_w, 38.0),
            TextStyle::Small,
            theme.text_secondary,
            TextAlign::Leading,
            true,
        );

        let hovered = self.hovered == Some(hit_id);
        let pressed = matches!(self.pressed, Some((h, _)) if h == hit_id);

        // Переключатель в стиле Windows 8.1 Modern UI (текст + плоский тумблер).
        let pill_w = 54.0;
        let pill_h = 24.0;
        let pill_x = t.right() - pill_w;
        let pill_y = t.y + (t.height - pill_h) * 0.5;
        let pill = Rect::new(pill_x, pill_y, pill_w, pill_h);

        let label = if on {
            &self.str_toggle_on
        } else {
            &self.str_toggle_off
        };
        ctx.draw_text(
            label,
            Rect::new(t.x, t.y + 9.0, (pill_x - t.x - 10.0).max(32.0), 22.0),
            TextStyle::BodyStrong,
            if on {
                theme.text_primary
            } else {
                theme.text_secondary
            },
            TextAlign::Trailing,
            false,
        );

        let track_bg = if pressed {
            theme.accent_hover
        } else if on {
            if hovered {
                theme.accent_hover
            } else {
                theme.accent
            }
        } else if hovered {
            theme.card_hover
        } else {
            theme.surface
        };
        ctx.fill_rect(pill, track_bg);
        ctx.stroke_rect(
            pill,
            if on || hovered {
                theme.accent
            } else {
                theme.border_strong
            },
            2.0,
        );

        let knob_w = 14.0;
        let knob_h = pill_h - 6.0;
        let knob_x = if on {
            pill.right() - knob_w - 3.0
        } else {
            pill.x + 3.0
        };
        ctx.fill_rect(
            Rect::new(knob_x, pill.y + 3.0, knob_w, knob_h),
            if on { Color::WHITE } else { theme.text_primary },
        );
    }
}

impl Page for SettingsPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn is_settings_page(&self) -> bool {
        true
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        self.sync_strings(ctx.strings());
        self.settings = services::settings().clone();
        self.subs_count = services::local_subs().len();
        if let Some(rel) = services::ready_app_update() {
            self.ready_update = Some(rel);
            if !matches!(
                self.update_ui,
                UpdateCheckUi::Checking | UpdateCheckUi::Applying
            ) {
                self.update_ui = UpdateCheckUi::Ready;
            }
        }
        platform::logging::info(&format!(
            "settings_page entered auto_update={} prerelease={} sb_enabled={} dearrow={} dislikes={} intro={:?}",
            self.settings.auto_update,
            self.settings.prerelease_updates,
            self.settings.sponsorblock.enabled,
            self.settings.dearrow_titles,
            self.settings.show_dislikes,
            raw_category_mode(&self.settings.sponsorblock, Category::Intro),
        ));
        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {
        self.drag = None;
        self.pressed = None;
    }

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        self.recalc_layout();
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let shift_y = |y: f32| y - self.scroll_y;

        ctx.push_clip(Rect::new(0.0, 0.0, self.size.width, self.size.height));

        // 00. Раздел «Подписки» (без входа).
        ctx.draw_text(
            &self.str_section_subs,
            Rect::new(self.col_x, shift_y(self.subs_heading_y), self.col_w, 32.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        {
            let c = self.subs_card_rect;
            let card = Rect::new(c.x, shift_y(c.y), c.width, c.height);
            ctx.fill_rect(card, theme.card);
            ctx.stroke_rect(card, theme.border.with_alpha(0.6), 1.0);
            let text_w = (self.import_subs_rect.x - card.x - 32.0).max(160.0);
            let head = if self.import_status.is_empty() {
                format!("{} {}", self.str_subs_count_prefix, self.subs_count)
            } else {
                format!(
                    "{} {} · {}",
                    self.str_subs_count_prefix, self.subs_count, self.import_status
                )
            };
            ctx.draw_text(
                &head,
                Rect::new(card.x + 18.0, card.y + 12.0, text_w, 24.0),
                TextStyle::BodyStrong,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
            ctx.draw_text(
                &self.str_subs_import_desc,
                Rect::new(card.x + 18.0, card.y + 40.0, text_w, 50.0),
                TextStyle::Small,
                theme.text_secondary,
                TextAlign::Leading,
                true,
            );
            self.render_flat_button(
                ctx,
                self.import_subs_rect,
                &self.str_subs_import_button,
                false,
                !self.import_busy,
                SettingsHit::ImportSubs,
            );
        }

        // 0. Раздел «Обновления» (4.1).
        ctx.draw_text(
            &self.str_section_updates,
            Rect::new(
                self.col_x,
                shift_y(self.updates_heading_y),
                self.col_w,
                32.0,
            ),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        self.render_toggle_card(
            ctx,
            self.auto_update_card_rect,
            self.auto_update_toggle_rect,
            (&self.str_auto_update_title, &self.str_auto_update_desc),
            self.settings.auto_update,
            SettingsHit::ToggleAutoUpdate,
        );
        self.render_toggle_card(
            ctx,
            self.prerelease_card_rect,
            self.prerelease_toggle_rect,
            (&self.str_prerelease_title, &self.str_prerelease_desc),
            self.settings.prerelease_updates,
            SettingsHit::TogglePrerelease,
        );

        let act_card = Rect::new(
            self.update_action_card_rect.x,
            shift_y(self.update_action_card_rect.y),
            self.update_action_card_rect.width,
            self.update_action_card_rect.height,
        );
        ctx.fill_rect(act_card, theme.card);
        ctx.stroke_rect(act_card, theme.border.with_alpha(0.6), 1.0);

        let left_buttons_x = self.check_now_rect.x;
        let info_w = (left_buttons_x - act_card.x - 28.0).max(140.0);
        let version_line = format!("{} {}", self.str_version_label, crate::APP_VERSION);
        ctx.draw_text(
            &version_line,
            Rect::new(act_card.x + 18.0, act_card.y + 10.0, info_w, 22.0),
            TextStyle::BodyStrong,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        let status_line = match self.update_ui {
            UpdateCheckUi::Idle => String::new(),
            UpdateCheckUi::Checking => self.str_update_checking.clone(),
            UpdateCheckUi::UpToDate => self.str_update_up_to_date.clone(),
            UpdateCheckUi::Ready => {
                if let Some(rel) = &self.ready_update {
                    format!("{} {}", self.str_update_ready_prefix, rel.version)
                } else {
                    self.str_update_up_to_date.clone()
                }
            }
            UpdateCheckUi::ReadOnly => self.str_update_readonly.clone(),
            UpdateCheckUi::Failed => self.str_update_failed.clone(),
            UpdateCheckUi::Applying => self.str_applying_label.clone(),
        };
        if !status_line.is_empty() {
            let mut sx = act_card.x + 18.0;
            if matches!(
                self.update_ui,
                UpdateCheckUi::Checking | UpdateCheckUi::Applying
            ) {
                self.update_ring
                    .set_rect(Rect::new(sx, act_card.y + 36.0, 18.0, 18.0));
                self.update_ring.render(ctx);
                sx += 26.0;
            }
            let status_color = match self.update_ui {
                UpdateCheckUi::Ready => theme.accent,
                _ => theme.text_secondary,
            };
            ctx.draw_text(
                &status_line,
                Rect::new(
                    sx,
                    act_card.y + 35.0,
                    (info_w - (sx - act_card.x - 18.0)).max(80.0),
                    22.0,
                ),
                TextStyle::Small,
                status_color,
                TextAlign::Leading,
                false,
            );
        }

        let check_enabled = !matches!(
            self.update_ui,
            UpdateCheckUi::Checking | UpdateCheckUi::Applying
        );
        self.render_flat_button(
            ctx,
            self.check_now_rect,
            &self.str_check_now_button,
            false,
            check_enabled,
            SettingsHit::CheckUpdateNow,
        );
        if self.ready_update.is_some() {
            let restart_label = if self.update_ui == UpdateCheckUi::Applying {
                self.str_applying_label.as_str()
            } else {
                self.str_restart_button.as_str()
            };
            self.render_flat_button(
                ctx,
                self.restart_update_rect,
                restart_label,
                true,
                self.update_ui != UpdateCheckUi::Applying,
                SettingsHit::RestartUpdate,
            );
        }

        // Заголовок секции «Дополнения сообщества» (5.1).
        ctx.draw_text(
            &self.str_section_community,
            Rect::new(
                self.col_x,
                shift_y(self.community_heading_y),
                self.col_w,
                32.0,
            ),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );

        // 1. DeArrow.
        self.render_toggle_card(
            ctx,
            self.dearrow_card_rect,
            self.dearrow_toggle_rect,
            (&self.str_dearrow_title, &self.str_dearrow_desc),
            self.settings.dearrow_titles,
            SettingsHit::ToggleDeArrow,
        );

        // 2. Return YouTube Dislike.
        self.render_toggle_card(
            ctx,
            self.ryd_card_rect,
            self.ryd_toggle_rect,
            (&self.str_ryd_title, &self.str_ryd_desc),
            self.settings.show_dislikes,
            SettingsHit::ToggleDislikes,
        );

        // 3. SponsorBlock (общий переключатель).
        self.render_toggle_card(
            ctx,
            self.sb_card_rect,
            self.sb_toggle_rect,
            (&self.str_sb_title, &self.str_sb_desc),
            self.settings.sponsorblock.enabled,
            SettingsHit::ToggleSponsorBlock,
        );

        // 4. Категории SponsorBlock.
        let sb_on = self.settings.sponsorblock.enabled;
        let heading_alpha = if sb_on { 1.0 } else { 0.45 };
        ctx.draw_text(
            &self.str_sb_categories_heading,
            Rect::new(
                self.col_x,
                shift_y(self.sb_cats_heading_y),
                self.col_w,
                24.0,
            ),
            TextStyle::BodyStrong,
            theme.text_secondary.with_alpha(heading_alpha),
            TextAlign::Leading,
            false,
        );

        for (idx, &cat) in Category::ALL.iter().enumerate() {
            let Some(&row_raw) = self.cat_row_rects.get(idx) else {
                continue;
            };
            let row = Rect::new(row_raw.x, shift_y(row_raw.y), row_raw.width, row_raw.height);
            if row.bottom() < -10.0 || row.y > self.size.height + 10.0 {
                continue;
            }
            ctx.fill_rect(
                row,
                if sb_on {
                    theme.card
                } else {
                    theme.card.with_alpha(0.55)
                },
            );
            ctx.stroke_rect(
                row,
                theme.border.with_alpha(if sb_on { 0.5 } else { 0.25 }),
                1.0,
            );

            // Цветной квадрат категории SponsorBlock.
            let swatch_color =
                rgb_u32_to_color(cat.color()).with_alpha(if sb_on { 1.0 } else { 0.4 });
            ctx.fill_rect(
                Rect::new(row.x + 16.0, row.y + (row.height - 14.0) * 0.5, 14.0, 14.0),
                swatch_color,
            );

            let name = self.cat_names.get(idx).map(String::as_str).unwrap_or("");
            let mode_btns = &self.cat_mode_rects[idx];
            let btns_left = mode_btns
                .first()
                .map(|(_, r)| r.x)
                .unwrap_or(row.right() - 16.0);
            ctx.draw_text(
                name,
                Rect::new(
                    row.x + 40.0,
                    row.y + (row.height - 22.0) * 0.5,
                    (btns_left - (row.x + 40.0) - 12.0).max(80.0),
                    22.0,
                ),
                TextStyle::Body,
                theme
                    .text_primary
                    .with_alpha(if sb_on { 1.0 } else { 0.45 }),
                TextAlign::Leading,
                false,
            );

            let cur_mode = raw_category_mode(&self.settings.sponsorblock, cat);
            for &(mode, raw_rect) in mode_btns {
                let r = Rect::new(
                    raw_rect.x,
                    shift_y(raw_rect.y),
                    raw_rect.width,
                    raw_rect.height,
                );
                let hit_id = SettingsHit::CategoryMode(idx, mode);
                let active = cur_mode == mode;
                let hovered = sb_on && self.hovered == Some(hit_id);
                let pressed = sb_on && matches!(self.pressed, Some((h, _)) if h == hit_id);

                let bg = if !sb_on {
                    if active {
                        theme.accent.with_alpha(0.32)
                    } else {
                        theme.surface.with_alpha(0.4)
                    }
                } else if pressed {
                    theme.accent_hover
                } else if active {
                    theme.accent
                } else if hovered {
                    theme.card_hover
                } else {
                    theme.surface
                };
                let border = if !sb_on {
                    theme.border.with_alpha(0.3)
                } else if active || hovered {
                    theme.accent
                } else {
                    theme.border
                };
                let fg = if !sb_on {
                    theme.text_secondary.with_alpha(0.55)
                } else if active || pressed {
                    theme.accent_text
                } else {
                    theme.text_primary
                };
                ctx.fill_rect(r, bg);
                ctx.stroke_rect(r, border, if active { 1.5 } else { 1.0 });
                ctx.draw_text(
                    self.mode_label(mode),
                    Rect::new(
                        r.x + 4.0,
                        r.y + (r.height - 18.0) * 0.5,
                        (r.width - 8.0).max(12.0),
                        18.0,
                    ),
                    TextStyle::Small,
                    fg,
                    TextAlign::Center,
                    false,
                );
            }
        }

        ctx.pop_clip();

        // Индикатор прокрутки справа.
        if self.max_scroll_y > 1.0 {
            let track_x = self.size.width - SCROLLBAR_W - 10.0;
            let track_h = (self.size.height - 16.0).max(40.0);
            ctx.fill_rect(
                Rect::new(track_x, 8.0, SCROLLBAR_W, track_h),
                theme.scrollbar_track,
            );
            let ratio = (self.size.height / self.content_height.max(1.0)).clamp(0.08, 1.0);
            let thumb_h = track_h * ratio;
            let progress = (self.scroll_y / self.max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = 8.0 + (track_h - thumb_h) * progress;
            ctx.fill_rect(
                Rect::new(track_x, thumb_y, SCROLLBAR_W, thumb_h),
                theme.accent,
            );
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        match ev {
            InputEvent::MouseWheel { delta_y, .. } => {
                let next = (self.scroll_y - delta_y * 56.0).clamp(0.0, self.max_scroll_y);
                if (next - self.scroll_y).abs() > 0.5 {
                    self.scroll_y = next;
                    ctx.request_redraw();
                }
                true
            }
            InputEvent::KeyDown { key, .. } => {
                let delta = match key {
                    Key::Down => Some(64.0),
                    Key::Up => Some(-64.0),
                    Key::PageDown => Some(280.0),
                    Key::PageUp => Some(-280.0),
                    Key::Home => Some(-self.max_scroll_y),
                    Key::End => Some(self.max_scroll_y),
                    _ => None,
                };
                if let Some(d) = delta {
                    let next = (self.scroll_y + d).clamp(0.0, self.max_scroll_y);
                    if (next - self.scroll_y).abs() > 0.5 {
                        self.scroll_y = next;
                        ctx.request_redraw();
                    }
                    return true;
                }
                false
            }
            InputEvent::PointerMove {
                pos, pointer_id, ..
            } => {
                if let Some((pid, start_y, start_scroll)) = self.drag {
                    if pid == *pointer_id {
                        if (pos.y - start_y).abs() > 8.0 {
                            self.pressed = None;
                        }
                        let next = (start_scroll + (start_y - pos.y)).clamp(0.0, self.max_scroll_y);
                        if (next - self.scroll_y).abs() > 0.5 {
                            self.scroll_y = next;
                            ctx.request_redraw();
                        }
                        return true;
                    }
                }
                let hit = self.hit_test(*pos);
                if hit != self.hovered {
                    self.hovered = hit;
                    ctx.request_redraw();
                }
                false
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } => {
                if let Some(hit) = self.hit_test(*pos) {
                    self.pressed = Some((hit, *pointer_id));
                    self.drag = Some((*pointer_id, pos.y, self.scroll_y));
                    ctx.request_redraw();
                    return true;
                }
                self.drag = Some((*pointer_id, pos.y, self.scroll_y));
                true
            }
            InputEvent::PointerUp {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } => {
                if matches!(self.drag, Some((pid, _, _)) if pid == *pointer_id) {
                    self.drag = None;
                }
                if let Some((hit, pid)) = self.pressed.take() {
                    if pid == *pointer_id && self.hit_test(*pos) == Some(hit) {
                        self.apply_hit(ctx, hit);
                    } else {
                        ctx.request_redraw();
                    }
                    return true;
                }
                false
            }
            InputEvent::PointerCancel { pointer_id } => {
                if matches!(self.drag, Some((pid, _, _)) if pid == *pointer_id) {
                    self.drag = None;
                }
                if matches!(self.pressed, Some((_, pid)) if pid == *pointer_id) {
                    self.pressed = None;
                    ctx.request_redraw();
                }
                false
            }
            _ => false,
        }
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        if let AppMessage::Timer(SELFTEST_TIMER_ID) = msg {
            if let Some(st) = self.selftest.clone() {
                let (step, ticks) = st.tick();
                if step == SelftestStep::ExtrasSettings {
                    if !self.selftest_logged_view && ticks >= 4 {
                        self.selftest_logged_view = true;
                        platform::logging::info("selftest_stage=extras_settings");
                    } else if self.selftest_logged_view && !self.selftest_toggled && ticks >= 10 {
                        self.selftest_toggled = true;
                        // Переключаем DeArrow (выкл.) и Intro → Auto, сохраняем в settings.json.
                        self.apply_hit(ctx, SettingsHit::ToggleDeArrow);
                        if let Some(intro_idx) =
                            Category::ALL.iter().position(|c| *c == Category::Intro)
                        {
                            self.apply_hit(
                                ctx,
                                SettingsHit::CategoryMode(intro_idx, SkipMode::Auto),
                            );
                        }
                    } else if self.selftest_saved {
                        let t0 = *self.selftest_saved_tick.get_or_insert(ticks);
                        if ticks.saturating_sub(t0) >= 6 {
                            st.finish_extras_flow(true);
                            ctx.request_exit();
                        }
                    } else if ticks >= 40 {
                        st.finish_extras_flow(self.selftest_saved);
                        ctx.request_exit();
                    }
                }
            }
            return;
        }
        if let Some(SubsFilePicked(res)) = msg.downcast_ref::<SubsFilePicked>() {
            self.finish_import_subs(ctx, res);
            return;
        }
        if msg.downcast_ref::<SettingsSaved>().is_some() {
            platform::logging::info("settings_page saved_to_disk=ok");
            if self.selftest_toggled && !self.selftest_saved {
                self.selftest_saved = true;
                platform::logging::info("selftest_stage=extras_settings_saved");
            }
            return;
        }
        if let Some(reply) = msg.downcast_ref::<AppUpdateReply>() {
            self.update_ring.set_active(false);
            match reply {
                AppUpdateReply::UpToDate => {
                    self.ready_update = None;
                    self.update_ui = UpdateCheckUi::UpToDate;
                }
                AppUpdateReply::Ready(rel) => {
                    self.ready_update = Some(rel.clone());
                    self.update_ui = UpdateCheckUi::Ready;
                }
                AppUpdateReply::Failed(reason) => {
                    if self.update_ui == UpdateCheckUi::Checking {
                        self.update_ui = if reason == "read_only" {
                            UpdateCheckUi::ReadOnly
                        } else {
                            UpdateCheckUi::Failed
                        };
                    }
                }
            }
            self.recalc_layout();
            ctx.request_redraw();
            return;
        }
        if let Some(AppUpdateApplyReply(res)) = msg.downcast_ref::<AppUpdateApplyReply>() {
            self.update_ring.set_active(false);
            match res {
                Ok(_) => {
                    ctx.request_exit();
                }
                Err(_) => {
                    self.update_ui = if self.ready_update.is_some() {
                        UpdateCheckUi::Ready
                    } else {
                        UpdateCheckUi::Idle
                    };
                    ctx.show_toast(ctx.strings().update_apply_failed.to_string());
                    ctx.request_redraw();
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        if self.update_ring.tick(dt_sec, ctx.theme().reduced_motion) {
            ctx.request_redraw();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_categories_have_localized_names_in_ru_en_uk() {
        for lang in [metro_ui::Lang::Ru, metro_ui::Lang::En, metro_ui::Lang::Uk] {
            let s = metro_ui::strings(lang);
            for cat in Category::ALL {
                let name = s.sponsor_category_name(cat.l10n_key());
                assert!(!name.is_empty(), "{lang:?} missing {cat:?}");
            }
        }
    }

    #[test]
    fn raw_mode_preserves_setting_when_master_disabled() {
        let mut sb = SponsorSettings::default();
        sb.set(Category::Intro, SkipMode::Auto);
        sb.enabled = false;
        assert_eq!(sb.mode(Category::Intro), SkipMode::Off);
        assert_eq!(raw_category_mode(&sb, Category::Intro), SkipMode::Auto);
    }

    #[test]
    fn highlight_only_exposes_mark_and_off() {
        assert_eq!(
            modes_for_category(Category::Highlight),
            &[SkipMode::MarkOnly, SkipMode::Off]
        );
        assert_eq!(modes_for_category(Category::Sponsor).len(), 4);
    }
}
