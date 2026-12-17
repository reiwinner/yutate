# Фаза 3 — аккаунт (добор после подарка)

### 3.1. Вход через cookies: мастер с инструкциями и ленты аккаунта
Статус: done (живая проверка — за владельцем: cookies тестового аккаунта)
Поток: Б. Ветка `t/4.1-3.1-ui` от main.
Зачем: OAuth в режиме Testing живёт 7 дней и не даёт главную с рекомендациями, историю YouTube и «Смотреть позже» (их нет в Data API). Cookies дают всё это.
Что уже есть:
- `yt_core::cookies`: `parse_netscape`, `CookieJar::from_netscape(text, now)` (только youtube.com, проверка входа `SAPISID`/`__Secure-3PAPISID` и срока; ошибки с `l10n_key`: `error_cookies_format/no_youtube/not_signed_in/expired`), `cookie_header`, `authorization` (`SAPISIDHASH` + 1P/3P), `login_expires`.
- `InnerTubeClient::with_cookies(jar)`, `account_feed("FEwhat_to_watch" | "FEsubscriptions" | "FEhistory")`, `home_feed`, `watch_later`.
- `crate::account`: `import_cookies(text)` (под DPAPI в `cookies.bin`), `cookie_jar()`, `forget_cookies()`.
- `services`: `DataRequest::CookieFeed(browse_id)`, `DataRequest::WatchLater`.
- CLI: `--import-cookies <файл>`, `--cookies-test`, `--forget-cookies`.
Сделать:
- Мастер «Войти через браузер» (рядом с входом по QR): шаги с картинками-схемами (нарисованными геометрией, без скриншотов чужих сайтов) — Firefox → расширение «cookies.txt» → открыть youtube.com под своим аккаунтом → экспорт → «Выбрать файл» (стандартный диалог открытия). После импорта — предложить удалить исходный файл (кнопка «Удалить файл»).
- Главная при входе через cookies: вкладки «Рекомендации» (`FEwhat_to_watch`), «Подписки» (`FEsubscriptions`), «История YouTube» (`FEhistory`), «Смотреть позже»; подгрузка через `More`.
- Ошибки `error_cookies_*` — строки RU/EN/UK; за 7 дней до `login_expires` — напоминание «Обновите вход»; ответ 401/403 от InnerTube — экран «Войдите заново».
- Выход: «Забыть вход через браузер» → `forget_cookies`.
Приёмка: на ноутбуке и в ВМ импорт `cookies.txt` тестового аккаунта, все четыре ленты, перезапуск — вход сохранён, выход; в логах и отчёте нет значений cookies.

**Handoff (3.1, ветка `t/4.1-3.1-ui`, 2026-12-17):**
- **Что сделано:**
  - **Стандартный диалог открытия файла без новых DLL в импортах (`crates/platform/src/file_dialog.rs`):**
    - Динамическая загрузка `comdlg32.dll!GetOpenFileNameW` и `CommDlgExtendedError` (Windows 2000+, совместимо с 8.1) через `LoadLibraryW` / `GetProcAddress`, с `OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY` и открытием в `%USERPROFILE%\Downloads` по умолчанию.
    - Точная раскладка `OpenFileNameW` проверена юнит-тестом (`88` Б на x86, `152` Б на x64); вызывается на выделенном фоновом STA-потоке (`CoInitializeEx(COINIT_APARTMENTTHREADED)`), не блокируя UI-поток и не добавляя статических импортов (`deps-check`: 13/13 DLL).
  - **Мастер «Войти через браузер» (`crates/app/src/pages/cookie_login.rs`, `crates/app/src/pages/login.rs`):**
    - Доступен рядом с QR-входом на `LoginPage` (кнопка «Войти через браузер» во всех состояниях экрана кода/ошибки) и из нижней панели команд на `HomePage` (работает даже без `oauth.json`).
    - 5 пошаговых экранов с кликабельными шагами, клавишами `←`/`→` и геометрическими схемами Direct2D (без скриншотов чужих сайтов): (1) приватное окно Firefox (`Ctrl+Shift+P`), (2) расширение «cookies.txt» и разрешение в приватных окнах, (3) `youtube.com` со значком профиля «Вход выполнен», (4) «Export» → файл `cookies.txt`, (5) выбор файла и шифрование под DPAPI.
    - Чтение файла (с лимитом 8 МиБ) и `account::import_cookies` идут в `spawn_blocking`; понятные локализованные ошибки `error_cookies_format`, `error_cookies_no_youtube`, `error_cookies_not_signed_in`, `error_cookies_expired`, `error_cookies_read` выводятся прямо на экране мастера.
    - После импорта открывается экран успеха с предупреждением о файле открытым текстом и кнопкой «Удалить файл» (удаление в фоне) + «На главную». Если вход уже активен — вверху показана полоса с кнопкой «Забыть вход через браузер».
  - **Главная страница и сервисы (`crates/app/src/pages/home.rs`, `crates/app/src/services.rs`, `crates/app/src/main.rs`):**
    - В `main.rs` `account::cookie_jar()` предзагружается до старта окна (UI-поток не читает диск).
    - При входе через cookies на главной появляются вкладки «Рекомендации» (`FEwhat_to_watch`), «Подписки» (`FEsubscriptions`), «История YouTube» (`FEhistory`), «Смотреть позже» (`WL`) и «На устройстве» (локальная история). Вкладки грузятся лениво при переключении, каждая ограничена `COOKIE_FEED_MAX_ITEMS = 400` и делит единую виртуализированную сетку `HorizontalTileGrid`.
    - Добавлен `DataRequest::CookieMore(token)` для пагинации лент аккаунта с отправкой cookies (обычный `DataRequest::More` для публичных страниц не затронут).
    - Ответы HTTP 401/403 от InnerTube на `CookieFeed`/`WatchLater`/`CookieMore` (и истёкшие cookies) переводятся в `needs_relogin: true` (`error_cookies_relogin`) и показывают на вкладке экран «Войдите заново» с кнопкой перехода в мастер.
    - За 7 дней до `login_expires()` (`cookie_expiry_warning_days`) на главной показывается жёлтая полоса «Обновите вход — истекает через N дн.» с кнопкой «Обновить вход».
    - В панели команд главной — пункт «Забыть вход через браузер» с диалогом подтверждения и фоновым удалением `cookies.bin` (`services::forget_cookies_async`).
  - **Локализация (`crates/metro-ui/src/l10n.rs`):** все строки мастера, вкладок, напоминаний и `error_cookies_*` добавлены для RU, EN, UK и подключены в `Strings::error_text`.
- **Зависимости / `unsafe` / память / секреты:**
  - Новых внешних зависимостей: **0**; один новый блок `unsafe` — в `crates/platform/src/file_dialog.rs` с `// SAFETY:` для динамического вызова `comdlg32.dll!GetOpenFileNameW`; `xtask/allowed-dlls.txt` не менялся (`deps-check`: 13/13 DLL).
  - Память: 4 структуры `CookieTabFeed` по ≤ 400 `VideoCard` (~120 КиБ/вкладка) → **≤ 0,5 МиБ**; буфер файла импорта ограничен 8 МиБ и освобождается сразу после разбора.
  - Секреты: значения cookies не выводятся в лог, консоль, UI или Handoff (в `cookies.bin` зашифрованы DPAPI; в логах только `count=N` или ключ ошибки `error_cookies_*`).
- **Как проверено (блокировка `C:\agent-projects\test-myt.lock` соблюдена, снимок «чистая Industry x86» не менялся):**
  - **`cargo xtask check`: PASS** (`fmt`, `clippy --workspace --all-targets -- -D warnings`, все юнит-тесты включая `all_cookie_errors_localized_in_ru_en_uk`, `maps_cookie_error_keys_cleanly`, `cookie_expiry_warns_within_7_days_only`, `cookie_http_401_and_403_map_to_needs_relogin`, `open_file_name_struct_size_matches_win32_abi`, `filter_encoding_ends_with_double_nul`, сборка `i686-win7-windows-msvc` + `deps-check` 13/13 DLL).
  - **ВМ `test-myt` (Windows Embedded 8.1 Industry x86, `--max-feature-level=9_3`, 1366×768):**
    - **CLI на 4 неверных + 1 валидном вымышленном файле (без реальных аккаунтов):**
      - не Netscape → `exit=1`, `err=error_cookies_format`;
      - без youtube.com → `exit=1`, `err=error_cookies_no_youtube`;
      - без входа (`SAPISID`) → `exit=1`, `err=error_cookies_not_signed_in`;
      - истёкший → `exit=1`, `err=error_cookies_expired`;
      - валидный формат → `exit=0`, `cookies ok=true count=2`, `cookies.bin` создан (`498` Б, `CONTAINS_PLAINTEXT=False`);
      - `--forget-cookies` → `exit=0`, `cookies forgotten=true`, `cookies.bin` удалён (`COOKIES_BIN_AFTER_FORGET=False`).
    - **GUI `--cookies-selftest`: `selftest_status=PASS`** (`steps=true`, `errs=[true, true, true, true]`, `imported=true`, `deleted=true`, `tabs=true`, `warn=true` (`warn_days=Some(3)`), `forgotten=true`; пик WS **29,36 МиБ**, `avg_fps=45,93`, утечек вымышленных значений cookies в логах нет).
    - **Скриншоты проверены визуально (`target/vm-run/`):** `31-cookies-step1.png`..`step5.png` (все 5 геометрических схем), `31-cookies-err-format.png` (ошибка на неверном файле), `31-cookies-imported.png` (экран после удаления файла), `31-cookies-home-tabs.png` (4 вкладки cookies + «На устройстве» + жёлтое напоминание «Обновите вход — истекает через 3 дн.»), `31-login-qr-and-browser.png` (кнопка «Войти через браузер» рядом с QR).
    - **Регрессии в ВМ:** `--shell-selftest` (`PASS`), `--video-selftest` (`PASS`, 10/10, `live_com=0/0/0/0`), `--extras-selftest=b-MVZQAdhwE` (`PASS`).
- **Что остаётся владельцу (живая проверка с тестовым Google-аккаунтом):**
  1. Экспортировать `cookies.txt` тестового аккаунта из приватного окна Firefox (расширение «Get cookies.txt LOCALLY») и закрыть приватное окно.
  2. Проверить CLI на ноутбуке и в ВМ:
     ```powershell
     yutate.exe --import-cookies C:\path\to\cookies.txt
     yutate.exe --cookies-test
     ```
     Убедиться, что `home`, `subscriptions`, `history`, `watch_later` возвращают `ok=true` и видео > 0.
  3. Проверить GUI: запустить `yutate.exe`, открыть «…» → «Войти через браузер» (или со страницы QR-входа), пройти шаги, выбрать `cookies.txt` через стандартный диалог, нажать «Удалить файл», проверить все 4 вкладки на главной и прокрутку вправо (подгрузка `CookieMore`), перезапустить `yutate.exe` (вход должен сохраниться), затем выполнить «…» → «Забыть вход через браузер».
  4. Нажать «…» → «Отчёт для разработчика» и проверить в ZIP, что значений cookies в логах нет.
- **Bundle для оркестратора:** `target\ui41.bundle` (`git bundle create target\ui41.bundle origin/main..t/4.1-3.1-ui`).

**Ревью (оркестратор, 2026-12-17): принято, слито в main.**
