# Фаза 5 — дополнения сообщества

Ядро сделано оркестратором 16.12 (`yt-core::extras`, `yt-core::settings`, запросы в `crate::services`, CLI `--extras-test`). Осталось подключить к интерфейсу.

### 5.1. SponsorBlock, DeArrow, Return YouTube Dislike в интерфейсе
Статус: ready (после 1.C1 и релиза подарка)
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
