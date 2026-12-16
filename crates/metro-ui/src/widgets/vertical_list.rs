//! Виртуализированный вертикальный список с инерционной прокруткой (для колонки «Далее» в A3,
//! плейлистов и подсказок в B3). Рисует только видимые элементы в пределах `bounds`.

use std::time::Instant;

use crate::graphics::RenderContext;
use crate::input::{InputEvent, Key, PointerButton};
use crate::scroll::InertialScroller;
use crate::types::{Point, Rect};

const DRAG_THRESHOLD_DIP: f32 = 10.0;
const LONG_PRESS_MS: u128 = 550;
const SCROLLBAR_W: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEvent {
    None,
    Clicked(usize),
    LongPressed(usize),
    LoadMore,
}

/// Виртуализированный вертикальный список с фиксированной высотой строки и инерционной прокруткой.
pub struct VerticalList<T> {
    items: Vec<T>,
    item_height: f32,
    item_gap: f32,
    bounds: Rect,
    scroller: InertialScroller,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    press_pos: Point,
    press_started: Option<Instant>,
    long_press_fired: bool,
    drag_moved: bool,
    active_pointer_id: Option<u32>,
    has_more: bool,
    loading_more: bool,
}

impl<T> VerticalList<T> {
    pub fn new(item_height: f32, item_gap: f32) -> Self {
        Self {
            items: Vec::new(),
            item_height: item_height.max(24.0),
            item_gap: item_gap.max(0.0),
            bounds: Rect::default(),
            scroller: InertialScroller::new(0.0),
            hovered_idx: None,
            pressed_idx: None,
            press_pos: Point::default(),
            press_started: None,
            long_press_fired: false,
            drag_moved: false,
            active_pointer_id: None,
            has_more: false,
            loading_more: false,
        }
    }

    pub fn set_items(&mut self, items: Vec<T>, has_more: bool) {
        self.items = items;
        self.has_more = has_more;
        self.loading_more = false;
        self.recalc_bounds();
    }

    pub fn append_items(&mut self, mut extra: Vec<T>, has_more: bool) {
        self.items.append(&mut extra);
        self.has_more = has_more;
        self.loading_more = false;
        self.recalc_bounds();
    }

    pub fn set_loading_more(&mut self, loading: bool) {
        self.loading_more = loading;
    }

    pub fn set_has_more(&mut self, has_more: bool) {
        self.has_more = has_more;
        if !has_more {
            self.loading_more = false;
        }
    }

    pub fn items(&self) -> &[T] {
        &self.items
    }

    pub fn items_mut(&mut self) -> &mut [T] {
        &mut self.items
    }

    /// Диапазон индексов строк, видимых в текущем окне списка.
    pub fn visible_index_range(&self) -> std::ops::Range<usize> {
        if self.bounds.is_empty() || self.items.is_empty() {
            return 0..0;
        }
        let pitch = self.row_pitch();
        let scroll_y = self.scroller.offset_x();
        let first = ((scroll_y / pitch).floor().max(0.0) as usize).min(self.items.len());
        let last = (((scroll_y + self.bounds.height) / pitch).ceil().max(0.0) as usize)
            .min(self.items.len());
        first..last
    }

    pub fn hovered_index(&self) -> Option<usize> {
        self.hovered_idx
    }

    /// Прямоугольник строки `idx` в координатах страницы (DIP).
    pub fn row_rect(&self, idx: usize) -> Option<Rect> {
        if idx >= self.items.len() || self.bounds.is_empty() {
            return None;
        }
        let pitch = self.row_pitch();
        let y = self.bounds.y + idx as f32 * pitch - self.scroller.offset_x();
        let item_w = (self.bounds.width - SCROLLBAR_W - 8.0).max(40.0);
        Some(Rect::new(self.bounds.x, y, item_w, self.item_height))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn set_bounds(&mut self, bounds: Rect) {
        self.bounds = bounds;
        self.recalc_bounds();
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroller.offset_x()
    }

    pub fn is_moving(&self) -> bool {
        self.scroller.is_moving()
            || (self.pressed_idx.is_some()
                && self.press_started.is_some()
                && !self.drag_moved
                && !self.long_press_fired)
    }

    fn row_pitch(&self) -> f32 {
        self.item_height + self.item_gap
    }

    fn total_content_height(&self) -> f32 {
        if self.items.is_empty() {
            0.0
        } else {
            self.items.len() as f32 * self.item_height
                + self.items.len().saturating_sub(1) as f32 * self.item_gap
        }
    }

    fn recalc_bounds(&mut self) {
        let max_off = (self.total_content_height() - self.bounds.height).max(0.0);
        self.scroller.set_max_offset(max_off);
    }

    fn hit_test(&self, pos: Point) -> Option<usize> {
        if !self.bounds.contains(pos) || self.items.is_empty() {
            return None;
        }
        let local_y = (pos.y - self.bounds.y) + self.scroller.offset_x();
        if local_y < 0.0 {
            return None;
        }
        let pitch = self.row_pitch();
        let idx = (local_y / pitch).floor() as usize;
        let in_row_y = local_y - idx as f32 * pitch;
        if idx < self.items.len() && in_row_y <= self.item_height {
            Some(idx)
        } else {
            None
        }
    }

    fn check_load_more(&mut self) -> bool {
        if !self.has_more || self.loading_more || self.bounds.height <= 0.0 {
            return false;
        }
        let max_off = self.scroller.max_offset_x();
        if max_off > 0.0 && self.scroller.offset_x() >= max_off - self.bounds.height * 0.8 {
            self.loading_more = true;
            return true;
        }
        false
    }

    /// Продвигает инерционную прокрутку и отслеживает долгое нажатие. Возвращает `(animating, event)`.
    pub fn tick(&mut self, dt_sec: f32) -> (bool, ListEvent) {
        let moving = self.scroller.step(dt_sec);
        let mut long_pressed = None;
        let holding = if let (Some(idx), Some(started)) = (self.pressed_idx, self.press_started) {
            if !self.drag_moved && !self.long_press_fired {
                if started.elapsed().as_millis() >= LONG_PRESS_MS {
                    self.long_press_fired = true;
                    self.press_started = None;
                    self.pressed_idx = None;
                    long_pressed = Some(idx);
                    false
                } else {
                    true
                }
            } else {
                false
            }
        } else {
            false
        };
        let ev = if let Some(idx) = long_pressed {
            ListEvent::LongPressed(idx)
        } else if self.check_load_more() {
            ListEvent::LoadMore
        } else {
            ListEvent::None
        };
        (moving || holding, ev)
    }

    /// Обрабатывает ввод. Возвращает `(handled_or_dirty, event)`.
    pub fn on_input(&mut self, ev: &InputEvent) -> (bool, ListEvent) {
        match ev {
            InputEvent::MouseWheel { pos, delta_y, .. } if self.bounds.contains(*pos) => {
                self.scroller.on_wheel(*delta_y);
                let more = if self.check_load_more() {
                    ListEvent::LoadMore
                } else {
                    ListEvent::None
                };
                (true, more)
            }
            InputEvent::PointerDown {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } if self.bounds.contains(*pos) => {
                self.active_pointer_id = Some(*pointer_id);
                self.press_pos = *pos;
                self.drag_moved = false;
                self.long_press_fired = false;
                let hit = self.hit_test(*pos);
                self.pressed_idx = hit;
                self.press_started = hit.map(|_| Instant::now());
                self.scroller.on_drag_start(pos.y, Instant::now());
                (true, ListEvent::None)
            }
            InputEvent::PointerMove {
                pos, pointer_id, ..
            } => {
                if self.active_pointer_id == Some(*pointer_id) {
                    if !self.drag_moved && pos.distance_to(self.press_pos) > DRAG_THRESHOLD_DIP {
                        self.drag_moved = true;
                        self.press_started = None;
                        self.pressed_idx = None;
                    }
                    self.scroller.on_drag_move(pos.y, Instant::now());
                    let more = if self.check_load_more() {
                        ListEvent::LoadMore
                    } else {
                        ListEvent::None
                    };
                    return (true, more);
                }
                let hit = self.hit_test(*pos);
                let changed = hit != self.hovered_idx;
                self.hovered_idx = hit;
                (changed, ListEvent::None)
            }
            InputEvent::PointerUp {
                pos,
                button: PointerButton::Primary,
                pointer_id,
                ..
            } if self.active_pointer_id == Some(*pointer_id) => {
                self.active_pointer_id = None;
                self.press_started = None;
                let suppressed = self.long_press_fired;
                self.long_press_fired = false;
                self.scroller.on_drag_end(Instant::now());
                let clicked = if !self.drag_moved && !suppressed {
                    let hit = self.hit_test(*pos);
                    if hit.is_some() && hit == self.pressed_idx {
                        hit
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.pressed_idx = None;
                let event = match clicked {
                    Some(idx) => ListEvent::Clicked(idx),
                    None => ListEvent::None,
                };
                (true, event)
            }
            InputEvent::PointerCancel { pointer_id }
                if self.active_pointer_id == Some(*pointer_id) =>
            {
                self.active_pointer_id = None;
                self.press_started = None;
                self.long_press_fired = false;
                self.pressed_idx = None;
                self.scroller.on_drag_cancel();
                (true, ListEvent::None)
            }
            InputEvent::KeyDown { key, .. } => match key {
                Key::Down => {
                    self.scroller.add_velocity(900.0);
                    (true, ListEvent::None)
                }
                Key::Up => {
                    self.scroller.add_velocity(-900.0);
                    (true, ListEvent::None)
                }
                Key::PageDown => {
                    self.scroller.add_velocity(2200.0);
                    (true, ListEvent::None)
                }
                Key::PageUp => {
                    self.scroller.add_velocity(-2200.0);
                    (true, ListEvent::None)
                }
                _ => (false, ListEvent::None),
            },
            _ => (false, ListEvent::None),
        }
    }

    /// Виртуализированная отрисовка только тех строк, которые пересекаются с `bounds`.
    pub fn render<F>(&self, ctx: &mut RenderContext<'_>, mut draw_item: F)
    where
        F: FnMut(&mut RenderContext<'_>, usize, &T, Rect, bool, bool),
    {
        if self.bounds.is_empty() || self.items.is_empty() {
            return;
        }
        let pitch = self.row_pitch();
        let scroll_y = self.scroller.offset_x();
        let first_idx = ((scroll_y / pitch).floor().max(0.0) as usize).min(self.items.len());
        let last_idx = (((scroll_y + self.bounds.height) / pitch).ceil().max(0.0) as usize)
            .min(self.items.len());

        let item_w = (self.bounds.width - SCROLLBAR_W - 8.0).max(40.0);
        ctx.push_clip(self.bounds);
        for idx in first_idx..last_idx {
            let y = self.bounds.y + idx as f32 * pitch - scroll_y;
            let row_rect = Rect::new(self.bounds.x, y, item_w, self.item_height);
            let hovered = self.hovered_idx == Some(idx);
            let pressed = self.pressed_idx == Some(idx);
            draw_item(ctx, idx, &self.items[idx], row_rect, hovered, pressed);
        }
        ctx.pop_clip();

        // Индикатор прокрутки справа.
        let total_h = self.total_content_height();
        if total_h > self.bounds.height + 1.0 {
            let theme = *ctx.theme();
            let track_x = self.bounds.right() - SCROLLBAR_W;
            ctx.fill_rect(
                Rect::new(track_x, self.bounds.y, SCROLLBAR_W, self.bounds.height),
                theme.scrollbar_track,
            );
            let ratio = (self.bounds.height / total_h).clamp(0.08, 1.0);
            let thumb_h = self.bounds.height * ratio;
            let progress = (scroll_y / self.scroller.max_offset_x().max(1.0)).clamp(0.0, 1.0);
            let thumb_y = self.bounds.y + (self.bounds.height - thumb_h) * progress;
            ctx.fill_rect(
                Rect::new(track_x, thumb_y, SCROLLBAR_W, thumb_h),
                theme.accent,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtualizes_and_triggers_load_more_near_bottom() {
        let mut list: VerticalList<u32> = VerticalList::new(80.0, 10.0);
        list.set_bounds(Rect::new(0.0, 0.0, 360.0, 400.0));
        list.set_items((0..30).collect(), true);
        assert!(list.scroller.max_offset_x() > 2000.0);

        // Быстрая прокрутка до низа должна сработать на LoadMore.
        let mut saw_load_more = false;
        for _ in 0..40 {
            list.scroller.add_velocity(2500.0);
            let (_, ev) = list.tick(0.05);
            if ev == ListEvent::LoadMore {
                saw_load_more = true;
                break;
            }
        }
        assert!(saw_load_more);
    }
}
