//! Модели данных, которые видит интерфейс. Все тексты — как их отдал YouTube (уже на языке `hl`).

/// Ссылка на канал.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelRef {
    pub id: String,
    pub name: String,
    /// Аватар, уже приведённый к JPEG (`-rj`).
    pub avatar_url: Option<String>,
}

/// Плитка видео.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoCard {
    pub id: String,
    pub title: String,
    pub channel: ChannelRef,
    /// «3:33»; пусто у трансляций.
    pub duration_text: String,
    /// «1,2 млн просмотров».
    pub views_text: String,
    /// «3 года назад».
    pub published_text: String,
    pub is_live: bool,
}

impl VideoCard {
    /// JPEG-миниатюра 320×180 (PLAN §4.4: строим сами, не берём WebP из InnerTube).
    pub fn thumbnail_url(&self) -> String {
        crate::thumbs::video_thumb(&self.id, crate::thumbs::ThumbSize::Medium)
    }
}

/// Плитка плейлиста.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaylistCard {
    pub id: String,
    pub title: String,
    pub channel: ChannelRef,
    /// «16 видео».
    pub video_count_text: String,
    /// Видео, чья миниатюра показывается на плитке (если известно).
    pub thumbnail_video_id: Option<String>,
}

/// Плитка канала (в результатах поиска).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelCard {
    pub channel: ChannelRef,
    pub subscribers_text: String,
}

/// Элемент любой ленты.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Video(VideoCard),
    Playlist(PlaylistCard),
    Channel(ChannelCard),
}

impl Item {
    pub fn id(&self) -> &str {
        match self {
            Item::Video(v) => &v.id,
            Item::Playlist(p) => &p.id,
            Item::Channel(c) => &c.channel.id,
        }
    }
}

/// Страница ленты с токеном продолжения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub continuation: Option<String>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            continuation: None,
        }
    }
}

/// Страница видео (без потоков — их даёт `extract`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoDetails {
    pub id: String,
    pub title: String,
    pub channel: ChannelRef,
    pub subscribers_text: String,
    pub views_text: String,
    pub date_text: String,
    pub description: String,
    pub related: Page<Item>,
    pub comments_continuation: Option<String>,
}

/// Шапка канала.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelHeader {
    pub channel: ChannelRef,
    pub handle: String,
    pub subscribers_text: String,
    pub videos_count_text: String,
    pub description: String,
    /// Токен продолжения панели «О канале» (из `descriptionPreviewViewModel`).
    pub about_token: Option<String>,
}

/// Ссылка из раздела «О канале».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelLink {
    pub title: String,
    /// Как показывает YouTube (`instagram.com/…`).
    pub display: String,
    /// Настоящий адрес (без переадресации `youtube.com/redirect`).
    pub url: String,
}

/// Раздел «О канале».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelAbout {
    pub description: String,
    pub country: String,
    pub subscribers_text: String,
    pub views_text: String,
    pub videos_text: String,
    pub joined_text: String,
    pub canonical_url: String,
    pub links: Vec<ChannelLink>,
}

/// Вкладка канала.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelTab {
    Videos,
    Playlists,
}

/// Страница канала: шапка + элементы вкладки.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelPage {
    pub header: ChannelHeader,
    pub items: Page<Item>,
}

/// Страница плейлиста.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaylistPage {
    pub id: String,
    pub title: String,
    pub channel: ChannelRef,
    pub video_count_text: String,
    pub items: Page<Item>,
}
