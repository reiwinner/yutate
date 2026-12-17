//! Страница «Комментарии» (4.3): ветки с ответами, сортировка «Популярные / Новые», подгрузка.
//!
//! Открывается кнопкой «Комментарии» на странице видео (загрузка только по запросу —
//! не при каждом открытии видео). Данные — `services::DataRequest::Comments/CommentsMore`
//! (`yt_core::comments`). Строки разной высоты: текст переносится, длинный сворачивается
//! до 6 строк с «Читать дальше». Держим не больше `MAX_ROWS` строк в памяти.

use std::time::Instant;

use metro_ui::scroll::InertialScroller;
use metro_ui::widgets::{Button, ButtonStyle, ProgressRing, StatusView};
use metro_ui::{
    AppMessage, Color, ImageKey, InputEvent, Key, Page, PageContext, Point, PointerButton, Rect,
    RenderContext, Size, Strings, TextAlign, TextStyle,
};
use yt_core::comments::{Comment, CommentsPage as CommentsData, SortOption};

use crate::pages::{page_left_margin, ChannelPage};
use crate::services::{self, DataRequest, DataResult};

/// Предел строк (веток + ответов) в памяти.
const MAX_ROWS: usize = 500;
const AVATAR: f32 = 40.0;
const REPLY_INDENT: f32 = 56.0;
const COLLAPSED_LINES: f32 = 6.0;
const ROW_GAP: f32 = 18.0;
const HEADER_H: f32 = 64.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepliesState {
    None,
    Collapsed,
    Loading(u64),
    Shown,
}

enum RowKind {
    Comment {
        c: Box<Comment>,
        /// Раскрыт ли длинный текст.
        expanded: bool,
        replies: RepliesState,
        /// Индекс строки-ветки для ответов.
        is_reply: bool,
    },
    /// «Ещё ответы» после показанных ответов ветки.
    MoreReplies { token: String, loading: Option<u64> },
}

struct Row {
    kind: RowKind,
    /// Геометрия с последней отрисовки (координаты контента, без прокрутки).
    y: f32,
    h: f32,
    /// Кликабельные области внутри строки (координаты контента).
    read_more: Rect,
    replies_btn: Rect,
    author: Rect,
}

impl Row {
    fn comment(c: Comment, is_reply: bool) -> Self {
        let replies = if !is_reply && c.replies_token.is_some() {
            RepliesState::Collapsed
        } else {
            RepliesState::None
        };
        Self {
            kind: RowKind::Comment {
                c: Box::new(c),
                expanded: false,
                replies,
                is_reply,
            },
            y: 0.0,
            h: 0.0,
            read_more: Rect::default(),
            replies_btn: Rect::default(),
            author: Rect::default(),
        }
    }
}

enum State {
    Loading(u64),
    Ready,
    Disabled,
    Error(&'static str),
}

/// Шаги автопроверки `--comments-selftest`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Selftest {
    WaitFirst,
    WaitSort,
    WaitReplies,
    WaitMore(u8),
    Done,
}

pub struct CommentsPage {
    video_id: String,
    title: String,
    state: State,
    count_text: String,
    sorts: Vec<SortOption>,
    sort_btns: Vec<Button>,
    rows: Vec<Row>,
    more_token: Option<String>,
    more_ticket: Option<u64>,

    scroller: InertialScroller,
    content_h: f32,
    layout_width: f32,
    layout_dirty: bool,
    press: Option<(Point, Instant)>,
    dragging: bool,

    ring: ProgressRing,
    status: StatusView,
    size: Size,

    s_loading: &'static str,
    s_read_more: &'static str,
    s_collapse: &'static str,
    s_replies: &'static str,
    s_more_replies: &'static str,
    s_pinned: &'static str,
    s_hearted: &'static str,
    s_likes: &'static str,
    s_load_more: &'static str,

    selftest: Option<(Selftest, Instant)>,
}

impl CommentsPage {
    pub fn new(s: &Strings, video_id: String, video_title: String) -> Self {
        Self {
            video_id,
            title: if video_title.is_empty() {
                s.comments_title.to_string()
            } else {
                format!("{} · {}", s.comments_title, video_title)
            },
            state: State::Error("error_youtube_failed"),
            count_text: String::new(),
            sorts: Vec::new(),
            sort_btns: Vec::new(),
            rows: Vec::new(),
            more_token: None,
            more_ticket: None,
            scroller: InertialScroller::new(0.0),
            content_h: 0.0,
            layout_width: 0.0,
            layout_dirty: true,
            press: None,
            dragging: false,
            ring: ProgressRing::new(false),
            status: StatusView::new("!", s.error_heading, "", Some(s.retry_button)),
            size: Size::default(),
            s_loading: s.comments_loading,
            s_read_more: s.comments_read_more,
            s_collapse: s.comments_collapse,
            s_replies: s.comments_replies,
            s_more_replies: s.comments_more_replies,
            s_pinned: s.comments_pinned,
            s_hearted: s.comments_hearted,
            s_likes: s.comments_likes,
            s_load_more: s.comments_loading_more,
            selftest: None,
        }
    }

    /// Автопроверка: загрузка → смена сортировки → ответы → две подгрузки → PASS и выход.
    pub fn with_selftest(mut self) -> Self {
        self.selftest = Some((Selftest::WaitFirst, Instant::now()));
        self
    }

    fn start(&mut self, ctx: &mut PageContext<'_>, req: DataRequest) {
        let ticket = services::request(ctx, req);
        self.state = State::Loading(ticket);
        self.rows.clear();
        self.more_token = None;
        self.more_ticket = None;
        self.scroller = InertialScroller::new(0.0);
        self.layout_dirty = true;
        self.ring.set_active(true);
        ctx.set_animating(true);
        ctx.request_redraw();
    }

    fn apply_first(&mut self, ctx: &mut PageContext<'_>, page: CommentsData) {
        self.ring.set_active(false);
        if page.disabled {
            self.state = State::Disabled;
            let s = ctx.strings();
            self.status = StatusView::new("✕", s.comments_title, s.comments_disabled, None);
            self.relayout_status();
            return;
        }
        if !page.count_text.is_empty() {
            self.count_text = page.count_text.replace('\u{a0}', " ");
        }
        if !page.sort_options.is_empty() {
            self.sorts = page.sort_options.clone();
            self.sort_btns = self
                .sorts
                .iter()
                .map(|o| {
                    Button::new(
                        o.title.clone(),
                        if o.selected {
                            ButtonStyle::Accent
                        } else {
                            ButtonStyle::Standard
                        },
                    )
                })
                .collect();
            self.layout_header();
        }
        self.state = State::Ready;
        self.append(page);
        if self.rows.is_empty() {
            let s = ctx.strings();
            self.status = StatusView::new("…", s.comments_title, s.comments_empty, None);
            self.relayout_status();
        }
        ctx.request_redraw();
    }

    fn append(&mut self, page: CommentsData) {
        for c in page.comments {
            if self.rows.len() >= MAX_ROWS {
                break;
            }
            let reply = c.is_reply;
            self.rows.push(Row::comment(c, reply));
        }
        self.more_token = if self.rows.len() >= MAX_ROWS {
            None
        } else {
            page.continuation
        };
        self.layout_dirty = true;
    }

    /// Вставить ответы после ветки `thread_idx` (и «Ещё ответы», если есть продолжение).
    fn insert_replies(&mut self, after: usize, page: CommentsData) -> usize {
        let mut at = after + 1;
        // Пропускаем уже показанные ответы этой ветки.
        while at < self.rows.len() {
            match &self.rows[at].kind {
                RowKind::Comment { is_reply: true, .. } => at += 1,
                _ => break,
            }
        }
        let mut n = 0;
        for c in page.comments {
            if self.rows.len() >= MAX_ROWS {
                break;
            }
            self.rows.insert(at, Row::comment(c, true));
            at += 1;
            n += 1;
        }
        if let Some(token) = page.continuation {
            if self.rows.len() < MAX_ROWS {
                self.rows.insert(
                    at,
                    Row {
                        kind: RowKind::MoreReplies {
                            token,
                            loading: None,
                        },
                        y: 0.0,
                        h: 0.0,
                        read_more: Rect::default(),
                        replies_btn: Rect::default(),
                        author: Rect::default(),
                    },
                );
            }
        }
        self.layout_dirty = true;
        n
    }

    fn list_rect(&self) -> Rect {
        let left = page_left_margin(self.size.width);
        let w = (self.size.width - left - 48.0).clamp(320.0, 900.0);
        Rect::new(
            left,
            HEADER_H,
            w,
            (self.size.height - HEADER_H - 8.0).max(100.0),
        )
    }

    fn layout_header(&mut self) {
        let lr = self.list_rect();
        let mut x = lr.right();
        for b in self.sort_btns.iter_mut().rev() {
            let w = 150.0;
            x -= w;
            b.set_rect(Rect::new(x, 10.0, w, 40.0));
            x -= 8.0;
        }
    }

    fn relayout_status(&mut self) {
        let lr = self.list_rect();
        self.status
            .set_bounds(Rect::new(0.0, lr.y, self.size.width, lr.height));
    }

    /// Высоты строк зависят от ширины текста — считаем в `render`, где есть измерение текста.
    fn measure_rows(&mut self, ctx: &RenderContext<'_>) {
        let lr = self.list_rect();
        if !self.layout_dirty && (self.layout_width - lr.width).abs() < 0.5 {
            return;
        }
        self.layout_width = lr.width;
        let line_h = ctx
            .measure_text("Ag", 1000.0, TextStyle::Body, false)
            .height
            .max(16.0);
        let mut y = 0.0;
        for row in &mut self.rows {
            match &row.kind {
                RowKind::Comment {
                    c,
                    expanded,
                    replies,
                    is_reply,
                } => {
                    let indent = if *is_reply { REPLY_INDENT } else { 0.0 };
                    let text_x = indent + AVATAR + 14.0;
                    let text_w = (lr.width - text_x - 8.0).max(120.0);
                    let mut h = 0.0;
                    if c.is_pinned {
                        h += 18.0;
                    }
                    h += 22.0; // имя и время
                    let full = ctx
                        .measure_text(&c.text, text_w, TextStyle::Body, true)
                        .height;
                    let max_collapsed = line_h * COLLAPSED_LINES;
                    let long = full > max_collapsed + 2.0;
                    let text_h = if long && !*expanded {
                        max_collapsed
                    } else {
                        full
                    };
                    h += text_h + 4.0;
                    row.read_more = if long {
                        let r = Rect::new(text_x, y + h, 200.0, 22.0);
                        h += 24.0;
                        r
                    } else {
                        Rect::default()
                    };
                    h += 22.0; // лайки, сердечко
                    row.replies_btn =
                        if !matches!(replies, RepliesState::None | RepliesState::Shown) {
                            let r = Rect::new(text_x, y + h, 220.0, 30.0);
                            h += 32.0;
                            r
                        } else {
                            Rect::default()
                        };
                    row.author = Rect::new(indent, y, text_x - indent + text_w, 22.0 + 18.0);
                    row.y = y;
                    row.h = h.max(AVATAR);
                    y += row.h + ROW_GAP;
                }
                RowKind::MoreReplies { .. } => {
                    row.replies_btn = Rect::new(REPLY_INDENT + AVATAR + 14.0, y, 220.0, 30.0);
                    row.y = y;
                    row.h = 30.0;
                    y += row.h + ROW_GAP;
                }
            }
        }
        if self.more_token.is_some() {
            y += 56.0; // место под индикатор подгрузки
        }
        self.content_h = y;
        self.scroller
            .set_max_offset((self.content_h - lr.height).max(0.0));
        self.layout_dirty = false;
    }

    fn maybe_load_more(&mut self, ctx: &mut PageContext<'_>) {
        if self.more_ticket.is_some() || !matches!(self.state, State::Ready) {
            return;
        }
        let Some(token) = self.more_token.clone() else {
            return;
        };
        let lr = self.list_rect();
        let bottom = self.scroller.offset_x() + lr.height;
        if bottom >= self.content_h - lr.height * 0.8 {
            self.more_ticket = Some(services::request(ctx, DataRequest::CommentsMore(token)));
            self.ring.set_active(true);
            ctx.set_animating(true);
        }
    }

    fn toggle_replies(&mut self, ctx: &mut PageContext<'_>, idx: usize) {
        let token = match &self.rows[idx].kind {
            RowKind::Comment {
                c,
                replies: RepliesState::Collapsed,
                ..
            } => c.replies_token.clone(),
            _ => None,
        };
        if let Some(token) = token {
            let t = services::request(ctx, DataRequest::CommentsMore(token));
            if let RowKind::Comment { replies, .. } = &mut self.rows[idx].kind {
                *replies = RepliesState::Loading(t);
            }
            self.layout_dirty = true;
            ctx.request_redraw();
        }
    }

    fn click(&mut self, ctx: &mut PageContext<'_>, pos: Point) -> bool {
        let lr = self.list_rect();
        if !lr.contains(pos) {
            return false;
        }
        let cy = pos.y - lr.y + self.scroller.offset_x();
        let cx = pos.x - lr.x;
        let p = Point::new(cx, cy);
        let Some(idx) = self.rows.iter().position(|r| cy >= r.y && cy < r.y + r.h) else {
            return false;
        };
        let row = &self.rows[idx];
        if row.read_more.contains(p) {
            if let RowKind::Comment { expanded, .. } = &mut self.rows[idx].kind {
                *expanded = !*expanded;
            }
            self.layout_dirty = true;
            ctx.request_redraw();
            return true;
        }
        if row.replies_btn.contains(p) {
            let more_token = match &row.kind {
                RowKind::MoreReplies {
                    token,
                    loading: None,
                } => Some(token.clone()),
                _ => None,
            };
            let is_comment = matches!(row.kind, RowKind::Comment { .. });
            if is_comment {
                self.toggle_replies(ctx, idx);
            } else if let Some(token) = more_token {
                let t = services::request(ctx, DataRequest::CommentsMore(token));
                if let RowKind::MoreReplies { loading, .. } = &mut self.rows[idx].kind {
                    *loading = Some(t);
                }
                ctx.request_redraw();
            }
            return true;
        }
        if row.author.contains(p) {
            if let RowKind::Comment { c, .. } = &row.kind {
                if c.author_channel_id.starts_with("UC") {
                    let s = ctx.strings();
                    ctx.navigate(Box::new(ChannelPage::new(
                        s,
                        c.author_channel_id.clone(),
                        c.author.clone(),
                        None,
                    )));
                    return true;
                }
            }
        }
        false
    }

    fn on_reply(
        &mut self,
        ctx: &mut PageContext<'_>,
        ticket: u64,
        result: Result<DataResult, services::DataError>,
    ) -> bool {
        // Первая страница / смена сортировки.
        if let State::Loading(t) = self.state {
            if t == ticket {
                match result {
                    Ok(DataResult::Comments(page)) => self.apply_first(ctx, *page),
                    Ok(_) => {}
                    Err(e) => {
                        platform::logging::warn(&format!("comments failed: {}", e.detail));
                        self.ring.set_active(false);
                        self.state = State::Error(e.l10n_key);
                        let s = ctx.strings();
                        self.status = StatusView::new(
                            "!",
                            s.error_heading,
                            s.error_text(e.l10n_key),
                            Some(s.retry_button),
                        );
                        self.relayout_status();
                    }
                }
                ctx.request_redraw();
                return true;
            }
        }
        // Подгрузка.
        if self.more_ticket == Some(ticket) {
            self.more_ticket = None;
            self.ring.set_active(false);
            match result {
                Ok(DataResult::Comments(page)) => self.append(*page),
                Err(e) => {
                    platform::logging::warn(&format!("comments more failed: {}", e.detail));
                    ctx.show_toast(ctx.strings().error_text(e.l10n_key).to_string());
                }
                _ => {}
            }
            ctx.request_redraw();
            return true;
        }
        // Ответы ветки или «Ещё ответы».
        let mut target: Option<(usize, bool)> = None;
        for (i, r) in self.rows.iter().enumerate() {
            match &r.kind {
                RowKind::Comment {
                    replies: RepliesState::Loading(t),
                    ..
                } if *t == ticket => target = Some((i, false)),
                RowKind::MoreReplies {
                    loading: Some(t), ..
                } if *t == ticket => target = Some((i, true)),
                _ => {}
            }
        }
        let Some((idx, is_more)) = target else {
            return false;
        };
        match result {
            Ok(DataResult::Comments(page)) => {
                if is_more {
                    self.rows.remove(idx);
                    // Ветка — ближайшая строка выше, которая не ответ.
                    let thread = (0..idx)
                        .rev()
                        .find(|&i| {
                            matches!(
                                self.rows[i].kind,
                                RowKind::Comment {
                                    is_reply: false,
                                    ..
                                }
                            )
                        })
                        .unwrap_or(0);
                    self.insert_replies(thread, *page);
                } else {
                    if let RowKind::Comment { replies, .. } = &mut self.rows[idx].kind {
                        *replies = RepliesState::Shown;
                    }
                    let n = self.insert_replies(idx, *page);
                    platform::logging::info(&format!("comments replies shown={n}"));
                }
            }
            other => {
                if let Err(e) = other {
                    ctx.show_toast(ctx.strings().error_text(e.l10n_key).to_string());
                }
                match &mut self.rows[idx].kind {
                    RowKind::Comment { replies, .. } => *replies = RepliesState::Collapsed,
                    RowKind::MoreReplies { loading, .. } => *loading = None,
                }
            }
        }
        self.layout_dirty = true;
        ctx.request_redraw();
        true
    }

    fn reply_ticket_pending(&self) -> bool {
        self.rows.iter().any(|r| {
            matches!(
                r.kind,
                RowKind::Comment {
                    replies: RepliesState::Loading(_),
                    ..
                }
            )
        })
    }

    fn selftest_step(&mut self, ctx: &mut PageContext<'_>) {
        let Some((step, since)) = self.selftest else {
            return;
        };
        let ready = matches!(self.state, State::Ready | State::Disabled);
        let elapsed = since.elapsed().as_secs_f32();
        let next = match step {
            Selftest::WaitFirst if matches!(self.state, State::Error(_)) => {
                platform::logging::info("selftest_status=FAIL stage=first");
                ctx.request_exit();
                Some(Selftest::Done)
            }
            Selftest::WaitFirst if ready && elapsed > 1.0 => {
                platform::logging::info(&format!(
                    "selftest_stage=comments_first count={:?} sorts={} rows={}",
                    self.count_text,
                    self.sorts.len(),
                    self.rows.len()
                ));
                if let Some(o) = self.sorts.iter().find(|o| !o.selected).cloned() {
                    self.select_sort(ctx, &o);
                }
                Some(Selftest::WaitSort)
            }
            Selftest::WaitSort if ready && elapsed > 1.5 => {
                platform::logging::info(&format!(
                    "selftest_stage=comments_sort rows={}",
                    self.rows.len()
                ));
                if let Some(i) = self.rows.iter().position(|r| {
                    matches!(
                        r.kind,
                        RowKind::Comment {
                            replies: RepliesState::Collapsed,
                            ..
                        }
                    )
                }) {
                    self.toggle_replies(ctx, i);
                }
                Some(Selftest::WaitReplies)
            }
            Selftest::WaitReplies if !self.reply_ticket_pending() && elapsed > 1.5 => {
                let replies = self
                    .rows
                    .iter()
                    .filter(|r| matches!(r.kind, RowKind::Comment { is_reply: true, .. }))
                    .count();
                platform::logging::info(&format!(
                    "selftest_stage=comments_replies replies={replies}"
                ));
                self.scroller.add_velocity(6000.0);
                ctx.set_animating(true);
                Some(Selftest::WaitMore(0))
            }
            Selftest::WaitMore(n) if self.more_ticket.is_none() && elapsed > 2.5 => {
                platform::logging::info(&format!(
                    "selftest_stage=comments_more n={n} rows={}",
                    self.rows.len()
                ));
                if n >= 2 || self.more_token.is_none() {
                    let replies_ok = self
                        .rows
                        .iter()
                        .any(|r| matches!(r.kind, RowKind::Comment { is_reply: true, .. }));
                    let pass = self.rows.len() > 40 && replies_ok && self.sorts.len() >= 2;
                    platform::logging::info(&format!(
                        "selftest_summary rows={} replies={} sorts={}",
                        self.rows.len(),
                        replies_ok,
                        self.sorts.len()
                    ));
                    platform::logging::info(if pass {
                        "selftest_status=PASS"
                    } else {
                        "selftest_status=FAIL"
                    });
                    ctx.request_exit();
                    Some(Selftest::Done)
                } else {
                    self.scroller.add_velocity(8000.0);
                    ctx.set_animating(true);
                    Some(Selftest::WaitMore(n + 1))
                }
            }
            _ => None,
        };
        if let Some(n) = next {
            self.selftest = Some((n, Instant::now()));
        }
    }

    fn select_sort(&mut self, ctx: &mut PageContext<'_>, opt: &SortOption) {
        for (o, b) in self.sorts.iter_mut().zip(self.sort_btns.iter_mut()) {
            o.selected = o.token == opt.token;
            *b = Button::new(
                o.title.clone(),
                if o.selected {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Standard
                },
            );
        }
        self.layout_header();
        self.start(ctx, DataRequest::CommentsMore(opt.token.clone()));
    }

    fn draw_row(&self, ctx: &mut RenderContext<'_>, row: &Row, origin: Point, width: f32) {
        let theme = *ctx.theme();
        match &row.kind {
            RowKind::MoreReplies { loading, .. } => {
                let r = row.replies_btn.offset(origin);
                let label = if loading.is_some() {
                    self.s_loading
                } else {
                    self.s_more_replies
                };
                ctx.draw_text(
                    label,
                    r,
                    TextStyle::BodyStrong,
                    theme.accent,
                    TextAlign::Leading,
                    false,
                );
            }
            RowKind::Comment {
                c,
                expanded,
                replies,
                is_reply,
            } => {
                let indent = if *is_reply { REPLY_INDENT } else { 0.0 };
                let x0 = origin.x + indent;
                let mut y = origin.y + row.y;
                let text_x = x0 + AVATAR + 14.0;
                let text_w = (width - (text_x - origin.x) - 8.0).max(120.0);
                let av_size = if *is_reply { AVATAR * 0.8 } else { AVATAR };
                if c.is_pinned {
                    ctx.draw_text(
                        self.s_pinned,
                        Rect::new(text_x, y, text_w, 16.0),
                        TextStyle::Small,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                    y += 18.0;
                }
                // Аватар.
                let av = Rect::new(x0, y, av_size, av_size);
                let mut drew = false;
                if let Some(url) = &c.author_avatar_url {
                    let px = (av_size * ctx.dpi_scale()).round().max(32.0) as u32;
                    drew = ctx.draw_image(av, &ImageKey::new(url.clone(), px, px));
                }
                if !drew {
                    ctx.fill_circle(av.center(), av_size * 0.5, theme.accent.with_alpha(0.6));
                    let initial: String =
                        c.author.trim_start_matches('@').chars().take(1).collect();
                    ctx.draw_text(
                        &initial.to_uppercase(),
                        Rect::new(av.x, av.y + av_size * 0.5 - 11.0, av.width, 22.0),
                        TextStyle::BodyStrong,
                        theme.accent_text,
                        TextAlign::Center,
                        false,
                    );
                }
                // Имя (у автора видео — в плашке) и время.
                let name_w = ctx
                    .measure_text(&c.author, text_w, TextStyle::BodyStrong, false)
                    .width
                    .min(text_w * 0.7);
                let name_rect = Rect::new(text_x, y, name_w + 2.0, 20.0);
                if c.is_creator {
                    ctx.fill_rect(
                        Rect::new(name_rect.x - 4.0, y, name_rect.width + 8.0, 20.0),
                        theme.text_secondary.with_alpha(0.35),
                    );
                }
                ctx.draw_text(
                    &c.author,
                    name_rect,
                    TextStyle::BodyStrong,
                    theme.text_primary,
                    TextAlign::Leading,
                    false,
                );
                ctx.draw_text(
                    &c.published_text,
                    Rect::new(
                        name_rect.right() + 12.0,
                        y + 2.0,
                        (text_w - name_w - 12.0).max(40.0),
                        18.0,
                    ),
                    TextStyle::Small,
                    theme.text_secondary,
                    TextAlign::Leading,
                    false,
                );
                y += 22.0;
                // Текст.
                let text_top = y;
                let text_bottom = if row.read_more != Rect::default() {
                    origin.y + row.read_more.y
                } else {
                    origin.y + row.y + row.h
                        - 22.0
                        - if row.replies_btn != Rect::default() {
                            32.0
                        } else {
                            0.0
                        }
                };
                let text_rect =
                    Rect::new(text_x, text_top, text_w, (text_bottom - text_top).max(18.0));
                ctx.push_clip(text_rect);
                ctx.draw_text(
                    &c.text,
                    Rect::new(text_x, text_top, text_w, 10_000.0),
                    TextStyle::Body,
                    theme.text_primary,
                    TextAlign::Leading,
                    true,
                );
                ctx.pop_clip();
                if row.read_more != Rect::default() {
                    ctx.draw_text(
                        if *expanded {
                            self.s_collapse
                        } else {
                            self.s_read_more
                        },
                        row.read_more.offset(origin),
                        TextStyle::BodyStrong,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                }
                // Лайки и сердечко автора.
                let footer_y = origin.y + row.y + row.h
                    - 22.0
                    - if row.replies_btn != Rect::default() {
                        32.0
                    } else {
                        0.0
                    };
                let mut fx = text_x;
                if !c.like_count_text.is_empty() {
                    let t = format!("{} {}", self.s_likes, c.like_count_text);
                    let w = ctx.measure_text(&t, 300.0, TextStyle::Small, false).width;
                    ctx.draw_text(
                        &t,
                        Rect::new(fx, footer_y + 2.0, w + 4.0, 18.0),
                        TextStyle::Small,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                    fx += w + 18.0;
                }
                if c.hearted {
                    draw_heart(
                        ctx,
                        Point::new(fx + 7.0, footer_y + 11.0),
                        6.0,
                        Color::rgba(0.94, 0.27, 0.35, 1.0),
                    );
                    ctx.draw_text(
                        self.s_hearted,
                        Rect::new(fx + 18.0, footer_y + 2.0, 220.0, 18.0),
                        TextStyle::Small,
                        theme.text_secondary,
                        TextAlign::Leading,
                        false,
                    );
                }
                // Кнопка ответов.
                if row.replies_btn != Rect::default() {
                    let label = match replies {
                        RepliesState::Loading(_) => self.s_loading.to_string(),
                        _ => format!("{} ({})", self.s_replies, c.reply_count_text),
                    };
                    let r = row.replies_btn.offset(origin);
                    ctx.draw_text(
                        &format!("▾  {label}"),
                        Rect::new(r.x, r.y + 5.0, r.width, 22.0),
                        TextStyle::BodyStrong,
                        theme.accent,
                        TextAlign::Leading,
                        false,
                    );
                }
            }
        }
    }
}

/// Сердечко из двух кругов и треугольника (глифа ♥ в Segoe UI 8.1 может не быть).
fn draw_heart(ctx: &mut RenderContext<'_>, c: Point, r: f32, col: Color) {
    let lobe = r * 0.55;
    ctx.fill_circle(Point::new(c.x - lobe * 0.9, c.y - lobe * 0.4), lobe, col);
    ctx.fill_circle(Point::new(c.x + lobe * 0.9, c.y - lobe * 0.4), lobe, col);
    // Нижний треугольник — горизонтальными линиями.
    let top = c.y - lobe * 0.2;
    let bottom = c.y + r;
    let steps = ((bottom - top) * 2.0).max(4.0) as i32;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let y = top + (bottom - top) * t;
        let half = (r * 1.0) * (1.0 - t);
        ctx.draw_line(
            Point::new(c.x - half, y),
            Point::new(c.x + half, y),
            col,
            1.0,
        );
    }
}

trait RectExt {
    fn offset(&self, o: Point) -> Rect;
}

impl RectExt for Rect {
    fn offset(&self, o: Point) -> Rect {
        Rect::new(self.x + o.x, self.y + o.y, self.width, self.height)
    }
}

impl Page for CommentsPage {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn on_enter(&mut self, ctx: &mut PageContext<'_>) {
        if !matches!(
            self.state,
            State::Ready | State::Loading(_) | State::Disabled
        ) {
            let id = self.video_id.clone();
            self.start(ctx, DataRequest::Comments(id));
        }
    }

    fn on_leave(&mut self, _ctx: &mut PageContext<'_>) {}

    fn layout(&mut self, _ctx: &mut PageContext<'_>, size: Size) {
        self.size = size;
        self.layout_header();
        self.relayout_status();
        let lr = self.list_rect();
        let c = lr.center();
        self.ring
            .set_rect(Rect::new(c.x - 28.0, lr.y + 80.0, 56.0, 56.0));
        self.layout_dirty = true;
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let lr = self.list_rect();
        // Заголовок: число комментариев и сортировка.
        if !self.count_text.is_empty() {
            ctx.draw_text(
                &self.count_text,
                Rect::new(lr.x, 16.0, (lr.width - 320.0).max(160.0), 30.0),
                TextStyle::Subheading,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );
        }
        for b in &mut self.sort_btns {
            b.render(ctx);
        }
        match self.state {
            State::Loading(_) => {
                self.ring.render(ctx);
                ctx.draw_text(
                    self.s_loading,
                    Rect::new(lr.x, self.ring.rect.bottom() + 12.0, lr.width, 24.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );
                return;
            }
            State::Error(_) | State::Disabled => {
                self.status.render(ctx);
                return;
            }
            State::Ready if self.rows.is_empty() => {
                self.status.render(ctx);
                return;
            }
            State::Ready => {}
        }
        self.measure_rows(ctx);
        let off = self.scroller.offset_x();
        let origin = Point::new(lr.x, lr.y - off);
        ctx.push_clip(lr);
        for row in &self.rows {
            let top = origin.y + row.y;
            if top + row.h < lr.y - 4.0 || top > lr.bottom() + 4.0 {
                continue;
            }
            self.draw_row(ctx, row, origin, lr.width);
        }
        if self.more_token.is_some() {
            let y = origin.y + self.content_h - 50.0;
            if y < lr.bottom() {
                ctx.draw_text(
                    self.s_load_more,
                    Rect::new(lr.x, y + 12.0, lr.width, 24.0),
                    TextStyle::Body,
                    theme.text_secondary,
                    TextAlign::Center,
                    false,
                );
            }
        }
        ctx.pop_clip();
        // Полоса прокрутки.
        let max = self.scroller.max_offset_x();
        if max > 1.0 {
            let track = Rect::new(lr.right() + 10.0, lr.y, 3.0, lr.height);
            let thumb_h = (lr.height * lr.height / self.content_h).clamp(30.0, lr.height);
            let t = (off / max).clamp(0.0, 1.0);
            ctx.fill_rect(track, theme.border.with_alpha(0.25));
            ctx.fill_rect(
                Rect::new(track.x, track.y + (lr.height - thumb_h) * t, 3.0, thumb_h),
                theme.text_secondary.with_alpha(0.7),
            );
        }
    }

    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool {
        // Сортировка.
        let mut chosen: Option<SortOption> = None;
        for (i, b) in self.sort_btns.iter_mut().enumerate() {
            let (dirty, clicked) = b.on_input(ev);
            if dirty {
                ctx.request_redraw();
            }
            if clicked && !self.sorts[i].selected {
                chosen = Some(self.sorts[i].clone());
            }
        }
        if let Some(o) = chosen {
            self.select_sort(ctx, &o);
            return true;
        }
        match self.state {
            State::Error(_) => {
                let (dirty, clicked) = self.status.on_input(ev);
                if dirty {
                    ctx.request_redraw();
                }
                if clicked {
                    let id = self.video_id.clone();
                    self.start(ctx, DataRequest::Comments(id));
                    return true;
                }
                return dirty;
            }
            State::Ready => {}
            _ => return false,
        }
        let lr = self.list_rect();
        match ev {
            InputEvent::MouseWheel { pos, delta_y, .. } if lr.contains(*pos) => {
                self.scroller.on_wheel(*delta_y);
                ctx.set_animating(true);
                true
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                ..
            } if lr.contains(*pos) => {
                self.press = Some((*pos, Instant::now()));
                self.dragging = false;
                self.scroller.on_drag_start(pos.y, Instant::now());
                true
            }
            InputEvent::PointerMove { pos, .. } => {
                if let Some((start, _)) = self.press {
                    if (pos.y - start.y).abs() > 8.0 || self.dragging {
                        self.dragging = true;
                        self.scroller.on_drag_move(pos.y, Instant::now());
                        ctx.request_redraw();
                        ctx.set_animating(true);
                    }
                    return true;
                }
                false
            }
            InputEvent::PointerUp { pos, .. } => {
                let Some(_) = self.press.take() else {
                    return false;
                };
                if self.dragging {
                    self.scroller.on_drag_end(Instant::now());
                    self.dragging = false;
                    ctx.set_animating(true);
                    true
                } else {
                    self.scroller.on_drag_cancel();
                    self.click(ctx, *pos)
                }
            }
            InputEvent::PointerCancel { .. } => {
                self.press = None;
                self.dragging = false;
                self.scroller.on_drag_cancel();
                false
            }
            InputEvent::KeyDown { key, .. } => {
                let v = match key {
                    Key::Down => 900.0,
                    Key::Up => -900.0,
                    Key::PageDown | Key::Space => 2400.0,
                    Key::PageUp => -2400.0,
                    _ => return false,
                };
                self.scroller.add_velocity(v);
                ctx.set_animating(true);
                true
            }
            _ => false,
        }
    }

    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage) {
        if let AppMessage::ImageReady(_) = msg {
            ctx.request_redraw();
            return;
        }
        let Some(reply) = msg.downcast_ref::<services::DataReply>() else {
            return;
        };
        let ticket = reply.ticket;
        let result = reply.result.clone();
        self.on_reply(ctx, ticket, result);
    }

    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        let mut anim = false;
        let reduced = ctx.theme().reduced_motion;
        if self.ring.tick(dt_sec, reduced) {
            anim = true;
            ctx.request_redraw();
        }
        if self.scroller.step(dt_sec) {
            anim = true;
            ctx.request_redraw();
        }
        self.maybe_load_more(ctx);
        if self.selftest.is_some() {
            self.selftest_step(ctx);
            anim = true;
        }
        anim
    }
}
