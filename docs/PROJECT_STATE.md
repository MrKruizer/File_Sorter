# Состояние проекта Sorter

Обновлено: 2026-12-21

## Этап

- Этап 0 — подготовка окружения и расширений — завершён (T-001).
- Этап 1 — проектирование — завершён (T-002, T-003): `docs/design/000-index.md` … `006-ui.md`.
- Этап 2 — каркас Rust + Slint (T-004) — завершён: workspace собирается, окно с 5 вкладками и RU/EN проверено.
- Этап 3 — ядро: T-005…T-008 завершены. 81 тест `sorter-core` зелёный.
- Этап 4 — UI: T-009 (вкладка «Сортировка» + контроллер/воркеры) завершён; проверено end-to-end UI-автоматизацией (add → analyze → conflict rename → execute → result, EN).
- Следующий этап — T-013 («Настройки»/«Журнал» с откатом), T-010 («Обзор»), T-011/T-012 (индекс/поиск).

## Среда разработки

- ОС: Windows 10 Pro x64 (10.0.19045), PowerShell 5.1.
- Компилятор: Rust stable **1.100.1** (`x86_64-pc-windows-msvc`) через rustup; `cargo 1.100.1`.
- Visual Studio 2022 Community + Build Tools 2019/2022, Windows SDK 10.0.22000.0.
- MSVC-линковка: VS 2022 Community на этой машине неполный (только `onecore`-библиотеки, нет `msvcrt.lib` для x64), поэтому используется VS 2019 BuildTools `14.29.30133` + Windows SDK 10.0.22000.0 через `scripts/msvc-link.cmd` и `.cargo/config.toml`. Проверено: `rustc` и `cargo run` собирают и запускают exe. На обычной машине с полным VS Build Tools `.cargo/config.toml` можно удалить.
- Git, Node.js **26.13.0**, Tesseract **5.4.0** (языки `eng`, `rus`), `rg`.
- Сеть: `registry.npmjs.org` недоступен (таймаут/сброс); `registry.npmmirror.com`, GitHub, unpkg, PyPI доступны. Пакеты ставятся с зеркала с проверкой `integrity` из метаданных.

## Сделано

- [x] Зафиксированы требования: `docs/REQUIREMENTS.md`.
- [x] Инструкции для агентов: `AGENTS.md`.
- [x] Установлен Rust stable (rustup).
- [x] Проектные навыки: `project-design`, `project-memory`, `project-map`, `project-tasks`, `project-testing`, `ui-design`.
- [x] Курируемые навыки Sumi (5 шт.) с аудитом и манифестом SHA-256.
- [x] Локальный плагин `project-toolkit` (0 внешних зависимостей): инструменты `project_map`, `project_tasks`, `project_note`; загружен, инструменты доступны.
- [x] MCP `memory`: официальный `@modelcontextprotocol/server-memory@2.2.4`, локальная установка, файл `.opencode/memory/memory.jsonl`; подключён (9 инструментов), smoke-тест пройден.
- [x] Доска задач: `docs/TASKS.md` / `docs/tasks.json` (T-001…T-019).
- [x] Аудит расширений: `docs/extensions/EXTENSIONS_AUDIT.md`.
- [x] Дизайн (T-002, T-003): `docs/design/000-index.md` (ADR), `001-architecture.md`, `002-config-storage.md`, `003-safety-journal-undo.md`, `004-search-index.md`, `005-file-types.md` (17 типов, 479 расширений), `006-ui.md` (5 вкладок, макеты, состояния).
- [x] T-004: workspace (`Cargo.toml`, `Cargo.lock`, `crates/sorter-core`, `crates/sorter-app`), Slint **1.19.1**, `serde_json 1.0.157`, `thiserror 2.x`; UI-каркас: 5 вкладок-заглушек, переключение RU/EN (i18n JSON + тест паритета), статус-бар; `README.md`.
  - Сборка: `cargo build -p sorter-app` — успешно (первая сборка Slint ~15 мин, последующие ~20 с).
  - Запуск: окно «Sorter», 5 вкладок, RU-текст и кнопка EN отображаются (проверено скриншотом); WorkingSet **~65.9 МБ** (цель ≤ 80 МБ), закрывается штатно.
  - `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — зелёные.
  - Win7 legacy: по crates.io Slint **1.9.2** имеет MSRV **1.77** (пин в T-017); текущая Slint 1.19.1 требует Rust 1.95.
- [x] T-005: `fsutil::atomic_write` (tmp + fsync + `.bak`, восстановление при сбое), `paths` (`DataPaths`, portable-режим, `normalize_path`, `path_key`), `config` (`AppConfig`, `FolderSettings`, `SearchSettings`, `AutosortSettings`, загрузка/сохранение/валидация, восстановление из `.bak`, `config.corrupt-*.json`, future version не изменяется).
- [x] T-006: `classify` (17 типов, 479 уникальных расширений, именные правила, overrides, RU/EN-имена), `date_source` (modified/created/accessed/EXIF с fallback), `path_guard` (Windows/Linux системные пути, Program Files только с `allow_program_files`, AppData и каталог данных Sorter), `temp_pair` (5 шаблонов, без цепочек), `scan` (прямые дети, папки → `Folders`, hidden/system, symlink, globs `*`/`?`, временные пары в 2 прохода, детерминированная сортировка).
  - Новые зависимости ядра: `chrono 0.4.46`, `directories 6.0.0`, `dunce 1.0.5`, `kamadak-exif 0.6.2`, `serde 1.0.230`, `serde_json 1.0.157`, `uuid 1.29.3`, `sha2 0.10.9`; dev: `filetime 0.2.30`, `tempfile 3.27.0`.
- [x] T-007: `plan.rs` — `build_plan`, цели `ГГГГ/ММ/ДД/<тип>` и `…/Папки`, вложения, конфликты (цель + вложения), политики `rename`/`skip`/`overwrite`/`ask`, `resolve_conflict` (один/все), резервирование имён, `PlanSummary`. Папки с именем ровно из 4 цифр (`YYYY`) пропускаются как `DateFolder`, чтобы не перемещать контейнеры дат внутрь себя.
- [x] T-008: `fsutil` (`sha256_file`, `copy_file_verified`, `copy_dir_verified`, `move_single` same/cross-volume), `journal.rs` (write-ahead, `reconcile_operation`, `recover_running`), `execute.rs` (backup вытесненной цели в `backups/<op_id>/`, вложения, отмена, статусы), `undo.rs` (обратный порядок, проверка `target_missing`/`source_exists`/`type_changed`/`modified_after_move`, восстановление backup, частичный откат).
- [x] T-009: `crates/sorter-app/src/controller.rs` (AppState, фоновые потоки `std::thread` + `mpsc`, Slint `Timer` 50 мс только при активной задаче, отмена, load/save config, `recover_running` при старте, добавление папки по пути, выбор политики, анализ, предпросмотр плана до 300 строк + skipped, ask-конфликты «Переименовать/Пропустить/Перезаписать» + «Применить ко всем», выполнение, прогресс/отмена, баннер результата, RU/EN). UI вкладки «Сортировка» — собственные контролы в светлой палитре (селектор сохранённых папок, `TextInput` пути, кнопки политики, таблица, сводка, панель конфликта, прогресс). Фактический каталог данных на Windows: `%APPDATA%\Sorter\data`.

## Проверено

- `rustc --version`, `cargo --version` — работают.
- Сборка MSVC: `rustc hello.rs` и `cargo run` (через `scripts/msvc-link.cmd`) — успешно, exe запускается.
- Memory MCP: `initialize` (2025-11-25), `tools/list` (9 инструментов), `create_entities`, `search_nodes`, запись в JSONL — успешно.
- Плагин: загружается сервером OpenCode, инструменты `project.map`, `project.tasks`, `project.note` появились в каталоге; создание задач работает.
- Навыки: проектные и Sumi-навыки появились в списке доступных навыков OpenCode.
- T-004: `cargo build`/`run` — окно открывается; fmt/clippy/test зелёные; i18n-тест паритета ключей проходит; скриншот UI проверен; потребление памяти ~65.9 МБ.
- T-005/T-006: `cargo test -p sorter-core` — **45 тестов** (config 9, fsutil 3, paths 5, classify 7, date_source 4, path_guard 3, temp_pair 4, scan 9 + version) — зелёные; `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — зелёные.
- T-007/T-008: `cargo test -p sorter-core` — **81 тест** (добавлены plan 8, journal 8, execute 8, undo 8, fsutil 3) — зелёные; `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — зелёные. Покрыты: цели/вложения, все политики конфликтов, ask+apply-to-all, rename без коллизий, overwrite+backup, отмена между элементами, missing source → Partial, write-ahead/recovery, откат файлов/папок/вложений, modified_after_move, source_exists, частичный откат, отмена отката, повторный откат.
- T-009 (UI-автоматизация, Windows): добавление папки вводом пути → статус «Готова к анализу» → «Анализировать» → план (5 к перемещению, 1 пропущен, 81 B) → «Выполнить (5)» → файлы, папка и временный файл перемещены в `2020/01/…`, `Thumbs.db` остался, журнал `completed`; конфликтный сценарий: `a.txt` → панель конфликта → «Переименовать» → `Исполнить (3)` → `a (1).txt` создан, старый `a.txt` сохранён, `b.txt`/`photo.jpg` перемещены, результат «перемещено 3, пропущено 0, ошибок 0»; переключение EN обновило все строки и план; скриншоты проверены.

## Не проверено / риски

- Windows 7: stable Rust 1.100.1 не поддерживает Win7; нужна отдельная legacy-сборка (Rust 1.77.2 или tier-3 `x86_64-win7-windows-msvc`) и тест на Win7/VM — T-017.
- MSVC-обвязка в `.cargo/config.toml` привязана к путям этой машины (VS 2019 BuildTools); при переносе проекта или установке полного VS 2022 C++ x64 workload — удалить/обновить.
- Linux-сборка не проверялась (нет Linux-окружения в этой сессии).
- Переключение RU/EN и вкладок проверено логикой/тестом ключей и скриншотом RU; автоматический клик-тест UI появится в T-018.
- Ограничение минимального размера окна 960×600 в каркасе T-004 не задано (Slint не позволяет одновременно `width` и `min-width`); добавить в T-009 (например, через `Window`/winit constraints).
- Tesseract установлен, но интеграция/проверка OCR ещё не реализованы — T-014.
- T-006: реальная EXIF-дата не проверена фикстурой (проверен только fallback на modified); hidden-атрибут Windows реализован, но не покрыт отдельным unit-тестом (покрыты `Thumbs.db`/`desktop.ini`); symlink-тест на Windows пропускается, если нет прав на создание симлинка.
- Тесты `path_guard`/`scan` используют временные каталоги в `target/test-tmp`, а не `%TEMP%`: на Windows `%TEMP%` лежит под `%LOCALAPPDATA%` и блокируется path guard.
- T-008: реальный перенос между двумя томами не проверялся (функции `copy_file_verified`/`copy_dir_verified` и same-volume `move_single` покрыты тестами); занятые/locked-файлы и длинные пути (`\\?\`) не симулировались; сбои восстановления backup и отката вложений при частичном сбое покрыты не все; UI-интеграция журнала/отката — T-013.
- T-009: выбор папки — ввод пути + выпадающий список сохранённых (нативный диалог ОС не подключён); в панели конфликта показывается первый ожидающий конфликт (остальные разрешаются последовательно, «Применить ко всем» работает); таблица плана в UI ограничена 300 строками (полный план в памяти); горячие клавиши, ограничение min-size окна, тёмная тема и кнопка отката в «Сортировке» — позже (T-013/T-018); стандартные Fluent-контролы заменены кастомными из-за тёмной системной палитры.
- Глобальный MCP `obsidian-blade` в пользовательском конфиге падает по таймауту (не относится к проекту; не трогали).
- `opencode` 1.19.5 — CLI-команды видят конфиг в V1-режиме и ругаются на V2-поле `plugins`; сервер (V2) при этом загружает плагины. В проекте `plugins` не указывается — работает автообнаружение `.opencode/plugins/*/index.js`.

## Репозиторий и лицензия

- Локальный git-репозиторий инициализирован (ветка `main`), remote пока не добавлен — ссылка будет добавлена позже.
- Лицензия: **GPL-3.0-only** (`LICENSE`), совместима с использованием Slint по GPLv3 и не требует отдельных атрибуций Royalty-free-лицензии. Лицензия указана в `Cargo.toml` workspace и обоих крейтов.
- Пользовательский `README.md`; технические детали вынесены в `docs/DEVELOPMENT.md`; сторонние компоненты — `docs/THIRD_PARTY.md`; скриншоты — `docs/assets/`.
- `.gitignore` исключает `target/`, `node_modules/`, локальный `.cargo/config.toml`, локальную память `.opencode/memory/memory.jsonl`, portable-данные, покрытие, релизные архивы и IDE/OS-мусор. `.cargo/config.toml` остаётся локальным для сборки на этой машине.
- `.opencode/opencode.jsonc` использует переносимый лаунчер `.opencode/mcp/memory/run.mjs` (без абсолютных путей).

## Следующие шаги

1. T-013: вкладки «Настройки» (дата, конфликты, фильтры, язык папок, Program Files override, автосохранение) и «Журнал» (список операций, детали, откат, причины отказа).
2. T-010: вкладка «Обзор» (дерево год→месяц→день, содержимое дня, открыть в проводнике).
3. T-011/T-012: индекс SQLite FTS5, поиск по имени/содержимому, вкладка «Поиск».
4. T-014 OCR; T-015 дубликаты; T-016 автозапуск; T-017 упаковка (Win7 legacy + Linux); T-018 тесты/бенчмарки, горячие клавиши, тёмная тема, min-size.
