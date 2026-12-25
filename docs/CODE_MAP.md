# Карта кода

Краткий ориентир по репозиторию. Подробная архитектура — в [design/001-architecture.md](design/001-architecture.md).

## Стек

- Rust 1.100.1 (stable), edition 2021; `sorter-app` требует Rust 1.95+ из-за Slint 1.19.1, `sorter-core` — MSRV 1.77.
- Slint 1.19.1 (`backend-default`, `renderer-femtovg` + `renderer-software`, `accessibility`, `compat-1-2`), `serde_json`.
- Упаковка (T-017): Rust `build.rs` + `rc.exe` Windows SDK для иконки/VERSIONINFO, Inno Setup 6.7.4 (инструмент сборки, не входит в дистрибутив), Python stdlib для `THIRD_PARTY_NOTICES.md`; Win7 legacy — отдельный staging с Rust 1.77.2 + Slint 1.9.2.
- Лицензия: GPL-3.0-only.

## Структура

```text
Cargo.toml / Cargo.lock
crates/
  sorter-core/              # ядро без GUI
    src/
      error.rs              # CoreError
      fsutil.rs             # atomic_write, SHA-256, copy/move verified (same-volume hash before rename, T-028)
      paths.rs              # DataPaths, portable, normalize_path, path_key
      config.rs             # AppConfig v2, FolderSettings (groups/globs, миграция v1), load/save/validate, восстановление отсутствующего config.json из .bak (T-028)
      classify.rs           # FileType, 479 расширений, overrides
      date_source.rs        # modified/created/accessed/EXIF
      path_guard.rs         # запрет системных путей, Program Files всегда запрещён, is_program_files, missing_path_entries, path_protected_children
      temp_pair.rs          # связывание временных файлов
      scan.rs               # сканер: фильтры группы+шаблоны (OR, exclude приоритетнее), include-промах → Other, cancel/progress (T-028)
      plan.rs               # SortPlan, конфликты, ask-resolve, path_protected + resolve_path_warning, build_plan_with_progress (T-028)
      journal.rs            # OperationRecord, recovery (включая возврат backup по BackupRecord, T-028)
      execute.rs            # выполнение плана, write-ahead BackupRecord, прогресс (T-028)
      undo.rs               # безопасный откат, undo_block_reason, program_files_operations, rename по политике Rename (T-028)
      backups.rs            # очистка старых backup по keep_backups_days (T-028)
      batch.rs              # пакетная сортировка по сохранённым папкам: build_batch_plan(_with_progress), BatchSortPlan, execute_batch_plan (T-026/T-028)
      overview.rs           # обзор датированной структуры: scan_overview, load_day, type_counts, newest_day*
      autosort.rs           # headless-автосортировка: daily@HH:MM, выбор папок по триггеру, ask→skip, PATH-защита, logs/autosort.log (T-016)
      logging.rs            # уровни error/warn/info/debug, logs/sorter.log, ротация 1 МиБ, без содержимого/запросов (T-027)
      search/
        mod.rs              # публичные модули поиска (duplicates, extract, index, ocr, query)
        extract.rs          # кодировки (UTF-8/UTF-16/CP1251), TXT/код/CSV, PDF, DOCX/XLSX/PPTX, лимиты
        index.rs            # SearchIndex: SQLite FTS5 в <data>/indexes, инкрементальная индексация, OCR-ветка, отмена, remap_relocated
        ocr.rs              # Tesseract: детект <exe_dir>/ocr → PATH → Program Files, языки, запуск с лимитом 10 мин и отменой, очистка текста (T-014/T-030)
        duplicates.rs       # Дубликаты: рекурсивный проход (skip data dir/hidden/symlink), группы size>0 + SHA-256, прогресс/отмена, CSV/TXT (T-015)
        query.rs            # SearchQuery/SearchResults: имя/содержимое/оба, И/ИЛИ, regex, регистр, фильтры, FTS/on-the-fly/OCR
  sorter-core/examples/
    search_bench.rs         # синтетический бенчмарк поиска на 10 000 файлов (target/test-tmp, самоочистка)
    sort_bench.rs           # бенчмарк планирования 10 000 файлов (9 050 прямых детей, build_plan, самоочистка) (T-018)
  sorter-core/tests/
    safety_integration.rs   # sort→undo, ask/rename, overwrite backup, modified_after_move, path guard (T-018), пакетный цикл (T-026), undo-rename + same-volume SHA-256 (T-028)
  sorter-app/               # Slint-приложение
    ui/app.slint            # окно, AppPalette (светлая/тёмная), 5 вкладок, пакетный режим «Сортировка», горячие клавиши (единый FocusScope key-pressed fallback), диалог подтверждения
    build.rs                # компиляция Slint UI + PE-ресурсы (иконка/VERSIONINFO через rc.exe)
    src/main.rs             # точка входа: --portable, headless --autosort/--headless, запуск Slint; release-GUI без консоли
    src/controller.rs       # AppState, потоки, Timer, команды UI (сортировка, пакетный режим T-026, прогресс/отмена анализа T-028, обзор, поиск/индексация, дубликаты, фильтры, PATH-предупреждение, выбор папки, синхронизация автозапуска, очистка backup, логирование), тема/геометрия окна, горячие клавиши (F5, Ctrl+Z), диалоги подтверждения (undo/remove/overwrite)
    src/ui_snapshots.rs     # cfg(test): headless UI-снимки Slint (9 сцен, эталоны docs/assets/snapshots) (T-018/T-026)
    src/safety_view.rs      # предупреждение о папке вне USERPROFILE/HOME (+ тесты)
    src/autostart.rs        # OS-интеграция автозапуска: HKCU Run + schtasks (Windows), systemd user (Linux), манифест autostart.json (T-016)
    src/headless.rs         # CLI --autosort/--trigger/--schedule/--portable и запуск headless-прохода без окна
    src/folder_picker.rs    # нативный выбор папки: SHBrowseForFolderW + CoTaskMemFree из ole32 (Windows, Win7-совместимо) / zenity,kdialog (Linux)
    src/overview_view.rs    # форматирование даты изменения, подписи/ширины чипов, метки дерева, детектор двойного клика (+ тесты)
    src/ocr_view.rs         # статусы OCR (Tesseract/языки/причины недоступности), готовность OCR (+ тесты)
    src/search_view.rs      # разбор фильтров поиска, подсветка совпадений сегментами, статусы индекса и итоги обновления, типы (+ тесты)
    src/duplicates_view.rs  # сообщения/сводка и строки дубликатов, выбор строки, экспорт CSV/TXT без перезаписи (+ тесты)
    src/shell.rs            # открытие пути и показ в папке: explorer.exe (Windows) / xdg-open (Linux)
    src/i18n.rs             # RU/EN словари, тест паритета
    src/journal_view.rs     # форматирование журнала: статусы, счётчики, причины, итог отката, предупреждения Program Files/PATH (+ тесты)
    src/settings_form.rs    # разбор/канонизация шаблонов (`.txt` → `*.txt`, дедупликация), чисел, проверка языка имён (+ тесты)
    i18n/ru.json, en.json
docs/                       # требования, дизайн, статус, roadmap, разработка, UNVERIFIED.md
docs/assets/                # скриншоты для README
docs/assets/snapshots/      # эталоны UI-снимков T-018/T-026 (9 сцен 1200×760)
assets/icon.png, icon.ico   # иконка окна/PE/установщика/Linux (scripts/gen_icon.py)
THIRD_PARTY_NOTICES.md      # сгенерированные уведомления и тексты лицензий (в дистрибутивах)
packaging/windows/          # installer.iss (Inno Setup, опциональный компонент ocr), README.txt/README-win7.txt
packaging/linux/            # sorter.desktop, README.txt, copyright.in
packaging/win7/             # Cargo.lock и README для legacy-сборки Rust 1.77.2 + Slint 1.9.2
packaging/ocr/              # source.sha256 (29 файлов Tesseract 5.4.0), NOTICE.txt, README.txt, licenses/ (26 файлов)
scripts/msvc-link.cmd       # локальный MSVC-wrapper (см. DEVELOPMENT.md)
scripts/gen_icon.py         # генерация assets/icon.{png,ico} (Pillow)
scripts/gen_third_party_notices.py # THIRD_PARTY_NOTICES.md из Cargo.lock (stdlib Python)
scripts/package-ocr.ps1     # OCR-пакет: проверка source.sha256, strip --strip-debug, manifest.json, zip + SHA256SUMS-ocr.txt
scripts/package-windows.ps1 # Windows portable zip + Inno Setup установщик (+ ocr/ при наличии dist/ocr) + SHA256SUMS.txt
scripts/build-win7.ps1      # Win7 legacy staging/build/package (Rust 1.77.2 + Slint 1.9.2; + ocr/ при наличии)
scripts/package-linux.sh    # Linux tar.gz + .deb (Depends libxcursor1 и др., Recommends tesseract-ocr*; проверено в T-031 на Debian 12)
scripts/check.ps1, check.sh # локальный CI-подобный прогон fmt/clippy/test (+ -Bench/--bench) (T-018)
```

## Поток данных

```text
CLI: sorter --autosort [--trigger logon | --schedule daily@HH:MM] [--portable]
  → headless.rs → sorter-core/autosort.rs (config → PathGuard → build_plan → execute_plan → journal + logs/autosort.log)

UI (Slint callbacks)
  → controller.rs (UI-поток, Rc<RefCell<AppState>>)
    → std::thread + mpsc (Job: анализ / выполнение / откат)
      → sorter-core (scan → plan → execute → journal / undo)
        → файловая система, config.json, journal/, backups/
      ← события: PlanDone / BatchPlanDone / AnalyzeProgress / BatchAnalyzeProgress / Progress / BatchProgress /
                 ExecuteDone / BatchExecuteDone / UndoDone / OverviewDone /
                 SearchStatsDone / SearchIndexProgress / SearchIndexDone / SearchProgress / SearchDone /
                 DuplicatesProgress / DuplicatesDone
  ← Slint Timer 50 мс (активная задача, скан обзора, статистика/индексация/поиск или отложенное сохранение настроек)
  → обновление свойств и моделей Slint
```

- Обзор (T-010): вкладка «Обзор» запускает фоновый `scan_overview` (`overview_loading` + `overview_request_key`, независимо от блокирующего `job`); результат с чужим ключом папки игнорируется. Дерево строится по датированным подпапкам `YYYY/MM/DD`; выбор дня загружает `load_day` (файлы типов и папки из `Папки`/`Folders`, RU/EN имена папок типов, рекурсивный размер папок). Действия «Открыть»/двойной клик (`overview_last_click`, 500 мс), «Показать в папке», «Открыть в проводнике» идут через `shell.rs` (`explorer.exe`/`xdg-open`), «Копировать путь» — через `arboard::Clipboard`. После выполнения сортировки или отката состояние обзора сбрасывается и пересканируется при следующем входе; «Обновить» сохраняет выбранный день.
- Поиск (T-012): вкладка «Поиск» держит собственные фоновые состояния (`search_stats_loading` + `search_stats_request_key`, `search_indexing` + `search_index_key` + `Arc<AtomicBool>`, `search_running` + `search_request_id` + `search_request_key` + `Arc<AtomicBool>`) и не занимает `job` сортировки/отката. При входе на вкладку/смене папки `spawn_search_stats` открывает `SearchIndex` и читает статистику; «Обновить индекс» запускает `spawn_search_index` с `IndexOptions` из настроек папки (`index_content`, лимиты) и прогрессом по файлам; «Найти»/Enter — `spawn_search_from_form` (валидация дат/размера/типа, `SearchQuery` с `limit = 500`, пустой индекс → `IndexEmpty`), on-the-fly поиск шлёт прогресс. Устаревшие события игнорируются по ключу папки/`request_id`; смена папки, выполнение сортировки и откат вызывают `reset_search_state` (отменяет флаги, очищает результаты/статистику, сохраняет текст запроса/фильтры). «Показать ещё» сначала увеличивает лимит отображения (300 строк), затем дозапрашивает +500 совпадений; после завершения индексации выполненный поиск перезапускается автоматически. Действия строк — `shell.rs`/`arboard`, двойной клик — `search_last_click` (500 мс). Подсветка — сегментная (`search_view::highlight_segments`, первые два объединённых диапазона) без `StyledText` ради совместимости со Slint 1.9.x. Выпадающие списки папки/типа взаимоисключающие и закрываются при действиях; «Показать ещё» сохраняет выбранную строку; при удалении папки из списка `delete_index` удаляет её индекс; ввод запроса/фильтров очищает устаревшую ошибку поиска.

- Анализ (T-028): `scan_parent_with_progress`/`build_plan_with_progress` и `build_batch_plan_with_progress` принимают `AtomicBool` отмены и callback (`ScanProgress`/`BatchPlanProgress` с `done/total/current`); проверяют отмену при чтении каталога, классификации, временных файлах, планировании и между папками пакета, возвращают `CoreError::Cancelled` без плана и без изменения ФС; старые `scan_parent`/`build_plan`/`build_batch_plan` — обёртки. В контроллере `analyze_single`/`analyze_batch` передают `Arc<AtomicBool>` в воркер, `WorkerEvent::{AnalyzeProgress, BatchAnalyzeProgress}` обновляют прогресс, `PlanDone/BatchPlanDone(Err(Cancelled))` показывают `sort_analyze_cancelled`/`sort_batch_analyze_cancelled` и пишут `info` в лог.
- Пакетный режим (T-026): `batch::build_batch_plan(folders, config, guard)` строит независимые `SortPlan` для выбранных сохранённых папок (дубликаты путей игнорируются; `BatchFolderError::{Blocked,Missing,Failed}` остаются в записи и не блокируют остальные); `BatchSortPlan::{summary, pending_conflicts, first_pending_conflict, resolve_conflict(..., apply_to_all), path_warning_items, resolve_path_warning, execution_item_total}` агрегируют общий предпросмотр. `execute_batch_plan` до первого перемещения проверяет отсутствие pending-конфликтов/PATH-предупреждений, повторно вызывает `PathGuard` и проверяет каталоги, затем выполняет готовые планы через `execute_plan` по очереди (отдельный `OperationRecord` с `parent` своей папки, общий прогресс); ошибки/пустые папки пропускаются, отмена останавливает оставшиеся. Контроллер: `batch_mode`/`batch_selected`/`batch_plan`, `analyze_batch`/`execute_batch`, события `BatchPlanDone`/`BatchAnalyzeProgress`/`BatchProgress`/`BatchExecuteDone`, общие обработчики конфликтов/PATH/overwrite с флагом `batch`, `ConfirmAction::{ResolveOverwrite, ExecuteOverwrite}` с `batch`; панель чекбоксов, колонка «Папка» (таблица 860 px в пакетном режиме), общий прогресс/итог. В пакетном режиме политика конфликтов меняется только в «Настройках» папки. Дизайн — [design/019-batch-sorting.md](design/019-batch-sorting.md).
- Выполнение: `execute_plan` пишет журнал до каждого перемещения (`moving` → действие → `moved`), same-volume SHA-256 считается до `rename`; при `overwrite` `BackupRecord` (путь/размер/хэш) записывается в журнал до перемещения вытесненной цели, затем обновляется; при ошибке запись очищается/цель возвращается; поддерживает отмену. `Journal::reconcile_operation` восстанавливает backup на цель для `Moving`-элемента без цели и очищает устаревшую запись, если backup не создавался.
- Откат: `undo_operation` идёт в обратном порядке и проверяет `target_missing`, `source_exists`, `type_changed`, `modified_after_move` (размер, mtime и SHA-256 для всех файлов); при занятом источнике и политике `Rename` восстанавливает в `source (n).ext` (фактический путь в `source` undo-операции), иначе `source_exists`; `undo_block_reason` заранее отвечает, можно ли откатывать операцию. `program_files_operations` находит старые операции в Program Files, которые ещё можно откатить (откат разрешён для восстановления файлов).
- Резервные копии и конфиг (T-028): `backups::cleanup_old_backups(paths, keep_days)` вызывается при старте после `recover_running`, удаляет только direct children `<data>/backups/` старше срока, пропускает симлинки и каталоги `Running`-операций, возвращает `BackupCleanupReport`; в лог пишет только числа. `load_config` при отсутствии `config.json` читает валидный `.bak`, возвращает `RecoveredFromBackup` и перезаписывает `config.json`.
- Фильтры: `scan::filter_decision` — исключение (`exclude_groups`/`exclude_globs`) важнее включения; включение — OR выбранных групп типов (`include_groups`) и ручных шаблонов (`include_globs`, `.txt` = `*.txt`); не прошедшие получают `FileType::Other` → `<дата>/Прочее`; временные файлы следуют за постоянным; вложенные папки группами не фильтруются и в «Прочее» не переносятся. `config::normalize_glob_list`/`normalize_group_list` удаляют повторы, `AppConfig::normalize` мигрирует v1→v2.
- Поиск (T-011, ядро; ревью 2026-12-22): `search::index::SearchIndex::open(data_paths, root)` открывает/создаёт `<data>/indexes/<hash>.sqlite` (FTS5, WAL; повреждённый заголовок/схема пересоздаются; метаданные пишутся только при изменении, поэтому stats/search не пишут в БД); `reindex(IndexOptions, cancel, progress)` обходит папку рекурсивно (без симлинков/скрытых/системных и без каталога данных Sorter), переизвлекает только новые/изменённые файлы (и при смене `max_text_kb`), пишет батчами по 100, после полного скана без ошибок обхода удаляет исчезнувшие; ошибки обхода и отмена сохраняют прежние опции/`last_indexed_at` и не удаляют записи; `search(query, cancel, progress)` — имя в Rust (с пересчётом смещений при Unicode-свёртке), обычный текст через FTS5 (`content : (...)` / `{content ocr_text} : (...)`, сниппет с маркерами совпавших токенов), regex/регистр по содержимому — on-the-fly с `extract_text`, только при `include_content=true`; составные расширения (`tar.gz`) и невалидные списки расширений обрабатываются в SQL, `rel_path` не выходит за root. `search::extract` — кодировки BOM/UTF-8/UTF-16/CP1251/chardetng, проверка фактического размера/симлинков, TXT/код/CSV/PDF/DOCX (обязателен `word/document.xml`)/XLSX/PPTX с лимитами и естественным порядком частей; `search::query` — `SearchQuery`, `SearchHit`, `MatchRange`, фильтры и лимит. `delete_index` вызывается при удалении папки из списка; UI вкладки «Поиск» (T-012) описан выше; индекс обновляется вручную, `remap_relocated` в UI пока не подключён.
- Качество и UI-настройки (T-018): `app.slint` — глобальный `AppPalette` (`dark` + токены, `system-dark` из `Palette.color-scheme`), `preferred/min-width/height` 1200×760 / 960×600, корневой `FocusScope` с единым `key-pressed` fallback (латиница/кириллица/цифры/ASCII control-символы; `KeyBinding`/`@keys` удалены в T-026 ради Slint 1.9.2) для `Ctrl+1…5`, `Ctrl+F`, `F5`, `Ctrl+Z`, `Ctrl+O`, `Esc`; `changed active-tab` возвращает фокус; `SearchField` имеет `focus-requested` + `Timer` 1 мс. `controller.rs`: `apply_theme`/`theme_from_index`/`resolve_dark`, `theme_selected` (сохраняет `ui.theme`), восстановление/сохранение `ui.window` (clamp 960…10000 × 600…10000, максимизация), `shortcut_refresh` (анализ/обзор/индекс/дубликаты/журнал), `shortcut_undo` (последняя подходящая операция → `journal_undo_requested` с подтверждением), `browse-folder` для `Ctrl+O`, подсказка по клавишам в «Общих». `ui_snapshots.rs` рендерит 9 сцен (включая `sort_batch_light`) через `i-slint-backend-testing` + software renderer, сверяет с `docs/assets/snapshots/` на Windows (≤0,5% пикселей) и проверяет размер/непустоту/контраст на других ОС. `tests/safety_integration.rs` — 7 интеграционных тестов ядра (включая пакетный цикл и rename/hash T-028). `examples/sort_bench.rs` измеряет `build_plan` на 10 000 файлах (execute/undo не входят из-за write-ahead журнала). Подробности и результаты — [design/018-quality.md](design/018-quality.md), непроверенное — [UNVERIFIED.md](UNVERIFIED.md).
- Подтверждения, права и логирование (T-027): `ConfirmAction::{SelectPolicy, ResolveOverwrite { apply_all, batch }, ExecuteOverwrite { batch }}` + `AppState.overwrite_confirmed`; `select_policy` показывает модальное подтверждение для `overwrite`; `resolve_conflict` — для `ask`-конфликта «Перезаписать» (путь цели / количество при «Применить ко всем»); `execute` — отдельное подтверждение для политики `overwrite` и элементов `Resolution::Overwrite`; отмена не меняет политику/план/файлы, вытесненные файлы идут в `backups/`. `safety_view::{user_home_dir,is_outside_profile}` — предупреждение о возможных правах администратора для разрешённой папки вне `USERPROFILE`/`HOME` в «Сортировке» и «Настройках» (права не повышаются). `logging::{LogLevel,log,format_line}` + `LOG_MAX_BYTES=1_048_576`: `<data>/logs/sorter.log`, порог из `advanced.log_level`, ротация → `sorter.log.1`, однострочные записи, ошибки игнорируются; `log_event` в контроллере пишет запуск/конфиг/анализ/план/политику/конфликты/выполнение/откат/индексацию/поиск без текста запроса/дубликаты/автозапуск/смену уровня — без содержимого файлов, OCR-текста и regex. UI «Общие» — выбор уровня и подсказка. Дизайн — [design/016-safety-confirm-logging.md](design/016-safety-confirm-logging.md).
- Автозапуск/расписание (T-016): `autosort::parse_daily_schedule` (строго `daily@HH:MM`), `AutosortSelector::{All, Logon, Schedule}`, `run_autosort(config, paths, selector, cancel)` — для каждой включённой подходящей папки проверяет `PathGuard`, заменяет `ask→skip`, при необходимости вызывает `resolve_path_warning(true)`, строит и выполняет план через `execute_plan` (обычный журнал/откат); ошибки папок не останавливают остальные; `append_autosort_log` пишет `logs/autosort.log` (ротация 1 МиБ, без имён файлов/содержимого). `main.rs` при `--autosort`/`--headless` вызывает `headless::run_cli` без создания окна (коды 0/1/2); `headless::parse_selector` разбирает `--trigger logon` / `--schedule daily@HH:MM`. `autostart.rs`: `desired_autostart` агрегирует включённые папки (logon + уникальные расписания); `sync_autostart` создаёт/обновляет/удаляет записи ОС и ведёт `<data>/autostart.json`; Windows — `reg add/delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SorterAutosort` и `schtasks /Create|/Delete /TN SorterAutosort-HHMM /SC DAILY /ST HH:MM`; Linux — systemd user units `sorter-autosort.service`, `SorterAutosort-HHMM.service/.timer` + `systemctl --user`. Контроллер: `state.portable`, `state.autostart_error`, `SettingsErrors.autosort_schedule`; секция «Автозапуск и расписание» в «Настройках»; синхронизация при включении/смене триггера/расписания, сбросе и удалении папки. Дизайн — [design/015-autostart.md](design/015-autostart.md).
- Дубликаты (T-015): `search::duplicates::find_duplicates(root, skip, cancel, progress)` рекурсивно обходит папку (без скрытых/системных/симлинков и каталога данных Sorter), группирует файлы по размеру > 0, хэширует SHA-256 (`fsutil::sha256_file`, чанки 1 МиБ) только размерные группы ≥ 2; пустые файлы считаются в `empty_files`, ошибки чтения — в `errors`, отмена возвращает `DuplicateReport { cancelled: true, .. }`; `to_csv` (RFC 4180) и `to_txt` формируют отчёт. `duplicates_view.rs` строит строки (заголовки групп + файлы), сообщения/сводку, отображение строки → путь, пишет уникальный `sorter-duplicates-ГГГГММДД-ЧЧММСС[-N].csv|txt` с BOM через `create_new`. Контроллер: режим `search_duplicates_mode`, состояния `dup_running/request_id/request_key/cancel/progress/report/has_run/display_limit/selected/last_click/error/result`, события `DuplicatesProgress`/`DuplicatesDone`; «Отмена» выставляет также `dup_cancel`; смена папки/сортировка/откат сбрасывают состояние. UI «Поиска»: переключатель `Поиск | Дубликаты`, «Найти дубликаты»/«Повторить поиск», прогресс, таблица `Группа / файл · Путь / SHA-256 · Размер` с пагинацией 300, выбор строки, «Открыть»/двойной клик/«Показать в папке»/«Копировать путь», «Экспорт CSV»/«Экспорт TXT», пустые состояния/ошибки/отмена. Дизайн — [design/014-duplicates.md](design/014-duplicates.md).
- OCR (T-014, T-030): `search::ocr::OcrTool::detect()` ищет Tesseract сначала в `<exe_dir>/ocr/tesseract.exe` (Unix: `<exe_dir>/ocr/tesseract`), затем в PATH/стандартных каталогах Windows (`candidate_programs_from` — порядок и дедупликация покрыты 2 тестами); `--version`, `--list-langs`, таймаут 5 с. `scripts/package-ocr.ps1` собирает `dist/ocr` + `Sorter-OCR-5.4.0-windows-x64.zip` из закреплённой установки Tesseract 5.4.0.20240606 (`source.sha256`: 27 PE + 2 traineddata), со strip debug-секций, лицензиями и `manifest.json`; `package-windows.ps1`/`build-win7.ps1` включают `ocr/` в portable zip и опциональный компонент установщика. `IndexOptions { ocr_enabled, ocr_languages }` хранятся в `meta`. `reindex` при `include_content && ocr_enabled` распознаёт только `Photo` (`tesseract <file> stdout -l <langs> --psm 3`, без shell, на Windows `CREATE_NO_WINDOW`), пишет текст в `files_fts.ocr_text`, состояния `ocr_ok`/`ocr_empty`/`ocr_error`; дедлайн 10 минут с первого фото (`OCR_PASS_LIMIT_SECS`), отмена/таймаут убивают процесс, сохраняют батчи и не обновляют текущий файл (`IndexReport { cancelled, ocr_timed_out }`). `query.rs` ищет `ocr_text` при `include_ocr=true` (FTS5 `{content ocr_text}` и on-the-fly для фото). `Controller` детектит Tesseract при старте, `ocr_view.rs` форматирует статусы; «Настройки» управляют `ocr_enabled`/`include_ocr_in_content`, «Поиск» — чекбоксом `include_ocr` (доступен, когда OCR включён для папки и разрешён в её настройках); смена OCR-настроек сбрасывает результаты поиска. Дизайн — [design/013-ocr.md](design/013-ocr.md).
- Program Files и PATH: `PathGuard::check` безусловно блокирует Program Files / Program Files (x86) / ProgramW6432; `missing_path_entries` (при старте) ищет любые отсутствующие каталоги `PATH`; `PATH` и реестр не изменяются, при старте и в «Журнале» показывается предупреждение (о старых операциях в Program Files и отсутствующих каталогах `PATH`) с предложением откатить старые операции.
- Защита PATH в плане: `build_plan` вызывает `path_protected_children(parent, current_path_entries())`; прямые дети `parent\X` (или прямые файлы при `PATH == parent`) получают `PlanItem::path_protected`. `SortPlan::resolve_path_warning(true)` помечает их `Skip`/`PathProtected`, `false` — принимает риск; до решения `has_pending_path_warning()` блокирует `execute_plan` и кнопку «Выполнить». UI: панель предупреждения с кнопками «Игнорировать эти папки» / «Сортировать всё равно».
- Выбор папки: кнопка «Обзор…» → `folder_picker::pick_folder` (Windows: `SHBrowseForFolderW` через `windows-sys`; Linux: `zenity`/`kdialog`); выбранный путь записывается в `new-folder-path`, добавление — кнопкой «Добавить».
- Настройки: изменения сразу применяются к `config.json` в памяти; текстовые поля (шаблоны, лимиты) сохраняются с задержкой 400 мс после последнего ввода, при закрытии окна/смене папки/вкладки изменения сбрасываются на диск принудительно. Невалидный ввод показывает ошибку и откатывает поле к последнему сохранённому значению.
- При старте `Journal::recover_running()` сверяет незавершённые операции с файловой системой.

## Ключевые инварианты

- Сортировка только перемещает файлы; перезапись сохраняет старый файл в `backups/<op_id>/`. Исключение — очистка устаревших резервных копий (`advanced.keep_backups_days`) при запуске: только внутри `backups/`, без симлинков и `Running`-операций; после неё откат старой операции сообщает `backup_missing` (T-028).
- Перед реальными операциями — план и подтверждение; откат, удаление папки из списка и перезапись (выбор политики `overwrite`, `ask`-конфликт «Перезаписать», запуск плана с `overwrite`) — через модальный диалог подтверждения; отмена не меняет план/файлы.
- Логи (`logs/sorter.log`, `logs/autosort.log`) локальны, с ротацией 1 МиБ; содержимое файлов, OCR-текст, поисковые запросы и regex не записываются; ошибки логирования не влияют на операции.
- Системные каталоги блокируются в ядре; Program Files и Program Files (x86) запрещены всегда, без переопределения из UI или конфига. Старые операции в Program Files можно только откатить (вернуть файлы).
- `PATH` и реестр приложение не изменяет; отсутствующие каталоги `PATH` (в любом месте) — только предупреждение. Исключение — явно включённый автозапуск (T-016): создаётся только собственная запись текущего пользователя (`HKCU\...\Run\SorterAutosort`, задача `SorterAutosort-HHMM`; Linux systemd user units) и удаляется при выключении/сбросе/удалении папки; по умолчанию автозапуск выключен.
- Базовая настройка папки включает все группы фильтров (`include_groups` = 16 типов); фильтры-группы и ручные шаблоны объединяются, повторы не дублируются.
- План с неразрешённым PATH-предупреждением не выполняется; «Игнорировать» оставляет защищённые папки/файлы на месте, «Сортировать всё равно» — осознанное подтверждение пользователя. В пакетном режиме это правило общее для всего пакета; guard повторяется при анализе и перед выполнением; каждая папка получает отдельную операцию журнала и независимый откат, ошибки одной папки не отменяют остальные.
- Временные файлы следуют за постоянным; сироты пропускаются.
- Папки с именем ровно из 4 цифр (`YYYY`) считаются контейнерами дат и не перемещаются.
- «Обзор» — только чтение: не изменяет, не перемещает и не удаляет файлы; сканирует только датированные подпапки родительской папки, симлинки пропускает.
- Индекс поиска только читает пользовательские файлы, хранится в каталоге данных приложения (`indexes/`), не индексирует сам каталог данных Sorter, не пишет текст файлов/запросы в логи и удаляется при удалении папки из списка. OCR использует только локальный Tesseract (если установлен), без сети; распознанный текст хранится в `files_fts.ocr_text`. Поиск дубликатов только читает файлы (пропуская каталог данных Sorter), ничего не удаляет и не перемещает; экспорт создаёт новый файл отчёта в выбранной пользователем папке и не перезаписывает существующие.
- Автозапуск (T-016) по умолчанию выключен; headless-проход использует те же `PathGuard`, план и журнал, `ask→skip`, PATH-защищённые элементы остаются на месте, `logs/autosort.log` не содержит имён файлов/содержимого. OS-интеграция не требует администратора и не трогает чужие задачи.
- Упаковка (T-017): portable-пакет содержит маркер `sorter.portable` (данные в `<exe_dir>/sorter-data/`), установленная версия — нет (данные в `%APPDATA%\Sorter\data` / `~/.local/share/sorter/`). Установщик не меняет `PATH`/переменные среды/автозапуск, не удаляет пользовательские данные при деинсталляции; деинсталлятор удаляет только установленные файлы и ярлыки. Версия и иконка едины для окна, PE, установщика, Linux; `THIRD_PARTY_NOTICES.md` и `LICENSE` входят в каждый дистрибутив. Сборки не подписаны Authenticode. Релизные exe собираются со статическим CRT (`+crt-static`); legacy-Win7 exe не импортирует `combase.dll`/`VCRUNTIME140.dll`/UCRT.
- Тесты файловых операций — только во временных каталогах.

## Сборка и тесты

```bash
cargo run -p sorter-app
powershell -ExecutionPolicy Bypass -File scripts\check.ps1   # или bash scripts/check.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p sorter-core --example sort_bench
cargo run --release -p sorter-core --example search_bench
# обновление UI-эталонов (Windows): UPDATE_UI_SNAPSHOTS=1 cargo test -p sorter-app ui_snapshots_render_and_match_baselines
```

Подробности окружения и MSVC — в [DEVELOPMENT.md](DEVELOPMENT.md).
