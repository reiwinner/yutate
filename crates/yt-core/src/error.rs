//! Ошибки клиента данных. Текст для человека берёт интерфейс по `kind` из таблиц локализации.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YtErrorKind {
    /// Нет сети / таймаут / TLS.
    Network,
    /// YouTube ответил не 2xx.
    Http(u16),
    /// Ответ не разобрался (YouTube поменял формат).
    Parse,
    /// Ответ больше лимита.
    TooLarge,
    /// Видео / канал / плейлист не найдены или пусты.
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtError {
    pub kind: YtErrorKind,
    /// Технические подробности — только для лога.
    pub detail: String,
}

impl YtError {
    pub fn new(kind: YtErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// Ключ строки в таблице локализации (`crates/app/src/l10n.rs`).
    pub fn l10n_key(&self) -> &'static str {
        match self.kind {
            YtErrorKind::Network => "error_network",
            YtErrorKind::Http(_) | YtErrorKind::TooLarge => "error_youtube_failed",
            YtErrorKind::Parse => "error_youtube_changed",
            YtErrorKind::NotFound => "error_not_found",
        }
    }
}

impl fmt::Display for YtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for YtError {}

pub type YtResult<T> = Result<T, YtError>;
