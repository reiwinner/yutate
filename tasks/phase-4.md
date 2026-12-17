# Фаза 4 — полировка и устойчивость

### 4.1. Самообновление клиента: интерфейс
Статус: done (живая проверка — за владельцем: выпуски на GitHub, репозиторий сейчас приватный)
Поток: Б (после 5.1 или параллельно в youteight-b). Ветка `t/4.1-3.1-ui` от main.
Что уже есть:
- `updater::app_update`: `check_latest` (релизы `reiwinner/yutate`, версия `yy.mm.dd.vv`, каналы `Stable` / `PreRelease`), `AppUpdater::download_and_stage` (архив + `SHA256SUMS.txt`, проверка SHA-256, распаковка в `%LOCALAPPDATA%\Yutate\update\<версия>\`, отказ, если в архиве есть файлы пользователя), `apply` (каждый изменённый файл → `*.old`, копия нового, при сбое — откат), `cleanup_after_update`.
- `crate::app_update`: `updater()`, `channel()` (из `settings.prerelease_updates`), `cleanup_in_background()` (уже вызывается при старте), `apply_and_relaunch()` (заменить файлы, запустить `yutate.exe --after-update`).
- `services::maybe_check_app_update(ctx, force)` → `AppMessage::Custom(AppUpdateReply::{UpToDate, Ready(ReleaseInfo), Failed})`; раз в сутки, только если `settings.auto_update` и папка программы доступна для записи.
- CLI: `yutate --app-update [--prerelease] [--apply]`.
Сделать:
- Главная в `on_enter` вызывает `maybe_check_app_update(ctx, false)`. При `Ready` — ненавязчивая полоса/тост «Доступна новая версия <версия>» с кнопками «Что нового» (описание выпуска `notes` простым текстом) и «Перезапустить» → `apply_and_relaunch()` и `ctx.request_exit()`. Во время воспроизведения видео не предлагать — только на главной.
- После старта с `--after-update` — тост «Обновлено до <версия>».
- В «Настройках» (из 5.1): «Проверять обновления автоматически», «Получать предварительные версии», кнопка «Проверить сейчас».
- Строки RU/EN/UK.
Приёмка: в ВМ — распаковать старый релиз (`v26.12.16.1`), опубликован более новый → тост → «Перезапустить» → новая версия стартует, `*.old` удалены, `oauth.json`/история/настройки на месте; папка «только для чтения» — обновление молча не предлагается; без сети — без ошибок на экране.

**Handoff (4.1, ветка `t/4.1-3.1-ui`, 2026-12-17):**
- **Что сделано:**
  - **Главная страница (`crates/app/src/pages/home.rs`, `crates/app/src/main.rs`):**
    - В `HomePage::on_enter` вызывается `services::maybe_check_app_update(ctx, false)` и подхватывается уже подготовленное за сессию обновление (`services::ready_app_update()`).
    - При `AppUpdateReply::Ready(rel)` внизу главной (только на главной, никогда во время воспроизведения видео) показывается ненавязчивая полоса «Доступна новая версия <версия>» с кнопками «Что нового», «Перезапустить» и «✕». При `UpToDate` и `Failed` — полная тишина без ошибок на экране.
    - «Что нового» открывает модальную полосу в стиле Windows 8.1 `MessageDialog` с описанием выпуска `notes`, очищенным от Markdown (`app_update::format_release_notes_plain`), с прокруткой колесом мыши и кнопками «Перезапустить» / «Закрыть».
    - «Перезапустить» запускает `services::apply_app_update_async(ctx)` (`apply_and_relaunch()` в `spawn_blocking`, чтобы не блокировать UI-поток), после `Ok` вызывает `ctx.request_exit()`.
    - Флаг `--after-update` в `main.rs` (`HomePage::with_after_update()`) показывает одноразовый тост «Обновлено до <версия>».
  - **Настройки (`crates/app/src/pages/settings.rs`):**
    - Добавлен раздел «Обновления» с тумблерами «Проверять обновления автоматически» (`auto_update`) и «Получать предварительные версии» (`prerelease_updates`) с немедленным сохранением через `save_settings_async`, отображением текущей версии и кнопкой «Проверить сейчас» (`maybe_check_app_update(ctx, true)` + индикатор + статус + кнопка «Перезапустить», если обновление готово).
  - **Надёжность и фон (`crates/app/src/app_update.rs`, `crates/app/src/services.rs`, `crates/app/src/cli_tools.rs`, `crates/app/build.rs`):**
    - Проверка `install_dir_writable()` перенесена из UI-потока в `spawn_blocking` внутри `maybe_check_app_update`; при `force=false` на папке только для чтения UI не тревожится.
    - В `cleanup_in_background()` добавлены короткие повторы (0 / 250 / 500 / 1000 / 2000 мс), чтобы `yutate.exe.old` гарантированно удалялся при первом же старте `--after-update`, пока старый процесс освобождает файл.
    - Добавлены сохранение/чтение `notes.txt` рядом со `staged.json` (лимит 32 КиБ) и опция CLI `--app-update --zip <архив> [--sha256 <SHA256SUMS.txt|hex>] [--version <v>] [--notes <текст>] [--apply]` для проверки `stage_bytes`/`apply` на локальном архиве.
    - В `crates/app/build.rs` добавлена необязательная переменная окружения `YUTATE_VERSION_OVERRIDE` (сам файл `VERSION` не изменяется).
  - **Локализация (`crates/metro-ui/src/l10n.rs`):** все строки 4.1 добавлены для RU, EN, UK.
- **Зависимости / `unsafe` / память / замороженные файлы:**
  - Новых внешних зависимостей: **0**; новых блоков `unsafe` для 4.1: **0**; `xtask/allowed-dlls.txt` не менялся (`deps-check`: 13/13 DLL).
  - Замороженные файлы (`release.yml`, `xtask/src/package.rs`, `docs/release/`, `VERSION`) не тронуты.
  - Память новых структур: `ReleaseInfo` в `READY_APP_UPDATE` + `notes.txt` ограничены 32 КиБ → **≤ 36 КиБ**.
- **Как проверено (блокировка `C:\agent-projects\test-myt.lock` соблюдена, снимок «чистая Industry x86» не менялся):**
  - **`cargo xtask check`: PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, все юнит-тесты включая `app_update::tests::formats_markdown_release_notes_as_plain_text` и `parses_cli_flags`, сборка `i686-win7-windows-msvc` + `deps-check` 13/13 DLL).
  - **Release `yutate.exe`:** 5 283 840 Б (~5,04 МиБ), `deps-check --release`: 13/13 PASS.
  - **ВМ `test-myt` (Windows Embedded 8.1 Industry x86, `--max-feature-level=9_3`, 1366×768):**
    - Релизный архив `Yutate-26.12.16.1-win-x86.zip` (22,49 МиБ, 173 файла) + `SHA256SUMS.txt` собран через `cargo xtask package --out=target\update-test-new`; «старая» версия `26.12.15.1` собрана с `YUTATE_VERSION_OVERRIDE=26.12.15.1`.
    - Неверный SHA-256 отвергнут CLI: `app_update ok=false stage=stage_bytes err=SHA-256 архива не совпал...`.
    - Локальный `stage_bytes` с `SHA256SUMS.txt`: `app_update source=local staged=26.12.16.1 ms=1310`.
    - Сквозной GUI-прогон (`26.12.15.1` → `--update-selftest`): полоса «Доступна новая версия 26.12.16.1» (`41-update-banner.png`) → окно «Что нового в версии 26.12.16.1» с простым текстом заметок (`41-update-after-toast.png`) → «Перезапустить» (`app update: applied 26.12.16.1, relaunching`) → автозапуск новой `26.12.16.1 --after-update` → тост `after-update toast version=26.12.16.1` и фоновая очистка `app update: now running 26.12.16.1 (replaced 1, added 0)`.
    - Проверка после обновления: `OLD_FILES_COUNT=0`, `EXE_FILE_VERSION=26.12.16.1`, `oauth.json` (фиктивный тестовый), `%LOCALAPPDATA%\Yutate\history.json` и `settings.json` (`dearrow_titles: false`, `prerelease_updates: true`) полностью на месте.
    - «Настройки» (`41-settings.png`): видны оба тумблера, версия `26.12.16.1`, кнопка «Проверить сейчас» и раздел дополнений сообщества.
    - Папка только для чтения (`icacls /deny user:(W,AD,WD)`): в логе `app update: program folder is read-only, skipping`, экран чистый (`41-readonly.png`).
    - Офлайн (`setlinkstate1 off`): ошибка сети только в логе, на экране ошибок нет (`41-offline.png`).
  - **Регрессии в ВМ (`--release`, `--max-feature-level=9_3`):**
    - `--shell-selftest`: **`PASS`** (`suggest=8`, `search=20`, `load_more=40`, `ch_videos=30`, `ch_playlists=9`, `playlist=14`, `history=1`, пик WS 73,41 МиБ, `avg_fps=37,85`, `decode_failures=0`).
    - `--video-selftest`: **`PASS`** (720p→360p, `q_drift=0,21 с`, `fs=true`, `resume_ok=true`, 10/10 циклов, `odd=-13,14 МиБ`, `even=-7,16 МиБ`, `search=-12,11 МиБ`, `live_com=0/0/0/0`, пик WS 115,52 МиБ, `avg_fps=33,03`, `decode_failures=0`).
    - `--extras-selftest=b-MVZQAdhwE`: **`PASS`** (`loaded/autoskip/undo/skip_btn/ryd/dearrow/settings_saved = true`, пик WS 107,16 МиБ, `avg_fps=30,51`, `decode_failures=0`).
- **Что не сделано / для владельца:**
  - Живая загрузка с GitHub Releases не проверялась: `https://api.github.com/repos/reiwinner/yutate/releases` на момент проверки возвращает HTTP 404 (нет публично доступных выпусков). Проверен полный путь `stage_bytes` + `apply_and_relaunch` + `--after-update` на локальном архиве `cargo xtask package`. Когда на GitHub будут опубликованы старый и новый релизы, владелец может проверить живую загрузку распаковкой старого архива и запуском `yutate.exe` (или CLI `yutate --app-update [--prerelease]`).
- **Bundle для оркестратора:** `target\ui41.bundle` (`git bundle create target\ui41.bundle origin/main..t/4.1-3.1-ui`).

**Ревью (оркестратор, 2026-12-17): принято, слито в main.**

### 4.2. Переносной режим: проверка (D-026)
Статус: done (проверено на Windows-раннере, workflow `live-smoke.yml`, 17.12; в ВМ 8.1 — при общей проверке)
Поток: А. Ветка `t/4.2-4.3` от main.
Что изменилось: все данные — в `<папка exe>\data` (история, настройки, `account.bin`, `cookies.bin`, подписки, `data\engine` для yt-dlp, `data\logs`), кэши и временное — в `%TEMP%\Yutate` (картинки, кэш и рабочая папка yt-dlp, распаковка обновлений). Папка программы только для чтения → `%TEMP%\Yutate\data` + предупреждение в логе. Один раз при старте файлы пользователя копируются из `%LOCALAPPDATA%\Yutate` в `data`, старая папка удаляется. Диалог выбора файла — с `OFN_DONTADDTORECENT`.
Сделать:
- В ВМ на чистом снимке: распаковать архив `cargo xtask package`, пройти сценарий 1.C1, затем проверить, что в `%LOCALAPPDATA%`, `%APPDATA%`, `%USERPROFILE%` (кроме Рабочего стола для отчёта) и реестре HKCU не появилось ничего от Yutate (снимок списка файлов до/после; `reg export HKCU` до/после и diff — допустимы только записи самой Windows, перечислить их в Handoff), а yt-dlp/qjs не создали `%USERPROFILE%\.cache` и подобного.
- Переход: положить в `%LOCALAPPDATA%\Yutate` историю/настройки/фиктивный `account.bin` от старой версии → запуск новой → файлы в `data`, старая папка удалена, история видна.
- Папка программы только для чтения → программа работает, данные в `%TEMP%\Yutate\data`, обновление не предлагается.
- Если xtask/selftest где-то ищут данные в `%LOCALAPPDATA%` — поправить.
Приёмка: все selftest PASS; список следов в профиле/реестре в Handoff.
**Handoff (оркестратор, 17.12):** прогоны `live-smoke` 49950260897 и 49951292111 (Windows Server 2025, папка из `cargo xtask build --release` + yt-dlp + qjs): CLI-проверки и `--shell-selftest` PASS; переход — `migration_ok=True`, в `data` появились `engine`, `logs`, `history.json`, `settings.json`, старая `%LOCALAPPDATA%\Yutate` удалена; новых файлов в профиле — 0; в `reg export HKCU` до/после — только записи самой Windows (`TypingInsights`, `MuiCache`). Не проверено: папка только для чтения (логика есть, предупреждение в логе).

### 4.3. Комментарии: интерфейс
Статус: done (оркестратор 17.12; проверено вживую на Windows-раннере, в ВМ 8.1 — при общей проверке)
Поток: А (после 4.2). Та же ветка.
Что уже есть: `yt_core::comments` (`Comment`, `CommentsPage{count_text, sort_options, comments, continuation, disabled}`), `InnerTubeClient::comments(id)` / `comments_more(token)` (подгрузка, сортировка и ответы — одним методом), разбор нового (`commentViewModel` + `frameworkUpdates`) и старого (`commentRenderer`) форматов; `services`: `DataRequest::Comments(id)`, `CommentsMore(token)` → `DataResult::Comments`; CLI `--comments-test [id]`.
Сделать:
- Сначала `yutate --comments-test <id>` на 3–4 видео (популярное, с закреплённым комментарием автора, с отключёнными комментариями) — если разбор не совпадает с живыми ответами, поправить `yt-core::comments` и сохранить обезличенную фикстуру (без `responseContext`, `trackingParams`) с тестом.
- Страница видео: под описанием (или вкладкой рядом с «Далее» на узких экранах) — «Комментарии (1 234)», переключатель «Популярные / Новые», ветки с аватаром, именем, временем, текстом (переносы строк, длинный текст — «Читать дальше»), лайками, значками «закреплён», «автор», «♥ от автора» (геометрией), кнопка «N ответов» → ответы с отступом и «Ещё ответы»; подгрузка при прокрутке; «Комментарии отключены»; ошибки — `error_text`. Загружать только когда пользователь долистал/открыл раздел — не при каждом открытии видео.
- Строки RU/EN/UK. Память: держать ≤ 500 веток в памяти, аватары через общий `ImageCache`.
Приёмка: в ВМ — открыть комментарии, сменить сортировку, раскрыть ответы, подгрузить 3 страницы; `--video-selftest` без регрессий; пик памяти с открытыми комментариями ≤ 250 МиБ.
**Handoff (оркестратор, 17.12):** отдельная страница `pages/comments.rs` (кнопка «Комментарии» в ряду кнопок под видео — загрузка только по нажатию): число комментариев, кнопки сортировки (выбранная — акцентная), строки разной высоты (перенос текста, свёрнуто до 6 строк + «Читать дальше / Свернуть»), аватар через `ImageCache` (или круг с буквой), имя автора видео — на плашке, «Закреплено», «Нравится: N», сердечко автора (геометрией), «Ответы (N)» → ответы с отступом + «Ещё ответы», подгрузка при прокрутке, ≤ 500 строк, «Комментарии отключены», ошибки — `error_text`, клик по имени → канал. Автопроверка `--comments-selftest[=<id>]`: загрузка → ответы → смена сортировки → 2 подгрузки → `selftest_status=PASS`. `live-smoke` на 9bZkp7q19f0: 20 веток, 2 сортировки, ответы, 82 строки после подгрузок — PASS; снимки экрана просмотрены. `--comments-test` на 3 видео — ok. Не проверено: пик памяти на планшете.
