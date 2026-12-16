//! Вспомогательные функции DeArrow для плиток и списков (задача 5.1):
//! - запросы `services::request_dearrow_batch` только по видимым плиткам (кэш на сессию, ≤ 4 одновременно);
//! - применение пришедших `BrandingReady` и синхронизация при возврате из «Настроек»;
//! - подсказка с исходным названием YouTube по наведению или долгому нажатию.

use metro_ui::widgets::{HorizontalTileGrid, VerticalList, VideoTileData};
use metro_ui::{Color, PageContext, Rect, RenderContext, Size, TextAlign, TextStyle};
use yt_core::VideoCard;

use crate::services::{self, BrandingReady};

/// Возвращает исходное название YouTube, если для плитки `idx` сейчас отображается замена DeArrow.
pub fn original_title_if_replaced<'a>(
    cards: &'a [VideoCard],
    tiles: &[VideoTileData],
    idx: usize,
) -> Option<&'a str> {
    if !services::settings().dearrow_titles {
        return None;
    }
    let card = cards.get(idx)?;
    let tile = tiles.get(idx)?;
    if !card.title.is_empty() && tile.title != card.title {
        Some(card.title.as_str())
    } else {
        None
    }
}

/// Запрашивает DeArrow для видимых плиток горизонтальной сетки (с небольшим запасом по краю).
pub fn request_visible_grid(ctx: &PageContext<'_>, grid: &HorizontalTileGrid) {
    if !services::settings().dearrow_titles || grid.is_empty() {
        return;
    }
    let range = grid.visible_index_range();
    if range.is_empty() {
        return;
    }
    let ids: Vec<String> = grid.items()[range]
        .iter()
        .map(|t| t.id.clone())
        .filter(|id| !id.is_empty())
        .collect();
    services::request_dearrow_batch(ctx, &ids);
}

/// Запрашивает DeArrow для видимых строк вертикального списка видео.
pub fn request_visible_list(ctx: &PageContext<'_>, list: &VerticalList<VideoTileData>) {
    if !services::settings().dearrow_titles || list.is_empty() {
        return;
    }
    let range = list.visible_index_range();
    if range.is_empty() {
        return;
    }
    let ids: Vec<String> = list.items()[range]
        .iter()
        .map(|t| t.id.clone())
        .filter(|id| !id.is_empty())
        .collect();
    services::request_dearrow_batch(ctx, &ids);
}

/// Применяет пришедшее название DeArrow ко всем совпадающим плиткам в `HorizontalTileGrid`.
pub fn apply_to_grid(
    ctx: &mut PageContext<'_>,
    grid: &mut HorizontalTileGrid,
    ready: &BrandingReady,
) -> bool {
    if !services::settings().dearrow_titles {
        return false;
    }
    let mut changed = false;
    let count = grid.len();
    for idx in 0..count {
        if grid.items()[idx].id == ready.video_id
            && grid.update_title(ctx, idx, ready.title.clone())
        {
            changed = true;
        }
    }
    if changed {
        ctx.request_dcomp_commit();
    }
    changed
}

/// Применяет пришедшее название DeArrow ко всем совпадающим строкам `VerticalList<VideoTileData>`.
pub fn apply_to_list(list: &mut VerticalList<VideoTileData>, ready: &BrandingReady) -> bool {
    if !services::settings().dearrow_titles {
        return false;
    }
    let mut changed = false;
    for tile in list.items_mut() {
        if tile.id == ready.video_id && tile.title != ready.title {
            tile.title = ready.title.clone();
            changed = true;
        }
    }
    changed
}

/// Синхронизирует названия всех плиток `HorizontalTileGrid` с текущей настройкой `dearrow_titles`
/// и кэшем сессии (вызывать при `on_enter` после возможного визита в «Настройки»).
pub fn sync_grid_titles(
    ctx: &mut PageContext<'_>,
    cards: &[VideoCard],
    grid: &mut HorizontalTileGrid,
) {
    let count = cards.len().min(grid.len());
    let mut changed = false;
    for (idx, card) in cards.iter().enumerate().take(count) {
        let want = services::dearrow_display_title(&card.id, &card.title);
        if grid.update_title(ctx, idx, want) {
            changed = true;
        }
    }
    if changed {
        ctx.request_dcomp_commit();
    }
    request_visible_grid(ctx, grid);
}

/// Синхронизирует названия всех строк `VerticalList<VideoTileData>` с текущей настройкой `dearrow_titles`
/// и кэшем сессии.
pub fn sync_list_titles(
    ctx: &mut PageContext<'_>,
    cards: &[VideoCard],
    list: &mut VerticalList<VideoTileData>,
) -> bool {
    let mut changed = false;
    for (tile, card) in list.items_mut().iter_mut().zip(cards.iter()) {
        let want = services::dearrow_display_title(&card.id, &card.title);
        if tile.title != want {
            tile.title = want;
            changed = true;
        }
    }
    request_visible_list(ctx, list);
    changed
}

/// Показывает тост с исходным названием YouTube при долгом нажатии на плитку с заменой DeArrow.
pub fn show_original_toast(ctx: &mut PageContext<'_>, original_title: &str) {
    let prefix = ctx.strings().dearrow_original_prefix;
    ctx.show_toast(format!("{prefix} {original_title}"));
}

/// Рисует всплывающую подсказку «Исходное название: …» рядом с прямоугольником `anchor`
/// (в пределах клиентской области страницы `page_size`).
pub fn render_original_tooltip(
    ctx: &mut RenderContext<'_>,
    anchor: Rect,
    page_size: Size,
    prefix: &str,
    original_title: &str,
) {
    if original_title.is_empty() || page_size.width < 120.0 || page_size.height < 60.0 {
        return;
    }
    let theme = *ctx.theme();
    let full = format!("{prefix} {original_title}");
    let max_w = (page_size.width - 32.0).clamp(200.0, 440.0);
    let pad_x = 12.0;
    let pad_y = 8.0;
    let measured = ctx.measure_text(&full, max_w - pad_x * 2.0, TextStyle::Small, true);
    let tip_w = (measured.width + pad_x * 2.0 + 4.0).clamp(180.0, max_w);
    let tip_h = (measured.height + pad_y * 2.0).clamp(32.0, 96.0);

    // По умолчанию размещаем чуть выше или ниже `anchor`, чтобы не перекрывать заголовок.
    let tip_x = anchor
        .x
        .clamp(12.0, (page_size.width - tip_w - 12.0).max(12.0));
    let above_y = anchor.y - tip_h - 6.0;
    let below_y = anchor.bottom() + 6.0;
    let tip_y = if above_y >= 8.0 {
        above_y
    } else if below_y + tip_h <= page_size.height - 8.0 {
        below_y
    } else {
        (page_size.height - tip_h - 8.0).max(8.0)
    };

    let rect = Rect::new(tip_x, tip_y, tip_w, tip_h);
    ctx.fill_rect(rect, Color::from_rgba_u8(18, 18, 18, 242));
    ctx.fill_rect(Rect::new(rect.x, rect.y, 3.0, rect.height), theme.accent);
    ctx.stroke_rect(rect, theme.border_strong, 1.0);
    ctx.draw_text(
        &full,
        Rect::new(
            rect.x + pad_x,
            rect.y + pad_y,
            (rect.width - pad_x * 2.0).max(40.0),
            (rect.height - pad_y * 2.0).max(16.0),
        ),
        TextStyle::Small,
        Color::WHITE,
        TextAlign::Leading,
        true,
    );
}
