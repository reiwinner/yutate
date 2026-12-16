//! Поле поиска с кнопкой «Найти» и выпадающими подсказками (`Debouncer(300)` + `DataRequest::Suggest`).
//! Переиспользуется на `HomePage` и `SearchPage`.

use std::time::Instant;

use metro_ui::widgets::{Button, ButtonStyle, TextInput, TextInputAction};
use metro_ui::{
    AppMessage, InputEvent, Key, PageContext, Point, PointerButton, Rect, RenderContext, TextAlign,
    TextStyle,
};
use yt_core::feed::Debouncer;

use crate::services::{self, DataRequest, DataResult};

const SUGGEST_DEBOUNCE_MS: u64 = 300;
const SUGGEST_POLL_INTERVAL_MS: u32 = 80;
const SUGGEST_TIMER_ID: u32 = 101;
const MAX_SUGGESTIONS: usize = 8;
const SUGGEST_ROW_H: f32 = 40.0;

/// Действие, которое `SearchBar` возвращает родительской странице.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchBarAction {
    None,
    /// Пользователь подтвердил запрос (Enter, кнопка «Найти» или клик по подсказке).
    Submit(String),
}

/// Компонент строки поиска с живыми подсказками YouTube.
pub struct SearchBar {
    input: TextInput,
    button: Button,
    debouncer: Debouncer,
    started_at: Instant,
    timer_running: bool,
    pending_ticket: Option<u64>,
    suggestions: Vec<String>,
    dropdown_open: bool,
    selected_idx: Option<usize>,
    hovered_idx: Option<usize>,
    dropdown_rect: Rect,
}

impl SearchBar {
    pub fn new(placeholder: &str, button_label: &str) -> Self {
        Self {
            input: TextInput::new(placeholder),
            button: Button::new(button_label, ButtonStyle::Accent),
            debouncer: Debouncer::new(SUGGEST_DEBOUNCE_MS),
            started_at: Instant::now(),
            timer_running: false,
            pending_ticket: None,
            suggestions: Vec::new(),
            dropdown_open: false,
            selected_idx: None,
            hovered_idx: None,
            dropdown_rect: Rect::default(),
        }
    }

    pub fn set_labels(&mut self, placeholder: &str, button_label: &str) {
        self.input.set_placeholder(placeholder);
        self.button.set_label(button_label);
    }

    pub fn set_text(&mut self, text: &str) {
        self.input.set_text(text);
        self.debouncer.cancel();
        self.pending_ticket = None;
        self.suggestions.clear();
        self.dropdown_open = false;
        self.selected_idx = None;
        self.hovered_idx = None;
    }

    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    pub fn is_dropdown_open(&self) -> bool {
        self.dropdown_open && !self.suggestions.is_empty()
    }

    pub fn focus(&mut self, ctx: &mut PageContext<'_>) {
        self.input.set_focused(true, ctx);
        if !self.suggestions.is_empty() {
            self.dropdown_open = true;
            self.recalc_dropdown_rect();
        }
        ctx.request_redraw();
    }

    pub fn layout(&mut self, x: f32, y: f32, total_width: f32, height: f32) {
        let gap = 12.0;
        let btn_w = 124.0;
        let input_w = (total_width - btn_w - gap).max(180.0);
        self.input.set_rect(Rect::new(x, y, input_w, height));
        self.button
            .set_rect(Rect::new(x + input_w + gap, y, btn_w, height));
        self.recalc_dropdown_rect();
    }

    fn recalc_dropdown_rect(&mut self) {
        let count = self.suggestions.len().min(MAX_SUGGESTIONS);
        if count == 0 {
            self.dropdown_rect = Rect::default();
        } else {
            self.dropdown_rect = Rect::new(
                self.input.rect.x,
                self.input.rect.bottom() + 2.0,
                self.input.rect.width,
                count as f32 * SUGGEST_ROW_H,
            );
        }
    }

    fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    fn close_dropdown(&mut self, ctx: &mut PageContext<'_>) {
        if self.dropdown_open {
            self.dropdown_open = false;
            self.selected_idx = None;
            self.hovered_idx = None;
            ctx.request_redraw();
        }
    }

    fn stop_timer(&mut self, ctx: &mut PageContext<'_>) {
        if self.timer_running {
            self.timer_running = false;
            ctx.cancel_timer(SUGGEST_TIMER_ID);
        }
    }

    fn submit_query(&mut self, ctx: &mut PageContext<'_>, raw: String) -> SearchBarAction {
        let q = raw.trim().to_string();
        if q.is_empty() {
            return SearchBarAction::None;
        }
        self.debouncer.cancel();
        self.stop_timer(ctx);
        self.pending_ticket = None;
        self.dropdown_open = false;
        self.selected_idx = None;
        self.hovered_idx = None;
        self.input.set_text(&q);
        self.input.set_focused(false, ctx);
        ctx.request_redraw();
        SearchBarAction::Submit(q)
    }

    fn hit_suggestion(&self, pos: Point) -> Option<usize> {
        if !self.is_dropdown_open() || !self.dropdown_rect.contains(pos) {
            return None;
        }
        let idx = ((pos.y - self.dropdown_rect.y) / SUGGEST_ROW_H).floor() as usize;
        if idx < self.suggestions.len() {
            Some(idx)
        } else {
            None
        }
    }

    pub fn on_leave(&mut self, ctx: &mut PageContext<'_>) {
        self.stop_timer(ctx);
        self.dropdown_open = false;
        self.selected_idx = None;
        self.hovered_idx = None;
    }

    pub fn tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool {
        if self.input.tick(dt_sec) {
            ctx.request_redraw();
            return true;
        }
        false
    }

    /// Обрабатывает ввод. Возвращает `(handled, action)`.
    pub fn on_input(
        &mut self,
        ctx: &mut PageContext<'_>,
        ev: &InputEvent,
    ) -> (bool, SearchBarAction) {
        // 1. Выпадающий список подсказок перехватывает ввод поверх нижележащей сетки.
        if self.is_dropdown_open() {
            match ev {
                InputEvent::PointerMove { pos, .. } => {
                    let hit = self.hit_suggestion(*pos);
                    if hit != self.hovered_idx {
                        self.hovered_idx = hit;
                        ctx.request_redraw();
                    }
                    if self.dropdown_rect.contains(*pos) {
                        return (true, SearchBarAction::None);
                    }
                }
                InputEvent::PointerDown {
                    pos,
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(idx) = self.hit_suggestion(*pos) {
                        let chosen = self.suggestions[idx].clone();
                        return (true, self.submit_query(ctx, chosen));
                    }
                }
                InputEvent::KeyDown { key, .. } if self.input.is_focused() => match key {
                    Key::Down => {
                        let len = self.suggestions.len();
                        let next = match self.selected_idx {
                            None => 0,
                            Some(i) => (i + 1) % len,
                        };
                        self.selected_idx = Some(next);
                        ctx.request_redraw();
                        return (true, SearchBarAction::None);
                    }
                    Key::Up => {
                        let len = self.suggestions.len();
                        let prev = match self.selected_idx {
                            None => len.saturating_sub(1),
                            Some(0) => len.saturating_sub(1),
                            Some(i) => i - 1,
                        };
                        self.selected_idx = Some(prev);
                        ctx.request_redraw();
                        return (true, SearchBarAction::None);
                    }
                    Key::Enter => {
                        let chosen = self
                            .selected_idx
                            .and_then(|i| self.suggestions.get(i).cloned())
                            .unwrap_or_else(|| self.input.text().to_string());
                        return (true, self.submit_query(ctx, chosen));
                    }
                    Key::Escape => {
                        self.close_dropdown(ctx);
                        return (true, SearchBarAction::None);
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // 2. Поле ввода.
        let was_focused = self.input.is_focused();
        let (inp_handled, action) = self.input.on_input(ctx, ev);
        if was_focused && !self.input.is_focused() {
            self.close_dropdown(ctx);
        }
        match action {
            TextInputAction::Submitted => {
                let q = self.input.text().to_string();
                return (true, self.submit_query(ctx, q));
            }
            TextInputAction::Changed => {
                let text = self.input.text().to_string();
                self.selected_idx = None;
                if text.trim().is_empty() {
                    self.debouncer.cancel();
                    self.stop_timer(ctx);
                    self.pending_ticket = None;
                    self.suggestions.clear();
                    self.dropdown_open = false;
                } else {
                    self.debouncer.input(&text, self.now_ms());
                    if self.debouncer.is_waiting() && !self.timer_running {
                        self.timer_running = true;
                        ctx.schedule_timer(SUGGEST_TIMER_ID, SUGGEST_POLL_INTERVAL_MS);
                    }
                }
                ctx.request_redraw();
            }
            TextInputAction::None => {}
        }
        if inp_handled {
            return (true, SearchBarAction::None);
        }

        // 3. Горячие клавиши поиска: Ctrl+F или '/' (docs/DESIGN.md).
        if let InputEvent::KeyDown { key, modifiers, .. } = ev {
            if (*key == Key::AlphaNum('F') && modifiers.ctrl)
                || (*key == Key::Slash && !modifiers.ctrl && !modifiers.alt)
            {
                self.focus(ctx);
                return (true, SearchBarAction::None);
            }
        }

        // 4. Кнопка «Найти».
        let (dirty, clicked) = self.button.on_input(ev);
        if dirty {
            ctx.request_redraw();
        }
        if clicked {
            let q = self.input.text().to_string();
            return (true, self.submit_query(ctx, q));
        }

        (false, SearchBarAction::None)
    }

    /// Обрабатывает таймер дебаунса и ответы `DataRequest::Suggest`.
    /// Возвращает `true`, если сообщение обработано.
    pub fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: &AppMessage) -> bool {
        if let AppMessage::Timer(SUGGEST_TIMER_ID) = msg {
            if let Some(q) = self.debouncer.poll(self.now_ms()) {
                let ticket = services::request(ctx, DataRequest::Suggest(q));
                self.pending_ticket = Some(ticket);
            }
            if !self.debouncer.is_waiting() {
                self.stop_timer(ctx);
            }
            return true;
        }

        if let Some(ticket) = self.pending_ticket {
            if let Some(reply) = services::take_reply(msg, ticket) {
                self.pending_ticket = None;
                match reply {
                    Ok(DataResult::Suggestions(mut list)) => {
                        list.truncate(MAX_SUGGESTIONS);
                        self.suggestions = list;
                        self.selected_idx = None;
                        self.hovered_idx = None;
                        self.dropdown_open =
                            self.input.is_focused() && !self.suggestions.is_empty();
                        self.recalc_dropdown_rect();
                        ctx.request_redraw();
                    }
                    Err(e) => {
                        // Ошибка подсказок не мешает поиску — только в лог.
                        platform::logging::warn(&format!("suggest failed: {}", e.detail));
                    }
                    _ => {}
                }
                return true;
            }
        }
        false
    }

    /// Рисует саму строку поиска (поле + кнопка). Выпадающий список рисуется отдельно в `render_dropdown`
    /// поверх остального содержимого страницы.
    pub fn render_bar(&self, ctx: &mut RenderContext<'_>) {
        self.input.render(ctx);
        self.button.render(ctx);
    }

    /// Рисует выпадающий список подсказок поверх содержимого страницы (`ui_overlay_visual`).
    pub fn render_dropdown(&self, ctx: &mut RenderContext<'_>) {
        if !self.is_dropdown_open() || self.dropdown_rect.is_empty() {
            return;
        }
        let theme = *ctx.theme();
        ctx.fill_rect(self.dropdown_rect, theme.surface);
        ctx.stroke_rect(self.dropdown_rect, theme.border_strong, 1.5);

        for (i, text) in self.suggestions.iter().take(MAX_SUGGESTIONS).enumerate() {
            let row = Rect::new(
                self.dropdown_rect.x + 1.0,
                self.dropdown_rect.y + i as f32 * SUGGEST_ROW_H,
                (self.dropdown_rect.width - 2.0).max(1.0),
                SUGGEST_ROW_H,
            );
            let is_sel = self.selected_idx == Some(i);
            let is_hov = self.hovered_idx == Some(i);
            if is_sel {
                ctx.fill_rect(row, theme.accent);
            } else if is_hov {
                ctx.fill_rect(row, theme.card_hover);
            }
            let fg = if is_sel {
                theme.accent_text
            } else {
                theme.text_primary
            };
            ctx.draw_text(
                text,
                Rect::new(
                    row.x + 14.0,
                    row.y + 10.0,
                    (row.width - 28.0).max(20.0),
                    22.0,
                ),
                TextStyle::Body,
                fg,
                TextAlign::Leading,
                false,
            );
        }
    }
}

/// Если в строку поиска вставили прямую ссылку на видео YouTube (`youtube.com/watch?v=...`,
/// `youtu.be/...`, `youtube.com/shorts/...`, `youtube.com/live/...`), возвращает 11-символьный ID.
pub(crate) fn extract_youtube_video_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let (host, rest) = without_scheme.split_once('/')?;
    let host_lc = host.to_ascii_lowercase();
    let id_raw = if host_lc == "youtu.be" || host_lc == "www.youtu.be" {
        rest.split(['?', '#', '/']).next()?
    } else if matches!(
        host_lc.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
    ) {
        if let Some(after_watch) = rest.strip_prefix("watch?") {
            let query = after_watch.split('#').next().unwrap_or(after_watch);
            query
                .split('&')
                .find_map(|kv| kv.strip_prefix("v="))?
                .split(['&', '#', '/'])
                .next()?
        } else {
            let after_shorts = rest
                .strip_prefix("shorts/")
                .or_else(|| rest.strip_prefix("live/"))
                .or_else(|| rest.strip_prefix("embed/"))?;
            after_shorts.split(['?', '#', '/']).next()?
        }
    } else {
        return None;
    };

    if is_valid_youtube_id(id_raw) {
        Some(id_raw.to_string())
    } else {
        None
    }
}

fn is_valid_youtube_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_video_id_from_youtube_urls_only() {
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/watch?v=sJL6WA-aGkQ"),
            Some("sJL6WA-aGkQ".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://m.youtube.com/watch?list=PL1&v=dQw4w9WgXcQ&t=42s"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://youtu.be/YE7VzlLtp-4?si=abc"),
            Some("YE7VzlLtp-4".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("youtube.com/shorts/_0X47Y4kVTE"),
            Some("_0X47Y4kVTE".to_string())
        );
        assert_eq!(extract_youtube_video_id("космос"), None);
        assert_eq!(extract_youtube_video_id("YE7VzlLtp-4"), None);
        assert_eq!(
            extract_youtube_video_id("https://example.com/watch?v=dQw4w9WgXcQ"),
            None
        );
    }

    #[test]
    fn suggestion_hit_testing_matches_rows() {
        let mut bar = SearchBar::new("Поиск", "Найти");
        bar.layout(120.0, 10.0, 600.0, 44.0);
        bar.suggestions = vec![
            "космос".into(),
            "космос для сна".into(),
            "космос просто".into(),
        ];
        bar.dropdown_open = true;
        bar.recalc_dropdown_rect();

        assert_eq!(bar.hit_suggestion(Point::new(150.0, 56.0 + 10.0)), Some(0));
        assert_eq!(
            bar.hit_suggestion(Point::new(150.0, 56.0 + SUGGEST_ROW_H + 10.0)),
            Some(1)
        );
        assert_eq!(
            bar.hit_suggestion(Point::new(150.0, 56.0 + SUGGEST_ROW_H * 2.0 + 10.0)),
            Some(2)
        );
        assert_eq!(bar.hit_suggestion(Point::new(50.0, 70.0)), None);
    }
}
