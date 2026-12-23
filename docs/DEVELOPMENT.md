# Разработка Sorter

Технические детали проекта: сборка, тесты, структура, окружение и расширения разработки. Пользовательское описание — в [README](../README.md).

## Текущий статус

- **Ядро (T-005…T-008, T-010, T-011, T-014, T-015, T-016, T-020…T-024, T-027):** конфиг/хранилище (версия 2: группы фильтров + миграция v1), классификатор (16 файловых типов + папки, 479 расширений, 16 групп фильтров), даты (modified/created/accessed/EXIF), path guard (Program Files и Program Files (x86) запрещены всегда; аудит любых отсутствующих каталогов `PATH`; `path_protected_children` для плана), временные пары, сканер (ручные шаблоны + группы типов через OR с дедупликацией; файлы вне включения → «Прочее», исключения остаются на месте), планировщик и все политики конфликтов, защита путей из `PATH` в плане (`path_protected`, `resolve_path_warning`), безопасный исполнитель, журнал write-ahead, откат и поиск старых операций в Program Files, обзор датированной структуры (`overview`: `scan_overview`, `load_day`, дерево год → месяц → день, элементы дня, RU/EN имена папок типов), поиск и индекс (`search`: SQLite FTS5 в каталоге данных, инкрементальная индексация, извлечение текста из TXT/кода/CSV/PDF/DOCX/XLSX/PPTX, автоопределение UTF-8/UTF-16/CP1251, поиск по имени/содержимому, regex, регистр, И/ИЛИ, фильтры, OCR T-014, дубликаты по размеру и SHA-256 T-015, бенчмарк 10k), headless-автосортировка (`autosort`: `daily@HH:MM`, выбор папок по триггеру, `ask→skip`, PATH-защита, журнал и `logs/autosort.log`, T-016), логирование (`logging`: `LogLevel`, `logs/sorter.log`, ротация 1 МиБ, без содержимого/запросов, T-027).
- **UI (T-004, T-009, T-010, T-012, T-013, T-014, T-015, T-016, T-020…T-025, T-027):** окно Slint; «Сортировка» работает end-to-end (добавление папки вручную или кнопкой «Обзор…» через нативный диалог, анализ, предупреждение PATH с выбором «Игнорировать эти папки»/«Сортировать всё равно», конфликты `ask`, выполнение, прогресс/отмена, результат, RU/EN); «Обзор» — дерево год → месяц → день с количеством/объёмом, хлебные крошки с быстрым переходом, чипы типов, таблица дня (300 строк + «Показать ещё»), «Открыть»/двойной клик, «Показать в папке», «Копировать путь», «Открыть в проводнике», фоновое обновление, пустые состояния/ошибки; «Поиск» — выбор папки, обновление индекса и поиск в фоне с прогрессом/отменой, режимы имя/содержимое/оба, И/ИЛИ, regex, регистр, фильтры типа/расширения/даты/размера, подсветка совпадений сегментами, выбор строки, «Открыть»/двойной клик, «Показать в папке», «Копировать путь», «Показать ещё» (300 строк + дозапрос +500), статус/ошибки/пустые состояния, OCR-чекбокс с доступностью/причиной (T-014) и режим «Дубликаты» (T-015: группы по размеру и SHA-256, прогресс/отмена, открытие/показ/копирование, экспорт CSV/TXT в выбранную папку без перезаписи); «Настройки» также управляют OCR и использованием OCR-текста и автозапуском/расписанием (T-016: чекбокс, «При входе»/«По расписанию», `daily@ЧЧ:ММ`, статус/ошибка, синхронизация HKCU Run/Планировщика на Windows и systemd user на Linux); «Настройки» — параметры папки с автосохранением и валидацией, фильтры (ручные шаблоны + сетка групп 4×4, кнопки «Все группы»/«Снять»), сброс/удаление папки, «Общие» (язык, данные, «О программе», уровень логирования T-027); предупреждение о возможных правах администратора для папки вне профиля в «Сортировке»/«Настройках», модальные подтверждения перезаписи (политика, `ask`-конфликт, запуск) T-027; заблокированные системные папки показываются без обхода; «Журнал» — фильтр, детали, откат с подтверждением, прогрессом/отменой и причинами отказа, предупреждение о старых операциях в Program Files и отсутствующих каталогах `PATH`.
- **Упаковка (T-017):** иконка/версия PE (`build.rs` + `rc.exe`), portable zip и установщик Inno Setup 6.7.4, Win7 legacy (Rust 1.77.2 + Slint 1.9.2), Linux tar.gz/.deb (скрипт), `THIRD_PARTY_NOTICES.md`; подробности — в разделе [Сборка релизов и совместимость](#сборка-релизов-и-совместимость) и [design/017-packaging.md](design/017-packaging.md).
- **Следующие задачи:** T-031 (Docker-проверка Linux), T-018 (тесты/бенчмарки), T-026/T-028/T-029 (долги).
- Текущее состояние: [STATUS.md](STATUS.md), план развития: [ROADMAP.md](ROADMAP.md), дизайн: [design/000-index.md](design/000-index.md).

## Требования к окружению

- **Rust:** stable; проверено на **1.100.1** (`x86_64-pc-windows-msvc`) и **1.77.2** (Win7 legacy staging). `sorter-app` требует Rust **1.95+** из-за Slint 1.19.1; `sorter-core` — edition 2021, `rust-version = 1.77`.
- **Windows:** MSVC C++ Build Tools (x64) и Windows SDK (`rc.exe`/`dumpbin.exe`). Проверено с Windows SDK `10.0.22000.0`. Для установщика — Inno Setup 6.7.4 (`ISCC.exe`; не входит в дистрибутив, см. аудит в `docs/extensions/T-017-inno-setup.md`).
- **Linux:** X11/Wayland и OpenGL для Slint/winit; сборка и тесты на Linux пока не проверялись. Для диалога выбора папки используются `zenity` или `kdialog` (опционально; без них — ручной ввод); для «Обзора» — `xdg-open` (открыть папку/показать в папке) и системный буфер обмена через `arboard`.
- **Tesseract 5.x** с языками `rus` и `eng` — опционально для OCR (T-014/T-030): сначала ищется встроенный пакет `<exe_dir>/ocr/tesseract.exe` (Unix: `<exe_dir>/ocr/tesseract`), затем `PATH` и стандартные каталоги Windows; без него приложение работает, OCR-чекбоксы отключены с причиной. Проверено на Tesseract 5.4.0 (языки `eng`, `rus`, `osd`); OCR-пакет собирается из закреплённой установки `5.4.0.20240606` (см. `packaging/ocr/source.sha256`).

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

Сейчас в `sorter-core` **175 тестов** (autosort, logging, config, paths, fsutil, classify, date_source, path_guard, temp_pair, scan, plan, journal, execute, undo, overview, search::{duplicates,extract,index,ocr,query}; из них 57 — `search::`, включая 8 `search::ocr`) и **46 тестов** в `sorter-app` (i18n, форматирование журнала, предупреждения Program Files/PATH, валидация/канонизация настроек, форматирование и модель «Обзора», разбор фильтров/подсветка/статусы «Поиска», форматирование ошибок поиска, статусы OCR, форматирование/строки/экспорт дубликатов, автозапуск/расписание и headless-CLI, предупреждение о папке вне профиля). OCR-тесты с реальным Tesseract пропускаются, если он или языки недоступны; тесты порядка кандидатов используют временные файлы без запуска Tesseract.

### MSVC на машине разработки

На исходной машине VS 2022 Community установлен неполностью (только `onecore`-библиотеки, нет `msvcrt.lib` x64), поэтому используется VS 2019 BuildTools `14.29.30133` + Windows SDK `10.0.22000.0` через `scripts/msvc-link.cmd`.

Локальный `.cargo/config.toml` **не коммитится** (машино-зависимый). Пример:

```toml
[target.x86_64-pc-windows-msvc]
linker = "C:/path/to/sorter/scripts/msvc-link.cmd"
```

На машине с полным VS Build Tools (workload «Разработка классических приложений на C++») `.cargo/config.toml` не нужен — rustc сам находит линкер. Пути внутри `scripts/msvc-link.cmd` при необходимости поправьте под свою установку.

Для T-011 в дерево добавлен `rusqlite` с `bundled` (SQLite компилируется из C-исходников). На этой машине у VS 2022 Community нет каталога `include` и C-заголовков, поэтому в локальном `.cargo/config.toml` (не коммитится) добавлена секция `[env]`: `VCINSTALLDIR`/`VSINSTALLDIR`/`VSCMD_ARG_TGT_ARCH` + `INCLUDE`/`LIB`/`CC` от VS 2019 BuildTools (`14.29.30133`) и Windows SDK `10.0.22000.0`. На машине с полным VS C++ Build Tools эти переменные не нужны (cc-rs находит `cl.exe` сам).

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
      overview.rs              # дерево год → месяц → день, содержимое дня, имена типов RU/EN
      autosort.rs              # headless-автосортировка, daily@HH:MM, ask→skip, PATH-защита, журнал и logs/autosort.log (T-016)
      logging.rs               # уровни error/warn/info/debug, logs/sorter.log, ротация 1 МиБ, без содержимого/запросов (T-027)
      search/
        mod.rs                 # модули поиска
        extract.rs             # кодировки (UTF-8/UTF-16/CP1251), TXT/код/CSV/PDF/DOCX/XLSX/PPTX, лимиты
        index.rs               # SearchIndex: SQLite FTS5 в <data>/indexes, инкрементальная индексация, OCR-ветка, отмена
        ocr.rs                 # Tesseract: детект <exe_dir>/ocr → PATH → Program Files, языки, запуск с лимитом 10 мин и отменой, очистка текста
        duplicates.rs          # Дубликаты по размеру и SHA-256: группы, прогресс/отмена, CSV/TXT-отчёт (T-015)
        query.rs               # SearchQuery/SearchResults: имя/содержимое/оба, И/ИЛИ, regex, регистр, фильтры, OCR
    examples/
      search_bench.rs          # бенчмарк поиска на 10 000 файлов (target/test-tmp, самоочистка)
  sorter-app/                  # Slint-приложение
    ui/app.slint               # окно, 5 вкладок: «Сортировка», «Обзор», «Поиск», «Настройки», «Журнал»; диалог подтверждения
    src/main.rs                # точка входа: --portable, headless --autosort/--headless, запуск Slint
    src/controller.rs          # AppState, потоки, Timer, команды UI, журнал, настройки, confirm (undo/remove/overwrite), PATH-предупреждение, обзор, поиск/индексация/дубликаты, синхронизация автозапуска, логирование
    src/safety_view.rs         # предупреждение о папке вне USERPROFILE/HOME (+ тесты)
    src/autostart.rs           # OS-интеграция автозапуска: Windows HKCU Run + schtasks, Linux systemd user, манифест autostart.json
    src/headless.rs            # разбор аргументов --autosort/--trigger/--schedule и запуск headless-прохода без окна
    src/folder_picker.rs       # нативный выбор папки: SHBrowseForFolderW (windows-sys) / zenity,kdialog
    src/overview_view.rs       # форматирование даты/чипов/меток дерева, детектор двойного клика (+ тесты)
    src/ocr_view.rs            # статусы OCR (Tesseract/языки/причины недоступности), готовность OCR (+ тесты)
    src/search_view.rs         # разбор фильтров, подсветка совпадений, статусы индекса, типы (+ тесты)
    src/duplicates_view.rs     # сообщения/сводка дубликатов, строки таблицы, выбор, экспорт CSV/TXT без перезаписи (+ тесты)
    src/shell.rs               # открытие пути и показ в папке: explorer.exe / xdg-open
    src/i18n.rs                # RU/EN словари, тест паритета
    src/journal_view.rs        # статусы/счётчики/причины журнала, итог отката (+ тесты)
    src/settings_form.rs       # разбор шаблонов/чисел, проверка языка имён подпапок (+ тесты)
    i18n/ru.json, en.json
docs/                          # требования, дизайн, статус, roadmap, карта кода, разработка
docs/assets/                   # скриншоты для README
assets/, packaging/            # иконка, installer.iss/README, Linux desktop/copyright, packaging/ocr (source.sha256, NOTICE, licenses)
scripts/package-ocr.ps1        # OCR-пакет: проверка source.sha256, strip --strip-debug, manifest.json, zip + SHA256SUMS-ocr.txt
scripts/package-windows.ps1, build-win7.ps1, package-linux.sh, gen_third_party_notices.py, gen_icon.py
scripts/msvc-link.cmd          # локальный MSVC-wrapper (см. выше)
```

## Архитектура вкратце

- `sorter-core` не зависит от Slint; все файловые операции, конфиг, журнал, откат и поиск — там.
- `sorter-app` — Slint 1.19.1 (`backend-default`, `renderer-femtovg` + `renderer-software`, `accessibility`, `compat-1-2`), `serde_json`; UI не блокируется: анализ, выполнение, откат, обзор, статистика/индексация/поиск идут в `std::thread`, события передаются через `mpsc`, `Timer` 50 мс работает только при активной задаче, фоновом скане/индексации/поиске или отложенном сохранении настроек (debounce 400 мс; при закрытии окна/смене папки/вкладки настройки сбрасываются на диск сразу).
- Настройки: невалидный ввод (шаблоны, лимиты) показывает ошибку и откатывает поле к последнему сохранённому значению; откат и удаление папки из списка проходят через модальный диалог подтверждения. Program Files / Program Files (x86) запрещены всегда (поле `allow_program_files` удалено из конфига; старые значения игнорируются).
- Фильтры: `exclude_groups`/`exclude_globs` приоритетнее включения; включение — OR `include_groups` и `include_globs` (`.txt` нормализуется в `*.txt`, повторы удаляются); файл вне включения получает тип `other` → `<дата>/Прочее`; временные файлы следуют за постоянным; папки фильтруются только ручными шаблонами. `FolderSettings::default()` включает все 16 групп; конфиг v1 мигрирует в v2 в `AppConfig::normalize`.
- Старые операции в Program Files и PATH: при старте и во вкладке «Журнал» показывается предупреждение, если в журнале есть sort-операции с родителем под Program Files, по которым ещё есть что вернуть, или если в `PATH` есть любые отсутствующие каталоги (не только Program Files). Откат таких операций разрешён; `PATH`/реестр не изменяются.
- Защита PATH в плане: `build_plan` помечает `PlanItem::path_protected` для прямых детей `parent\X`, если `PATH` содержит запись внутри `X` (или для прямых файлов, если `PATH` содержит сам `parent`). `SortPlan::resolve_path_warning(true)` пропускает защищённые элементы (`PlanSkipReason::PathProtected`), `false` — подтверждает сортировку; `execute_plan` отклоняет план с неразрешённым предупреждением.
- Выбор папки: кнопка «Обзор…» вызывает `folder_picker::pick_folder`; на Windows добавлена прямая зависимость `windows-sys 0.61.2` (только `cfg(windows)`, официальный крейт Microsoft, уже был транзитивно в `Cargo.lock`).
- Обзор: `scan_overview` читает только датированные подпапки `YYYY/MM/DD` (валидные календарные даты), `load_day` — элементы дня (файлы в папках типов + папки из `Папки`/`Folders` с рекурсивным размером; RU/EN имена папок типов; симлинки пропускаются). В приложении скан идёт в фоне в отдельном `overview_loading` (не блокирует `job`), результат привязан к ключу папки; выбор дня и фильтр по типам хранятся в `AppState`. «Открыть»/двойной клик (повторный клик по тому же элементу ≤ 500 мс), «Показать в папке» и «Открыть в проводнике» вызывают `shell.rs`, «Копировать путь» — `arboard::Clipboard` (прямая зависимость `arboard 3.7.0` без default-features; уже была в `Cargo.lock` через winit-бэкенд Slint; `chrono` также уже в дереве через ядро). Скриншот — `docs/assets/overview.png`.
- Поиск (T-011, ревью 2026-12-22): `SearchIndex::open` создаёт/открывает `<data>/indexes/<sha256(path_key)>.sqlite` (WAL, FTS5 `unicode61 remove_diacritics 2`, схема `meta`/`files`/`files_fts`, индексы по kind/ext/mtime/size; повреждённый файл/заголовок пересоздаётся, смена `schema_version`/`indexer_version` пересоздаёт таблицы; метаданные пишутся только при изменении, поэтому повторное открытие для stats/search не пишет в БД). `reindex` обходит папку рекурсивно (без симлинков/скрытых/системных и без каталога данных Sorter, путь данных сравнивается с учётом регистра ФС), не переизвлекает неизменённые файлы, пишет батчами по 100, поддерживает отмену (батчи сохраняются, `last_indexed_at` не меняется) и удаляет исчезнувшие только после полного скана; ошибки обхода (нечитаемый подкаталог/запись) считаются в `errors` и также блокируют удаление; смена `max_text_kb` переизвлекает уже проиндексированные тексты; при отмене/ошибке скана прежние опции сохраняются, на новом индексе опции фиксируются до первого батча; `include_content=false` очищает тексты (`disabled`) и переизвлекает при включении; лимиты размера/текста сохраняются в `meta`. `extract` проверяет фактический `symlink_metadata` (симлинки/не-обычные файлы пропускаются, лимит размера — по реальному размеру), определяет кодировки (BOM, UTF-8, UTF-16 с/без BOM с отбраковкой управляющих последовательностей, CP1251-эвристика, chardetng) и извлекает текст из TXT/кода/CSV/SVG, PDF (`pdf-extract` под `catch_unwind`), DOCX (обязателен `word/document.xml`), XLSX/PPTX (`zip` + `quick-xml`, лимиты против zip-бомб, естественный порядок частей `2` перед `10`). `search` (`query`): фильтры метаданных в SQL (составные расширения `tar.gz` через экранированный `LIKE`, невалидный список расширений → пустая выдача), имя — в Rust (Unicode-регистр, regex, диапазоны с пересчётом свёрнутых смещений к оригиналу), содержимое без regex/регистра — FTS5 (`AND`/`OR`, `snippet` с маркерами подсветки, `bm25`), regex/регистр по содержимому — on-the-fly с `extract_text`, прогрессом и отменой; при `include_content=false` содержимое не читается и не ищется; `include_ocr` включает поиск по колонке `ocr_text` (OCR-текст появляется после T-014, см. ниже). `rel_path` из БД проверяется на нормальные компоненты (нельзя выйти за `root`), `remap_relocated` отклоняет небезопасные пути. `delete_index` вызывается при удалении папки из списка.
- OCR (T-014, T-030): `search::ocr::OcrTool::detect()` проверяет кандидатов по порядку: `<exe_dir>/ocr/tesseract.exe` (Unix: `<exe_dir>/ocr/tesseract`), затем `PATH`, затем стандартные каталоги Windows; `candidate_programs_from(exe_dir, path_entries, extra_roots)` — чистый помощник с тестами порядка/дедупликации. Для каждого кандидата `--version`/`--list-langs` с таймаутом 5 с; `IndexOptions.ocr_enabled/ocr_languages` хранятся в `meta`. `reindex` при `include_content && ocr_enabled` распознаёт только `Photo` (`tesseract <file> stdout -l <langs> --psm 3`, без shell, `CREATE_NO_WINDOW` на Windows), пишет текст в `files_fts.ocr_text`, состояния `ocr_ok`/`ocr_empty`/`ocr_error`; дедлайн 10 минут с первого фото, отмена/таймаут убивают процесс и сохраняют батчи (`IndexReport.ocr_timed_out`). `query` ищет `ocr_text` при `include_ocr=true` (FTS5 и on-the-fly для фото). `ocr_view.rs` форматирует статусы, контроллер детектит Tesseract при старте; «Настройки» управляют OCR и использованием OCR-текста, «Поиск» — чекбоксом `include_ocr`; смена OCR-настроек сбрасывает результаты поиска. Дизайн — [design/013-ocr.md](design/013-ocr.md). Прямые зависимости: `rusqlite 0.31.0` (bundled, SQLite с FTS5), `regex 1.13.2`, `encoding_rs 0.8.35`, `chardetng 1.0.0`, `quick-xml 0.39.4`, `zip 2.2.2` (deflate), `pdf-extract 0.7.12`; в `Cargo.lock` для MSRV 1.77 закреплены `time 0.3.36`, `rangemap 1.6.0`, `zopfli 0.8.1`. Бенчмарк: `cargo run --release -p sorter-core --example search_bench`.
- Безопасность UI и логирование (T-027): `ConfirmAction::{SelectPolicy, ResolveOverwrite, ExecuteOverwrite}` + `AppState.overwrite_confirmed` — модальное подтверждение при выборе политики `overwrite` (Sort/Settings), при `ask`-конфликте «Перезаписать» (одно/все, с путём цели) и при запуске плана с политикой `overwrite`; отмена не меняет политику/план/файлы, вытесненные файлы идут в `backups/`. `safety_view::is_outside_profile(path, home)`/`user_home_dir` (USERPROFILE/HOME) — янтарное предупреждение о возможных правах администратора в «Сортировке» и «Настройках» для разрешённой папки вне профиля; права не повышаются. `sorter-core/src/logging.rs`: `LogLevel` (`error`/`warn`/`info`/`debug`, порог из `advanced.log_level`), `<data>/logs/sorter.log`, ротация 1 МиБ → `.1`, однострочные записи, ошибки игнорируются; `log_event` в контроллере логирует запуск/конфиг/анализ/план/политику/конфликты/выполнение/откат/индексацию/поиск (без текста запроса)/дубликаты/автозапуск/смену уровня, без содержимого файлов и OCR-текста; UI «Общие» — выбор уровня и подсказка с путём. Дизайн — [design/016-safety-confirm-logging.md](design/016-safety-confirm-logging.md).
- Автозапуск/расписание (T-016): `autosort::parse_daily_schedule` (строго `daily@HH:MM`), `AutosortSelector::{All, Logon, Schedule}`, `run_autosort(config, paths, selector, cancel)` — проверка `PathGuard`, `ask→skip`, `resolve_path_warning(true)`, `build_plan` → `execute_plan` (обычный журнал/откат), подсчёт состояний, ошибки по папкам не останавливают остальные; `append_autosort_log` пишет `logs/autosort.log` с ротацией 1 МиБ и без имён файлов/содержимого. `AppConfig::validate` проверяет `autosort.schedule`. CLI: `sorter --autosort [--trigger logon | --schedule daily@HH:MM] [--portable]` (`headless.rs`) не создаёт окно и возвращает коды 0/1/2. `autostart.rs`: `desired_autostart` агрегирует включённые папки (logon + уникальные расписания), `sync_autostart` создаёт/обновляет/удаляет записи ОС и ведёт манифест `<data>/autostart.json`; Windows — `reg add/delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SorterAutosort` и `schtasks /Create|/Delete /TN SorterAutosort-HHMM /SC DAILY /ST HH:MM`; Linux — `~/.config/systemd/user/sorter-autosort.service` и `SorterAutosort-HHMM.service/.timer` + `systemctl --user`. UI «Настройки»: секция «Автозапуск и расписание» (чекбокс выключен по умолчанию, «При входе»/«По расписанию», поле `daily@ЧЧ:ММ` с ошибкой формата, подсказка, статус/ошибка синхронизации); синхронизация вызывается при включении/смене триггера/расписания, сбросе и удалении папки. `tempfile` уже был dev-зависимостью. Дизайн — [design/015-autostart.md](design/015-autostart.md).
- Дубликаты (T-015): `search::duplicates::find_duplicates(root, skip, cancel, progress)` рекурсивно обходит папку (без скрытых/системных/симлинков и каталога данных Sorter), группирует файлы по размеру > 0, хэширует SHA-256 (`fsutil::sha256_file`, чанки 1 МиБ) только размерные группы ≥ 2, считает `errors`/`cancelled`; `DuplicateReport::{to_csv,to_txt}` формируют отчёт с RFC 4180-экранированием. В приложении `duplicates_view.rs` строит строки таблицы (заголовки групп + файлы), сообщения/сводку, отображение строки → путь и пишет уникальный `sorter-duplicates-ГГГГММДД-ЧЧММСС[-N].csv|txt` с UTF-8 BOM через `create_new` в выбранную папку. Контроллер держит независимые состояния `dup_running/request_id/request_key/cancel/progress/report/has_run/display_limit/selected/last_click/error/result` и режим `search_duplicates_mode`; события `DuplicatesProgress`/`DuplicatesDone`; смена папки/сортировка/откат/удаление папки сбрасывают режим (отмена флагом), общая «Отмена» отменяет также индексацию/поиск. UI: переключатель `Поиск | Дубликаты`, кнопка «Найти дубликаты»/«Повторить поиск», прогресс `Сканирование…`/`done / total · файл`, карточка `Группы дубликатов (N)` (таблица `Группа / файл · Путь / SHA-256 · Размер`, по 300 строк + «Показать ещё»), выбор файла, «Открыть»/двойной клик/«Показать в папке»/«Копировать путь», «Экспорт CSV»/«Экспорт TXT», пустые состояния/ошибки/отмена. Ничего не удаляется и не перемещается. Дизайн — [design/014-duplicates.md](design/014-duplicates.md). Скриншот — `docs/assets/duplicates.png`. `tempfile` добавлен в dev-dependencies `sorter-app` (уже был в `Cargo.lock` как dev-зависимость ядра); новых пакетов нет.
- Вкладка «Поиск» (T-012): `sorter-app/src/search_view.rs` (разбор расширений/дат/размеров в КБ, статусы индекса, итоги обновления, сегментная подсветка первых двух объединённых диапазонов, типы). Контроллер держит независимые от `job` состояния статистики/индексации/поиска (`search_stats_loading` + ключ, `search_indexing` + ключ + `AtomicBool`, `search_running` + `request_id` + ключ + `AtomicBool`); при входе на вкладку/смене папки читается статистика, «Обновить индекс» запускает `reindex` с `IndexOptions` из настроек папки, «Найти»/Enter — `SearchQuery` с лимитом 500 (пустой индекс → подсказка обновить), on-the-fly поиск шлёт прогресс. Устаревшие события игнорируются по ключу/`request_id`; смена папки, сортировка и откат сбрасывают состояние поиска (сохраняя запрос/фильтры). «Показать ещё» сначала показывает следующие 300 из уже загруженных совпадений, затем дозапрашивает +500; после индексации выполненный поиск перезапускается. UI — вкладка в `app.slint` (селектор папки, «Обновить индекс»/«Отмена», поле запроса с `SearchField`, режимы/И-ИЛИ/regex/регистр, фильтры типа/расширений/дат/размера, отключённый OCR с причиной, статус/прогресс/ошибки, таблица 1124 px с подсветкой, действия «Открыть»/двойной клик/«Показать в папке»/«Копировать путь», «Показать ещё»). Скриншот — `docs/assets/search.png`; дизайн — [design/012-search-tab.md](design/012-search-tab.md).
- План: `ГГГГ/ММ/ДД/<тип>` для файлов и `ГГГГ/ММ/ДД/Папки` для папок; временные файлы следуют за постоянным; папки `YYYY` пропускаются как `DateFolder`.
- Журнал пишется до каждого перемещения (`moving` → действие → `moved`); `Journal::recover_running()` при старте сверяет `moving` с файловой системой. Откат проверяет `target_missing`, `source_exists`, `type_changed`, `modified_after_move` (размер и mtime; SHA-256 сохраняется и проверяется для переноса между томами).
- Данные приложения:
  - Windows: `%APPDATA%\Sorter\data` (`config.json`, `journal/`, `backups/`, `indexes/`, `logs/` — каталог зарезервирован под будущее логирование);
  - Linux: `~/.local/share/sorter/`;
  - portable-режим (`sorter.portable` рядом с exe или флаг `--portable` в `main.rs`): `<exe_dir>/sorter-data/`.
- Подробности: [design/001-architecture.md](design/001-architecture.md), [002-config-storage.md](design/002-config-storage.md), [003-safety-journal-undo.md](design/003-safety-journal-undo.md), [004-search-index.md](design/004-search-index.md), [005-file-types.md](design/005-file-types.md), [006-ui.md](design/006-ui.md), [010-overview-tab.md](design/010-overview-tab.md), [011-search-index.md](design/011-search-index.md), [012-search-tab.md](design/012-search-tab.md), [013-ocr.md](design/013-ocr.md), [014-duplicates.md](design/014-duplicates.md), [015-autostart.md](design/015-autostart.md), [016-safety-confirm-logging.md](design/016-safety-confirm-logging.md).

## Тестирование

- Только временные каталоги; никогда не используются реальные `Downloads`/`Documents`.
- Тесты `path_guard`/`scan`/`plan`/`execute`/`undo` создают временные каталоги в `target/test-tmp`, а не в `%TEMP%`: на Windows `%TEMP%` находится под `%LOCALAPPDATA%` и блокируется path guard.
- Тесты ядра — `cargo test -p sorter-core`; тесты приложения (i18n, журнал, настройки, обзор, поиск, дубликаты) — `cargo test -p sorter-app`. Поиск: `cargo test -p sorter-core search::` (извлечение текста, инкрементальный индекс, отмена/повреждение/версии, запросы/фильтры/лимиты/OCR-колонка, дубликаты), `cargo test -p sorter-app search` (разбор фильтров, подсветка, статусы, ошибки), `cargo test -p sorter-app duplicates` (форматирование, строки/выбор, экспорт без перезаписи), `cargo test -p sorter-app autostart` / `headless` (команды/юниты/манифест, аргументы CLI), `cargo test -p sorter-core autosort` (расписание, headless-проход, журнал/лог, отмена), `cargo test -p sorter-core logging` (уровни/ротация/однострочность), `cargo test -p sorter-app safety_view` (папка вне профиля).
- Бенчмарк поиска: `cargo run --release -p sorter-core --example search_bench` — создаёт 10 000 файлов (TXT/код/CSV/JSON/BIN/JPG/DOCX/XLSX/PDF/пустые) в `target/test-tmp/search-bench`, печатает время первичной/повторной индексации, размер индекса и время запросов, затем удаляет каталог. Результаты — в [STATUS.md](STATUS.md) и [design/011-search-index.md](design/011-search-index.md).
- UI проверялся автоматизацией (Win32-клики + скриншоты, portable-данные рядом с exe): сортировка (add → analyze → conflict rename → execute → result), кнопка «Обзор…» (открытие системного диалога, отмена), защита PATH в плане (подставной `PATH` с `...\Downloads\bin\sub`: предупреждение, «Выполнить» недоступна; «Игнорировать эти папки» → `bin` остался, остальное перемещено; «Сортировать всё равно» → предупреждение снято), «Обзор» (дерево и выбор дня, раскрытие года/месяца, хлебные крошки → новый день месяца, фильтр типов, выбор строки, «Копировать путь» → проверка буфера обмена, «Показать в папке» и «Открыть»/двойной клик → окно проводника открылось и было закрыто, «Открыть в проводнике», «Обновить» с новыми файлами и размерами, смена папки через выпадающий список, пустая папка и «Перейти к сортировке», отсутствующая папка → ошибка, пагинация 300 → 305, RU/EN), «Поиск» (пустой индекс → индексация с прогрессом `done / total · файл` и активной «Отменой» → статус `Индекс: N файлов · с текстом M · обновлён …`; запрос `Rust` → 2 результата с подсветкой; выбор строки, «Копировать путь» → проверка буфера, «Показать в папке» → проводник открыт/закрыт, «Открыть» → файл в Блокноте, окна закрыты; фильтр расширений `rs`, выпадающий тип, «Очистить», пустое состояние «Ничего не найдено»; regex: ошибка `([`, предупреждение о медленном поиске, `fn\s+main` → 1 результат; режим «Имя» → «совпадение в имени»; даты 2024 → 0, сегодня → 2, `abc` → ошибка валидации; пагинация 300 → 500 → 555 на 555 совпадениях; инкрементальное обновление +250 файлов и авто-перезапуск поиска; удаление файлов + обновление → индекс 6 файлов; RU/EN), фильтры (группы + ручные шаблоны, `.txt`/`*.txt` без дублей, «Все группы»/«Снять», файлы вне включения → «Прочее», исключения остаются на месте), «Настройки» (автосохранение шаблонов/лимитов, ошибка валидации, сброс, язык папок с предупреждением, Program Files заблокирована без обхода, удаление папки), «Журнал» (пустое состояние, детали, откат с подтверждением → частичный откат с причиной «файл изменён после перемещения», предупреждение о старой операции в Program Files и отсутствующем каталоге `PATH` вне Program Files), переключение RU/EN.
- OCR (T-014) проверялся UI-автоматизацией: `tesseract v5.4.0.20240606` + языки `rus, eng`, включение OCR в «Настройках», индексация фото, поиск `SORTER` по распознанному тексту, переключение чекбокса OCR, запрет через `include_ocr_in_content`, сброс результатов при смене OCR-настроек, RU/EN (подробности — в [STATUS.md](STATUS.md)).
- OCR-пакет (T-030) проверялся `scripts/package-ocr.ps1` и smoke в `target/test-tmp/t030` (после теста удалена): source.sha256 (29 файлов), strip 27 PE, manifest 57 файлов, автономный Tesseract с урезанным PATH (`--version`, `--list-langs` eng/rus без osd, OCR `SORTER`/`42`), отдельный OCR-zip, portable zip main/win7 с `ocr/`, установка с компонентом OCR и без (`/COMPONENTS=""`), чистое удаление; реальная Win7/VM и Linux — не проверялись (подробности — в [STATUS.md](STATUS.md)).
- Дубликаты (T-015) проверялись UI-автоматизацией (Windows 10, `SLINT_BACKEND=winit-software`, `--portable`): пустое состояние, поиск двух групп (3×22 Б и 2×24 Б, 5 файлов, 68 Б), выбор строки и «Копировать путь» → проверка буфера обмена, «Экспорт CSV»/«Экспорт TXT» через системный диалог выбора папки → файлы с UTF-8 BOM и корректными строками, состояние «дубликаты не найдены», переключение RU/EN, возврат в режим «Поиск»; файлы фикстуры остались на месте (подробности — в [STATUS.md](STATUS.md)).
- Перезапись/права/логирование (T-027) проверялись UI-автоматизацией (Windows 10, `--portable` на изолированной копии exe): предупреждение вне профиля в «Сортировке»/«Настройках»; подтверждение политики overwrite (отмена/согласие), `ask`-конфликта «Перезаписать» (отмена/согласие, backup) и запуска (отмена/согласие, backup); `logs/sorter.log` с INFO/DEBUG-событиями без текста запроса, payload и имён файлов; смена уровня на «Отладка»/«Только ошибки»/«Информация» в «Общих» и фильтрация INFO; RU/EN (подробности — в [STATUS.md](STATUS.md)).
- Автозапуск/расписание (T-016) проверялись UI-автоматизацией и CLI (Windows 10, `--portable` на изолированной копии exe): выключено по умолчанию; включение «При входе» → значение `HKCU\...\Run\SorterAutosort`, headless-проход с журналом/логом; переключение на «По расписанию» → задача `SorterAutosort-0300`; невалидное время → ошибка без изменения конфига; `daily@23:59` → задача `SorterAutosort-2359`; headless с неверным/верным временем; выключение удаляет запись Run/задачу и очищает манифест; RU/EN. Записи ОС и временные файлы после теста удалены; Linux/systemd и Win7 не проверялись (подробности — в [STATUS.md](STATUS.md)).
- Если GL-поверхность femtovg не захватывается скриншотом (удалённый сеанс/VM), для UI-автоматизации можно запустить приложение с переменной окружения `SLINT_BACKEND=winit-software` — используется встроенный software-renderer.
- Не покрыто/не проверено: реальный перенос между двумя томами, locked-файлы, длинные пути `\\?\`, Linux-прогон (включая systemd user автозапуска), Win7, реальная EXIF-дата фикстурой, hidden-атрибут Windows отдельным тестом, OCR PDF-сканов (нужен `pdftoppm`), недоступность Tesseract в UI (проверяется форматированием/тестами); см. [STATUS.md](STATUS.md).

## Состав репозитория

В git входит только проект: исходники, документация, скрипты сборки и лицензия. Локальные рабочие материалы и инструменты ассистента в репозиторий не входят и перечислены в `.gitignore`.

## Сборка релизов и совместимость

Дизайн упаковки — [design/017-packaging.md](design/017-packaging.md). Версия берётся из `[workspace.package] version` (`0.1.0`), иконка — `assets/icon.png`/`assets/icon.ico` (генерируется `python scripts/gen_icon.py`, Pillow нужен только для перегенерации). В `build.rs` Windows-сборки `rc.exe` из Windows SDK встраивает иконку и `VERSIONINFO` в `sorter.exe`; release-GUI собирается без консольного окна (`windows_subsystem = "windows"`). Новых Cargo-зависимостей для упаковки нет.

### Windows 10/11 x64

```powershell
# необязательный OCR-пакет (Tesseract 5.4.0.20240606, rus+eng; см. packaging/ocr/source.sha256)
powershell -ExecutionPolicy Bypass -File scripts\package-ocr.ps1
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

- `scripts/package-ocr.ps1` проверяет 29 исходных файлов Tesseract по `packaging/ocr/source.sha256` (26 DLL рекурсивных зависимостей + `tesseract.exe` + `tessdata_fast` `eng`/`rus`), удаляет debug-секции (`strip --strip-debug`, нужен GNU strip 2.28 — `STRIP`/PATH/`-StripPath`), копирует `packaging/ocr/NOTICE.txt`, `README.txt` и 26 файлов `licenses/`, пишет `dist/ocr/manifest.json` (SHA-256 всех файлов), проверяет автономный запуск с урезанным `PATH` и создаёт `dist/Sorter-OCR-5.4.0-windows-x64.zip` (папка `ocr/` верхнего уровня) + `dist/SHA256SUMS-ocr.txt`. `-TesseractDir`/`TESSERACT_DIR` задают исходный каталог; `-SkipZip` оставляет только `dist/ocr`.
- Собирает `cargo build --release --locked -p sorter-app` с `RUSTFLAGS=-C target-feature=+crt-static` (или `-SkipBuild`), создаёт `dist/Sorter-<версия>-windows-x64-portable/` и `.zip`: `sorter.exe` без зависимости от `VCRUNTIME140.dll`/UCRT, пустой маркер `sorter.portable`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`. Если существует `dist/ocr/tesseract.exe`, папка `ocr/` копируется в portable-каталог/zip, а установщику передаётся `/DHaveOcr=1`; иначе сборка идёт без OCR с предупреждением.
- Компилирует `packaging/windows/installer.iss` через Inno Setup 6 (`ISCC.exe`; ищется в `ISCC`, `PATH`, `%LOCALAPPDATA%\Programs\Inno Setup 6`, `Program Files (x86)\Inno Setup 6`, `Program Files\Inno Setup 6`; можно передать `-IsccPath`). Установщик `dist/Sorter-<версия>-windows-x64-setup.exe` ставит `sorter.exe`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt` (без маркера) в `{autopf}\Sorter` по умолчанию для текущего пользователя (`PrivilegesRequired=lowest`), с возможностью выбрать установку для всех пользователей при наличии прав. Языки мастера — русский/английский, ярлык в «Пуск», опциональный ярлык на рабочем столе, деинсталлятор. При `HaveOcr` появляется компонент `ocr` (RU/EN, по умолчанию выбран в типе `full`), устанавливающий `ocr/` в `{app}\ocr`; его можно снять в мастере. `ChangesEnvironment=no`, `ChangesAssociations=no`, автозапуск не создаётся; удаление программы не трогает `%APPDATA%\Sorter`.
- `-NoInstaller`/`-NoZip` — частичная сборка. Артефакты и `dist/SHA256SUMS.txt` создаются в `dist/` (игнорируется git).
- Inno Setup 6.7.4 — инструмент сборки, не входит в дистрибутив; аудит (источник, SHA-256, Authenticode, установка только для текущего пользователя) — в локальном `docs/extensions/T-017-inno-setup.md`. Установщики не подписаны Authenticode (сертификата нет), поэтому SmartScreen может предупреждать о неизвестном издателе.
- Проверка выполняется на временной установке в `target/test-tmp/...` (см. ниже) с удалением тестовых данных; реальные `Downloads`/`Documents` не используются.

### Windows 7 legacy

```powershell
rustup toolchain install 1.77.2 --profile minimal
powershell -ExecutionPolicy Bypass -File scripts\build-win7.ps1
```

- Скрипт создаёт изолированное дерево `target/win7-src/` (не меняет основной `Cargo.toml`/`Cargo.lock`), подменяет в `crates/sorter-app/Cargo.toml` версии `slint`/`slint-build` на `=1.9.2`, `rust-version = "1.77"` и `directories = "=5.0.1"` в `sorter-core`; использует закреплённый `packaging/win7/Cargo.lock`, собранный MSRV-совместимым резолвером Cargo для Rust 1.77.2; собирает с `RUSTFLAGS=-C target-feature=+crt-static` в `target/win7-target`.
- Артефакты: `dist/Sorter-<версия>-win7-x64-portable/` + `.zip` и `dist/Sorter-<версия>-win7-x64-setup.exe` (`MinVersion=6.1sp1`). Иконка/версия и установщик те же, что у основной сборки.
- `packaging/win7/Cargo.lock` обновляется только при изменении зависимостей: в staging-дереве запускается `cargo generate-lockfile` с `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback` (современный Cargo учитывает `rust-version = "1.77"`), затем lock копируется в `packaging/win7/`; часть крейтов без `rust-version` закреплена вручную (см. [packaging/win7/README.md](../packaging/win7/README.md)). Сборка проверяется `cargo +1.77.2 check/build`.
- Для совместимости с Windows 7 `folder_picker.rs` вызывает `CoTaskMemFree` напрямую из `ole32.dll` (а не через `windows-sys 0.61`, который импортирует `combase.dll`, отсутствующий в Win7). Проверено `dumpbin`: у legacy-exe нет импортов `combase.dll`, `VCRUNTIME140.dll` и `api-ms-win-crt-*`.
- **Проверка на реальной Windows 7 SP1/VM обязательна**; запуск legacy-exe на Windows 10 (GUI, headless, установка/удаление) не заменяет её. Статус фактической проверки фиксируется в [STATUS.md](STATUS.md).

### Linux x64

```bash
bash scripts/package-linux.sh
```

- На Linux собирает `cargo build --release --locked -p sorter-app`, создаёт `dist/Sorter-<версия>-linux-x64.tar.gz` (portable-каталог с `sorter`, `sorter.portable`, `README.txt`, `sorter.desktop`, `sorter.png`, `LICENSE`, `THIRD_PARTY_NOTICES.md`) и при наличии `dpkg-deb` — `dist/sorter_<версия>_amd64.deb` (`/usr/bin/sorter`, `.desktop`, иконка, документация; данные в `~/.local/share/sorter/`). `SKIP_BUILD=1` переиспользует готовый бинарник.
- Сборка/запуск на Linux выполняется в контейнере в рамках T-031; на Windows-хосте Linux-артефакты не собираются и не считаются проверенными.

### Сторонние уведомления

`python scripts/gen_third_party_notices.py` читает `cargo metadata --locked` и файлы лицензий крейтов, дедуплицирует тексты по SHA-256 и пишет `THIRD_PARTY_NOTICES.md` в корень. Файл закоммичен и включается во все дистрибутивы вместе с `LICENSE`; после обновления `Cargo.lock` его нужно перегенерировать. Скрипт использует только стандартную библиотеку Python 3.

### Совместимость

- **Windows 10/11 x64:** основная цель; проверено (Rust 1.100.1, Slint 1.19.1, статический CRT; установщик `MinVersion=10.0`).
- **Windows 7 SP1 x64:** отдельная legacy-сборка Rust 1.77.2 + Slint 1.9.2 + статический CRT; сборка и запуск на Windows 10 проверены, требуется проверка на реальной Win7/VM.
- **Linux x64:** tar.gz + `.deb`; сборка/тесты — в Linux-контейнере (T-031).
- **OCR:** артефакты T-030 включают опциональный OCR-пакет Tesseract 5.4.0 (`ocr/` в portable zip, компонент установщика; отдельный `Sorter-OCR-5.4.0-windows-x64.zip`); при отсутствии пакета используется установленный локально Tesseract, как в T-014. Полные third-party notices по Rust-зависимостям — `THIRD_PARTY_NOTICES.md`, по OCR-пакету — `packaging/ocr/NOTICE.txt` + `licenses/`, краткое описание — [THIRD_PARTY.md](THIRD_PARTY.md).

## Соглашения

- Код, идентификаторы и комментарии — по-английски; пользовательская документация и общение — по-русски.
- Только перемещение, без удаления пользовательских данных; тесты — только temp; безопасность важнее удобства.
- Перед изменениями ядра/безопасности — дизайн-документ и запись решения в design/ADR; после структурных изменений — обновить `docs/CODE_MAP.md`, `docs/STATUS.md` и `docs/ROADMAP.md`.

## Лицензия

Проект — **GPL-3.0-only** ([LICENSE](../LICENSE)). Сторонние компоненты: [THIRD_PARTY.md](THIRD_PARTY.md).
