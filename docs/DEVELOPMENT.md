# Разработка Sorter

Технические детали проекта: сборка, тесты, структура, окружение и расширения разработки. Пользовательское описание — в [README](../README.md).

## Текущий статус

- **Ядро (T-005…T-008, T-020…T-024):** конфиг/хранилище (версия 2: группы фильтров + миграция v1), классификатор (17 типов, 479 расширений, 16 групп фильтров), даты (modified/created/accessed/EXIF), path guard (Program Files и Program Files (x86) запрещены всегда; аудит любых отсутствующих каталогов `PATH`; `path_protected_children` для плана), временные пары, сканер (ручные шаблоны + группы типов через OR с дедупликацией; файлы вне включения → «Прочее», исключения остаются на месте), планировщик и все политики конфликтов, защита путей из `PATH` в плане (`path_protected`, `resolve_path_warning`), безопасный исполнитель, журнал write-ahead, откат и поиск старых операций в Program Files.
- **UI (T-004, T-009, T-013, T-020…T-025):** окно Slint; «Сортировка» работает end-to-end (добавление папки вручную или кнопкой «Обзор…» через нативный диалог, анализ, предупреждение PATH с выбором «Игнорировать эти папки»/«Сортировать всё равно», конфликты `ask`, выполнение, прогресс/отмена, результат, RU/EN); «Настройки» — параметры папки с автосохранением и валидацией, фильтры (ручные шаблоны + сетка групп 4×4, кнопки «Все группы»/«Снять»), сброс/удаление папки, «Общие»; заблокированные системные папки показываются без обхода; «Журнал» — фильтр, детали, откат с подтверждением, прогрессом/отменой и причинами отказа, предупреждение о старых операциях в Program Files и отсутствующих каталогах `PATH`. «Обзор» и «Поиск» — заглушки.
- **Следующие задачи:** T-010 («Обзор»), T-011/T-012 (индекс/поиск), T-014 (OCR), T-015 (дубликаты), T-016 (автозапуск), T-017 (упаковка/Win7/Linux), T-018 (тесты/бенчмарки).
- Текущее состояние: [STATUS.md](STATUS.md), план развития: [ROADMAP.md](ROADMAP.md), дизайн: [design/000-index.md](design/000-index.md).

## Требования к окружению

- **Rust:** stable; проверено на **1.100.1** (`x86_64-pc-windows-msvc`). `sorter-app` требует Rust **1.95+** из-за Slint 1.19.1; `sorter-core` — edition 2021, `rust-version = 1.77` (для будущей Win7 legacy-сборки).
- **Windows:** MSVC C++ Build Tools (x64) и Windows SDK. Проверено с Windows SDK `10.0.22000.0`.
- **Linux:** X11/Wayland и OpenGL для Slint/winit; сборка и тесты на Linux пока не проверялись. Для диалога выбора папки используются `zenity` или `kdialog` (опционально; без них — ручной ввод).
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

Сейчас в `sorter-core` **100 тестов** (config, paths, fsutil, classify, date_source, path_guard, temp_pair, scan, plan, journal, execute, undo) и **15 тестов** в `sorter-app` (i18n, форматирование журнала, предупреждения Program Files/PATH, валидация/канонизация настроек).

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
      undo.rs                  # безопасный откат, undo_block_reason
  sorter-app/                  # Slint-приложение
    ui/app.slint               # окно, 5 вкладок: «Сортировка», «Настройки», «Журнал» + диалог подтверждения
    src/main.rs                # точка входа
    src/controller.rs          # AppState, потоки, Timer, команды UI, журнал, настройки, confirm, PATH-предупреждение
    src/folder_picker.rs       # нативный выбор папки: SHBrowseForFolderW (windows-sys) / zenity,kdialog
    src/i18n.rs                # RU/EN словари, тест паритета
    src/journal_view.rs        # статусы/счётчики/причины журнала, итог отката (+ тесты)
    src/settings_form.rs       # разбор шаблонов/чисел, проверка языка имён подпапок (+ тесты)
    i18n/ru.json, en.json
docs/                          # требования, дизайн, статус, roadmap, карта кода, разработка
docs/assets/                   # скриншоты для README
scripts/msvc-link.cmd          # локальный MSVC-wrapper (см. выше)
```

## Архитектура вкратце

- `sorter-core` не зависит от Slint; все файловые операции, конфиг, журнал, откат и будущий поиск — там.
- `sorter-app` — Slint 1.19.1 (`backend-default`, `renderer-femtovg` + `renderer-software`, `accessibility`, `compat-1-2`), `serde_json`; UI не блокируется: анализ, выполнение и откат идут в `std::thread`, события передаются через `mpsc`, `Timer` 50 мс работает только при активной задаче или отложенном сохранении настроек (debounce 400 мс; при закрытии окна/смене папки/вкладки настройки сбрасываются на диск сразу).
- Настройки: невалидный ввод (шаблоны, лимиты) показывает ошибку и откатывает поле к последнему сохранённому значению; откат и удаление папки из списка проходят через модальный диалог подтверждения. Program Files / Program Files (x86) запрещены всегда (поле `allow_program_files` удалено из конфига; старые значения игнорируются).
- Фильтры: `exclude_groups`/`exclude_globs` приоритетнее включения; включение — OR `include_groups` и `include_globs` (`.txt` нормализуется в `*.txt`, повторы удаляются); файл вне включения получает тип `other` → `<дата>/Прочее`; временные файлы следуют за постоянным; папки фильтруются только ручными шаблонами. `FolderSettings::default()` включает все 16 групп; конфиг v1 мигрирует в v2 в `AppConfig::normalize`.
- Старые операции в Program Files и PATH: при старте и во вкладке «Журнал» показывается предупреждение, если в журнале есть sort-операции с родителем под Program Files, по которым ещё есть что вернуть, или если в `PATH` есть любые отсутствующие каталоги (не только Program Files). Откат таких операций разрешён; `PATH`/реестр не изменяются.
- Защита PATH в плане: `build_plan` помечает `PlanItem::path_protected` для прямых детей `parent\X`, если `PATH` содержит запись внутри `X` (или для прямых файлов, если `PATH` содержит сам `parent`). `SortPlan::resolve_path_warning(true)` пропускает защищённые элементы (`PlanSkipReason::PathProtected`), `false` — подтверждает сортировку; `execute_plan` отклоняет план с неразрешённым предупреждением.
- Выбор папки: кнопка «Обзор…» вызывает `folder_picker::pick_folder`; на Windows добавлена прямая зависимость `windows-sys 0.61.2` (только `cfg(windows)`, официальный крейт Microsoft, уже был транзитивно в `Cargo.lock`).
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
- Тесты ядра — `cargo test -p sorter-core`; тесты приложения (i18n, журнал, настройки) — `cargo test -p sorter-app`.
- UI проверялся автоматизацией (Win32-клики + скриншоты, portable-данные рядом с exe): сортировка (add → analyze → conflict rename → execute → result), кнопка «Обзор…» (открытие системного диалога, отмена), защита PATH в плане (подставной `PATH` с `...\Downloads\bin\sub`: предупреждение, «Выполнить» недоступна; «Игнорировать эти папки» → `bin` остался, остальное перемещено; «Сортировать всё равно» → предупреждение снято), фильтры (группы + ручные шаблоны, `.txt`/`*.txt` без дублей, «Все группы»/«Снять», файлы вне включения → «Прочее», исключения остаются на месте), «Настройки» (автосохранение шаблонов/лимитов, ошибка валидации, сброс, язык папок с предупреждением, Program Files заблокирована без обхода, удаление папки), «Журнал» (пустое состояние, детали, откат с подтверждением → частичный откат с причиной «файл изменён после перемещения», предупреждение о старой операции в Program Files и отсутствующем каталоге `PATH` вне Program Files), переключение RU/EN.
- Если GL-поверхность femtovg не захватывается скриншотом (удалённый сеанс/VM), для UI-автоматизации можно запустить приложение с переменной окружения `SLINT_BACKEND=winit-software` — используется встроенный software-renderer.
- Не покрыто/не проверено: реальный перенос между двумя томами, locked-файлы, длинные пути `\\?\`, Linux-прогон, реальная EXIF-дата фикстурой, hidden-атрибут Windows отдельным тестом; см. [STATUS.md](STATUS.md).

## Состав репозитория

В git входит только проект: исходники, документация, скрипты сборки и лицензия. Локальные рабочие материалы и инструменты ассистента в репозиторий не входят и перечислены в `.gitignore`.

## Сборка релизов и совместимость

- **Windows 10/11 x64:** основная цель; проверено.
- **Windows 7:** stable Rust не поддерживает Win7 с 1.78; планируется отдельная legacy-сборка на Rust 1.77.2 + Slint 1.9.2 (MSRV 1.77) и тест на Win7/VM (T-017).
- **Linux x64:** цель проекта; сборка/тесты не проверялись.
- **Установщик/portable:** T-017; перед бинарным релизом подготовить полные third-party notices (см. [THIRD_PARTY.md](THIRD_PARTY.md)) и Appropriate Legal Notices для GPLv3 (например, окно «О программе»).

## Соглашения

- Код, идентификаторы и комментарии — по-английски; пользовательская документация и общение — по-русски.
- Только перемещение, без удаления пользовательских данных; тесты — только temp; безопасность важнее удобства.
- Перед изменениями ядра/безопасности — дизайн-документ и запись решения в design/ADR; после структурных изменений — обновить `docs/CODE_MAP.md`, `docs/STATUS.md` и `docs/ROADMAP.md`.

## Лицензия

Проект — **GPL-3.0-only** ([LICENSE](../LICENSE)). Сторонние компоненты: [THIRD_PARTY.md](THIRD_PARTY.md).
