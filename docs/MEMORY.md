# Память проекта Sorter

> Долговременные решения, ограничения, факты и открытые вопросы. Граф знаний — в memory MCP.

## Решения

### M-20261221105708-01 — Расширения разработки и их аудит

- Дата: 2026-12-21 10:57:08 UTC
- Теги: extensions, security, audit

Установлены: проектные навыки (project-design, project-memory, project-map, project-tasks, project-testing, ui-design), 5 курируемых Sumi-навыков (commit 8d73b162b6049d4504bc9f2e0ceb1b57fb79cd63, Apache-2.0), локальный плагин project-toolkit (0 внешних зависимостей; project.map, project.tasks, project.note), MCP memory — официальный @modelcontextprotocol/server-memory@2.2.4 (локально, 8 пакетов, install-скриптов нет, smoke-тест пройден). Внешние плагины не ставились. Аудит: docs/extensions/EXTENSIONS_AUDIT.md, манифест Sumi: docs/extensions/sumi-files.sha256.

### M-20261221105708-02 — Стек: Rust + Slint

- Дата: 2026-12-21 10:57:08 UTC
- Теги: stack, slint, ui

Выбран Rust + Slint как самый экономный по памяти/CPU нативный GUI без WebView/Node. Альтернативы (egui/wgpu, Tauri, iced) отклонены из-за большего потребления ресурсов или наличия WebView/Node. Лицензия Slint: royalty-free для desktop или GPLv3. Цели: Windows 7–11 (Win7 — отдельная legacy-сборка) и Linux; UI RU/EN.

### M-20261221112210797 — Дизайн утверждён: архитектура, хранилище, безопасность, поиск, типы, UI

- Дата: 2026-12-21 11:22:10 UTC
- Теги: design, adr, t-002, t-003

Созданы docs/design/000-index.md … 006-ui.md. Ключевое: workspace sorter-core + sorter-app (Slint); конфиг JSON в каталоге данных (portable-режим); path guard + временные пары + конфликты rename/skip/overwrite/ask; overwrite сохраняет вытесненный файл в backups; журнал write-ahead и безопасный откат; индекс SQLite FTS5 + on-the-fly regex/регистр; OCR Tesseract отдельной опцией с лимитом 10 минут; 17 типов файлов + Папки, 479 уникальных расширений; UI 5 вкладок с макетами и состояниями. Открытые вопросы: точные версии Slint/зависимостей и совместимость с Rust 1.77.2 (T-004/T-017), feature FTS5 в rusqlite (T-011), формат расписания (T-016).

### M-20261222053816027 — Лицензия GPL-3.0-only и структура открытого репозитория

- Дата: 2026-12-22 05:38:16 UTC
- Теги: license, repo, readme, gpl

Выбрана GPL-3.0-only: Slint используется по GPLv3 (без требования AboutSlint/бейджа, которое действует для Royalty-free 2.0), проще для открытого репозитория. Альтернатива MIT/Apache-2.0 потребовала бы атрибуции Slint. README — пользовательский (возможности, скриншоты, быстрый старт, безопасность, участие, лицензия); технические детали — docs/DEVELOPMENT.md; сторонние компоненты — docs/THIRD_PARTY.md. Локальный .cargo/config.toml, target/, node_modules/, .opencode/memory/memory.jsonl, релизные архивы и IDE/OS-мусор исключены через .gitignore. Локальный git repo инициализирован (main), remote — позже.

### M-20261222062925076 — В git только проект: OpenCode/ассистентские файлы игнорируются

- Дата: 2026-12-22 06:29:25 UTC
- Теги: repo, gitignore, opencode

По требованию пользователя всё, что касается OpenCode и AI-ассистента, исключено из git: .opencode/ (навыки, плагин, MCP, память), AGENTS.md, docs/extensions/, opencode.json(c), CLAUDE.md. Файлы остаются локально на диске для работы ассистента, но не коммитятся. Проектная документация (docs/DEVELOPMENT.md, THIRD_PARTY.md, PROJECT_STATE.md, PROJECT_MAP.md, MEMORY.md, TASKS.md) очищена от ссылок на dev-расширения; PROJECT_MAP строится без .opencode/.cargo/AGENTS/docs/extensions.

## Факты

### M-20261221105708-03 — Среда разработки

- Дата: 2026-12-21 10:57:08 UTC
- Теги: environment, rust, opencode

Windows 10 Pro x64 19045, PowerShell 5.1. Rust stable 1.100.1 (x86_64-pc-windows-msvc), cargo 1.100.1, установлен через rustup. VS 2022 Community + Build Tools 2019/2022, Windows SDK 10.0.22000.0. Git, Node.js 26.13.0, Tesseract 5.4.0 (eng, rus), rg. registry.npmjs.org недоступен — пакеты ставятся с registry.npmmirror.com с проверкой integrity. OpenCode 1.19.5: сервер поддерживает V2-плагины/MCP; плагины в .opencode/plugins/*/index.js загружаются автообнаружением, поле plugins в конфиге не используется.

### M-20261221110004834 — MSVC-линковка: обход неполного VS 2022 Community

- Дата: 2026-12-21 11:00:04 UTC
- Теги: environment, msvc, rust

VS 2022 Community на машине неполный: компилятор/линкер есть, но lib только onecore, нет msvcrt.lib для x64, из-за чего rustc падал с LNK1104. VS 2019 BuildTools 14.29.30133 содержит полные x64 libs. Настроены scripts/msvc-link.cmd (LIB = VS2019 lib\x64 + Windows SDK 10.0.22000.0 um/ucrt x64) и .cargo/config.toml (linker = wrapper). Проверено: rustc hello.rs и cargo run собирают и запускают exe. На обычной машине с полным VS Build Tools .cargo/config.toml можно удалить.

### M-20261221114650018 — T-004: каркас Rust + Slint собран и проверен

- Дата: 2026-12-21 11:46:50 UTC
- Теги: t-004, slint, rust, verified

Workspace: sorter-core (lib, CoreError на thiserror) + sorter-app (Slint 1.19.1, serde_json). UI: 5 вкладок-заглушек, переключение RU/EN через i18n JSON, статус-бар. Проверки: cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings, cargo test --workspace — зелёные; cargo run открывает окно «Sorter» (скриншот проверен), WorkingSet ~65.9 МБ, штатное закрытие. Cargo.lock создан. Win7 legacy: Slint 1.9.2 (MSRV 1.77) — пин в T-017. Ограничение min-size 960×600 в каркасе ещё не задано (T-009).

### M-20261221120730439 — T-005/T-006: конфиг, пути, классификатор, даты, path guard, временные пары, сканер

- Дата: 2026-12-21 12:07:30 UTC
- Теги: t-005, t-006, core, verified

Реализовано в sorter-core: fsutil::atomic_write; paths (DataPaths/portable/normalize_path/path_key); config (AppConfig, FolderSettings, load/save/validate, .bak и corrupt-recovery, future version не трогается); classify (17 типов, 479 расширений, именные правила, overrides); date_source (modified/created/accessed/EXIF с fallback); path_guard (Windows: Windows/ProgramData/AppData/диски/профиль/Users/системные имена; Program Files только с allow_program_files; Linux: /, /home, системные корни; каталог данных Sorter и его предки/потомки); temp_pair (5 шаблонов, без цепочек); scan (прямые дети, папки→Folders, hidden/system, symlink, globs * и ?, временные пары в 2 прохода). 45 тестов ядра зелёные; fmt/clippy/test workspace зелёные. Не проверено: реальная EXIF-дата фикстурой, hidden-атрибут Windows отдельным тестом, Linux-прогон.

### M-20261221131022881 — T-007/T-008: планировщик, исполнитель, журнал и откат готовы

- Дата: 2026-12-21 13:10:22 UTC
- Теги: t-007, t-008, core, verified

plan.rs: цели ГГГГ/ММ/ДД/<тип> и .../Папки, вложения, конфликты цель+вложения, политики rename/skip/overwrite/ask, resolve_conflict (одна/все), reserved-имена, PlanSummary. Папки YYYY пропускаются как DateFolder. execute.rs: write-ahead (moving→moved), backup существующей цели при overwrite в backups/<op_id>/, вложения, отмена между элементами, статусы Completed/Partial/Failed/Cancelled. journal.rs: сохранение/загрузка/список, reconcile_operation и recover_running (Moving → Moved/Planned/Failed по ФС, Running → Interrupted/Failed). undo.rs: обратный порядок, проверка target_missing/source_exists/type_changed/modified_after_move (size, mtime, sha256), восстановление backup, Undone/UndoPartial, отмена. fsutil: sha256_file, copy_file_verified, copy_dir_verified, move_single (same-volume rename; cross-volume copy+SHA-256+verify+rename+delete). 81 тест sorter-core; fmt/clippy/test workspace зелёные. Не проверено: реальный второй том, locked-файлы, длинные пути, сбои backup-restore.

### M-20261222052941585 — T-009: вкладка «Сортировка» и контроллер/воркеры готовы

- Дата: 2026-12-22 05:29:41 UTC
- Теги: t-009, ui, verified

controller.rs: AppState, фоновые потоки std::thread + mpsc, Slint Timer 50 мс только при активной задаче, AtomicBool отмена, load/save config, recover_running при старте, saved folders, add folder по пути, policy selection, analyze, plan preview (300 строк + skipped), ask-конфликты (первый pending за раз, apply-to-all), execute, progress/cancel, result banner, RU/EN. app.slint: вкладка «Сортировка» с кастомными контролами (селектор папок, TextInput пути, кнопки политики, таблица, сводка, панель конфликта, прогресс). UI-автоматизация: add demo folder → analyze → conflict ask Rename → execute → «перемещено 3, пропущено 0, ошибок 0»; файлы/вложения перемещены, папка 2020 не тронута; EN-переключение проверено. 81 тест sorter-core + i18n тесты, fmt/clippy/test workspace зелёные. Фактический data dir на Windows: %APPDATA%/Sorter/data. Ограничения: ввод пути вместо нативного диалога, первый конфликт за раз, UI-план ограничен 300 строками, горячие клавиши/откат в UI — T-013/T-018.

## Ограничения

### M-20261221105708-04 — Безопасность файловых операций

- Дата: 2026-12-21 10:57:08 UTC
- Теги: safety, invariants

Только перемещение, без удаления. Предпросмотр и подтверждение перед реальными операциями. Журнал пишется до операции (write-ahead). Откат проверяет целостность и не перезаписывает без политики. Системные каталоги (Windows, Program Files, ProgramData, корни дисков) блокируются; Program Files — только явное разрешение пользователя. Временные файлы перемещаются вместе с постоянным. Тесты файловых операций — только во временных каталогах.

## Открытые вопросы

### M-20261221105708-05 — Выбор хранилища индекса и точный список типов

- Дата: 2026-12-21 10:57:08 UTC
- Теги: design, open

Открытые вопросы для T-002/T-003: (1) SQLite FTS5 vs Tantivy для индекса ~10 000 файлов — оценить память, скорость, размер и сложность; (2) точный список типов файлов и папок (RU/EN), неоднозначные расширения (svg, jar, lnk, tmp); (3) политика для сиротских временных файлов и перезаписи; (4) способ извлечения EXIF/PDF/DOCX/XLSX; (5) формат установщика и автозапуска.
