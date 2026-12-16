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
Статус: done (проверено потоком А в ВМ 16.12: быстрый путь 4,2–5,4 с, полный путь на 18+ embed, обновление/откат движка — см. Handoff)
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

**Handoff (проверка 1.A1 в ВМ, поток А, ветка `t/1.a2-player`, 2026-12-16):**
- **Инструментарий проверки (`xtask vm-run`):**
  - Добавлены флаги `--cli="<аргументы yutate>"` (headless-запуск без окна и входа на рабочий стол с перенаправлением stdout/stderr в `target/vm-run/yutate-cli.log`, очистка старого локального лога перед `copyfrom`) и `--tools=<папка>` (упаковка в несжатый ZIP, копирование в ВМ и распаковка в `C:\Users\<user>\tools\` рядом с `yutate.exe`).
  - Собрана папка `target\vm-tools`: `target\tools\ytdlp-unpacked` (`yt-dlp_x86.exe`, версия `2026.12.14.235905`, `VERSION.txt`) → `tools\yt-dlp\`, официальная MinGW-сборка quickjs-ng `qjs-upstream-x86.exe` (`0.18.0`, D-025) → `tools\qjs.exe`, 41 DLL app-local UCRT из Windows 10 SDK (`Redist\ucrt\DLLs\x86`) → `tools\yt-dlp\` и `tools\yt-dlp\_internal\`.
  - В `crates/app/src/cli_tools.rs::run_extract` подключён учёт успехов/сбоев `engine_layout().report_extraction(...)` (аналогично `services::note_engine_result`), чтобы сценарий «3 сбоя → откат» проверялся через `--extract`.
- **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry Enterprise x86, снимок «чистая Industry x86» не менялся; в `VBox.log` подтверждено `HM: HMR3Init: AMD-V w/ nested paging`, NEM выключен):**
  - `--extract` для видео из `tests/videos.toml` (+ контрольное удалённое):
    1. `YE7VzlLtp-4` (обычное, Big Buck Bunny): `ok=true`, `stage=Fast`, **5 413 мс** (повтор/обновлённый: 4 466–4 884 мс, ≤ 6 с ✅), 5 качеств (`720p · H.264` itag 136+140 … `144p · H.264`), кэш `from_cache=true elapsed_ms=0`.
    2. `dQw4w9WgXcQ` (музыкальное, Rick Astley): `ok=true`, `stage=Fast`, **4 682 мс** (≤ 6 с ✅), 6 качеств (`1080p`…`144p`, default `720p · H.264` itag 136+140), кэш `0 мс`.
    3. `C0DPdy98e4c` (короткое, 18 с): `ok=true`, `stage=Fast`, **4 238 мс** (≤ 6 с ✅), 4 качества (`480p`…`144p`, default `480p · H.264` itag 135+140), кэш `0 мс`.
    4. `07FYdnEawAQ` (18+ без cookies): Fast → Full, `ok=false`, `kind=AgeRestricted`, `l10n_key=error_age_restricted`, `update_suggested=false` ✅.
    5. `HtVdAasjOgU` (18+ embed, Witcher 3): Fast → **сработал полный путь `stage=Full`** с QuickJS (`88 678 мс`), найден `360p · H.264 · file` (`itag 18`, `muxed=1`), кэш `0 мс` ✅.
    6. `sJL6WA-aGkQ` (недоступное в регионе): Fast → Full, `ok=false`, `kind=GeoBlocked`, `l10n_key=error_geo_blocked`, `update_suggested=false` ✅.
    7. `aaaaaaaaaaa` (недоступное видео): на первом прогоне выявлен баг в `classify_stderr` — yt-dlp печатает `"This video is unavailable"` (со словом `is`), из-за чего ошибка падала в `Other` (`update_suggested=true`). Добавлена проверка `"video is unavailable"` + юнит-тест в `crates/yt-core/src/extract/runner.rs`; на повторном прогоне в ВМ: `kind=Unavailable`, `l10n_key=error_video_unavailable`, `update_suggested=false` ✅.
  - Обновление и откат движка в ВМ:
    - `--update-engine --force` с актуальным `VERSION.txt=2026.12.14.235905`: `ok=true outcome=UpToDate("2026.12.14.235905") ms=225 source=Bundled` ✅.
    - Подмена `tools\yt-dlp\VERSION.txt` на `2026.01.01.000000` → `--update-engine --force`: `ok=true outcome=Updated { from: "2026.01.01.000000", to: "2026.12.14.235905" } ms=4824 source=Updated` (SHA-256 из `SHA2-256SUMS` проверен, app-local UCRT `ucrtbase.dll` скопирован в новую папку версии, `self_test_version` пройден); повторный `--update-engine --force` → `UpToDate("2026.12.14.235905") ms=186`; `--extract YE7VzlLtp-4` обновлённым движком → `ok=true stage=Fast elapsed_ms=4884` ✅.
    - 3 сбоя подряд → автооткат: после порчи обновлённого `%LOCALAPPDATA%\Yutate\engine\yt-dlp\2026.12.14.235905\yt-dlp_x86.exe` три запуска `--extract YE7VzlLtp-4` дали `kind=EngineBroken update_suggested=true` (`rolled_back=false`, `rolled_back=false`, на 3-м `rolled_back=true engine_rollback version=2026.01.01.000000 source=Bundled`), `state.json` сбросился (`current=""`, `failures=0`), следующий `--extract YE7VzlLtp-4` прошёл `ok=true stage=Fast elapsed_ms=4466` на комплектном движке ✅.
- **Попутная находка в 1.A1 (исправлено минимально):**
  - В `yt_core::extract::formats::PlayableStreams::best_audio` при `Stage::Full` выбирался 6-канальный `itag 258` (388 кбит/с) вместо стерео `itag 140` (128 кбит/с) из-за `tbr.min(160.0)`. Добавлен разбор `audio_channels` и приоритет стерео (`audio_channels <= 2`) как в прототипе 0.5; в ВМ `Stage::Full` теперь выбирает `itag 140`.

### 1.A2. Плеер как компонент
Статус: done
Поток: А. Ветка `t/1.a2-player` от `main`.
Зачем: из прототипов 0.4/0.5 сделать переиспользуемый плеер без собственного окна (D-004).
Сделать:
- `media::Player` (имя на выбор): создаётся на общем D3D11-устройстве оболочки; `open(&PlayableStreams, QualityChoice)`; DASH через MSE по умолчанию, при ошибке MSE — прогрессивный itag 18; смена качества без перезапуска страницы (с сохранением позиции); play/pause/seek/seek_relative/volume; события: состояние, позиция, длительность, буфер, ошибка (человеческим текстом); `swapchain_handle()` для `VideoSurfaceHost`.
- Сетевая подача сегментов — как в 0.5 (rustls, заголовки yt-dlp, буфер ≤ 60 с, `Remove`), вынесена из `app` в `media`.
- Освобождение ресурсов при уходе со страницы; повторное открытие другого видео без утечек (10 открытий подряд — память не растёт больше чем на 10 МиБ).
Не делать: элементы управления (это A3).
Приёмка: флаг `--play <id>` (временное окно на базе старого `player_window` допустимо) играет 720p и 360p в ВМ; 10 открытий подряд без роста памяти; переключение качества с сохранением позиции.

**Handoff (1.A2, поток А, ветка `t/1.a2-player`, 2026-12-16):**
- **Что сделано:**
  - `crates/media/src/dash_net.rs` (0 `unsafe`): сетевой загрузчик DASH-сегментов перенесён из `app` в `media` — `reqwest` + `rustls` (общий клиент оболочки), передача `http_headers` из `yt-dlp`, `Range`-запросы с повторами и мгновенным возвратом `FetchError::Forbidden` при HTTP 403, разбор `ftyp`/`moov`/`sidx` (и запасные 512 КиБ-чанки при `NoSidx`), потолок буфера вперёд `≤ 60 с`, очистка старых диапазонов позади (`Remove`, порог 25 с → оставить 15 с) и после перемотки, очистка URL от query/подписей перед логом (`sanitize_url_for_log`).
  - `crates/media/src/player.rs`: переиспользуемый компонент `media::Player` без собственного окна на общем `ID3D11Device` + общем `IMFDXGIDeviceManager` оболочки:
    - `Player::new(d3d_device, tokio_handle, http, on_wakeup)` — автоопределение `CodecCaps` через `IsTypeSupported` (H.264 всегда первый, D-008);
    - `open(&PlayableStreams, QualityChoice)` (`Auto { max_height }`, `Option(QualityOption)`, `ProgressiveFallback`) — DASH через MSE по умолчанию, автоматический откат на прогрессивный `itag 18` при синхронной или асинхронной ошибке MSE (если `muxed` отсутствует в кэше `visionos` — выставляется `PlayerError::needs_progressive_reextract`, чтобы вызывающий мог запустить `Extractor::extract_full`);
    - `set_quality(QualityChoice)` — переключение качества с сохранением позиции (`pending_seek`, загрузка DASH-сегментов напрямую с нужной позиции), состояния паузы, громкости и размера видеообласти;
    - `play()`, `pause()`, `toggle_play_pause()`, `seek()`, `seek_relative()`, `set_volume()`, `set_muted()`, `set_video_size()`, `swapchain_handle()` (кэшируемый `HANDLE` с RAII-закрытием через `CloseHandle`), `reset_device()` (для `Page::on_device_lost`), `close()` / `Drop`;
    - `poll() -> Vec<PlayerEvent>` — неблокирующая обработка событий на UI-потоке (`StateChanged`, `PositionChanged`, `DurationChanged`, `BufferChanged`, `SwapchainChanged`, `QualityChanged`, `FirstFrameReady`, `Seeked`, `Ended`, `Error(PlayerError)` с `l10n_key()` для RU/EN/UK).
  - `crates/media/src/mse.rs` и `crates/media/src/lib.rs`:
    - разрыв цикла COM-ссылок `MediaEngine -> MseExtensionBridge -> MSE` через `BridgeMseSlot` (`Send + Sync`), явные `Pause` → `Abort` + `RemoveSourceBuffer` → `IMFShutdown::Shutdown` (если реализован) → `IMFMediaEngine::Shutdown`, счётчик живых COM-коллбэков `live_mse_com_counts()`;
    - `flush_d3d11_device`: `ID3D11DeviceContext::ClearState` + `Flush` и `IDXGIDevice3::Trim` (Windows 8.1+) при закрытии сессии;
    - управление громкостью/mute/auto_play и `buffered_ranges()` на `MediaEnginePlayer` (Windows 8+);
    - устранена утечка системных хэндлов `GetVideoSwapchainHandle()` (каждый вызов выдавал новый `HANDLE` ядра; теперь хэндл кэшируется в `Player` и закрывается через `CloseHandle`).
  - `crates/metro-ui/src/l10n.rs` и `crates/metro-ui/src/player_window.rs`:
    - добавлены ключи `player_error_*` в `Strings::error_text` и локализованный суффикс `quality_progressive_suffix` (RU/EN/UK);
    - добавлены `PlayerHost::clear_video_surface()`, клавиша `Q` (`PlayerKey::Quality`) и асинхронный `PlayerHost::request_close()` через `PostMessageW(WM_CLOSE)` (исправлена реентрантная паника `RefCell already mutably borrowed` при вызове из `on_tick`).
  - `crates/app/src/player_component.rs` + `crates/app/src/main.rs`: флаг `--play <id>` (плюс `--play-quality`, `--switch-quality-after-ms`, `--force-mse-fallback`, `--reopen-cycles`, `--ytdlp`, `--qjs`) для ручной и автоматической проверки `media::Player`.
- **Зависимости и системные DLL (правила 5 и 11):**
  - **0 новых внешних крейтов** в `Cargo.lock` (`crates/media` подключил уже имеющиеся в workspace `yt-core`, `reqwest`, `tokio` и фичу `Win32_Graphics_Dxgi` у `windows` для `IDXGIDevice3::Trim`, Windows 8.1+).
  - **0 новых системных DLL:** `cargo xtask deps-check` (debug и release) **13/13 PASS** (`advapi32`, `bcrypt`, `d2d1`, `d3d11`, `dcomp`, `dwrite`, `kernel32`, `mfplat`, `ntdll`, `ole32`, `oleaut32`, `user32`, `ws2_32`); белый список `xtask/allowed-dlls.txt` не менялся.
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **4 349 952 Б (~4,15 МиБ)** (бюджет ≤ 15 МиБ).
- **Оценка памяти новых структур (правило 4):**
  - `DashTrackIndex` + `init_bytes`: ≤ `2 МиБ` на дорожку (`MAX_INIT_SIDX_BYTES`), фактически 1–40 КиБ.
  - В полёте одновременно не более 1 сегмента на дорожку (`MAX_SEGMENT_BYTES = 8 МиБ`, фактически 0,5–2 МиБ).
  - Буфер MSE ограничен `MAX_BUFFER_AHEAD_SECS = 60 с` + автоматическая очистка позади (`Remove`, > 25 с → оставить 15 с).
  - Кэш `PlayableStreams` внутри `Player`: ~10–30 КиБ.
  - Итого в ВМ (Windows 8.1 x86): простой 17,5–18,8 МиБ, 360p DASH/progressive 51–59 МиБ, 720p DASH 85–97 МиБ (пик 97,4 МиБ при бюджете ≤ 250 МиБ ✅).
- **Как проверено (команды и цифры):**
  - `cargo xtask check`: PASS (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **111/111 юнит-тестов** включая 13 в `media`, сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - **Стенд C (ноутбук, `i686-win7` release, `--max-feature-level=9_3`):**
    - `--play YE7VzlLtp-4 --switch-quality-after-ms 7000:360p`: 720p (`1280x720`, first frame 798 мс) → 360p (`640x360`, переключение за 339 мс, `before_pos=7.50 → after_pos=7.50`, `drift=+0.00 с`, 0 пропущенных кадров) ✅.
    - `--play YE7VzlLtp-4 --force-mse-fallback`: откат на прогрессивный `itag 18` (`640x360`, `mode=Progressive`, `fell_back=true`, first frame 464 мс, 568 кадров, 0 пропущенных, WS 101,96 МиБ) ✅.
    - `--play YE7VzlLtp-4,C0DPdy98e4c --reopen-cycles 10`: 10/10 циклов, `ws_first=100.15 → ws_last=108.84` (`ws_delta=+8.69 МиБ ≤ 10 МиБ` ✅), `commit_delta=+7.04 МиБ`, после `close()` WS 83,59 МиБ, `live_com=0/0/0/0`.
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry Enterprise x86, AMD-V, `--max-feature-level=9_3`):**
    - `player_caps video=[H264] opus_audio=false` (точное соответствие 8.1).
    - **720p → 360p с сохранением позиции (`a2-switch-final.log`, скриншоты `a2-switch-final-1.png` и `a2-switch-final-2.png`):** `YE7VzlLtp-4` извлечён за 2 449 мс (`Fast`), 720p `1280x720` first frame **646 мс**, буфер `V 57s / A 53s` (≤ 60 с), WS **94,6–95,4 МиБ**; переключение на `360p · H.264` (`640x360`) за **181 мс**, `before_pos=9.20 → after_pos=9.21` (**`drift=+0.01 с`**), состояние `Playing` без ложной `Buffering`, WS снизился до **57,6–58,0 МиБ**, `had_error=false` ✅.
    - **Автооткат MSE → `itag 18` (`a2-fallback-itag18.log`, скриншот `a2-fallback-itag18-1.png`):** `YE7VzlLtp-4` (`Stage::Full`, 21,16 с, аудио `itag 140`), принудительный сбой MSE → автооткат `mode=Progressive fell_back=true` (`360p · H.264 · запасной`, `itag 18`, `640x360`), first frame **736 мс**, 794 кадра, 1 пропущен (**0,13%**), 24 к/с, WS **54,6–59,2 МиБ**, commit **34,6 МиБ** ✅.
    - **10 открытий подряд без утечек (`a2-reopen10-full.log`, чередование `YE7VzlLtp-4` 720p и `C0DPdy98e4c` 360p):**
      - простой до цикла 1: WS `18,76 МиБ`, commit `3,64 МиБ`;
      - нечётные (720p `1280x720`): цикл 1 `90,15` → цикл 3 `92,79` → цикл 5 `88,89` → цикл 7 `93,99` → цикл 9 `93,24 МиБ` (рост **+3,09 МиБ** ≤ 10 МиБ ✅);
      - чётные (360p `480x360`): цикл 2 `52,10` → цикл 4 `51,57` → цикл 6 `51,17` → цикл 8 `51,45` → цикл 10 `50,71 МиБ` (**-1,39 МиБ** ✅);
      - после `player.close()` (+1 с): WS **`24,43 МиБ`**, commit **`9,65 МиБ`**, пик `94,35 МиБ`, `live_com=0/0/0/0`, `pass_10mib=true` ✅.
- **Что не сделано / заметки для 1.A3:**
  - Элементы управления поверх видео — задача 1.A3 (по контракту `VideoSurfaceHost` из `docs/ARCHITECTURE.md`).
  - Внимание для 1.A3: на одном из прогонов на хосте `visionos` вернул HTTP 403 на сегменте `#10` (YouTube периодически отдаёт 403 на `visionos` без cookies); `media::Player` отдаёт `PlayerErrorKind::Forbidden` (`needs_reextract() == true`), поэтому страница видео в 1.A3 должна по `err.needs_reextract()` вызывать `services::invalidate_streams` и переизвлекать (или `extract_full` при отсутствии `itag 18`).
- **Bundle для оркестратора:** `target\a2.bundle` (`git bundle create target\a2.bundle origin/main..t/1.a2-player`).

### 1.A3. Страница видео и элементы управления
Статус: done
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

**Handoff (1.A3, поток А, ветка `t/1.a3-video-page`, 2026-12-16):**
- **Что сделано:**
  - `crates/app/src/pages/video.rs` (`VideoPage`, 0 `unsafe`, заменила временную `video_stub.rs` во всех точках перехода: `home.rs`, `search.rs`, `channel.rs`, `playlist.rs`, `pages/mod.rs`):
    - **Раскладка (1366×768, `docs/DESIGN.md`):** слева видео 16:9 (~63% рабочей ширины, `760×427` DIP на 1366×728), под ним название, просмотры/дата/подписчики, кнопка «Открыть канал: …» (`→ ChannelPage`), кнопка «Показать описание ▾» / «Свернуть описание ▴» и превью описания; справа колонка «Далее» (`VerticalList` + `draw_compact_video_row`), а при раскрытии описания — прокручиваемая панель полного описания с колёсиком мыши и сенсорным перетаскиванием, не перекрывающая видео.
    - **Плеер (`media::Player` через `VideoSurfaceHost`):** создаётся на общем `ctx.d3d_device()`, извлечение (`DataRequest::Streams`) и загрузка деталей (`DataRequest::Video`) стартуют сразу в `on_enter`, воспроизведение начинается автоматически. Пробуждение UI-потока от фоновых потоков MF/tokio через `UiMessageSender` (`PlayerWakeup`), таймер опроса 100 мс без лишней перерисовки UI-оверлея при скрытом HUD. Поддержаны `on_device_lost` (`player.reset_device`), чистое освобождение (`player.close()` + `clear_swapchain()` в `on_leave`), автоматическое переизвлечение (`DataRequest::StreamsFull`) при `PlayerError::needs_reextract()` (HTTP 403 / отказ MSE без `itag 18`) с немедленным закрытием старой сессии плеера, чтобы параллельная дорожка не перебивала переизвлечение.
    - **HUD (`metro_ui::widgets::hud_logic`):** `SeekBar` (зона касания 40 px, отображение буфера, подсказка времени над ползунком, перемотка один раз при отпускании), `TapDetector` (одиночный тап с задержкой 300 мс = скрыть/показать HUD; двойной тап по левому/правому краю и серия тапов = ∓10 с со значком обратной связи; двойной тап по центру = полный экран), `AutoHide` (3 с, держится на паузе/перетаскивании/открытом меню качества/загрузке), `key_command` (пробел/K, J/L, ←/→, F, F11, Esc), `format_position`, `clamp_seek`. Кнопка качества с кодеком (`720p · H.264 ▴`) открывает всплывающее меню всех доступных вариантов и переключает качество без перезапуска страницы с сохранением позиции. Иконки паузы (`||`) и полного экрана (4 уголка наружу/внутрь) рисуются геометрически без зависимости от шрифтовых глифов Windows 8.1.
    - **Состояния:** загрузка («Готовлю видео…» + `ProgressRing` поверх затемнённого постера `hqdefault.jpg`), буферизация (`ProgressRing` + «Буферизация…»), завершение («Посмотреть снова»), ошибка с понятным текстом `ctx.strings().error_text(key)` и одной кнопкой — «Обновить видеодвижок» (`services::maybe_update_engine(ctx, true)` при `engine_update_suggested`, с автоповтором после `Updated`) либо «Повторить».
    - **История и продолжение:** `services::record_view` при входе (без затирания прежней позиции), каждые 10 с активного воспроизведения, при паузе/перемотке/завершении и в `on_leave` (только если воспроизведение реально стартовало). При повторном входе в видео из истории — продолжение с сохранённой позиции через `media::Player::open_at`, если до конца осталось больше 30 с (`compute_resume_position`).
  - **Небольшие доработки смежных модулей (в рамках 1.A3):**
    - `crates/media/src/player.rs`: добавлен `Player::open_at(&PlayableStreams, QualityChoice, start_at_secs)` (переиспользует внутренний `open_resolved` для прямого старта DASH с нужного сегмента при продолжении из истории).
    - `crates/media/src/mse.rs`: кэширование `detect_codec_caps_headless()` через `OnceLock`, чтобы повторные переходы на `VideoPage` не пересоздавали пробный `IMFMediaEngine`.
    - `crates/app/src/services.rs`: добавлены `DataRequest::StreamsFull(id)`, `set_extractor_caps(...)` и опциональные `set_extractor_overrides(...)` для локального запуска с `--ytdlp`/`--qjs`.
    - `crates/metro-ui/src/l10n.rs`: добавлены локализованные строки 1.A3 (RU/EN/UK, аддитивно).
    - `crates/metro-ui/src/shell.rs` (попутный баг, выявленный при проверке полного экрана): исправлена реентрантная паника `RefCell already borrowed` при `SetFullscreen(true)` / `RequestExit` (`SetWindowPos` синхронно диспатчил `WM_SIZE` в `shell_wnd_proc` при активном `SHELL_STATE.borrow_mut()`; добавлены `try_borrow_mut()`, явный `gfx.resize` после `SetWindowPos` в `apply_fullscreen` и асинхронный `PostMessageW(WM_CLOSE)` для `RequestExit`).
  - **Повторяемый сквозной автотест (`--video-selftest`):**
    - Добавлен флаг `yutate.exe --video-selftest [--video-selftest-cycles=N]` (по умолчанию `N=10`) и поддержка в `cargo xtask vm-run --release --video-selftest --tools=target\vm-tools`.
    - Прогоняет весь сценарий: поиск («космос») → видео 1 (720p) → перемотка (~30%) → меню качества → переключение на 360p с проверкой дрейфа → полный экран (`1366×768`) → выход и назад → видео 2 (720p, ~45%) → назад к главной (история с прогрессом) → повторный вход из истории с проверкой продолжения → 10 переходов видео ↔ результаты с замером WS/Commit и `live_mse_com_counts()`.
    - Прежний `--shell-selftest` (1.B3) полностью сохранён и проверен.
- **Зависимости и системные DLL (правила 5 и 11):**
  - **0 новых внешних крейтов**, `Cargo.lock` не менялся.
  - **0 новых системных DLL:** `cargo xtask deps-check` (debug и release) **13/13 PASS** (`advapi32`, `bcrypt`, `d2d1`, `d3d11`, `dcomp`, `dwrite`, `kernel32`, `mfplat`, `ntdll`, `ole32`, `oleaut32`, `user32`, `ws2_32`); `xtask/allowed-dlls.txt` не менялся.
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **4 712 448 Б (~4,49 МиБ)** (бюджет ≤ 15 МиБ).
- **Оценка памяти новых структур (правило 4):**
  - `VideoPage` (состояние HUD, меню качества ≤ 10 пунктов, `VideoDetails` + список «Далее» ~20 карточек): ~20–40 КиБ; `media::Player` и `ImageCache` работают в пределах ранее зафиксированных лимитов (`MSE ≤ 60 с`, `ImageCache ≤ 40 МиБ ОЗУ / 200 МиБ диск`, `GPU-кэш ≤ 64 битмапа`).
  - В `on_leave` `Player` полностью закрывается и освобождается, `VideoSurfaceHost::clear_swapchain()` отвязывает swapchain, `IDXGIDevice3::Trim()` возвращает память ОС.
- **Как проверено (команды и цифры):**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **135/135 тестов** — 18 `app` включая 3 новых теста `pages::video`, 13 `media`, 23 `metro-ui`, 11 `platform`, 4 `updater`, 7 `xtask`, 53 + 6 фикстур `yt-core`, сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - `cargo xtask build --release` + `cargo xtask deps-check --release`: **PASS** (4,49 МиБ, 13/13 DLL).
  - **Стенд C (ноутбук, `i686-win7` release, `--max-feature-level=9_3`):**
    - `--video-selftest --video-selftest-cycles=2`: **PASS** (`v1_h=720`, `q_switched="360p · H.264"`, `drift=+0.15 с`, `fs=true`, `history_prog=true`, `resume_ok=true (53.7→53.7)`, `peak_ws=160.52 МиБ`, `live_com=0/0/0/0`).
    - `--shell-selftest` (регрессия 1.B3): **PASS** (`suggest=8`, `search=20`, `load_more=58`, `ch_videos=30`, `ch_playlists=9`, `playlist=14`, `history=2`, `peak_ws=71.07 МиБ`).
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry Enterprise x86, 1366×768, чистый снимок «чистая Industry x86» не менялся, блокировка `test-myt.lock` соблюдена):**
    - Команда: `cargo xtask vm-run --release --video-selftest --tools=target\vm-tools` (`--max-feature-level=9_3`, лог `target/vm-run/yutate-video-selftest-default-9_3.log`):
      - Старт (первый кадр): WS **20,86 МиБ**, Commit **4,20 МиБ**.
      - Видео 1 (`4SYXXGmN5jo`, 23:57): `Fast` 4 758 мс, `720p · H.264` DASH MSE, первый кадр **1 166 мс**, WS **97,66 МиБ**.
      - Перемотка (~30%): `target=430.9 → pos=431.06 с` (`7:11 / 23:56`), WS **112,76 МиБ**.
      - Смена качества: меню из 6 вариантов H.264 → `360p · H.264` (`640×360`), `before_pos=438.36 → after_pos=438.38` (**`drift=+0.02 с`**), WS снизился до **71,72 МиБ**.
      - Полный экран: `1366×768` поверх панели задач, WS **84,50 МиБ**, выход и возврат к поиску.
      - Видео 2 (`BBbfDz_B_3w`, 1:11:44): `Fast` 3 061 мс, `720p · H.264`, первый кадр **591 мс**, перемотка на 45% (`32:17`), WS **103,88 МиБ**.
      - Главная (история): 2 видео с полосками прогресса (**31%** и **45%**), WS **50,71 МиБ**.
      - Повторный вход в видео 1 из истории: кэш `0 мс`, `expected_pos=447.45 → actual_pos=447.56` (**`resume_ok=true`**), WS **96,73 МиБ**.
      - **10 переходов видео ↔ результаты (`cycles=10/10`):**
        - Нечётные (`4SYXXGmN5jo`, 720p): цикл 1 `107,96` → цикл 9 `101,80 МиБ` (**`-6,16 МиБ` ≤ 10 МиБ ✅**).
        - Чётные (`BBbfDz_B_3w`, 720p): цикл 2 `109,21` → цикл 10 `104,86 МиБ` (**`-4,35 МиБ` ≤ 10 МиБ ✅**).
        - На странице поиска после возврата: цикл 1 `55,09` → цикл 10 `47,80 МиБ` (**`-7,30 МиБ` ≤ 10 МиБ ✅**, commit `+1,38 МиБ`), `live_com=0/0/0/0` на каждом цикле ✅.
        - Пик памяти за весь прогон (720p + UI + кэш миниатюр): **113,05 МиБ** (бюджет ≤ 250 МиБ ✅).
      - Итог: **`selftest_status=PASS`**, `status=exited_cleanly`.
    - **Снимки экрана ВМ (все 9 проверены визуально, `target/vm-run/`):**
      - `screenshot-video-selftest-default-9_3-video_search_results.png` — результаты поиска «космос»;
      - `screenshot-video-selftest-default-9_3-video_playing.png` — страница видео 720p (HUD, «Далее», кнопка канала, описание);
      - `screenshot-video-selftest-default-9_3-video_seeked.png` — после перемотки на 30% (`7:11 / 23:56`);
      - `screenshot-video-selftest-default-9_3-video_quality_menu.png` — меню качества с кодеками (`1080p..144p · H.264`);
      - `screenshot-video-selftest-default-9_3-video_quality_switched.png` — `360p · H.264` на `7:18 / 23:56` + геометрическая иконка полного экрана;
      - `screenshot-video-selftest-default-9_3-video_fullscreen.png` — полноэкранный режим `1366×768` с верхней полосой `←`, названием и нижним HUD;
      - `screenshot-video-selftest-default-9_3-video_second.png` — второе видео 720p (`32:17 / 1:11:43`);
      - `screenshot-video-selftest-default-9_3-video_home_history.png` — возврат на главную, «Недавно просмотренные (2)» с полосками прогресса 45% и 31%;
      - `screenshot-video-selftest-default-9_3-video_resumed.png` — повторный вход из истории с продолжением с `7:27 / 23:56`.
- **Что не сделано / заметки для оркестратора:**
  - Кнопки аккаунта («Нравится», «Подписаться», «В плейлист») не делались — по плану 1.B4/после слияния.
  - На реальном сенсорном экране планшета (двойной тап пальцем) не проверялось из-за отсутствия планшета (логика `TapDetector` и `SeekBar` покрыта юнит-тестами и общим трактом `WM_POINTER` из 1.B1).
  - Рекомендация к 1.B1 (`metro-ui/src/shell.rs`): в заголовке окна кнопка `fs_btn` использует глиф `❐` (`U+2750`), который в системном `Segoe UI` на Windows 8.1 отсутствует (отображается квадратиком); в HUD `VideoPage` заменили на геометрические уголки, в шапке оболочки стоит сделать аналогично в C1.
- **Bundle для оркестратора:** `target\a3.bundle` (`git bundle create target\a3.bundle origin/main..t/1.a3-video-page`).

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
Статус: done (живая проверка в ВМ и на ноутбуке 8/8, фикстуры и исправления — Handoff 1.B3)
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
Статус: done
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

**Ревью 1.A1/1.A2 и 1.B3 (оркестратор, 2026-12-16): принято, слито в main.**
- A2: `media::Player` на общем устройстве, откат MSE → itag 18, смена качества за 181 мс с дрейфом 0,01 с, 10 открытий +3 МиБ, 720p в ВМ ≤ 97 МиБ — в бюджете. Найденная утечка HANDLE swapchain исправлена — хорошо.
- B3: страницы на `services`/`FeedState`, живые фикстуры InnerTube и 4 правки разбора; в ВМ сквозной самотест PASS, 52 к/с, ≤ 70 МиБ.
- Для A3: `VideoStubPage` заменить настоящей страницей (переиспользовать её разметку «Далее» и запись истории), плеер — `media::Player`, HUD — `hud_logic`.

### 1.B4. Аккаунт: экран входа с QR-кодом и лента подписок (после подарка не блокирует)
Статус: done (живое подтверждение кода в ВМ и непустая лента подписок — за владельцем)
Поток: Б. Ветка `t/1.b4-account` от main.
Зачем: вход в Google (0.7 готов на уровне данных и CLI) и подписки — без них клиент не заменяет официальный.
Сделать:
- Кнопка «Войти» в панели команд главной (видна, только если `account::session()` есть). Экран входа: крупный код `user_code`, адрес `google.com/device`, **QR-код** на `DeviceCode::qr_url()` (крейт `qrcodegen` разрешён оркестратором: чистый Rust, без зависимостей; рисовать модулями через Direct2D, тихая зона 4 модуля), таймер «Код действует N мин», опрос `auth::poll_token` в фоне с учётом `SlowDown`, «Отмена». После входа — «Вы вошли» и возврат.
- На главной при входе — плитки «Подписки»: каналы из `DataApi::subscriptions` (все страницы, кэш на сессию), лента новых видео — RSS этих каналов (`InnerTubeClient::rss`, по 4 параллельно, без квоты), слияние по дате, 60 последних. Страница «Все подписки» — список каналов → страница канала из B3.
- Кнопку «Нравится» на странице видео не делать (её добавит A3 после слияния); здесь только запросы в `services`: `DataRequest::Subscriptions`, `SubscriptionFeed`, `Rating(id)`, `Rate(id, Rating)` через `account::session()`.
- «Выйти» (с подтверждением) → `AuthSession::sign_out`.
- Ошибки — `error_text` (ключи `error_auth_*`, `error_quota_exceeded` уже есть). `NeedsRelogin` → снова экран входа.
Приёмка: в ВМ и на ноутбуке вход тестовым аккаунтом по QR/коду, лента подписок, выход; токен переживает перезапуск; снимки экрана; `oauth.json` не попадает в git и логи.

**Handoff (1.B4, поток Б, ветка `t/1.b4-account`, 2026-12-16):**
- **Что сделано (0 новых `unsafe`, файл `pages/video_stub.rs` не тронут, кнопка «Нравится» на странице видео не добавлялась):**
  - `crates/app/src/services.rs`:
    - Добавлены запросы через `account::session()`: `DataRequest::Subscriptions`, `DataRequest::SubscriptionFeed`, `DataRequest::Rating(String)`, `DataRequest::Rate(String, Rating)`, а также `StartDeviceFlow`, `PollDeviceToken`, `SignOut` (ответы `DataResult::Subscriptions`, `SubscriptionFeed(SubscriptionFeedData)`, `Rating`, `Rated`, `DeviceCode`, `DevicePoll(DevicePollResult)`, `SignedOut`);
    - `DataError` расширен полем `needs_relogin: bool` и `From<AuthError>` (ошибки идут через `ctx.strings().error_text(e.l10n_key)`);
    - `DataRequest::Subscriptions` собирает все страницы `DataApi::subscriptions` (с кэшем на сессию, дедупликацией по `channel.id`, приведением аватарок к JPEG через `yt_core::thumbs::avatar_jpeg` и сериализацией параллельных запросов через `tokio::sync::Mutex`);
    - `DataRequest::SubscriptionFeed` использует кэшированный список каналов и опрашивает `InnerTubeClient::rss` ровно по 4 параллельных воркера (без квоты Data API, с таймаутом 8 с на канал), парсит RFC 3339 с часовыми поясами, сливает по дате публикации (от новых к старым, без дублей) и оставляет до 60 последних видео;
    - При `PollOutcome::Granted` сохранение токенов через DPAPI (`session.sign_in`) выполняется в `tokio::task::spawn_blocking`, чтобы UI-поток никогда не трогал диск; `SignOut` вызывает `AuthSession::sign_out` и очищает кэш подписок.
  - `crates/app/src/pages/login.rs` (`LoginPage`):
    - Экран входа в стиле Windows 8.1 Modern UI: QR-код на `DeviceCode::qr_url()` (`qrcodegen 1.8.0`, ECC Medium, матрица предвычисляется один раз и рисуется модулями через Direct2D с привязкой к сетке физических пикселей, склейкой горизонтальных серий и тихой зоной ровно 4 модуля), короткий адрес `google.com/device`, крупный код `user_code` (`TextStyle::PageTitle`), таймер «Код действует N мин», фоновый опрос `PollDeviceToken` с учётом `SlowDown` и допуском до 3 кратковременных сетевых сбоев, кнопка «Отмена», экран «Вы вошли» с автовозвратом, ошибки через `error_text`.
  - `crates/app/src/pages/subscriptions.rs` (`SubscriptionsPage`):
    - Страница «Все подписки»: виртуализированный список каналов (`VerticalList<ChannelCard>`) с JPEG-аватарками (`ImageCache` + фоллбэк-монограмма), числом каналов, кнопкой «Обновить» (и в панели команд), переходом по клику на `ChannelPage` (1.B3) и перенаправлением на `LoginPage` при `NeedsRelogin`.
  - `crates/app/src/pages/home.rs` (`HomePage`):
    - В панели команд: «Войти» (видна только если `account::session().is_some()` и вход не выполнен), либо «Обновить» и «Выйти» при входе;
    - При входе на главной показываются вкладки-pivot «Подписки» (до 60 последних видео из RSS в общей `HorizontalTileGrid`) и «Недавно просмотренные» + кнопка «Все подписки ›» → `SubscriptionsPage`; при `NeedsRelogin` — тост и переход на `LoginPage`;
    - «Выйти» открывает подтверждение в стиле Windows 8.1 (`MessageDialog` поверх страницы, Esc/клик снаружи отменяют) → `DataRequest::SignOut` → тост и возврат к виду без входа;
    - Режим `--shell-selftest` сохранён без регрессий (игнорирует локальный аккаунт хоста для детерминизма 1.B3).
  - `crates/metro-ui/src/l10n.rs`: добавлены все строки экрана входа, подписок, подтверждения выхода и форматирования дат/просмотров RSS для RU, EN и UK.
  - `crates/app/src/main.rs` и `crates/app/src/account.rs`: предзагрузка `account::session()` до старта цикла сообщений (UI-поток не читает диск), вспомогательные флаги `--open-login` / `--open-subscriptions` для проверок, юнит-тест `dpapi_file_store_persists_across_sessions_and_clears`.
  - `xtask/src/vm_run.rs` и `xtask/src/main.rs`: добавлены флаги `--oauth[=<файл>]` (копирует `oauth.local.json` в `C:\Users\<user>\oauth.json` рядом с `yutate.exe` в ВМ без вывода содержимого), `--open-login`, `--open-subscriptions`, `--exit-after-ms=<мс>`.
- **Зависимости и системные DLL (AGENTS.md, правила 5 и 11):**
  - Добавлен 1 разрешённый оркестратором крейт: `qrcodegen 1.8.0` (чистый Rust, **0 транзитивных зависимостей**, лицензия **`MIT`**, размер `.crate` **15 014 Б ≈ 14,7 КиБ**, собирается из коробки на `i686-win7-windows-msvc` `+crt-static`). В `crates/app/Cargo.toml` также явно указана уже используемая в workspace фича `tokio/sync`.
  - **0 новых системных DLL:** `cargo xtask deps-check` (debug и release) **13/13 PASS** (`advapi32`, `bcrypt`, `d2d1`, `d3d11`, `dcomp`, `dwrite`, `kernel32`, `mfplat`, `ntdll`, `ole32`, `oleaut32`, `user32`, `ws2_32`); белый список `xtask/allowed-dlls.txt` не менялся.
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **4 755 968 Б (~4,54 МиБ)** (бюджет ≤ 15 МиБ).
- **Оценка памяти новых структур (правило 4):**
  - `AccountCache` (кэш сессии): до `MAX_SUBSCRIPTION_CHANNELS = 1000` `ChannelCard` (лимит `MAX_SUBSCRIPTION_PAGES = 20` страниц, типично 10–100 каналов ≈ 5–30 КиБ, потолок ≤ 300 КиБ) + до `SUBSCRIPTION_FEED_LIMIT = 60` `VideoCard` (≤ 25 КиБ).
  - Временный буфер сборки RSS: до `MAX_RSS_CHANNELS = 250` каналов × 15 записей = до 3 750 временных структур (~600 КиБ пик на время слияния, затем обрезается до 60).
  - `QrMatrix`: `33×33` байт ≈ **1,1 КиБ** (вычисляется один раз при получении кода).
  - `HomePage` переиспользует одну общую `HorizontalTileGrid` для вкладок «Подписки» и «Недавно просмотренные» (не удваивает пул поверхностей DirectComposition).
- **Как проверено (команды и цифры):**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **138/138 тестов** — включая 21 в `app` с новыми тестами QR-кода, форматирования URL/таймера, разбора RFC 3339, слияния/дедупликации/лимита 60 RSS, `NeedsRelogin` и DPAPI-персистентности между сеансами, 13 `media`, 23 `metro-ui`, 11 `platform`, 4 `updater`, 7 `xtask`, 53 `yt-core`, 6 фикстур InnerTube; сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - `cargo xtask build --release` + `cargo xtask deps-check --release`: **PASS** (4,54 МиБ, 13/13 DLL).
  - **Стенд C (ноутбук, `i686-win7` release, `--max-feature-level=9_3`, с сохранённым DPAPI-токеном тестового аккаунта — подтверждает сохранение токена после перезапуска):**
    - `yutate.exe --account-test`: `subscriptions ok=true first_page=0 ms=256`, `playlists ok=true count=0 ms=211`, `rating ok=true video=dQw4w9WgXcQ rating=none` ✅.
    - Главная при входе (`screenshot-host-signedin-home.png`): автоматическая расшифровка DPAPI-токена после перезапуска, `subscriptions: loaded 0 channels via Data API`, вкладки «Подписки» / «Недавно просмотренные (2)» и кнопка «Все подписки ›», WS **46,78 МиБ**, `avg_draw_ms = 0,01 мс` ✅.
    - «Все подписки» (`screenshot-host-subscriptions.png`): заголовок «Все подписки», «Каналов: 0», кнопка «Обновить», WS **46,80 МиБ** ✅.
    - Экран входа (`--open-login`): реальный запрос Google `device/code`, `login_screen_ready qr_size=33 expires_s=1800 interval_s=5`, WS **47,88 МиБ**, **60,42 к/с** ✅.
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry Enterprise x86, 1366×768, `--max-feature-level=9_3`, снимок «чистая Industry x86» не менялся, с атомарной блокировкой `C:\agent-projects\test-myt.lock`):**
    - `cargo xtask vm-run --release --oauth --open-login`: `oauth.local.json` скопирован как `C:\Users\user\oauth.json`, реальный ответ Google `device/code` → `login_screen_ready qr_size=33 expires_s=1800 interval_s=5`, WS **23,05 → 27,66 МиБ**, Commit **9,33 МиБ**, **57,40 к/с** (`avg_draw_ms = 0,01 мс`), чистое завершение; снимок `target/vm-run/screenshot-login.png` проверен визуально (чёткий QR-код с тихой зоной 4 модуля, `google.com/device`, крупный код, спиннер + «Код действует 30 мин», «Отмена`) ✅.
    - `cargo xtask vm-run --release --oauth --no-restore --cli="--account-test"`: подтверждено чтение `oauth.json` рядом с `yutate.exe` (`err=not_signed_in`, а не `not_configured`) ✅.
    - `cargo xtask vm-run --release --oauth --no-restore --shell-selftest`: **PASS** (`suggest=8 search=20 load_more=39 ch_videos=30 ch_playlists=9 playlist=14 history=1`, WS **55,39 МиБ**, пик **65,76 МиБ**, **47,87 к/с**, 0 ошибок декода) — регрессий в 1.B3 нет ✅.
  - **Проверка секретов:** `oauth.local.json` в `.gitignore` (в `git status` не попадает), по всем логам `target/vm-run/*.log` поиск `GOCSPX`/`ya29.`/`1//`/`client_secret`/`refresh_token`/`access_token` дал 0 совпадений ✅.
- **Что требует участия владельца (не выполнено автоматически):**
  - В ВМ `test-myt` живое подтверждение кода на странице Google (`google.com/device`) требует входа владельца в тестовый аккаунт Google в браузере (и для проверки непустой ленты подписок тестовый аккаунт сейчас имеет 0 подписок — стоит подписаться на 2–3 канала на YouTube). Также на ноутбуке реальный `SignOut` не запускался намеренно, чтобы не отозвать действующий refresh-токен владельца.
  - Команды для быстрой живой проверки владельцем в ВМ (при свободной `test-myt.lock`):
    1. `cargo xtask vm-run --release --oauth --open-login --gui --exit-after-ms=600000` — откроет экран с QR-кодом и кодом в окне ВМ на 10 мин; подтвердить тестовым аккаунтом на `google.com/device` (или по QR) → увидеть «Вы вошли», возврат на главную и загрузку ленты «Подписки» + страницу «Все подписки».
    2. `cargo xtask vm-run --release --oauth --no-restore --gui --exit-after-ms=120000` — перезапуск приложения в ВМ: убедиться, что токен пережил перезапуск (сразу открывается вкладка «Подписки»), открыть панель команд (`…` или правый клик) → «Выйти» → подтвердить.
- **Bundle для оркестратора:** `C:\agent-projects\youteight-b\target\b4.bundle` (`git bundle create target\b4.bundle origin/main..t/1.b4-account`).

**Ревью 1.A3 и 1.B4 (оркестратор, 2026-12-16): принято, слито в main.**
- A3: сквозной `--video-selftest` в ВМ PASS — 720p первый кадр 0,6–1,2 с, смена качества с дрейфом 0,02 с, полный экран, продолжение из истории, 10 переходов без роста памяти, пик 113 МиБ. Исправлена реентрантная паника оболочки при полном экране.
- B4: QR (qrcodegen 1.8.0, без зависимостей) + device flow, подписки через Data API + RSS, выход с подтверждением; секретов в логах нет. Конфликт с A3 (home.rs, services.rs, main.rs, vm-run) разрешён оркестратором.
- В C1: глиф `❐` у кнопки полного экрана в шапке оболочки нет в Segoe UI 8.1 — заменить геометрией, как в HUD A3.

### 1.C1. Упаковка и релиз-кандидат
Статус: review → done после публикации релиза (оркестратор 16.12: принято, слито; прогон на чистой ВМ PASS)
Исполнитель: оркестратор + один поток (ветка `t/1.c1-release`).
Сделать:
- Архив `Yutate-26.12.20.N-win-x86.zip`: `yutate.exe`, `tools\yt-dlp\…`, `tools\qjs.exe`, app-local UCRT для yt-dlp (если решено в A1), `Прочитай меня.txt` — простая инструкция на русском (распаковать в «Документы», создать ярлык, что делать при ошибке и как отправить «Отчёт для разработчика»).
- GitHub Actions: workflow релиза по тегу `v*` — сборка, `deps-check`, сборка qjs, загрузка yt-dlp nightly, проверка SHA256, упаковка, публикация релиза.
- Прогон на **чистом** снимке ВМ: распаковать → запустить → поиск → 5 видео разных типов → канал → история → отчёт. Список найденного — в Handoff, исправления до заморозки.
Приёмка: релиз `v26.12.20.1` на GitHub; сценарий проходит на чистой ВМ.

**Handoff (1.C1, ветка `t/1.c1-release`, 2026-12-16):**
- **Что сделано:**
  - **Локальная сборка релиза `cargo xtask package` (`xtask/src/package.rs`, `xtask/src/main.rs`, `.gitignore`):**
    - Собирает `yutate.exe` (`--release`, `i686-win7-windows-msvc`, `+crt-static`), прогоняет `deps-check --release`, раскладывает точную структуру `release.yml` в `dist\Yutate\` (`yutate.exe`, `tools\yt-dlp\` + `VERSION.txt`, `tools\qjs.exe` с дымовым тестом `2 + 2 == 4`, app-local UCRT в `tools\yt-dlp\` и `_internal\`, `LICENSE.txt`, `README.txt` в UTF-8 с BOM + CRLF), проверяет отсутствие секретов (`oauth*.json`, `client_secret*.json`, `*.local.*`, `account.bin`, `cookies.txt`), пакует `dist\Yutate-<версия>-win-x86.zip` и пишет `dist\SHA256SUMS.txt`. Работает полностью офлайн из `target\vm-tools` (плюс автодобор UCRT из Windows 10 SDK при отсутствии). Добавлено 3 юнит-теста `package::tests::*`, `/dist` добавлен в `.gitignore`.
  - **Найдено и исправлено до заморозки:**
    1. **Иконка полного экрана в шапке и панели команд (`crates/metro-ui/src/shell.rs`):** заменены шрифтовые глифы `□`/`❐` (глиф `❐` отсутствует в системном Segoe UI Windows 8.1) на геометрические 4 уголка наружу/внутрь (как в HUD `VideoPage`) — и в кнопке шапки `fs_btn`, и в кружке панели команд `shell:fullscreen`.
    2. **Обрезка 12-символьного кода входа Google (`crates/app/src/pages/login.rs`):** на регрессионном прогоне `--oauth --open-login` в ВМ обнаружено, что реальный код Google вида `XQD-NTN-QD...` обрезался многоточием в рамке шириной `440 DIP`. Расширена правая колонка (`clamp(320, 680)`) и рамка кода (`min(580)`), добавлен адаптивный выбор шрифта (`PageTitle` / `SectionTitle` на узких окнах). На повторном прогоне в ВМ код `MFB-BFV-TRMN` (12 символов) помещается полностью с запасом.
    3. **Переводы строк в `README.txt` и `LICENSE.txt` для Блокнота Windows 8.1 (`xtask/src/package.rs`, `.github/workflows/release.yml`):** оба файла в репозитории имеют Unix-переносы LF, которые Блокнот Windows 8.1 склеивает в одну строку. Добавлена нормализация `LF → CRLF` при сборке архива и в `xtask package`, и в `release.yml`. Проверено открытием `README.txt` в Блокноте внутри чистой ВМ (`rc-00-readme-notepad.png`).
    4. **Сверка `docs/release/README-ru.txt` с реальным интерфейсом:** исправлено ошибочное указание «кнопку „…“ внизу» на реальное **«кнопку „…“ справа вверху»** (панель команд открывается внизу); уточнены поиск (подсказки, кнопка «Найти», вставка ссылки YouTube), управление видео, канал/плейлисты, история, ограничение 18+; добавлен понятный раздел **«Вход в аккаунт Google (по желанию)»** (как положить `oauth.json` рядом с `yutate.exe` — делает владелец — и как войти через «…» справа вверху → «Войти» → QR / `google.com/device` → «Подписки»).
    5. **Открытие видео по прямой ссылке YouTube в строке поиска (`crates/app/src/pages/search_bar.rs`, `home.rs`, `search.rs`, `video.rs`):** вставка `https://www.youtube.com/watch?v=...`, `youtu.be/...`, `/shorts/...`, `/live/...` открывает страницу видео напрямую (с валидацией 11-символьного ID и юнит-тестом), а неудачные URL без заголовка не засоряют историю просмотров.
- **Зависимости и системные DLL (правила 5 и 11):**
  - **0 новых крейтов** (`Cargo.lock` не менялся), **0 новых `unsafe`**, **0 новых DLL** (`deps-check` debug и release: **13/13 PASS**, белый список не менялся).
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, release): **4 839 424 Б (~4,62 МиБ)** (бюджет ≤ 15 МиБ).
  - Размер релизного архива `dist\Yutate-26.12.16.1-win-x86.zip`: **23 385 614 Б (22,30 МиБ)**, 173 файла (`yutate.exe`, `README.txt` UTF-8 BOM + CRLF, `LICENSE.txt` CRLF, `tools\qjs.exe` 0.18.0, `tools\yt-dlp\` 2026.12.14.235905 с `VERSION.txt` и app-local UCRT в корне и `_internal\`, 0 секретов / `oauth.json`), SHA-256 `eac53412421bf850f8043a37481c29ad7333a72bc8a06dd92a0139bfc5cc7f12`.
- **Как проверено (команды и цифры, блокировка `C:\agent-projects\test-myt.lock` соблюдена, снимок «чистая Industry x86» не менялся):**
  - **`cargo xtask check`: PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **145/145 тестов**: 25 `app`, 13 `media`, 23 `metro-ui`, 11 `platform`, 4 `updater`, 10 `xtask`, 53 `yt-core`, 6 фикстур InnerTube; сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - **1. Регрессия объединённого `main` (1.A3 + 1.B4) в ВМ `test-myt` (`--max-feature-level=9_3`):**
    - `cargo xtask vm-run --release --video-selftest --tools=target\vm-tools`: **PASS** (`v1_h=720`, first frame 1 881 мс, `q_switched="360p · H.264"`, `q_drift=+0.03 с`, `fs=true`, `v2=true`, `history_prog=true`, `resume_ok=true (446.0->446.3)`, 10/10 циклов утечек: `odd=-13.45`, `even=-7.66`, `search=-8.37 МиБ`, `live_com=0/0/0/0`, пик WS **111,34 МиБ** ≤ 250 МиБ).
    - `cargo xtask vm-run --release --shell-selftest`: **PASS** (`suggest=8`, `search=20`, `load_more=39`, `ch_videos=30`, `ch_playlists=1`, `playlist=79`, `history=1`, `avg_fps=53,66 к/с`, пик WS **77,03 МиБ**, `decode_failures=0`).
    - `cargo xtask vm-run --release --oauth --open-login` (после правки `login.rs` и `shell.rs`): **PASS** (`login_screen_ready qr_size=33 expires_s=1800`, WS **22,61 → 25,68 МиБ**, пик 27,17 МиБ, `50,93 к/с`, снимок `target/vm-run/screenshot-login.png` — полный 12-символьный код `MFB-BFV-TRMN` без обрезки и геометрическая иконка полного экрана в шапке).
  - **2. Полный прогон релизного архива на ЧИСТОМ снимке ВМ «чистая Industry x86» (распаковка в `C:\Users\user\Documents\Yutate`, запуск `yutate.exe` реальным двойным щелчком в Проводнике, `cmdline=["C:\Users\user\Documents\Yutate\yutate.exe" ]` без тестовых флагов, лог `target/vm-run/rc-online.log`):**
    - `README.txt` в Блокноте Windows 8.1 (`rc-00-readme-notepad.png`): кириллица и переносы строк читаемы ✅.
    - Проводник → двойной щелчок по `yutate` (`rc-01-explorer-unpacked.png`, `rc-02-home-empty.png`): от щелчка до первого кадра **583 мс**, WS **21,87–23,71 МиБ**, `engine update: UpToDate("2026.12.14.235905")`.
    - Поиск «космос»: подсказки (`rc-03-search-suggest.png`) → 20 результатов (`rc-04-search-results.png`), WS **42,68 МиБ**.
    - 5 видео разных типов из `tests/videos.toml`:
      1. Обычное `YE7VzlLtp-4` (Big Buck Bunny, 9:57): `Fast` **3 845 мс**, первый кадр **1 248 мс**, `720p · H.264` DASH MSE, WS **99,59 МиБ** (`rc-05-video1-regular.png`).
      2. Музыка `dQw4w9WgXcQ` (Rick Astley, 3:34): `Fast` **3 687 мс**, первый кадр **688 мс**, `720p · H.264`, WS **103,81 МиБ** (`rc-06-video2-music.png`); полный экран `1366×768` WS **126,49 МиБ** (`rc-06b-video2-fullscreen.png`).
      3. Длинное `mPZkdNFkNps` (8:00:14): `Fast` **3 545 мс**, первый кадр **969 мс**, `720p · H.264`, WS **116,35 МиБ** (`rc-07-video3-long.png`); на сегменте `#9` YouTube отдал HTTP 403 → сработал штатный `auto_reextract` без падения.
      4. 18+ `07FYdnEawAQ`: `key=error_age_restricted`, понятный экран «У этого видео ограничение по возрасту…», WS **33,27 МиБ** (`rc-08-video4-age18.png`).
      5. Недоступное в регионе `sJL6WA-aGkQ`: `key=error_geo_blocked`, понятный экран «Это видео недоступно в вашей стране.», WS **72,86 МиБ** (`rc-09-video5-unavailable.png`).
    - Канал (`Rick Astley` → вкладка «Видео» `rc-10-channel-videos.png` → «Плейлисты» `rc-11-channel-playlists.png`) → Плейлист (`Rick Astley Live at The O2`, `rc-12-playlist.png`) → назад `←` на главную: «Недавно просмотренные (4)» с полосками прогресса, WS **85,16 МиБ** (`rc-13-home-history.png`).
    - Кнопка «…» справа вверху (`rc-14-command-bar.png` — все иконки панели команд чёткие, включая геометрический полный экран) → «Отчёт для разработчика» (`rc-15-dev-report-toast.png`): за **648 мс** создан `Yutate-report-20261216-221832.zip` (5 838 Б) на Рабочем столе; проверены `system-info.txt` (`Windows Embedded 8.1 Industry Enterprise 6.3.9600`, `UWF enabled: false`, `ucrtbase.dll (app-local): true`, `yt-dlp: 2026.12.14.235905`, `qjs: 0.18.0`) и `logs/yutate.log`, поиск секретов — **0 совпадений**.
    - Пик памяти за всю сессию: **151,11 МиБ** (бюджет ≤ 250 МиБ ✅), `decode_failures=0`, чистое завершение кнопкой `✕` (`status=exited_cleanly`).
  - **3. Первый запуск на ЧИСТОМ снимке ВМ БЕЗ интернета (`setlinkstate1 off`, `target/vm-run/rc-offline.log`):**
    - Распаковка в «Документы», двойной щелчок по `yutate.exe` → первый кадр за **686 мс**, WS **22,19–22,58 МиБ**, фоновый автообновитель тихо залогировал ошибку сети без падения (`rc-offline-01-home.png`).
    - Поиск «космос» без сети → понятный экран **«Не удалось загрузить / Нет подключения к интернету. Проверьте Wi-Fi и попробуйте снова. / [Повторить]»**, WS **23,18 МиБ**, чистое завершение (`rc-offline-02-search-error.png`).
- **Что остаётся за оркестратором / владельцем:**
  - Обновить `VERSION` на `26.12.20.1`, слить `t/1.c1-release` в `main`, запушить и поставить тег `v26.12.20.1` для публикации релиза на GitHub.
  - Прогон на реальном стенде B (Dell Latitude E6530 с Windows 8.1 32-bit, DXVA) и живое подтверждение входа тестовым аккаунтом Google — за владельцем.
- **Bundle для оркестратора:** `target\c1.bundle` (`git bundle create target\c1.bundle origin/main..t/1.c1-release`).
