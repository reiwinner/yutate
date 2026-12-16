//! Плоская кнопка в стиле Windows 8.1 Modern UI (минимальная зона касания ≥ 40×40 DIP, docs/DESIGN.md).

use crate::graphics::RenderContext;
use crate::input::{InputEvent, Key, PointerButton};
use crate::types::{Color, Rect, TextAlign, TextStyle};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonStyle {
    /// Обычная плоская кнопка с рамкой.
    #[default]
    Standard,
    /// Главная кнопка с акцентной заливкой.
    Accent,
    /// Лёгкая кнопка без рамки (для панели команд и шапки).
    Subtle,
    /// Круглая кнопка-иконка Windows 8.1 (например, «←» Назад).
    IconCircle,
}

/// Интерактивная кнопка с состояниями hover / pressed / focused / disabled.
#[derive(Debug, Clone)]
pub struct Button {
    pub label: String,
    pub rect: Rect,
    pub style: ButtonStyle,
    pub enabled: bool,
    pub focused: bool,
    hovered: bool,
    pressed: bool,
    active_pointer_id: Option<u32>,
}

impl Button {
    pub fn new(label: impl Into<String>, style: ButtonStyle) -> Self {
        Self {
            label: label.into(),
            rect: Rect::default(),
            style,
            enabled: true,
            focused: false,
            hovered: false,
            pressed: false,
            active_pointer_id: None,
        }
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
    }

    pub fn set_label(&mut self, label: impl Into<String>) {
        self.label = label.into();
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Обрабатывает событие ввода. Возвращает `(changed_visual, clicked)`.
    pub fn on_input(&mut self, ev: &InputEvent) -> (bool, bool) {
        if !self.enabled {
            let was = self.hovered || self.pressed;
            self.hovered = false;
            self.pressed = false;
            self.active_pointer_id = None;
            return (was, false);
        }

        match ev {
            InputEvent::PointerMove { pos, .. } => {
                let inside = self.rect.contains(*pos);
                let prev = self.hovered;
                self.hovered = inside;
                (prev != inside, false)
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } => {
                if self.rect.contains(*pos) {
                    self.hovered = true;
                    self.pressed = true;
                    self.active_pointer_id = Some(*pointer_id);
                    return (true, false);
                }
                (false, false)
            }
            InputEvent::PointerUp {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } => {
                if self.pressed && self.active_pointer_id == Some(*pointer_id) {
                    self.pressed = false;
                    self.active_pointer_id = None;
                    let inside = self.rect.contains(*pos);
                    self.hovered = inside;
                    return (true, inside);
                }
                (false, false)
            }
            InputEvent::PointerCancel { pointer_id } => {
                if self.active_pointer_id == Some(*pointer_id) {
                    self.pressed = false;
                    self.active_pointer_id = None;
                    return (true, false);
                }
                (false, false)
            }
            InputEvent::KeyDown {
                key: Key::Enter | Key::Space,
                repeat: false,
                ..
            } if self.focused => (true, true),
            _ => (false, false),
        }
    }

    pub fn render(&self, ctx: &mut RenderContext<'_>) {
        let theme = *ctx.theme();
        let draw_rect = if self.pressed && !theme.reduced_motion {
            self.rect.inset(1.0, 1.0)
        } else {
            self.rect
        };

        match self.style {
            ButtonStyle::IconCircle => {
                let center = draw_rect.center();
                let radius = (draw_rect.width.min(draw_rect.height) * 0.5 - 2.0).max(12.0);
                let fill = if !self.enabled {
                    Color::TRANSPARENT
                } else if self.pressed {
                    theme.text_primary
                } else if self.hovered {
                    theme.text_primary.with_alpha(0.14)
                } else {
                    Color::TRANSPARENT
                };
                let stroke = if !self.enabled {
                    theme.border
                } else if self.focused {
                    theme.accent
                } else {
                    theme.text_primary
                };
                let fg = if !self.enabled {
                    theme.text_secondary
                } else if self.pressed {
                    theme.background
                } else {
                    theme.text_primary
                };
                if fill.a > 0.0 {
                    ctx.fill_circle(center, radius, fill);
                }
                ctx.stroke_circle(center, radius, stroke, 2.0);
                let text_rect = Rect::new(
                    draw_rect.x,
                    draw_rect.y + (draw_rect.height - 22.0) * 0.5 - 1.0,
                    draw_rect.width,
                    24.0,
                );
                ctx.draw_text(
                    &self.label,
                    text_rect,
                    TextStyle::Subheading,
                    fg,
                    TextAlign::Center,
                    false,
                );
            }
            ButtonStyle::Accent => {
                let bg = if !self.enabled {
                    theme.surface
                } else if self.pressed {
                    theme.accent.with_alpha(0.82)
                } else if self.hovered {
                    theme.accent_hover
                } else {
                    theme.accent
                };
                let fg = if self.enabled {
                    theme.accent_text
                } else {
                    theme.text_secondary
                };
                ctx.fill_rect(draw_rect, bg);
                if self.focused {
                    ctx.stroke_rect(draw_rect, theme.text_primary, 2.0);
                }
                let text_rect = Rect::new(
                    draw_rect.x + 12.0,
                    draw_rect.y + (draw_rect.height - 20.0) * 0.5,
                    (draw_rect.width - 24.0).max(1.0),
                    22.0,
                );
                ctx.draw_text(
                    &self.label,
                    text_rect,
                    TextStyle::BodyStrong,
                    fg,
                    TextAlign::Center,
                    false,
                );
            }
            ButtonStyle::Standard => {
                let bg = if !self.enabled {
                    theme.surface.with_alpha(0.5)
                } else if self.pressed {
                    theme.accent
                } else if self.hovered {
                    theme.card_hover
                } else {
                    theme.surface
                };
                let border = if self.focused || self.pressed {
                    theme.accent
                } else if self.hovered {
                    theme.border_strong
                } else {
                    theme.border
                };
                let fg = if !self.enabled {
                    theme.text_secondary
                } else if self.pressed {
                    theme.accent_text
                } else {
                    theme.text_primary
                };
                ctx.fill_rect(draw_rect, bg);
                ctx.stroke_rect(draw_rect, border, 2.0);
                let text_rect = Rect::new(
                    draw_rect.x + 12.0,
                    draw_rect.y + (draw_rect.height - 20.0) * 0.5,
                    (draw_rect.width - 24.0).max(1.0),
                    22.0,
                );
                ctx.draw_text(
                    &self.label,
                    text_rect,
                    TextStyle::Body,
                    fg,
                    TextAlign::Center,
                    false,
                );
            }
            ButtonStyle::Subtle => {
                let bg = if !self.enabled {
                    Color::TRANSPARENT
                } else if self.pressed {
                    theme.accent
                } else if self.hovered {
                    theme.text_primary.with_alpha(0.12)
                } else {
                    Color::TRANSPARENT
                };
                let fg = if !self.enabled {
                    theme.text_secondary
                } else if self.pressed {
                    theme.accent_text
                } else {
                    theme.text_primary
                };
                if bg.a > 0.0 {
                    ctx.fill_rect(draw_rect, bg);
                }
                if self.focused {
                    ctx.stroke_rect(draw_rect, theme.accent, 1.5);
                }
                let text_rect = Rect::new(
                    draw_rect.x + 8.0,
                    draw_rect.y + (draw_rect.height - 20.0) * 0.5,
                    (draw_rect.width - 16.0).max(1.0),
                    22.0,
                );
                ctx.draw_text(
                    &self.label,
                    text_rect,
                    TextStyle::Body,
                    fg,
                    TextAlign::Center,
                    false,
                );
            }
        }
    }
}
