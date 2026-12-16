//! Временная страница видео-заглушка (1.B3, заменяется на полноценный плеер в 1.A3):
//! - записывает просмотр в локальную историю (`services::record_view`);
//! - показывает крупную миниатюру, название, канал (кнопка → `ChannelPage`), описание и колонку «Далее»;
//! - запрашивает `DataRequest::Video(id)` через `crate::services`.

use metro_ui::widgets::{
    draw_compact_video_row, Button, ButtonStyle, ListEvent, VerticalList, VideoTileData,
};
use metro_ui::{
    AppMessage, ImageKey, InputEvent, Page, PageContext, Rect, RenderContext, Size, TextAlign,
    TextStyle,
};
use yt_core::thumbs::{video_thumb, ThumbSize};
use yt_core::{Item, VideoCard, VideoDetails};

use crate::pages::{page_left_margin, ChannelPage, LiveSelftest, SelftestStep};
use crate::services::{self, DataRequest, DataResult};

const SELFTEST_TIMER_ID: u32 = 205;

pub struct VideoStubPage {
    card: VideoCard,
    details: Option<VideoDetails>,
    pending_ticket: Option<u64>,
    recorded_history: bool,
    stub_badge: String,
    related_heading: String,
    description_heading: String,
    open_channel_btn: Button,
    related_cards: Vec<VideoCard>,
    related_list: VerticalList<VideoTileData>,
    poster_rect: Rect,
    size: Size,
    selftest: Option<LiveSelftest>,
}

impl VideoStubPage {
    pub fn new(s: &metro_ui::Strings, card: VideoCard, selftest: Option<LiveSelftest>) -> Self {
        let ch_label = if card.channel.name.is_empty() {
            s.channel_open_button.to_string()
        } else {
            format!("{}: {}", s.channel_open_button, card.channel.name)
        };
        let mut open_channel_btn = Button::new(ch_label, ButtonStyle::Accent);
        open_channel_btn.enabled = !card.channel.id.is_empty();

        Self {
            card,
            details: None,
            pending_ticket: None,
            recorded_history: false,
            stub_badge: s.video_stub_badge.to_string(),
            related_heading: s.video_related_heading.to_string(),
            description_heading: s.video_description_heading.to_string(),
            open_channel_btn,
            related_cards: Vec::new(),
            related_list: VerticalList::new(84.0, 10.0),
            poster_rect: Rect::default(),
            size: Size::default(),
            selftest,
        }
    }

    fn channel_id(&self) -> &str {
        if let Some(d) = &self.details {
            if !d.channel.id.is_empty() {
                return &d.channel.id;
            }
        }
        &self.card.channel.id
    }

    fn channel_name(&self) -> &str {
        if let Some(d) = &self.details {
            if !d.channel.name.is_empty() {
                return &d.channel.name;
            }
        }
        &self.card.channel.name
    }

    fn open_channel(&self, ctx: &mut PageContext<'_>) {
        let id = self.channel_id().to_string();
        if id.is_empty() {
            return;
        }
        let name = self.channel_name().to_string();
        let s = ctx.strings();
        ctx.navigate(Box::new(ChannelPage::new(
            s,
            id,
            name,
            self.selftest.clone(),
        )));
    }

    fn advance_selftest(&mut self, ctx: &mut PageContext<'_>) {
        let Some(st) = self.selftest.clone() else {
            return;
        };
        let (step, ticks) = st.tick();
        match step {
            SelftestStep::VideoToChannel => {
                let has_channel = !self.channel_id().is_empty();
                if (has_channel && ticks >= 4) || ticks >= 20 {
                    if has_channel {
                        platform::logging::info(&format!(
                            "selftest_stage=video_to_channel id={} channel={}",
                            self.card.id,
                            self.channel_id()
                        ));
                        st.set_step(SelftestStep::ChannelVideos);
                        self.open_channel(ctx);
                    } else {
                        st.set_step(SelftestStep::BackToSearch);
                        ctx.go_back();
                    }
                }
            }
            SelftestStep::BackToVideo if ticks >= 2 => {
                st.set_step(SelftestStep::BackToSearch);
                ctx.go_back();
            }
            _ => {}
        }
    }
}

impl Page for VideoStubPage {
    fn title(&self) -> String {
        if let Some(d) = &self.details {
            if !d.title.is_empty() {
                return d.title.clone();
            }
        }
        self.card.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        let s = ctx.strings();
        self.stub_badge = s.video_stub_badge.to_string();
        self.related_heading = s.video_related_heading.to_string();
        self.description_heading = s.video_description_heading.to_string();

        if !self.recorded_history {
            self.recorded_history = true;
            // Сохраняем текущую позицию из истории, если она уже была (чтобы заглушка не затирала прогресс).
            // В режиме самотеста записываем тестовый прогресс 40%, чтобы проверить полоску на Главной.
            let (pos, dur) = if self.selftest.is_some() {
                (240.0, 600.0)
            } else {
                services::history()
                    .get(&self.card.id)
                    .map(|e| (e.position_secs, e.duration_secs))
                    .unwrap_or((0.0, 0.0))
            };
            services::record_view(ctx, &self.card, pos, dur);
        }

        if self.details.is_none() && self.pending_ticket.is_none() {
            let ticket = services::request(ctx, DataRequest::Video(self.card.id.clone()));
            self.pending_ticket = Some(ticket);
        }

        if let Some(st) = &self.selftest {
            if st.step() != SelftestStep::Done {
                ctx.schedule_timer(SELFTEST_TIMER_ID, 250);
            }
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {}

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        let left = page_left_margin(size.width);
        let right_pad = 40.0;
        let col_gap = 32.0;
        let usable_w = (size.width - left - right_pad).max(400.0);
        let left_w = (usable_w * 0.62).clamp(320.0, 820.0);
        let poster_h = (left_w * 9.0 / 16.0).min((size.height * 0.56).max(180.0));
        let poster_w = poster_h * 16.0 / 9.0;
        self.poster_rect = Rect::new(left, 8.0, poster_w, poster_h);

        let btn_y = self.poster_rect.bottom() + 48.0;
        let btn_w = (left_w * 0.6).clamp(200.0, 360.0);
        self.open_channel_btn
            .set_rect(Rect::new(left, btn_y, btn_w, 44.0));

        let right_x = left + left_w + col_gap;
        let right_w = (size.width - right_x - right_pad).max(200.0);
        self.related_list.set_bounds(Rect::new(
            right_x,
            44.0,
            right_w,
            (size.height - 60.0).max(180.0),
        ));
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let left = page_left_margin(self.size.width);

        // 1. Постер видео 16:9 (`hqdefault.jpg`) + заметка о плеере 1.A3.
        let thumb_url = video_thumb(&self.card.id, ThumbSize::High);
        let key = ImageKey::new(
            thumb_url,
            (self.poster_rect.width * ctx.dpi_scale())
                .round()
                .max(160.0) as u32,
            (self.poster_rect.height * ctx.dpi_scale())
                .round()
                .max(90.0) as u32,
        );
        if !ctx.draw_image(self.poster_rect, &key) {
            ctx.fill_rect(self.poster_rect, theme.placeholder);
        }
        ctx.stroke_rect(self.poster_rect, theme.border, 1.0);

        let bar_h = 40.0;
        let bar_rect = Rect::new(
            self.poster_rect.x,
            self.poster_rect.bottom() - bar_h,
            self.poster_rect.width,
            bar_h,
        );
        ctx.fill_rect(bar_rect, metro_ui::Color::from_rgba_u8(12, 12, 12, 210));
        ctx.draw_text(
            &self.stub_badge,
            Rect::new(
                bar_rect.x + 14.0,
                bar_rect.y + 10.0,
                bar_rect.width - 28.0,
                22.0,
            ),
            TextStyle::Body,
            metro_ui::Color::WHITE,
            TextAlign::Leading,
            false,
        );

        // 2. Метаданные + кнопка «Открыть канал» + описание.
        let meta = if let Some(d) = &self.details {
            [
                d.views_text.as_str(),
                d.date_text.as_str(),
                d.subscribers_text.as_str(),
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
        } else {
            [
                self.card.channel.name.as_str(),
                self.card.views_text.as_str(),
                self.card.published_text.as_str(),
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
        };
        ctx.draw_text(
            &meta,
            Rect::new(
                left,
                self.poster_rect.bottom() + 14.0,
                self.poster_rect.width,
                24.0,
            ),
            TextStyle::Body,
            theme.text_secondary,
            TextAlign::Leading,
            false,
        );

        self.open_channel_btn.render(ctx);

        if let Some(d) = &self.details {
            if !d.description.is_empty() {
                let desc_top = self.open_channel_btn.rect.bottom() + 16.0;
                let desc_h = (self.size.height - desc_top - 16.0).max(0.0);
                if desc_h >= 40.0 {
                    ctx.draw_text(
                        &self.description_heading,
                        Rect::new(left, desc_top, self.poster_rect.width, 22.0),
                        TextStyle::BodyStrong,
                        theme.text_primary,
                        TextAlign::Leading,
                        false,
                    );
                    ctx.draw_text(
                        &d.description,
                        Rect::new(
                            left,
                            desc_top + 24.0,
                            self.poster_rect.width,
                            (desc_h - 24.0).max(16.0),
                        ),
                        TextStyle::Small,
                        theme.text_secondary,
                        TextAlign::Leading,
                        true,
                    );
                }
            }
        }

        // 3. Правая колонка «Далее».
        let lb = self.related_list.bounds();
        ctx.draw_text(
            &self.related_heading,
            Rect::new(lb.x, 8.0, lb.width, 30.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Leading,
            false,
        );
        self.related_list
            .render(ctx, |rctx, _idx, item, rect, hov, prs| {
                draw_compact_video_row(rctx, rect, item, hov, prs);
            });
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        let (dirty, clicked) = self.open_channel_btn.on_input(ev);
        if dirty {
            ctx.request_redraw();
        }
        if clicked {
            self.open_channel(ctx);
            return true;
        }

        let (list_dirty, list_ev) = self.related_list.on_input(ev);
        if list_dirty {
            ctx.request_redraw();
            if self.related_list.is_moving() {
                ctx.set_animating(true);
            }
        }
        if let ListEvent::Clicked(idx) = list_ev {
            if let Some(card) = self.related_cards.get(idx).cloned() {
                let s = ctx.strings();
                ctx.navigate(Box::new(VideoStubPage::new(s, card, self.selftest.clone())));
            }
            return true;
        }
        list_dirty
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        match msg {
            AppMessage::ImageReady(_) => {
                ctx.request_redraw();
            }
            AppMessage::Timer(SELFTEST_TIMER_ID) => {
                self.advance_selftest(ctx);
            }
            other => {
                let Some(ticket) = self.pending_ticket else {
                    return;
                };
                let Some(reply) = services::take_reply(&other, ticket) else {
                    return;
                };
                self.pending_ticket = None;
                match reply {
                    Ok(DataResult::Video(details)) => {
                        let s = ctx.strings();
                        let tiles = services::video_tiles(&details.related.items, s.live_badge);
                        self.related_cards = details
                            .related
                            .items
                            .iter()
                            .filter_map(|i| match i {
                                Item::Video(v) => Some(v.clone()),
                                _ => None,
                            })
                            .collect();
                        self.related_list.set_items(tiles, false);

                        if !details.channel.id.is_empty() {
                            self.open_channel_btn.enabled = true;
                            if !details.channel.name.is_empty() {
                                self.open_channel_btn.set_label(format!(
                                    "{}: {}",
                                    s.channel_open_button, details.channel.name
                                ));
                            }
                        }
                        self.details = Some(*details);
                        ctx.request_redraw();
                    }
                    Err(e) => {
                        platform::logging::warn(&format!("video details failed: {}", e.detail));
                    }
                    _ => {}
                }
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let (list_anim, _) = self.related_list.tick(dt_sec);
        if list_anim {
            ctx.request_redraw();
        }
        list_anim
    }
}
