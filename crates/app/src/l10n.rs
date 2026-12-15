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
}

pub const RU: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привет, Windows 8.1",
    version_label: "Версия",
};

pub const EN: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Hello, Windows 8.1",
    version_label: "Version",
};

pub const UK: Strings = Strings {
    app_title: "Yutate",
    hello_heading: "Привіт, Windows 8.1",
    version_label: "Версія",
};

pub fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Ru => &RU,
        Lang::En => &EN,
        Lang::Uk => &UK,
    }
}
