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
      path_guard.rs         # запрет системных путей
      temp_pair.rs          # связывание временных файлов
      scan.rs               # сканер прямых детей папки
      plan.rs               # SortPlan, конфликты, ask-resolve
      journal.rs            # OperationRecord, recovery
      execute.rs            # выполнение плана, backup, прогресс
      undo.rs               # безопасный откат
  sorter-app/               # Slint-приложение
    ui/app.slint            # окно, 5 вкладок; «Сортировка» реализована
    src/main.rs             # точка входа
    src/controller.rs       # AppState, потоки, Timer, команды UI
    src/i18n.rs             # RU/EN словари, тест паритета
    i18n/ru.json, en.json
docs/                       # требования, дизайн, статус, roadmap, разработка
docs/assets/                # скриншоты для README
scripts/msvc-link.cmd       # локальный MSVC-wrapper (см. DEVELOPMENT.md)
```

## Поток данных

```text
UI (Slint callbacks)
  → controller.rs (UI-поток, Rc<RefCell<AppState>>)
    → std::thread + mpsc (Job: анализ / выполнение)
      → sorter-core (scan → plan → execute → journal / undo)
        → файловая система, config.json, journal/, backups/
      ← события: PlanDone / Progress / ExecuteDone
  ← Slint Timer 50 мс (только при активной задаче)
  → обновление свойств и моделей Slint
```

- Анализ: `build_plan` → `SortPlan` (элементы, вложения, конфликты, сводка).
- Выполнение: `execute_plan` пишет журнал до каждого перемещения (`moving` → действие → `moved`), делает backup вытесненной цели при `overwrite`, поддерживает отмену.
- Откат: `undo_operation` идёт в обратном порядке и проверяет `target_missing`, `source_exists`, `type_changed`, `modified_after_move` (размер, mtime, SHA-256).
- При старте `Journal::recover_running()` сверяет незавершённые операции с файловой системой.

## Ключевые инварианты

- Только перемещение, без удаления пользовательских файлов; перезапись сохраняет старый файл в `backups/<op_id>/`.
- Перед реальными операциями — план и подтверждение.
- Системные каталоги блокируются в ядре; Program Files — только явное `allow_program_files`.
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
