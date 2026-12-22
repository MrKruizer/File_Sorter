# Разработка Sorter

Технические детали проекта: сборка, тесты, структура, окружение и расширения разработки. Пользовательское описание — в [README](../README.md).

## Текущий статус

- **Ядро (T-005…T-008):** конфиг/хранилище, классификатор (17 типов, 479 расширений), даты (modified/created/accessed/EXIF), path guard, временные пары, сканер, планировщик и все политики конфликтов, безопасный исполнитель, журнал write-ahead, откат.
- **UI (T-004, T-009):** окно Slint, вкладка «Сортировка» работает end-to-end (добавление папки, анализ, конфликты `ask`, выполнение, прогресс/отмена, результат, RU/EN). Остальные вкладки — заглушки.
- **Следующие задачи:** T-013 («Настройки»/«Журнал»), T-010 («Обзор»), T-011/T-012 (индекс/поиск), T-014 (OCR), T-015 (дубликаты), T-016 (автозапуск), T-017 (упаковка/Win7/Linux), T-018 (тесты/бенчмарки).
- Актуальное состояние: [PROJECT_STATE.md](PROJECT_STATE.md), доска задач: [TASKS.md](TASKS.md), дизайн: [design/000-index.md](design/000-index.md).

## Требования к окружению

- **Rust:** stable; проверено на **1.100.1** (`x86_64-pc-windows-msvc`). `sorter-app` требует Rust **1.95+** из-за Slint 1.19.1; `sorter-core` — edition 2021, `rust-version = 1.77` (для будущей Win7 legacy-сборки).
- **Windows:** MSVC C++ Build Tools (x64) и Windows SDK. Проверено с Windows SDK `10.0.22000.0`.
- **Linux:** X11/Wayland и OpenGL для Slint/winit; сборка и тесты на Linux пока не проверялись.
- **Node.js ≥ 24 и npm** — только для необязательного dev-MCP `memory` (`.opencode/mcp/memory`).
- **Tesseract 5.x** с языками `rus` и `eng` — опционально для будущего OCR (T-014).

## Сборка и запуск

```powershell
cargo build -p sorter-app
cargo run -p sorter-app
```

Проверки перед коммитом:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Сейчас в `sorter-core` **81 тест** (config, paths, fsutil, classify, date_source, path_guard, temp_pair, scan, plan, journal, execute, undo) + тесты i18n в `sorter-app`.

### MSVC на машине разработки

На исходной машине VS 2022 Community установлен неполностью (только `onecore`-библиотеки, нет `msvcrt.lib` x64), поэтому используется VS 2019 BuildTools `14.29.30133` + Windows SDK `10.0.22000.0` через `scripts/msvc-link.cmd`.

Локальный `.cargo/config.toml` **не коммитится** (машино-зависимый). Пример:

```toml
[target.x86_64-pc-windows-msvc]
linker = "C:/path/to/sorter/scripts/msvc-link.cmd"
```

На машине с полным VS Build Tools (workload «Разработка классических приложений на C++») `.cargo/config.toml` не нужен — rustc сам находит линкер. Пути внутри `scripts/msvc-link.cmd` при необходимости поправьте под свою установку.

## Структура репозитория

```text
Cargo.toml / Cargo.lock        # workspace: sorter-core + sorter-app
crates/
  sorter-core/                 # ядро без GUI
    src/
      error.rs                 # CoreError
      fsutil.rs                # atomic_write, SHA-256, copy/move verified
      paths.rs                 # DataPaths, portable, normalize_path, path_key
      config.rs                # AppConfig, FolderSettings, load/save/validate
      classify.rs              # FileType, 479 расширений, overrides
      date_source.rs           # modified/created/accessed/EXIF
      path_guard.rs            # запрет системных путей
      temp_pair.rs             # связывание временных файлов
      scan.rs                  # сканер прямых детей папки
      plan.rs                  # SortPlan, конфликты, ask-resolve
      journal.rs               # OperationRecord, recovery
      execute.rs               # выполнение плана, backup, прогресс
      undo.rs                  # безопасный откат
  sorter-app/                  # Slint-приложение
    ui/app.slint               # окно, вкладки; «Сортировка» реализована
    src/main.rs                # точка входа
    src/controller.rs          # AppState, потоки, Timer, команды UI
    src/i18n.rs                # RU/EN словари, тест паритета
    i18n/ru.json, en.json
docs/                          # требования, дизайн, состояние, задачи, память
docs/assets/                   # скриншоты для README
scripts/msvc-link.cmd          # локальный MSVC-wrapper (см. выше)
.opencode/                     # необязательные расширения для AI-ассистента
```

## Архитектура вкратце

- `sorter-core` не зависит от Slint; все файловые операции, конфиг, журнал, откат и будущий поиск — там.
- `sorter-app` — Slint 1.19.1 (`backend-default`, `renderer-femtovg` + `renderer-software`, `accessibility`, `compat-1-2`), `serde_json`; UI не блокируется: анализ и выполнение идут в `std::thread`, события передаются через `mpsc`, `Timer` 50 мс работает только при активной задаче.
- План: `ГГГГ/ММ/ДД/<тип>` для файлов и `ГГГГ/ММ/ДД/Папки` для папок; временные файлы следуют за постоянным; папки `YYYY` пропускаются как `DateFolder`.
- Журнал пишется до каждого перемещения (`moving` → действие → `moved`); `Journal::recover_running()` при старте сверяет `moving` с файловой системой. Откат проверяет `target_missing`, `source_exists`, `type_changed`, `modified_after_move` (размер, mtime, SHA-256).
- Данные приложения:
  - Windows: `%APPDATA%\Sorter\data` (`config.json`, `journal/`, `backups/`, `indexes/`, `logs/`);
  - Linux: `~/.local/share/sorter/`;
  - portable-режим (`sorter.portable` рядом с exe или `--portable`): `<exe_dir>/sorter-data/`.
- Подробности: [design/001-architecture.md](design/001-architecture.md), [002-config-storage.md](design/002-config-storage.md), [003-safety-journal-undo.md](design/003-safety-journal-undo.md), [004-search-index.md](design/004-search-index.md), [005-file-types.md](design/005-file-types.md), [006-ui.md](design/006-ui.md).

## Тестирование

- Только временные каталоги; никогда не используются реальные `Downloads`/`Documents`.
- Тесты `path_guard`/`scan`/`plan`/`execute`/`undo` создают временные каталоги в `target/test-tmp`, а не в `%TEMP%`: на Windows `%TEMP%` находится под `%LOCALAPPDATA%` и блокируется path guard.
- Тесты ядра — `cargo test -p sorter-core`; UI-тесты i18n — `cargo test -p sorter-app`.
- UI вкладки «Сортировка» проверялся автоматизацией (Win32-клики + скриншоты): добавление папки, анализ, конфликт `ask` → «Переименовать», выполнение, результат, переключение EN.
- Не покрыто/не проверено: реальный перенос между двумя томами, locked-файлы, длинные пути `\\?\`, Linux-прогон, реальная EXIF-дата фикстурой, hidden-атрибут Windows отдельным тестом; см. `PROJECT_STATE.md`.

## Расширения разработки (`.opencode/`, необязательно)

Для сборки приложения не нужны; это инструменты для AI-ассистента (OpenCode):

- `.opencode/skills/` — проектные навыки (`project-design`, `project-memory`, `project-map`, `project-tasks`, `project-testing`, `ui-design`) и 5 курируемых навыков Sumi (Apache-2.0; см. `.opencode/third_party/sumi/`).
- `.opencode/plugins/project-toolkit/` — локальный плагин без внешних зависимостей: инструменты `project.map`, `project.tasks`, `project.note`.
- `.opencode/mcp/memory/` — официальный `@modelcontextprotocol/server-memory@2.2.4`, локальная установка; лаунчер `run.mjs` задаёт `MEMORY_FILE_PATH=.opencode/memory/memory.jsonl` относительно проекта. Зависимости не коммитятся:
  ```powershell
  npm --prefix .opencode/mcp/memory install --ignore-scripts
  ```
- Аудит источников и версий: [extensions/EXTENSIONS_AUDIT.md](extensions/EXTENSIONS_AUDIT.md).
- `AGENTS.md` — правила для агентов; `docs/MEMORY.md` — человекочитаемая память проекта (локальный граф `.opencode/memory/memory.jsonl` в git не входит).

## Сборка релизов и совместимость

- **Windows 10/11 x64:** основная цель; проверено.
- **Windows 7:** stable Rust не поддерживает Win7 с 1.78; планируется отдельная legacy-сборка на Rust 1.77.2 + Slint 1.9.2 (MSRV 1.77) и тест на Win7/VM (T-017).
- **Linux x64:** цель проекта; сборка/тесты не проверялись.
- **Установщик/portable:** T-017; перед бинарным релизом подготовить полные third-party notices (см. [THIRD_PARTY.md](THIRD_PARTY.md)) и Appropriate Legal Notices для GPLv3 (например, окно «О программе»).

## Соглашения

- Код, идентификаторы и комментарии — по-английски; пользовательская документация и общение — по-русски.
- Только перемещение, без удаления пользовательских данных; тесты — только temp; безопасность важнее удобства.
- Перед изменениями ядра/безопасности — дизайн-документ и запись решения в `docs/MEMORY.md`; после структурных изменений — обновить `docs/PROJECT_MAP.md`.

## Лицензия

Проект — **GPL-3.0-only** ([LICENSE](../LICENSE)). Сторонние компоненты: [THIRD_PARTY.md](THIRD_PARTY.md).
