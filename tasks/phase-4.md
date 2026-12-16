# Фаза 4 — полировка и устойчивость

### 4.1. Самообновление клиента: интерфейс
Статус: ready (ядро — оркестратор 16.12)
Поток: Б (после 5.1 или параллельно в youteight-b). Ветка `t/4.1-self-update` от main.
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
