//! Базовые геометрические типы, палитра Windows 8.1 Modern UI, тема и типографическая шкала
//! (docs/DESIGN.md, риск R10: акцент по умолчанию — не фирменный красный YouTube).

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};

/// Размер в логических пикселях (DIP, 1 DIP = 1 px при 96 DPI).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// Точка в логических пикселях (DIP).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn to_d2d(self) -> D2D_POINT_2F {
        D2D_POINT_2F {
            x: self.x,
            y: self.y,
        }
    }

    pub fn distance_to(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }
}

/// Прямоугольник в логических пикселях (DIP).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center(self) -> Point {
        Point::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: (self.width - 2.0 * dx).max(0.0),
            height: (self.height - 2.0 * dy).max(0.0),
        }
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }

    pub fn to_physical_rect(self, dpi_scale: f32) -> RECT {
        let s = dpi_scale.max(0.5);
        RECT {
            left: (self.x * s).round() as i32,
            top: (self.y * s).round() as i32,
            right: (self.right() * s).round() as i32,
            bottom: (self.bottom() * s).round() as i32,
        }
    }
}

/// Цвет RGBA (компоненты 0.0..=1.0).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb_u8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn from_rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// Тёмная или светлая тема Windows 8.1 Modern UI (docs/DESIGN.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Акцентные цвета из палитры Windows 8.1 (по умолчанию — синий Metro, не красный YouTube, R10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccentColor {
    #[default]
    MetroBlue,
    Teal,
    Purple,
    Green,
    Amber,
}

impl AccentColor {
    pub const fn color(self) -> Color {
        match self {
            Self::MetroBlue => Color::from_rgb_u8(0, 120, 215),
            Self::Teal => Color::from_rgb_u8(0, 130, 153),
            Self::Purple => Color::from_rgb_u8(81, 51, 171),
            Self::Green => Color::from_rgb_u8(0, 138, 0),
            Self::Amber => Color::from_rgb_u8(210, 71, 38),
        }
    }

    pub const fn hover_color(self) -> Color {
        match self {
            Self::MetroBlue => Color::from_rgb_u8(28, 140, 232),
            Self::Teal => Color::from_rgb_u8(18, 150, 174),
            Self::Purple => Color::from_rgb_u8(102, 72, 194),
            Self::Green => Color::from_rgb_u8(18, 160, 18),
            Self::Amber => Color::from_rgb_u8(228, 92, 56),
        }
    }
}

/// Активная тема оформления.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub mode: ThemeMode,
    pub accent_choice: AccentColor,
    pub background: Color,
    pub surface: Color,
    pub card: Color,
    pub card_hover: Color,
    pub placeholder: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub border: Color,
    pub border_strong: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_text: Color,
    pub command_bar_bg: Color,
    pub badge_bg: Color,
    pub input_bg: Color,
    pub warning_bg: Color,
    pub danger: Color,
    pub scrollbar_track: Color,
    pub reduced_motion: bool,
}

impl Theme {
    pub const fn new(mode: ThemeMode, accent_choice: AccentColor, reduced_motion: bool) -> Self {
        let accent = accent_choice.color();
        let accent_hover = accent_choice.hover_color();
        match mode {
            ThemeMode::Dark => Self {
                mode,
                accent_choice,
                // Фон #1D1D1D как у стандартных приложений Windows 8.1 (docs/DESIGN.md).
                background: Color::from_rgb_u8(29, 29, 29),
                surface: Color::from_rgb_u8(38, 38, 38),
                card: Color::from_rgb_u8(42, 42, 42),
                card_hover: Color::from_rgb_u8(56, 56, 56),
                placeholder: Color::from_rgb_u8(58, 58, 58),
                text_primary: Color::WHITE,
                text_secondary: Color::from_rgb_u8(176, 176, 176),
                border: Color::from_rgb_u8(84, 84, 84),
                border_strong: Color::from_rgb_u8(140, 140, 140),
                accent,
                accent_hover,
                accent_text: Color::WHITE,
                command_bar_bg: Color::from_rgb_u8(16, 16, 16),
                badge_bg: Color::from_rgba_u8(10, 10, 10, 224),
                input_bg: Color::from_rgb_u8(24, 24, 24),
                warning_bg: Color::from_rgb_u8(116, 77, 16),
                danger: Color::from_rgb_u8(196, 43, 28),
                scrollbar_track: Color::from_rgb_u8(62, 62, 62),
                reduced_motion,
            },
            ThemeMode::Light => Self {
                mode,
                accent_choice,
                background: Color::from_rgb_u8(243, 243, 243),
                surface: Color::from_rgb_u8(232, 232, 232),
                card: Color::WHITE,
                card_hover: Color::from_rgb_u8(226, 226, 226),
                placeholder: Color::from_rgb_u8(210, 210, 210),
                text_primary: Color::from_rgb_u8(24, 24, 24),
                text_secondary: Color::from_rgb_u8(96, 96, 96),
                border: Color::from_rgb_u8(180, 180, 180),
                border_strong: Color::from_rgb_u8(110, 110, 110),
                accent,
                accent_hover,
                accent_text: Color::WHITE,
                command_bar_bg: Color::from_rgb_u8(28, 28, 28),
                badge_bg: Color::from_rgba_u8(16, 16, 16, 224),
                input_bg: Color::WHITE,
                warning_bg: Color::from_rgb_u8(216, 152, 32),
                danger: Color::from_rgb_u8(196, 43, 28),
                scrollbar_track: Color::from_rgb_u8(204, 204, 204),
                reduced_motion,
            },
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(ThemeMode::Dark, AccentColor::MetroBlue, false)
    }
}

/// Шкала типографики Segoe UI по docs/DESIGN.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextStyle {
    /// Заголовок страницы: Light, 42pt (56 DIP).
    PageTitle,
    /// Заголовок секции: Light, 20pt (26.67 DIP).
    SectionTitle,
    /// Подзаголовок: Regular, 14pt (18.67 DIP).
    Subheading,
    /// Основной текст: Regular, 11pt (14.67 DIP).
    Body,
    /// Жирный основной текст (названия кнопок/карточек): SemiBold, 11pt.
    BodyStrong,
    /// Мелкий текст (канал, просмотры, дата): Regular, 9pt (12 DIP).
    Small,
    /// Значок длительности: SemiBold, 8.5pt (11.33 DIP).
    Badge,
    /// Моноширинный оверлей/код: Consolas, 10pt.
    Mono,
}

impl TextStyle {
    /// Размер шрифта в DIP (`pt * 96 / 72`).
    pub const fn size_dip(self) -> f32 {
        match self {
            Self::PageTitle => 42.0 * 96.0 / 72.0,
            Self::SectionTitle => 20.0 * 96.0 / 72.0,
            Self::Subheading => 14.0 * 96.0 / 72.0,
            Self::Body | Self::BodyStrong => 11.0 * 96.0 / 72.0,
            Self::Small => 9.0 * 96.0 / 72.0,
            Self::Badge => 8.5 * 96.0 / 72.0,
            Self::Mono => 10.0 * 96.0 / 72.0,
        }
    }
}

/// Горизонтальное выравнивание текста.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Leading,
    Center,
    Trailing,
}
