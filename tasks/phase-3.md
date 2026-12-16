# Фаза 3 — аккаунт (добор после подарка)

### 3.1. Вход через cookies: мастер с инструкциями и ленты аккаунта
Статус: ready (ядро — оркестратор 16.12)
Поток: Б. Ветка `t/3.1-cookies` от main.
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
