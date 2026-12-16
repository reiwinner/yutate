//! Виртуализированная горизонтальная сетка плиток видео на retained-поверхностях DirectComposition
//! (на основе прототипа 0.8, DECISIONS D-003):
//! - пул не более `MAX_CHUNK_POOL = 8` поверхностей `IDCompositionSurface` (по 4 колонки × 1..3 строки),
//!   каждая строго ≤ 4096 px (Direct3D 9_3) → фиксированный бюджет видеопамяти ~16–20 МиБ
//!   независимо от того, 200 плиток в ленте или 2000;
//! - при прокрутке сдвигаются только `IDCompositionVisual::SetOffsetX2` без перерисовки UI-оверлея;
//! - при поступлении миниатюры из `ImageCache` обновляется только прямоугольник одной плитки (`BeginDraw(Some(&rect))`),
//!   не более 4 плиток за кадр;
//! - автоматическая подгрузка следующей страницы (`TileGridEvent::LoadMore`) при приближении к правому краю.

use std::collections::VecDeque;
use std::time::Instant;

use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionSurface, IDCompositionVisual,
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};

use crate::graphics::GraphicsStack;
use crate::images::{ImageCache, ImageKey};
use crate::input::{InputEvent, Key, PointerButton};
use crate::page::PageContext;
use crate::scroll::InertialScroller;
use crate::types::{AccentColor, Point, Rect, Theme, ThemeMode};
use crate::widgets::video_tile::{
    draw_tile_retained, VideoTileData, TILE_HEIGHT, TILE_THUMB_HEIGHT, TILE_WIDTH,
};

const TILE_GAP_X: f32 = 20.0;
const TILE_GAP_Y: f32 = 18.0;
const COL_PITCH_X: f32 = TILE_WIDTH + TILE_GAP_X;
const ROW_PITCH_Y: f32 = TILE_HEIGHT + TILE_GAP_Y;
const COLS_PER_CHUNK: usize = 4;
const CHUNK_CONTENT_W: f32 =
    COLS_PER_CHUNK as f32 * TILE_WIDTH + (COLS_PER_CHUNK as f32 - 1.0) * TILE_GAP_X;
const CHUNK_PITCH_X: f32 = COLS_PER_CHUNK as f32 * COL_PITCH_X;
/// Жёсткий лимит числа поверхностей в пуле виртуализации (AGENTS.md, правило 4).
const MAX_CHUNK_POOL: usize = 8;
const MAX_UPLOADS_PER_FRAME: usize = 4;
const MAX_PENDING_IMAGE_UPDATES: usize = 128;
const DRAG_THRESHOLD_DIP: f32 = 10.0;
const LONG_PRESS_MS: u128 = 550;
const SCROLLBAR_H: f32 = 5.0;
const BENCH_SWEEP_SPEED_DIP_PER_SEC: f32 = 1800.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileGridEvent {
    None,
    Clicked(usize),
    LongPressed(usize),
    LoadMore,
}

struct ChunkSlot {
    visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    assigned_chunk: Option<usize>,
}

struct GridVisualTree {
    generation: u64,
    dpi: u32,
    theme_mode: ThemeMode,
    accent: AccentColor,
    rows: usize,
    viewport_visual: IDCompositionVisual,
    scroll_visual: IDCompositionVisual,
    track_visual: IDCompositionVisual,
    _track_surface: IDCompositionSurface,
    thumb_visual: IDCompositionVisual,
    _thumb_surface: IDCompositionSurface,
    slots: Vec<ChunkSlot>,
    mounted: bool,
}

/// Виртуализированная горизонтальная сетка плиток видео с инерционной прокруткой DirectComposition.
pub struct HorizontalTileGrid {
    items: Vec<VideoTileData>,
    bounds: Rect,
    left_padding: f32,
    right_padding: f32,
    rows: usize,
    scroller: InertialScroller,
    has_more: bool,
    loading_more: bool,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    press_pos: Point,
    press_started: Option<Instant>,
    long_press_fired: bool,
    drag_moved: bool,
    active_pointer_id: Option<u32>,
    pending_images: VecDeque<ImageKey>,
    visuals: Option<GridVisualTree>,
    auto_sweep: bool,
    auto_sweep_dir: f32,
    thumbnails_painted: usize,
}

impl HorizontalTileGrid {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            bounds: Rect::default(),
            left_padding: 120.0,
            right_padding: 120.0,
            rows: 2,
            scroller: InertialScroller::new(0.0),
            has_more: false,
            loading_more: false,
            hovered_idx: None,
            pressed_idx: None,
            press_pos: Point::default(),
            press_started: None,
            long_press_fired: false,
            drag_moved: false,
            active_pointer_id: None,
            pending_images: VecDeque::new(),
            visuals: None,
            auto_sweep: false,
            auto_sweep_dir: 1.0,
            thumbnails_painted: 0,
        }
    }

    pub fn set_horizontal_padding(&mut self, left: f32, right: f32) {
        self.left_padding = left.max(0.0);
        self.right_padding = right.max(0.0);
        self.recalc_scroll_bounds();
    }

    pub fn set_items(&mut self, items: Vec<VideoTileData>, has_more: bool) {
        self.items = items;
        self.has_more = has_more;
        self.loading_more = false;
        self.hovered_idx = None;
        self.pressed_idx = None;
        self.press_started = None;
        self.long_press_fired = false;
        self.scroller = InertialScroller::new(0.0);
        if let Some(v) = &mut self.visuals {
            for slot in &mut v.slots {
                slot.assigned_chunk = None;
            }
        }
        self.recalc_scroll_bounds();
    }

    pub fn append_items(&mut self, mut extra: Vec<VideoTileData>, has_more: bool) {
        let old_chunks = self.total_chunks();
        self.items.append(&mut extra);
        self.has_more = has_more;
        self.loading_more = false;
        // Последний чанк мог быть неполным — помечаем его для перерисовки.
        if old_chunks > 0 {
            if let Some(v) = &mut self.visuals {
                for slot in &mut v.slots {
                    if slot.assigned_chunk == Some(old_chunks - 1) {
                        slot.assigned_chunk = None;
                    }
                }
            }
        }
        self.recalc_scroll_bounds();
    }

    pub fn items(&self) -> &[VideoTileData] {
        &self.items
    }

    /// Обновляет название плитки на месте (для DeArrow) и перерисовывает только её прямоугольник,
    /// если чанк в пуле, без сброса прокрутки.
    pub fn update_title(
        &mut self,
        ctx: &mut PageContext<'_>,
        idx: usize,
        new_title: String,
    ) -> bool {
        let Some(tile) = self.items.get_mut(idx) else {
            return false;
        };
        if tile.title == new_title {
            return false;
        }
        tile.title = new_title;
        self.repaint_single_tile(ctx, idx);
        true
    }

    /// Диапазон индексов плиток, видимых сейчас в области сетки (для точечных запросов DeArrow).
    pub fn visible_index_range(&self) -> std::ops::Range<usize> {
        if self.items.is_empty() || self.bounds.width <= 0.0 || self.rows == 0 {
            return 0..0;
        }
        let scroll_x = self.scroller.offset_x();
        let vis_left = (scroll_x - self.left_padding).max(0.0);
        let vis_right = (scroll_x + self.bounds.width - self.left_padding).max(0.0);
        let first_col = (vis_left / COL_PITCH_X).floor() as usize;
        let last_col = (vis_right / COL_PITCH_X).floor() as usize;
        let start = first_col.saturating_mul(self.rows).min(self.items.len());
        let end = (last_col + 1)
            .saturating_mul(self.rows)
            .min(self.items.len());
        start..end
    }

    pub fn hovered_index(&self) -> Option<usize> {
        self.hovered_idx
    }

    /// Прямоугольник плитки `idx` в координатах страницы (DIP).
    pub fn tile_rect(&self, idx: usize) -> Option<Rect> {
        if idx >= self.items.len() || self.rows == 0 || self.bounds.is_empty() {
            return None;
        }
        let col = idx / self.rows;
        let row = idx % self.rows;
        let x =
            self.bounds.x + self.left_padding + col as f32 * COL_PITCH_X - self.scroller.offset_x();
        let y = self.bounds.y + row as f32 * ROW_PITCH_Y;
        Some(Rect::new(x, y, TILE_WIDTH, TILE_HEIGHT))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn set_auto_sweep(&mut self, enabled: bool) {
        self.auto_sweep = enabled;
        if enabled {
            self.scroller.add_velocity(BENCH_SWEEP_SPEED_DIP_PER_SEC);
        }
    }

    pub fn is_auto_sweep(&self) -> bool {
        self.auto_sweep
    }

    pub fn scroll_offset(&self) -> f32 {
        self.scroller.offset_x()
    }

    pub fn is_scrolling(&self) -> bool {
        self.scroller.is_moving() || self.auto_sweep
    }

    pub fn thumbnails_painted(&self) -> usize {
        self.thumbnails_painted
    }

    pub fn resident_chunk_count(&self) -> usize {
        self.visuals
            .as_ref()
            .map(|v| {
                v.slots
                    .iter()
                    .filter(|s| s.assigned_chunk.is_some())
                    .count()
            })
            .unwrap_or(0)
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

    pub fn add_scroll_velocity(&mut self, velocity: f32) {
        self.scroller.add_velocity(velocity);
    }

    pub fn max_scroll_offset(&self) -> f32 {
        self.scroller.max_offset_x()
    }

    /// Скрывает визуалы сетки без ухода со страницы (например, при переключении вкладки или новом поиске).
    pub fn hide(&mut self, ctx: &mut PageContext<'_>) {
        if let Some(tree) = &mut self.visuals {
            if tree.mounted {
                let gfx = ctx.graphics_mut();
                // SAFETY: `viewport_visual` был добавлен в `page_content_visual` в `sync_visuals`.
                unsafe {
                    let _ = gfx.page_content_visual.RemoveVisual(&tree.viewport_visual);
                }
                tree.mounted = false;
                gfx.dcomp_dirty = true;
            }
        }
        self.active_pointer_id = None;
        self.pressed_idx = None;
        self.press_started = None;
        self.long_press_fired = false;
        self.hovered_idx = None;
    }

    /// Помечает визуалы как отсоединённые при уходе со страницы (`Page::on_leave`).
    pub fn detach(&mut self) {
        if let Some(v) = &mut self.visuals {
            v.mounted = false;
        }
        self.active_pointer_id = None;
        self.pressed_idx = None;
        self.press_started = None;
        self.long_press_fired = false;
        self.hovered_idx = None;
    }

    /// Вызывается при `Page::on_device_lost`: сбрасывает старые COM-поверхности и визуалы.
    pub fn invalidate_device_resources(&mut self) {
        self.visuals = None;
    }

    /// Обновляет геометрию сетки и синхронизирует дерево визуалов DirectComposition.
    pub fn layout(&mut self, ctx: &mut PageContext<'_>, bounds: Rect) {
        self.bounds = bounds;
        let avail_grid_h = (bounds.height - 20.0).max(TILE_HEIGHT);
        let new_rows = (((avail_grid_h + TILE_GAP_Y) / ROW_PITCH_Y).floor() as usize).clamp(1, 3);
        if new_rows != self.rows {
            self.rows = new_rows;
            self.visuals = None;
        }
        self.recalc_scroll_bounds();
        self.sync_visuals(ctx);
    }

    /// Принимает уведомление `AppMessage::ImageReady(key)` о загруженной миниатюре.
    pub fn on_image_ready(&mut self, key: ImageKey, ctx: &mut PageContext<'_>) {
        if self.pending_images.len() < MAX_PENDING_IMAGE_UPDATES {
            self.pending_images.push_back(key);
        }
        ctx.set_animating(true);
    }

    /// Шаг анимации (инерция, авто-замер прокрутки, частичная загрузка миниатюр, виртуализация чанков).
    /// Возвращает `(still_animating, event)`.
    pub fn tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> (bool, TileGridEvent) {
        if self.auto_sweep {
            let max_off = self.scroller.max_offset_x();
            if max_off > 1.0 {
                let off = self.scroller.offset_x();
                if self.auto_sweep_dir > 0.0 && off >= max_off - 40.0 {
                    self.auto_sweep_dir = -1.0;
                } else if self.auto_sweep_dir < 0.0 && off <= 40.0 {
                    self.auto_sweep_dir = 1.0;
                }
                let target_v = self.auto_sweep_dir * BENCH_SWEEP_SPEED_DIP_PER_SEC;
                let dv = (target_v - self.scroller.velocity_x()) * 0.25;
                self.scroller.add_velocity(dv);
            }
        }

        let moving = self.scroller.step(dt_sec);
        let uploaded = self.drain_pending_images(ctx, MAX_UPLOADS_PER_FRAME);
        self.sync_visuals(ctx);

        let mut long_pressed = None;
        let holding_press =
            if let (Some(idx), Some(started)) = (self.pressed_idx, self.press_started) {
                if !self.drag_moved && !self.long_press_fired {
                    if started.elapsed().as_millis() >= LONG_PRESS_MS {
                        self.long_press_fired = true;
                        self.press_started = None;
                        self.pressed_idx = None;
                        self.repaint_single_tile(ctx, idx);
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

        let load_more = self.check_load_more();
        let ev = if let Some(idx) = long_pressed {
            TileGridEvent::LongPressed(idx)
        } else if load_more {
            TileGridEvent::LoadMore
        } else {
            TileGridEvent::None
        };

        let still_animating = moving
            || self.auto_sweep
            || !self.pending_images.is_empty()
            || uploaded > 0
            || holding_press;
        (still_animating, ev)
    }

    /// Обрабатывает ввод (колесо мыши крутит горизонтально по docs/DESIGN.md, драг мышью, `WM_POINTER`, клавиши).
    pub fn on_input(
        &mut self,
        ctx: &mut PageContext<'_>,
        ev: &InputEvent,
    ) -> (bool, TileGridEvent) {
        match ev {
            InputEvent::MouseWheel {
                pos,
                delta_x,
                delta_y,
            } if self.bounds.contains(*pos) => {
                if delta_y.abs() > 0.0 {
                    self.scroller.on_wheel(*delta_y);
                }
                if delta_x.abs() > 0.0 {
                    self.scroller.on_wheel(-*delta_x);
                }
                self.sync_visuals(ctx);
                ctx.set_animating(true);
                let more = if self.check_load_more() {
                    TileGridEvent::LoadMore
                } else {
                    TileGridEvent::None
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
                let prev_pressed = self.pressed_idx;
                let hit = self.hit_test(*pos);
                self.pressed_idx = hit;
                self.press_started = hit.map(|_| Instant::now());
                self.scroller.on_drag_start(pos.x, Instant::now());
                if prev_pressed != hit {
                    if let Some(i) = prev_pressed {
                        self.repaint_single_tile(ctx, i);
                    }
                    if let Some(i) = hit {
                        self.repaint_single_tile(ctx, i);
                    }
                }
                ctx.set_animating(true);
                (true, TileGridEvent::None)
            }
            InputEvent::PointerMove {
                pos, pointer_id, ..
            } => {
                if self.active_pointer_id == Some(*pointer_id) {
                    if !self.drag_moved && pos.distance_to(self.press_pos) > DRAG_THRESHOLD_DIP {
                        self.drag_moved = true;
                        self.press_started = None;
                        if let Some(prev) = self.pressed_idx.take() {
                            self.repaint_single_tile(ctx, prev);
                        }
                    }
                    self.scroller.on_drag_move(pos.x, Instant::now());
                    self.sync_visuals(ctx);
                    ctx.set_animating(true);
                    let more = if self.check_load_more() {
                        TileGridEvent::LoadMore
                    } else {
                        TileGridEvent::None
                    };
                    return (true, more);
                }

                let hit = self.hit_test(*pos);
                if hit != self.hovered_idx {
                    let old = self.hovered_idx;
                    self.hovered_idx = hit;
                    if let Some(i) = old {
                        self.repaint_single_tile(ctx, i);
                    }
                    if let Some(i) = hit {
                        self.repaint_single_tile(ctx, i);
                    }
                    ctx.request_dcomp_commit();
                }
                (false, TileGridEvent::None)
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
                let old_pressed = self.pressed_idx.take();
                if let Some(i) = old_pressed {
                    self.repaint_single_tile(ctx, i);
                }
                let clicked = if !self.drag_moved && !suppressed {
                    let hit = self.hit_test(*pos);
                    if hit.is_some() && hit == old_pressed {
                        hit
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.sync_visuals(ctx);
                ctx.set_animating(self.scroller.is_moving());
                let event = match clicked {
                    Some(idx) => TileGridEvent::Clicked(idx),
                    None => TileGridEvent::None,
                };
                (true, event)
            }
            InputEvent::PointerCancel { pointer_id }
                if self.active_pointer_id == Some(*pointer_id) =>
            {
                self.active_pointer_id = None;
                self.press_started = None;
                self.long_press_fired = false;
                if let Some(i) = self.pressed_idx.take() {
                    self.repaint_single_tile(ctx, i);
                }
                self.scroller.on_drag_cancel();
                ctx.set_animating(self.scroller.is_moving());
                (true, TileGridEvent::None)
            }
            InputEvent::KeyDown { key, .. } => {
                let dv = match key {
                    Key::Right => Some(1600.0),
                    Key::Left => Some(-1600.0),
                    Key::PageDown => Some(3600.0),
                    Key::PageUp => Some(-3600.0),
                    Key::Home => Some(-6000.0),
                    Key::End => Some(6000.0),
                    _ => None,
                };
                if let Some(v) = dv {
                    self.scroller.add_velocity(v);
                    ctx.set_animating(true);
                    return (true, TileGridEvent::None);
                }
                (false, TileGridEvent::None)
            }
            _ => (false, TileGridEvent::None),
        }
    }

    fn total_cols(&self) -> usize {
        self.items.len().div_ceil(self.rows.max(1))
    }

    fn total_chunks(&self) -> usize {
        self.total_cols().div_ceil(COLS_PER_CHUNK)
    }

    fn total_content_width(&self) -> f32 {
        let cols = self.total_cols();
        if cols == 0 {
            self.bounds.width
        } else {
            let tiles_w = cols as f32 * TILE_WIDTH + cols.saturating_sub(1) as f32 * TILE_GAP_X;
            (self.left_padding + tiles_w + self.right_padding).max(self.bounds.width)
        }
    }

    fn recalc_scroll_bounds(&mut self) {
        let max_off = (self.total_content_width() - self.bounds.width).max(0.0);
        self.scroller.set_max_offset(max_off);
    }

    fn check_load_more(&mut self) -> bool {
        if !self.has_more || self.loading_more || self.bounds.width <= 0.0 {
            return false;
        }
        let max_off = self.scroller.max_offset_x();
        let off = self.scroller.offset_x();
        if max_off > 0.0 && off > 40.0 && off >= max_off - self.bounds.width * 0.9 {
            self.loading_more = true;
            return true;
        }
        false
    }

    fn hit_test(&self, pos: Point) -> Option<usize> {
        if !self.bounds.contains(pos) || self.items.is_empty() {
            return None;
        }
        let gx = (pos.x - self.bounds.x) + self.scroller.offset_x() - self.left_padding;
        let gy = pos.y - self.bounds.y;
        if gx < 0.0 || gy < 0.0 {
            return None;
        }
        let col = (gx / COL_PITCH_X).floor() as usize;
        let in_col = gx - col as f32 * COL_PITCH_X;
        let row = (gy / ROW_PITCH_Y).floor() as usize;
        let in_row = gy - row as f32 * ROW_PITCH_Y;
        if row >= self.rows || in_col > TILE_WIDTH || in_row > TILE_HEIGHT {
            return None;
        }
        let idx = col * self.rows + row;
        if idx < self.items.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn thumb_pixel_size(dpi_scale: f32) -> (u32, u32) {
        (
            (TILE_WIDTH * dpi_scale).round().clamp(16.0, 1024.0) as u32,
            (TILE_THUMB_HEIGHT * dpi_scale).round().clamp(9.0, 576.0) as u32,
        )
    }

    /// Синхронизирует пул поверхностей DirectComposition и обновляет смещения `SetOffsetX2`.
    pub fn sync_visuals(&mut self, ctx: &mut PageContext<'_>) {
        if self.bounds.is_empty() {
            return;
        }
        let theme = *ctx.theme();
        let content_origin_y = ctx.content_origin_y();
        let images = std::sync::Arc::clone(ctx.images);
        let gfx = ctx.graphics_mut();
        let dpi = gfx.dpi;
        let dpi_scale = gfx.dpi_scale();

        let needs_rebuild = match &self.visuals {
            None => true,
            Some(v) => {
                v.generation != gfx.generation
                    || v.dpi != dpi
                    || v.theme_mode != theme.mode
                    || v.accent != theme.accent_choice
                    || v.rows != self.rows
            }
        };

        if needs_rebuild {
            match build_grid_visual_tree(gfx, &theme, self.rows) {
                Ok(tree) => self.visuals = Some(tree),
                Err(e) => {
                    platform::logging::warn(&format!("HorizontalTileGrid init failed: {e}"));
                    return;
                }
            }
        }

        let total_w = self.total_content_width().max(self.bounds.width);
        let total_chunks = self.total_chunks();

        let Some(tree) = &mut self.visuals else {
            return;
        };

        if !tree.mounted {
            // SAFETY: монтируем `viewport_visual` в `page_content_visual` активной страницы.
            unsafe {
                let _ = gfx
                    .page_content_visual
                    .AddVisual(&tree.viewport_visual, false, None);
            }
            tree.mounted = true;
            gfx.dcomp_dirty = true;
        }

        // Обновляем область клиппирования и позицию индикатора прокрутки.
        let vp_x = (self.bounds.x * dpi_scale).round();
        let vp_y = ((content_origin_y + self.bounds.y) * dpi_scale).round();
        let vp_w = (self.bounds.width * dpi_scale).round().max(1.0);
        let vp_h = (self.bounds.height * dpi_scale).round().max(1.0);
        let clip_rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: vp_w,
            bottom: vp_h,
        };

        let scroll_x = self.scroller.offset_x();
        let track_left_dip = self.left_padding.min(self.bounds.width * 0.2);
        let track_right_dip = (self.bounds.width - self.right_padding.min(self.bounds.width * 0.2))
            .max(track_left_dip + 100.0);
        let track_w_px = ((track_right_dip - track_left_dip) * dpi_scale).max(16.0);
        let track_y_px = ((self.bounds.height - 10.0) * dpi_scale).max(0.0);
        let ratio = (self.bounds.width / total_w).clamp(0.06, 1.0);
        let thumb_w_px = (track_w_px * ratio).max(16.0);
        let progress = (scroll_x / self.scroller.max_offset_x().max(1.0)).clamp(0.0, 1.0);
        let thumb_x_px = track_left_dip * dpi_scale + (track_w_px - thumb_w_px) * progress;

        let track_scale = Matrix3x2 {
            M11: track_w_px / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        };
        let thumb_scale = Matrix3x2 {
            M11: thumb_w_px / 64.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 0.0,
            M32: 0.0,
        };

        let has_scroll = self.scroller.max_offset_x() > 1.0;
        let bar_y_px = if has_scroll {
            track_y_px.round()
        } else {
            -100_000.0
        };

        // SAFETY: обновляем только трансформации и смещения DirectComposition (0.06–0.3 мс/кадр).
        unsafe {
            let _ = tree.viewport_visual.SetOffsetX2(vp_x);
            let _ = tree.viewport_visual.SetOffsetY2(vp_y);
            let _ = tree.viewport_visual.SetClip2(&clip_rect);
            let _ = tree
                .scroll_visual
                .SetOffsetX2((-scroll_x * dpi_scale).floor());
            let _ = tree
                .track_visual
                .SetOffsetX2((track_left_dip * dpi_scale).round());
            let _ = tree.track_visual.SetOffsetY2(bar_y_px);
            let _ = tree.track_visual.SetTransform2(&track_scale);
            let _ = tree.thumb_visual.SetOffsetX2(thumb_x_px.round());
            let _ = tree.thumb_visual.SetOffsetY2(bar_y_px);
            let _ = tree.thumb_visual.SetTransform2(&thumb_scale);
        }

        // Вычисляем диапазон чанков, которые должны находиться в пуле (видимые + предзагрузка ±1..2).
        if total_chunks == 0 {
            for slot in &mut tree.slots {
                slot.assigned_chunk = None;
                // SAFETY: убираем неиспользуемый визуал за пределы клипа `viewport_visual`.
                unsafe {
                    let _ = slot.visual.SetOffsetY2(-100_000.0);
                }
            }
            gfx.dcomp_dirty = true;
            return;
        }
        let vis_left = (scroll_x - self.left_padding).max(0.0);
        let vis_right = (scroll_x + self.bounds.width - self.left_padding).max(0.0);
        let first_vis = (vis_left / CHUNK_PITCH_X).floor() as usize;
        let last_vis = (vis_right / CHUNK_PITCH_X).floor() as usize;
        let want_start = first_vis.saturating_sub(1).min(total_chunks - 1);
        let want_end = (last_vis + 2)
            .min(total_chunks - 1)
            .min(want_start + MAX_CHUNK_POOL - 1);
        let center_chunk = (first_vis + last_vis) / 2;

        let (tw, th) = Self::thumb_pixel_size(dpi_scale);

        for chunk_idx in want_start..=want_end {
            if tree
                .slots
                .iter()
                .any(|s| s.assigned_chunk == Some(chunk_idx))
            {
                continue;
            }
            // Ищем свободный слот либо переиспользуем самый далёкий от центра экрана слот.
            let slot_idx =
                if let Some(free) = tree.slots.iter().position(|s| s.assigned_chunk.is_none()) {
                    free
                } else if tree.slots.len() < MAX_CHUNK_POOL {
                    let grid_h_dip = self.rows as f32 * TILE_HEIGHT
                        + self.rows.saturating_sub(1) as f32 * TILE_GAP_Y;
                    let surf_w = (CHUNK_CONTENT_W * dpi_scale).round().max(1.0) as u32;
                    let surf_h = (grid_h_dip * dpi_scale).round().max(1.0) as u32;
                    let Ok(surface) = gfx.create_surface(surf_w, surf_h) else {
                        break;
                    };
                    // SAFETY: создаём дочерний визуал для чанка и добавляем в `scroll_visual`.
                    let Ok(visual) = (unsafe { gfx.dcomp_device.CreateVisual() }) else {
                        break;
                    };
                    unsafe {
                        let _ = visual.SetBitmapInterpolationMode(
                            DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        );
                        let _ = visual.SetContent(&surface);
                        let _ = tree.scroll_visual.AddVisual(&visual, false, None);
                    }
                    tree.slots.push(ChunkSlot {
                        visual,
                        surface,
                        assigned_chunk: None,
                    });
                    tree.slots.len() - 1
                } else {
                    // Вытесняем слот, наиболее удалённый от текущей видимой области.
                    let Some((far_idx, _)) = tree.slots.iter().enumerate().max_by_key(|(_, s)| {
                        s.assigned_chunk
                            .map(|c| c.abs_diff(center_chunk))
                            .unwrap_or(usize::MAX)
                    }) else {
                        break;
                    };
                    far_idx
                };

            let world_x_dip = self.left_padding + chunk_idx as f32 * CHUNK_PITCH_X;
            let slot = &mut tree.slots[slot_idx];
            slot.assigned_chunk = Some(chunk_idx);
            // SAFETY: позиционируем визуал чанка по горизонтали.
            unsafe {
                let _ = slot.visual.SetOffsetX2((world_x_dip * dpi_scale).round());
                let _ = slot.visual.SetOffsetY2(0.0);
            }
            let painted_thumbs = paint_entire_chunk(
                gfx,
                &slot.surface,
                &theme,
                &images,
                &self.items,
                chunk_idx,
                self.rows,
                tw,
                th,
                self.hovered_idx,
                self.pressed_idx,
            );
            self.thumbnails_painted += painted_thumbs;
        }

        // Скрываем слоты, которые не назначены текущему диапазону (например, после нового более короткого поиска).
        for slot in &mut tree.slots {
            if slot.assigned_chunk.is_none_or(|c| c >= total_chunks) {
                slot.assigned_chunk = None;
                // SAFETY: убираем неиспользуемый визуал за пределы клипа `viewport_visual`.
                unsafe {
                    let _ = slot.visual.SetOffsetY2(-100_000.0);
                }
            }
        }

        gfx.dcomp_dirty = true;
    }

    fn drain_pending_images(&mut self, ctx: &mut PageContext<'_>, max_count: usize) -> usize {
        if self.pending_images.is_empty() || self.visuals.is_none() {
            return 0;
        }
        let theme = *ctx.theme();
        let images = std::sync::Arc::clone(ctx.images);
        let gfx = ctx.graphics_mut();
        let dpi_scale = gfx.dpi_scale();
        let (tw, th) = Self::thumb_pixel_size(dpi_scale);

        let mut uploaded = 0usize;
        while uploaded < max_count {
            let Some(key) = self.pending_images.pop_front() else {
                break;
            };
            let Some(bmp) = images.get(&key) else {
                continue;
            };
            let Some(tree) = &self.visuals else {
                break;
            };

            let tiles_per_chunk = COLS_PER_CHUNK * self.rows;
            for slot in &tree.slots {
                let Some(chunk_idx) = slot.assigned_chunk else {
                    continue;
                };
                let base_idx = chunk_idx * tiles_per_chunk;
                let end_idx = (base_idx + tiles_per_chunk).min(self.items.len());
                for tile_idx in base_idx..end_idx {
                    if self.items[tile_idx].image_key(tw, th) == key {
                        let local = tile_idx - base_idx;
                        let col = local / self.rows;
                        let row = local % self.rows;
                        let lx = col as f32 * COL_PITCH_X;
                        let ly = row as f32 * ROW_PITCH_Y;
                        let update_rect =
                            Rect::new(lx, ly, TILE_WIDTH, TILE_HEIGHT).to_physical_rect(dpi_scale);
                        let tile = &self.items[tile_idx];
                        let hovered = self.hovered_idx == Some(tile_idx);
                        let pressed = self.pressed_idx == Some(tile_idx);
                        if gfx
                            .draw_surface(
                                &slot.surface,
                                Some(&update_rect),
                                gfx.dpi as f32,
                                |d2d, brush, typo| {
                                    // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                                    unsafe {
                                        draw_tile_retained(
                                            d2d,
                                            brush,
                                            typo,
                                            &theme,
                                            lx,
                                            ly,
                                            tile,
                                            Some(&bmp),
                                            hovered,
                                            pressed,
                                        );
                                    }
                                },
                            )
                            .is_ok()
                        {
                            self.thumbnails_painted += 1;
                            uploaded += 1;
                            gfx.dcomp_dirty = true;
                        }
                    }
                }
            }
        }
        uploaded
    }

    fn repaint_single_tile(&self, ctx: &mut PageContext<'_>, tile_idx: usize) {
        let Some(tile) = self.items.get(tile_idx) else {
            return;
        };
        let Some(tree) = &self.visuals else {
            return;
        };
        let tiles_per_chunk = COLS_PER_CHUNK * self.rows;
        let chunk_idx = tile_idx / tiles_per_chunk;
        let Some(slot) = tree
            .slots
            .iter()
            .find(|s| s.assigned_chunk == Some(chunk_idx))
        else {
            return;
        };

        let theme = *ctx.theme();
        let images = std::sync::Arc::clone(ctx.images);
        let gfx = ctx.graphics_mut();
        let dpi_scale = gfx.dpi_scale();
        let (tw, th) = Self::thumb_pixel_size(dpi_scale);
        let bmp = images.get(&tile.image_key(tw, th));

        let local = tile_idx - chunk_idx * tiles_per_chunk;
        let col = local / self.rows;
        let row = local % self.rows;
        let lx = col as f32 * COL_PITCH_X;
        let ly = row as f32 * ROW_PITCH_Y;
        let update_rect = Rect::new(lx, ly, TILE_WIDTH, TILE_HEIGHT).to_physical_rect(dpi_scale);
        let hovered = self.hovered_idx == Some(tile_idx);
        let pressed = self.pressed_idx == Some(tile_idx);

        let _ = gfx.draw_surface(
            &slot.surface,
            Some(&update_rect),
            gfx.dpi as f32,
            |d2d, brush, typo| {
                // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
                unsafe {
                    draw_tile_retained(
                        d2d,
                        brush,
                        typo,
                        &theme,
                        lx,
                        ly,
                        tile,
                        bmp.as_deref(),
                        hovered,
                        pressed,
                    );
                }
            },
        );
        gfx.dcomp_dirty = true;
    }
}

impl Default for HorizontalTileGrid {
    fn default() -> Self {
        Self::new()
    }
}

fn build_grid_visual_tree(
    gfx: &GraphicsStack,
    theme: &Theme,
    rows: usize,
) -> Result<GridVisualTree, String> {
    let track_surface = gfx.create_surface(64, SCROLLBAR_H as u32)?;
    let track_color = theme.scrollbar_track;
    gfx.draw_surface(&track_surface, None, 96.0, |d2d, _, _| {
        // SAFETY: контекст активен.
        unsafe { d2d.Clear(Some(&track_color.to_d2d())) };
    })?;

    let thumb_surface = gfx.create_surface(64, SCROLLBAR_H as u32)?;
    let thumb_color = theme.accent;
    gfx.draw_surface(&thumb_surface, None, 96.0, |d2d, _, _| {
        // SAFETY: контекст активен.
        unsafe { d2d.Clear(Some(&thumb_color.to_d2d())) };
    })?;

    // SAFETY: создаём визуалы DirectComposition на том же `dcomp_device`.
    let (viewport_visual, scroll_visual, track_visual, thumb_visual) = unsafe {
        let vp = gfx
            .dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual(grid vp) failed: {e}"))?;
        let scroll = gfx
            .dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual(grid scroll) failed: {e}"))?;
        let trk = gfx
            .dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual(grid track) failed: {e}"))?;
        let thm = gfx
            .dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual(grid thumb) failed: {e}"))?;
        trk.SetContent(&track_surface)
            .map_err(|e| format!("SetContent(grid track) failed: {e}"))?;
        thm.SetContent(&thumb_surface)
            .map_err(|e| format!("SetContent(grid thumb) failed: {e}"))?;
        vp.AddVisual(&scroll, false, None)
            .map_err(|e| format!("AddVisual(grid scroll) failed: {e}"))?;
        vp.AddVisual(&trk, false, None)
            .map_err(|e| format!("AddVisual(grid track) failed: {e}"))?;
        vp.AddVisual(&thm, false, None)
            .map_err(|e| format!("AddVisual(grid thumb) failed: {e}"))?;
        (vp, scroll, trk, thm)
    };

    Ok(GridVisualTree {
        generation: gfx.generation,
        dpi: gfx.dpi,
        theme_mode: theme.mode,
        accent: theme.accent_choice,
        rows,
        viewport_visual,
        scroll_visual,
        track_visual,
        _track_surface: track_surface,
        thumb_visual,
        _thumb_surface: thumb_surface,
        slots: Vec::with_capacity(MAX_CHUNK_POOL),
        mounted: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn paint_entire_chunk(
    gfx: &GraphicsStack,
    surface: &IDCompositionSurface,
    theme: &Theme,
    images: &ImageCache,
    items: &[VideoTileData],
    chunk_idx: usize,
    rows: usize,
    thumb_w: u32,
    thumb_h: u32,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
) -> usize {
    let tiles_per_chunk = COLS_PER_CHUNK * rows;
    let base = chunk_idx * tiles_per_chunk;
    let end = (base + tiles_per_chunk).min(items.len());
    let mut painted_thumbs = 0usize;

    // Запрашиваем миниатюры из `ImageCache` (неблокирующе: готовые — сразу в `bitmaps`, остальные — в фоновую очередь).
    let mut bitmaps = Vec::with_capacity(end.saturating_sub(base));
    for item in &items[base..end] {
        let bmp = images.request(item.image_key(thumb_w, thumb_h));
        if bmp.is_some() {
            painted_thumbs += 1;
        }
        bitmaps.push(bmp);
    }

    let bg = theme.background;
    let _ = gfx.draw_surface(surface, None, gfx.dpi as f32, |d2d, brush, typo| {
        // SAFETY: контекст активен внутри `BeginDraw`/`EndDraw`.
        unsafe {
            d2d.Clear(Some(&bg.to_d2d()));
            for (local, item) in items[base..end].iter().enumerate() {
                let global_idx = base + local;
                let col = local / rows;
                let row = local % rows;
                let x = col as f32 * COL_PITCH_X;
                let y = row as f32 * ROW_PITCH_Y;
                draw_tile_retained(
                    d2d,
                    brush,
                    typo,
                    theme,
                    x,
                    y,
                    item,
                    bitmaps[local].as_deref(),
                    hovered_idx == Some(global_idx),
                    pressed_idx == Some(global_idx),
                );
            }
        }
    });

    painted_thumbs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_dimensions_always_fit_d3d_9_3_limit_even_at_200_dpi() {
        let dpi_200 = 2.0f32;
        assert!((CHUNK_CONTENT_W * dpi_200) <= 4096.0);
        let three_rows_h = 3.0 * TILE_HEIGHT + 2.0 * TILE_GAP_Y;
        assert!((three_rows_h * dpi_200) <= 4096.0);
    }

    #[test]
    fn computes_200_tile_grid_layout_and_hit_testing() {
        let mut grid = HorizontalTileGrid::new();
        grid.bounds = Rect::new(0.0, 100.0, 1366.0, 520.0);
        let items: Vec<VideoTileData> = (0..200)
            .map(|i| {
                VideoTileData::from_youtube_id(
                    "QazQbr7aFWo",
                    format!("Video #{i}"),
                    "Channel",
                    "10K views",
                    "12:00",
                )
            })
            .collect();
        grid.set_items(items, true);
        assert_eq!(grid.total_cols(), 100);
        assert_eq!(grid.total_chunks(), 25);
        assert!(grid.scroller.max_offset_x() > 28_000.0);

        // Попадание в плитку 0 (col=0, row=0) и плитку 1 (col=0, row=1).
        assert_eq!(grid.hit_test(Point::new(140.0, 120.0)), Some(0));
        assert_eq!(
            grid.hit_test(Point::new(140.0, 100.0 + ROW_PITCH_Y + 20.0)),
            Some(1)
        );
        // Попадание в плитку 2 (col=1, row=0).
        assert_eq!(
            grid.hit_test(Point::new(120.0 + COL_PITCH_X + 10.0, 120.0)),
            Some(2)
        );
        // Попадание в зазор между колонками -> None.
        assert_eq!(
            grid.hit_test(Point::new(120.0 + TILE_WIDTH + 10.0, 120.0)),
            None
        );
    }
}
