//! Состояние ленты с подгрузкой (1.B3 поиск/канал/плейлист, 1.A3 «Далее») и задержка подсказок.
//!
//! Чистая логика без сети и графики: страница хранит `FeedState`, отправляет запрос через
//! `services::request`, а ответы с номером (`ticket`) отдаёт сюда — устаревшие отбрасываются.

use crate::models::Page;

/// Что показывать вместо / под лентой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedStatus {
    /// Ещё ничего не запрашивали.
    Idle,
    /// Первая страница грузится — во весь экран `ProgressRing`.
    LoadingFirst,
    /// Есть элементы, грузим следующую страницу — маленький индикатор в конце ленты.
    LoadingMore,
    /// Есть элементы, можно грузить ещё.
    Ready,
    /// Всё загружено.
    End,
    /// Первая страница пуста — экран «Ничего не найдено».
    Empty,
    /// Ошибка первой страницы — экран ошибки с кнопкой «Повторить» (ключ строки).
    FailedFirst(String),
    /// Ошибка подгрузки — элементы остаются, в конце кнопка «Повторить».
    FailedMore(String),
}

/// Лента элементов `T` с токеном продолжения.
#[derive(Debug, Clone)]
pub struct FeedState<T> {
    items: Vec<T>,
    continuation: Option<String>,
    status: FeedStatus,
    pending: Option<u64>,
    /// Предел элементов в памяти (виртуализированная сетка держит пул, но данные — здесь).
    pub max_items: usize,
}

impl<T> Default for FeedState<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            continuation: None,
            status: FeedStatus::Idle,
            pending: None,
            max_items: 2000,
        }
    }
}

impl<T> FeedState<T> {
    pub fn items(&self) -> &[T] {
        &self.items
    }

    pub fn status(&self) -> &FeedStatus {
        &self.status
    }

    /// Номер запроса, которого ждём (если ждём).
    pub fn pending(&self) -> Option<u64> {
        self.pending
    }

    /// Новый запрос первой страницы (новый поиск, «Повторить» после ошибки). Старые ответы будут отброшены.
    pub fn start(&mut self, ticket: u64) {
        self.items.clear();
        self.continuation = None;
        self.pending = Some(ticket);
        self.status = FeedStatus::LoadingFirst;
    }

    /// Токен для следующей страницы, если сейчас уместно её грузить (нет запроса в полёте, не конец).
    pub fn next_token(&self) -> Option<&str> {
        match self.status {
            FeedStatus::Ready | FeedStatus::FailedMore(_) if self.pending.is_none() => {
                self.continuation.as_deref()
            }
            _ => None,
        }
    }

    /// Начали грузить следующую страницу с номером `ticket`.
    pub fn start_more(&mut self, ticket: u64) -> bool {
        if self.next_token().is_none() {
            return false;
        }
        self.pending = Some(ticket);
        self.status = FeedStatus::LoadingMore;
        true
    }

    /// Пришла страница. Возвращает диапазон новых элементов (для `append_items` сетки) или `None`,
    /// если ответ устарел.
    pub fn apply(&mut self, ticket: u64, page: Page<T>) -> Option<std::ops::Range<usize>> {
        if self.pending != Some(ticket) {
            return None;
        }
        self.pending = None;
        let first = self.items.is_empty() && self.status == FeedStatus::LoadingFirst;
        let start = self.items.len();
        let room = self.max_items.saturating_sub(start);
        let got = page.items.len();
        self.items.extend(page.items.into_iter().take(room));
        let full = self.items.len() >= self.max_items;
        // Пустая страница с токеном бывает у YouTube — считаем концом, чтобы не крутиться вечно.
        self.continuation = if full || got == 0 {
            None
        } else {
            page.continuation
        };
        self.status = if first && self.items.is_empty() {
            FeedStatus::Empty
        } else if self.continuation.is_some() {
            FeedStatus::Ready
        } else {
            FeedStatus::End
        };
        Some(start..self.items.len())
    }

    /// Пришла ошибка с ключом строки. `false` — ответ устарел.
    pub fn fail(&mut self, ticket: u64, l10n_key: &str) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        self.status = if self.items.is_empty() {
            FeedStatus::FailedFirst(l10n_key.to_string())
        } else {
            FeedStatus::FailedMore(l10n_key.to_string())
        };
        true
    }

    /// Пора ли подгружать: видимый конец ближе `threshold` элементов к концу ленты.
    pub fn should_load_more(&self, last_visible_index: usize, threshold: usize) -> bool {
        self.next_token().is_some() && last_visible_index + threshold >= self.items.len()
    }
}

/// Задержка запроса подсказок при наборе: запрос уходит, когда пользователь замолчал на `delay_ms`.
#[derive(Debug, Clone)]
pub struct Debouncer {
    pub delay_ms: u64,
    text: String,
    changed_at: Option<u64>,
    last_sent: String,
}

impl Debouncer {
    pub fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms,
            text: String::new(),
            changed_at: None,
            last_sent: String::new(),
        }
    }

    /// Текст поля изменился.
    pub fn input(&mut self, text: &str, now_ms: u64) {
        if text != self.text {
            self.text = text.to_string();
            self.changed_at = Some(now_ms);
        }
    }

    /// Тик: вернуть запрос для отправки, если пора и он не пустой и не повтор.
    pub fn poll(&mut self, now_ms: u64) -> Option<String> {
        let t = self.changed_at?;
        if now_ms.saturating_sub(t) < self.delay_ms {
            return None;
        }
        self.changed_at = None;
        let q = self.text.trim();
        if q.is_empty() || q == self.last_sent {
            return None;
        }
        self.last_sent = q.to_string();
        Some(self.last_sent.clone())
    }

    /// Ждём ли паузы (странице нужен таймер, пока `true`).
    pub fn is_waiting(&self) -> bool {
        self.changed_at.is_some()
    }

    /// Поиск отправлен Enter-ом — подсказки больше не нужны.
    pub fn cancel(&mut self) {
        self.changed_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(items: &[u32], cont: Option<&str>) -> Page<u32> {
        Page {
            items: items.to_vec(),
            continuation: cont.map(str::to_owned),
        }
    }

    #[test]
    fn first_page_then_more_then_end() {
        let mut f = FeedState::<u32>::default();
        assert_eq!(f.status(), &FeedStatus::Idle);
        f.start(1);
        assert_eq!(f.status(), &FeedStatus::LoadingFirst);
        assert_eq!(f.next_token(), None);
        assert_eq!(f.apply(1, page(&[1, 2, 3], Some("c1"))), Some(0..3));
        assert_eq!(f.status(), &FeedStatus::Ready);
        assert!(f.should_load_more(1, 2));
        assert!(!f.should_load_more(0, 1));
        assert!(f.start_more(2));
        assert!(!f.start_more(3)); // уже грузим
        assert_eq!(f.next_token(), None);
        assert_eq!(f.apply(2, page(&[4], None)), Some(3..4));
        assert_eq!(f.status(), &FeedStatus::End);
        assert!(!f.start_more(4));
    }

    #[test]
    fn stale_replies_are_ignored() {
        let mut f = FeedState::<u32>::default();
        f.start(1);
        f.start(2); // новый поиск до ответа на первый
        assert_eq!(f.apply(1, page(&[9], Some("x"))), None);
        assert!(!f.fail(1, "error_network"));
        assert_eq!(f.apply(2, page(&[1], None)), Some(0..1));
        assert_eq!(f.items(), &[1]);
    }

    #[test]
    fn empty_and_errors() {
        let mut f = FeedState::<u32>::default();
        f.start(1);
        f.apply(1, page(&[], Some("c")));
        assert_eq!(f.status(), &FeedStatus::Empty);

        f.start(2);
        assert!(f.fail(2, "error_network"));
        assert_eq!(f.status(), &FeedStatus::FailedFirst("error_network".into()));

        f.start(3);
        f.apply(3, page(&[1, 2], Some("c")));
        f.start_more(4);
        f.fail(4, "error_youtube_failed");
        assert_eq!(f.items().len(), 2);
        assert_eq!(
            f.status(),
            &FeedStatus::FailedMore("error_youtube_failed".into())
        );
        assert_eq!(f.next_token(), Some("c")); // «Повторить» в конце ленты
    }

    #[test]
    fn empty_continuation_page_ends_feed_and_cap_is_respected() {
        let mut f = FeedState::<u32> {
            max_items: 3,
            ..Default::default()
        };
        f.start(1);
        f.apply(1, page(&[1, 2], Some("c")));
        f.start_more(2);
        assert_eq!(f.apply(2, page(&[3, 4, 5], Some("d"))), Some(2..3));
        assert_eq!(f.status(), &FeedStatus::End);
        assert_eq!(f.items(), &[1, 2, 3]);

        let mut g = FeedState::<u32>::default();
        g.start(1);
        g.apply(1, page(&[1], Some("c")));
        g.start_more(2);
        g.apply(2, page(&[], Some("c2")));
        assert_eq!(g.status(), &FeedStatus::End);
    }

    #[test]
    fn debouncer_waits_for_pause_and_skips_repeats() {
        let mut d = Debouncer::new(300);
        d.input("к", 0);
        d.input("ко", 100);
        assert_eq!(d.poll(350), None);
        assert_eq!(d.poll(400), Some("ко".into()));
        assert!(!d.is_waiting());
        d.input("ко ", 500); // только пробел — тот же запрос
        assert_eq!(d.poll(900), None);
        d.input("", 1000);
        assert_eq!(d.poll(2000), None);
        d.input("кот", 3000);
        d.cancel();
        assert_eq!(d.poll(4000), None);
    }
}
