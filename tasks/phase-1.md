# Фаза 1 — «Подарок»: MVP к 20.12.2026

Цель (D-024): к **20.12.2026 включительно** человек без технических знаний распаковывает архив на планшете с Windows 8.1 x86, запускает `yutate.exe`, ищет видео, смотрит его в 720p, открывает канал и похожие видео. Всё, что не нужно для этого сценария, — после 20.12.

Сроки:
- **17.12 вечер** — B1 (оболочка) и B2 (клиент данных) слиты в main; A1 и A2 готовы.
- **18.12 вечер** — A3 и B3 слиты: весь сценарий работает в ВМ.
- **19.12** — C1: упаковка, релиз-кандидат, прогон на чистом снимке ВМ, исправления. **Вечер 19.12 — заморозка кода.**
- **20.12** — релиз `v26.12.20.1` на GitHub.

Работают два потока параллельно, каждый в своей рабочей копии:
- **Поток А** (папка `C:\agent-projects\youteight`): извлечение и плеер — A1 → A2 → A3.
- **Поток Б** (папка `C:\agent-projects\youteight-b`): оболочка, данные, страницы — B1 → B2 → B3.
- C1 делает оркестратор вместе с одним из потоков после слияния всего остального.

Общие правила — AGENTS.md. Дополнительно для этой фазы:
- Прототипы Фазы 0 (`hub_demo`, `player_dash`, `player_file`, `probe`) — источник кода, а не архитектура: переносите нужное в постоянные модули, флаги-прототипы можно оставить для замеров.
- ВМ одна на двоих: lock-файл `C:\agent-projects\test-myt.lock` (как в Фазе 0). `vm-run` по умолчанию с `--max-feature-level=9_3`.
- Все тексты для пользователя — на русском (плюс EN и UK в таблицах), простыми словами.
- Каждая карточка: ветка `t/1.XX-…`, `cargo xtask check` зелёный, Handoff, статус `review`. Не пушить, не сливать — это делает оркестратор.

---

## Контракт между потоками (зафиксировать в B1, дальше не ломать без оркестратора)

```rust
// metro-ui
pub trait Page {
    fn title(&self) -> String;
    fn on_enter(&mut self, ctx: &mut PageContext);          // вызывается при показе
    fn on_leave(&mut self, ctx: &mut PageContext);          // при уходе со страницы (плеер — пауза/освобождение)
    fn layout(&mut self, ctx: &mut PageContext, size: Size);
    fn render(&mut self, ctx: &mut RenderContext);
    fn on_input(&mut self, ctx: &mut PageContext, ev: &InputEvent) -> bool;
    fn on_message(&mut self, ctx: &mut PageContext, msg: AppMessage);  // результаты фоновых задач
}
pub struct PageContext { /* navigate(Box<dyn Page>), go_back(), spawn(task) -> результат приходит в on_message,
                            images(): &ImageCache, strings(): &Strings, video_host(): VideoSurfaceHost, ... */ }
// Хост видео: визуал DirectComposition, в который плеер кладёт swapchain Media Engine
pub struct VideoSurfaceHost { /* set_swapchain_handle(HANDLE), set_rect(Rect), set_visible(bool) */ }
```
Точные имена — на усмотрение B1, но эти возможности должны быть. Поток А в A3 использует только их.

---

### 1.A1. Видеодвижок: извлечение ссылок (yt-dlp + qjs)
Статус: review (оркестратор: `yt-core::extract` + крейт `updater` — раскладка движка `tools\yt-dlp` / `%LOCALAPPDATA%\Yutate\engine\yt-dlp\<версия>`, обновление nightly с SHA-256, app-local UCRT, самотест, откат после 3 сбоев; CLI `--extract`, `--update-engine [--force]`, `--rollback-engine`; `crates/app/src/services.rs` — запросы для страниц. Exe в архиве называется `yt-dlp_x86.exe`. **Осталось потоку А: проверка в ВМ** — `--extract` для 5 видео из `tests/videos.toml`, `--update-engine --force`, подмена версии на старую → обновление, 3 сбоя → откат; цифры в Handoff)
Поток: А. Ветка `t/1.a1-extractor` от main.
Зачем: надёжно и быстро получать проигрываемые потоки на планшете (D-005, D-020, R3, R14).
Сделать:
- Модуль `yt-core::extract` (или крейт `updater` для файлов движка — на выбор, обосновать):
  - раскладка рядом с exe: `tools\yt-dlp\` (распакованный `yt-dlp_win_x86.zip`), `tools\qjs.exe`; рабочие данные — `%LOCALAPPDATA%\Yutate\` (`tmp\`, `yt-dlp-cache\`);
  - двухступенчатое извлечение по D-020: сначала `visionos;skip=hls` без QuickJS, при отсутствии нужных форматов / 403 / ошибке — клиенты по умолчанию с `--js-runtimes quickjs:<qjs>`; таймауты; `current_dir` = `%LOCALAPPDATA%\Yutate\tmp`; процесс без окна (`CREATE_NO_WINDOW`);
  - разбор JSON в `PlayableStreams`: DASH-видео (avc1 по умолчанию, остальные кодеки — в списке), DASH-аудио (mp4a), прогрессивный itag 18, `http_headers`, длительность, `expire`; подписи качества вида «720p · H.264», «360p · H.264 (готовый файл)»;
  - кэш результата по id видео до `expire` минус запас; повтор при 403;
  - проверка UCRT перед первым запуском: если `ucrtbase.dll` не грузится и рядом с python нет app-local UCRT — понятная ошибка с инструкцией (KB2999226);
  - обновление yt-dlp (минимум для подарка): фоновая проверка nightly при запуске (не чаще раза в сутки) и при ошибке извлечения; SHA256 из `SHA2-256SUMS`; распаковка в `tools\yt-dlp-<версия>\` или `%LOCALAPPDATA%\Yutate\yt-dlp\<версия>\`; самотест на эталонном видео; переключение и откат (PLAN §4.2). Если папка рядом с exe недоступна на запись — работать из `%LOCALAPPDATA%`.
- ~~CI: сборка qjs через clang-cl~~ — решено иначе (D-025): в релиз идёт официальный `qjs-windows-x86.exe`.
- Флаг `yutate.exe --extract <id>`: печатает выбранные потоки и время (для проверок агентами).
Не делать: интерфейс, плеер.
Приёмка: в ВМ `--extract` для 5 видео из `tests/videos.toml`: быстрый путь ≤ 6 с, полный путь срабатывает на 18+/embed видео; ошибки — понятным текстом; обновление yt-dlp проверено (с подменой версии на старую); юнит-тесты разбора JSON на фикстурах.

### 1.A2. Плеер как компонент
Статус: ready (можно параллельно с A1, на фикстурах JSON из Фазы 0)
Поток: А. Ветка `t/1.a2-player` от `t/1.a1-extractor`.
Зачем: из прототипов 0.4/0.5 сделать переиспользуемый плеер без собственного окна (D-004).
Сделать:
- `media::Player` (имя на выбор): создаётся на общем D3D11-устройстве оболочки; `open(&PlayableStreams, QualityChoice)`; DASH через MSE по умолчанию, при ошибке MSE — прогрессивный itag 18; смена качества без перезапуска страницы (с сохранением позиции); play/pause/seek/seek_relative/volume; события: состояние, позиция, длительность, буфер, ошибка (человеческим текстом); `swapchain_handle()` для `VideoSurfaceHost`.
- Сетевая подача сегментов — как в 0.5 (rustls, заголовки yt-dlp, буфер ≤ 60 с, `Remove`), вынесена из `app` в `media`.
- Освобождение ресурсов при уходе со страницы; повторное открытие другого видео без утечек (10 открытий подряд — память не растёт больше чем на 10 МиБ).
Не делать: элементы управления (это A3).
Приёмка: флаг `--play <id>` (временное окно на базе старого `player_window` допустимо) играет 720p и 360p в ВМ; 10 открытий подряд без роста памяти; переключение качества с сохранением позиции.

### 1.A3. Страница видео и элементы управления
Статус: ready (после слияния B1 в main и A2)
Поток: А. Ветка `t/1.a3-video-page` от main (после слияния B1) + слияние своих A1/A2.
Зачем: главный экран подарка.
Сделать:
- Страница по контракту `Page`: слева видео 16:9 (~2/3 ширины), под ним название, канал (кнопка → страница канала из B3), просмотры и дата, раскрываемое описание; справа — «Далее» (похожие видео из `yt-core`, плитки из B1). Раскладка по docs/DESIGN.md, альбомная ориентация 1366×768.
- Управление поверх видео: Play/Pause, дорожка перемотки (зона касания ≥ 40 px, перетаскивание пальцем и мышью), время, двойной тап по краям ±10 с, кнопка качества с кодеком («720p · H.264»), полный экран (кнопка, двойной тап, F), автоскрытие через 3 с; клавиши пробел/K, J/L, ←/→, F, Esc.
- Состояния: загрузка («Готовлю видео…» с ProgressRing), ошибка с одной кнопкой («Повторить» / «Обновить видеодвижок»).
- Извлечение стартует при открытии страницы (не дожидаясь Play); видео начинает играть само.
- Запись в локальную историю (интерфейс истории — из B3).
- Логика HUD готова у оркестратора: `metro_ui::widgets::hud_logic` — `SeekBar` (зона касания 40 px, перемотка один раз при отпускании), `TapDetector` (одиночный тап = показать/спрятать HUD с задержкой 300 мс, двойной слева/справа = ∓10 с, серия тапов продолжает перемотку, двойной в центре = полный экран), `AutoHide` (3 с, держится на паузе/перетаскивании), `key_command`, `format_position`, `clamp_seek`. Странице остаётся рисовать и вызывать.
- Данные: `crate::services` — `request(ctx, DataRequest::Video(id))` и `DataRequest::Streams(id)`, ответ в `on_message` через `services::take_reply(&msg, ticket)`; текст ошибки — `ctx.strings().error_text(e.l10n_key)`, при `e.engine_update_suggested` — кнопка «Обновить видеодвижок» → `services::maybe_update_engine(ctx, true)`.
Приёмка: в ВМ сценарий «результаты поиска → видео → перемотка → качество → полный экран → назад → другое видео» работает; снимки экрана в Handoff; память при 720p ≤ 250 МиБ.

### 1.B1. Оболочка приложения и базовые виджеты
Статус: done
Поток: Б. Сначала: `git worktree remove --force C:\agent-projects\youteight-b` (старая копия с t/0.8), затем `git worktree add C:\agent-projects\youteight-b -b t/1.b1-shell main`, скопировать `vm.local.toml`.
Зачем: одно окно и одна графическая система для всех страниц; без неё A3 и B3 не на чем строить. **Приоритет — слить в main как можно раньше (цель — 17.12 днём).**
Сделать:
- Одно окно: по умолчанию развёрнуто на рабочую область (`SPI_GETWORKAREA`), без рамки в стиле Metro, переключение в полный экран; per-monitor DPI.
- Один графический стек: D3D11 (FL 9_3+, флаг video support), D2D 1.1, DirectWrite, DirectComposition; автоматический откат на WARP при сбое устройства + флаг `--warp`; обработка потери устройства.
- Стек страниц и навигация: `Page`/`PageContext` (контракт выше), кнопка «Назад» у заголовка, Esc / Alt+← / боковая кнопка мыши, анимация входа страницы как в 8.1 (с настройкой «меньше анимации», на WARP — автоматически).
- Виджеты: текст (Segoe UI, шкала из DESIGN.md), кнопка, плитка видео (миниатюра, длительность, название в 2 строки, канал, просмотры), виртуализированная горизонтальная сетка плиток с инерционной прокруткой (из прототипа 0.8, с подгрузкой следующей страницы у края), вертикальный список, поле ввода (клавиатура, IME, вставка; на 8.1 в режиме планшета без клавиатуры — запуск `TabTip.exe`), ProgressRing, экран ошибки/пустого состояния с одной кнопкой, `VideoSurfaceHost`.
- `ImageCache`: загрузка JPEG (URL миниатюр строим сами — PLAN §4.4), декод WIC в фоне, LRU в памяти ~40 МиБ и на диске ~200 МиБ.
- Фоновые задачи: tokio (2 потока) → результат в UI-поток через `PostMessage`; UI-поток не блокируется.
- Логи в файл с ротацией (`%LOCALAPPDATA%\Yutate\logs\`), панике — мини-дамп и запись в лог; кнопка «Отчёт для разработчика» (в панели команд): zip на Рабочий стол с логами (секреты вырезаны) и сведениями о системе (редакция и сборка Windows, UWF включён/нет, GPU и уровень D3D, наличие `ucrtbase.dll`, свободное место, версии yutate / yt-dlp / qjs).
- Пустая главная-заглушка с полем поиска, чтобы было что показать.
Не делать: InnerTube, плеер.
Приёмка: в ВМ — окно на весь экран, навигация вперёд/назад по двум тестовым страницам, сетка из 200 плиток с реальными миниатюрами прокручивается, ввод текста работает, «Отчёт для разработчика» создаёт zip; на ноутбуке ≥ 50 к/с при прокрутке; память в простое ≤ 120 МиБ. Контракт `Page` описан в `docs/ARCHITECTURE.md` (кратко).

**Handoff (1.B1, поток Б, ветка `t/1.b1-shell`, 2026-12-16):**
- **Что сделано:**
  - `crates/platform`: каталоги приложения и Рабочий стол (`paths.rs`, динамический `shell32.dll!SHGetKnownFolderPath` с откатом на `%USERPROFILE%\Desktop`), потокобезопасное логирование с ротацией 2 МиБ × 5 файлов и обязательной очисткой секретов `[redacted]` (`logging.rs`), хук паник и SEH с записью бэктрейса в лог и `.dmp`-мини-дампа через динамический `dbghelp.dll!MiniDumpWriteDump` (`crash.rs`), сбор системных сведений (`sysinfo.rs`: `RtlGetVersion` + реестр, UWF / `MsKeyboardFilter` / `AllowEdgeSwipe`, GPU/D3D, `ucrtbase.dll`, свободное место, версии `yutate`/`yt-dlp`/`qjs`), чистый Rust PKZIP-писатель с CRC-32 IEEE (`zip.rs`), «Отчёт для разработчика» (`report.rs`), `get_dpi_for_monitor` (динамический `shcore.dll!GetDpiForMonitor`) и сенсорная клавиатура `maybe_show_touch_keyboard` (Win10+ `ITipInvocation` COM / fallback `TabTip.exe` на 8.1 в режиме планшета).
  - `crates/metro-ui`:
    - единый графический стек (`graphics.rs`): `D3D11` (FL 9_3+, `BGRA_SUPPORT`, попытка `VIDEO_SUPPORT`, `ID3D10Multithread`, откат на WARP + `--warp`), `Direct2D 1.1`, `DirectWrite` (шкала Segoe UI из `DESIGN.md`), 4-слойное дерево `DirectComposition` (`bg` → `video` → `page_content` → прозрачный `ui_overlay`), обработка потери устройства (`DXGI_ERROR_DEVICE_REMOVED`/`RESET`, `D2DERR_RECREATE_TARGET`) с пересозданием и откатом на WARP, `VideoSurfaceHost` и безопасный `RenderContext`;
    - контракт между потоками (`page.rs`, зафиксирован в `docs/ARCHITECTURE.md`): `Page`, `PageContext`, `AppMessage` (вкл. `Custom(Box<dyn Any + Send>)`), `UiMessageSender` (`channel` + `PostMessageW`), `CommandAction`;
    - однооконная безрамочная оболочка Metro (`shell.rs`): развёртывание на `SPI_GETWORKAREA`, переключение полного экрана (`F11` / кнопка `□` / `ctx.set_fullscreen`), `WM_DPICHANGED`, стек страниц с кнопкой «←» / `Esc` / `Alt+←` / `XBUTTON1`, анимация входа 8.1 (авто-отключение на WARP и Basic Render Driver), баннер предупреждения UWF (R12), нижняя панель команд (правый клик или кнопка «…») с кнопкой «Отчёт для разработчика», фоновый `tokio` (2 потока);
    - `ImageCache` (`images.rs`): построение `i.ytimg.com/vi/<id>/mqdefault.jpg|hqdefault.jpg` и `-rj` аватарок, общий `reqwest`+`rustls`/`ring`+`webpki-roots`, 6 загрузок + 2 MTA-потока WIC, ОЗУ LRU ≤ 40 МиБ, диск LRU ≤ 200 МиБ в `%LOCALAPPDATA%\Yutate\cache\images\`;
    - локализация (`l10n.rs`, RU/EN/UK, все строки в таблицах) и базовые виджеты (`widgets/`): `Button`, `TextInput` (кириллица/Unicode, выделение, буфер обмена `Ctrl+A/C/X/V`, динамический `imm32.dll` для IME, `TabTip.exe`), `VideoTileData`, виртуализированный `HorizontalTileGrid` (пул ≤ 8 поверхностей `IDCompositionSurface` ≤ 4096 px + `LoadMore`), `VerticalList` (+ `draw_compact_video_row` для «Далее» в A3 и плейлистов в B3), `ProgressRing`, `StatusView`.
  - `crates/app`: стартовая главная-заглушка `HomeStubPage` (поиск + 200 плиток с реальными миниатюрами и подгрузкой у края), вторая страница `DemoDetailPage` (`VerticalList` + `ProgressRing` + кнопка «Назад») и `DemoErrorPage` (`StatusView`); сохранены все флаги Фазы 0 (`--hello`, `--legacy-hub`, `--play-url`, `--play-dash-json`, `--probe-*`), добавлен `--shell-selftest`.
  - `docs/ARCHITECTURE.md`: краткое описание контракта `Page` / `PageContext` / `VideoSurfaceHost` для потоков А и Б.
- **Зависимости и системные DLL:**
  - **0 новых внешних крейтов** (в `Cargo.lock` обновлены только внутренние связи workspace: `metro-ui` подключил уже имеющиеся `platform`, `tokio`, `reqwest`, `rustls`, `webpki-roots`, а `platform` — `windows-core`).
  - **0 новых статических системных DLL:** `deps-check` (debug и release) **13/13 PASS** (`advapi32`, `bcrypt`, `d2d1`, `d3d11`, `dcomp`, `dwrite`, `kernel32`, `mfplat`, `ntdll`, `ole32`, `oleaut32`, `user32`, `ws2_32`). Дополнительные системные DLL (`shcore.dll`, `dbghelp.dll`, `shell32.dll`, `imm32.dll`) подгружаются только динамически через `LoadLibraryW`/`GetProcAddress` с запасным путём; белый список `xtask/allowed-dlls.txt` не изменялся.
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **3 741 696 Б (~3,57 МиБ)** (бюджет ≤ 15 МиБ).
- **Оценка памяти новых структур (правило 4):**
  - `ImageCache`: ОЗУ LRU строго ≤ **40 МиБ** (`Arc<DecodedBitmap>`, на 60 уникальных миниатюр ~10,1 МиБ), диск LRU ≤ **200 МиБ**, очередь декода `24` (≤ 24 МиБ пик при макс. 1 МиБ/файл, типично ~400 КБ).
  - `HorizontalTileGrid`: пул ≤ **8** поверхностей `IDCompositionSurface` (`1180×466×4` ≈ 2,1 МиБ на 100% DPI → **≤ 16,8 МиБ** фиксировано для 200–2000+ плиток).
  - GPU-кэш битмапов `RenderContext`: ≤ **64** `ID2D1Bitmap1` (~12–16 МиБ), сбрасывается при потере устройства.
- **Как проверено (команды и цифры):**
  - `cargo xtask check`: PASS (`fmt`, `clippy -D warnings`, **48/48 юнит-тестов** включая `platform` 9/9 и `metro-ui` 13/13, сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - `cargo xtask build --release` + `cargo xtask deps-check --release`: PASS (3,57 МиБ, 13/13 DLL).
  - **Стенд C (ноутбук, `i686-win7` release, 1920×1032 рабочая область):**
    - Простой (`Hardware 9_3`, 5 с): WS **61,21 МиБ** (пик **61,30 МиБ**, бюджет ≤ 120 МиБ ✅), 48/48 миниатюр загружены, 0 ошибок декода.
    - Прокрутка 200 плиток (`Hardware 9_3`, `--bench-scroll`): **60,34 к/с** (`min_1s = 59,88`, `p95 = 17,55 мс`, `avg_draw_ms = 0,12 мс`), WS **63,01 МиБ** ✅ (критерий ≥ 50 к/с).
    - Прокрутка 200 плиток (`WARP 9_3`, `--warp --bench-scroll`): **60,14 к/с** (`min_1s = 59,95`, `p95 = 17,42 мс`, `avg_draw_ms = 0,12 мс`), WS **98,26 МиБ** (пик 101,44 МиБ) ✅.
    - `--shell-selftest`: **PASS** (ввод `"Космос 720p"`, навигация вперёд/назад глубина 2, прокрутка 200 плиток в пуле из 8 чанков, ZIP-отчёт создан на Рабочем столе и проверен через `.NET System.IO.Compression.ZipFile`).
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry Enterprise x86, 1366×768, `client=1366x728`, снимок «чистая Industry x86» не менялся):**
    - `--shell-selftest` (default `9_3`): **PASS** (`selftest_input=ok text="Космос 720p"`, `selftest_nav_forward_back=ok depth_peak=2`, `selftest_report=ok` — архив `Yutate-report-20261216-043816.zip` создан на Рабочем столе ВМ, выгружен в `target/vm-run/vm-dev-report.zip` и проверен через `.NET ZipFile`, содержит корректные `ProductName: Windows Embedded 8.1 Industry Enterprise`, `Version: 6.3.9600`, `UWF enabled: false`, `ucrtbase.dll: true`; `tiles=200 resident_chunks=7`, WS **62,72 МиБ**, пик **66,63 МиБ**, **10,47 к/с**).
    - Простой (`default 9_3`): WS **41,65 МиБ** (пик **43,75 МиБ**, Commit **11,78 МиБ** ✅, бюджет ≤ 120 МиБ).
    - Прокрутка 200 плиток (`--warp --bench-scroll`): **9,94 к/с** (`avg_draw_ms = 0,70 мс`, `avg_present_ms = 99,32 мс`), WS **52,73 МиБ** (пик **58,58 МиБ**).
    - Контрольный замер прототипа 0.8 (`--legacy-hub --warp --bench-scroll` в той же ВМ): **9,57 к/с** (`avg_draw_ms = 0,25 мс`, `avg_present_ms = 104,54 мс`).
    - **Проверка `VBox.log` по Hyper-V:** в `C:\Users\user\VirtualBox VMs\test-myt\Logs\VBox.log` **всё ещё присутствует** строка `00:00:00.538182 HM: HMR3Init: Attempting fall back to NEM: AMD-V is not available` и `00:00:00.595782 NEM: WHvCapabilityCodeHypervisorPresent is TRUE`. Гипервизор Windows (вероятно, VBS / Целостность памяти / `hypervisorlaunchtype`) ещё активен на хосте, поэтому DWM в ВМ по-прежнему упирается в ~10 к/с при собственном времени кадра приложения 0,70 мс.
  - **Снимки экрана ВМ (проверены визуально):**
    - `target/vm-run/screenshot-default-9_3.png` (главная-заглушка в покое, безрамочное окно 1366×728, поиск, 200 плиток с миниатюрами, индикатор прокрутки);
    - `target/vm-run/screenshot-selftest-default-9_3-detail.png` (вторая страница: круглая кнопка «←», «Поиск: Космос 720p», `ProgressRing`, `VerticalList` с миниатюрами, toast об отчёте);
    - `target/vm-run/screenshot-bench-warp-9_3.png` (прокрутка 200 плиток на WARP `9_3` без артефактов);
    - `target/vm-run/screenshot-selftest-default-9_3.png` (возврат на главную после навигации с прокруткой; виден сканлайн-разрыв на `y=494` от несинхронного захвата `VBoxManage screenshotpng` поверх 100-мс блита `dwm.exe` в режиме NEM).
- **Принятые автономные решения (владелец спит):**
  - Логгер и PKZIP-писатель (STORE + CRC-32 IEEE) написаны на чистом Rust в `platform` без добавления новых крейтов в `Cargo.lock` — гарантирует 0 новых DLL и минимальный размер `.exe`.
  - Таблицы `l10n` перенесены в `metro-ui` (с реэкспортом в `crates/app/src/l10n.rs`), чтобы виджеты оболочки и все будущие страницы (A3/B3) получали строки через `ctx.strings()`.
  - `reduced_motion` автоматически включается не только при `--warp`, но и при `Microsoft Basic Render Driver`.
  - В `xtask vm-run` добавлены флаги `--shell-selftest` и `--legacy-hub` (обратная совместимость сохранена).
- **Что не сделано / ограничения:**
  - Реальная проверка сенсорной клавиатуры `TabTip.exe` в режиме планшета (нет сенсорного экрана на стенде C; логика `SM_CONVERTIBLESLATEMODE == 0 && NID_INTEGRATED_TOUCH` реализована по MSDN).
  - Замер на E6530 с GPU `9_3` (стенд B ещё не готов).
- **Предложения к плану / оркестратору:**
  - Потоку А в 1.A3 опираться на `docs/ARCHITECTURE.md` (`Page`, `PageContext::d3d_device()`, `PageContext::video_host()`, `PageContext::message_sender()`, `PageContext::schedule_timer()`).
  - Владельцу для отключения NEM в VirtualBox дополнительно проверить VBS / «Целостность памяти» (`bcdedit /set hypervisorlaunchtype off` + перезагрузка).
- **Bundle для оркестратора:** `C:\agent-projects\youteight-b\target\b1.bundle` (`git bundle create target\b1.bundle main..t/1.b1-shell`).

**Ревью (оркестратор, 2026-12-16): принято, слито в main.**
- Контракт `Page`/`PageContext`/`VideoSurfaceHost` и `docs/ARCHITECTURE.md` — основа для 1.A3 и 1.B3.
- 0 новых крейтов, 13 системных DLL; `shcore`/`dbghelp`/`shell32`/`imm32` — только динамически с запасным путём. Память в ВМ 42 МиБ в простое, 63 МиБ при прокрутке; на ноутбуке 60 к/с на WARP и 9_3.
- Свой PKZIP-писатель в `platform` (STORE) — принят; распаковку yt-dlp делает `updater` через крейт `zip` (D-025).
- На будущее: `ImageCache` строит URL миниатюр сам — в B3 перейти на `yt_core::thumbs`, чтобы правило было в одном месте; HTTP-клиент — общий из `yt_core::net`.
- Hyper-V на ноутбуке всё ещё активен (NEM в `VBox.log`) — нужно выключить VBS / «Целостность памяти»; до этого к/с в ВМ не показательны.

### 1.B2. Клиент данных YouTube (`yt-core`)
Статус: review (сделал оркестратор: `yt-core::innertube` + модели + `thumbs`, 31 юнит-тест; живая проверка — `yutate --probe-yt`, фикстуры — `yutate --dump-innertube <папка>`; ждёт прогона на ноутбуке/в ВМ — из облака YouTube недоступен)
Поток: Б. Ветка `t/1.b2-ytcore` от main.
Зачем: D-021 — своя реализация InnerTube вместо прототипа.
Сделать:
- `trait YtBackend` + `InnerTubeClient` (async, общий `reqwest`-клиент): поиск с продолжением, подсказки, страница видео (`next`: название, канал с аватаркой и id, просмотры, дата, описание, похожие, токен комментариев), канал (шапка + видео с продолжением + плейлисты), плейлист (с продолжением); RSS канала.
- Модели (`VideoCard`, `VideoDetails`, `ChannelPage`, `PlaylistPage`, `Page<T>` с токеном продолжения); построение URL миниатюр (`mqdefault.jpg`, `hqdefault.jpg`) и аватарок (`-rj`).
- Ошибки — типизированные, с текстом для человека; лимиты размера и таймауты.
- Юнит-тесты на сохранённых фикстурах JSON (`crates/yt-core/tests/fixtures/`), чтобы ловить изменения YouTube.
Не делать: вход, cookies, UI.
Приёмка: `yutate.exe --probe-innertube` переведён на новый клиент и проходит в ВМ; тесты на фикстурах зелёные.

### 1.B3. Страницы: главная, поиск, канал, история
Статус: review
Поток: Б. Ветка `t/1.b3-pages` от main (после слияния B1 и B2).
Сделать:
- **Главная (хаб):** крупное поле поиска; секция «Недавно просмотренные» (локальная история); секция-подсказка «Найдите что-нибудь» при пустой истории.
- **Поиск:** подсказки при вводе; результаты — сетка плиток с подгрузкой; пустой результат и ошибка сети — понятными экранами.
- **Канал:** шапка (аватар, название, подписчики), вкладки «Видео» и «Плейлисты» (плейлист открывается списком видео).
- **Локальная история:** готово у оркестратора — `yt_core::history::History` (JSON, 200 записей, атомарная запись, битый файл → `.bad`), в приложении `services::history()`, `services::record_view(ctx, card, pos, dur)`; осталось показать на главной («Недавно просмотренные», полоска прогресса `entry.progress()`).
- Нажатие на плитку видео → страница видео из A3 (до её готовности — временная страница-заглушка с названием).
- Состояние лент и подсказок готово у оркестратора: `yt_core::feed::FeedState` (первая страница / подгрузка / конец / пусто / ошибка первой страницы / ошибка подгрузки, отбрасывание устаревших ответов, предел 2000) и `yt_core::feed::Debouncer` (подсказки через 300 мс паузы).
- Данные: `crate::services` (`Search`, `Suggest`, `Channel`, `Playlist`, `More` + `take_reply`); плитки — `services::video_tiles(..)` (миниатюры JPEG из `yt_core::thumbs`); главная в `on_enter` вызывает `services::maybe_update_engine(ctx, false)`. Тексты ошибок — `ctx.strings().error_text(..)`. Демо-страницы 1.B1 (`DemoDetailPage`, `DemoErrorPage`, 200 тестовых плиток) оставить только за флагом `--shell-selftest`.
Приёмка: в ВМ сценарий «главная → поиск → результаты → канал → плейлист → назад → назад» работает плавно, без зависаний UI; снимки экрана в Handoff.

**Handoff (1.B2 живая проверка + 1.B3, поток Б, ветка `t/1.b3-pages`, 2026-12-16):**
- **Живая проверка 1.B2 и исправления `yt-core`:**
  - Прогон `yutate --probe-yt "космос"` на ноутбуке сразу выявил реальную проблему кодировки подсказок: без `&ie=utf-8&oe=utf-8` для `hl=ru`/`hl=uk` YouTube отдаёт `charset=windows-1251`, что ломало `serde_json` (`invalid unicode code point`). Исправлено в `yt-core::innertube::InnerTubeClient::suggest`.
  - Дополнительно по живым дампам (`yutate --dump-innertube target\innertube-dump`) и визуальной проверке исправлены 4 крайних случая в `yt-core`:
    1. `json_util::find_continuation`: ищет токены продолжения внутри `continuationItemRenderer` / `continuationItemViewModel` (и устаревшего `nextContinuationData`), не подхватывая `continuationCommand` из чипов фильтров/сортировки (`chipCloudRenderer`, `chipBarViewModel`).
    2. `innertube::InnerTubeClient::continuation`: если эндпоинт вернул HTTP 200 с пустым телом (хвостовой токен плейлиста YouTube), возвращает `Ok(Page::default())` вместо `Err(Http(400))`, чтобы `FeedState` корректно переходил в `FeedStatus::End`.
    3. `innertube::parse::parse_channel_page`: подставляет имя канала из шапки в карточки плейлистов (`lockupViewModel` отдаёт строку «Плейлист» вместо имени канала).
    4. `innertube::parse::parse_playlist_page`: извлекает автора из `avatarStackViewModel.text` в `pageHeaderViewModel` (иначе в современных плейлистах автором оказывалось слово «Плейлист») и заполняет имя канала у видео плейлиста.
  - В `cli_tools.rs` (`--probe-yt`) при выборе плейлиста с канала предпочтение отдаётся не-Shorts плейлисту (т.к. `shortsLockupViewModel` намеренно пропускаются в Фазе 1).
  - Сохранены 5 обезличенных фикстур в `crates/yt-core/tests/fixtures/innertube/` (убраны `responseContext`, `trackingParams`, `clickTrackingParams`, `visitorData`, служебные блоки; все ≤ 300 КиБ): `search.json` (120,6 КиБ), `next.json` (218,3 КиБ), `channel_videos.json` (166,9 КиБ), `channel_playlists.json` (108,1 КиБ), `playlist.json` (169,4 КиБ). Добавлены 6 интеграционных тестов в `crates/yt-core/tests/innertube_fixtures.rs` + юнит-тест `playlist_page_header_view_model_extracts_avatar_stack_owner` в `parse.rs`.
- **Что сделано по 1.B3:**
  - `crates/app/src/pages/`:
    - `search_bar.rs` (`SearchBar`): поле поиска + кнопка «Найти» + живые подсказки через `yt_core::feed::Debouncer::new(300)` и `DataRequest::Suggest`, таймер опроса запускается только пока `debouncer.is_waiting()`, выпадающий список до 8 подсказок поверх сетки (`ui_overlay_visual`), навигация стрелками/Enter/Esc/кликом, горячие клавиши `Ctrl+F` и `/`.
    - `home.rs` (`HomePage`): главная страница по умолчанию — крупная строка поиска, секция «Недавно просмотренные» (`services::history()` + `services::history_tile` с полоской прогресса `entry.progress()`), экран-подсказка «Найдите что-нибудь» при пустой истории, кнопка «Очистить историю» в панели команд; в `on_enter` вызывается `services::maybe_update_engine(ctx, false)` (в обычном режиме) и обновляется история при возврате.
    - `search.rs` (`SearchPage`): результаты поиска через `FeedState<Item>` и `services::video_tiles`, горизонтальная виртуализированная сетка с подгрузкой (`DataRequest::More`), полоска карточек каналов при наличии в выдаче, экраны пустого результата / ошибки первой страницы (`StatusView` с `ctx.strings().error_text(key)`) и неблокирующая кнопка «Повторить» при ошибке подгрузки (`FailedMore`).
    - `channel.rs` (`ChannelPage`): шапка канала (аватар `-rj` JPEG через `ImageCache` с фоллбэком-монограммой, название, `@handle · подписчики · видео`), вкладки-pivot «Видео» (горизонтальная сетка в 2 ряда на 1366×768) и «Плейлисты» (вертикальный список с миниатюрами из `yt_core::thumbs::video_thumb` и бейджем числа видео), независимые `FeedState<Item>` с ленивой загрузкой и подгрузкой.
    - `playlist.rs` (`PlaylistPage`): шапка с кликабельной кнопкой перехода на канал автора и числом видео, вертикальный список (`VerticalList` + `draw_compact_video_row`), `FeedState<Item>` с подгрузкой и экранами пустого состояния/ошибки.
    - `video_stub.rs` (`VideoStubPage`): временная страница до готовности 1.A3 — записывает просмотр в историю (`services::record_view`), показывает постер `hqdefault.jpg`, кнопку «Открыть канал», описание и колонку «Далее» (`DataRequest::Video`).
  - `crates/metro-ui` (строго аддитивно, контракт `Page`/`PageContext`/`VideoSurfaceHost` не сломан):
    - `VideoTileData::progress: Option<f32>` + `with_progress` и отрисовка полоски прогресса на миниатюрах в `draw_tile_retained` и `draw_compact_video_row` (бейдж длительности сдвигается вверх);
    - `HorizontalTileGrid::hide(ctx)` для чистого скрытия retained-визуалов при переключении вкладок/новом поиске, скрытие неиспользуемых чанков и полосы прокрутки при `max_offset <= 1.0`, порог `LoadMore` (`offset_x > 40.0 && offset_x >= max_off - 0.9 * width`, чтобы не грузить лишние страницы до начала прокрутки);
    - `VerticalList::set_loading_more` / `set_has_more`;
    - локализация всех новых строк на RU / EN / UK в `crates/metro-ui/src/l10n.rs`.
  - `crates/app/src/main.rs` и `xtask/src/vm_run.rs`:
    - По умолчанию запускается реальная `HomePage`; демо-страницы 1.B1 (`HomeStubPage`, `DemoDetailPage`, `DemoErrorPage`, 200 тестовых плиток) выведены из обычного запуска и доступны только за `--shell-selftest-demo` / `--bench-scroll`.
    - Флаг `--shell-selftest` обновлён на сквозной живой сценарий 1.B3 («главная → подсказки → поиск → результаты → подгрузка → видео(история) → канал (видео + плейлисты) → плейлист → назад → назад → главная с историей»); `vm-run` очищает старый хостовый лог перед `copyfrom` и автоматически снимает скриншоты на каждом этапе `selftest_stage=...`.
- **Зависимости и системные DLL:**
  - **0 новых внешних крейтов**, `Cargo.lock` не менялся.
  - **0 новых системных DLL:** `deps-check` (debug и release) **13/13 PASS** (`advapi32`, `bcrypt`, `d2d1`, `d3d11`, `dcomp`, `dwrite`, `kernel32`, `mfplat`, `ntdll`, `ole32`, `oleaut32`, `user32`, `ws2_32`).
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **4 362 240 Б (~4,16 МиБ)**.
- **Оценка памяти новых структур (правило 4):**
  - `FeedState<Item>`: явный предел `max_items = 2000` (типично 20–80 `Item` ≈ 15–50 КиБ на страницу).
  - `SearchBar`: до 8 строк подсказок (≤ 1 КиБ).
  - `History`: жёсткий предел 200 записей (≤ 60 КиБ), на главной в `HorizontalTileGrid` отображается до `RECENT_LIMIT = 60` плиток.
  - Графические пулы прежние (`ImageCache` ≤ 40 МиБ ОЗУ / 200 МиБ диск, `HorizontalTileGrid` ≤ 8 чанков ~16,8 МиБ, GPU-кэш битмапов ≤ 64).
- **Как проверено (команды и цифры):**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **113/113 тестов** — включая 43 юнит-теста `yt-core` + 6 тестов на живых фикстурах, 14 `app`, 23 `metro-ui`, 9 `platform`, 7 `media`, 4 `updater`, 7 `xtask`, сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - **Живая проверка 1.B2 (`--probe-yt "космос"`):**
    - Ноутбук: **8/8 PASS (`failed=0`)** — `search` 866 мс (20 видео), `search_more` 678 мс (19), `suggest` 280 мс (14, `"космос"`), `video` 514 мс (20 похожих), `channel_videos` 237 мс (30), `channel_playlists` 139 мс (6), `playlist` 217 мс (40), `rss` 252 мс (15); WS **19,63 МиБ**, пик **24,82 МиБ**.
    - ВМ `test-myt` (Windows Embedded 8.1 Industry x86): **8/8 PASS (`failed=0`)** — `search` 927 мс (20), `search_more` 944 мс (20), `suggest` 223 мс (14, `"космос"`), `video` 503 мс (20), `channel_videos` 216 мс (30), `channel_playlists` 113 мс (9), `playlist` 167 мс (14), `rss` 44 мс (15); WS **7,76 МиБ**, пик **13,88 МиБ**.
  - **Стенд C (ноутбук, release `9_3`, `--shell-selftest`):** **PASS** (`suggest=8`, `search=56`, `load_more=71`, `ch_videos=60`, `ch_playlists=9`, `playlist=14`, `history=1`), WS **80,09 МиБ** (пик **81,06 МиБ**), `image_cache=139` (`decode_failures=0`), `avg_fps=113,45`, `avg_draw_ms=0,07 мс`.
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, 1366×768, `client=1366x728`, снимок «чистая Industry x86» не менялся):**
    - `VBox.log`: подтверждён **`HM: HMR3Init: AMD-V w/ nested paging`** (без отката в NEM).
    - `cargo xtask vm-run --release --shell-selftest`: **PASS** (`suggest=8`, `search=20`, `load_more=39`, `ch_videos=30`, `ch_playlists=6`, `playlist=40`, `history=1`, `resident_chunks=5`, `scroll_x=3993.6`), первый кадр WS **20,86 МиБ**, финал WS **57,96 МиБ** (пик **69,77 МиБ**, Commit **28,61 МиБ**), `image_cache=88` (13,01 МиБ, `decode_failures=0`), **`avg_fps=52,34` к/с** (`max_fps_1s=69,96`, `p95=29,86 мс`, `avg_draw_ms=0,15 мс`, `avg_present_ms=13,99 мс`).
    - Контрольный замер прокрутки 200 плиток (`cargo xtask vm-run --release --bench-scroll --no-restore`): **`avg_fps=57,47` к/с** (`min_1s=35,07`, `max_1s=64,14`, `avg_draw_ms=0,13 мс`, `avg_present_ms=17,12 мс`), WS **54,54 МиБ** (пик **58,14 МиБ**).
    - **Снимки экрана ВМ (все 7 проверены визуально, лежат в `target/vm-run/`):**
      - `screenshot-selftest-default-9_3-home_empty.png` — главная без истории («Найдите что-нибудь»);
      - `screenshot-selftest-default-9_3-suggest.png` — выпадающий список русских подсказок поверх главной;
      - `screenshot-selftest-default-9_3-search_results.png` — результаты поиска «космос» (2 ряда плиток);
      - `screenshot-selftest-default-9_3-channel_videos.png` — канал с аватаром, подписчиками и 2 рядами видео;
      - `screenshot-selftest-default-9_3-channel_playlists.png` — вкладка «Плейлисты» с миниатюрами и бейджами;
      - `screenshot-selftest-default-9_3-playlist.png` — страница плейлиста (кнопка канала автора + список видео);
      - `screenshot-selftest-default-9_3-home_history.png` — возврат на главную, секция «Недавно просмотренные» с полоской прогресса 40%.
- **Что не сделано / предложения к плану:**
  - `VideoStubPage` — временная заглушка до слияния 1.A3 (заменить 4 места вызова `VideoStubPage::new` в `home.rs`, `search.rs`, `channel.rs`, `playlist.rs` на реальную страницу видео из 1.A3).
  - Из ревью 1.B1: `ImageCache` в `metro-ui` по-прежнему имеет собственную копию `build_shared_http_client`/`youtube_thumb_url` (т.к. `metro-ui` не зависит от `yt-core`), однако все реальные страницы 1.B3 строят URL миниатюр и аватарок исключительно через `services` / `yt_core::thumbs`. Если оркестратор решит объединить создание `reqwest::Client`, можно передать готовый `Client` из `yt_core::net::build_http_client` в `ShellConfig` (после слияния A3).
  - Старый флаг `--probe-innertube` (`yt_core::probe`) не трогал (правило 10), проверка нового клиента идёт через `--probe-yt`.
- **Bundle для оркестратора:** `C:\agent-projects\youteight-b\target\b3.bundle` (`git bundle create target\b3.bundle origin/main..t/1.b3-pages`).

### 1.C1. Упаковка и релиз-кандидат
Статус: in-progress (готово: `.github/workflows/release.yml` — сборка, qjs, yt-dlp nightly с SHA256, app-local UCRT, zip, публикация по тегу; `docs/release/README-ru.txt`. Осталось: прогон на чистой ВМ, сверить README с реальным интерфейсом)
Исполнитель: оркестратор + один поток.
Сделать:
- Архив `Yutate-26.12.20.N-win-x86.zip`: `yutate.exe`, `tools\yt-dlp\…`, `tools\qjs.exe`, app-local UCRT для yt-dlp (если решено в A1), `Прочитай меня.txt` — простая инструкция на русском (распаковать в «Документы», создать ярлык, что делать при ошибке и как отправить «Отчёт для разработчика»).
- GitHub Actions: workflow релиза по тегу `v*` — сборка, `deps-check`, сборка qjs, загрузка yt-dlp nightly, проверка SHA256, упаковка, публикация релиза.
- Прогон на **чистом** снимке ВМ: распаковать → запустить → поиск → 5 видео разных типов → канал → история → отчёт. Список найденного — в Handoff, исправления до заморозки.
Приёмка: релиз `v26.12.20.1` на GitHub; сценарий проходит на чистой ВМ.
