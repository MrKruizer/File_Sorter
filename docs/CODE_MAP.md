# Карта кода

Краткий ориентир по репозиторию. Подробная архитектура — в [design/001-architecture.md](design/001-architecture.md).

## Стек

- Rust 1.100.1 (stable), edition 2021; `sorter-app` требует Rust 1.95+ из-за Slint 1.19.1, `sorter-core` — MSRV 1.77.
- Slint 1.19.1 (`backend-default`, `renderer-femtovg` + `renderer-software`, `accessibility`, `compat-1-2`), `serde_json`.
- Лицензия: GPL-3.0-only.

## Структура

```text
Cargo.toml / Cargo.lock
crates/
  sorter-core/              # ядро без GUI
    src/
      error.rs              # CoreError
      fsutil.rs             # atomic_write, SHA-256, copy/move verified
      paths.rs              # DataPaths, portable, normalize_path, path_key
      config.rs             # AppConfig, FolderSettings, load/save/validate
      classify.rs           # FileType, 479 расширений, overrides
      date_source.rs        # modified/created/accessed/EXIF
      path_guard.rs         # запрет системных путей, Program Files всегда запрещён, is_program_files, аудит PATH
      temp_pair.rs          # связывание временных файлов
      scan.rs               # сканер прямых детей папки; фильтры: include-промах → Other, exclude → пропуск
      plan.rs               # SortPlan, конфликты, ask-resolve
      journal.rs            # OperationRecord, recovery
      execute.rs            # выполнение плана, backup, прогресс
      undo.rs               # безопасный откат, undo_block_reason, program_files_operations
  sorter-app/               # Slint-приложение
    ui/app.slint            # окно, 5 вкладок: «Сортировка», «Настройки», «Журнал»; «Обзор»/«Поиск» — заглушки
    src/main.rs             # точка входа
    src/controller.rs       # AppState, потоки, Timer, команды UI, диалог подтверждения
    src/i18n.rs             # RU/EN словари, тест паритета
    src/journal_view.rs     # форматирование журнала: статусы, счётчики, причины, итог отката, предупреждения Program Files/PATH (+ тесты)
    src/settings_form.rs    # разбор шаблонов/чисел, проверка языка имён в датированных подпапках (+ тесты)
    i18n/ru.json, en.json
docs/                       # требования, дизайн, статус, roadmap, разработка
docs/assets/                # скриншоты для README
scripts/msvc-link.cmd       # локальный MSVC-wrapper (см. DEVELOPMENT.md)
```

## Поток данных

```text
UI (Slint callbacks)
  → controller.rs (UI-поток, Rc<RefCell<AppState>>)
    → std::thread + mpsc (Job: анализ / выполнение / откат)
      → sorter-core (scan → plan → execute → journal / undo)
        → файловая система, config.json, journal/, backups/
      ← события: PlanDone / Progress / ExecuteDone / UndoDone
  ← Slint Timer 50 мс (активная задача или отложенное сохранение настроек)
  → обновление свойств и моделей Slint
```

- Анализ: `build_plan` → `SortPlan` (элементы, вложения, конфликты, сводка).
- Выполнение: `execute_plan` пишет журнал до каждого перемещения (`moving` → действие → `moved`), делает backup вытесненной цели при `overwrite`, поддерживает отмену.
- Откат: `undo_operation` идёт в обратном порядке и проверяет `target_missing`, `source_exists`, `type_changed`, `modified_after_move` (размер, mtime, SHA-256); `undo_block_reason` заранее отвечает, можно ли откатывать операцию. `program_files_operations` находит старые операции в Program Files, которые ещё можно откатить (откат разрешён для восстановления файлов).
- Фильтры: `scan::filter_decision` — `exclude_globs` (оставить на месте) важнее `include_globs`; файл вне `include_globs` получает `FileType::Other` → `<дата>/Прочее`, временные файлы следуют за ним; вложенные папки в «Прочее» не переносятся.
- Program Files: `PathGuard::check` безусловно блокирует Program Files / Program Files (x86) / ProgramW6432; `missing_program_files_path_entries` (при старте) ищет отсутствующие каталоги Program Files в `PATH`; `PATH` и реестр не изменяются, при старте и в «Журнале» показывается предупреждение с предложением откатить старые операции.
- Настройки: изменения сразу применяются к `config.json` в памяти; текстовые поля (шаблоны, лимиты) сохраняются с задержкой 400 мс после последнего ввода, при закрытии окна/смене папки/вкладки изменения сбрасываются на диск принудительно. Невалидный ввод показывает ошибку и откатывает поле к последнему сохранённому значению.
- При старте `Journal::recover_running()` сверяет незавершённые операции с файловой системой.

## Ключевые инварианты

- Только перемещение, без удаления пользовательских файлов; перезапись сохраняет старый файл в `backups/<op_id>/`.
- Перед реальными операциями — план и подтверждение; откат и удаление папки из списка — через диалог подтверждения.
- Системные каталоги блокируются в ядре; Program Files и Program Files (x86) запрещены всегда, без переопределения из UI или конфига. Старые операции в Program Files можно только откатить (вернуть файлы).
- `PATH` и реестр приложение не изменяет; отсутствующие каталоги Program Files в `PATH` — только предупреждение.
- Временные файлы следуют за постоянным; сироты пропускаются.
- Папки с именем ровно из 4 цифр (`YYYY`) считаются контейнерами дат и не перемещаются.
- Тесты файловых операций — только во временных каталогах.

## Сборка и тесты

```bash
cargo run -p sorter-app
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Подробности окружения и MSVC — в [DEVELOPMENT.md](DEVELOPMENT.md).
