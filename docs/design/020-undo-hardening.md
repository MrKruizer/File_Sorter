# 020. Укрепление отката, журнала и анализа (T-028)

- Статус: accepted
- Дата: 2026-12-25
- Задача: T-028 (долги ревью 2026-12-22 по T-008/T-013)

## Контекст и проблема

Ревью 2026-12-22 зафиксировало пробелы в безопасности отката, журнале и анализе:

- `fsutil::move_single` для перемещения в пределах тома возвращал `sha256: None`, поэтому откат проверял только размер/mtime; подмена содержимого файла без изменения размера и mtime не обнаруживалась.
- При занятом источнике откат всегда пропускал элемент (`source_exists`), хотя требование 3.5 допускает отказ/переименование по политике.
- `BackupRecord` записывался в журнал только после перемещения вытесненного файла в `backups/<op_id>/`; при сбое между перемещением и записью журнал терял путь к резервной копии.
- `load_config` при отсутствии `config.json` возвращал значения по умолчанию и не пробовал `config.json.bak`.
- Анализ плана (`build_plan`/`scan_parent`) и пакетный анализ не проверяли флаг отмены и не сообщали прогресс; кнопка «Отменить» во время анализа ничего не останавливала.
- `advanced.keep_backups_days` валидировался, но старые каталоги `backups/` никогда не очищались.

## Требования и инварианты

- Файлы пользователя не удаляются при сортировке/отказе; откат никогда не перезаписывает существующий источник.
- Журнал пишется до действия (write-ahead): состояние `moving`, запись о резервной копии — до перемещения вытесненного файла.
- Откат проверяет целостность: цель существует, тип/размер/mtime совпадают; если сохранён SHA-256 — хэш пересчитывается и сравнивается.
- Отмена анализа не изменяет файлы и план; прогресс показывает текущий файл/папку.
- Очистка резервных копий ограничена каталогом `<data>/backups/`, не следует по симлинкам и не трогает записи выполняющихся операций.
- Совместимость: Windows 7–11 x64 и Linux x64, Rust 1.77 для `sorter-core`, Slint 1.9.2 для legacy-сборки; новых зависимостей нет.

## Варианты и оценка

| Вариант | Плюсы | Минусы | Ресурсы | Решение |
| --- | --- | --- | --- | --- |
| SHA-256 same-volume: считать после `rename` | Не читает файл до перемещения | Отмена/ошибка чтения после успешного `rename` оставляет журнал в несогласованном состоянии; файл уже перемещён | Чтение файла | отклонён |
| SHA-256 same-volume: считать до `rename` | Отмена/ошибка чтения не меняет ФС; хэш попадает в журнал и проверяется при откате | Дополнительное чтение файла при сортировке (для overwrite — также при подготовке backup) | O(размер файла), чанки 1 МиБ с проверкой отмены | **выбран** |
| Откат при занятом источнике: всегда `Skip(source_exists)` | Просто, ничего не перезаписывает | Не выполняет требование «отказ/переименование по политике» | — | отклонён |
| Откат: переименование по политике операции | При `rename` возвращает файл в `source (1).ext`, не трогая занятый источник; при `skip`/`ask`/`overwrite` — явный `source_exists` | Нужно фиксировать фактический путь в undo-операции | Малое | **выбран** |
| BackupRecord: запись после перемещения | Проще | Сбой между перемещением и записью теряет путь backup | — | отклонён |
| BackupRecord: подготовить путь/размер/хэш → записать в журнал → переместить → обновить запись | Write-ahead; при ошибке запись очищается/откатывается; восстановление может вернуть backup | Двойное чтение файла при overwrite (хэш для записи + проверка перемещения) | O(размер вытесненного файла) | **выбран** |
| Анализ: отдельные функции с `cancel`/`progress`, старые — обёртки | Обратная совместимость тестов/autosort/bench; UI получает отмену и прогресс | Небольшое дублирование сигнатур | Малое | **выбран** |
| `keep_backups_days`: удалять всё старше срока | Настройка реально работает; откат старых операций может вернуть `backup_missing` (уже документировано) | Удаляет старые резервные копии безвозвратно | Малое | **выбран** |

## Выбранное решение

### SHA-256 при перемещении в пределах тома

- `fsutil::move_single` для файла в пределах тома вычисляет `sha256_file(source, cancel)` до `fs::rename(source, target)`. При отмене/ошибке чтения источник остаётся на месте и возвращается ошибка. После `rename` возвращается `MoveOutcome { size, sha256: Some(hash) }`.
- Для каталогов хэш не определяется (`sha256: None`), откат проверяет тип/существование.
- `execute_plan` записывает `sha256` в `JournalItem`/`AttachmentRecord`; `undo` пересчитывает SHA-256 при `Some` и возвращает `modified_after_move` при несовпадении. Это работает и для same-volume, и для cross-volume, и для backup.

### Откат при занятом источнике

- Политика берётся из `OperationRecord.policy` (политика исходной сортировки).
- `ConflictPolicy::Rename`: после проверки целостности цели выбирается свободное имя рядом с исходным источником (`source (1).ext`, для папок `source (1)`, для вложений — то же правило). Занятый источник не трогается.
- `ConflictPolicy::Skip | Ask | Overwrite`: элемент пропускается с причиной `source_exists` (откат никогда не перезаписывает источник).
- Фактический путь восстановления записывается в `undo_op.items[idx].source` (и в `attachments[].source`), чтобы журнал undo-операции показывал, куда реально вернулся файл; исходная операция хранит исторический `source`.
- Вспомогательная функция `plan::available_renamed_path(original, is_dir)` переиспользует правило `name (n)` из планировщика.

### Write-ahead BackupRecord

- `execute::backup_target` разделён на два шага:
  1. `write_backup_record`: вычисляет уникальный путь `backups/<op_id>/<n>-<name>`, размер и SHA-256 вытесненного файла (для каталога — 0/`None`), записывает `BackupRecord` в операцию и сохраняет журнал (fsync через `atomic_write`).
  2. `move_backup_target`: перемещает цель в backup (`move_single`), обновляет запись фактическими размером/хэшем и снова сохраняет журнал. При ошибке, если backup ещё не создан, запись очищается; если перемещение частично удалось (backup существует, цель отсутствует), выполняется попытка вернуть backup на место.
- `reconcile_operation` при восстановлении `Moving`-элемента с `BackupRecord`: если backup существует, источник ещё на месте, а цель отсутствует — возвращает backup на цель и сбрасывает запись (состояние `Planned`); если записи нет, а backup отсутствует и источник+цель на месте — очищает устаревшую запись. Остальные случаи сохраняют прежнюю диагностику `uncertain`/`lost`.
- При успешном overwrite `BackupRecord.sha256` заполнен (same-volume теперь тоже), `undo` возвращает backup на цель.

### Восстановление конфигурации из `.bak` при отсутствии `config.json`

- `load_config`: при `ReadError::NotFound` читает и валидирует `config.json.bak`. Если он валиден — возвращает конфигурацию и `ConfigNotice::RecoveredFromBackup { backup }`; если файла нет или он повреждён — значения по умолчанию без уведомления (первый запуск).
- Повреждённый `config.json` обрабатывается как раньше: `recover()` пытается `.bak`, сохраняет повреждённый файл как `config.corrupt-<ts>.json`.

### Отмена и прогресс анализа

- `scan::scan_parent_with_progress(parent, settings, guard, cancel, progress) -> Result<ScanResult, CoreError>`:
  - проверяет `cancel` до/во время чтения каталога, в проходах классификации/привязки временных файлов и в планировании;
  - сообщает `ScanProgress { done, total, current }` по мере обработки записей; при отмене возвращает `CoreError::Cancelled` без изменения ФС.
  - `scan_parent(...)` — обёртка с фиктивным `cancel = false` и пустым callback.
- `plan::build_plan_with_progress(parent, settings, guard, cancel, progress) -> Result<SortPlan, CoreError>` и `build_batch_plan_with_progress(folders, config, guard, cancel, progress) -> Result<BatchSortPlan, CoreError>`; старые `build_plan`/`build_batch_plan` — обёртки.
- Прогресс пакета: `BatchPlanProgress { folder_index, folders_total, folder, done, total, current }`; отмена проверяется между папками и внутри сканирования; при отмене возвращается `CoreError::Cancelled` (частичный пакет не создаётся).
- UI: `WorkerEvent::{AnalyzeProgress, BatchAnalyzeProgress}`; `analyze_single`/`analyze_batch` передают `Arc<AtomicBool>` в воркер; `apply_events` обновляет `progress_*`; `PlanDone(Err(Cancelled))`/`BatchPlanDone(Err(Cancelled))` показывают нейтральное сообщение об отмене (`sort_analyze_cancelled`/`sort_batch_analyze_cancelled`), логируют `info`, не показывают ошибку. Кнопка «Отменить» уже активна во время `JobKind::Analyze` (`can_cancel = busy`).

### Очистка старых резервных копий (`keep_backups_days`)

- Новый модуль `sorter-core::backups`:
  - `BackupCleanupReport { removed_entries, removed_files, bytes_freed, errors }`;
  - `cleanup_old_backups(paths, keep_days) -> Result<BackupCleanupReport, CoreError>`.
- Алгоритм: перебирает только непосредственные элементы `<data>/backups/`; пропускает симлинки; не трогает каталоги, чьё имя совпадает с `id` операции журнала в статусе `Running`; удаляет элемент, если его `modified` старше `keep_days * 24h` (будущее время считается свежим). Каталоги удаляются `remove_dir_all` (без перехода по симлинкам), файлы — `remove_file`. Ошибки отдельных элементов считаются в `errors` и не прерывают очистку.
- Вызывается при старте после `Journal::recover_running()`; результат пишется в лог только числами (`backups cleanup: removed=... files=... bytes=... errors=...`), без имён файлов. Удалённые по сроку backup-файлы приводят к `backup_missing` при попытке откатить старую операцию (отражено в документации).

## План реализации и задачи

- `crates/sorter-core/src/fsutil.rs` — SHA-256 same-volume, тесты.
- `crates/sorter-core/src/execute.rs` — write-ahead backup, тесты.
- `crates/sorter-core/src/journal.rs` — восстановление backup в `reconcile_operation`, тесты.
- `crates/sorter-core/src/config.rs` — `.bak` при `NotFound`, тесты.
- `crates/sorter-core/src/undo.rs` + `plan.rs` — переименование при конфликте источника, тесты same-volume hash и rename.
- `crates/sorter-core/src/scan.rs`, `plan.rs`, `batch.rs` — `*_with_progress`/cancel, тесты.
- `crates/sorter-core/src/backups.rs`, `lib.rs` — очистка backups, тесты.
- `crates/sorter-app/src/controller.rs`, `i18n/ru.json`, `i18n/en.json` — прогресс/отмена анализа, вызов очистки на старте, сообщения отмены.
- Документация: этот файл, ADR-40, `002-config-storage.md`, `003-safety-journal-undo.md`, `004-search-index.md` (не требуется), `006-ui.md`, `018-quality.md`, `019-batch-sorting.md`, README/STATUS/ROADMAP/DEVELOPMENT/CODE_MAP/UNVERIFIED, локальные заметки.

## Тестирование и критерии приёмки

- `move_single` same-volume возвращает SHA-256; журнал хранит хэш; изменение содержимого с тем же размером и mtime приводит к `modified_after_move` при откате.
- BackupRecord присутствует в журнале до перемещения вытесненного файла; после успешного overwrite backup содержит файл и хэш; откат возвращает backup.
- `load_config` без `config.json` восстанавливает валидный `.bak` с уведомлением; без/с испорченным `.bak` — значения по умолчанию.
- Undo при политике `Rename` и занятом источнике восстанавливает файл в `source (1).ext`; при `Skip`/`Ask` — `source_exists`; источник не перезаписывается.
- `scan_parent_with_progress`/`build_plan_with_progress`/`build_batch_plan_with_progress`: прогресс вызывается, отмена возвращает `CoreError::Cancelled` и не меняет файлы; пакетная отмена между папками.
- `cleanup_old_backups`: старый каталог/файл удалён, свежий оставлен, симлинк и каталог выполняющейся операции не тронуты, файл вне `backups/` не тронут; ошибки не роняют очистку.
- Все тесты — только во временных каталогах (`tempfile`/`target/test-tmp`); `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` зелёные; legacy staging `cargo +1.77.2 check -p sorter-app --locked` проходит.

## Открытые вопросы

- UI-настройка `keep_backups_days` не добавлялась (поле остаётся в `advanced` конфига); при необходимости — отдельная задача.
- Отмена анализа в UI проверяется автоматизацией на Windows 10; Linux/Win7 остаются в `docs/UNVERIFIED.md`.
