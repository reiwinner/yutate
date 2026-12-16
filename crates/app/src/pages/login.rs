//! Экран входа через Google (OAuth 2.0 device flow, задача 1.B4):
//! - QR-код на `DeviceCode::qr_url()` (крейт `qrcodegen`, отрисовка модулями Direct2D, тихая зона 4 модуля);
//! - крупный код `user_code` и короткий адрес `google.com/device`;
//! - обратный отсчёт «Код действует N мин» и фоновый опрос `auth::poll_token` с учётом `SlowDown`;
//! - «Отмена», экран «Вы вошли» с автовозвратом, понятные ошибки через `error_text`.

use std::time::{Duration, Instant};

use metro_ui::widgets::{Button, ButtonStyle, ProgressRing, StatusView};
use metro_ui::{
    AppMessage, Color, InputEvent, Page, PageContext, Rect, RenderContext, Size, Strings,
    TextAlign, TextStyle, ThemeMode,
};
use qrcodegen::{QrCode, QrCodeEcc};
use yt_core::auth::DeviceCode;

use crate::pages::{page_left_margin, CookieLoginPage};
use crate::services::{self, DataRequest, DataResult, DevicePollResult};

/// Тихая зона вокруг QR-кода по стандарту ISO/IEC 18004 (задача 1.B4: ровно 4 модуля).
const QR_QUIET_MODULES: i32 = 4;
const LOGIN_TICK_TIMER_ID: u32 = 210;
const SUCCESS_RETURN_TIMER_ID: u32 = 211;
const MAX_CONSECUTIVE_POLL_NET_ERRORS: u32 = 3;

/// Предвычисленная матрица QR-кода (без повторного кодирования на каждом кадре).
#[derive(Debug, Clone)]
pub(crate) struct QrMatrix {
    pub size: i32,
    modules: Vec<bool>,
}

impl QrMatrix {
    pub fn encode(text: &str) -> Option<Self> {
        let qr = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
        let size = qr.size();
        let mut modules = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                modules.push(qr.get_module(x, y));
            }
        }
        Some(Self { size, modules })
    }

    pub fn get(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.size || y >= self.size {
            return false;
        }
        self.modules[(y * self.size + x) as usize]
    }
}

enum LoginState {
    RequestingCode {
        ticket: u64,
    },
    WaitingForUser {
        code: DeviceCode,
        qr: Option<QrMatrix>,
        started_at: Instant,
        interval_secs: u64,
        next_poll_at: Instant,
        poll_ticket: Option<u64>,
        consecutive_net_errors: u32,
        last_shown_minutes: Option<u64>,
    },
    SignedIn,
    Failed,
}

pub struct LoginPage {
    title: String,
    state: LoginState,

    // Локализованные подписи (обновляются в `on_enter`).
    preparing_label: String,
    qr_caption: String,
    step_open_label: String,
    step_code_label: String,
    waiting_hint: String,
    success_title: String,
    success_subtitle: String,
    timer_text: String,

    // Виджеты.
    loading_ring: ProgressRing,
    poll_ring: ProgressRing,
    cancel_btn: Button,
    cookies_btn: Button,
    continue_btn: Button,
    status_view: StatusView,

    // Геометрия.
    size: Size,
    qr_area: Rect,
    right_col_x: f32,
    right_col_w: f32,
    code_box_rect: Rect,
}

impl LoginPage {
    pub fn new(s: &Strings) -> Self {
        Self {
            title: s.login_title.to_string(),
            state: LoginState::Failed,
            preparing_label: s.login_preparing.to_string(),
            qr_caption: s.login_qr_caption.to_string(),
            step_open_label: s.login_step_open.to_string(),
            step_code_label: s.login_step_code.to_string(),
            waiting_hint: s.login_waiting_hint.to_string(),
            success_title: s.login_success_title.to_string(),
            success_subtitle: s.login_success_subtitle.to_string(),
            timer_text: String::new(),
            loading_ring: ProgressRing::new(false),
            poll_ring: ProgressRing::new(false),
            cancel_btn: Button::new(s.cancel_button, ButtonStyle::Standard),
            cookies_btn: Button::new(s.cookies_sign_in_button, ButtonStyle::Standard),
            continue_btn: Button::new(s.continue_button, ButtonStyle::Accent),
            status_view: StatusView::new("!", s.error_heading, "", Some(s.retry_button)),
            size: Size::default(),
            qr_area: Rect::default(),
            right_col_x: 0.0,
            right_col_w: 0.0,
            code_box_rect: Rect::default(),
        }
    }

    fn start_device_flow(&mut self, ctx: &mut PageContext<'_>) {
        ctx.cancel_timer(LOGIN_TICK_TIMER_ID);
        ctx.cancel_timer(SUCCESS_RETURN_TIMER_ID);
        let ticket = services::request(ctx, DataRequest::StartDeviceFlow);
        self.state = LoginState::RequestingCode { ticket };
        self.loading_ring.set_active(true);
        self.poll_ring.set_active(false);
        self.timer_text.clear();
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn set_failed(&mut self, ctx: &mut PageContext<'_>, key: &'static str) {
        ctx.cancel_timer(LOGIN_TICK_TIMER_ID);
        self.state = LoginState::Failed;
        self.loading_ring.set_active(false);
        self.poll_ring.set_active(false);
        let s = ctx.strings();
        let retry = if key == "error_auth_not_configured" {
            None
        } else {
            Some(s.retry_button)
        };
        self.status_view = StatusView::new("!", s.error_heading, s.error_text(key), retry);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn set_signed_in(&mut self, ctx: &mut PageContext<'_>) {
        ctx.cancel_timer(LOGIN_TICK_TIMER_ID);
        self.state = LoginState::SignedIn;
        self.loading_ring.set_active(false);
        self.poll_ring.set_active(false);
        ctx.schedule_timer(SUCCESS_RETURN_TIMER_ID, 1200);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn on_tick_timer(&mut self, ctx: &mut PageContext<'_>) {
        let now = Instant::now();
        let s = ctx.strings();
        let mut expired = false;
        let mut poll_req: Option<(DeviceCode, u64)> = None;
        let mut redraw = false;

        if let LoginState::WaitingForUser {
            code,
            started_at,
            interval_secs,
            next_poll_at,
            poll_ticket,
            last_shown_minutes,
            ..
        } = &mut self.state
        {
            let elapsed = started_at.elapsed().as_secs();
            if elapsed >= code.expires_in_secs {
                expired = true;
            } else {
                let remaining = code.expires_in_secs - elapsed;
                let bucket = if remaining < 60 {
                    0
                } else {
                    remaining.div_ceil(60)
                };
                if *last_shown_minutes != Some(bucket) {
                    *last_shown_minutes = Some(bucket);
                    self.timer_text = format_remaining_time(remaining, s);
                    redraw = true;
                }
                if poll_ticket.is_none() && now >= *next_poll_at {
                    poll_req = Some((code.clone(), *interval_secs));
                }
            }
        }

        if expired {
            platform::logging::info("login: device code expired locally");
            self.set_failed(ctx, "error_auth_code_expired");
            return;
        }

        if let Some((code, interval_secs)) = poll_req {
            let ticket = services::request(
                ctx,
                DataRequest::PollDeviceToken {
                    code,
                    interval_secs,
                },
            );
            if let LoginState::WaitingForUser { poll_ticket, .. } = &mut self.state {
                *poll_ticket = Some(ticket);
            }
        }

        if redraw {
            ctx.request_redraw();
        }
    }
}

impl Page for LoginPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.title = s.login_title.to_string();
        self.preparing_label = s.login_preparing.to_string();
        self.qr_caption = s.login_qr_caption.to_string();
        self.step_open_label = s.login_step_open.to_string();
        self.step_code_label = s.login_step_code.to_string();
        self.waiting_hint = s.login_waiting_hint.to_string();
        self.success_title = s.login_success_title.to_string();
        self.success_subtitle = s.login_success_subtitle.to_string();
        self.cancel_btn.set_label(s.cancel_button);
        self.cookies_btn.set_label(s.cookies_sign_in_button);
        self.continue_btn.set_label(s.continue_button);

        self.start_device_flow(ctx);
    }

    fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        ctx.cancel_timer(LOGIN_TICK_TIMER_ID);
        ctx.cancel_timer(SUCCESS_RETURN_TIMER_ID);
    }

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;

        let cx = size.width * 0.5;
        let cy = size.height * 0.42;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0));
        self.status_view.set_bounds(Rect::new(
            0.0,
            24.0,
            size.width,
            (size.height - 96.0).max(200.0),
        ));

        // Две колонки для экрана кода: слева QR-код, справа адрес + крупный код + таймер + «Отмена».
        let avail_w = (size.width - left - right_pad).max(520.0);
        let qr_side = (size.height - 180.0)
            .clamp(220.0, 300.0)
            .min(avail_w * 0.36);
        let content_top = ((size.height - (qr_side + 68.0)) * 0.38).clamp(28.0, 96.0);
        self.qr_area = Rect::new(left, content_top, qr_side, qr_side);

        let gap = 52.0;
        self.right_col_x = self.qr_area.right() + gap;
        self.right_col_w = (size.width - self.right_col_x - right_pad).clamp(320.0, 680.0);

        let code_y = content_top + 104.0;
        self.code_box_rect = Rect::new(self.right_col_x, code_y, self.right_col_w.min(580.0), 86.0);

        let timer_y = self.code_box_rect.bottom() + 22.0;
        self.poll_ring
            .set_rect(Rect::new(self.right_col_x, timer_y, 24.0, 24.0));

        match &self.state {
            LoginState::WaitingForUser { .. } => {
                self.cancel_btn
                    .set_rect(Rect::new(self.right_col_x, timer_y + 74.0, 152.0, 44.0));
                self.cookies_btn.set_rect(Rect::new(
                    self.right_col_x + 166.0,
                    timer_y + 74.0,
                    224.0,
                    44.0,
                ));
            }
            LoginState::RequestingCode { .. } => {
                self.cancel_btn
                    .set_rect(Rect::new(cx - 196.0, cy + 72.0, 156.0, 44.0));
                self.cookies_btn
                    .set_rect(Rect::new(cx - 24.0, cy + 72.0, 224.0, 44.0));
            }
            LoginState::Failed => {
                self.cancel_btn
                    .set_rect(Rect::new(cx - 196.0, size.height - 76.0, 156.0, 44.0));
                self.cookies_btn
                    .set_rect(Rect::new(cx - 24.0, size.height - 76.0, 224.0, 44.0));
            }
            LoginState::SignedIn => {
                self.continue_btn
                    .set_rect(Rect::new(cx - 104.0, cy + 92.0, 208.0, 44.0));
                self.cancel_btn.set_rect(Rect::default());
                self.cookies_btn.set_rect(Rect::default());
            }
        }
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();

        match &self.state {
            LoginState::RequestingCode { .. } => {
                self.loading_ring.render(ctx);
                let ly = self.loading_ring.rect.bottom() + 18.0;
                ctx.draw_text(
                    &self.preparing_label,
                    Rect::new(40.0, ly, (self.size.width - 80.0).max(200.0), 28.0),
                    TextStyle::Subheading,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );
                self.cancel_btn.render(ctx);
                self.cookies_btn.render(ctx);
            }
            LoginState::WaitingForUser { code, qr, .. } => {
                // 1. Левая колонка: QR-код с тихой зоной 4 модуля.
                if let Some(matrix) = qr {
                    draw_qr_code(ctx, self.qr_area, matrix, theme.border);
                }
                ctx.draw_text(
                    &self.qr_caption,
                    Rect::new(
                        self.qr_area.x - 12.0,
                        self.qr_area.bottom() + 14.0,
                        self.qr_area.width + 24.0,
                        40.0,
                    ),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    true,
                );

                // 2. Правая колонка: адрес `google.com/device` + крупный код + таймер + «Отмена».
                let x = self.right_col_x;
                let w = self.right_col_w;
                let top = self.qr_area.y;

                ctx.draw_text(
                    &self.step_open_label,
                    Rect::new(x, top, w, 24.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    false,
                );

                let short_url = display_verification_url(&code.verification_url);
                let url_color = if theme.mode == ThemeMode::Dark {
                    theme.accent_hover
                } else {
                    theme.accent
                };
                ctx.draw_text(
                    short_url,
                    Rect::new(x, top + 28.0, w, 38.0),
                    TextStyle::SectionTitle,
                    url_color,
                    TextAlign::Leading,
                    false,
                );

                ctx.draw_text(
                    &self.step_code_label,
                    Rect::new(x, top + 74.0, w, 24.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Leading,
                    false,
                );

                // Карточка с крупным кодом (подбираем размер шрифта так, чтобы 11-символьный код вида
                // `XXX-XXX-XXX` никогда не обрезался многоточием даже с широкими буквами).
                ctx.fill_rect(self.code_box_rect, theme.surface);
                ctx.stroke_rect(self.code_box_rect, theme.accent, 2.0);
                let use_large_code =
                    self.code_box_rect.width >= 520.0 && code.user_code.chars().count() <= 12;
                let (code_style, code_top_pad, code_h) = if use_large_code {
                    (TextStyle::PageTitle, 6.0, 72.0)
                } else {
                    (TextStyle::SectionTitle, 22.0, 44.0)
                };
                ctx.draw_text(
                    &code.user_code,
                    Rect::new(
                        self.code_box_rect.x + 12.0,
                        self.code_box_rect.y + code_top_pad,
                        (self.code_box_rect.width - 24.0).max(80.0),
                        code_h,
                    ),
                    code_style,
                    theme.text_primary,
                    TextAlign::Center,
                    false,
                );

                // Таймер и индикатор фонового опроса.
                self.poll_ring.render(ctx);
                let timer_x = self.poll_ring.rect.right() + 12.0;
                ctx.draw_text(
                    &self.timer_text,
                    Rect::new(
                        timer_x,
                        self.poll_ring.rect.y + 2.0,
                        (w - 36.0).max(160.0),
                        24.0,
                    ),
                    TextStyle::BodyStrong,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );

                ctx.draw_text(
                    &self.waiting_hint,
                    Rect::new(x, self.poll_ring.rect.bottom() + 10.0, w, 40.0),
                    TextStyle::Small,
                    theme.text_secondary,
                    TextAlign::Leading,
                    true,
                );

                self.cancel_btn.render(ctx);
                self.cookies_btn.render(ctx);
            }
            LoginState::SignedIn => {
                let cx = self.size.width * 0.5;
                let cy = self.size.height * 0.36;
                ctx.fill_circle(metro_ui::Point::new(cx, cy), 38.0, theme.accent);
                ctx.draw_text(
                    "✓",
                    Rect::new(cx - 38.0, cy - 28.0, 76.0, 56.0),
                    TextStyle::PageTitle,
                    theme.accent_text,
                    TextAlign::Center,
                    false,
                );
                ctx.draw_text(
                    &self.success_title,
                    Rect::new(40.0, cy + 54.0, (self.size.width - 80.0).max(200.0), 42.0),
                    TextStyle::SectionTitle,
                    theme.text_primary,
                    TextAlign::Center,
                    false,
                );
                ctx.draw_text(
                    &self.success_subtitle,
                    Rect::new(40.0, cy + 100.0, (self.size.width - 80.0).max(200.0), 28.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );
                self.continue_btn.render(ctx);
            }
            LoginState::Failed => {
                self.status_view.render(ctx);
                self.cancel_btn.render(ctx);
                self.cookies_btn.render(ctx);
            }
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        match &self.state {
            LoginState::SignedIn => {
                let (dirty, clicked) = self.continue_btn.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    ctx.go_back();
                    return true;
                }
                false
            }
            LoginState::Failed => {
                let (d1, retry_clicked) = self.status_view.on_input(ev);
                let (d2, cancel_clicked) = self.cancel_btn.on_input(ev);
                let (d3, cookies_clicked) = self.cookies_btn.on_input(ev);
                if d1 || d2 || d3 {
                    ctx.request_redraw();
                }
                if retry_clicked {
                    self.start_device_flow(ctx);
                    return true;
                }
                if cookies_clicked {
                    let s = ctx.strings();
                    ctx.replace(Box::new(CookieLoginPage::new(s)));
                    return true;
                }
                if cancel_clicked {
                    ctx.go_back();
                    return true;
                }
                false
            }
            LoginState::RequestingCode { .. } | LoginState::WaitingForUser { .. } => {
                let (d1, cancel_clicked) = self.cancel_btn.on_input(ev);
                let (d2, cookies_clicked) = self.cookies_btn.on_input(ev);
                if d1 || d2 {
                    ctx.request_redraw();
                }
                if cookies_clicked {
                    let s = ctx.strings();
                    ctx.replace(Box::new(CookieLoginPage::new(s)));
                    return true;
                }
                if cancel_clicked {
                    ctx.go_back();
                    return true;
                }
                false
            }
        }
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::Timer(LOGIN_TICK_TIMER_ID) => {
                self.on_tick_timer(ctx);
            }
            AppMessage::Timer(SUCCESS_RETURN_TIMER_ID) => {
                if matches!(self.state, LoginState::SignedIn) {
                    ctx.go_back();
                }
            }
            other => match &mut self.state {
                LoginState::RequestingCode { ticket } => {
                    let Some(reply) = services::take_reply(&other, *ticket) else {
                        return;
                    };
                    match reply {
                        Ok(DataResult::DeviceCode(code)) => {
                            let qr = QrMatrix::encode(&code.qr_url());
                            let qr_size = qr.as_ref().map(|m| m.size).unwrap_or(0);
                            let interval = code.interval_secs.max(1);
                            let expires = code.expires_in_secs;
                            let now = Instant::now();
                            platform::logging::info(&format!(
                                "login_screen_ready qr_size={qr_size} expires_s={expires} interval_s={interval}"
                            ));
                            self.timer_text = format_remaining_time(expires, ctx.strings());
                            self.state = LoginState::WaitingForUser {
                                code,
                                qr,
                                started_at: now,
                                interval_secs: interval,
                                next_poll_at: now + Duration::from_secs(interval),
                                poll_ticket: None,
                                consecutive_net_errors: 0,
                                last_shown_minutes: Some(expires.div_ceil(60)),
                            };
                            self.loading_ring.set_active(false);
                            self.poll_ring.set_active(true);
                            ctx.schedule_timer(LOGIN_TICK_TIMER_ID, 1000);
                            ctx.set_animating(true);
                            let sz = self.size;
                            self.layout(ctx, sz);
                            ctx.request_redraw();
                        }
                        Err(e) => {
                            platform::logging::warn(&format!(
                                "login device_code failed: {}",
                                e.detail
                            ));
                            self.set_failed(ctx, e.l10n_key);
                        }
                        _ => {}
                    }
                }
                LoginState::WaitingForUser {
                    interval_secs,
                    next_poll_at,
                    poll_ticket,
                    consecutive_net_errors,
                    ..
                } => {
                    let Some(t) = *poll_ticket else {
                        return;
                    };
                    let Some(reply) = services::take_reply(&other, t) else {
                        return;
                    };
                    *poll_ticket = None;
                    match reply {
                        Ok(DataResult::DevicePoll(DevicePollResult::Pending)) => {
                            *consecutive_net_errors = 0;
                            *next_poll_at = Instant::now() + Duration::from_secs(*interval_secs);
                        }
                        Ok(DataResult::DevicePoll(DevicePollResult::SlowDown(next_iv))) => {
                            *consecutive_net_errors = 0;
                            *interval_secs = next_iv.max(*interval_secs + 1);
                            *next_poll_at = Instant::now() + Duration::from_secs(*interval_secs);
                            platform::logging::info(&format!(
                                "login: poll slow_down new_interval_s={}",
                                *interval_secs
                            ));
                        }
                        Ok(DataResult::DevicePoll(DevicePollResult::SignedIn)) => {
                            self.set_signed_in(ctx);
                        }
                        Err(e) => {
                            if e.l10n_key == "error_network"
                                && *consecutive_net_errors + 1 < MAX_CONSECUTIVE_POLL_NET_ERRORS
                            {
                                *consecutive_net_errors += 1;
                                *next_poll_at =
                                    Instant::now() + Duration::from_secs(*interval_secs);
                                platform::logging::warn(&format!(
                                    "login: transient poll network error ({}/{}): {}",
                                    *consecutive_net_errors,
                                    MAX_CONSECUTIVE_POLL_NET_ERRORS,
                                    e.detail
                                ));
                            } else {
                                platform::logging::warn(&format!(
                                    "login poll failed: {}",
                                    e.detail
                                ));
                                self.set_failed(ctx, e.l10n_key);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let reduced = ctx.theme().reduced_motion;
        let mut anim = false;
        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        if self.poll_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        anim
    }
}

/// Отрисовка QR-кода модулями через Direct2D с тихой зоной ровно 4 модуля и привязкой к сетке пикселей.
fn draw_qr_code(ctx: &mut RenderContext<'_>, area: Rect, qr: &QrMatrix, frame_color: Color) {
    let total_modules = qr.size + QR_QUIET_MODULES * 2;
    if total_modules <= 0 || area.is_empty() {
        return;
    }
    let scale = ctx.dpi_scale().max(1.0);
    let avail_px = (area.width.min(area.height) * scale).floor();
    let mod_px = (avail_px / total_modules as f32).floor().max(2.0);
    let box_px = mod_px * total_modules as f32;
    let box_dip = box_px / scale;

    let ox_px = ((area.x + (area.width - box_dip) * 0.5) * scale).round();
    let oy_px = ((area.y + (area.height - box_dip) * 0.5) * scale).round();
    let ox = ox_px / scale;
    let oy = oy_px / scale;

    // Внешняя тонкая рамка за пределами тихой зоны (полезна на светлой теме).
    ctx.stroke_rect(
        Rect::new(ox - 1.0, oy - 1.0, box_dip + 2.0, box_dip + 2.0),
        frame_color.with_alpha(0.45),
        1.0,
    );
    // Чисто белый фон, включая 4 модуля тихой зоны со всех сторон.
    ctx.fill_rect(Rect::new(ox, oy, box_dip, box_dip), Color::WHITE);

    // Склеиваем горизонтальные серии чёрных модулей — меньше вызовов Direct2D и нет субпиксельных швов.
    for row in 0..qr.size {
        let y = (oy_px + (row + QR_QUIET_MODULES) as f32 * mod_px) / scale;
        let y_next = (oy_px + (row + QR_QUIET_MODULES + 1) as f32 * mod_px) / scale;
        let h = y_next - y;
        let mut col = 0;
        while col < qr.size {
            if !qr.get(col, row) {
                col += 1;
                continue;
            }
            let start = col;
            while col < qr.size && qr.get(col, row) {
                col += 1;
            }
            let x = (ox_px + (start + QR_QUIET_MODULES) as f32 * mod_px) / scale;
            let x_end = (ox_px + (col + QR_QUIET_MODULES) as f32 * mod_px) / scale;
            ctx.fill_rect(Rect::new(x, y, x_end - x, h), Color::BLACK);
        }
    }
}

/// Убирает схему и `www.` из адреса подтверждения (`https://www.google.com/device` → `google.com/device`).
pub(crate) fn display_verification_url(url: &str) -> &str {
    let trimmed = url.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://www.")
        .or_else(|| trimmed.strip_prefix("http://www."))
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
}

pub(crate) fn format_remaining_time(remaining_secs: u64, s: &Strings) -> String {
    if remaining_secs < 60 {
        s.login_expires_less_than_min.to_string()
    } else {
        let mins = remaining_secs.div_ceil(60);
        format!(
            "{} {} {}",
            s.login_expires_prefix, mins, s.login_expires_min_suffix
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metro_ui::{strings, Lang};

    #[test]
    fn encodes_device_flow_qr_url_with_valid_finder_patterns() {
        let qr = QrMatrix::encode("https://www.google.com/device?user_code=ABCD-EFGH")
            .expect("encode qr");
        assert!(qr.size >= 21);
        // Три угловых поисковых узора QR-кода всегда начинаются с чёрного модуля.
        assert!(qr.get(0, 0));
        assert!(qr.get(qr.size - 1, 0));
        assert!(qr.get(0, qr.size - 1));
        assert!(!qr.get(-1, 0));
        assert!(!qr.get(qr.size, 0));
    }

    #[test]
    fn formats_verification_url_and_timer() {
        assert_eq!(
            display_verification_url("https://www.google.com/device"),
            "google.com/device"
        );
        assert_eq!(
            display_verification_url("https://google.com/device/"),
            "google.com/device"
        );

        let ru = strings(Lang::Ru);
        assert_eq!(format_remaining_time(1800, ru), "Код действует 30 мин");
        assert_eq!(format_remaining_time(61, ru), "Код действует 2 мин");
        assert_eq!(format_remaining_time(59, ru), "Код действует менее 1 мин");
    }
}
