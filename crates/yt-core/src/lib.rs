//! Данные YouTube для Yutate: свой клиент InnerTube + RSS (D-021) и видеодвижок yt-dlp (D-020).

pub mod auth;
pub mod captions;
pub mod comments;
pub mod cookies;
pub mod dataapi;
pub mod error;
pub mod extract;
pub mod extras;
pub mod feed;
pub mod history;
pub mod innertube;
pub mod json_util;
pub mod local_subs;
pub mod models;
pub mod net;
pub mod offline;
pub mod probe;
pub mod settings;
pub mod thumbs;

pub use error::{YtError, YtErrorKind, YtResult};
pub use innertube::{ContinuationKind, InnerTubeClient, Locale, YtBackend};
pub use models::*;
pub use probe::{run_probe_innertube, ProbeSummary};
