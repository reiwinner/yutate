# Фаза 0 — Разведка (go / no-go)

Цель: до написания интерфейса проверить всё, что может похоронить проект (PLAN.md, раздел 5; риски R1–R5).
Код этой фазы — прототипы. Его можно выбросить, но цифры и выводы обязательны.
Все результаты собираются в `docs/PHASE0_REPORT.md`.
Порядок: 0.1 → 0.2 → (0.3, 0.6, 0.7 параллельно) → 0.4 → 0.5 → 0.8 → 0.9.
Все запуски в ВМ (`xtask vm-run`) начиная с 0.2 — с `--max-feature-level=9_3` по умолчанию (замечание к 0.1).

---

### 0.1. Каркас репозитория и тулчейн
Статус: done
Зачем: убедиться, что Rust-код вообще собирается и запускается на Windows 8.1 x86.
Контекст: PLAN.md §3 п.2–3, §4; DECISIONS D-002, D-003.
Сделать:
- `git init` в этой папке, remote `origin` = https://github.com/reiwinner/yutate. `.gitignore` уже есть (в нём `vm.local.toml` — не удалять), добавить `.gitattributes` и README-заготовку (без логотипов YouTube).
- Cargo workspace с пустыми крейтами `app` (бинарник `yutate`), `metro-ui`, `media`, `yt-core`, `updater`, `platform`, `xtask`.
- `rust-toolchain.toml`: nightly с конкретной датой (свежий, на котором собирается `-Z build-std` для `i686-win7-windows-msvc`); компоненты `rust-src`, `clippy`, `rustfmt`.
- `xtask` с командами `check`, `build [--release]`, `run`. Флаги сборки под таргет — внутри xtask.
- Окно-«привет»:
  - Win32-окно 1366×768;
  - D3D11-устройство (разрешён уровень 9_3), контекст Direct2D, текст через DirectWrite «Привет, Windows 8.1» (Segoe UI Light 42pt), вывод через DirectComposition;
  - флаги `--warp` и `--max-feature-level=9_3`;
  - per-monitor DPI через `SetProcessDpiAwareness`.
- Статическая CRT (`+crt-static`) и `xtask deps-check`: разбор таблицы импорта .exe, белый список `xtask/allowed-dlls.txt` (AGENTS.md, правило 11).
- `xtask vm-run`: через `VBoxManage` скопировать .exe в ВМ «test-myt», запустить, забрать лог и снимок экрана. Логин и пароль гостя — из `vm.local.toml` (в `.gitignore`; см. docs/TESTING.md, стенд A).
- GitHub Actions: сборка release под `i686-win7-windows-msvc` на windows runner, `deps-check`, артефакт с .exe, кэш.
- Файл `VERSION` в корне (сейчас `26.12.16.1`), встраивание версии в .exe: строка и ресурс VERSIONINFO (D-019).
- Записать точные команды сборки в AGENTS.md («Сборка и проверки»).
Не делать: UI-набор, сеть, какую-либо логику YouTube.
Приёмка:
- `cargo xtask check` зелёный;
- CI зелёный, артефакт скачивается;
- `deps-check` зелёный: в импорте только системные DLL;
- `xtask vm-run` запускает .exe в ВМ «test-myt» (стенд A), на снимке экрана виден текст, в том числе с `--warp`; на Windows 10/11 тоже;
- размер .exe и память процесса записаны в Handoff.
Файлы: корень, `crates/*`, `.github/workflows/`, `AGENTS.md` (только раздел сборки).
Handoff:
- **Что сделано:**
  - Установлены недостающие инструменты (по подтверждению владельца): Git 2.56.1, Visual Studio 2022 Build Tools 17.14.47 (C++ x86/x64 + Windows SDK), Rust `nightly-2026-12-15-x86_64-pc-windows-msvc` с компонентами `rust-src`, `clippy`, `rustfmt`.
  - Инициализирован git-репозиторий (`main` с начальным коммитом документов, remote `origin = https://github.com/reiwinner/yutate`, `vm.local.toml` не закоммичен), работа выполнена в ветке `t/0.1-skeleton`. Добавлены `.gitattributes`, `README.md` (без логотипов YouTube, с предупреждением по R10), дополнен `.gitignore`.
  - Создан Cargo workspace (`crates/app` с бинарником `yutate`, `crates/metro-ui`, `crates/platform`, пустые заглушки `crates/media`, `crates/yt-core`, `crates/updater`, а также `xtask` и `.cargo/config.toml` с алиасом `xtask`).
  - Закреплён `rust-toolchain.toml` (`nightly-2026-12-15`, `rust-src`, `clippy`, `rustfmt`).
  - В корне создан файл `VERSION` (`26.12.16.1`). В `crates/app/build.rs` версия встраивается в бинарник как `YUTATE_VERSION` и в ресурс `VERSIONINFO` (`FILEVERSION`/`PRODUCTVERSION` `26,12,16,1`).
  - Реализовано окно-«привет» (`crates/metro-ui`, `crates/platform`, `crates/app`): Win32-окно 1366×768 (`WS_EX_NOREDIRECTIONBITMAP`), D3D11 (9_3+), DXGI `CreateSwapChainForComposition` (`FLIP_SEQUENTIAL`), DirectComposition, Direct2D 1.1, DirectWrite (Segoe UI Light 42pt, «Привет, Windows 8.1» на фоне `#1D1D1D`), флаги `--warp`, `--max-feature-level=9_3`, `--log-file`, `--exit-after-ms`. Весь `unsafe` изолирован в `platform` и `metro-ui` с комментариями `// SAFETY:`, строки интерфейса вынесены в `crates/app/src/l10n.rs` (RU/EN/UK). `SetProcessDpiAwareness` загружается динамически из `shcore.dll`, чтобы избежать импорта `api-ms-win-shcore-scaling-l1-1-1.dll`.
  - Реализован `xtask` (`check`, `build [--release]`, `run`, `deps-check`, `vm-run`), белый список `xtask/allowed-dlls.txt` (9 системных DLL Windows 8.1) и PE32/PE32+ парсер обычной и delay-load таблиц импорта с юнит-тестами.
  - Добавлен workflow `.github/workflows/ci.yml` (`windows-latest`, `cargo xtask check`, `cargo xtask build --release`, `cargo xtask deps-check --release`, загрузка артефакта `yutate.exe`, кэш `Swatinem/rust-cache@v2`).
  - Обновлён раздел «Сборка и проверки» в `AGENTS.md`.
- **Обоснование зависимостей (AGENTS.md, правило 5):**
  - `windows 0.58` / `windows-core 0.58` (MIT OR Apache-2.0, официальные биндинги Microsoft): Win32/D3D11/DXGI/D2D/DWrite/DComp/HiDpi; собирается на `i686-win7-windows-msvc`, включены только нужные features.
  - `winresource 0.1` (MIT, только `build-dependencies`): компиляция ресурса `VERSIONINFO` через `rc.exe`; в итоговый `.exe` добавляет только сам ресурс, 0 байт кода; собирается на `i686-win7-windows-msvc`.
  - `xtask` написан полностью на `std` без сторонних крейтов.
- **Проверки и цифры:**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy -D warnings`, 4 юнит-теста, сборка `i686-win7-windows-msvc` + `deps-check`).
  - `cargo xtask build --release` + `cargo xtask deps-check --release`: **PASS**.
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`, `opt-level = "s"`, `lto = "thin"`, `strip = "symbols"`):
    - release: **258 048 байт (~252 КБ)**;
    - debug: **919 552 байт (~898 КБ)**.
  - `deps-check` (release и debug) — ровно **9 системных DLL Windows 8.1**: `d2d1.dll`, `d3d11.dll`, `dcomp.dll`, `dwrite.dll`, `kernel32.dll`, `ntdll.dll`, `ole32.dll`, `oleaut32.dll`, `user32.dll` (ни одной `vcruntime*`, `msvcp*`, `api-ms-win-crt-*`).
  - `VERSIONINFO` проверен через PowerShell: `FileVersion = 26.12.16.1`, `ProductVersion = 26.12.16.1`, `ProductName = Yutate`.
  - Windows 10/11 (стенд C, release):
    - default: `Hardware · Direct3D 11_1`, Working Set **57.98 МиБ**, Commit **36.39 МиБ**, `exit=0`;
    - `--warp`: `WARP · Direct3D 11_1`, Working Set **25.14 МиБ**, Commit **4.65 МиБ**, `exit=0`;
    - `--max-feature-level=9_3`: `Hardware · Direct3D 9_3`, Working Set **43.68 МиБ**, Commit **26.51 МиБ**, `exit=0`.
  - ВМ `test-myt` (стенд A, Windows Embedded 8.1 Industry x86, release, снимок «чистая Industry x86» не изменялся):
    - `cargo xtask vm-run --release` (default): `Hardware · Direct3D 11_1`, Working Set **14.47 МиБ**, Commit **2.58 МиБ**, на скриншоте чётко виден текст «Привет, Windows 8.1»;
    - `cargo xtask vm-run --release --warp --max-feature-level=9_3`: `WARP · Direct3D 9_3`, Working Set **14.57 МиБ**, Commit **2.51 МиБ**, на скриншоте чётко виден текст «Привет, Windows 8.1».
- **Что не сделано / заметки:**
  - Прогон CI в GitHub Actions не проверен вживую, так как пуш в GitHub выполняется после ревью оркестратора.
  - Наблюдение по ВМ `test-myt`: снимок «чистая Industry x86» сохранён в живом состоянии (saved state). При прямом восстановлении без холодной перезагрузки `VBoxService 7.2.24` внутри ВМ падает с `Failed to accept session ...: VERR_NOT_FOUND` (рассинхрон HGCM-сессии). В `xtask vm-run` после `snapshot restore` выполняется `VBoxManage discardstate` (сбрасывает только текущее RAM-состояние запуска, сам снимок не трогает), затем холодный старт, автовход и интерактивный запуск через `schtasks`.
  - Для локальных коммитов выставлен repo-local `git config user.name/email` (`reiwinner` / `reiwinner@users.noreply.github.com`), глобального `~/.gitconfig` на машине не было.
Ревью (оркестратор, 2026-12-16): **принято**.
- Карточка выполнена полностью, лишнего не сделано. PLAN.md / DECISIONS.md / STATUS.md не тронуты, в AGENTS.md изменён только раздел сборки.
- `deps-check`: 9 системных DLL, без Visual C++ — белый список `xtask/allowed-dlls.txt` утверждён как есть (включая `ntdll.dll`, его тянет std).
- `unsafe` только в `platform` и `metro-ui`, с `// SAFETY:`; `SetProcessDpiAwareness` — динамически; строки — через `l10n`.
- Снимок экрана ВМ проверен вручную: «Привет, Windows 8.1 · WARP · Direct3D 9_3», 14,5 МиБ.
- Замечания на будущее (не блокируют):
  1. В ВМ режим без флагов — «Hardware 11_1», но это программный Microsoft Basic Render Driver. С задачи 0.4 `vm-run` по умолчанию запускает с `--max-feature-level=9_3`, чтобы ближе повторять SGX545.
  2. CI ещё не запускался. Шаг `rustup show` в новых rustup может не ставить закреплённый nightly — если упадёт, заменить на `rustup toolchain install`.
  3. Лог перезаписывается при каждом запуске — для прототипа нормально, в Фазе 1 заменить на `tracing` с ротацией.
  4. Разрешение ВМ было 1280×720 вместо 1366×768 — исправляет владелец в снимке.

### 0.2. HTTPS на целевом таргете
Статус: ready (после 0.1)
Зачем: TLS и корневые сертификаты не должны зависеть от Windows 8.1 (D-009).
Сделать:
- `reqwest` + `rustls` (провайдер ring) + `webpki-roots`, tokio с 2 рабочими потоками.
- Режим `yutate --probe-net`: GET `https://www.youtube.com/`, `https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg`, `https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest`. Вывести статус, версию TLS, время, размер ответа.
Приёмка: на стенде A все запросы — 200; прирост размера .exe и памяти записан.
Handoff:
Ревью:

### 0.3. yt-dlp на Windows 8.1 x86 — главная проверка
Статус: ready (после 0.1)
Зачем: проверить риски R1–R3. От этой задачи зависит, жив ли подход «извлечение только на устройстве».
Сделать:
1. CI-задача: собрать `qjs.exe` x86 из последнего релиза quickjs-ng (≥ 0.12), MSVC или clang-cl, статически. Артефакт.
2. Скачать nightly `yt-dlp_win_x86.zip` и для сравнения однофайловый `yt-dlp_x86.exe`.
3. Составить `tests/videos.toml` (~20 видео, типы — в docs/TESTING.md).
4. Скрипт `xtask ytdlp-probe` прогоняет по списку `yt-dlp -J --js-runtimes quickjs:<путь>\qjs.exe` в двух вариантах: без cookies и с cookies **тестового** аккаунта. Для каждого видео записать:
   - время: холодный кэш / тёплый кэш;
   - какие player-клиенты сработали;
   - есть ли avc1 ≤ 720p по https (DASH) и itag 18;
   - что пишет yt-dlp про PO Token и SABR;
   - результат загрузки первых 2 МБ каждого выбранного формата (нет ли 403).
5. Сравнить время старта: распакованная сборка против однофайловой.
6. Прогнать на стенде A, на стенде B в режиме «как Atom» и на основном ноутбуке.
Не делать: встраивать в приложение (это Фаза 2).
Приёмка: таблицы в `docs/PHASE0_REPORT.md` и вывод: go / no-go по R1, R2, R3 и рекомендуемые аргументы yt-dlp.
Handoff:
Ревью:

### 0.4. Плеер: готовый файл (itag 18)
Статус: ready (после 0.1 и 0.3)
Зачем: проверить базовый путь Media Foundation на 8.1 (D-004).
Сделать:
- В окне из 0.1: `IMFMediaEngine` в режиме DXGI (`MFCreateDXGIDeviceManager`), вывод кадров в визуал DirectComposition.
- `SetSource` на URL itag 18, полученный из yt-dlp.
- Управление с клавиатуры: пробел — пауза, ← / → — перемотка.
- Статистика: кадры, пропущенные кадры (`IMFMediaEngineEx::GetStatistics`), CPU, память.
Приёмка:
- играет на стенде A (программный декод) и на стенде B (DXVA), в том числе с `--max-feature-level=9_3`;
- цифры — в отчёте.
Handoff:
Ревью:

### 0.5. Плеер: DASH 720p через MSE
Статус: ready (после 0.4)
Зачем: 720p есть только раздельными потоками (D-004).
Сделать:
- `IMFMediaEngineClassFactoryEx::CreateMediaSourceExtension`.
- Два SourceBuffer: `video/mp4; codecs="avc1…"` и `audio/mp4; codecs="mp4a.40.2"`.
- Загрузка init-сегмента и диапазонов (по `sidx` или кусками фиксированного размера) с HTTP-заголовками из JSON yt-dlp.
- Буфер вперёд ≤ 60 с, удаление старых диапазонов, перемотка.
- Матрица `IsTypeSupported` для avc1 / vp9 / av01 / opus / mp4a на каждом стенде.
Приёмка:
- 720p H.264 + AAC играет 5 минут без рассинхрона на стенде B «как Atom»;
- перемотка работает;
- пропущенных кадров < 1%;
- память процесса и матрица кодеков — в отчёте.
Handoff:
Ревью:

### 0.6. InnerTube: RustyPipe или своё
Статус: ready (после 0.2)
Зачем: решение D-006.
Сделать:
- Подключить RustyPipe, собрать под `i686-win7-windows-msvc` (включая C-зависимости).
- Проверить: поиск, страница видео, канал, плейлист, комментарии, формат URL аватарок (можно ли получить JPEG), RSS-фиды каналов.
- С cookies тестового аккаунта: главная (рекомендации), лента подписок, история, «Смотреть позже», лайк.
- Экспериментально: вход как ТВ-клиент (OAuth через `youtube.com/activate`).
- Записать: лицензию RustyPipe, дату последнего релиза, состояние CI, прирост размера .exe.
- Если чего-то не хватает — оценить объём своей минимальной реализации (запросы `search`, `browse`, `next`).
Приёмка: таблица «функция → работает / нет / как» и рекомендация по D-006 в отчёте.
Handoff:
Ревью:

### 0.7. Google OAuth (device flow) + Data API
Статус: ready (после 0.2; нужен проект Google Cloud от владельца)
Чек-лист владельца:
- [ ] Создать проект в Google Cloud.
- [ ] Включить YouTube Data API v3.
- [ ] Экран согласия: тип External, перевести в «In production» (иначе refresh-токены живут 7 дней).
- [ ] Создать OAuth-клиент типа «TVs and Limited Input devices» и передать client ID / secret через локальный файл вне git.
Сделать:
- Device flow: показать код и ссылку, опрашивать токен, обновлять его.
- Хранение под DPAPI.
- Запросы: `subscriptions.list(mine=true)`, `videos.rate`, `playlists.list(mine=true)`.
- Посчитать расход квоты для типичного дня одного пользователя.
Приёмка: работает на стенде A, токен переживает перезапуск, расчёт квоты — в отчёте.
Handoff:
Ревью:

### 0.8. UI-набросок: хаб и прокрутка
Статус: ready (после 0.1, 0.2)
Зачем: проверить, что свой UI на Direct2D будет плавным на слабом железе (D-003).
Сделать:
- Хаб из 3 секций по 20 плиток с настоящими миниатюрами (JPEG → WIC в фоне → D2D-битмап).
- Инерционная прокрутка: колесо, перетаскивание мышью, WM_POINTER.
- Оверлей: кадры/с и память.
Приёмка:
- ≥ 30 кадров/с на стенде A (WARP);
- ≥ 50 кадров/с на стенде B с `--max-feature-level=9_3`;
- память ≤ 120 МБ.
Handoff:
Ревью:

### 0.9. Итоги Фазы 0
Статус: ready (после всех)
Исполнитель: оркестратор + владелец.
Сделать:
- Дописать `docs/PHASE0_REPORT.md`: цифры, go / no-go по R1–R5, режим «как Atom».
- Обновить DECISIONS (D-005, D-006, лицензия), PLAN (метрики, фазы).
- Написать `tasks/phase-1.md`.
Handoff:
Ревью:
