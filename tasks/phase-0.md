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
Статус: done
Зачем: TLS и корневые сертификаты не должны зависеть от Windows 8.1 (D-009).
Сделать:
- `reqwest` + `rustls` (провайдер ring) + `webpki-roots`, tokio с 2 рабочими потоками.
- Режим `yutate --probe-net`: GET `https://www.youtube.com/`, `https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg`, `https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest`. Вывести статус, версию TLS, время, размер ответа.
Приёмка: на стенде A все запросы — 200; прирост размера .exe и памяти записан.
Handoff:
- **Что сделано:**
  - В workspace (`Cargo.toml`, `crates/app/Cargo.toml`) добавлен HTTPS-стек с минимальными фичами (`default-features = false`, без `native-tls`/SChannel, без системного хранилища сертификатов, без `aws-lc-rs`, без `encoding_rs`/`winreg`): `reqwest 0.12.28` (`rustls-tls-webpki-roots`, `http2`), `rustls 0.23.49` (`ring`, `std`, `tls12`), `webpki-roots 1.0.12`, `tokio 1.54.2` (`rt-multi-thread`, `net`, `time`).
  - Реализован `crates/app/src/net_probe.rs` (без `unsafe`) и CLI-флаг `--probe-net` в `crates/app/src/main.rs`: работает без создания окна (лог в `--log-file` или `%LOCALAPPDATA%\Yutate\yutate.log` + stdout через `platform::attach_parent_console()`). Использует `tokio` с 2 рабочими потоками (`yutate-net`), `rustls::crypto::ring::default_provider()`, `webpki_roots::TLS_SERVER_ROOTS` (112 корневых сертификатов), ALPN `h2`/`http/1.1`, `https_only(true)`, `User-Agent: Yutate/<версия>`, явные лимиты (`connect_timeout=15s`, `timeout=30s`, `pool_max_idle_per_host=4`, `pool_idle_timeout=30s`, потоковое чтение тела чанками с лимитом `MAX_PROBE_BODY_BYTES=16 MiB`). Для точного определения согласованной версии TLS (`TLSv1.3`/`TLSv1.2`) используется прозрачная обёртка `TlsVersionObserver` над `WebPkiServerVerifier` (без ослабления проверки сертификатов и без доступа к ключам, с отключённым TLS resumption в режиме пробы).
  - В `crates/platform/src/lib.rs` добавлены `MemoryStats::peak_working_set_mib()` и `attach_parent_console()` (`GetStdHandle`/`AttachConsole` из `kernel32.dll`, Windows XP+, с `// SAFETY:`).
  - В `xtask/src/vm_run.rs` и `xtask/src/main.rs`: `--max-feature-level=9_3` сделан значением по умолчанию (добавлен `--no-max-feature-level` для отключения), добавлен режим `vm-run --probe-net` (запуск без окна и без входа на рабочий стол через `VBoxManage guestcontrol run`) и вывод фактического разрешения PNG-скриншота (`IHDR`).
  - Добавлены юнит-тесты: 3 в `crates/app/src/net_probe.rs`, проверка `--probe-net` в `crates/app/src/main.rs`, 2 в `xtask/src/vm_run.rs`.
- **Обоснование зависимостей (AGENTS.md, правило 5):**
  - `reqwest 0.12.28` (`MIT OR Apache-2.0`, архив `.crate` 157 КБ): HTTP/1.1 + HTTP/2 клиент с `rustls` + `webpki-roots`; собирается на `i686-win7-windows-msvc`.
  - `rustls 0.23.49` (`Apache-2.0 OR ISC OR MIT`, архив `.crate` 390 КБ): современная реализация TLS 1.2/1.3 на Rust без зависимости от SChannel Windows 8.1; собирается на `i686-win7-windows-msvc`.
  - `ring 0.17.14` (`Apache-2.0 AND ISC`, архив `.crate` 1.50 МБ, транзитивно через `rustls`): криптопровайдер для `rustls`; C/MASM компилируется статически с `/MT` на `i686-win7-windows-msvc` средствами VS Build Tools без CMake/NASM/Perl (без `vcruntime*`/`ucrt*`).
  - `webpki-roots 1.0.12` (`CDLA-Permissive-2.0`, архив `.crate` 200 КБ): 112 встроенных корневых сертификатов Mozilla, независимость от устаревшего хранилища сертификатов 8.1; собирается на `i686-win7-windows-msvc`.
  - `tokio 1.54.2` (`MIT`, архив `.crate` 988 КБ): асинхронный рантайм для фоновых задач (2 рабочих потока по PLAN.md §4); собирается на `i686-win7-windows-msvc`.
  - Суммарный вклад всего стека (включая транзитивные `hyper`, `h2`, `url`/`idna`/`icu_*_data`) в release `yutate.exe`: **+2 307 072 байт (+2.20 МиБ)**, итоговый размер **2.45 МиБ** (бюджет PLAN.md §7 ≤ 15 МБ).
- **Новые системные DLL (для решения оркестратора по `xtask/allowed-dlls.txt`, правило 11):**
  - `xtask/allowed-dlls.txt` **не расширялся**.
  - По `deps-check` и `dumpbin /imports` (release и debug): **0** runtime-зависимостей (`vcruntime*`, `msvcp*`, `api-ms-win-crt-*`) и **0** Win10+ API (`bcryptprimitives.dll` / `ProcessPrng` отсутствуют).
  - Появились ровно **3 новые системные DLL Windows 8.1** (всего 12 DLL = 9 из 0.1 + 3 новые):
    1. `ws2_32.dll` (Windows 2000+): Winsock2 (`WSAStartup`, `WSASocketW`, `WSAGetLastError`, `WSASend`, `WSAIoctl`, `getaddrinfo`, `freeaddrinfo`, `connect`, `bind`, `send`, `recv`, `shutdown`, `closesocket`, `setsockopt`, `getsockopt`, `ioctlsocket`, `getpeername`, `getsockname`) — TCP и DNS (`std::net`, `tokio`, `mio`, `socket2`).
    2. `bcrypt.dll` (Windows Vista+): только `BCryptGenRandom` — CSPRNG в `ring 0.17.14`.
    3. `advapi32.dll` (Windows XP+): только `SystemFunction036` (`RtlGenRandom`) — CSPRNG в `getrandom 0.2.17` на `i686-win7-windows-msvc`.
- **Проверки и цифры:**
  - `cargo fmt --all -- --check`: **PASS**; `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 предупреждений); `cargo test --workspace`: **PASS** (9 тестов: 5 в `app`, 4 в `xtask`); `cargo xtask build` и `cargo xtask build --release` (`i686-win7-windows-msvc`, `+crt-static`): **PASS**.
  - `cargo xtask check`: шаги 1–4 **PASS**; шаг 5 (`deps-check`) останавливается только на 3 новых системных DLL (`advapi32.dll`, `bcrypt.dll`, `ws2_32.dll`), т.к. белый список не изменялся исполнителем.
  - **Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`):**
    - release: **2 565 120 байт (~2.45 МиБ)** vs 0.1 `258 048 байт (~252 КБ)` → прирост **+2 307 072 байт (+2.20 МиБ)**;
    - debug: **8 329 728 байт (~7.94 МиБ)** vs 0.1 `919 552 байт (~898 КБ)` → прирост **+7 410 176 байт (+7.07 МиБ)**.
  - **Стенд A — ВМ `test-myt` (Windows Embedded 8.1 Industry x86, release, снимок «чистая Industry x86» не менялся):**
    - `cargo xtask vm-run --release --probe-net` (без окна, без входа на рабочий стол, `exit=0`, `passed=3/3`):
      - `https://www.youtube.com/`: статус **200**, **TLSv1.3**, HTTP/2.0, **701 мс**, **971 343 байт**;
      - `https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg`: статус **200**, **TLSv1.3**, HTTP/2.0, **359 мс**, **10 303 байт**;
      - `https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest`: статус **200**, **TLSv1.3**, HTTP/2.0, **357 мс**, **40 150 байт**;
      - Память (`--probe-net`): до создания tokio/reqwest — Working Set **3.19 МиБ**, Commit **0.71 МиБ**; после 3 запросов (рантайм и клиент живы) — Working Set **6.27 МиБ** (Peak **6.31 МиБ**), Commit **1.58 МиБ** → прирост сетевого рантайма **+3.08 МиБ WS** (+3.12 МиБ peak) / **+0.87 МиБ Commit**.
    - `cargo xtask vm-run --release` (GUI-окно, `--max-feature-level=9_3` по умолчанию):
      - Скриншот `target/vm-run/screenshot-default-9_3.png` проверен визуально и по IHDR: **1366×768**, чётко виден текст «Привет, Windows 8.1 · Hardware · Direct3D 9_3», `client=1350x729`;
      - Память GUI: Working Set **15.39 МиБ**, Commit **2.60 МиБ** vs 0.1 (`14.47 МиБ` WS / `2.58 МиБ` Commit) → прирост образа в простое GUI **+0.92 МиБ WS** / **+0.02 МиБ Commit**.
  - **Стенд C — хост Windows 10/11 (`cargo xtask run --release -- --probe-net`, `exit=0`, `passed=3/3`):**
    - `https://www.youtube.com/`: **200**, **TLSv1.3**, HTTP/2.0, **553 мс**, **971 789 байт**;
    - `https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg`: **200**, **TLSv1.3**, HTTP/2.0, **207 мс**, **10 303 байт**;
    - `https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest`: **200**, **TLSv1.3**, HTTP/2.0, **251 мс**, **40 150 байт**;
    - Память: до WS **9.17 МиБ** / Commit **1.75 МиБ** → после WS **12.57 МиБ** (Peak **12.57 МиБ**) / Commit **2.75 МиБ** (**+3.40 МиБ WS** / **+1.00 МиБ Commit**).
- **Оценка памяти новых структур (правило 4):**
  - В `.rdata` образа: таблица `webpki-roots` (112 корневых сертификатов, ~200 КБ) и таблицы `idna`/`icu_*_data` (~644 КБ `.rdata` суммарно в `.exe`).
  - В рантайме: `tokio` (2 рабочих потока) + `rustls::ClientConfig` + `reqwest::Client` (`pool_max_idle_per_host = 4`, `pool_idle_timeout = 30s`) → ~3.1 МиБ Working Set (~0.9 МиБ Commit) на Windows 8.1 x86; тела ответов в `--probe-net` читаются потоково с лимитом 16 МиБ без удержания в RAM.
- **Что не сделано / вопросы / предложения:**
  - Ждёт утверждения оркестратором добавления `ws2_32.dll`, `bcrypt.dll`, `advapi32.dll` в `xtask/allowed-dlls.txt` — после этого `cargo xtask check` и CI станут полностью зелёными.
  - Предложение к `AGENTS.md`: обновить описание флагов `cargo xtask vm-run` (`--max-feature-level=9_3` по умолчанию, добавлены `--no-max-feature-level` и `--probe-net`).
  - Наблюдение: в `rustls 0.23.49` функция `rustls::crypto::ring::default_provider()` помечена `#[deprecated]` («no support for post-quantum algorithms»); в `net_probe.rs` подавлено `#[allow(deprecated)]`, т.к. D-009 / карточка 0.2 явно фиксируют `ring`.
Ревью (оркестратор, 2026-12-16): **принято**.
- Стек минимальный (без native-tls/SChannel и системного хранилища), лицензии совместимы. Рост .exe +2,2 МиБ (итог 2,45 МиБ) — в бюджете ≤ 15 МБ.
- `TlsVersionObserver` полностью делегирует проверку `WebPkiServerVerifier` и только запоминает версию TLS — проверка сертификатов не ослаблена; отключение resumption — только в режиме пробы.
- Новые DLL `ws2_32.dll`, `bcrypt.dll`, `advapi32.dll` есть в Windows 8.1 — добавлены в белый список. Win10+ API (`ProcessPrng`) нет.
- Стенд A: 3/3 по 200, TLS 1.3 + HTTP/2; сетевой рантайм +3,1 МиБ WS. Разрешение ВМ 1366×768 подтверждено.
- Предложение по AGENTS.md (флаги `vm-run`) внесено оркестратором.
- На будущее: `ring::default_provider()` в rustls помечен устаревшим (нет постквантовых алгоритмов). Оставляем ring (aws-lc-rs требует CMake/NASM и не проверен на i686-win7); `#[allow(deprecated)]` — только в одном месте, вынести в общий HTTP-модуль в Фазе 1.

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
Статус: review
Зачем: проверить, что свой UI на Direct2D будет плавным на слабом железе (D-003).
Контекст: PLAN.md §3 п.3, §4.4, §7; DECISIONS D-003, D-009; docs/DESIGN.md; docs/TESTING.md.
Сделать:
- Хаб из 3 секций по 20 плиток с настоящими миниатюрами (JPEG → WIC в фоне → D2D-битмап).
- Инерционная прокрутка: колесо, перетаскивание мышью, WM_POINTER.
- Оверлей: кадры/с и память.
Приёмка:
- ≥ 30 кадров/с на стенде A (WARP);
- ≥ 50 кадров/с на стенде B с `--max-feature-level=9_3`;
- память ≤ 120 МБ.
Handoff:
- **Что сделано:**
  - В `crates/metro-ui` реализованы:
    - `src/wic.rs`: фоновый декодер JPEG через COM WIC (`CoCreateInstance(&CLSID_WICImagingFactory)` из `ole32.dll`, без статического импорта `windowscodecs.dll`) с масштабированием до `280×158` `32bppPBGRA` (≪ 4096 лимита D3D 9_3) и юнит-тестами;
    - `src/scroll.rs`: физика горизонтальной инерционной прокрутки (колесо мыши, 1:1 перетаскивание с EMA-скоростью, «резинка» на краях, без `unsafe`, с юнит-тестами);
    - `src/hub.rs`: горизонтальный хаб Windows 8.1 Modern UI (3 секции × 20 плиток = 60 реальных видео) на дереве визуалов DirectComposition (`IDCompositionSurface` `2980×462` для каждой секции + частичное обновление плиток `BeginDraw(Some(&tile_rect))` + сдвиг через `SetOffsetX2` + «липкие» заголовки секций + оверлей FPS/ОЗУ + индикатор прокрутки + ввод колесом, мышью, `WM_POINTER` и клавиатурой + режим `--bench-scroll`). Весь `unsafe` изолирован в `metro-ui` с комментариями `// SAFETY:`.
  - В `crates/app` реализованы:
    - `src/hub_demo.rs` (без `unsafe`): 60 уникальных реальных видео (из 4 живых каналов), фоновый загрузчик `mqdefault.jpg` (`tokio` 2 потока, `reqwest` + `rustls`/`ring` + `webpki-roots`, 6 параллельных загрузок) → `sync_channel(16)` → 2 MTA-потока WIC → `sync_channel(12)` + `PostMessageW(WM_APP_TILE_READY)` в UI-поток;
    - `src/l10n.rs`: локализованные строки хаба и оверлея (RU/EN/UK);
    - `src/main.rs`: хаб стал режимом GUI по умолчанию (добавлены `--bench-scroll` и `--hello` для прежнего экрана 0.1).
  - В `xtask` (`src/vm_run.rs`, `src/main.rs`) добавлен флаг `--bench-scroll` для автозамера прокрутки и снятия скриншота в ВМ.
  - Замеры, сравнение swap-chain vs DirectComposition и диагностика ВМ записаны в `docs/phase0/0.8.md`.
- **Обоснование зависимостей (AGENTS.md, правило 5):**
  - Новых сторонних крейтов **не добавлено**.
  - В `crates/metro-ui/Cargo.toml` включены 3 дополнительные фичи уже используемого `windows 0.58` (`MIT OR Apache-2.0`): `Win32_Graphics_Imaging` (COM WIC, Windows Vista+), `Win32_UI_Input_Pointer` (`WM_POINTER*` / `GetPointerInfo`, Windows 8+, `user32.dll`), `Win32_UI_Input_KeyboardAndMouse` (`SetCapture`/`ReleaseCapture`/VK-коды, `user32.dll`). Все собираются из коробки на `i686-win7-windows-msvc`.
- **Новые системные DLL (правило 11):**
  - Новых DLL **нет** — ровно **12 системных DLL Windows 8.1** из белого списка `xtask/allowed-dlls.txt` (`deps-check` зелёный для debug и release). `xtask/allowed-dlls.txt` не менялся.
- **Оценка памяти новых структур (правило 4):**
  - 3 поверхности секций `IDCompositionSurface` (`2980 × 462 × 4` × 3 ≈ 15,7 МиБ) + шапка/заголовки/оверлей (~1,2 МиБ);
  - ограниченные очереди: `RAW_JPEG_QUEUE_CAP = 16` (лимит файла `512 КБ`, типично ~200 КБ) и `UI_DECODED_QUEUE_CAP = 12` (≤ 2,1 МиБ);
  - HTTP-пул `pool_max_idle_per_host = 6`, `pool_idle_timeout = 30 s`.
  - Фактическая память процесса с 60/60 миниатюрами: **33,6 МиБ WS** (пик **54,2 МиБ**, Commit **6,28 МиБ**) в ВМ 8.1 x86; **46,2–56,3 МиБ WS** (пик ≤ **69,5 МиБ**) на ноутбуке — везде с большим запасом ниже лимита ≤ 120 МиБ.
- **Проверки и цифры:**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy -D warnings`, 15 юнит-тестов, сборка `i686-win7-windows-msvc`, `deps-check`).
  - Размер `yutate.exe` (`i686-win7-windows-msvc`, `+crt-static`): release **2 765 312 Б (~2,64 МиБ)** (+195,5 КБ к базе 0.2), debug **9 051 648 Б (~8,63 МиБ)**.
  - **Стенд C (ноутбук, Windows 10/11, release `i686-win7`, `--bench-scroll`):**
    - Hardware `11_1`: 60/60 плиток за 676–726 мс, **59,26–60,00 FPS** (`avg_draw_ms = 0,06 мс`, p95 17,4–19,9 мс), WS **47,8–56,3 МиБ** (пик 62,0 МиБ);
    - Hardware `9_3`: 60/60 плиток за 644–649 мс, **58,17–60,00 FPS** (`avg_draw_ms = 0,06 мс`, p95 17,5–20,9 мс), WS **46,2–48,1 МиБ** (пик 53,9 МиБ);
    - WARP `9_3`: 60/60 плиток за 713–723 мс, **58,64–60,00 FPS** (`avg_draw_ms = 0,06–0,07 мс`, p95 17,5–20,8 мс), WS **48,5–50,6 МиБ** (пик 69,5 МиБ), Commit 18,5 МиБ.
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, release, с блокировкой `test-myt.lock`, снимок не менялся):**
    - `--warp --max-feature-level=9_3 --bench-scroll`: 60/60 плиток за 1 469 мс, WS **33,63 МиБ** (пик 54,21 МиБ), Commit **6,28 МиБ**, **`avg_draw_ms = 0,29 мс`**, **`scroll_avg_fps = 9,46 FPS`** (`avg_present_ms = 105,55 мс`, p95 161,01 мс);
    - default `--max-feature-level=9_3 --bench-scroll`: 60/60 плиток за 1 712 мс, WS **29,58 МиБ** (пик 53,02 МиБ), Commit **7,51 МиБ**, `avg_draw_ms = 0,33 мс`, `scroll_avg_fps = 8,29 FPS` (`avg_present_ms = 120,28 мс`).
    - Скриншот `target/vm-run/screenshot-bench-warp-9_3.png` (1366×768) проверен визуально: Modern UI хаб, 60/60 реальных миниатюр без разрывов, «липкие» заголовки, оверлей FPS/ОЗУ.
    - Причина потолка ~9,5 FPS в ВМ диагностирована (подробно в `docs/phase0/0.8.md` §4): в `VBox.log` активен режим Hyper-V NEM (`AMD-V is not available`) + `CpuExecutionCap = 50` + `VBoxSVGA` без 3D — сам `dwm.exe` тратит ~105 мс на программное копирование движущейся области `1350×462` при том, что `yutate.exe` тратит всего `0,29 мс` (и со статичной сценой тот же цикл DirectComposition в той же ВМ даёт 59,70 FPS).
- **Что не сделано (отложено):**
  - Замер на стенде B (Dell Latitude E6530 с Windows 8.1 32-bit, `--max-feature-level=9_3` и `--warp`) — **отложено** (E6530 ещё не готов).
  - Сенсорный ввод `WM_POINTER` реализован и скомпилирован, но вживую на сенсорном экране не прогонялся (автотест через `InjectTouchInput` запланирован в `docs/TESTING.md` на Фазу 1).
- **Предложения к плану / решениям (для оркестратора):**
  - Принять **GO по D-003**: архитектура DirectComposition retained surfaces (`IDCompositionSurface` + `SetOffsetX2`) подтвердила расход 0,06–0,29 мс/кадр и 34–56 МиБ ОЗУ.
  - В `docs/TESTING.md` уточнить, что на стенде A под Hyper-V NEM (`green turtle`) + `CpuExecutionCap = 50` потолок DWM+VBoxSVGA составляет ~9–10 FPS для любого движения по экрану, поэтому критерий `≥ 30 FPS на WARP` проверять на E6530 с `--warp` (или в ВМ при выключенном Hyper-V).
Ревью (оркестратор, 2026-12-16): **принято**.
- D-003 подтверждён: хаб из 60 плиток на DirectComposition-поверхностях (все ≤ 4096), приложение тратит 0,06–0,29 мс на кадр; 58–60 кадров/с на WARP и 9_3 на ноутбуке; память в ВМ 34 МиБ (пик 54) при бюджете 120.
- Миниатюры: загрузка в tokio, декод WIC в 2 фоновых потоках, ограниченные очереди, частичные обновления поверхностей — UI-поток не блокируется. Новых зависимостей и DLL нет.
- 9,5 кадров/с в ВМ объяснены и подтверждены логом VirtualBox: Hyper-V на ноутбуке → режим NEM, DWM копирует движущуюся область программно. Это ограничение стенда A, не кода; учтено в docs/TESTING.md.
- Отложено: замер на уровне 9_3 на стенде B.

### 0.9. Итоги Фазы 0
Статус: ready (после всех)
Исполнитель: оркестратор + владелец.
Сделать:
- Дописать `docs/PHASE0_REPORT.md`: цифры, go / no-go по R1–R5, режим «как Atom».
- Обновить DECISIONS (D-005, D-006, лицензия), PLAN (метрики, фазы).
- Написать `tasks/phase-1.md`.
Handoff:
Ревью:
