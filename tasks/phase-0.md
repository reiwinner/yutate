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
Статус: done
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
- **Что сделано:**
  - Добавлена CI-задача `.github/workflows/qjs-x86.yml`: собирает `qjs.exe` x86 из `quickjs-ng v0.18.0` (MSVC `/MT`, `-A Win32`, `/arch:SSE2`), проверяет запуск, PE-заголовок x86 и импорты (только `kernel32.dll`), выкладывает артефакт `qjs-win81-x86` с `SHA256SUMS.txt`. Локально собрано и проверено: 997 888 байт (~975 КБ), подсистема `6.00`, импортирует **только `KERNEL32.dll`**.
  - Скачаны и сверены по `SHA2-256SUMS` в `target/tools/` (вне git): `yt-dlp_win_x86.zip` и `yt-dlp_x86.exe` (`nightly@2026.12.14.235905`), исходники `quickjs-ng v0.18.0`, а также для сравнения готовый `qjs-windows-x86.exe` из релиза `quickjs-ng v0.18.0`.
  - Составлен `tests/videos.toml` — 20 проверенных публичных видео по всем 11 категориям `docs/TESTING.md` (обычные, музыкальные с правообладателем, 18+ жёсткое и 18+ embed, 8ч/10ч > 3ч, 1080p60/4K60, вертикальное 1080×1920, старое 240p, бывшая премьера `was_live=true`, недоступное в регионе JP, субтитры до 30 языков, популярные с AV1).
  - Реализована команда `cargo xtask ytdlp-probe` (`xtask/src/ytdlp_probe.rs`, `xtask/src/main.rs`) с поддержкой `--cookies`, `--extractor-args`, бенчмарка старта (`--version` × 5), замера холодного и тёплого кэша, разбора stderr (клиенты, QuickJS, кэш, PO Token, SABR), выбора `avc1 ≤ 720p https` DASH + `mp4a https` + `itag 18` и загрузки первых 2 МБ через `reqwest` + `rustls` + `webpki-roots` (работает на Windows 8.1 x86 при кросс-компиляции `xtask.exe` без системного TLS). Добавлены 3 юнит-теста.
  - Проведены полные прогоны на стенде C (Windows 11) и стенде A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, снимок «чистая Industry x86» не менялся). Отчёт с таблицами, выводами go/no-go и рекомендуемыми аргументами записан в `docs/phase0/0.3.md`.
- **Обоснование зависимостей (правило 5):**
  - `serde_json 1` (`MIT OR Apache-2.0`, ~150 КБ `.crate`, чистый Rust, собирается на `i686-win7-windows-msvc`): добавлен **только в `xtask`** для разбора JSON вывода `yt-dlp -J`. В `yutate.exe` никаких зависимостей и кода не добавлялось.
  - В `xtask` переиспользованы уже утверждённые в workspace `reqwest`/`rustls`/`webpki-roots`/`tokio` для проверки загрузки первых 2 МБ на Windows 8.1.
- **Новые системные DLL:** нет (`yutate.exe` не менялся; `deps-check` 12/12 PASS).
- **Проверки и главные цифры (подробно — `docs/phase0/0.3.md`):**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy -D warnings`, 12 юнит-тестов, сборка `i686-win7-windows-msvc`, `deps-check` PASS).
  - **Работа на Windows 8.1 x86 (`6.3.9600`):** `yt-dlp_win_x86.zip` (Python 3.14.11) и оба `qjs.exe` (MSVC и MinGW) запускаются и работают. **Важно по R13:** `python314.dll` импортирует `api-ms-win-crt-*.dll` (UCRT), которого нет в `_internal/`; в ВМ он есть благодаря образу Eagle123, а на чистом планшете без обновлений потребуется KB2999226 — нужно проверять `ucrtbase.dll` при первом запуске.
  - **Старт (`--version`, медиана из 5):** распакованный vs однофайловый — **308 мс vs 861 мс** (2.80×) на стенде C; **1704 мс vs 3892 мс** (2.28×) в ВМ 8.1.
  - **По умолчанию (`tv_samsung`+`visionos`+`qjs`, без cookies):** на стенде C **18/20** извлечено (2 ожидаемые ошибки: 18+ `07FYdnEawAQ`, geo-block `sJL6WA-aGkQ`), `avc1 ≤ 720p https` **17/18**, `mp4a https` **17/18**, `itag 18` **18/18**, загрузка 2 МБ **52/52 HTTP 206 (0×403)**; в ВМ 8.1 (5 видео) **15/15 HTTP 206 (0×403)**. Предупреждений PO Token / SABR на обычных видео нет (есть только у `web_embedded` на детских/18+ и при ручном `android_vr`/`ios`/`android`/`web`/`mweb`).
  - **Скорость (риск R3):** по умолчанию **13.66 с холод / 13.58 с тепло** (стенд C) и **38.26 с / 38.48 с** (ВМ 8.1, MSVC `qjs`) — тёплый кэш почти не помогает, т.к. `yt_dlp_ejs` каждый раз заново парсит `base.js` в QuickJS (~11 с на ноутбуке). Upstream MinGW `qjs-windows-x86.exe` на ~25% быстрее (~30 с в ВМ, ~11.5 с на ноутбуке) за счёт `DIRECT_DISPATCH` (computed goto).
  - **Быстрый путь (`youtube:player_client=visionos`):** без QuickJS, **1.77 с / 1.73 с** (стенд C) и **3.96 с / 3.77 с** (ВМ 8.1, в **10× быстрее**), отдаёт `avc1 ≤ 720p` (вкл. 720p60 `298`) + `mp4a` DASH; 34/34 HTTP 206 на стенде C и 33/34 в ВМ (1 случай 403 на `mPZkdNFkNps` `mp4a`), но без `itag 18`.
  - **Итог:** R1 — GO (с автообновлением nightly), R2 — GO (на дек. 2026), R3 — **CONDITIONAL GO** (двухступенчатая схема: сначала `visionos` ~1.8–4 с, при ошибке/403/нужде в `itag 18` — откат на default+QuickJS; требует проверки на E6530 «как Atom»).
- **Отложено:**
  - Прогон с cookies тестового аккаунта (cookies пока нет; поддержка `--cookies` в `xtask ytdlp-probe` готова).
  - Замеры на стенде B (Dell E6530 «как Atom» не готов).
- **Предложения к плану / оркестратору:**
  - В PLAN.md §4.2 указано, что готовых 32-bit сборок `quickjs-ng` нет — в `v0.18.0` уже появился официальный `qjs-windows-x86.exe` (MinGW, импортирует только `KERNEL32.dll` + `msvcrt.dll`, на ~25% быстрее MSVC из-за computed goto). Предлагается либо перевести `.github/workflows/qjs-x86.yml` на `clang-cl` `/MT` (computed goto + статическая CRT), либо рассмотреть официальный `qjs-windows-x86.exe`.
  - Добавить в Фазу 2/4 проверку наличия `ucrtbase.dll` (KB2999226) перед запуском `yt-dlp` и всегда задавать записываемый `current_dir` для процесса `yt-dlp` (в ВМ при запуске с `CWD=C:\Windows\system32` yt-dlp падал на записи временного файла).
Ревью (оркестратор, 2026-12-16, ночная проверка без владельца): **принято**, слито в main 2026-12-16.
- Главный вывод подтверждён таблицами: на Windows 8.1 x86 без cookies yt-dlp nightly + qjs работает, 18/18 доступных видео, avc1 ≤ 720p DASH и mp4a по https на всех обычных видео, 0×403 на клиентах по умолчанию, PO Token/SABR не мешают. R1 и R2 — GO на сейчас.
- R3: клиенты по умолчанию (`tv_samsung` + QuickJS) — 38 с в ВМ, оценка 60–120 с на Atom: не годится. Быстрый путь `player_client=visionos` (без QuickJS) — ~4 с в ВМ. Принимаю двухступенчатую стратегию: сначала `visionos`, при отказе/403 — полный путь. Внести в D-005 при слиянии.
- Новый риск (R14 при слиянии): Python 3.14 внутри `yt-dlp_win_x86.zip` требует UCRT (KB2999226). В ВМ он есть из сборки Eagle123, на планшете — неизвестно. В Фазе 2: проверка `ucrtbase.dll` перед запуском yt-dlp + понятная инструкция; `current_dir` для yt-dlp — всегда записываемая папка.
- qjs: собирать в CI через `clang-cl /MT` (computed goto, +25% скорости, статическая CRT) — отдельная небольшая задача в Фазе 2. PLAN §4.2 поправить: у quickjs-ng v0.18 есть 32-битная MinGW-сборка.
- Замечание к отчёту: SHA256 однофайлового `yt-dlp_x86.exe` совпадает хвостом с SHA256 zip — похоже на ошибку копирования, перепроверить (не блокирует).
- Отложено: прогон с cookies, стенд B.

### 0.4. Плеер: готовый файл (itag 18)
Статус: done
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
- **Что сделано:**
  - В `crates/media` (`crates/media/src/lib.rs`, `Cargo.toml`) реализован `MediaEnginePlayer`: `MFStartup`/`MFShutdown` (RAII с правильным порядком освобождения COM до `MFShutdown`), `ID3D10Multithread::SetMultithreadProtected(TRUE)`, `MFCreateDXGIDeviceManager` + `ResetDevice`, `CoCreateInstance(CLSID_MFMediaEngineClassFactory)`, `IMFMediaEngine` + `IMFMediaEngineEx::EnableWindowlessSwapchainMode(TRUE)`, неблокирующий `IMFMediaEngineNotify` → `mpsc::Sender` + пробуждение UI-потока, `SetSource`, `Play`/`Pause`/`toggle_play_pause`, `seek_relative`/`seek_to`, `UpdateVideoStream`, `GetVideoSwapchainHandle` (без `CloseHandle` — владеет MF), `GetStatistics` (чтение `PROPVARIANT` напрямую без `propsys.dll`). Добавлены 3 юнит-теста.
  - В `crates/metro-ui` (`crates/metro-ui/src/player_window.rs`, `lib.rs`) добавлено окно плеера `run_player_window` на DirectComposition: дерево `root_visual` → нижний `video_visual` (`IDCompositionDevice::CreateSurfaceFromHandle`) + верхний прозрачный `overlay_visual` (Direct2D/DirectWrite Metro-HUD + полоса прогресса), попытка `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` на Hardware с откатом при `--warp`/неподдержке, обработка `WM_APP+1` (`PostMessageW`), клавиатура (`Space`, `←`/`→`, `Esc`), таймер обновления HUD (500 мс). Окно-«привет» 0.1 сохранено без изменений.
  - В `crates/platform` (`crates/platform/src/lib.rs`) добавлен `CpuUsageSampler` (`GetProcessTimes` + `GetSystemInfo`, только `kernel32.dll`, Windows XP+) с юнит-тестом.
  - В `crates/app` (`crates/app/src/player_file.rs`, `l10n.rs`, `main.rs`) добавлены CLI-флаги `--play-url`, `--play-url-file`, `--seek-after-ms`, локализация строк плеера (RU/EN/UK, правило 9), очистка query-параметров URL перед логированием (правило 6), логирование `player_stats` и `player_summary`. Весь `unsafe` остаётся только в `media`, `metro-ui` и `platform` с `// SAFETY:`.
  - Отчёт с таблицей замеров и выводами записан в `docs/phase0/0.4.md`.
- **Зависимости (правило 5):** новых крейтов нет (включены только доп. features уже используемого `windows 0.58`: `implement`, `Win32_Media_MediaFoundation`, `Win32_Graphics_Direct3D10`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_System_SystemInformation`). Прирост release `yutate.exe`: **+106 496 байт (+104 КБ)**, итоговый размер **2 671 616 байт (~2.55 МиБ)**.
- **Новые системные DLL (для `xtask/allowed-dlls.txt`, файл не менялся):**
  - Ровно **1 новая системная DLL Windows 8.1** (всего 13 DLL = 12 из 0.2 + 1):
    1. `mfplat.dll` (Windows Vista / 8+): ровно 4 функции — `MFStartup` (Vista+), `MFShutdown` (Vista+), `MFCreateAttributes` (Vista+), `MFCreateDXGIDeviceManager` (Windows 8+).
  - `propsys.dll`, `vcruntime*`, `api-ms-win-crt-*` и Win10+ API отсутствуют.
- **Оценка памяти новых структур (правило 4):** `MediaEnginePlayer` + `PlayerHost` держат только COM-указатели и 2 буфера swap chain HUD (`1350×729×4×2 ≈ 7.5 МиБ` видеопамяти); буферизацией и декодом управляет Media Engine (~30 МиБ в ВМ 8.1 поверх окна). Итоговый пик Working Set в ВМ 8.1 — **59.8 МиБ** (Commit **35.8 МиБ**), на Windows 11 — **89.1 МиБ** (`9_3` DXVA) / **128.2 МиБ** (WARP).
- **Проверки и цифры (подробно — `docs/phase0/0.4.md`):**
  - `cargo fmt --all -- --check`: **PASS**; `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**; `cargo test --workspace`: **PASS** (17 тестов: 6 `app`, 3 `media`, 1 `platform`, 7 `xtask`); `cargo xtask build` и `build --release`: **PASS**; `deps-check` падает только на 1 новой системной DLL (`mfplat.dll`).
  - **Стенд C (Windows 11, `YE7VzlLtp-4` `itag 18` 640×360@24):**
    - Hardware `11_1` (`video_support=true`): `FirstFrame=574 мс`, `193/0` кадров (**0.00%** drop), `23.0 fps`, CPU ср. `0.5%`, WS `89.2 МиБ`, `Seeked` OK.
    - Hardware `9_3` (`--max-feature-level=9_3`, `video_support=true`): `FirstFrame=317 мс`, `193/0` (**0.00%** drop), `23.0 fps`, CPU ср. `0.3%`, WS `89.1 МиБ`, `Seeked` OK.
    - WARP `9_3` (`--warp --max-feature-level=9_3`): `FirstFrame=336 мс`, `196/0` (**0.00%** drop), `24.0 fps`, CPU ср. `2.5%`, WS `128.2 МиБ`, `Seeked` OK.
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, эталонный снимок не менялся):**
    - Прямой `SetSource("https://...googlevideo.com/...")` сработал на Windows 8.1 x86.
    - `--max-feature-level=9_3` и `--warp --max-feature-level=9_3`: на скриншотах чётко видны декодированные кадры Big Buck Bunny + прозрачный Metro-HUD, работают `Space` (пауза/пуск), `→` (+10 с) и `auto_seek` (60 с), пик ОЗУ **59.8 МиБ WS / 35.8 МиБ Commit**. Программный декод+масштабирование в ВМ без 3D ожидаемо пропускает ~40–50% кадров.
- **Отложено:**
  - Замер аппаратного DXVA-декодирования на стенде B (Dell E6530 с Windows 8.1 32-bit «как Atom» не готов).
- **Предложения к плану / на будущее:**
  - Добавить `mfplat.dll` в `xtask/allowed-dlls.txt`.
  - В Фазе 1 размер окна по умолчанию брать из `SPI_GETWORKAREA` (при 1366×768 в `(0,0)` нижние ~30 пкс перекрываются панелью задач Windows 8.1).
Ревью (оркестратор, 2026-12-16, ночная проверка без владельца): **принято**, слито в main 2026-12-16.
- Media Engine + DXGI + DirectComposition работает на 8.1 x86, в т.ч. на уровне 9_3 с DXVA (стенд C: 0% пропусков, CPU 0,3%). Память в ВМ 59,8 МиБ пик.
- `mfplat.dll` (MFCreateDXGIDeviceManager — Windows 8+) утверждаю в белый список при слиянии.
- Пропуски кадров в ВМ — следствие программного декода в VirtualBox без 3D, не кода.
- На Фазу 1: размер окна по умолчанию — из `SPI_GETWORKAREA` (панель задач перекрывает низ).
- Отложено: DXVA на стенде B.

### 0.5. Плеер: DASH 720p через MSE
Статус: done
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
- **Что сделано:**
  - В `crates/media/src/sidx.rs` реализован безопасный (0 `unsafe`) парсер ISO-BMFF `ftyp` + `moov` + `sidx` (ISO/IEC 14496-12 §8.16.3) с автозапросом догрузки при усечении `sidx`, поиском сегмента по времени для перемотки и запасным режимом фиксированных кусков 512 КБ (если `sidx` нет). Добавлены 2 юнит-теста.
  - В `crates/media/src/mse.rs` реализованы `MseMediaEnginePlayer` (`IMFMediaEngineClassFactoryEx::CreateMediaSourceExtension`, COM-мост `IMFMediaEngineExtension` через `MFCreateAsyncResult`/`MFInvokeCallback`, два `IMFSourceBuffer` для видео и аудио с `IMFSourceBufferNotify`, `SetDuration`, `SetEndOfStream`, `Append`, `Remove`, `Abort`, `GetBuffered`) и `probe_codec_matrix_headless()` для проверки 12 MIME-строк (`avc1`, `vp9`, `av01`, `mp4a`, `opus`) через `IMFMediaSourceExtension::IsTypeSupported` и `IMFMediaEngine::CanPlayType`. Весь `unsafe` изолирован в `crates/media` с `// SAFETY:`. Добавлены 2 юнит-теста.
  - В `crates/app/src/player_dash.rs`, `l10n.rs`, `main.rs` реализованы режимы `--play-dash-json <файл>` и `--probe-codecs`: выбор лучшего `avc1 ≤ 720p` DASH + стерео `mp4a.40.2` из JSON `yt-dlp`, фоновая загрузка `Range`-сегментов на 2-поточном `tokio` + `reqwest`/`rustls` (ring) + `webpki-roots` с HTTP-заголовками из JSON (UI-поток не блокируется), потолок буфера вперёд ≤ 60 с, автоудаление старых диапазонов (`Remove`, триггер > 25 с назад → оставляем 15 с), перемотка (`←`/`→`, `--seek-after-ms`), пауза (`Space`), локализованный HUD (RU/EN/UK), очистка URL от query-параметров в логах.
  - Отчёт с матрицей кодеков, таблицей замеров и выводами записан в `docs/phase0/0.5.md`.
- **Обоснование зависимостей (правило 5):**
  - `serde_json 1` (`MIT OR Apache-2.0`, ~150 КБ `.crate`, чистый Rust, уже был в `Cargo.lock` из 0.3, собирается на `i686-win7-windows-msvc`): подключён в `crates/app` для разбора JSON `yt-dlp -J` (форматы, кодеки, `http_headers`). Новых C-зависимостей и новых DLL не добавляет.
  - Прирост release `yutate.exe` относительно 0.4: **+168 448 байт (+165 КБ)**, итоговый размер **2 840 064 байт (~2.71 МиБ)** (бюджет ≤ 15 МБ).
- **Новые системные DLL (для `xtask/allowed-dlls.txt`, файл не менялся):**
  - Сверх 0.4 новых DLL **нет** — всё та же единственная новая системная DLL **`mfplat.dll`** (6 функций: `MFStartup`, `MFShutdown`, `MFCreateAttributes`, `MFCreateAsyncResult`, `MFInvokeCallback` — все Windows Vista+; `MFCreateDXGIDeviceManager` — Windows 8+).
- **Оценка памяти новых структур (правило 4):**
  - Таблица сегментов `sidx` (на 10-минутное видео): ~117 + 60 = 177 структур `DashSegment` × 40 Б ≈ **7 КБ** (на 10-часовое видео < 400 КБ).
  - Явные лимиты кэшей/буферов: init+sidx ≤ 2 МиБ, не более 1 активного HTTP-запроса и 1 буфера сегмента на дорожку (лимит сегмента 8 МиБ), буфер MSE вперёд ≤ 60 с + автоочистка позади (> 25 с).
  - Фактическая ОЗУ при 720p DASH: **85–93 МиБ пик WS** в ВМ 8.1 x86; **108.6 МиБ WS (пик 112.3 МиБ, стабильна за 5 минут)** на Windows 11 (`9_3`).
- **Проверки и главные цифры (подробно — `docs/phase0/0.5.md`):**
  - `cargo fmt --all -- --check`: **PASS**; `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**; `cargo test --workspace`: **PASS** (22 теста: 7 `app`, 7 `media`, 1 `platform`, 7 `xtask`); `cargo xtask build` и `build --release`: **PASS**; `deps-check` останавливается только на `mfplat.dll`.
  - **Матрица кодеков (`--probe-codecs`):**
    - Стенд A (ВМ Windows 8.1 x86): `avc1` (Baseline / 720p30 / 720p60 / 1080p) = **true**, `mp4a` (`40.2` / `40.5`) = **true**; `vp9`, `av01`, `opus` = **false**.
    - Стенд C (Windows 11): `avc1` = **true**, `mp4a` = **true**, `opus (webm)` = **true**; `vp9` / `av01` / `opus (mp4)` = **false** (без Store-расширений и `MF_MSE_VP9_SUPPORT_ON`).
  - **Стенд C (Windows 11, `--max-feature-level=9_3`, 5-минутный прогон `YE7VzlLtp-4` `v=136` 1280×720@24 + `a=140`):**
    - 305 с непрерывной работы (`0→150 с`, seek `240→394.5 с`), **60.0 МБ** по `rustls` (84 видео + 41 аудио сегментов).
    - `FirstFrame=1086 мс`, `3711/0` кадров после перемотки (~7280 всего, **0.00%** пропущено, `corrupted=0`), **24.0 fps**, дрейф **0.00 с**, макс. буфер вперёд **59.9 с / 60.0 с**, очисток `Remove` **22 / 27**, CPU ср. **0.2%**, ОЗУ **108.6 МиБ WS** (пик **112.3 МиБ**, Commit **95.9 МиБ**).
  - **Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, эталонный снимок не менялся):**
    - `--probe-codecs`: **PASS** (`status=probe_codecs_ok`).
    - `--max-feature-level=9_3` и `--warp --max-feature-level=9_3` (42 с с перемоткой на `120 с`): 720p DASH (`1280×720`) играет, перемотка (`Seeked`) и очистка буфера (`evicts=1/1`) работают, на скриншотах чёткие HD-кадры до и после перемотки, пик ОЗУ **86.5–93.2 МиБ WS** (Commit **71–74 МиБ**). Программный декод в ВМ без 3D ожидаемо пропускает ~49–53% кадров.
- **Отложено:**
  - 5-минутный прогон 720p H.264 + AAC и снятие матрицы кодеков на стенде B (Dell E6530 с Windows 8.1 32-bit «как Atom» не готов).
- **Предложения к плану / оркестратору:**
  - Добавить `mfplat.dll` в `xtask/allowed-dlls.txt`.
  - Подтвердить D-004 как **GO** по итогам 0.4–0.5 (после контрольного прогона на E6530): MSE на Windows 8.1 x86 работает стабильно и укладывается в память с почти 3-кратным запасом.
  - На заметку для Фазы 5 (VP9 на Windows 10/11): для включения VP9 в MSE на 10/11 потребуется передавать `MF_MSE_VP9_SUPPORT = MF_MSE_VP9_SUPPORT_ON` в `CreateMediaSourceExtension` (под проверкой версии / игнорированием ошибки на 8.1).
Ревью (оркестратор, 2026-12-16, ночная проверка без владельца): **принято**, слито в main 2026-12-16.
- D-004 подтверждён: MSE + DASH 720p H.264/AAC на Windows 8.1 x86 работает; 5 минут на стенде C — 0% пропусков, дрейф 0, буфер ≤ 60 с, Remove работает; в ВМ пик 93 МиБ (бюджет 250).
- Матрица кодеков: на 8.1 только avc1 + AAC — совпадает с D-008. На 10/11 VP9 в MSE требует `MF_MSE_VP9_SUPPORT_ON` — учесть в Фазе 5.
- Сегменты качаются через rustls с заголовками из yt-dlp — правильно (не зависим от SChannel 8.1).
- Отложено: 5-минутный прогон и матрица на стенде B.

### 0.6. InnerTube: RustyPipe или своё
Статус: done
Зачем: решение D-006.
Контекст: PLAN.md §3 п.6, §4.3, §4.4, §9; DECISIONS D-006, D-009, D-012.
Сделать:
- Подключить RustyPipe, собрать под `i686-win7-windows-msvc` (включая C-зависимости).
- Проверить: поиск, страница видео, канал, плейлист, комментарии, формат URL аватарок (можно ли получить JPEG), RSS-фиды каналов.
- С cookies тестового аккаунта: главная (рекомендации), лента подписок, история, «Смотреть позже», лайк.
- Экспериментально: вход как ТВ-клиент (OAuth через `youtube.com/activate`).
- Записать: лицензию RustyPipe, дату последнего релиза, состояние CI, прирост размера .exe.
- Если чего-то не хватает — оценить объём своей минимальной реализации (запросы `search`, `browse`, `next`).
Приёмка: таблица «функция → работает / нет / как» и рекомендация по D-006 в отчёте.
Handoff:
- **Что сделано:**
  - Проведён полный аудит и экспериментальная проверка `rustypipe 0.11.4` (`features = ["rustls-tls-webpki-roots", "rss", "userdata"]`): лицензия (`GPL-3.0` на crates.io, `GPL-3.0-only` в `main`), дата последнего релиза (`2025-04-23`), живость upstream (`codeberg.org/ThetaDev/rustypipe`, последний кодовый коммит `2025-06-18`, CI падает) и форка `TeamPiped/rustypipe` (последний кодовый коммит `2026-05-31`, релизов нет, CI падает).
  - Проверена сборка `rustypipe 0.11.4` под `i686-win7-windows-msvc` (`+crt-static`): из коробки **не собирается**, т.к. `rquickjs-sys 0.9.0` (C-библиотека QuickJS 1,53 МБ, неиспользуемая нами из-за D-005) не содержит 32-битных Windows-биндингов (`src/bindings/i686-win7-windows-msvc.rs` отсутствует, `bindgen` требует `libclang.dll`). С временным локальным патчем биндингов в `scratch/` замерен точный прирост `yutate.exe` (+3,59 МиБ release, +13,91 МиБ debug, +85 крейтов, 0 новых DLL).
  - Проведён живой прогон `rustypipe 0.11.4`: `channel_playlists()` возвращает 0, `playlist()` падает на 3/3 плейлистах (`itemSectionRenderer empty`, т.к. YouTube перевёл их на `lockupViewModel`), `channel_videos()` путает число видео с подписчиками (`Veritasium`: 560 вместо 21,5M), `trending()` сломан, а при HTTP 302 на `visitor_data` крейт паникует в `.unwrap()` (`visitor_data.rs:113`). Кроме того, в RustyPipe нет главной (`FEwhat_to_watch`) и нет действий записи (лайк и др.).
  - После фиксации замеров `rustypipe` и временный патч удалены; в `crates/yt-core` реализован минимальный исследовательский модуль `--probe-innertube` (`search`, `browse`, `next` с поддержкой `lockupViewModel`, Atom RSS-парсер, проверка JPEG-формата аватарок и миниатюр по magic bytes) на `serde` + `serde_json` + `reqwest/gzip` (без `unsafe`, без C-зависимостей, без новых DLL).
  - Подробные таблицы, замеры, оценка объёма своей реализации (~1 500–1 900 LOC) и рекомендация по D-006 (**отказаться от RustyPipe в пользу своего минимального клиента InnerTube + RSS**) записаны в `docs/phase0/0.6.md`.
- **Обоснование зависимостей (AGENTS.md, правило 5):**
  - `serde 1.0.230` (`MIT OR Apache-2.0`, архив `.crate` ~83 КБ) и `serde_json 1.0.157` (`MIT OR Apache-2.0`, архив `.crate` ~155 КБ): разбор и сериализация JSON-запросов/ответов InnerTube; чистый Rust, без C-зависимостей, собираются из коробки на `i686-win7-windows-msvc` (`+crt-static`).
  - Фича `gzip` у уже подключённого `reqwest 0.12.28` (`flate2` / `miniz_oxide` / `async-compression`, `MIT OR Apache-2.0`): сжатие JSON-ответов InnerTube (500 КБ–1,4 МБ несжатого JSON).
  - Суммарный прирост release `yutate.exe` от минимального клиента InnerTube + RSS: **+244 224 Б (+238,5 КБ)** (итог **2 809 344 Б ≈ 2,68 МиБ** против 6,04 МиБ у RustyPipe).
  - `rustypipe 0.11.4` (`GPL-3.0-only`) проверен и **не включён** в итоговый `Cargo.toml`.
- **Новые системные DLL (правило 11):**
  - Новых DLL **нет** (ровно 12 системных DLL из белого списка `xtask/allowed-dlls.txt`, `deps-check` зелёный). `xtask/allowed-dlls.txt` не менялся.
- **Оценка памяти новых структур (правило 4):**
  - Ответы InnerTube и изображения ограничены явными лимитами (`MAX_RESPONSE_BYTES = 8 МиБ`, `MAX_IMAGE_BYTES = 4 МиБ`), HTTP-пул ограничен (`pool_max_idle_per_host = 4`, `pool_idle_timeout = 30 s`).
  - В ВМ `test-myt` (Windows 8.1 x86): Working Set вырос с 3,18 МиБ до **6,96 МиБ** после 17 запросов (пик **20,26 МиБ** во время разбора 1,4 МБ JSON-плейлиста), Commit **3,54 МиБ**.
- **Проверки и цифры:**
  - `cargo xtask check`: **PASS** (`fmt`, `clippy -D warnings`, 13 юнит-тестов, сборка `i686-win7-windows-msvc`, `deps-check`).
  - `cargo xtask build --release` + `cargo xtask deps-check --release`: **PASS** (2 809 344 Б ≈ 2,68 МиБ, 12/12 DLL OK).
  - Стенд C (хост Windows 10/11, release `i686-win7`): `yutate.exe --probe-innertube` — **17/17 PASS**, память после прогона **13,25 МиБ WS** (пик 26,56 МиБ) / 4,37 МиБ Commit.
  - Стенд A (ВМ `test-myt`, Windows Embedded 8.1 Industry x86, release, с блокировкой `test-myt.lock`, снимок не менялся): `yutate.exe --probe-innertube` — **17/17 PASS**, память **6,96 МиБ WS** (пик 20,26 МиБ) / 3,54 МиБ Commit.
  - Формат картинок: аватарки (`yt3.ggpht.com` / `yt3.googleusercontent.com`) приходят с `-no-rj` и отдают чистый `JPEG` (`FF D8 FF`, 2 572 Б); видео-миниатюры из InnerTube с `?sqp=` отдают `WEBP` несмотря на `.jpg`, а прямые `i.ytimg.com/vi/<id>/{mqdefault,hqdefault}.jpg` — чистый `JPEG` (`FF D8 FF`).
  - RSS-фиды каналов (`feeds/videos.xml`): 3/3 канала вернули по 15 свежих видео за 52–828 мс.
- **Что не сделано (отложено):**
  - Функции с cookies тестового аккаунта (главная/рекомендации `FEwhat_to_watch`, лента подписок `FEsubscriptions`, история `FEhistory`, «Смотреть позже» `VLWL`, лайк) — **отложено** (нет cookies тестового аккаунта).
  - Экспериментальный ТВ-вход (`youtube.com/activate`) — **отложено** (нет тестового аккаунта).
  - Примечание по инструментам: для гипотетической сборки `rquickjs-sys` через фичу `bindgen` на машине не хватает `libclang.dll` (LLVM), но при отказе от RustyPipe он не нужен.
- **Предложения к плану / решениям (для оркестратора):**
  - Обновить `D-006` в `docs/DECISIONS.md`: зафиксировать отказ от RustyPipe и собственную минимальную реализацию InnerTube + Atom RSS в `yt-core` (с единым парсером `lockupViewModel` + fallback на `videoRenderer`).
  - В `PLAN.md` §4.4 закрепить: для видео-миниатюр на Windows 8.1 **не использовать** сырые URL с `?sqp=` из InnerTube (они отдают WebP даже с `.jpg`), а формировать прямые `https://i.ytimg.com/vi/<id>/mqdefault.jpg` (или `hqdefault.jpg`), для аватарок — гарантировать суффикс `-rj` (подменять `-rw` → `-rj`).
  - В `PLAN.md` §9 / `D-012`: отказ от RustyPipe снимает принудительную привязку лицензии Yutate к `GPL-3.0-only`.
Ревью (оркестратор, 2026-12-16, ночная проверка без владельца): **принято**, слито в main 2026-12-16.
- Рекомендация обоснована фактами (не собирается под i686-win7 без патча, ломается на `lockupViewModel`, плейлисты/каналы неверны, нет главной и записи, проект стоит с 2025, GPL-3.0, +3,6 МиБ). Принимаю: D-006 → своя минимальная реализация InnerTube + RSS за `YtBackend` (~1,5–1,9 тыс. строк, +~240 КБ, без C-зависимостей). При слиянии обновить D-006; вопрос лицензии снимается — выбор за владельцем (предложение: MIT OR Apache-2.0).
- Важная находка: миниатюры из InnerTube с `?sqp=` — это WebP под расширением `.jpg`. Правило для Фазы 2: строить URL миниатюр самим (`/vi/<id>/mqdefault.jpg`, `hqdefault.jpg`), аватарки нормализовать `-rw` → `-rj`.
- RSS-фиды живы (подписки без квоты — подтверждено).
- Отложено: главная/подписки/история/«Смотреть позже» с cookies, ТВ-вход.

### 0.7. Google OAuth (device flow) + Data API
Статус: review (сделано оркестратором 16.12; ждёт живой проверки входа на ноутбуке / в ВМ)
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
Handoff: (оркестратор, 2026-12-16)
- `yt_core::auth`: device flow (`start_device_flow` → `DeviceCode{user_code, verification_url, qr_url()}` → `poll_token` с `Pending`/`SlowDown`), `refresh_tokens`, `AuthSession` (автообновление за 2 мин до истечения, один refresh за раз, 401 → повтор с новым токеном, `invalid_grant` → `NeedsRelogin` и очистка), `sign_out` с отзывом токена. `Debug` у секретов скрывает значения.
- `yt_core::dataapi`: `subscriptions` (50 на страницу), `my_playlists`, `rating`, `rate`; ошибки квоты → `QuotaExceeded`. Область доступа — `youtube` (для лайка `readonly` мало).
- `platform::dpapi`: `CryptProtectData`/`CryptUnprotectData` через динамическую загрузку `crypt32.dll` (в импортах exe новой DLL нет, deps-check PASS), с собственной «солью». Тест туда-обратно проходит на Windows CI.
- `app::account`: клиент из `oauth.json` рядом с exe → `%LOCALAPPDATA%\Yutate\oauth.json` → `oauth.local.json` выше по папкам (разработка); токены в `%LOCALAPPDATA%\Yutate\account.bin` под DPAPI. Клиент в релиз и в git не кладём — владелец сам положит `oauth.json` в папку на планшете.
- CLI: `yutate --login` (код и ссылка в консоли), `yutate --account-test [id]` (подписки, плейлисты, оценка), `yutate --logout`.
- Квота: типичный день одного пользователя ≈ 302 единицы (5×4 страницы подписок, 30 проверок лайка, 2 списка плейлистов, 4 лайка по 50, 1 подписка за 50) → проект на 10 000/сутки выдерживает ~30 активных пользователей; лента подписок по видео — через RSS каналов (без квоты).
- Живая проверка владельцем (16.12, ноутбук, тестовый аккаунт): `--login` ok за 104 с, scope `youtube`, токены в `account.bin`; `--account-test`: подписки ok (0, 268 мс), оценка ok; плейлисты дали 404 `channelNotFound` — у аккаунта нет канала YouTube, теперь это пустой список, а не ошибка.
- Не сделано: экран входа с QR-кодом (UI, нужен генератор QR — предложение: крейт `qrcodegen`, без зависимостей), живая проверка `--login`/`--account-test`, проект в статусе Testing → refresh-токен живёт 7 дней.
Ревью:

### 0.8. UI-набросок: хаб и прокрутка
Статус: done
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
