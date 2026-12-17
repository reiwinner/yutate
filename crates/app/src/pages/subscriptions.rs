//! Страница «Все подписки» (задача 1.B4):
//! - список каналов из `DataRequest::Subscriptions` (кэш на сессию из `DataApi::subscriptions`);
//! - клик по каналу → `ChannelPage` (1.B3);
//! - кнопка «Обновить» (и в панели команд) сбрасывает кэш и перечитывает подписки;
//! - при `NeedsRelogin` перенаправляет на `LoginPage`;
//! - без входа — локальные подписки (`services::local_subs`), со входом — подписки аккаунта плюс локальные.

use metro_ui::widgets::{Button, ButtonStyle, ListEvent, ProgressRing, StatusView, VerticalList};
use metro_ui::{
    AppMessage, CommandAction, ImageKey, InputEvent, Page, PageContext, Rect, RenderContext, Size,
    Strings, TextAlign, TextStyle,
};
use yt_core::ChannelCard;

use crate::account;
use crate::pages::{page_left_margin, ChannelPage, LoginPage};
use crate::services::{self, DataRequest, DataResult};

const CMD_REFRESH_SUBS: &str = "subs:refresh";

enum SubsState {
    Idle,
    Loading { ticket: u64 },
    Ready,
    Error { needs_relogin: bool },
}

pub struct SubscriptionsPage {
    title: String,
    loading_label: String,
    count_prefix: String,
    state: SubsState,
    relogin_prompted: bool,

    refresh_btn: Button,
    loading_ring: ProgressRing,
    status_view: StatusView,
    list: VerticalList<ChannelCard>,
    size: Size,
}

impl SubscriptionsPage {
    pub fn new(s: &Strings) -> Self {
        Self {
            title: s.home_all_subscriptions.to_string(),
            loading_label: s.subs_loading.to_string(),
            count_prefix: s.subs_channels_count_prefix.to_string(),
            state: SubsState::Idle,
            relogin_prompted: false,
            refresh_btn: Button::new(s.subs_refresh, ButtonStyle::Standard),
            loading_ring: ProgressRing::new(false),
            status_view: StatusView::new(
                "★",
                s.subs_empty_channels_title,
                s.subs_empty_channels_message,
                None,
            ),
            list: VerticalList::new(72.0, 10.0),
            size: Size::default(),
        }
    }

    fn start_load(&mut self, ctx: &mut PageContext<'_>, force_refresh: bool) {
        if force_refresh {
            services::invalidate_subscriptions_cache();
        } else if let Some(cached) = services::cached_subscriptions() {
            self.apply_channels(ctx, services::merge_local_channels(cached));
            return;
        }

        self.list.set_items(Vec::new(), false);
        let ticket = services::request(ctx, DataRequest::Subscriptions);
        self.state = SubsState::Loading { ticket };
        self.loading_ring.set_active(true);
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn apply_channels(&mut self, ctx: &mut PageContext<'_>, channels: Vec<ChannelCard>) {
        self.loading_ring.set_active(false);
        self.relogin_prompted = false;
        self.list.set_items(channels, false);
        self.state = SubsState::Ready;
        if self.list.is_empty() {
            let s = ctx.strings();
            self.status_view = if services::oauth_signed_in() {
                StatusView::new(
                    "★",
                    s.subs_empty_channels_title,
                    s.subs_empty_channels_message,
                    Some(s.subs_refresh),
                )
            } else {
                StatusView::new(
                    "★",
                    s.subs_local_empty_title,
                    s.subs_local_empty_message,
                    None,
                )
            };
        }
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }

    fn set_error(&mut self, ctx: &mut PageContext<'_>, key: &'static str, needs_relogin: bool) {
        self.loading_ring.set_active(false);
        self.state = SubsState::Error { needs_relogin };
        let s = ctx.strings();
        let action = if needs_relogin {
            Some(s.subs_relogin_button)
        } else {
            Some(s.retry_button)
        };
        self.status_view = StatusView::new("!", s.error_heading, s.error_text(key), action);
        let sz = self.size;
        self.layout(ctx, sz);
        ctx.request_redraw();
    }
}

impl Page for SubscriptionsPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.title = s.home_all_subscriptions.to_string();
        self.loading_label = s.subs_loading.to_string();
        self.count_prefix = s.subs_channels_count_prefix.to_string();
        self.refresh_btn.set_label(s.subs_refresh);

        let signed_in = account::session()
            .map(|sess| sess.is_signed_in())
            .unwrap_or(false);
        if !signed_in && !services::local_subs().is_empty() {
            // Подписки без входа: список локальный, перечитываем при каждом показе
            // (могли отписаться на странице канала).
            if !matches!(self.state, SubsState::Loading { .. }) {
                self.start_load(ctx, false);
            }
            return;
        }
        if !signed_in {
            if !self.relogin_prompted && account::session().is_some() {
                self.relogin_prompted = true;
                self.set_error(ctx, "error_auth_relogin", true);
                ctx.navigate(Box::new(LoginPage::new(s)));
            } else {
                let key = if account::session().is_some() {
                    "error_auth_relogin"
                } else {
                    "error_auth_not_configured"
                };
                self.set_error(ctx, key, account::session().is_some());
            }
            return;
        }

        if matches!(self.state, SubsState::Idle | SubsState::Error { .. }) {
            self.start_load(ctx, false);
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {}

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 48.0;

        self.refresh_btn
            .set_rect(Rect::new(size.width - right_pad - 144.0, 6.0, 144.0, 40.0));

        let top = 58.0;
        let body_h = (size.height - top - 16.0).max(200.0);
        let list_w = (size.width - left - right_pad).clamp(320.0, 880.0);
        self.list.set_bounds(Rect::new(left, top, list_w, body_h));

        let cx = size.width * 0.5;
        let cy = top + body_h * 0.45;
        self.loading_ring
            .set_rect(Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0));
        self.status_view
            .set_bounds(Rect::new(0.0, top, size.width, body_h));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);

        if matches!(self.state, SubsState::Ready) {
            let meta = format!("{} {}", self.count_prefix, self.list.len());
            ctx.draw_text(
                &meta,
                Rect::new(left, 14.0, 320.0, 26.0),
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Leading,
                false,
            );
            self.refresh_btn.render(ctx);
        }

        match &self.state {
            SubsState::Idle => {}
            SubsState::Loading { .. } => {
                self.loading_ring.render(ctx);
                let ly = self.loading_ring.rect.bottom() + 14.0;
                ctx.draw_text(
                    &self.loading_label,
                    Rect::new(40.0, ly, (self.size.width - 80.0).max(160.0), 26.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );
            }
            SubsState::Error { .. } => {
                self.status_view.render(ctx);
            }
            SubsState::Ready => {
                if self.list.is_empty() {
                    self.status_view.render(ctx);
                } else {
                    self.list.render(ctx, |rctx, _idx, ch, rect, hov, prs| {
                        draw_subscription_row(rctx, rect, ch, hov, prs);
                    });
                }
            }
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        if matches!(self.state, SubsState::Ready) {
            let (dirty, clicked) = self.refresh_btn.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked {
                self.start_load(ctx, true);
                return true;
            }
        }

        match self.state {
            SubsState::Error { needs_relogin } => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    if needs_relogin {
                        let s = ctx.strings();
                        ctx.navigate(Box::new(LoginPage::new(s)));
                    } else {
                        self.start_load(ctx, true);
                    }
                    return true;
                }
                return false;
            }
            SubsState::Ready if self.list.is_empty() => {
                let (dirty, clicked) = self.status_view.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    self.start_load(ctx, true);
                    return true;
                }
                return false;
            }
            SubsState::Ready => {
                let (dirty, list_ev) = self.list.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                    if self.list.is_moving() {
                        ctx.set_animating(true);
                    }
                }
                if let ListEvent::Clicked(idx) = list_ev {
                    if let Some(ch) = self.list.items().get(idx).cloned() {
                        let s = ctx.strings();
                        ctx.navigate(Box::new(ChannelPage::new(
                            s,
                            ch.channel.id,
                            ch.channel.name,
                            None,
                        )));
                    }
                    return true;
                }
                return dirty;
            }
            _ => {}
        }

        false
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(_) => {
                ctx.request_redraw();
            }
            other => {
                let SubsState::Loading { ticket } = self.state else {
                    return;
                };
                let Some(reply) = services::take_reply(&other, ticket) else {
                    return;
                };
                match reply {
                    Ok(DataResult::Subscriptions(channels)) => {
                        self.apply_channels(ctx, channels);
                    }
                    Err(e) => {
                        platform::logging::warn(&format!("subscriptions failed: {}", e.detail));
                        let s = ctx.strings();
                        self.set_error(ctx, e.l10n_key, e.needs_relogin);
                        if e.needs_relogin && !self.relogin_prompted {
                            self.relogin_prompted = true;
                            ctx.show_toast(s.error_text(e.l10n_key).to_string());
                            ctx.navigate(Box::new(LoginPage::new(s)));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let reduced = ctx.theme().reduced_motion;
        let mut anim = false;
        if self.loading_ring.tick(dt_sec, reduced) {
            ctx.request_redraw();
            anim = true;
        }
        let (list_anim, _) = self.list.tick(dt_sec);
        if list_anim {
            ctx.request_redraw();
            anim = true;
        }
        anim
    }

    fn command_bar_actions(&self, ctx: &PageContext<'_>) -> Vec<CommandAction> {
        vec![CommandAction::new(
            CMD_REFRESH_SUBS,
            "↻",
            ctx.strings().subs_refresh,
        )]
    }

    fn on_command(&mut self, ctx: &mut PageContext<'_>, action_id: &str) -> bool {
        if action_id == CMD_REFRESH_SUBS {
            self.start_load(ctx, true);
            return true;
        }
        false
    }
}

fn draw_subscription_row(
    ctx: &mut RenderContext<'_>,
    rect: Rect,
    ch: &ChannelCard,
    hovered: bool,
    pressed: bool,
) {
    let theme = *ctx.theme();
    let bg = if pressed {
        theme.accent
    } else if hovered {
        theme.card_hover
    } else {
        theme.card
    };
    ctx.fill_rect(rect, bg);
    ctx.stroke_rect(rect, theme.border.with_alpha(0.35), 1.0);

    let av_size = 52.0;
    let av_rect = Rect::new(
        rect.x + 12.0,
        rect.y + (rect.height - av_size) * 0.5,
        av_size,
        av_size,
    );
    let mut drew_avatar = false;
    if let Some(url) = &ch.channel.avatar_url {
        let px = (av_size * ctx.dpi_scale()).round().max(48.0) as u32;
        let key = ImageKey::new(url.clone(), px, px);
        drew_avatar = ctx.draw_image(av_rect, &key);
    }
    if !drew_avatar {
        ctx.fill_circle(
            av_rect.center(),
            av_size * 0.5,
            if pressed {
                theme.accent_text.with_alpha(0.25)
            } else {
                theme.accent
            },
        );
        let initial: String = ch.channel.name.chars().take(1).collect();
        ctx.draw_text(
            &initial,
            Rect::new(av_rect.x, av_rect.y + 12.0, av_rect.width, 28.0),
            TextStyle::Subheading,
            theme.accent_text,
            TextAlign::Center,
            false,
        );
    }

    let fg = if pressed {
        theme.accent_text
    } else {
        theme.text_primary
    };
    let muted = if pressed {
        theme.accent_text.with_alpha(0.85)
    } else {
        theme.text_secondary
    };

    let text_x = av_rect.right() + 16.0;
    let text_w = (rect.right() - text_x - 44.0).max(80.0);
    ctx.draw_text(
        &ch.channel.name,
        Rect::new(text_x, rect.y + (rect.height - 26.0) * 0.5, text_w, 26.0),
        TextStyle::Subheading,
        fg,
        TextAlign::Leading,
        false,
    );

    ctx.draw_text(
        "›",
        Rect::new(
            rect.right() - 36.0,
            rect.y + (rect.height - 32.0) * 0.5,
            24.0,
            32.0,
        ),
        TextStyle::SectionTitle,
        muted,
        TextAlign::Center,
        false,
    );
}
