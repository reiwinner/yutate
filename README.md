# Yutate

Лёгкий нативный видеоклиент в стиле Windows 8.1 (Modern UI) для Windows 8.1 x86 и новее.

> **Важно:** Yutate — независимый неофициальный клиент с открытым исходным кодом. Проект не связан с Google или YouTube. Клиент использует неофициальный API, что может противоречить условиям использования сервиса.

## Состояние проекта

Фаза 0 (разведка) пройдена; идёт работа над первой версией (см. [STATUS.md](STATUS.md)).

- План и архитектура: [PLAN.md](PLAN.md)
- Текущий статус: [STATUS.md](STATUS.md)
- Журнал решений: [docs/DECISIONS.md](docs/DECISIONS.md)
- Правила разработки и команды сборки: [AGENTS.md](AGENTS.md)

## Сборка

Требуется Rust nightly (закреплён в `rust-toolchain.toml`), MSVC Build Tools (x86/x64) и Windows SDK.

```powershell
cargo xtask check
cargo xtask build --release
cargo xtask run -- --warp
```

## Лицензия

GPL-3.0-or-later — см. [LICENSE](LICENSE). Сторонние компоненты в сборке: yt-dlp (Unlicense), quickjs-ng (MIT).
