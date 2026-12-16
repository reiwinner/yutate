//! Индикатор загрузки Windows 8.1 Modern UI (`ProgressRing` — бегущие по кругу точки, docs/DESIGN.md).

use std::f32::consts::TAU;

use crate::graphics::RenderContext;
use crate::types::{Color, Point, Rect};

const DOT_COUNT: usize = 6;
const CYCLE_SEC: f32 = 2.4;

/// Анимированный индикатор загрузки в стиле Windows 8.1 (бегущие точки по окружности).
#[derive(Debug, Clone)]
pub struct ProgressRing {
    pub rect: Rect,
    pub active: bool,
    pub color: Option<Color>,
    elapsed_sec: f32,
}

impl ProgressRing {
    pub fn new(active: bool) -> Self {
        Self {
            rect: Rect::new(0.0, 0.0, 48.0, 48.0),
            active,
            color: None,
            elapsed_sec: 0.0,
        }
    }

    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// Продвигает анимацию. Возвращает `true`, если индикатор активен и требует следующего кадра.
    pub fn tick(&mut self, dt_sec: f32, reduced_motion: bool) -> bool {
        if !self.active {
            return false;
        }
        let speed = if reduced_motion { 0.45 } else { 1.0 };
        self.elapsed_sec = (self.elapsed_sec + dt_sec.clamp(0.0, 0.05) * speed) % CYCLE_SEC;
        true
    }

    pub fn render(&self, ctx: &mut RenderContext<'_>) {
        if !self.active || self.rect.is_empty() {
            return;
        }
        let theme = *ctx.theme();
        let base_color = self.color.unwrap_or(theme.accent);
        let center = self.rect.center();
        let diameter = self.rect.width.min(self.rect.height);
        let dot_r = (diameter * 0.075).clamp(2.2, 5.5);
        let orbit_r = (diameter * 0.5 - dot_r - 2.0).max(6.0);

        for i in 0..DOT_COUNT {
            // Каждая точка отстаёт по фазе — классический «хвост» Windows 8.1 ProgressRing.
            let phase_offset = (i as f32) * 0.085;
            let raw_t = ((self.elapsed_sec / CYCLE_SEC) - phase_offset).rem_euclid(1.0);

            // В конце цикла точка на мгновение гаснет (0.78..1.0), как в XAML ProgressRing 8.1.
            if raw_t > 0.80 {
                continue;
            }
            let u = raw_t / 0.80;
            // Замедление внизу и ускорение сверху по нелинейной кривой.
            let eased = if theme.reduced_motion {
                u
            } else {
                u - (TAU * u).sin() / (TAU * 1.35)
            };
            let angle = -std::f32::consts::FRAC_PI_2 + eased * TAU;
            let alpha = if u < 0.08 {
                u / 0.08
            } else if u > 0.88 {
                (1.0 - u) / 0.12
            } else {
                1.0
            };

            let pt = Point::new(
                center.x + orbit_r * angle.cos(),
                center.y + orbit_r * angle.sin(),
            );
            ctx.fill_circle(pt, dot_r, base_color.with_alpha(alpha.clamp(0.0, 1.0)));
        }
    }
}
