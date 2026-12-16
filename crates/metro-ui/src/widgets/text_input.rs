//! Однострочное поле ввода в стиле Windows 8.1 Modern UI:
//! клавиатура, выделение, буфер обмена (`Ctrl+A/C/X/V`), IME-композиция,
//! кнопка очистки и автоматический вызов сенсорной клавиатуры на Windows 8.1 в режиме планшета.

use crate::graphics::RenderContext;
use crate::input::{
    read_clipboard_text, write_clipboard_text, InputEvent, Key, Modifiers, PointerButton,
};
use crate::page::PageContext;
use crate::types::{Point, Rect, TextAlign, TextStyle};

const MAX_INPUT_CHARS: usize = 512;
const CARET_BLINK_PERIOD_SEC: f32 = 1.06;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputAction {
    None,
    Changed,
    Submitted,
}

/// Однострочное текстовое поле с поддержкой кириллицы/Unicode, IME, вставки и сенсорной клавиатуры.
#[derive(Debug, Clone)]
pub struct TextInput {
    pub rect: Rect,
    pub placeholder: String,
    text: String,
    /// Позиция каретки (в байтах UTF-8, всегда на границе `char`).
    cursor: usize,
    /// Якорь выделения (в байтах UTF-8); если равен `cursor` — выделения нет.
    selection_anchor: usize,
    /// Промежуточная строка IME до подтверждения.
    ime_preedit: String,
    focused: bool,
    hovered: bool,
    caret_timer: f32,
}

impl TextInput {
    pub fn new(placeholder: impl Into<String>) -> Self {
        Self {
            rect: Rect::default(),
            placeholder: placeholder.into(),
            text: String::new(),
            cursor: 0,
            selection_anchor: 0,
            ime_preedit: String::new(),
            focused: false,
            hovered: false,
            caret_timer: 0.0,
        }
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<String>) {
        self.placeholder = placeholder.into();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        let mut s = text.into();
        if s.chars().count() > MAX_INPUT_CHARS {
            s = s.chars().take(MAX_INPUT_CHARS).collect();
        }
        self.text = s;
        self.cursor = self.text.len();
        self.selection_anchor = self.cursor;
        self.ime_preedit.clear();
        self.caret_timer = 0.0;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = 0;
        self.ime_preedit.clear();
        self.caret_timer = 0.0;
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn set_focused(&mut self, focused: bool, ctx: &mut PageContext<'_>) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        self.caret_timer = 0.0;
        if focused {
            ctx.set_ime_anchor(self.rect.x + 12.0, self.rect.bottom());
            ctx.show_touch_keyboard();
        } else {
            self.ime_preedit.clear();
        }
        ctx.request_redraw();
    }

    fn clear_button_rect(&self) -> Rect {
        let size = self.rect.height.min(40.0);
        Rect::new(
            self.rect.right() - size,
            self.rect.y + (self.rect.height - size) * 0.5,
            size,
            size,
        )
    }

    fn selection_range(&self) -> (usize, usize) {
        if self.cursor <= self.selection_anchor {
            (self.cursor, self.selection_anchor)
        } else {
            (self.selection_anchor, self.cursor)
        }
    }

    fn delete_selection(&mut self) -> bool {
        let (a, b) = self.selection_range();
        if a == b {
            return false;
        }
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.selection_anchor = a;
        true
    }

    fn insert_str(&mut self, incoming: &str) -> bool {
        let filtered: String = incoming
            .chars()
            .filter(|&c| !c.is_control() || c == ' ')
            .collect();
        if filtered.is_empty() {
            return false;
        }
        self.delete_selection();
        let existing_chars = self.text.chars().count();
        let room = MAX_INPUT_CHARS.saturating_sub(existing_chars);
        if room == 0 {
            return false;
        }
        let to_insert: String = filtered.chars().take(room).collect();
        self.text.insert_str(self.cursor, &to_insert);
        self.cursor += to_insert.len();
        self.selection_anchor = self.cursor;
        self.caret_timer = 0.0;
        true
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        self.text[..idx]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        if idx >= self.text.len() {
            return self.text.len();
        }
        self.text[idx..]
            .chars()
            .next()
            .map(|c| idx + c.len_utf8())
            .unwrap_or(self.text.len())
    }

    fn move_cursor(&mut self, new_pos: usize, keep_selection: bool) {
        self.cursor = new_pos.min(self.text.len());
        if !keep_selection {
            self.selection_anchor = self.cursor;
        }
        self.caret_timer = 0.0;
    }

    /// Шаг анимации мигания каретки.
    pub fn tick(&mut self, dt_sec: f32) -> bool {
        if !self.focused {
            return false;
        }
        let prev_vis = self.caret_visible();
        self.caret_timer = (self.caret_timer + dt_sec.clamp(0.0, 0.05)) % CARET_BLINK_PERIOD_SEC;
        let now_vis = self.caret_visible();
        prev_vis != now_vis
    }

    fn caret_visible(&self) -> bool {
        self.focused && self.caret_timer < CARET_BLINK_PERIOD_SEC * 0.55
    }

    /// Обрабатывает событие ввода. Возвращает `(handled, action)`.
    pub fn on_input(
        &mut self,
        ctx: &mut PageContext<'_>,
        ev: &InputEvent,
    ) -> (bool, TextInputAction) {
        match ev {
            InputEvent::PointerMove { pos, .. } => {
                let inside = self.rect.contains(*pos);
                if inside != self.hovered {
                    self.hovered = inside;
                    ctx.request_redraw();
                }
                (false, TextInputAction::None)
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                ..
            } => {
                if self.rect.contains(*pos) {
                    if !self.text.is_empty() && self.clear_button_rect().contains(*pos) {
                        self.clear();
                        self.set_focused(true, ctx);
                        ctx.request_redraw();
                        return (true, TextInputAction::Changed);
                    }
                    self.set_focused(true, ctx);
                    // Ставим каретку в конец (приблизительно по X или в конец строки).
                    self.move_cursor(self.text.len(), false);
                    ctx.request_redraw();
                    return (true, TextInputAction::None);
                } else if self.focused {
                    self.set_focused(false, ctx);
                }
                (false, TextInputAction::None)
            }
            InputEvent::ImeComposition { text, .. } if self.focused => {
                self.ime_preedit = text.clone();
                self.caret_timer = 0.0;
                ctx.request_redraw();
                (true, TextInputAction::None)
            }
            InputEvent::ImeEnd if self.focused => {
                if !self.ime_preedit.is_empty() {
                    self.ime_preedit.clear();
                    ctx.request_redraw();
                }
                (true, TextInputAction::None)
            }
            InputEvent::TextInput(s) if self.focused => {
                self.ime_preedit.clear();
                if self.insert_str(s) {
                    ctx.request_redraw();
                    return (true, TextInputAction::Changed);
                }
                (true, TextInputAction::None)
            }
            InputEvent::KeyDown { key, modifiers, .. } if self.focused => {
                self.handle_key(ctx, *key, *modifiers)
            }
            _ => (false, TextInputAction::None),
        }
    }

    fn handle_key(
        &mut self,
        ctx: &mut PageContext<'_>,
        key: Key,
        mods: Modifiers,
    ) -> (bool, TextInputAction) {
        if mods.ctrl && !mods.alt {
            match key {
                Key::AlphaNum('A') => {
                    self.selection_anchor = 0;
                    self.cursor = self.text.len();
                    ctx.request_redraw();
                    return (true, TextInputAction::None);
                }
                Key::AlphaNum('C') => {
                    let (a, b) = self.selection_range();
                    let slice = if a == b { &self.text } else { &self.text[a..b] };
                    if !slice.is_empty() {
                        let _ = write_clipboard_text(slice);
                    }
                    return (true, TextInputAction::None);
                }
                Key::AlphaNum('X') => {
                    let (a, b) = self.selection_range();
                    if a != b {
                        let _ = write_clipboard_text(&self.text[a..b]);
                        self.delete_selection();
                        ctx.request_redraw();
                        return (true, TextInputAction::Changed);
                    }
                    return (true, TextInputAction::None);
                }
                Key::AlphaNum('V') => {
                    if let Some(pasted) = read_clipboard_text() {
                        if self.insert_str(&pasted) {
                            ctx.request_redraw();
                            return (true, TextInputAction::Changed);
                        }
                    }
                    return (true, TextInputAction::None);
                }
                _ => {}
            }
        }

        match key {
            Key::Enter => {
                self.ime_preedit.clear();
                (true, TextInputAction::Submitted)
            }
            Key::Escape => {
                self.set_focused(false, ctx);
                (true, TextInputAction::None)
            }
            Key::Backspace => {
                if !self.delete_selection() && self.cursor > 0 {
                    let prev = self.prev_char_boundary(self.cursor);
                    self.text.replace_range(prev..self.cursor, "");
                    self.cursor = prev;
                    self.selection_anchor = prev;
                }
                self.caret_timer = 0.0;
                ctx.request_redraw();
                (true, TextInputAction::Changed)
            }
            Key::Delete => {
                if !self.delete_selection() && self.cursor < self.text.len() {
                    let next = self.next_char_boundary(self.cursor);
                    self.text.replace_range(self.cursor..next, "");
                }
                self.caret_timer = 0.0;
                ctx.request_redraw();
                (true, TextInputAction::Changed)
            }
            Key::Left => {
                let target = self.prev_char_boundary(self.cursor);
                self.move_cursor(target, mods.shift);
                ctx.request_redraw();
                (true, TextInputAction::None)
            }
            Key::Right => {
                let target = self.next_char_boundary(self.cursor);
                self.move_cursor(target, mods.shift);
                ctx.request_redraw();
                (true, TextInputAction::None)
            }
            Key::Home => {
                self.move_cursor(0, mods.shift);
                ctx.request_redraw();
                (true, TextInputAction::None)
            }
            Key::End => {
                self.move_cursor(self.text.len(), mods.shift);
                ctx.request_redraw();
                (true, TextInputAction::None)
            }
            _ => (false, TextInputAction::None),
        }
    }

    pub fn render(&self, ctx: &mut RenderContext<'_>) {
        if self.rect.is_empty() {
            return;
        }
        let theme = *ctx.theme();
        let border = if self.focused {
            theme.accent
        } else if self.hovered {
            theme.border_strong
        } else {
            theme.border
        };

        ctx.fill_rect(self.rect, theme.input_bg);
        ctx.stroke_rect(self.rect, border, 2.0);

        let right_pad = if !self.text.is_empty() { 42.0 } else { 12.0 };
        let inner = Rect::new(
            self.rect.x + 12.0,
            self.rect.y + 4.0,
            (self.rect.width - 12.0 - right_pad).max(1.0),
            (self.rect.height - 8.0).max(1.0),
        );
        let text_y = self.rect.y + (self.rect.height - 20.0) * 0.5;
        let text_rect = Rect::new(inner.x, text_y, inner.width, 22.0);

        ctx.push_clip(inner);

        let display_text = if self.ime_preedit.is_empty() {
            self.text.clone()
        } else {
            let mut s = String::with_capacity(self.text.len() + self.ime_preedit.len());
            s.push_str(&self.text[..self.cursor]);
            s.push_str(&self.ime_preedit);
            s.push_str(&self.text[self.cursor..]);
            s
        };

        if display_text.is_empty() {
            ctx.draw_text(
                &self.placeholder,
                text_rect,
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Leading,
                false,
            );
        } else {
            // Горизонтальный сдвиг, если текст шире поля.
            let prefix_len = self.cursor + self.ime_preedit.len();
            let caret_offset = ctx
                .measure_text(&display_text[..prefix_len], 4096.0, TextStyle::Body, false)
                .width;
            let scroll_x = (caret_offset - inner.width + 12.0).max(0.0);

            // Подсветка выделения.
            let (sel_a, sel_b) = self.selection_range();
            if self.focused && sel_a != sel_b && self.ime_preedit.is_empty() {
                let x1 = ctx
                    .measure_text(&self.text[..sel_a], 4096.0, TextStyle::Body, false)
                    .width
                    - scroll_x;
                let x2 = ctx
                    .measure_text(&self.text[..sel_b], 4096.0, TextStyle::Body, false)
                    .width
                    - scroll_x;
                ctx.fill_rect(
                    Rect::new(
                        inner.x + x1.max(0.0),
                        text_y - 1.0,
                        (x2 - x1).max(2.0),
                        22.0,
                    ),
                    theme.accent.with_alpha(0.45),
                );
            }

            ctx.draw_text(
                &display_text,
                Rect::new(
                    inner.x - scroll_x,
                    text_y,
                    inner.width + scroll_x + 40.0,
                    22.0,
                ),
                TextStyle::Body,
                theme.text_primary,
                TextAlign::Leading,
                false,
            );

            // Подчёркивание активной IME-композиции.
            if !self.ime_preedit.is_empty() {
                let pre_start = ctx
                    .measure_text(&self.text[..self.cursor], 4096.0, TextStyle::Body, false)
                    .width
                    - scroll_x;
                let pre_end = caret_offset - scroll_x;
                ctx.draw_line(
                    Point::new(inner.x + pre_start, text_y + 20.0),
                    Point::new(inner.x + pre_end, text_y + 20.0),
                    theme.accent,
                    1.5,
                );
            }

            if self.caret_visible() {
                let cx = inner.x + caret_offset - scroll_x;
                ctx.draw_line(
                    Point::new(cx, text_y),
                    Point::new(cx, text_y + 20.0),
                    theme.text_primary,
                    1.5,
                );
            }
        }

        if display_text.is_empty() && self.caret_visible() {
            ctx.draw_line(
                Point::new(inner.x + 1.0, text_y),
                Point::new(inner.x + 1.0, text_y + 20.0),
                theme.text_primary,
                1.5,
            );
        }

        ctx.pop_clip();

        // Кнопка очистки «✕», когда текст не пуст.
        if !self.text.is_empty() {
            let clr = self.clear_button_rect();
            ctx.draw_text(
                "✕",
                Rect::new(clr.x, clr.y + (clr.height - 20.0) * 0.5, clr.width, 20.0),
                TextStyle::Body,
                theme.text_secondary,
                TextAlign::Center,
                false,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_unicode_text_and_selection_cleanly() {
        let mut inp = TextInput::new("Поиск");
        assert!(inp.insert_str("Привет"));
        assert_eq!(inp.text(), "Привет");
        inp.move_cursor(inp.prev_char_boundary(inp.cursor), false);
        assert!(inp.insert_str("!"));
        assert_eq!(inp.text(), "Приве!т");

        inp.selection_anchor = 0;
        inp.cursor = inp.text().len();
        assert!(inp.delete_selection());
        assert_eq!(inp.text(), "");
    }
}
