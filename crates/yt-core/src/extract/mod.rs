//! Видеодвижок: извлечение проигрываемых потоков через yt-dlp + qjs (D-005, D-020).
//!
//! Платформонезависимая часть 1.A1: разбор JSON, выбор качества, двухступенчатый запуск, кэш.
//! Windows-часть (проверка UCRT, обновление yt-dlp, раскладка папок) — в `platform`/`updater`.

pub mod formats;
pub mod runner;

pub use formats::{
    parse_ytdlp_json, Codec, CodecCaps, PlayableStreams, QualityOption, StreamFormat, StreamKind,
};
pub use runner::{
    build_args, classify_stderr, ExtractError, ExtractErrorKind, Extracted, Extractor,
    ExtractorConfig, Stage,
};
