# Фаза 5 — дополнения сообщества

Ядро сделано оркестратором 16.12 (`yt-core::extras`, `yt-core::settings`, запросы в `crate::services`, CLI `--extras-test`). Осталось подключить к интерфейсу.

### 5.1. SponsorBlock, DeArrow, Return YouTube Dislike в интерфейсе
Статус: done
Поток: А. Ветка `t/5.1-extras` от main.
Что уже есть:
- `yt_core::extras::sponsorblock` — `fetch_segments` (по хэш-префиксу), `SkipTracker::tick(pos, duration, settings)` → `AutoSkip{to, segment}` / `ShowButton` / `HideButton` / `Mute(bool)`, `undo(uuid)`, `bar_marks` (начало, конец, цвет), `highlight()`, `full_video_label()`, `report_viewed`.
- `yt_core::extras::dearrow` — `fetch_branding` → `Branding{title, thumbnail_time}`; `thumbnail_url` (формат кадра на 8.1 не проверен — WIC 8.1 не читает WebP).
- `yt_core::extras::ryd` — `fetch_votes` → `Votes{likes, dislikes, rating}`, `like_ratio()`, `compact_count`.
- `yt_core::settings::Settings` (`settings.json`): режим по каждой категории SponsorBlock (auto/button/mark/off), DeArrow и дизлайки вкл/выкл; в приложении `services::settings()` и `save_settings_async`.
- `services::request`: `SponsorSegments(id)`, `Branding(id)`, `Votes(id)` (выключено в настройках — пустой ответ; ошибки — только в лог).
Сделать:
- Страница видео: запросить `SponsorSegments` и `Votes` вместе с `Video`; отметки отрезков на дорожке перемотки (`bar_marks`), `SkipTracker::tick` в таймере плеера; автопропуск с тостом «Пропущено: <категория>» и кнопкой «Вернуть» (5 с), кнопка «Пропустить <категория>» над HUD; mute-отрезки; точка «самое интересное» на дорожке; метка «Всё видео — <категория>» под названием; `report_viewed` после автопропуска.
- Дизлайки: «👍 1,2 тыс. · 👎 340» (без эмодзи — геометрия/текст, глифов эмодзи в Segoe UI 8.1 нет) и тонкая полоска `like_ratio` под ними; подпись «по данным Return YouTube Dislike».
- DeArrow: название из `Branding` на странице видео и на плитках (запросы по видимым плиткам, кэш на сессию, не больше 4 одновременно); подсказка с исходным названием по долгому нажатию / наведению. Кадры DeArrow — только если проверено, что картинка декодируется на 8.1.
- Страница «Настройки» (панель команд → «Настройки»): SponsorBlock вкл/выкл и режим по категориям, DeArrow, дизлайки; строки RU/EN/UK; сохранение `save_settings_async`.
Приёмка: `yutate --extras-test <id>` на ноутбуке и в ВМ; в ВМ видео с интеграцией — автопропуск, «Вернуть», кнопка для самопиара, отметки на дорожке, дизлайки; настройки переживают перезапуск; память и к/с как в 1.A3.

**Handoff (5.1, ветка `t/5.1-extras`, 2026-12-16):**
- **Что сделано:**
  - **Живая проверка `yt-core::extras` и кадров DeArrow на хосте и Windows 8.1:**
    - В `crates/app/src/cli_tools.rs` добавлена диагностическая проверка кадра `dearrow::thumbnail_url` через WIC (`probe_dearrow_thumb`, не роняет код возврата `--extras-test`).
    - Все парсеры `yt-core::extras` (`sponsorblock`, `dearrow`, `ryd`) полностью совпали с живыми ответами API — правок в `crates/yt-core/src/extras/` не потребовалось.
    - Подтверждено, что `dearrow-thumb.ajay.app/api/v1/getThumbnail` отдаёт **WebP** (`Content-Type: image/webp`, `RIFF....WEBPVP8`), а WIC на Windows 8.1 x86 возвращает `0x88982F50` (`WINCODEC_ERR_COMPONENTNOTFOUND`). Согласно карточке, кадры DeArrow **не подключались** — только названия.
  - **Страница видео (`crates/app/src/pages/video.rs`):**
    - В `on_enter` запрашиваются `DataRequest::SponsorSegments`, `DataRequest::Votes` и `DataRequest::Branding` одновременно с `DataRequest::Video` (при возврате из «Настроек» пересчитываются настройки и при необходимости дозапрашиваются данные).
    - На дорожке перемотки рисуются цветные отметки `bar_marks` и точка «Самое интересное» (`highlight()`).
    - В 100 мс таймере плеера вызывается `SkipTracker::tick`:
      - `AutoSkip` — перемотка за конец отрезка (с запасом 0,3 с до конца видео), тост «Пропущено: <категория>» + кнопка «Вернуть» на 5 с, отправка `services::report_sponsor_viewed` только при автопропуске; нажатие «Вернуть» вызывает `skip_tracker.undo(uuid)` и возвращает на начало отрезка без повторного пропуска.
      - `ShowButton` / `HideButton` — кнопка «Пропустить: <категория>» с цветной полоской над правой частью HUD.
      - `Mute(bool)` — управление `player.set_muted(...)` с компактным индикатором «Звук приглушён (SponsorBlock)».
      - `full_video_label()` — бейдж «Всё видео — <категория>» под заголовком.
    - **Return YouTube Dislike:** геометрические иконки пальца вверх/вниз (`draw_thumb_icon`, без глифов эмодзи), компактные числа `ryd::compact_count`, тонкая полоска `like_ratio` под ними и подпись «по данным Return YouTube Dislike».
    - **DeArrow на странице видео:** замена заголовка видео + бейдж `DeArrow`; подсказка с исходным названием YouTube при наведении мыши и тост при долгом нажатии (550 мс); также подключён DeArrow для видимых строк колонки «Далее».
  - **DeArrow на плитках и списках (`crates/app/src/services.rs`, `crates/app/src/pages/dearrow_ui.rs`, `home.rs`, `search.rs`, `channel.rs`, `playlist.rs`, `crates/metro-ui/src/widgets/{tile_grid,vertical_list}.rs`):**
    - В `services.rs` добавлен ограниченный сессионный кэш `DeArrowCache` (`MAX_DEARROW_CACHE_ENTRIES = 512`, FIFO-вытеснение, дедупликация in-flight), семафор `MAX_DEARROW_CONCURRENCY = 4` (`tokio::sync::Semaphore`), `request_dearrow_batch`, `cached_dearrow_title`, `report_sponsor_viewed`.
    - Запросы отправляются только по видимым плиткам/строкам (через `visible_index_range()`).
    - Подсказка с исходным названием YouTube по наведению и тост по долгому нажатию (550 мс через `TileGridEvent::LongPressed` / `ListEvent::LongPressed`).
  - **Страница «Настройки» (`crates/app/src/pages/settings.rs`, `crates/metro-ui/src/shell.rs`, `page.rs`, `l10n.rs`, `crates/app/src/main.rs`):**
    - В нижней панели команд добавлен пункт «Настройки» с геометрической иконкой 3 ползунков (`draw_settings_icon`, скрыт на самой странице настроек).
    - На странице: плоские тумблеры Windows 8.1 Modern UI для `DeArrow`, `Return YouTube Dislike`, общего переключателя `SponsorBlock` и сегментные кнопки режимов для всех 9 категорий (`Highlight`: Отметка / Выкл., остальные: Автопропуск / Кнопка / Отметка / Выкл.) с цветными метками категорий.
    - Все изменения сразу сохраняются в `%LOCALAPPDATA%\Yutate\settings.json` через `services::save_settings_async`; при старте приложения в `main.rs` настройки предзагружаются до входа в цикл окна (`drop(services::settings())`).
    - Все тексты локализованы на RU / EN / UK в `crates/metro-ui/src/l10n.rs`.
    - Добавлены флаги автопроверки `--open-settings` и `--extras-selftest[=<id>]` в `crates/app/src/main.rs` и `xtask/src/{main,vm_run}.rs`.
- **Новые зависимости / `unsafe` / замороженные файлы:**
  - Новых внешних зависимостей: **0**; новых блоков `unsafe`: **0**; белый список `xtask/allowed-dlls.txt` не менялся (`deps-check`: 13/13 системных DLL).
  - Сборка подарка не тронута (`release.yml`, `xtask/src/package.rs`, `docs/release/`, `VERSION` без изменений).
- **Оценка памяти новых структур:**
  - `DeArrowCache` (`services.rs`): лимит 512 записей (~160 Б/запись) → **≤ 80 КиБ**.
  - `SettingsPage` (`settings.rs`): `Settings` + 9 строк и прямоугольников без текстур → **< 4 КиБ**.
  - Поля 5.1 в `VideoPage` (`SkipTracker`, `Votes`, тост, кнопка) → **< 4 КиБ**.
- **Как проверено (команды и цифры; блокировка `C:\agent-projects\test-myt.lock` соблюдена, снимок «чистая Industry x86» не менялся):**
  - **Живая проверка `--extras-test` на ноутбуке (`i686-win7-windows-msvc`):**
    - `b-MVZQAdhwE` (Linus Tech Tips): `sponsorblock ok=true segments=11 (199 ms)`, `dearrow ok=true title=Some("LMG network restructure - Part 2") thumb_time=Some(404.308735) (71 ms)`, `ryd ok=true likes=30075 dislikes=625 (143 ms)`.
    - `A_5xGnBny0k` (Veritasium): `segments=5 (218 ms)`, `dearrow="The history and development of the F-117 Nighthawk" (61 ms)`, `ryd=98055/2188 (133 ms)`.
    - `9bZkp7q19f0` (PSY): `segments=4` (вкл. `Highlight Poi` 69.8 с, `226 ms`), `dearrow="PSY - Gangnam Style (강남스타일)" (80 ms)`, `ryd=32484914/4030034 (125 ms)`.
    - `dQw4w9WgXcQ`: `segments=0` (404 на API, корректно), `dearrow="Rick Astley - Never gonna give you up (official music video)" (77 ms)`, `ryd=19543646/522942 (133 ms)`.
  - **Живая проверка `--extras-test` в ВМ `test-myt` (Windows 8.1 x86):**
    - `cargo xtask vm-run --cli="--extras-test b-MVZQAdhwE"`: `sponsorblock ok=true segments=11 ms=318`, `dearrow ok=true title=Some("LMG network restructure - Part 2") ms=78`, `dearrow_thumb status=200 ct=image/webp magic=WEBP wic_decode=err (0x88982F50)`, `ryd ok=true likes=30075 dislikes=625 ms=217`.
  - **`cargo xtask check`: PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, **167/167 тестов**: 30 `app`, 13 `media`, 23 `metro-ui`, 11 `platform`, 4 `updater`, 10 `xtask`, 70 `yt-core`, 6 фикстур InnerTube; сборка `i686-win7-windows-msvc` + `deps-check` 13/13).
  - **Release-сборка (`cargo xtask build --release` + `deps-check --release`):** `yutate.exe` **5 023 232 Б (~4,79 МиБ)**, 13/13 DLL PASS.
  - **ВМ `test-myt` (`--release`, `--max-feature-level=9_3`, 1366×768):**
    1. `cargo xtask vm-run --release --extras-selftest=b-MVZQAdhwE --tools=target\vm-tools`: **`selftest_status=PASS`** (`loaded=true`, `autoskip=true` Sponsor `54.19→73.15` с тостом «Пропущено: Спонсор» + «Вернуть», `undo=true` возврат `53.05→54.60` без повторного пропуска, `skip_btn=true` кнопка «Пропустить: Самореклама» на `657.04→664.28`, `ryd=true` `30 183 / 630`, `dearrow=true` `"LMG network restructure - Part 2"`, `settings_saved=true` DeArrow→выкл. + Intro→Auto; пик WS **103,64 МиБ**, `memory_end` **34,14 МиБ**, `avg_fps=32,45 к/с`, `decode_failures=0`).
    2. `cargo xtask vm-run --release --no-restore --open-settings` (после перезапуска приложения): **`settings_page entered sb_enabled=true dearrow=false dislikes=true intro=Auto`** — настройки сохранились и визуально подтверждены на `screenshot-settings.png` (WS **23,76 → 25,68 МиБ**, пик **26,32 МиБ**).
    3. Регрессия `cargo xtask vm-run --release --video-selftest --tools=target\vm-tools`: **`selftest_status=PASS`**, сравнение с базой 1.A3:
       - `v1_h=720`, `v1_ws=98,60 МиБ` (1.A3: `97,66`), `q_switched="360p · H.264"`, `q_drift=0,30 с`, `fs=true`, `v2=true`, `history_prog=true`, `resume_ok=true (1305.6→1305.6)`.
       - 10 циклов утечек: `odd=-9,82 МиБ`, `even=-1,56 МиБ`, `search=-6,37 МиБ` (`commit +1,83 МиБ`), **`live_com=0/0/0/0`**, `pass_10mib=true`.
       - Пик WS **119,78 МиБ** (≤ 250 МиБ ✅; база 1.A3: 113,05 МиБ), `memory_end` **52,84 МиБ**, `avg_fps=34,21 к/с`, `avg_draw_ms=0,02 мс`, `decode_failures=0`.
    4. Регрессия `cargo xtask vm-run --release --shell-selftest`: старт WS **21,05 МиБ**, `memory_end` **61,30 МиБ**, пик **76,50 МиБ**, **`avg_fps=55,04 к/с`** (1.C1: 53,66 к/с), `decode_failures=0` (`suggest=8`, `search=20`, `load_more=35`, `ch_videos=30`, `history=1`; `ch_playlists=0` из-за того, что первым каналом в живой выдаче «космос» оказался канал «Тихая Бездна» без публичных плейлистов).
    - **Снимки экрана ВМ (проверены визуально, `target/vm-run/`):**
      - `screenshot-extras-selftest-default-9_3-extras_video_loaded.png` — заголовок DeArrow + бейдж `DeArrow`, 11 цветных отметок SponsorBlock на дорожке, RYD `30,2 тыс. · 630` с геометрическими иконками и полоской соотношения;
      - `screenshot-extras-selftest-default-9_3-extras_autoskip.png` — автопропуск Sponsor на `1:13` с тостом «Пропущено: Спонсор» и кнопкой «Вернуть»;
      - `screenshot-extras-selftest-default-9_3-extras_undo.png` — возврат по «Вернуть» внутрь отрезка (`0:54`) без повторного пропуска;
      - `screenshot-extras-selftest-default-9_3-extras_skip_button.png` — кнопка «Пропустить: Самореклама» над HUD на `10:57`;
      - `screenshot-extras-selftest-default-9_3-extras_settings.png` — экран «Настройки» до изменений;
      - `screenshot-settings.png` — экран «Настройки» после перезапуска (`DeArrow: Выкл.`, `Заставка: Автопропуск`).
- **Что не сделано / заметки для оркестратора:**
  - Кадры DeArrow не подключались: сервер возвращает только WebP, WIC Windows 8.1 его не декодирует (`0x88982F50`). Если когда-нибудь понадобится их показывать, потребуется встроенный декодер WebP (отдельная карточка и проверка бюджета размера `.exe`).
  - Сценарии `Mute` и «Всё видео — <категория>» покрыты логикой `SkipTracker` (юнит-тесты в `yt-core`) и обвязкой в `VideoPage`; на живом видео в `--extras-selftest` проверены `AutoSkip`, `Undo`, `ShowButton` и `bar_marks`.
- **Bundle для оркестратора:** `target\e51.bundle` (`git bundle create target\e51.bundle origin/main..t/5.1-extras`).

**Ревью (оркестратор, 2026-12-17): принято, слито в main.** Живые ответы трёх сервисов совпали с разбором ядра; автопропуск, «Вернуть», кнопка, отметки, дизлайки, DeArrow на плитках (кэш 512, ≤ 4 запроса), «Настройки» с сохранением — проверены в ВМ, регрессий памяти/к/с нет. Кадры DeArrow не подключены (WebP, WIC 8.1 не декодирует) — отдельная карточка, если понадобится. Конфликт с ядром 3.1/4.1 в `cli_tools.rs`/`main.rs` разрешён оркестратором.
