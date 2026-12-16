//! Контракт между оболочкой (поток Б) и страницами приложения, включая страницу видео (поток А):
//! `Page`, `PageContext`, `AppMessage`, `UiMessageSender`, `CommandAction`.
//!
//! Зафиксирован в задаче 1.B1 и описан в `docs/ARCHITECTURE.md`.

use std::any::Any;
use std::ffi::c_void;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use platform::sysinfo::GpuSnapshot;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::graphics::{GraphicsStack, RenderContext, VideoSurfaceHost};
use crate::images::{ImageCache, ImageKey};
use crate::input::{self, InputEvent};
use crate::l10n::{self, Lang, Strings};
use crate::types::{AccentColor, Size, Theme, ThemeMode};

/// Пользовательское сообщение Win32 для пробуждения UI-потока при поступлении `AppMessage`.
pub(crate) const WM_APP_SHELL_MESSAGE: u32 = WM_APP + 10;

/// Сообщение, доставляемое в `Page::on_message` строго на UI-потоке из фоновых задач.
pub enum AppMessage {
    /// Изображение загружено, декодировано через WIC и доступно в `ImageCache`.
    ImageReady(ImageKey),
    /// Загрузка или декодирование изображения завершилось ошибкой.
    ImageFailed(ImageKey),
    /// Сработал таймер, запланированный через `PageContext::schedule_timer(id, ms)`.
    Timer(u32),
    /// Завершилась фоновая генерация ZIP-отчёта для разработчика.
    DeveloperReportReady(Result<PathBuf, String>),
    /// Произвольный типизированный результат фоновой задачи конкретной страницы (A3/B3).
    Custom(Box<dyn Any + Send>),
}

impl AppMessage {
    /// Оборачивает произвольное значение страницы в `AppMessage::Custom`.
    pub fn custom<T: Any + Send + 'static>(value: T) -> Self {
        Self::Custom(Box::new(value))
    }

    /// Пытается извлечь конкретный тип `T` из `AppMessage::Custom` с переносом владения.
    pub fn downcast<T: Any + Send + 'static>(self) -> Result<T, Self> {
        match self {
            Self::Custom(boxed) => match boxed.downcast::<T>() {
                Ok(val) => Ok(*val),
                Err(orig) => Err(Self::Custom(orig)),
            },
            other => Err(other),
        }
    }

    /// Пытается получить ссылку на `T` внутри `AppMessage::Custom`.
    pub fn downcast_ref<T: Any + Send + 'static>(&self) -> Option<&T> {
        match self {
            Self::Custom(boxed) => boxed.downcast_ref::<T>(),
            _ => None,
        }
    }
}

/// Потокобезопасный отправитель сообщений в UI-поток (`channel` + `PostMessageW`).
/// Используется фоновыми задачами `tokio` и COM-коллбэками (например, `media::Player` в A3).
#[derive(Clone)]
pub struct UiMessageSender {
    tx: mpsc::Sender<AppMessage>,
    hwnd_raw: isize,
    alive: Arc<AtomicBool>,
}

impl UiMessageSender {
    pub(crate) fn new(tx: mpsc::Sender<AppMessage>, hwnd: HWND, alive: Arc<AtomicBool>) -> Self {
        Self {
            tx,
            hwnd_raw: hwnd.0 as isize,
            alive,
        }
    }

    /// Отправляет сообщение в очередь UI-потока и немедленно будит цикл сообщений.
    /// Возвращает `false`, если окно уже закрыто.
    pub fn send(&self, msg: AppMessage) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        if self.tx.send(msg).is_err() {
            return false;
        }
        let hwnd = HWND(self.hwnd_raw as *mut c_void);
        // SAFETY: `PostMessageW` потокобезопасен; `alive` сбрасывается до уничтожения окна.
        let _ = unsafe { PostMessageW(hwnd, WM_APP_SHELL_MESSAGE, WPARAM(0), LPARAM(0)) };
        true
    }
}

/// Дополнительное действие страницы в нижней панели команд.
#[derive(Debug, Clone)]
pub struct CommandAction {
    pub id: String,
    pub glyph: String,
    pub label: String,
}

impl CommandAction {
    pub fn new(id: impl Into<String>, glyph: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            glyph: glyph.into(),
            label: label.into(),
        }
    }
}

/// Контракт страницы приложения (зафиксирован в задаче 1.B1, используется потоками А и Б).
///
/// Все методы вызываются строго на UI-потоке. Блокирующие операции (сеть, диск, декод, yt-dlp)
/// выполняются только через `ctx.spawn(...)` / `ctx.spawn_blocking(...)`, а результат приходит в `on_message`.
pub trait Page {
    /// Заголовок страницы для шапки оболочки (локализованный).
    fn title(&self) -> String;

    /// Вызывается при показе страницы (при навигации вперёд или возврате «Назад»).
    fn on_enter(&mut self, ctx: &mut PageContext<'_>);

    /// Вызывается при уходе со страницы (переход на другую, возврат назад или закрытие окна).
    /// Страница видео (A3) здесь ставит плеер на паузу и освобождает `VideoSurfaceHost`.
    fn on_leave(&mut self, ctx: &mut PageContext<'_>);

    /// Пересчёт раскладки при показе, изменении размера окна или смене DPI.
    /// `size` — размер клиентской области контента страницы в логических DIP (под шапкой оболочки).
    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size);

    /// Отрисовка страницы в UI-оверлей через безопасный `RenderContext` (логические DIP).
    fn render(&mut self, ctx: &mut RenderContext<'_>);

    /// Обработка ввода (`WM_POINTER`, мышь, колесо, клавиатура, текст/IME).
    /// Возвращает `true`, если событие обработано страницей.
    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool;

    /// Обработка результата фоновой задачи, готовности картинки или сработавшего таймера.
    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage);

    /// Кадровый шаг анимаций (инерция прокрутки, `ProgressRing`, автоскрытие HUD).
    /// Возвращает `true`, если странице требуется следующий кадр анимации.
    fn on_tick(&mut self, _ctx: &mut PageContext<'_>, _dt_sec: f32) -> bool {
        false
    }

    /// Вызывается после восстановления графического устройства (потеря D3D11/DXGI-устройства).
    /// Страница видео (A3) может пересоздать плеер на новом `ctx.d3d_device()`.
    fn on_device_lost(&mut self, _ctx: &mut PageContext<'_>) {}

    /// Показывать ли стандартную шапку оболочки с заголовком и кнопкой «Назад».
    /// В полноэкранном режиме видео (A3) шапка скрывается автоматически; страница также может вернуть `false`.
    fn shows_header(&self) -> bool {
        true
    }

    /// Дополнительные кнопки страницы в нижней панели команд.
    fn command_bar_actions(&self, _ctx: &PageContext<'_>) -> Vec<CommandAction> {
        Vec::new()
    }

    /// Обработка нажатия на дополнительную кнопку страницы из панели команд.
    fn on_command(&mut self, _ctx: &mut PageContext<'_>, _action_id: &str) -> bool {
        false
    }

    /// Возвращает `true`, если эта страница сама является экраном «Настройки»
    /// (чтобы скрыть повторный пункт «Настройки» в панели команд).
    fn is_settings_page(&self) -> bool {
        false
    }
}

/// Отложенные команды оболочки (выполняются сразу после выхода из коллбэка `Page`, без реентрантности).
pub(crate) enum ShellOp {
    Navigate(Box<dyn Page>),
    Replace(Box<dyn Page>),
    GoBack,
    SetFullscreen(bool),
    SetThemeMode(ThemeMode),
    SetAccentColor(AccentColor),
    SetReducedMotion(bool),
    SetLang(Lang),
    ScheduleTimer { id: u32, interval_ms: u32 },
    CancelTimer { id: u32 },
    ShowToast(String),
    SetCommandBar(bool),
    TriggerDevReport,
    RequestExit,
}

/// Контекст, передаваемый странице в коллбэках UI-потока.
pub struct PageContext<'a> {
    pub(crate) gfx: &'a mut GraphicsStack,
    pub(crate) images: &'a Arc<ImageCache>,
    pub(crate) tokio_handle: &'a tokio::runtime::Handle,
    pub(crate) http: &'a reqwest::Client,
    pub(crate) msg_sender: &'a UiMessageSender,
    pub(crate) ops: &'a mut Vec<ShellOp>,
    pub(crate) theme: Theme,
    pub(crate) lang: Lang,
    pub(crate) can_go_back: bool,
    pub(crate) page_depth: usize,
    pub(crate) is_fullscreen: bool,
    pub(crate) content_origin_y: f32,
    pub(crate) content_size: Size,
    pub(crate) hwnd: HWND,
    pub(crate) ui_dirty: &'a mut bool,
    pub(crate) animating: &'a mut bool,
}

impl<'a> PageContext<'a> {
    // --- Навигация ---

    /// Открывает новую страницу поверх стека навигации.
    pub fn navigate(&mut self, page: Box<dyn Page>) {
        self.ops.push(ShellOp::Navigate(page));
    }

    /// Заменяет текущую страницу без увеличения глубины стека.
    pub fn replace(&mut self, page: Box<dyn Page>) {
        self.ops.push(ShellOp::Replace(page));
    }

    /// Возвращается на предыдущую страницу в стеке (если она есть).
    pub fn go_back(&mut self) {
        self.ops.push(ShellOp::GoBack);
    }

    pub fn can_go_back(&self) -> bool {
        self.can_go_back
    }

    pub fn page_depth(&self) -> usize {
        self.page_depth
    }

    // --- Фоновые задачи (tokio 2 потока -> PostMessageW -> Page::on_message) ---

    /// Запускает асинхронную задачу в общем пуле `tokio` (2 потока); результат приходит в `Page::on_message`.
    pub fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = AppMessage> + Send + 'static,
    {
        let sender = self.msg_sender.clone();
        self.tokio_handle.spawn(async move {
            let msg = fut.await;
            let _ = sender.send(msg);
        });
    }

    /// Запускает блокирующую операцию (диск, процесс yt-dlp и т.п.) в фоновом пуле `tokio`;
    /// результат приходит в `Page::on_message`.
    pub fn spawn_blocking<F>(&self, f: F)
    where
        F: FnOnce() -> AppMessage + Send + 'static,
    {
        let sender = self.msg_sender.clone();
        self.tokio_handle.spawn_blocking(move || {
            let msg = f();
            let _ = sender.send(msg);
        });
    }

    pub fn tokio_handle(&self) -> &tokio::runtime::Handle {
        self.tokio_handle
    }

    pub fn http_client(&self) -> &reqwest::Client {
        self.http
    }

    /// Возвращает потокобезопасный отправитель для доставки сообщений из внешних потоков/COM-коллбэков.
    pub fn message_sender(&self) -> UiMessageSender {
        self.msg_sender.clone()
    }

    // --- Ресурсы, локализация, тема ---

    pub fn images(&self) -> &ImageCache {
        self.images
    }

    pub fn strings(&self) -> &'static Strings {
        l10n::strings(self.lang)
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    pub fn set_lang(&mut self, lang: Lang) {
        self.ops.push(ShellOp::SetLang(lang));
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.ops.push(ShellOp::SetThemeMode(mode));
    }

    pub fn set_accent_color(&mut self, accent: AccentColor) {
        self.ops.push(ShellOp::SetAccentColor(accent));
    }

    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.ops.push(ShellOp::SetReducedMotion(reduced));
    }

    // --- Видео и графика (для страницы видео A3) ---

    /// Доступ к визуалу DirectComposition для swapchain `IMFMediaEngineEx`.
    pub fn video_host(&mut self) -> &mut VideoSurfaceHost {
        &mut self.gfx.video_host
    }

    /// Общее D3D11-устройство оболочки (с `BGRA_SUPPORT`, `ID3D10Multithread`, и по возможности `VIDEO_SUPPORT`).
    pub fn d3d_device(&self) -> &ID3D11Device {
        &self.gfx.d3d_device
    }

    /// Было ли общее D3D11-устройство создано с флагом `D3D11_CREATE_DEVICE_VIDEO_SUPPORT`.
    pub fn has_video_support(&self) -> bool {
        self.gfx.video_support
    }

    pub fn gpu_snapshot(&self) -> GpuSnapshot {
        self.gfx.gpu_snapshot()
    }

    // --- Окно, перерисовка, таймеры, ввод ---

    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.ops.push(ShellOp::SetFullscreen(fullscreen));
    }

    pub fn toggle_fullscreen(&mut self) {
        self.ops.push(ShellOp::SetFullscreen(!self.is_fullscreen));
    }

    pub fn is_fullscreen(&self) -> bool {
        self.is_fullscreen
    }

    /// Помечает UI-оверлей (`ui_overlay_visual`) для перерисовки в текущем/ближайшем кадре.
    pub fn request_redraw(&mut self) {
        *self.ui_dirty = true;
    }

    /// Помечает дерево DirectComposition для `Commit()` БЕЗ перерисовки UI-оверлея.
    pub fn request_dcomp_commit(&mut self) {
        self.gfx.dcomp_dirty = true;
    }

    /// Запрашивает продолжение покадровой анимации (`Page::on_tick`).
    pub fn set_animating(&mut self, animating: bool) {
        if animating {
            *self.animating = true;
        }
    }

    /// Планирует периодический таймер (результат приходит в `Page::on_message(AppMessage::Timer(id))`).
    pub fn schedule_timer(&mut self, id: u32, interval_ms: u32) {
        self.ops.push(ShellOp::ScheduleTimer {
            id,
            interval_ms: interval_ms.max(16),
        });
    }

    pub fn cancel_timer(&mut self, id: u32) {
        self.ops.push(ShellOp::CancelTimer { id });
    }

    pub fn show_toast(&mut self, message: impl Into<String>) {
        self.ops.push(ShellOp::ShowToast(message.into()));
    }

    pub fn set_command_bar_visible(&mut self, visible: bool) {
        self.ops.push(ShellOp::SetCommandBar(visible));
    }

    pub fn trigger_developer_report(&mut self) {
        self.ops.push(ShellOp::TriggerDevReport);
    }

    /// Показывает сенсорную клавиатуру в режиме планшета (Windows 8.1 `TabTip.exe` / Win10+ `ITipInvocation`).
    pub fn show_touch_keyboard(&self) {
        platform::maybe_show_touch_keyboard(self.hwnd.0 as isize);
    }

    /// Позиционирует окно кандидатов IME в логических координатах страницы.
    pub fn set_ime_anchor(&self, logical_x: f32, logical_y: f32) {
        let s = self.gfx.dpi_scale();
        let px = (logical_x * s).round() as i32;
        let py = ((logical_y + self.content_origin_y) * s).round() as i32;
        input::set_ime_position(self.hwnd, px, py);
    }

    pub fn dpi_scale(&self) -> f32 {
        self.gfx.dpi_scale()
    }

    /// Размер клиентской области страницы (под шапкой оболочки) в логических DIP.
    pub fn viewport_size(&self) -> Size {
        self.content_size
    }

    /// Y-смещение начала клиентской области страницы относительно верха окна (высота шапки в DIP).
    pub fn content_origin_y(&self) -> f32 {
        self.content_origin_y
    }

    pub fn request_exit(&mut self) {
        self.ops.push(ShellOp::RequestExit);
    }

    /// Внутренний доступ к графическому стеку для retained-виджетов (`HorizontalTileGrid`).
    pub(crate) fn graphics_mut(&mut self) -> &mut GraphicsStack {
        self.gfx
    }
}
