//! Модель данных и отрисовка плитки видео (16:9 миниатюра, длительность, название в 2 строки,
//! канал и просмотры) — используется в `HorizontalTileGrid` и `VerticalList`.

use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_CLIP,
};

use crate::graphics::{draw_decoded_bitmap_fast, RenderContext, TypographyCache};
use crate::images::{youtube_thumb_url, ImageKey};
use crate::types::{Rect, TextAlign, TextStyle, Theme};
use crate::wic::DecodedBitmap;

/// Стандартные логические размеры плитки в горизонтальной сетке (DIP, 100% DPI).
pub const TILE_WIDTH: f32 = 280.0;
pub const TILE_THUMB_HEIGHT: f32 = 158.0;
pub const TILE_TEXT_HEIGHT: f32 = 66.0;
pub const TILE_HEIGHT: f32 = TILE_THUMB_HEIGHT + TILE_TEXT_HEIGHT;

/// Данные одной карточки видео для `HorizontalTileGrid` и `VerticalList`.
#[derive(Debug, Clone, Default)]
pub struct VideoTileData {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub meta_line: String,
    pub duration: String,
    pub thumbnail_url: String,
    /// Доля просмотренного `0.0..=1.0` для полоски прогресса на миниатюре (история, 1.B3).
    pub progress: Option<f32>,
}

impl VideoTileData {
    /// Создаёт карточку видео YouTube, автоматически формируя JPEG-URL `mqdefault.jpg` (PLAN §4.4).
    pub fn from_youtube_id(
        id: impl Into<String>,
        title: impl Into<String>,
        channel: impl Into<String>,
        meta_line: impl Into<String>,
        duration: impl Into<String>,
    ) -> Self {
        let id_str = id.into();
        let thumbnail_url = youtube_thumb_url(&id_str, false);
        Self {
            id: id_str,
            title: title.into(),
            channel: channel.into(),
            meta_line: meta_line.into(),
            duration: duration.into(),
            thumbnail_url,
            progress: None,
        }
    }

    /// Устанавливает долю просмотренного (`> 0.0`) для отображения полоски прогресса.
    pub fn with_progress(mut self, progress: f32) -> Self {
        self.progress = if progress > 0.005 {
            Some(progress.clamp(0.0, 1.0))
        } else {
            None
        };
        self
    }

    pub fn image_key(&self, width: u32, height: u32) -> ImageKey {
        ImageKey::new(self.thumbnail_url.clone(), width, height)
    }

    pub fn subtitle_text(&self) -> String {
        if self.meta_line.is_empty() {
            self.channel.clone()
        } else if self.channel.is_empty() {
            self.meta_line.clone()
        } else {
            format!("{} · {}", self.channel, self.meta_line)
        }
    }
}

/// Отрисовывает одну плитку видео внутри retained-поверхности `IDCompositionSurface` (для `HorizontalTileGrid`).
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_tile_retained(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    typo: &TypographyCache,
    theme: &Theme,
    x: f32,
    y: f32,
    tile: &VideoTileData,
    thumb: Option<&DecodedBitmap>,
    hovered: bool,
    pressed: bool,
) {
    let inset = if pressed && !theme.reduced_motion {
        4.0
    } else {
        0.0
    };
    let rx = x + inset;
    let ry = y + inset;
    let rw = TILE_WIDTH - inset * 2.0;
    let rh = TILE_HEIGHT - inset * 2.0;
    let thumb_h = TILE_THUMB_HEIGHT * (rw / TILE_WIDTH);

    // Очистка внешнего зазора цветом фона, чтобы при сжатии плитки не оставалось следов.
    brush.SetColor(&theme.background.to_d2d());
    ctx.FillRectangle(
        &D2D_RECT_F {
            left: x,
            top: y,
            right: x + TILE_WIDTH,
            bottom: y + TILE_HEIGHT,
        },
        brush,
    );

    let card_color = if hovered {
        theme.card_hover
    } else {
        theme.card
    };
    brush.SetColor(&card_color.to_d2d());
    ctx.FillRectangle(
        &D2D_RECT_F {
            left: rx,
            top: ry,
            right: rx + rw,
            bottom: ry + rh,
        },
        brush,
    );

    let thumb_rect = D2D_RECT_F {
        left: rx,
        top: ry,
        right: rx + rw,
        bottom: ry + thumb_h,
    };
    if let Some(bmp) = thumb {
        draw_decoded_bitmap_fast(ctx, thumb_rect, bmp);
    } else {
        brush.SetColor(&theme.placeholder.to_d2d());
        ctx.FillRectangle(&thumb_rect, brush);
    }

    // Полоска прогресса просмотра вдоль нижнего края миниатюры (история, 1.B3).
    let has_progress = tile.progress.is_some_and(|p| p > 0.0);
    if let Some(p) = tile.progress.filter(|&p| p > 0.0) {
        let bar_h = 4.0;
        let bar_top = thumb_rect.bottom - bar_h;
        brush.SetColor(&crate::types::Color::from_rgba_u8(0, 0, 0, 160).to_d2d());
        ctx.FillRectangle(
            &D2D_RECT_F {
                left: thumb_rect.left,
                top: bar_top,
                right: thumb_rect.right,
                bottom: thumb_rect.bottom,
            },
            brush,
        );
        let fill_w = (thumb_rect.right - thumb_rect.left) * p.clamp(0.0, 1.0);
        brush.SetColor(&theme.accent.to_d2d());
        ctx.FillRectangle(
            &D2D_RECT_F {
                left: thumb_rect.left,
                top: bar_top,
                right: thumb_rect.left + fill_w.max(3.0),
                bottom: thumb_rect.bottom,
            },
            brush,
        );
    }

    // Бейдж длительности в правом нижнем углу миниатюры.
    if !tile.duration.is_empty() {
        let badge_w = (tile.duration.len() as f32 * 6.5 + 10.0).clamp(32.0, 68.0);
        let badge_lift = if has_progress { 5.0 } else { 0.0 };
        let badge_rect = D2D_RECT_F {
            left: thumb_rect.right - badge_w - 6.0,
            top: thumb_rect.bottom - 22.0 - badge_lift,
            right: thumb_rect.right - 6.0,
            bottom: thumb_rect.bottom - 5.0 - badge_lift,
        };
        brush.SetColor(&theme.badge_bg.to_d2d());
        ctx.FillRectangle(&badge_rect, brush);
        if let Ok(layout) = typo.create_layout(
            &tile.duration,
            TextStyle::Badge,
            badge_w - 4.0,
            16.0,
            TextAlign::Center,
            false,
        ) {
            brush.SetColor(&crate::types::Color::WHITE.to_d2d());
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: badge_rect.left + 2.0,
                    y: badge_rect.top + 1.0,
                },
                &layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    // Название видео (до 2 строк с многоточием).
    if let Ok(title_layout) = typo.create_layout(
        &tile.title,
        TextStyle::Body,
        (rw - 16.0).max(20.0),
        38.0,
        TextAlign::Leading,
        true,
    ) {
        brush.SetColor(&theme.text_primary.to_d2d());
        ctx.DrawTextLayout(
            D2D_POINT_2F {
                x: rx + 8.0,
                y: ry + thumb_h + 6.0,
            },
            &title_layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    }

    // Канал и просмотры (1 строка).
    let sub = tile.subtitle_text();
    if let Ok(sub_layout) = typo.create_layout(
        &sub,
        TextStyle::Small,
        (rw - 16.0).max(20.0),
        18.0,
        TextAlign::Leading,
        false,
    ) {
        brush.SetColor(&theme.text_secondary.to_d2d());
        ctx.DrawTextLayout(
            D2D_POINT_2F {
                x: rx + 8.0,
                y: ry + thumb_h + 45.0,
            },
            &sub_layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    }

    // Рамка наведения/нажатия Metro.
    if hovered || pressed {
        let stroke = if pressed {
            theme.accent
        } else {
            theme.border_strong
        };
        brush.SetColor(&stroke.to_d2d());
        ctx.DrawRectangle(
            &D2D_RECT_F {
                left: rx + 1.0,
                top: ry + 1.0,
                right: rx + rw - 1.0,
                bottom: ry + rh - 1.0,
            },
            brush,
            2.0,
            None,
        );
    }
}

/// Рисует компактную строку видео (миниатюра слева 16:9, название в 2 строки и канал справа)
/// для вертикальных списков: колонка «Далее» на странице видео (A3) и плейлисты (B3).
pub fn draw_compact_video_row(
    ctx: &mut RenderContext<'_>,
    rect: Rect,
    tile: &VideoTileData,
    hovered: bool,
    pressed: bool,
) {
    let theme = *ctx.theme();
    let bg = if pressed {
        theme.accent.with_alpha(0.28)
    } else if hovered {
        theme.card_hover
    } else {
        theme.card
    };
    ctx.fill_rect(rect, bg);
    if hovered || pressed {
        ctx.stroke_rect(rect, if pressed { theme.accent } else { theme.border }, 1.5);
    }

    let pad = 8.0;
    let thumb_h = (rect.height - pad * 2.0).max(36.0);
    let thumb_w = (thumb_h * 16.0 / 9.0).min(rect.width * 0.44);
    let thumb_rect = Rect::new(rect.x + pad, rect.y + pad, thumb_w, thumb_h);

    let key = tile.image_key(
        (thumb_w * ctx.dpi_scale()).round().max(16.0) as u32,
        (thumb_h * ctx.dpi_scale()).round().max(9.0) as u32,
    );
    if !ctx.draw_image(thumb_rect, &key) {
        ctx.fill_rect(thumb_rect, theme.placeholder);
    }

    let has_progress = tile.progress.is_some_and(|p| p > 0.0);
    if let Some(p) = tile.progress.filter(|&p| p > 0.0) {
        let bar_h = 3.5;
        let bar_rect = Rect::new(
            thumb_rect.x,
            thumb_rect.bottom() - bar_h,
            thumb_rect.width,
            bar_h,
        );
        ctx.fill_rect(bar_rect, crate::types::Color::from_rgba_u8(0, 0, 0, 160));
        ctx.fill_rect(
            Rect::new(
                bar_rect.x,
                bar_rect.y,
                (bar_rect.width * p.clamp(0.0, 1.0)).max(3.0),
                bar_rect.height,
            ),
            theme.accent,
        );
    }

    if !tile.duration.is_empty() {
        let bw = (tile.duration.len() as f32 * 6.0 + 10.0).clamp(30.0, 62.0);
        let lift = if has_progress { 4.5 } else { 0.0 };
        let br = Rect::new(
            thumb_rect.right() - bw - 4.0,
            thumb_rect.bottom() - 19.0 - lift,
            bw,
            15.0,
        );
        ctx.fill_rect(br, theme.badge_bg);
        ctx.draw_text(
            &tile.duration,
            Rect::new(br.x + 2.0, br.y, br.width - 4.0, br.height),
            TextStyle::Badge,
            crate::types::Color::WHITE,
            TextAlign::Center,
            false,
        );
    }

    let text_x = thumb_rect.right() + 12.0;
    let text_w = (rect.right() - text_x - pad).max(40.0);
    ctx.draw_text(
        &tile.title,
        Rect::new(text_x, rect.y + pad, text_w, 40.0),
        TextStyle::Body,
        theme.text_primary,
        TextAlign::Leading,
        true,
    );
    ctx.draw_text(
        &tile.subtitle_text(),
        Rect::new(text_x, rect.y + pad + 44.0, text_w, 20.0),
        TextStyle::Small,
        theme.text_secondary,
        TextAlign::Leading,
        false,
    );
}
