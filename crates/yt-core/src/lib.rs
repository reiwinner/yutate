//! Модели и бэкенды YouTube (InnerTube, Data API, yt-dlp).
//! Фаза 0.6: исследовательский модуль минимальной реализации InnerTube + Atom RSS.

pub mod probe;

pub use probe::{run_probe_innertube, ProbeSummary};
