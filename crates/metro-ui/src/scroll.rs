//! Физика горизонтальной инерционной прокрутки в стиле Windows 8.1 Modern UI:
//! колесо мыши, перетаскивание мышью и `WM_POINTER` (палец / перо), с «резинкой» на краях.

use std::time::Instant;

const WHEEL_IMPULSE_PX_PER_SEC: f32 = 1200.0;
const MAX_VELOCITY_PX_PER_SEC: f32 = 6500.0;
const FRICTION_RATE: f32 = 4.2;
const OVERSCROLL_SPRING_K: f32 = 85.0;
const OVERSCROLL_DAMPING: f32 = 16.0;
const OVERSCROLL_DRAG_RESISTANCE: f32 = 0.35;
const MAX_OVERSCROLL_PX: f32 = 160.0;
const VELOCITY_STOP_EPS: f32 = 6.0;
const OFFSET_STOP_EPS: f32 = 0.4;
const DRAG_RELEASE_MAX_AGE_SEC: f32 = 0.12;

/// Состояние горизонтального инерционного скроллера.
#[derive(Debug, Clone)]
pub struct InertialScroller {
    offset_x: f32,
    velocity_x: f32,
    max_offset_x: f32,
    dragging: bool,
    last_pointer_x: f32,
    last_pointer_time: Option<Instant>,
    drag_velocity_x: f32,
}

impl InertialScroller {
    pub fn new(max_offset_x: f32) -> Self {
        Self {
            offset_x: 0.0,
            velocity_x: 0.0,
            max_offset_x: max_offset_x.max(0.0),
            dragging: false,
            last_pointer_x: 0.0,
            last_pointer_time: None,
            drag_velocity_x: 0.0,
        }
    }

    pub fn set_max_offset(&mut self, max_offset_x: f32) {
        self.max_offset_x = max_offset_x.max(0.0);
        if !self.dragging {
            self.offset_x = self.offset_x.clamp(0.0, self.max_offset_x);
        }
    }

    pub fn offset_x(&self) -> f32 {
        self.offset_x
    }

    pub fn max_offset_x(&self) -> f32 {
        self.max_offset_x
    }

    pub fn velocity_x(&self) -> f32 {
        self.velocity_x
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Возвращает `true`, если хаб продолжает двигаться по инерции или возвращается из «резинки».
    pub fn is_moving(&self) -> bool {
        if self.dragging {
            return true;
        }
        let overscrolled =
            self.offset_x < -OFFSET_STOP_EPS || self.offset_x > self.max_offset_x + OFFSET_STOP_EPS;
        overscrolled || self.velocity_x.abs() >= VELOCITY_STOP_EPS
    }

    /// Импульс от колеса мыши (`delta_notches > 0` — колесо вверх / прокрутка влево).
    pub fn on_wheel(&mut self, delta_notches: f32) {
        if !delta_notches.is_finite() || delta_notches == 0.0 {
            return;
        }
        self.add_velocity(-delta_notches * WHEEL_IMPULSE_PX_PER_SEC);
    }

    /// Прямой импульс скорости (клавиатура, горизонтальное колесо, авто-бенчмарк).
    pub fn add_velocity(&mut self, delta_v: f32) {
        if !delta_v.is_finite() {
            return;
        }
        self.velocity_x =
            (self.velocity_x + delta_v).clamp(-MAX_VELOCITY_PX_PER_SEC, MAX_VELOCITY_PX_PER_SEC);
    }

    /// Начало перетаскивания (мышь или `WM_POINTER`). Прерывает текущую инерцию (1:1).
    pub fn on_drag_start(&mut self, x: f32, now: Instant) {
        self.dragging = true;
        self.velocity_x = 0.0;
        self.drag_velocity_x = 0.0;
        self.last_pointer_x = x;
        self.last_pointer_time = Some(now);
    }

    /// Перемещение пальца / мыши во время перетаскивания.
    pub fn on_drag_move(&mut self, x: f32, now: Instant) {
        if !self.dragging {
            return;
        }
        let dx = x - self.last_pointer_x;
        let scroll_delta = -dx;
        let candidate = self.offset_x + scroll_delta;
        let overscrolled = (candidate < 0.0 && scroll_delta < 0.0)
            || (candidate > self.max_offset_x && scroll_delta > 0.0);
        let applied = if overscrolled {
            scroll_delta * OVERSCROLL_DRAG_RESISTANCE
        } else {
            scroll_delta
        };
        self.offset_x = (self.offset_x + applied)
            .clamp(-MAX_OVERSCROLL_PX, self.max_offset_x + MAX_OVERSCROLL_PX);

        if let Some(prev_t) = self.last_pointer_time {
            let dt = now.saturating_duration_since(prev_t).as_secs_f32();
            if dt > 0.0005 {
                let inst_v =
                    (applied / dt).clamp(-MAX_VELOCITY_PX_PER_SEC, MAX_VELOCITY_PX_PER_SEC);
                // Сглаживание скорости (EMA), чтобы отпускание без рывка переходило в инерцию.
                self.drag_velocity_x = self.drag_velocity_x * 0.45 + inst_v * 0.55;
            }
        }
        self.last_pointer_x = x;
        self.last_pointer_time = Some(now);
    }

    /// Окончание перетаскивания: передаёт накопленную скорость в инерцию.
    pub fn on_drag_end(&mut self, now: Instant) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        let fresh = self
            .last_pointer_time
            .map(|t| now.saturating_duration_since(t).as_secs_f32() <= DRAG_RELEASE_MAX_AGE_SEC)
            .unwrap_or(false);
        if fresh {
            self.velocity_x = self
                .drag_velocity_x
                .clamp(-MAX_VELOCITY_PX_PER_SEC, MAX_VELOCITY_PX_PER_SEC);
        } else {
            self.velocity_x = 0.0;
        }
        self.drag_velocity_x = 0.0;
        self.last_pointer_time = None;
    }

    /// Отмена перетаскивания (`WM_CAPTURECHANGED` / `WM_POINTERCAPTURECHANGED`).
    pub fn on_drag_cancel(&mut self) {
        self.dragging = false;
        self.drag_velocity_x = 0.0;
        self.last_pointer_time = None;
    }

    /// Интегрирует физику на шаг `dt_sec`. Возвращает `true`, если нужна дальнейшая анимация.
    pub fn step(&mut self, dt_sec: f32) -> bool {
        if self.dragging {
            return true;
        }
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 0.05)
        } else {
            0.0
        };
        if dt == 0.0 {
            return self.is_moving();
        }

        self.offset_x += self.velocity_x * dt;

        if self.offset_x < 0.0 || self.offset_x > self.max_offset_x {
            let clamped = self.offset_x.clamp(0.0, self.max_offset_x);
            let overshoot = self.offset_x - clamped;
            // Пружина возврата из «резинки» + сильное демпфирование.
            let accel = -OVERSCROLL_SPRING_K * overshoot - OVERSCROLL_DAMPING * self.velocity_x;
            self.velocity_x += accel * dt;
            self.offset_x = self
                .offset_x
                .clamp(-MAX_OVERSCROLL_PX, self.max_offset_x + MAX_OVERSCROLL_PX);

            if overshoot.abs() < OFFSET_STOP_EPS && self.velocity_x.abs() < VELOCITY_STOP_EPS {
                self.offset_x = clamped;
                self.velocity_x = 0.0;
            }
        } else {
            self.velocity_x *= (-FRICTION_RATE * dt).exp();
            if self.velocity_x.abs() < VELOCITY_STOP_EPS {
                self.velocity_x = 0.0;
            }
        }

        self.is_moving()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wheel_impulse_scrolls_smoothly_and_settles() {
        let mut s = InertialScroller::new(4000.0);
        // Колесо вниз (delta < 0) прокручивает хаб вправо (offset_x растёт).
        s.on_wheel(-1.0);
        assert!(s.is_moving());
        for _ in 0..240 {
            s.step(1.0 / 60.0);
        }
        assert!(s.offset_x() > 150.0 && s.offset_x() < 500.0);
        assert!(!s.is_moving());
    }

    #[test]
    fn drag_tracks_one_to_one_and_flings_with_inertia() {
        let mut s = InertialScroller::new(5000.0);
        let t0 = Instant::now();
        s.on_drag_start(600.0, t0);
        s.on_drag_move(500.0, t0 + Duration::from_millis(16));
        assert!((s.offset_x() - 100.0).abs() < 0.01);
        s.on_drag_move(400.0, t0 + Duration::from_millis(32));
        assert!((s.offset_x() - 200.0).abs() < 0.01);
        s.on_drag_end(t0 + Duration::from_millis(36));

        assert!(s.velocity_x() > 1000.0);
        for _ in 0..300 {
            s.step(1.0 / 60.0);
        }
        assert!(s.offset_x() > 400.0);
        assert!(!s.is_moving());
    }

    #[test]
    fn rubber_band_overscroll_springs_back_to_bounds() {
        let mut s = InertialScroller::new(1000.0);
        let t0 = Instant::now();
        s.on_drag_start(100.0, t0);
        // Тянем вправо за левую границу 0.0 — включается сопротивление резинки.
        s.on_drag_move(300.0, t0 + Duration::from_millis(16));
        assert!(s.offset_x() < 0.0 && s.offset_x() > -100.0);
        s.on_drag_end(t0 + Duration::from_millis(200));

        for _ in 0..240 {
            s.step(1.0 / 60.0);
        }
        assert_eq!(s.offset_x(), 0.0);
        assert!(!s.is_moving());
    }
}
