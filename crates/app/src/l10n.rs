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
    pub hub_heading: &'static str,
    pub hub_section_recommended: &'static str,
    pub hub_section_subscriptions: &'static str,
    pub hub_section_watch_later: &'static str,
    pub overlay_fps: &'static str,
    pub overlay_ram: &'static str,
    pub overlay_peak: &'static str,
    pub overlay_tiles: &'static str,
    pub hub_input_hint: &'static str,
    pub hub_bench_tag: &'static str,
    pub views_suffix: &'static str,
}

pub const RU: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привет, Windows 8.1",
    version_label: "Версия",
    hub_heading: "Yutate",
    hub_section_recommended: "Рекомендации ›",
    hub_section_subscriptions: "Подписки ›",
    hub_section_watch_later: "Смотреть позже ›",
    overlay_fps: "FPS",
    overlay_ram: "ОЗУ",
    overlay_peak: "пик",
    overlay_tiles: "плитки",
    hub_input_hint: "Колесо мыши, перетаскивание мышью, сенсор (WM_POINTER) или ← / →",
    hub_bench_tag: "замер прокрутки",
    views_suffix: "просм.",
};

pub const EN: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Hello, Windows 8.1",
    version_label: "Version",
    hub_heading: "Yutate",
    hub_section_recommended: "Recommended ›",
    hub_section_subscriptions: "Subscriptions ›",
    hub_section_watch_later: "Watch later ›",
    overlay_fps: "FPS",
    overlay_ram: "RAM",
    overlay_peak: "peak",
    overlay_tiles: "tiles",
    hub_input_hint: "Mouse wheel, mouse drag, touch (WM_POINTER), or ← / →",
    hub_bench_tag: "scroll benchmark",
    views_suffix: "views",
};

pub const UK: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привіт, Windows 8.1",
    version_label: "Версія",
    hub_heading: "Yutate",
    hub_section_recommended: "Рекомендації ›",
    hub_section_subscriptions: "Підписки ›",
    hub_section_watch_later: "Переглянути пізніше ›",
    overlay_fps: "FPS",
    overlay_ram: "ОЗП",
    overlay_peak: "пік",
    overlay_tiles: "плитки",
    hub_input_hint: "Колесо миші, перетягування мишею, сенсор (WM_POINTER) або ← / →",
    hub_bench_tag: "вимір прокрутки",
    views_suffix: "перегл.",
};

pub fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Ru => &RU,
        Lang::En => &EN,
        Lang::Uk => &UK,
    }
}
