# Карта проекта Sorter

> Раздел между маркерами обновляется инструментом `project_map` (плагин `project-toolkit`).
> Остальные разделы пишутся вручную и не затираются.

## Назначение и статус

Sorter — десктоп-приложение (Rust + Slint) для сортировки файлов по датам в `ГГГГ/ММ/ДД/<тип>`,
папок — в `ГГГГ/ММ/ДД/Папки`, с обзором, поиском по имени/содержимому, настройками на папку и безопасным откатом.

Статус: T-004 завершён (каркас Rust + Slint); следующий этап — ядро T-005…T-008. Подробнее: `docs/PROJECT_STATE.md`.

## Стек

- Rust 1.100.1 (stable; Win7 — отдельная legacy-сборка на 1.77.2 + Slint 1.9.2), Slint 1.19.1 (UI), `serde_json 1.0.157`, `thiserror 2.x`. Дизайн: `docs/design/`.
- Расширения разработки: `.opencode/` (навыки, плагин, memory MCP).

## Структура (авто)

<!-- AUTO-TREE:START -->
_Обновлено: 2026-12-22T05:38:19.773Z · записей: 119_

```text
.
├─ .cargo/
│  └─ config.toml
├─ .opencode/
│  ├─ plugins/
│  │  └─ project-toolkit/
│  │     └─ index.js
│  ├─ skills/
│  │  ├─ project-design/
│  │  │  └─ SKILL.md
│  │  ├─ project-map/
│  │  │  └─ SKILL.md
│  │  ├─ project-memory/
│  │  │  └─ SKILL.md
│  │  ├─ project-tasks/
│  │  │  └─ SKILL.md
│  │  ├─ project-testing/
│  │  │  └─ SKILL.md
│  │  ├─ sumi-accessibility-inclusive-design/
│  │  │  ├─ references/
│  │  │  │  ├─ neurodiversity-accommodations.md
│  │  │  │  └─ wcag-aria-patterns.md
│  │  │  └─ SKILL.md
│  │  ├─ sumi-desktop-app-design/
│  │  │  ├─ references/
│  │  │  │  ├─ data-dense-interfaces.md
│  │  │  │  ├─ data-visualization-patterns.md
│  │  │  │  ├─ enterprise-dashboard-patterns.md
│  │  │  │  └─ industry-vertical-patterns.md
│  │  │  └─ SKILL.md
│  │  ├─ sumi-micro-copy-intelligence/
│  │  │  ├─ references/
│  │  │  │  ├─ button-label-templates.md
│  │  │  │  ├─ empty-state-copy.md
│  │  │  │  ├─ error-success-messages.md
│  │  │  │  ├─ notification-tooltip-copy.md
│  │  │  │  └─ onboarding-permission-copy.md
│  │  │  └─ SKILL.md
│  │  ├─ sumi-nng-ux-heuristics/
│  │  │  ├─ references/
│  │  │  │  ├─ heuristic-evaluation-guide.md
│  │  │  │  └─ modern-heuristic-applications.md
│  │  │  └─ SKILL.md
│  │  ├─ sumi-visual-design-mastery/
│  │  │  ├─ references/
│  │  │  │  ├─ canonical-design-rules.md
│  │  │  │  ├─ color-mastery.md
│  │  │  │  ├─ composition-mastery.md
│  │  │  │  ├─ designer-pattern-library.md
│  │  │  │  ├─ typography-mastery.md
│  │  │  │  └─ visual-scoring-framework.md
│  │  │  └─ SKILL.md
│  │  └─ ui-design/
│  │     └─ SKILL.md
│  ├─ .gitignore
│  ├─ opencode.jsonc
│  ├─ package-lock.json
│  └─ package.json
├─ crates/
│  ├─ sorter-app/
│  │  ├─ i18n/
│  │  │  ├─ en.json
│  │  │  └─ ru.json
│  │  ├─ src/
│  │  │  ├─ controller.rs
│  │  │  ├─ i18n.rs
│  │  │  └─ main.rs
│  │  ├─ ui/
│  │  │  └─ app.slint
│  │  ├─ build.rs
│  │  └─ Cargo.toml
│  └─ sorter-core/
│     ├─ src/
│     │  ├─ classify.rs
│     │  ├─ config.rs
│     │  ├─ date_source.rs
│     │  ├─ error.rs
│     │  ├─ execute.rs
│     │  ├─ fsutil.rs
│     │  ├─ journal.rs
│     │  ├─ lib.rs
│     │  ├─ path_guard.rs
│     │  ├─ paths.rs
│     │  ├─ plan.rs
│     │  ├─ scan.rs
│     │  ├─ temp_pair.rs
│     │  └─ undo.rs
│     └─ Cargo.toml
├─ docs/
│  ├─ assets/
│  │  ├─ sort-conflict.png
│  │  └─ sort-plan.png
│  ├─ design/
│  │  ├─ 000-index.md
│  │  ├─ 001-architecture.md
│  │  ├─ 002-config-storage.md
│  │  ├─ 003-safety-journal-undo.md
│  │  ├─ 004-search-index.md
│  │  ├─ 005-file-types.md
│  │  └─ 006-ui.md
│  ├─ extensions/
│  │  ├─ EXTENSIONS_AUDIT.md
│  │  └─ sumi-files.sha256
│  ├─ DEVELOPMENT.md
│  ├─ MEMORY.md
│  ├─ PROJECT_MAP.md
│  ├─ PROJECT_STATE.md
│  ├─ REQUIREMENTS.md
│  ├─ tasks.json
│  ├─ TASKS.md
│  └─ THIRD_PARTY.md
├─ scripts/
│  └─ msvc-link.cmd
├─ .gitattributes
├─ .gitignore
├─ AGENTS.md
├─ Cargo.lock
├─ Cargo.toml
├─ LICENSE
└─ README.md
```
<!-- AUTO-TREE:END -->

## Модули и поток данных

- `crates/sorter-core` — ядро без GUI: реализованы `error`, `fsutil` (atomic_write, sha256, copy/move verified), `paths` (DataPaths/portable/path_key), `config` (AppConfig/FolderSettings), `classify` (17 типов, 479 расширений), `date_source` (modified/created/accessed/EXIF), `path_guard`, `temp_pair`, `scan`, `plan` (конфликты, ask-resolve, вложения), `journal` (write-ahead, recovery), `execute`, `undo`; далее `search/*`, `duplicates`, `autosort` (см. `docs/design/001-architecture.md`).
- `crates/sorter-app` — Slint-приложение: `ui/app.slint` (окно 5 вкладок; вкладка «Сортировка» реализована: селектор папок, путь, политика, таблица плана, сводка, конфликты, прогресс; остальные — заглушки), `src/main.rs` (запуск), `src/controller.rs` (AppState, воркеры, Timer, конфиг, анализ/выполнение/откат через ядро), `src/i18n.rs` (JSON-словари RU/EN, тест паритета), `i18n/ru.json`, `i18n/en.json`.
- Поток данных (план): UI callbacks → controller → `std::thread` воркеры (`mpsc` события, `AtomicBool` отмена) → `sorter-core` → ФС/конфиг/журнал/индекс → события → UI-таймер 50 мс (только при активных задачах).

## Ключевые файлы

- `docs/REQUIREMENTS.md` — согласованные требования.
- `docs/PROJECT_STATE.md` — текущее состояние.
- `docs/TASKS.md` / `docs/tasks.json` — доска задач.
- `docs/MEMORY.md` — долговременные заметки.
- `docs/design/` — дизайн-документы и ADR.

## Инварианты безопасности

- Только перемещение, без удаления; предпросмотр и подтверждение перед реальными операциями.
- Журнал пишется до операции; откат безопасный и проверяемый.
- Системные каталоги блокируются; Program Files — только явное разрешение.
- Временные файлы перемещаются вместе с постоянным.
- Тесты файловых операций — только во временных каталогах.

## Запуск и тесты

```powershell
cargo run -p sorter-app
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

MSVC-линковка на этой машине идёт через `scripts/msvc-link.cmd` + `.cargo/config.toml` (VS 2019 BuildTools).

## Известные ограничения и долги

(заполняется по мере работы)
