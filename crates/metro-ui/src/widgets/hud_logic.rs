//! Логика HUD плеера без графики (1.A3): дорожка перемотки, двойной тап по краям, автоскрытие,
//! формат времени. Чистый Rust без зависимостей — тестируется где угодно; рисует страница видео.
//!
//! Время везде в секундах (`f64`), координаты — логические DIP, моменты — миллисекунды
//! монотонных часов страницы (`u64`), чтобы тесты не зависели от `Instant`.

/// Команда, которую страница видео передаёт плееру / оболочке.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HudCommand {
    TogglePlay,
    /// Относительная перемотка (±10 с двойным тапом, ±5 с стрелками).
    SeekBy(f64),
    /// Абсолютная перемотка (отпустили дорожку).
    SeekTo(f64),
    ToggleFullscreen,
    /// Esc: выйти из полного экрана, а если его нет — назад.
    ExitFullscreenOrBack,
    /// Показать / спрятать HUD (одиночный тап по видео).
    ToggleHud,
}

/// «3:07», «12:00», «1:02:03». Отрицательное и NaN → «0:00».
pub fn format_time(secs: f64) -> String {
    let s = if secs.is_finite() && secs > 0.0 {
        secs as u64
    } else {
        0
    };
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// «1:02 / 3:33»; длительность неизвестна (трансляция) — только позиция.
pub fn format_position(pos: f64, duration: f64) -> String {
    if duration > 0.0 && duration.is_finite() {
        format!("{} / {}", format_time(pos), format_time(duration))
    } else {
        format_time(pos)
    }
}

/// Дорожка перемотки: видимая полоска тонкая, но зона касания — не меньше `MIN_TOUCH_HEIGHT`.
#[derive(Debug, Clone)]
pub struct SeekBar {
    /// Левый край и ширина видимой полоски.
    pub x: f32,
    pub width: f32,
    /// Центр полоски по вертикали.
    pub center_y: f32,
    drag: Option<f64>,
}

impl SeekBar {
    /// Минимальная высота зоны касания (PLAN, DESIGN.md: пальцы на 10" экране).
    pub const MIN_TOUCH_HEIGHT: f32 = 40.0;
    /// Сколько можно промахнуться мимо краёв по горизонтали.
    pub const EDGE_SLOP: f32 = 12.0;

    pub fn new(x: f32, width: f32, center_y: f32) -> Self {
        Self {
            x,
            width: width.max(1.0),
            center_y,
            drag: None,
        }
    }

    pub fn set_geometry(&mut self, x: f32, width: f32, center_y: f32) {
        self.x = x;
        self.width = width.max(1.0);
        self.center_y = center_y;
    }

    /// Попадает ли точка в зону касания дорожки.
    pub fn hit(&self, px: f32, py: f32) -> bool {
        (py - self.center_y).abs() <= Self::MIN_TOUCH_HEIGHT / 2.0
            && px >= self.x - Self::EDGE_SLOP
            && px <= self.x + self.width + Self::EDGE_SLOP
    }

    /// Доля 0..1 по координате X.
    pub fn fraction_at(&self, px: f32) -> f64 {
        (((px - self.x) / self.width) as f64).clamp(0.0, 1.0)
    }

    /// X для времени `t` (для рисования ползунка).
    pub fn x_for(&self, t: f64, duration: f64) -> f32 {
        if duration > 0.0 {
            self.x + self.width * (t / duration).clamp(0.0, 1.0) as f32
        } else {
            self.x
        }
    }

    /// Нажали: начать перетаскивание, если попали. Возвращает `true`, если событие наше.
    pub fn press(&mut self, px: f32, py: f32, duration: f64) -> bool {
        if duration <= 0.0 || !self.hit(px, py) {
            return false;
        }
        self.drag = Some(self.fraction_at(px) * duration);
        true
    }

    /// Ведём палец / мышь. Возвращает время под пальцем для предпросмотра.
    pub fn move_to(&mut self, px: f32, duration: f64) -> Option<f64> {
        let t = self.fraction_at(px) * duration.max(0.0);
        self.drag.as_mut().map(|d| {
            *d = t;
            t
        })
    }

    /// Отпустили: команда перемотки (видео прыгает один раз — в конце жеста).
    pub fn release(&mut self) -> Option<HudCommand> {
        self.drag.take().map(HudCommand::SeekTo)
    }

    /// Отмена жеста (потеря захвата мыши, уход со страницы).
    pub fn cancel(&mut self) {
        self.drag = None;
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Что показывать на ползунке: время перетаскивания, иначе позицию плеера.
    pub fn display_time(&self, player_pos: f64) -> f64 {
        self.drag.unwrap_or(player_pos)
    }
}

/// Тапы по области видео: одиночный — показать/спрятать HUD, двойной слева/справа — ∓10 с,
/// двойной в центре — полный экран. Одиночный срабатывает с задержкой, чтобы не мешать двойному.
#[derive(Debug, Clone, Default)]
pub struct TapDetector {
    pending: Option<(f32, f32, u64)>,
    /// Повторные двойные тапы подряд по тому же краю продолжают перемотку без паузы.
    last_double: Option<(Side, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Center,
    Right,
}

impl TapDetector {
    pub const DOUBLE_TAP_MS: u64 = 300;
    pub const DOUBLE_TAP_SLOP: f32 = 40.0;
    pub const SEEK_STEP: f64 = 10.0;

    fn side(px: f32, video_x: f32, video_w: f32) -> Side {
        let f = (px - video_x) / video_w.max(1.0);
        if f < 1.0 / 3.0 {
            Side::Left
        } else if f > 2.0 / 3.0 {
            Side::Right
        } else {
            Side::Center
        }
    }

    fn double_command(side: Side) -> HudCommand {
        match side {
            Side::Left => HudCommand::SeekBy(-Self::SEEK_STEP),
            Side::Right => HudCommand::SeekBy(Self::SEEK_STEP),
            Side::Center => HudCommand::ToggleFullscreen,
        }
    }

    /// Касание (отпускание) в точке видео. Немедленная команда — только для двойного тапа.
    pub fn tap(
        &mut self,
        px: f32,
        py: f32,
        now_ms: u64,
        video_x: f32,
        video_w: f32,
    ) -> Option<HudCommand> {
        let side = Self::side(px, video_x, video_w);
        // Серия: после двойного тапа по краю каждый следующий быстрый тап там же — ещё ±10 с.
        if let Some((s, t)) = self.last_double {
            if s == side && s != Side::Center && now_ms.saturating_sub(t) <= Self::DOUBLE_TAP_MS {
                self.last_double = Some((s, now_ms));
                self.pending = None;
                return Some(Self::double_command(s));
            }
        }
        if let Some((x0, y0, t0)) = self.pending.take() {
            let close = (px - x0).abs() <= Self::DOUBLE_TAP_SLOP
                && (py - y0).abs() <= Self::DOUBLE_TAP_SLOP;
            if close && now_ms.saturating_sub(t0) <= Self::DOUBLE_TAP_MS {
                self.last_double = Some((side, now_ms));
                return Some(Self::double_command(side));
            }
        }
        self.last_double = None;
        self.pending = Some((px, py, now_ms));
        None
    }

    /// Вызывать по таймеру/тику: если второй тап не пришёл — одиночный тап.
    pub fn poll(&mut self, now_ms: u64) -> Option<HudCommand> {
        match self.pending {
            Some((_, _, t0)) if now_ms.saturating_sub(t0) > Self::DOUBLE_TAP_MS => {
                self.pending = None;
                Some(HudCommand::ToggleHud)
            }
            _ => None,
        }
    }

    /// Ждём ли второй тап (странице нужен тик/таймер, пока `true`).
    pub fn is_waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn reset(&mut self) {
        self.pending = None;
        self.last_double = None;
    }
}

/// Автоскрытие HUD: виден 3 с после последнего действия; на паузе, при перетаскивании
/// и с открытым меню качества не прячется.
#[derive(Debug, Clone)]
pub struct AutoHide {
    visible: bool,
    last_activity_ms: u64,
    pub delay_ms: u64,
}

impl Default for AutoHide {
    fn default() -> Self {
        Self {
            visible: true,
            last_activity_ms: 0,
            delay_ms: 3000,
        }
    }
}

impl AutoHide {
    /// Любое касание, движение мыши, клавиша.
    pub fn activity(&mut self, now_ms: u64) {
        self.visible = true;
        self.last_activity_ms = now_ms;
    }

    pub fn toggle(&mut self, now_ms: u64) {
        if self.visible {
            self.visible = false;
        } else {
            self.activity(now_ms);
        }
    }

    /// Тик. `hold` — пауза / перетаскивание / открытое меню. Возвращает `true`, если видимость изменилась.
    pub fn tick(&mut self, now_ms: u64, hold: bool) -> bool {
        if hold {
            if !self.visible {
                self.visible = true;
                self.last_activity_ms = now_ms;
                return true;
            }
            self.last_activity_ms = now_ms;
            return false;
        }
        if self.visible && now_ms.saturating_sub(self.last_activity_ms) >= self.delay_ms {
            self.visible = false;
            return true;
        }
        false
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }
}

/// Клавиши страницы видео (карточка 1.A3): пробел/K, J/L, ←/→, F, Esc.
/// Страница переводит `metro_ui::Key` в символ или имя и вызывает эту функцию.
pub fn key_command(key: &str) -> Option<HudCommand> {
    Some(match key {
        " " | "Space" | "k" | "K" => HudCommand::TogglePlay,
        "j" | "J" => HudCommand::SeekBy(-10.0),
        "l" | "L" => HudCommand::SeekBy(10.0),
        "Left" => HudCommand::SeekBy(-5.0),
        "Right" => HudCommand::SeekBy(5.0),
        "f" | "F" | "F11" => HudCommand::ToggleFullscreen,
        "Escape" | "Esc" => HudCommand::ExitFullscreenOrBack,
        _ => return None,
    })
}

/// Применить относительную перемотку с ограничением рамками ролика.
pub fn clamp_seek(pos: f64, delta: f64, duration: f64) -> f64 {
    let t = pos + delta;
    if duration > 0.0 {
        t.clamp(0.0, (duration - 0.5).max(0.0))
    } else {
        t.max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_formats() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(-3.0), "0:00");
        assert_eq!(format_time(f64::NAN), "0:00");
        assert_eq!(format_time(187.9), "3:07");
        assert_eq!(format_time(3723.0), "1:02:03");
        assert_eq!(format_position(62.0, 213.0), "1:02 / 3:33");
        assert_eq!(format_position(62.0, 0.0), "1:02");
    }

    #[test]
    fn seekbar_touch_zone_is_at_least_40px() {
        let bar = SeekBar::new(100.0, 800.0, 600.0);
        assert!(bar.hit(500.0, 600.0 + 19.0));
        assert!(!bar.hit(500.0, 600.0 + 25.0));
        assert!(bar.hit(95.0, 600.0)); // чуть левее края
        assert!(!bar.hit(50.0, 600.0));
    }

    #[test]
    fn seekbar_drag_seeks_once_on_release() {
        let mut bar = SeekBar::new(100.0, 800.0, 600.0);
        assert!(bar.press(500.0, 600.0, 200.0));
        assert!(bar.is_dragging());
        assert_eq!(bar.move_to(300.0, 200.0), Some(50.0));
        assert_eq!(bar.move_to(2000.0, 200.0), Some(200.0)); // за краем — конец
        assert_eq!(bar.display_time(12.0), 200.0);
        assert_eq!(bar.release(), Some(HudCommand::SeekTo(200.0)));
        assert!(!bar.is_dragging());
        assert_eq!(bar.display_time(12.0), 12.0);
        assert_eq!(bar.release(), None);
    }

    #[test]
    fn seekbar_ignores_live_and_misses() {
        let mut bar = SeekBar::new(0.0, 100.0, 50.0);
        assert!(!bar.press(50.0, 50.0, 0.0)); // трансляция без длительности
        assert!(!bar.press(50.0, 200.0, 100.0));
        assert_eq!(bar.move_to(10.0, 100.0), None);
        assert_eq!(bar.x_for(50.0, 100.0), 50.0);
    }

    #[test]
    fn single_tap_fires_after_timeout() {
        let mut t = TapDetector::default();
        assert_eq!(t.tap(500.0, 300.0, 1000, 0.0, 900.0), None);
        assert!(t.is_waiting());
        assert_eq!(t.poll(1200), None);
        assert_eq!(t.poll(1301), Some(HudCommand::ToggleHud));
        assert!(!t.is_waiting());
    }

    #[test]
    fn double_tap_sides() {
        let mut t = TapDetector::default();
        t.tap(100.0, 300.0, 1000, 0.0, 900.0);
        assert_eq!(
            t.tap(110.0, 305.0, 1200, 0.0, 900.0),
            Some(HudCommand::SeekBy(-10.0))
        );
        assert_eq!(t.poll(2000), None); // одиночный не сработал
        t.reset();
        t.tap(800.0, 300.0, 5000, 0.0, 900.0);
        assert_eq!(
            t.tap(800.0, 300.0, 5100, 0.0, 900.0),
            Some(HudCommand::SeekBy(10.0))
        );
        t.reset();
        t.tap(450.0, 300.0, 9000, 0.0, 900.0);
        assert_eq!(
            t.tap(450.0, 300.0, 9100, 0.0, 900.0),
            Some(HudCommand::ToggleFullscreen)
        );
    }

    #[test]
    fn rapid_taps_on_edge_keep_seeking() {
        let mut t = TapDetector::default();
        t.tap(800.0, 300.0, 0, 0.0, 900.0);
        assert_eq!(
            t.tap(800.0, 300.0, 200, 0.0, 900.0),
            Some(HudCommand::SeekBy(10.0))
        );
        assert_eq!(
            t.tap(805.0, 300.0, 400, 0.0, 900.0),
            Some(HudCommand::SeekBy(10.0))
        );
        assert_eq!(
            t.tap(805.0, 300.0, 600, 0.0, 900.0),
            Some(HudCommand::SeekBy(10.0))
        );
        // пауза больше 300 мс — серия закончилась, это снова первый тап
        assert_eq!(t.tap(805.0, 300.0, 1200, 0.0, 900.0), None);
    }

    #[test]
    fn far_or_slow_second_tap_is_not_double() {
        let mut t = TapDetector::default();
        t.tap(100.0, 300.0, 0, 0.0, 900.0);
        assert_eq!(t.tap(300.0, 300.0, 100, 0.0, 900.0), None); // далеко
        t.reset();
        t.tap(100.0, 300.0, 0, 0.0, 900.0);
        assert_eq!(t.tap(100.0, 300.0, 400, 0.0, 900.0), None); // медленно
    }

    #[test]
    fn autohide_after_3s_unless_held() {
        let mut h = AutoHide::default();
        h.activity(0);
        assert!(!h.tick(2999, false));
        assert!(h.is_visible());
        assert!(h.tick(3000, false));
        assert!(!h.is_visible());
        // на паузе HUD снова появляется и не прячется
        assert!(h.tick(3100, true));
        assert!(!h.tick(10_000, true));
        assert!(h.is_visible());
        // снова играем — 3 с от последнего удержания
        assert!(!h.tick(12_000, false));
        assert!(h.tick(13_000, false));
        h.toggle(14_000);
        assert!(h.is_visible());
        h.toggle(14_100);
        assert!(!h.is_visible());
    }

    #[test]
    fn keys_and_clamp() {
        assert_eq!(key_command(" "), Some(HudCommand::TogglePlay));
        assert_eq!(key_command("J"), Some(HudCommand::SeekBy(-10.0)));
        assert_eq!(key_command("Right"), Some(HudCommand::SeekBy(5.0)));
        assert_eq!(
            key_command("Escape"),
            Some(HudCommand::ExitFullscreenOrBack)
        );
        assert_eq!(key_command("q"), None);
        assert_eq!(clamp_seek(5.0, -10.0, 100.0), 0.0);
        assert_eq!(clamp_seek(95.0, 10.0, 100.0), 99.5);
        assert_eq!(clamp_seek(95.0, 10.0, 0.0), 105.0);
    }
}
