//! Экран ошибки или пустого состояния с понятным текстом и одной главной кнопкой (docs/DESIGN.md).

use crate::graphics::RenderContext;
use crate::input::InputEvent;
use crate::types::{Rect, Size, TextAlign, TextStyle};
use crate::widgets::button::{Button, ButtonStyle};

/// Виджет ошибки / пустого состояния с заголовком, пояснением и одной акцентной кнопкой.
#[derive(Debug, Clone)]
pub struct StatusView {
    pub icon_glyph: String,
    pub title: String,
    pub message: String,
    pub action_button: Option<Button>,
    bounds: Rect,
}

impl StatusView {
    pub fn new(
        icon_glyph: impl Into<String>,
        title: impl Into<String>,
        message: impl Into<String>,
        button_label: Option<&str>,
    ) -> Self {
        let action_button = button_label.map(|lbl| Button::new(lbl, ButtonStyle::Accent));
        Self {
            icon_glyph: icon_glyph.into(),
            title: title.into(),
            message: message.into(),
            action_button,
            bounds: Rect::default(),
        }
    }

    pub fn set_bounds(&mut self, bounds: Rect) {
        self.bounds = bounds;
        if let Some(btn) = &mut self.action_button {
            let btn_w = 240.0f32.min((bounds.width - 40.0).max(120.0));
            let btn_h = 44.0;
            let cx = bounds.x + (bounds.width - btn_w) * 0.5;
            let cy = bounds.y + (bounds.height * 0.5) + 56.0;
            btn.set_rect(Rect::new(cx, cy, btn_w, btn_h));
        }
    }

    pub fn layout_in_size(&mut self, size: Size) {
        self.set_bounds(Rect::new(0.0, 0.0, size.width, size.height));
    }

    /// Обрабатывает ввод. Возвращает `(redraw_needed, action_clicked)`.
    pub fn on_input(&mut self, ev: &InputEvent) -> (bool, bool) {
        if let Some(btn) = &mut self.action_button {
            btn.on_input(ev)
        } else {
            (false, false)
        }
    }

    pub fn render(&self, ctx: &mut RenderContext<'_>) {
        if self.bounds.is_empty() {
            return;
        }
        let theme = *ctx.theme();
        let center_y = self.bounds.y + self.bounds.height * 0.5;
        let max_text_w = (self.bounds.width - 80.0).clamp(240.0, 620.0);
        let text_x = self.bounds.x + (self.bounds.width - max_text_w) * 0.5;

        // Иконка в круге Metro.
        let icon_center = crate::types::Point::new(
            self.bounds.x + self.bounds.width * 0.5,
            center_y - 96.0,
        );
        ctx.stroke_circle(icon_center, 30.0, theme.border_strong, 2.0);
        ctx.draw_text(
            &self.icon_glyph,
            Rect::new(icon_center.x - 28.0, icon_center.y - 16.0, 56.0, 32.0),
            TextStyle::SectionTitle,
            theme.accent,
            TextAlign::Center,
            false,
        );

        ctx.draw_text(
            &self.title,
            Rect::new(text_x, center_y - 52.0, max_text_w, 42.0),
            TextStyle::SectionTitle,
            theme.text_primary,
            TextAlign::Center,
            false,
        );

        ctx.draw_text(
            &self.message,
            Rect::new(text_x, center_y - 6.0, max_text_w, 54.0),
            TextStyle::Body,
            theme.text_secondary,
            TextAlign::Center,
            true,
        );

        if let Some(btn) = &self.action_button {
            btn.render(ctx);
        }
    }
}
