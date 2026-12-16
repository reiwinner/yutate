//! Мастер «Войти через браузер» (задача 3.1):
//! - 5 пошаговых экранов с наглядными схемами, нарисованными геометрией Direct2D (без скриншотов чужих сайтов):
//!   Firefox → расширение «cookies.txt» → youtube.com под своим аккаунтом → экспорт → «Выбрать файл»;
//! - стандартный диалог открытия файла (`platform::file_dialog::open_file_dialog` в отдельном фоновом потоке);
//! - понятные ошибки `error_cookies_*` (RU/EN/UK);
//! - после успешного импорта — предложение удалить исходный файл `cookies.txt` («Удалить файл»);
//! - при активном входе — кнопка «Забыть вход через браузер».
//!
//! Без `unsafe`; UI-поток не блокируется; значения cookies никогда не попадают в логи.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use metro_ui::widgets::{Button, ButtonStyle, ProgressRing};
use metro_ui::{
    AppMessage, Color, InputEvent, Key, Page, PageContext, Point, PointerButton, Rect,
    RenderContext, Size, Strings, TextAlign, TextStyle,
};

use crate::account;
use crate::pages::{page_left_margin, LiveSelftest, SelftestStep};
use crate::services::{self, ForgetCookiesReply};

const STEP_COUNT: usize = 5;
/// Лимит читаемого файла `cookies.txt` (8 МиБ, AGENTS.md правило 4).
const MAX_COOKIES_FILE_BYTES: u64 = 8 * 1024 * 1024;
const SELFTEST_TIMER_ID: u32 = 212;

/// Результат стандартного диалога выбора файла (приходит из фонового STA-потока).
struct CookieFilePicked(Result<Option<PathBuf>, String>);

/// Результат разбора и сохранения `cookies.txt` под DPAPI.
struct CookieImportDone {
    path: PathBuf,
    result: Result<usize, &'static str>,
}

/// Результат удаления исходного файла `cookies.txt`.
struct SourceFileDeleted(Result<(), String>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeleteStatus {
    Pending,
    Deleting,
    Deleted,
    Failed,
}

enum WizardState {
    Steps,
    Imported {
        source_path: PathBuf,
        delete_status: DeleteStatus,
    },
}

pub struct CookieLoginPage {
    title: String,
    state: WizardState,
    step: usize,
    picking_file: bool,
    importing: bool,
    forgetting: bool,
    already_signed_in: bool,
    error_key: Option<&'static str>,
    error_text: Option<String>,

    // Локализованные строки.
    str_step_prefix: String,
    str_step_of: String,
    str_step_titles: [String; STEP_COUNT],
    str_step_bodies: [String; STEP_COUNT],
    str_diag_private: String,
    str_diag_addon: String,
    str_diag_allow_private: String,
    str_diag_signed_in: String,
    str_diag_export: String,
    str_diag_encrypted: String,
    str_dialog_title: String,
    str_dialog_filter_txt: String,
    str_dialog_filter_all: String,
    str_imported_title: String,
    str_imported_delete_prompt: String,
    str_file_deleted: String,
    str_file_delete_failed: String,
    str_active_notice: String,
    str_loading: String,

    // Виджеты.
    prev_btn: Button,
    next_btn: Button,
    choose_btn: Button,
    forget_btn: Button,
    delete_file_btn: Button,
    done_btn: Button,
    busy_ring: ProgressRing,

    // Геометрия.
    size: Size,
    step_pill_rects: [Rect; STEP_COUNT],
    hovered_pill: Option<usize>,
    diagram_rect: Rect,
    text_col_x: f32,
    text_col_w: f32,
    error_box_rect: Rect,
    active_banner_rect: Rect,
    delete_card_rect: Rect,

    // Автотест 3.1 (`--cookies-selftest`).
    selftest: Option<LiveSelftest>,
    selftest_files_dir: Option<PathBuf>,
    selftest_logged_step: usize,
    selftest_phase_sent: bool,
}

impl CookieLoginPage {
    pub fn new(s: &Strings) -> Self {
        Self::with_selftest(s, None)
    }

    pub fn with_selftest(s: &Strings, selftest: Option<LiveSelftest>) -> Self {
        let mut page = Self {
            title: String::new(),
            state: WizardState::Steps,
            step: 0,
            picking_file: false,
            importing: false,
            forgetting: false,
            already_signed_in: false,
            error_key: None,
            error_text: None,
            str_step_prefix: String::new(),
            str_step_of: String::new(),
            str_step_titles: Default::default(),
            str_step_bodies: Default::default(),
            str_diag_private: String::new(),
            str_diag_addon: String::new(),
            str_diag_allow_private: String::new(),
            str_diag_signed_in: String::new(),
            str_diag_export: String::new(),
            str_diag_encrypted: String::new(),
            str_dialog_title: String::new(),
            str_dialog_filter_txt: String::new(),
            str_dialog_filter_all: String::new(),
            str_imported_title: String::new(),
            str_imported_delete_prompt: String::new(),
            str_file_deleted: String::new(),
            str_file_delete_failed: String::new(),
            str_active_notice: String::new(),
            str_loading: String::new(),
            prev_btn: Button::new("", ButtonStyle::Standard),
            next_btn: Button::new("", ButtonStyle::Accent),
            choose_btn: Button::new("", ButtonStyle::Standard),
            forget_btn: Button::new("", ButtonStyle::Standard),
            delete_file_btn: Button::new("", ButtonStyle::Accent),
            done_btn: Button::new("", ButtonStyle::Standard),
            busy_ring: ProgressRing::new(false),
            size: Size::default(),
            step_pill_rects: [Rect::default(); STEP_COUNT],
            hovered_pill: None,
            diagram_rect: Rect::default(),
            text_col_x: 0.0,
            text_col_w: 0.0,
            error_box_rect: Rect::default(),
            active_banner_rect: Rect::default(),
            delete_card_rect: Rect::default(),
            selftest,
            selftest_files_dir: None,
            selftest_logged_step: 0,
            selftest_phase_sent: false,
        };
        page.sync_strings(s);
        page
    }

    fn sync_strings(&mut self, s: &Strings) {
        self.title = s.cookies_wizard_title.to_string();
        self.str_step_prefix = s.cookies_step_prefix.to_string();
        self.str_step_of = s.cookies_step_of.to_string();
        self.str_step_titles = [
            s.cookies_step1_title.to_string(),
            s.cookies_step2_title.to_string(),
            s.cookies_step3_title.to_string(),
            s.cookies_step4_title.to_string(),
            s.cookies_step5_title.to_string(),
        ];
        self.str_step_bodies = [
            s.cookies_step1_body.to_string(),
            s.cookies_step2_body.to_string(),
            s.cookies_step3_body.to_string(),
            s.cookies_step4_body.to_string(),
            s.cookies_step5_body.to_string(),
        ];
        self.str_diag_private = s.cookies_diagram_private.to_string();
        self.str_diag_addon = s.cookies_diagram_addon.to_string();
        self.str_diag_allow_private = s.cookies_diagram_allow_private.to_string();
        self.str_diag_signed_in = s.cookies_diagram_signed_in.to_string();
        self.str_diag_export = s.cookies_diagram_export.to_string();
        self.str_diag_encrypted = s.cookies_diagram_encrypted.to_string();
        self.str_dialog_title = s.cookies_dialog_title.to_string();
        self.str_dialog_filter_txt = s.cookies_dialog_filter_txt.to_string();
        self.str_dialog_filter_all = s.cookies_dialog_filter_all.to_string();
        self.str_imported_title = s.cookies_imported_title.to_string();
        self.str_imported_delete_prompt = s.cookies_imported_delete_prompt.to_string();
        self.str_file_deleted = s.cookies_file_deleted_notice.to_string();
        self.str_file_delete_failed = s.cookies_file_delete_failed.to_string();
        self.str_active_notice = s.cookies_active_notice.to_string();
        self.str_loading = s.loading_label.to_string();
        if let Some(key) = self.error_key {
            self.error_text = Some(s.error_text(key).to_string());
        }

        self.prev_btn
            .set_label(format!("← {}", s.cookies_prev_step));
        self.next_btn
            .set_label(format!("{} →", s.cookies_next_step));
        self.choose_btn.set_label(s.cookies_choose_file_button);
        self.forget_btn.set_label(s.cookies_forget_action);
        self.delete_file_btn.set_label(s.cookies_delete_file_button);
        self.done_btn.set_label(s.cookies_done_button);
        self.sync_button_styles();
    }

    fn sync_button_styles(&mut self) {
        let on_last = self.step + 1 >= STEP_COUNT;
        self.prev_btn.enabled = self.step > 0 && !self.importing;
        self.next_btn.enabled = !on_last && !self.importing;
        self.choose_btn.enabled = !self.picking_file && !self.importing;
        self.choose_btn.style = if on_last {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Standard
        };
        self.next_btn.style = if on_last {
            ButtonStyle::Standard
        } else {
            ButtonStyle::Accent
        };
        self.forget_btn.enabled = self.already_signed_in && !self.forgetting && !self.importing;
        if let WizardState::Imported { delete_status, .. } = self.state {
            self.delete_file_btn.enabled =
                matches!(delete_status, DeleteStatus::Pending | DeleteStatus::Failed);
            self.done_btn.style = if delete_status == DeleteStatus::Deleted {
                ButtonStyle::Accent
            } else {
                ButtonStyle::Standard
            };
        }
    }

    fn set_step(&mut self, ctx: &mut PageContext<'_>, next: usize) {
        let clamped = next.min(STEP_COUNT - 1);
        if self.step != clamped {
            self.step = clamped;
            self.sync_button_styles();
            let sz = self.size;
            self.layout(ctx, sz);
            ctx.request_redraw();
        }
    }

    fn open_file_picker(&mut self, ctx: &mut PageContext<'_>) {
        if self.picking_file || self.importing {
            return;
        }
        self.picking_file = true;
        self.error_key = None;
        self.error_text = None;
        self.sync_button_styles();
        ctx.request_redraw();

        let title = self.str_dialog_title.clone();
        let filter_txt = self.str_dialog_filter_txt.clone();
        let filter_all = self.str_dialog_filter_all.clone();
        let sender = ctx.message_sender();

        // Выделенный STA-поток: стандартный диалог Win32 не блокирует UI-поток и не занимает пул tokio.
        std::thread::spawn(move || {
            let init_dir = platform::file_dialog::default_downloads_dir();
            let filters = [(filter_txt.as_str(), "*.txt"), (filter_all.as_str(), "*.*")];
            let res =
                platform::file_dialog::open_file_dialog(&title, &filters, init_dir.as_deref());
            let _ = sender.send(AppMessage::custom(CookieFilePicked(res)));
        });
    }

    fn import_cookie_file(&mut self, ctx: &mut PageContext<'_>, path: PathBuf) {
        self.importing = true;
        self.error_key = None;
        self.error_text = None;
        self.busy_ring.set_active(true);
        self.sync_button_styles();
        ctx.set_animating(true);
        ctx.request_redraw();

        ctx.spawn_blocking(move || {
            let res = read_and_import_cookies_file(&path);
            match &res {
                Ok(count) => {
                    platform::logging::info(&format!(
                        "cookies_wizard import ok=true count={count}"
                    ));
                }
                Err(key) => {
                    platform::logging::warn(&format!("cookies_wizard import ok=false key={key}"));
                }
            }
            AppMessage::custom(CookieImportDone { path, result: res })
        });
    }

    fn delete_source_file(&mut self, ctx: &mut PageContext<'_>) {
        let WizardState::Imported {
            source_path,
            delete_status,
        } = &mut self.state
        else {
            return;
        };
        if !matches!(*delete_status, DeleteStatus::Pending | DeleteStatus::Failed) {
            return;
        }
        *delete_status = DeleteStatus::Deleting;
        let path = source_path.clone();
        self.sync_button_styles();
        ctx.request_redraw();

        ctx.spawn_blocking(move || {
            let res = fs::remove_file(&path).map_err(|e| e.to_string());
            match &res {
                Ok(()) => platform::logging::info("cookies_wizard source_file_deleted=true"),
                Err(e) => platform::logging::warn(&format!(
                    "cookies_wizard source_file_deleted=false err={e}"
                )),
            }
            AppMessage::custom(SourceFileDeleted(res))
        });
    }

    fn render_step_diagram(&self, ctx: &mut RenderContext<'_>, area: Rect) {
        let theme = *ctx.theme();
        ctx.fill_rect(area, theme.surface);
        ctx.stroke_rect(area, theme.border, 1.5);

        let pad = 22.0;
        let inner = Rect::new(
            area.x + pad,
            area.y + pad,
            (area.width - pad * 2.0).max(160.0),
            (area.height - pad * 2.0).max(120.0),
        );

        match self.step {
            0 => draw_step1_firefox_private(ctx, inner, &self.str_diag_private),
            1 => draw_step2_extension(
                ctx,
                inner,
                &self.str_diag_addon,
                &self.str_diag_allow_private,
            ),
            2 => draw_step3_youtube_signed_in(ctx, inner, &self.str_diag_signed_in),
            3 => draw_step4_export_file(ctx, inner, &self.str_diag_addon, &self.str_diag_export),
            _ => draw_step5_choose_encrypted(ctx, inner, &self.str_diag_encrypted),
        }
    }

    fn prepare_selftest_files(&mut self) -> Option<PathBuf> {
        if let Some(dir) = &self.selftest_files_dir {
            return Some(dir.clone());
        }
        let dir = std::env::temp_dir().join(format!("yutate-cookies-st-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok()?;

        // Вымышленные тестовые файлы без реальных учётных данных.
        let _ = fs::write(dir.join("01_bad_format.txt"), "hello world, not netscape\n");
        let _ = fs::write(
            dir.join("02_no_youtube.txt"),
            "# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tTRUE\t1999999999\tSID\tDUMMY_OTHER\n",
        );
        let _ = fs::write(
            dir.join("03_not_signed_in.txt"),
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tFALSE\t0\tPREF\ttz=UTC\n",
        );
        let _ = fs::write(
            dir.join("04_expired.txt"),
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1000000000\tSAPISID\tDUMMY_EXPIRED\n",
        );
        // Вымышленный файл, истекающий через 3 дня — проверяет импорт, удаление файла и напоминание за 7 дней.
        let exp_soon = yt_core::auth::now_unix().saturating_add(3 * 86_400);
        let valid_text = format!(
            "# Netscape HTTP Cookie File\n\
             .youtube.com\tTRUE\t/\tTRUE\t{exp_soon}\tSAPISID\tDUMMY_TEST_SAPISID_NOT_REAL\n\
             .youtube.com\tTRUE\t/\tTRUE\t{exp_soon}\t__Secure-3PAPISID\tDUMMY_TEST_3P_NOT_REAL\n"
        );
        let _ = fs::write(dir.join("05_valid_soon.txt"), valid_text);

        self.selftest_files_dir = Some(dir.clone());
        Some(dir)
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        match step {
            SelftestStep::CookiesWizardSteps => {
                // Показываем каждый шаг 1..5 и логируем стадии для снимков экрана в ВМ.
                let target_step = ((ticks / 8) as usize).min(STEP_COUNT - 1);
                if target_step != self.step {
                    self.set_step(ctx, target_step);
                }
                if self.selftest_logged_step <= self.step && ticks % 8 >= 2 {
                    self.selftest_logged_step = self.step + 1;
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_step{}",
                        self.step + 1
                    ));
                }
                if self.selftest_logged_step >= STEP_COUNT && ticks >= 40 {
                    st.record_cookies_wizard_steps(true);
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesErrFormat);
                }
            }
            SelftestStep::CookiesErrFormat => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    if let Some(dir) = self.prepare_selftest_files() {
                        self.import_cookie_file(ctx, dir.join("01_bad_format.txt"));
                    }
                } else if !self.importing && ticks >= 6 {
                    let ok = self.error_key == Some("error_cookies_format");
                    st.record_cookies_error_check(0, ok);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_err_format ok={ok} key={:?}",
                        self.error_key
                    ));
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesErrNoYoutube);
                }
            }
            SelftestStep::CookiesErrNoYoutube => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    if let Some(dir) = self.prepare_selftest_files() {
                        self.import_cookie_file(ctx, dir.join("02_no_youtube.txt"));
                    }
                } else if !self.importing && ticks >= 6 {
                    let ok = self.error_key == Some("error_cookies_no_youtube");
                    st.record_cookies_error_check(1, ok);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_err_no_youtube ok={ok} key={:?}",
                        self.error_key
                    ));
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesErrNotSignedIn);
                }
            }
            SelftestStep::CookiesErrNotSignedIn => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    if let Some(dir) = self.prepare_selftest_files() {
                        self.import_cookie_file(ctx, dir.join("03_not_signed_in.txt"));
                    }
                } else if !self.importing && ticks >= 6 {
                    let ok = self.error_key == Some("error_cookies_not_signed_in");
                    st.record_cookies_error_check(2, ok);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_err_not_signed_in ok={ok} key={:?}",
                        self.error_key
                    ));
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesErrExpired);
                }
            }
            SelftestStep::CookiesErrExpired => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    if let Some(dir) = self.prepare_selftest_files() {
                        self.import_cookie_file(ctx, dir.join("04_expired.txt"));
                    }
                } else if !self.importing && ticks >= 6 {
                    let ok = self.error_key == Some("error_cookies_expired");
                    st.record_cookies_error_check(3, ok);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_err_expired ok={ok} key={:?}",
                        self.error_key
                    ));
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesImportValid);
                }
            }
            SelftestStep::CookiesImportValid => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    if let Some(dir) = self.prepare_selftest_files() {
                        self.import_cookie_file(ctx, dir.join("05_valid_soon.txt"));
                    }
                } else if !self.importing && ticks >= 6 {
                    let imported = matches!(self.state, WizardState::Imported { .. });
                    st.record_cookies_imported(imported);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_imported ok={imported}"
                    ));
                    self.selftest_phase_sent = false;
                    st.set_step(SelftestStep::CookiesDeleteSource);
                }
            }
            SelftestStep::CookiesDeleteSource => {
                if !self.selftest_phase_sent {
                    self.selftest_phase_sent = true;
                    self.delete_source_file(ctx);
                } else if ticks >= 6 {
                    let deleted = matches!(
                        &self.state,
                        WizardState::Imported {
                            source_path,
                            delete_status: DeleteStatus::Deleted
                        } if !source_path.exists()
                    );
                    st.record_cookies_deleted(deleted);
                    platform::logging::info(&format!(
                        "selftest_stage=cookies_file_deleted ok={deleted}"
                    ));
                    if let Some(dir) = self.selftest_files_dir.take() {
                        let _ = fs::remove_dir_all(dir);
                    }
                    st.set_step(SelftestStep::CookiesHomeTabs);
                    ctx.go_back();
                }
            }
            _ => {}
        }
    }
}

/// Читает `cookies.txt` с ограничением размера и передаёт в `account::import_cookies`.
fn read_and_import_cookies_file(path: &Path) -> Result<usize, &'static str> {
    let meta = fs::metadata(path).map_err(|_| "error_cookies_read")?;
    if meta.len() > MAX_COOKIES_FILE_BYTES {
        return Err("error_cookies_format");
    }
    let file = fs::File::open(path).map_err(|_| "error_cookies_read")?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_COOKIES_FILE_BYTES) as usize);
    file.take(MAX_COOKIES_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "error_cookies_read")?;
    if bytes.len() as u64 > MAX_COOKIES_FILE_BYTES {
        return Err("error_cookies_format");
    }
    let text = String::from_utf8_lossy(&bytes);
    match account::import_cookies(&text) {
        Ok(jar) => Ok(jar.cookies.len()),
        Err(key) => Err(map_import_error_key(&key)),
    }
}

pub(crate) fn map_import_error_key(key: &str) -> &'static str {
    match key {
        "error_cookies_format" => "error_cookies_format",
        "error_cookies_no_youtube" => "error_cookies_no_youtube",
        "error_cookies_not_signed_in" => "error_cookies_not_signed_in",
        "error_cookies_expired" => "error_cookies_expired",
        _ => "error_cookies_read",
    }
}

impl Page for CookieLoginPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        self.sync_strings(ctx.strings());
        self.already_signed_in = account::cookie_jar().is_some();
        self.sync_button_styles();
        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        ctx.cancel_timer(SELFTEST_TIMER_ID);
        if let Some(dir) = self.selftest_files_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;
        let avail_w = (size.width - left - right_pad).max(560.0);

        match &self.state {
            WizardState::Steps => {
                let mut top_y = 8.0;

                // Баннер «Вход через браузер уже активен» + «Забыть вход через браузер».
                if self.already_signed_in {
                    self.active_banner_rect = Rect::new(left, top_y, avail_w.min(980.0), 54.0);
                    let f_w = 248.0;
                    self.forget_btn.set_rect(Rect::new(
                        self.active_banner_rect.right() - f_w - 10.0,
                        top_y + 7.0,
                        f_w,
                        40.0,
                    ));
                    top_y += 66.0;
                } else {
                    self.active_banner_rect = Rect::default();
                    self.forget_btn.set_rect(Rect::default());
                }

                // Ряд 5 шагов (табы-индикаторы).
                let pill_gap = 10.0;
                let pill_w = ((avail_w.min(980.0) - pill_gap * (STEP_COUNT as f32 - 1.0))
                    / STEP_COUNT as f32)
                    .clamp(84.0, 188.0);
                let pill_h = 40.0;
                for (i, slot) in self.step_pill_rects.iter_mut().enumerate() {
                    *slot = Rect::new(left + i as f32 * (pill_w + pill_gap), top_y, pill_w, pill_h);
                }

                let content_top = top_y + pill_h + 22.0;
                let content_w = avail_w.min(1040.0);
                let diag_w = (content_w * 0.46).clamp(320.0, 470.0);
                let diag_h = (size.height - content_top - 102.0).clamp(240.0, 330.0);
                self.diagram_rect = Rect::new(left, content_top, diag_w, diag_h);

                let col_gap = 40.0;
                self.text_col_x = self.diagram_rect.right() + col_gap;
                self.text_col_w = (left + content_w - self.text_col_x).max(260.0);

                self.error_box_rect =
                    Rect::new(self.text_col_x, content_top + 196.0, self.text_col_w, 86.0);

                // Кнопки управления снизу справа и слева.
                let btn_y = (self.diagram_rect.bottom() + 26.0).min(size.height - 62.0);
                let btn_h = 44.0;
                self.prev_btn.set_rect(Rect::new(left, btn_y, 136.0, btn_h));
                self.next_btn
                    .set_rect(Rect::new(left + 148.0, btn_y, 146.0, btn_h));
                self.choose_btn
                    .set_rect(Rect::new(self.text_col_x, btn_y, 210.0, btn_h));
                self.busy_ring.set_rect(Rect::new(
                    self.choose_btn.rect.right() + 14.0,
                    btn_y + 8.0,
                    28.0,
                    28.0,
                ));
                self.delete_file_btn.set_rect(Rect::default());
                self.done_btn.set_rect(Rect::default());
            }
            WizardState::Imported { .. } => {
                self.active_banner_rect = Rect::default();
                self.forget_btn.set_rect(Rect::default());
                self.prev_btn.set_rect(Rect::default());
                self.next_btn.set_rect(Rect::default());
                self.choose_btn.set_rect(Rect::default());
                self.error_box_rect = Rect::default();

                let card_w = avail_w.min(680.0);
                let card_x = (size.width - card_w) * 0.5;
                let card_y = (size.height * 0.44).clamp(180.0, 290.0);
                self.delete_card_rect = Rect::new(card_x, card_y, card_w, 176.0);

                let btn_y = self.delete_card_rect.bottom() - 58.0;
                self.delete_file_btn
                    .set_rect(Rect::new(card_x + 24.0, btn_y, 200.0, 44.0));
                self.done_btn
                    .set_rect(Rect::new(card_x + 240.0, btn_y, 180.0, 44.0));
            }
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();

        match &self.state {
            WizardState::Steps => {
                // 1. Полоса, если cookies уже активны.
                if self.already_signed_in && !self.active_banner_rect.is_empty() {
                    ctx.fill_rect(self.active_banner_rect, theme.surface);
                    ctx.fill_rect(
                        Rect::new(
                            self.active_banner_rect.x,
                            self.active_banner_rect.y,
                            4.0,
                            self.active_banner_rect.height,
                        ),
                        theme.accent,
                    );
                    ctx.stroke_rect(self.active_banner_rect, theme.border, 1.0);
                    let txt_w =
                        (self.forget_btn.rect.x - self.active_banner_rect.x - 28.0).max(120.0);
                    ctx.draw_text(
                        &self.str_active_notice,
                        Rect::new(
                            self.active_banner_rect.x + 16.0,
                            self.active_banner_rect.y + 8.0,
                            txt_w,
                            38.0,
                        ),
                        TextStyle::Small,
                        theme.text_primary,
                        TextAlign::Leading,
                        true,
                    );
                    self.forget_btn.render(ctx);
                }

                // 2. Индикаторы 5 шагов сверху.
                for (i, &rect) in self.step_pill_rects.iter().enumerate() {
                    let active = i == self.step;
                    let past = i < self.step;
                    let hovered = self.hovered_pill == Some(i);
                    let bg = if active {
                        theme.accent
                    } else if hovered {
                        theme.card_hover
                    } else {
                        theme.card
                    };
                    let border = if active {
                        theme.accent
                    } else if past {
                        theme.accent.with_alpha(0.6)
                    } else {
                        theme.border
                    };
                    let fg = if active {
                        theme.accent_text
                    } else if past {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    };
                    ctx.fill_rect(rect, bg);
                    ctx.stroke_rect(rect, border, if active { 2.0 } else { 1.0 });
                    let label = format!("{} {}", self.str_step_prefix, i + 1);
                    ctx.draw_text(
                        &label,
                        Rect::new(rect.x + 6.0, rect.y + 10.0, rect.width - 12.0, 22.0),
                        TextStyle::BodyStrong,
                        fg,
                        TextAlign::Center,
                        false,
                    );
                }

                // 3. Левая колонка — геометрическая схема шага.
                self.render_step_diagram(ctx, self.diagram_rect);

                // 4. Правая колонка — заголовок и инструкция простыми словами.
                let x = self.text_col_x;
                let w = self.text_col_w;
                let top = self.diagram_rect.y;
                let step_counter = format!(
                    "{} {} {} {}",
                    self.str_step_prefix,
                    self.step + 1,
                    self.str_step_of,
                    STEP_COUNT
                );
                ctx.draw_text(
                    &step_counter,
                    Rect::new(x, top, w, 22.0),
                    TextStyle::BodyStrong,
                    theme.accent,
                    TextAlign::Leading,
                    false,
                );
                ctx.draw_text(
                    &self.str_step_titles[self.step],
                    Rect::new(x, top + 28.0, w, 44.0),
                    TextStyle::SectionTitle,
                    theme.text_primary,
                    TextAlign::Leading,
                    true,
                );
                ctx.draw_text(
                    &self.str_step_bodies[self.step],
                    Rect::new(x, top + 84.0, w, 104.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    true,
                );

                // 5. Сообщение об ошибке выбранного файла (если было).
                if let Some(msg) = &self.error_text {
                    let r = self.error_box_rect;
                    ctx.fill_rect(r, theme.danger.with_alpha(0.16));
                    ctx.fill_rect(Rect::new(r.x, r.y, 4.0, r.height), theme.danger);
                    ctx.stroke_rect(r, theme.danger.with_alpha(0.8), 1.5);
                    ctx.draw_text(
                        msg,
                        Rect::new(
                            r.x + 14.0,
                            r.y + 12.0,
                            (r.width - 24.0).max(80.0),
                            r.height - 20.0,
                        ),
                        TextStyle::Body,
                        theme.text_primary,
                        TextAlign::Leading,
                        true,
                    );
                }

                // 6. Кнопки шагов и «Выбрать файл».
                self.prev_btn.render(ctx);
                self.next_btn.render(ctx);
                self.choose_btn.render(ctx);
                if self.importing {
                    self.busy_ring.render(ctx);
                    ctx.draw_text(
                        &self.str_loading,
                        Rect::new(
                            self.busy_ring.rect.right() + 10.0,
                            self.busy_ring.rect.y + 4.0,
                            180.0,
                            22.0,
                        ),
                        TextStyle::Body,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                }
            }
            WizardState::Imported {
                source_path,
                delete_status,
            } => {
                let cx = self.size.width * 0.5;
                let cy = (self.delete_card_rect.y - 108.0).max(58.0);
                ctx.fill_circle(Point::new(cx, cy), 36.0, theme.accent);
                ctx.draw_text(
                    "✓",
                    Rect::new(cx - 36.0, cy - 28.0, 72.0, 56.0),
                    TextStyle::PageTitle,
                    theme.accent_text,
                    TextAlign::Center,
                    false,
                );
                ctx.draw_text(
                    &self.str_imported_title,
                    Rect::new(40.0, cy + 48.0, (self.size.width - 80.0).max(200.0), 40.0),
                    TextStyle::SectionTitle,
                    theme.text_primary,
                    TextAlign::Center,
                    false,
                );

                let card = self.delete_card_rect;
                ctx.fill_rect(card, theme.surface);
                ctx.fill_rect(
                    Rect::new(card.x, card.y, 4.0, card.height),
                    if *delete_status == DeleteStatus::Deleted {
                        theme.accent
                    } else {
                        theme.warning_bg
                    },
                );
                ctx.stroke_rect(card, theme.border, 1.5);

                let file_name = source_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| source_path.display().to_string());
                ctx.draw_text(
                    &file_name,
                    Rect::new(card.x + 24.0, card.y + 14.0, card.width - 48.0, 24.0),
                    TextStyle::BodyStrong,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );
                let prompt = match delete_status {
                    DeleteStatus::Deleted => self.str_file_deleted.as_str(),
                    DeleteStatus::Failed => self.str_file_delete_failed.as_str(),
                    DeleteStatus::Pending | DeleteStatus::Deleting => {
                        self.str_imported_delete_prompt.as_str()
                    }
                };
                ctx.draw_text(
                    prompt,
                    Rect::new(card.x + 24.0, card.y + 42.0, card.width - 48.0, 66.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    true,
                );

                self.delete_file_btn.render(ctx);
                self.done_btn.render(ctx);
            }
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        match &self.state {
            WizardState::Steps => {
                if let InputEvent::KeyDown {
                    key, repeat: false, ..
                } = ev
                {
                    match key {
                        Key::Right if self.step + 1 < STEP_COUNT => {
                            self.set_step(ctx, self.step + 1);
                            return true;
                        }
                        Key::Left if self.step > 0 => {
                            self.set_step(ctx, self.step - 1);
                            return true;
                        }
                        _ => {}
                    }
                }

                if self.already_signed_in {
                    let (d, clicked) = self.forget_btn.on_input(ev);
                    if d {
                        ctx.request_redraw();
                    }
                    if clicked && !self.forgetting {
                        self.forgetting = true;
                        self.sync_button_styles();
                        services::forget_cookies_async(ctx);
                        ctx.request_redraw();
                        return true;
                    }
                }

                // Клики по индикаторам шагов 1..5.
                match ev {
                    InputEvent::PointerMove { pos, .. } => {
                        let hit = self.step_pill_rects.iter().position(|r| r.contains(*pos));
                        if hit != self.hovered_pill {
                            self.hovered_pill = hit;
                            ctx.request_redraw();
                        }
                    }
                    InputEvent::PointerUp {
                        pos,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        if let Some(idx) =
                            self.step_pill_rects.iter().position(|r| r.contains(*pos))
                        {
                            self.set_step(ctx, idx);
                            return true;
                        }
                    }
                    _ => {}
                }

                let (d1, c_prev) = self.prev_btn.on_input(ev);
                let (d2, c_next) = self.next_btn.on_input(ev);
                let (d3, c_choose) = self.choose_btn.on_input(ev);
                if d1 || d2 || d3 {
                    ctx.request_redraw();
                }
                if c_prev {
                    self.set_step(ctx, self.step.saturating_sub(1));
                    return true;
                }
                if c_next {
                    self.set_step(ctx, (self.step + 1).min(STEP_COUNT - 1));
                    return true;
                }
                if c_choose {
                    self.open_file_picker(ctx);
                    return true;
                }
                false
            }
            WizardState::Imported { .. } => {
                let (d1, c_del) = self.delete_file_btn.on_input(ev);
                let (d2, c_done) = self.done_btn.on_input(ev);
                if d1 || d2 {
                    ctx.request_redraw();
                }
                if c_del {
                    self.delete_source_file(ctx);
                    return true;
                }
                if c_done {
                    ctx.go_back();
                    return true;
                }
                false
            }
        }
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                if let Some(CookieFilePicked(res)) = other.downcast_ref::<CookieFilePicked>() {
                    self.picking_file = false;
                    match res {
                        Ok(Some(path)) => {
                            let p = path.clone();
                            self.import_cookie_file(ctx, p);
                        }
                        Ok(None) => {
                            self.sync_button_styles();
                            ctx.request_redraw();
                        }
                        Err(e) => {
                            platform::logging::warn(&format!("cookies file dialog error: {e}"));
                            self.error_key = Some("error_cookies_read");
                            self.error_text =
                                Some(ctx.strings().error_text("error_cookies_read").to_string());
                            self.sync_button_styles();
                            ctx.request_redraw();
                        }
                    }
                    return;
                }

                if let Some(done) = other.downcast_ref::<CookieImportDone>() {
                    self.importing = false;
                    self.busy_ring.set_active(false);
                    match done.result {
                        Ok(_) => {
                            self.already_signed_in = true;
                            self.error_key = None;
                            self.error_text = None;
                            self.state = WizardState::Imported {
                                source_path: done.path.clone(),
                                delete_status: DeleteStatus::Pending,
                            };
                            self.sync_button_styles();
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
                        }
                        Err(key) => {
                            self.error_key = Some(key);
                            self.error_text = Some(ctx.strings().error_text(key).to_string());
                            self.sync_button_styles();
                            ctx.request_redraw();
                        }
                    }
                    return;
                }

                if let Some(SourceFileDeleted(res)) = other.downcast_ref::<SourceFileDeleted>() {
                    if let WizardState::Imported { delete_status, .. } = &mut self.state {
                        *delete_status = if res.is_ok() {
                            DeleteStatus::Deleted
                        } else {
                            DeleteStatus::Failed
                        };
                    }
                    self.sync_button_styles();
                    ctx.request_redraw();
                    return;
                }

                if let Some(ForgetCookiesReply(res)) = other.downcast_ref::<ForgetCookiesReply>() {
                    self.forgetting = false;
                    if res.is_ok() {
                        self.already_signed_in = false;
                        ctx.show_toast(ctx.strings().cookies_forgotten_toast.to_string());
                    }
                    self.sync_button_styles();
                    let sz = self.size;
                    self.layout(ctx, sz);
                    ctx.request_redraw();
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        if self.busy_ring.tick(dt_sec, ctx.theme().reduced_motion) {
            ctx.request_redraw();
            return true;
        }
        false
    }
}

// ---- Геометрические схемы шагов мастера (только примитивы Direct2D, без чужих скриншотов) ----

fn draw_browser_frame(
    ctx: &mut RenderContext<'_>,
    r: Rect,
    url_text: &str,
    private_mode: bool,
    highlight_ext: bool,
) -> Rect {
    let theme = *ctx.theme();
    let title_h = 28.0;
    let url_h = 28.0;
    let bar_bg = if private_mode {
        Color::from_rgb_u8(74, 38, 118)
    } else {
        theme.card
    };

    ctx.fill_rect(r, theme.background);
    ctx.stroke_rect(r, theme.border_strong, 1.5);

    // Заголовок окна браузера + вкладка.
    ctx.fill_rect(Rect::new(r.x, r.y, r.width, title_h), bar_bg);
    ctx.fill_rect(
        Rect::new(r.x + 12.0, r.y + 6.0, 128.0, title_h - 6.0),
        theme.surface,
    );
    // Кнопки управления окном справа.
    for i in 0..3 {
        let bx = r.right() - 18.0 - i as f32 * 18.0;
        ctx.fill_rect(
            Rect::new(bx, r.y + 10.0, 10.0, 8.0),
            Color::WHITE.with_alpha(if i == 0 { 0.85 } else { 0.45 }),
        );
    }

    // Адресная строка и значок расширения справа.
    let url_y = r.y + title_h;
    ctx.fill_rect(Rect::new(r.x, url_y, r.width, url_h), theme.surface);
    let url_box = Rect::new(r.x + 14.0, url_y + 4.0, r.width - 74.0, url_h - 8.0);
    ctx.fill_rect(url_box, theme.input_bg);
    ctx.stroke_rect(url_box, theme.border, 1.0);
    if !url_text.is_empty() {
        ctx.draw_text(
            url_text,
            Rect::new(url_box.x + 8.0, url_box.y + 2.0, url_box.width - 12.0, 16.0),
            TextStyle::Small,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
    }

    // Значок расширения в панели браузера.
    let ext_box = Rect::new(r.right() - 42.0, url_y + 4.0, 28.0, 20.0);
    ctx.fill_rect(
        ext_box,
        if highlight_ext {
            theme.accent
        } else {
            theme.card_hover
        },
    );
    ctx.stroke_rect(
        ext_box,
        if highlight_ext {
            Color::WHITE
        } else {
            theme.border
        },
        1.5,
    );
    ctx.fill_circle(
        ext_box.center(),
        4.0,
        if highlight_ext {
            Color::WHITE
        } else {
            theme.text_secondary
        },
    );

    ctx.draw_line(
        Point::new(r.x, url_y + url_h),
        Point::new(r.right(), url_y + url_h),
        theme.border,
        1.0,
    );

    Rect::new(
        r.x,
        url_y + url_h,
        r.width,
        (r.height - title_h - url_h).max(20.0),
    )
}

fn draw_step1_firefox_private(ctx: &mut RenderContext<'_>, area: Rect, private_label: &str) {
    let theme = *ctx.theme();
    let body = draw_browser_frame(ctx, area, "Firefox", true, false);

    // Стилизованный значок приватного окна (фиолетовый круг + очки-маска из геометрии).
    let cx = body.center().x;
    let cy = body.y + body.height * 0.40;
    let purple = Color::from_rgb_u8(122, 68, 196);
    ctx.fill_circle(Point::new(cx, cy), 34.0, purple);
    ctx.stroke_circle(Point::new(cx, cy), 34.0, Color::WHITE.with_alpha(0.6), 2.0);
    ctx.fill_circle(Point::new(cx - 11.0, cy + 2.0), 8.0, Color::WHITE);
    ctx.fill_circle(Point::new(cx + 11.0, cy + 2.0), 8.0, Color::WHITE);
    ctx.fill_rect(Rect::new(cx - 4.0, cy, 8.0, 3.0), Color::WHITE);

    ctx.draw_text(
        private_label,
        Rect::new(body.x + 12.0, cy + 44.0, body.width - 24.0, 24.0),
        TextStyle::Subheading,
        theme.text_primary,
        TextAlign::Center,
        false,
    );

    // Плашка сочетания клавиш `Ctrl + Shift + P`.
    let kbd = Rect::new(cx - 82.0, cy + 74.0, 164.0, 28.0);
    ctx.fill_rect(kbd, theme.card);
    ctx.stroke_rect(kbd, theme.accent, 1.5);
    ctx.draw_text(
        "Ctrl + Shift + P",
        Rect::new(kbd.x, kbd.y + 5.0, kbd.width, 20.0),
        TextStyle::Mono,
        theme.text_primary,
        TextAlign::Center,
        false,
    );
}

fn draw_step2_extension(
    ctx: &mut RenderContext<'_>,
    area: Rect,
    addon_label: &str,
    allow_private_label: &str,
) {
    let theme = *ctx.theme();
    let body = draw_browser_frame(ctx, area, "about:addons", false, true);

    // Карточка дополнения в центре окна.
    let card = Rect::new(body.x + 22.0, body.y + 20.0, body.width - 44.0, 126.0);
    ctx.fill_rect(card, theme.card);
    ctx.stroke_rect(card, theme.accent, 2.0);

    // Значок расширения (квадрат-пазл).
    let icon = Rect::new(card.x + 16.0, card.y + 18.0, 40.0, 40.0);
    ctx.fill_rect(icon, theme.accent);
    ctx.fill_circle(Point::new(icon.right(), icon.center().y), 7.0, theme.accent);
    ctx.draw_text(
        addon_label,
        Rect::new(icon.right() + 18.0, card.y + 24.0, card.width - 96.0, 26.0),
        TextStyle::Subheading,
        theme.text_primary,
        TextAlign::Leading,
        false,
    );

    // Строка переключателя «Приватные окна: Вкл.».
    let row_y = card.y + 78.0;
    ctx.draw_line(
        Point::new(card.x + 14.0, row_y - 8.0),
        Point::new(card.right() - 14.0, row_y - 8.0),
        theme.border,
        1.0,
    );
    ctx.draw_text(
        allow_private_label,
        Rect::new(card.x + 16.0, row_y + 4.0, card.width - 84.0, 22.0),
        TextStyle::BodyStrong,
        theme.text_primary,
        TextAlign::Leading,
        false,
    );
    let pill = Rect::new(card.right() - 56.0, row_y + 4.0, 40.0, 20.0);
    ctx.fill_rect(pill, theme.accent);
    ctx.fill_rect(
        Rect::new(pill.right() - 13.0, pill.y + 3.0, 10.0, 14.0),
        Color::WHITE,
    );
}

fn draw_step3_youtube_signed_in(ctx: &mut RenderContext<'_>, area: Rect, signed_in_label: &str) {
    let theme = *ctx.theme();
    let body = draw_browser_frame(ctx, area, "https://www.youtube.com", true, false);

    // Верхняя полоса сайта: нейтральные блоки + подсвеченный кружок профиля справа сверху.
    let bar = Rect::new(body.x + 10.0, body.y + 10.0, body.width - 20.0, 36.0);
    ctx.fill_rect(bar, theme.surface);
    ctx.fill_rect(
        Rect::new(bar.x + 10.0, bar.y + 10.0, 64.0, 16.0),
        theme.card_hover,
    );
    ctx.fill_rect(
        Rect::new(
            bar.x + 92.0,
            bar.y + 8.0,
            (bar.width - 170.0).max(40.0),
            20.0,
        ),
        theme.input_bg,
    );

    let av_c = Point::new(bar.right() - 22.0, bar.center().y);
    ctx.fill_circle(av_c, 13.0, theme.accent);
    ctx.stroke_circle(av_c, 17.0, Color::from_rgb_u8(56, 184, 96), 2.0);
    ctx.draw_text(
        "✓",
        Rect::new(av_c.x - 10.0, av_c.y - 10.0, 20.0, 20.0),
        TextStyle::Small,
        Color::WHITE,
        TextAlign::Center,
        false,
    );

    // Подпись «Вход выполнен» рядом со значком профиля.
    let badge = Rect::new(bar.right() - 156.0, bar.bottom() + 6.0, 148.0, 24.0);
    ctx.fill_rect(badge, Color::from_rgb_u8(28, 128, 62));
    ctx.draw_text(
        signed_in_label,
        Rect::new(badge.x + 6.0, badge.y + 4.0, badge.width - 12.0, 18.0),
        TextStyle::Small,
        Color::WHITE,
        TextAlign::Center,
        false,
    );

    // Абстрактная сетка 3×2 карточек (геометрия без логотипов/скриншотов).
    let grid_y = badge.bottom() + 12.0;
    let gap = 10.0;
    let cw = ((body.width - 24.0 - gap * 2.0) / 3.0).max(40.0);
    let ch = ((body.bottom() - grid_y - 12.0 - gap) / 2.0).clamp(28.0, 56.0);
    for row in 0..2 {
        for col in 0..3 {
            let rx = body.x + 12.0 + col as f32 * (cw + gap);
            let ry = grid_y + row as f32 * (ch + gap);
            ctx.fill_rect(Rect::new(rx, ry, cw, ch * 0.68), theme.card);
            ctx.fill_rect(
                Rect::new(rx, ry + ch * 0.74, cw * 0.8, 6.0),
                theme.border.with_alpha(0.6),
            );
        }
    }
}

fn draw_step4_export_file(
    ctx: &mut RenderContext<'_>,
    area: Rect,
    addon_label: &str,
    export_label: &str,
) {
    let theme = *ctx.theme();
    let body = draw_browser_frame(ctx, area, "https://www.youtube.com", true, true);

    // Всплывающая панель расширения справа сверху.
    let pop_w = 158.0;
    let pop = Rect::new(body.right() - pop_w - 14.0, body.y + 8.0, pop_w, 86.0);
    ctx.fill_rect(pop, theme.card);
    ctx.stroke_rect(pop, theme.accent, 2.0);
    ctx.draw_text(
        addon_label,
        Rect::new(pop.x + 10.0, pop.y + 8.0, pop.width - 20.0, 20.0),
        TextStyle::BodyStrong,
        theme.text_primary,
        TextAlign::Leading,
        false,
    );
    let exp_btn = Rect::new(pop.x + 14.0, pop.y + 40.0, pop.width - 28.0, 32.0);
    ctx.fill_rect(exp_btn, theme.accent);
    ctx.draw_text(
        export_label,
        Rect::new(exp_btn.x, exp_btn.y + 6.0, exp_btn.width, 20.0),
        TextStyle::BodyStrong,
        theme.accent_text,
        TextAlign::Center,
        false,
    );

    // Стрелка от «Export» к файлу `cookies.txt` снизу слева.
    let doc = Rect::new(body.x + 28.0, body.y + 72.0, 128.0, 96.0);
    draw_document_icon(ctx, doc, "cookies.txt");
    ctx.draw_line(
        Point::new(pop.x, exp_btn.center().y),
        Point::new(doc.right() + 12.0, doc.center().y),
        theme.accent,
        2.5,
    );
    // Наконечник стрелки.
    let tip = Point::new(doc.right() + 12.0, doc.center().y);
    ctx.draw_line(
        tip,
        Point::new(tip.x + 10.0, tip.y - 7.0),
        theme.accent,
        2.5,
    );
    ctx.draw_line(
        tip,
        Point::new(tip.x + 10.0, tip.y + 7.0),
        theme.accent,
        2.5,
    );
}

fn draw_step5_choose_encrypted(ctx: &mut RenderContext<'_>, area: Rect, encrypted_label: &str) {
    let theme = *ctx.theme();
    let cy = area.center().y;
    let doc_w = 104.0;
    let doc_h = 94.0;
    let doc = Rect::new(area.x + 10.0, cy - doc_h * 0.5, doc_w, doc_h);
    draw_document_icon(ctx, doc, "cookies.txt");

    // Замок (DPAPI) по центру.
    let lock_cx = area.center().x;
    let lock_box = Rect::new(lock_cx - 26.0, cy - 8.0, 52.0, 40.0);
    ctx.stroke_circle(Point::new(lock_cx, cy - 12.0), 16.0, theme.accent, 4.0);
    ctx.fill_rect(lock_box, theme.accent);
    ctx.fill_circle(Point::new(lock_cx, cy + 9.0), 5.0, theme.accent_text);
    ctx.fill_rect(
        Rect::new(lock_cx - 2.0, cy + 12.0, 4.0, 10.0),
        theme.accent_text,
    );
    ctx.draw_text(
        encrypted_label,
        Rect::new(lock_cx - 64.0, lock_box.bottom() + 10.0, 128.0, 22.0),
        TextStyle::Small,
        theme.text_secondary,
        TextAlign::Center,
        false,
    );

    // Плитка Yutate справа с галочкой.
    let app_tile = Rect::new(area.right() - 106.0, cy - 46.0, 96.0, 92.0);
    ctx.fill_rect(app_tile, theme.card);
    ctx.stroke_rect(app_tile, theme.accent, 2.0);
    ctx.fill_circle(
        Point::new(app_tile.center().x, app_tile.y + 34.0),
        18.0,
        theme.accent,
    );
    ctx.draw_text(
        "✓",
        Rect::new(app_tile.x, app_tile.y + 20.0, app_tile.width, 28.0),
        TextStyle::SectionTitle,
        theme.accent_text,
        TextAlign::Center,
        false,
    );
    ctx.draw_text(
        "Yutate",
        Rect::new(app_tile.x, app_tile.y + 60.0, app_tile.width, 22.0),
        TextStyle::BodyStrong,
        theme.text_primary,
        TextAlign::Center,
        false,
    );

    // Соединительные стрелки.
    for (x1, x2) in [
        (doc.right() + 8.0, lock_box.x - 10.0),
        (lock_box.right() + 10.0, app_tile.x - 8.0),
    ] {
        if x2 > x1 + 8.0 {
            ctx.draw_line(
                Point::new(x1, cy),
                Point::new(x2, cy),
                theme.border_strong,
                2.0,
            );
            ctx.draw_line(
                Point::new(x2, cy),
                Point::new(x2 - 7.0, cy - 6.0),
                theme.border_strong,
                2.0,
            );
            ctx.draw_line(
                Point::new(x2, cy),
                Point::new(x2 - 7.0, cy + 6.0),
                theme.border_strong,
                2.0,
            );
        }
    }
}

fn draw_document_icon(ctx: &mut RenderContext<'_>, r: Rect, label: &str) {
    let theme = *ctx.theme();
    ctx.fill_rect(r, theme.card);
    ctx.stroke_rect(r, theme.border_strong, 1.5);
    // Загнутый уголок сверху справа.
    let fold = 18.0;
    ctx.fill_rect(Rect::new(r.right() - fold, r.y, fold, fold), theme.surface);
    ctx.draw_line(
        Point::new(r.right() - fold, r.y),
        Point::new(r.right() - fold, r.y + fold),
        theme.border_strong,
        1.5,
    );
    ctx.draw_line(
        Point::new(r.right() - fold, r.y + fold),
        Point::new(r.right(), r.y + fold),
        theme.border_strong,
        1.5,
    );
    // Строки текста внутри документа.
    for i in 0..3 {
        let ly = r.y + 24.0 + i as f32 * 12.0;
        let lw = if i == 2 {
            r.width * 0.5
        } else {
            r.width - 28.0
        };
        ctx.fill_rect(Rect::new(r.x + 12.0, ly, lw.max(16.0), 4.0), theme.border);
    }
    ctx.draw_text(
        label,
        Rect::new(r.x + 4.0, r.bottom() - 26.0, r.width - 8.0, 20.0),
        TextStyle::Small,
        theme.accent,
        TextAlign::Center,
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use metro_ui::{strings, Lang};

    #[test]
    fn all_cookie_errors_localized_in_ru_en_uk() {
        let keys = [
            "error_cookies_format",
            "error_cookies_no_youtube",
            "error_cookies_not_signed_in",
            "error_cookies_expired",
            "error_cookies_relogin",
            "error_cookies_read",
        ];
        for lang in [Lang::Ru, Lang::En, Lang::Uk] {
            let s = strings(lang);
            for k in keys {
                let text = s.error_text(k);
                assert!(!text.is_empty(), "{lang:?} empty for {k}");
                assert_ne!(
                    text, s.error_extract_generic,
                    "{lang:?} fell back to generic for {k}"
                );
            }
        }
    }

    #[test]
    fn maps_cookie_error_keys_cleanly() {
        assert_eq!(
            map_import_error_key("error_cookies_format"),
            "error_cookies_format"
        );
        assert_eq!(
            map_import_error_key("error_cookies_no_youtube"),
            "error_cookies_no_youtube"
        );
        assert_eq!(
            map_import_error_key("error_cookies_not_signed_in"),
            "error_cookies_not_signed_in"
        );
        assert_eq!(
            map_import_error_key("error_cookies_expired"),
            "error_cookies_expired"
        );
        assert_eq!(map_import_error_key("unknown"), "error_cookies_read");
    }
}
