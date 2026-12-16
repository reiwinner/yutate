# Архитектура оболочки Yutate (контракт между потоками А и Б)

Зафиксировано в задаче **1.B1** (`crates/metro-ui`, `crates/platform`). Поток А (`1.A3`, страница видео) и поток Б (`1.B3`, главная, поиск, канал, плейлист) строятся поверх этого контракта; несовместимые изменения согласуются с оркестратором.

---

## 1. Общая схема потоков и слоёв

- **UI-поток (STA COM + цикл сообщений Win32):** одно безрамочное Metro-окно на рабочую область (`SPI_GETWORKAREA`), единый графический стек `D3D11` (FL 9_3+, `BGRA_SUPPORT`, попытка `VIDEO_SUPPORT`, `ID3D10Multithread`) + `Direct2D 1.1` + `DirectWrite` + `DirectComposition`.
- **Фон (`tokio`, 2 рабочих потока):** `PageContext::spawn` / `spawn_blocking`, общий `reqwest::Client` (`rustls`/`ring` + `webpki-roots`), `ImageCache` (6 загрузок + 2 MTA-потока WIC). Результаты доставляются в UI-поток через `mpsc::Sender<AppMessage>` + `PostMessageW(WM_APP_SHELL_MESSAGE)` и попадают в `Page::on_message`. UI-поток никогда не блокируется.
- **Дерево DirectComposition (снизу вверх):**
  1. `bg_visual` — фон темы (`#1D1D1D` или `#F3F3F3`, 64×64, растянут `SetTransform2`);
  2. `video_visual` — видеопоток плеера (`VideoSurfaceHost`);
  3. `page_content_visual` — retained-визуалы страницы (виртуализированный `HorizontalTileGrid`);
  4. `ui_overlay_visual` — прозрачный `IDXGISwapChain1` (`DXGI_ALPHA_MODE_PREMULTIPLIED`), куда рисуют `Page::render` и хром оболочки (шапка, кнопка «Назад», панель команд, уведомления).
- При чистой прокрутке `HorizontalTileGrid` перерисовка `ui_overlay_visual` не выполняется — обновляются только смещения `SetOffsetX2` и `Commit()` (~0,06–0,3 мс/кадр).

---

## 2. Контракт `Page` и `PageContext` (`metro_ui::page`)

```rust
pub trait Page {
    fn title(&self) -> String;
    fn on_enter(&mut self, ctx: &mut PageContext<'_>);
    fn on_leave(&mut self, ctx: &mut PageContext<'_>);
    fn layout(&mut self, ctx: &mut PageContext<'_>, size: Size);
    fn render(&mut self, ctx: &mut RenderContext<'_>);
    fn on_input(&mut self, ctx: &mut PageContext<'_>, ev: &InputEvent) -> bool;
    fn on_message(&mut self, ctx: &mut PageContext<'_>, msg: AppMessage);

    // Необязательные хуки (реализации по умолчанию):
    fn on_tick(&mut self, ctx: &mut PageContext<'_>, dt_sec: f32) -> bool { false }
    fn on_device_lost(&mut self, ctx: &mut PageContext<'_>) {}
    fn shows_header(&self) -> bool { true }
    fn command_bar_actions(&self, ctx: &PageContext<'_>) -> Vec<CommandAction> { Vec::new() }
    fn on_command(&mut self, ctx: &mut PageContext<'_>, action_id: &str) -> bool { false }
}
```

### Основные возможности `PageContext<'_>`

| Группа | Методы |
|---|---|
| Навигация | `navigate(Box<dyn Page>)`, `replace(Box<dyn Page>)`, `go_back()`, `can_go_back()`, `page_depth()` |
| Фон и сообщения | `spawn(fut -> AppMessage)`, `spawn_blocking(f -> AppMessage)`, `tokio_handle()`, `http_client()`, `message_sender() -> UiMessageSender` |
| Видео и GPU (для A3) | `video_host() -> &mut VideoSurfaceHost`, `d3d_device() -> &ID3D11Device`, `has_video_support() -> bool`, `gpu_snapshot()` |
| Картинки, тексты, тема | `images() -> &ImageCache`, `strings() -> &'static Strings`, `lang()`, `set_lang(Lang)`, `theme() -> &Theme`, `set_theme_mode(...)`, `set_reduced_motion(...)` |
| Окно, таймеры, ввод | `set_fullscreen(bool)`, `toggle_fullscreen()`, `is_fullscreen()`, `request_redraw()`, `request_dcomp_commit()`, `set_animating(bool)`, `schedule_timer(id, ms)`, `cancel_timer(id)`, `show_toast(...)`, `show_touch_keyboard()`, `dpi_scale()`, `viewport_size()` |

### `AppMessage`

- `AppMessage::ImageReady(ImageKey)` / `ImageFailed(ImageKey)` — уведомление от `ImageCache`.
- `AppMessage::Timer(u32)` — срабатывание таймера `schedule_timer(id, ms)` (например, автоскрытие HUD через 3 с и тик прогресса плеера).
- `AppMessage::DeveloperReportReady(Result<PathBuf, String>)` — результат генерации ZIP-отчёта.
- `AppMessage::Custom(Box<dyn Any + Send>)` — типизированные сообщения страниц (`AppMessage::custom(val)` / `msg.downcast::<T>()`). Потокобезопасный `UiMessageSender::send(AppMessage)` позволяет COM-коллбэкам (`IMFMediaEngineNotify` в A2/A3) пробуждать UI-поток напрямую.

---

## 3. Контракт `VideoSurfaceHost` (интеграция страницы видео A3)

```rust
pub struct VideoSurfaceHost { /* ... */ }
impl VideoSurfaceHost {
    pub fn set_swapchain_handle(&mut self, handle: HANDLE) -> Result<(), String>;
    pub fn clear_swapchain(&mut self);
    pub fn set_rect(&mut self, rect: Rect);         // логические DIP (в координатах окна)
    pub fn rect(&self) -> Rect;
    pub fn physical_size(&self) -> (u32, u32);      // физические пиксели для UpdateVideoStream
    pub fn set_visible(&mut self, visible: bool);
    pub fn is_visible(&self) -> bool;
}
```

**Рекомендуемый жизненный цикл страницы видео (A3):**
1. В `on_enter` (или `layout`): получить `ctx.d3d_device()` и `ctx.message_sender()`, создать `media::Player` на общем устройстве, запустить фоновое извлечение через `ctx.spawn(...)`.
2. В `layout(ctx, size)`: вычислить `video_rect` (~2/3 ширины слева в обычном режиме, либо `Rect::new(0.0, 0.0, size.width, size.height)` в полном экране); перевести в координаты окна (`y + ctx.content_origin_y()`), вызвать `ctx.video_host().set_rect(window_video_rect)` и обновить `IMFMediaEngineEx::UpdateVideoStream` размером `ctx.video_host().physical_size()`.
3. При готовности видео: передать `HANDLE` от `GetVideoSwapchainHandle` в `ctx.video_host().set_swapchain_handle(handle)` и `set_visible(true)`.
4. В `render(ctx)`: UI-оверлей автоматически очищается прозрачным (`rgba(0,0,0,0)`), поэтому область видео остаётся прозрачной, а HUD-панель (кнопка Play/Pause, дорожка перемотки, выбор качества) рисуется прямо поверх видео.
5. В `on_leave(ctx)`: поставить плеер на паузу и освободить `media::Player`; оболочка также автоматически вызывает `video_host.clear_swapchain()` и снимает таймеры страницы.
6. В `on_device_lost(ctx)`: пересоздать `media::Player` на новом `ctx.d3d_device()`.

---

## 4. Базовые виджеты и лимиты памяти

- **Виджеты (`metro_ui::widgets`):** `Button`, `TextInput` (клавиатура, выделение, буфер обмена `Ctrl+A/C/X/V`, динамический `imm32.dll` для IME, `TabTip.exe` на 8.1 в режиме планшета), `VideoTileData`, `HorizontalTileGrid` (виртуализированный пул поверхностей + `LoadMore`), `VerticalList` (виртуализированный список + `draw_compact_video_row` для «Далее» и плейлистов), `ProgressRing`, `StatusView` (ошибка/пустое состояние с одной кнопкой).
- **Явные лимиты (AGENTS.md, правило 4):**
  - `ImageCache`: ОЗУ LRU ≤ **40 МиБ** (`Arc<DecodedBitmap>`), диск LRU ≤ **200 МиБ** (`%LOCALAPPDATA%\Yutate\cache\images\`), очередь декода `24`, ≤ 1 МиБ/файл, 6 загрузок + 2 потока WIC.
  - `HorizontalTileGrid`: пул ≤ **8** поверхностей `IDCompositionSurface` (4 колонки × 1..3 строки, ≤ 4096 px даже при 200% DPI) ≈ **16–20 МиБ** независимо от числа плиток (200..2000+).
  - Immediate GPU-кэш битмапов `RenderContext`: ≤ **64** `ID2D1Bitmap1` (~12–16 МиБ), очищается при потере устройства.
  - Логи (`platform::logging`): `%LOCALAPPDATA%\Yutate\logs\yutate.log`, ротация 2 МиБ × 5 файлов, обязательная фильтрация секретов (`[redacted]`). При панике/SEH — мини-дамп `.dmp` через динамический `dbghelp.dll`.
