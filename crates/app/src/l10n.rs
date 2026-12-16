//! Таблицы локализации интерфейса (AGENTS.md, правило 9; DECISIONS D-019).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Lang {
    Ru,
    En,
    Uk,
}

#[derive(Debug, Clone, Copy)]
pub struct Strings {
    pub app_title: &'static str,
    pub hello_heading: &'static str,
    pub version_label: &'static str,
    pub player_title_file: &'static str,
    pub player_title_dash: &'static str,
    pub player_loading: &'static str,
    pub player_playing: &'static str,
    pub player_paused: &'static str,
    pub player_buffering: &'static str,
    pub player_ended: &'static str,
    pub player_error_generic: &'static str,
    pub player_error_network: &'static str,
    pub player_error_decode: &'static str,
    pub player_error_format: &'static str,
    pub player_controls_hint: &'static str,
    pub stats_frames: &'static str,
    pub stats_dropped: &'static str,
    pub stats_fps: &'static str,
    pub stats_cpu: &'static str,
    pub stats_ram: &'static str,
    pub stats_buf: &'static str,
}

pub const RU: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привет, Windows 8.1",
    version_label: "Версия",
    player_title_file: "Плеер · itag 18 (Media Foundation)",
    player_title_dash: "Плеер · DASH 720p (MSE)",
    player_loading: "Загрузка видео…",
    player_playing: "Воспроизведение",
    player_paused: "Пауза",
    player_buffering: "Буферизация…",
    player_ended: "Видео завершено",
    player_error_generic: "Не удалось воспроизвести видео. Попробуйте открыть его снова.",
    player_error_network:
        "Не удалось загрузить видео по сети. Проверьте подключение и попробуйте снова.",
    player_error_decode: "Ошибка декодирования видео. Попробуйте перезапустить воспроизведение.",
    player_error_format: "Этот формат видео не поддерживается системой.",
    player_controls_hint: "Пробел — пауза/воспроизведение · ← / → — перемотка ±10 с · Esc — выход",
    stats_frames: "Кадры",
    stats_dropped: "пропущено",
    stats_fps: "к/с",
    stats_cpu: "ЦП",
    stats_ram: "ОЗУ",
    stats_buf: "Буфер",
};

pub const EN: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Hello, Windows 8.1",
    version_label: "Version",
    player_title_file: "Player · itag 18 (Media Foundation)",
    player_title_dash: "Player · DASH 720p (MSE)",
    player_loading: "Loading video…",
    player_playing: "Playing",
    player_paused: "Paused",
    player_buffering: "Buffering…",
    player_ended: "Ended",
    player_error_generic: "Could not play this video. Please try opening it again.",
    player_error_network:
        "Could not load video over the network. Check your connection and try again.",
    player_error_decode: "Video decoding error. Try restarting playback.",
    player_error_format: "This video format is not supported by the system.",
    player_controls_hint: "Space — Play/Pause · ← / → — Seek ±10 s · Esc — Exit",
    stats_frames: "Frames",
    stats_dropped: "dropped",
    stats_fps: "fps",
    stats_cpu: "CPU",
    stats_ram: "RAM",
    stats_buf: "Buf",
};

pub const UK: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привіт, Windows 8.1",
    version_label: "Версія",
    player_title_file: "Плеєр · itag 18 (Media Foundation)",
    player_title_dash: "Плеєр · DASH 720p (MSE)",
    player_loading: "Завантаження відео…",
    player_playing: "Відтворення",
    player_paused: "Пауза",
    player_buffering: "Буферизація…",
    player_ended: "Відео завершено",
    player_error_generic: "Не вдалося відтворити відео. Спробуйте відкрити його ще раз.",
    player_error_network:
        "Не вдалося завантажити відео з мережі. Перевірте підключення і спробуйте ще раз.",
    player_error_decode: "Помилка декодування відео. Спробуйте перезапустити відтворення.",
    player_error_format: "Цей формат відео не підтримується системою.",
    player_controls_hint: "Пробіл — пауза/відтворення · ← / → — перемотування ±10 с · Esc — вихід",
    stats_frames: "Кадри",
    stats_dropped: "пропущено",
    stats_fps: "к/с",
    stats_cpu: "ЦП",
    stats_ram: "ОЗП",
    stats_buf: "Буфер",
};

pub fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Ru => &RU,
        Lang::En => &EN,
        Lang::Uk => &UK,
    }
}
