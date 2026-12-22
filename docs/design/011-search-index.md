# 011. Индекс и поиск по имени и содержимому (ядро)

- Статус: accepted
- Дата: 2026-12-22
- Задачи: T-011 (развитие T-002, T-004 поиска; UI — T-012, OCR — T-014)
- Опора: [004-search-index.md](004-search-index.md)

## Контекст и проблема

Нужно быстро искать по сохранённой родительской папке (до ~10 000 файлов) по имени и/или содержимому: несколько слов (И/ИЛИ), regex, учёт регистра, фильтры по типу/расширению/дате/размеру, автоопределение UTF-8/UTF-16/CP1251, извлечение текста из TXT/кода/PDF/DOCX/XLSX. Индекс хранится в каталоге данных приложения, не в сортируемой папке; поиск и индексация только читают пользовательские файлы. T-011 реализует ядро (`sorter-core`); вкладка «Поиск» и фоновые задачи UI — T-012, OCR — T-014.

## Требования и инварианты

- Индекс — SQLite FTS5 в `<data>/indexes/<sha256(path_key)>.sqlite`; один индекс на родительскую папку.
- Индексация и поиск только читают файлы; никаких перемещений/удалений. Каталог данных Sorter никогда не индексируется (даже если он вложен в индексируемую папку).
- Симлинки, скрытые и системные файлы/папки пропускаются; обход рекурсивный (в отличие от сортировки, поиск смотрит все подпапки).
- Инкрементальность: файл с теми же `rel_path`, именем, расширением, типом, размером и mtime не переизвлекается. Изменённые и новые файлы переизвлекаются; исчезнувшие удаляются только после полного скана.
- Отмена проверяется между файлами; уже записанные батчи сохраняются, `last_indexed_at` не обновляется, исчезнувшие файлы не удаляются.
- Ошибка извлечения по одному файлу не прерывает индексацию: она сохраняется в `content_error` и `content_state=error`.
- Лимиты: файл больше `max_file_size_mb` (по умолчанию 20) → `too_big`; текст обрезается до `max_text_kb` (256) по границе UTF-8; OOXML-архивы: ≤ 10 000 записей и ≤ 50 МБ распакованных данных на проход, одна XML-часть ≤ 20 МБ.
- Поиск: режимы имя / содержимое / оба; слова через пробел, И (AND) или ИЛИ (OR); regex; учёт регистра; фильтры по типу, расширению (регистр и точка не важны), дате (локальные даты, включительно), размеру; `limit` (по умолчанию 500, `0` — без ограничения); пустой запрос → пустой результат; некорректный regex → `CoreError::InvalidInput`.
- OCR-текст (`files_fts.ocr_text`) ищется только при `include_ocr = true`; до T-014 колонка пуста.
- Логи не содержат текста файлов и поисковых запросов; индекс не передаётся по сети.

## Варианты и оценка

| Вариант | Плюсы | Минусы | Решение |
| --- | --- | --- | --- |
| Поиск «на лету» без индекса | Нет лишних файлов | Медленно по содержимому 10k при каждом запросе | отклонён как основной; используется для regex/регистра по содержимому |
| Tantivy | Полнотекст, ранжирование | Тяжелее по памяти/сборке/размеру, отдельный формат | отклонён |
| SQLite FTS5 (`rusqlite` 0.31.0, `bundled`) | Один файл, WAL, транзакции, FTS5 есть в bundled-сборке; проверено | Нет regex/case-sensitive в FTS5 — решается on-the-fly | **выбран** |
| Свой инвертированный индекс | Контроль | Долго писать/сопровождать | отклонён |
| Имя и regex — в SQL через `LIKE`/`REGEXP` | Один проход SQL | Нет Unicode-регистра для кириллицы, regex в SQLite недоступен без расширений | отклонён |
| Имя и regex/регистр — в Rust, обычный текст — FTS5 | Корректный Unicode-регистр, regex, быстро для 10k | Два пути сопоставления | **выбран** |
| PDF: `lopdf` вручную / `pdf-extract` | `pdf-extract` уже умеет шрифты/CMap/текст | Тянет транзитивные крейты; может паниковать на битых PDF | **выбран** с `catch_unwind` и `content_state=error` |
| DOCX/XLSX/PPTX: `zip` + `quick-xml` | Без Office/COM, кроссплатформенно, контроль лимитов | Нужен разбор XML-частей | **выбран** |
| Кодировки: только `chardetng` | Готовый детектор | Для короткого CP1251 может ошибочно выбрать CJK | дополнен эвристикой CP1251 |
| Параллельный on-the-fly (`rayon`) | Быстрее | `rayon` 1.12 требует Rust 1.80 (> MSRV ядра 1.77), сложнее отмена/прогресс | отклонён в v1 (последовательно, с прогрессом/отменой) |

## Выбранное решение

### Зависимости (закреплены в `sorter-core/Cargo.toml`)

`rusqlite = "=0.31.0"` (`bundled` → `libsqlite3-sys 0.28.0`, SQLite с `SQLITE_ENABLE_FTS5`), `regex = "=1.13.2"`, `encoding_rs = "=0.8.35"`, `chardetng = "=1.0.0"`, `quick-xml = "=0.39.4"` (без default features), `zip = "=2.2.2"` (`default-features = false`, `features = ["deflate"]`), `pdf-extract = "=0.7.12"`. В `Cargo.lock` для совместимости с будущей legacy-сборкой (Rust 1.77) закреплены `time 0.3.36`, `rangemap 1.6.0`, `zopfli 0.8.1` (транзитивные зависимости). Аудит — в `docs/extensions/EXTENSIONS_AUDIT.md`, лицензии — в `docs/THIRD_PARTY.md`.

### Модуль `sorter-core/src/search/`

- `extract.rs`:
  - `ContentState { Ok, Disabled, Skipped, TooBig, Binary, Error, OcrOk, OcrError }` (строки `ok`, `disabled`, `skipped`, `too_big`, `binary`, `error`, `ocr_ok`, `ocr_error`);
  - `extract_text(path, file_type, size, max_file_size_bytes, max_text_bytes) -> ExtractedText { state, text, error }`;
  - кодировки: BOM UTF-8/UTF-16LE/BE → UTF-8 → UTF-16 без BOM (NUL только на одной позиции пары) → NUL-байты = binary → CP1251-эвристика (доля байтов `0xC0..=0xFF`/`0xA8`/`0xB8` среди не-ASCII ≥ 60% и мало управляющих) → `chardetng` (ISO-2022-JP запрещён, UTF-8 разрешён); переводы строк `\r\n`/`\r` → `\n`, обрезка по границе символа;
  - простой текст: `Documents` (`txt/text/md/markdown/rst/tex/latex/log/nfo`), весь `Code`, `Tables` (`csv/tsv`), `Design` (`svg`);
  - PDF: `pdf_extract::extract_text` под `catch_unwind`; пустой текст → `skipped`, ошибка/паника → `error`;
  - DOCX (`docx/docm/dotx/dotm`): `word/document.xml` + `word/header*.xml` + `word/footer*.xml`, текст `<w:t>`, конец абзаца → `\n`, ячейка → `\t`, сущности (`Event::GeneralRef`) раскрываются;
  - XLSX (`xlsx/xlsm/xltx/xltm`): `xl/sharedStrings.xml` (`<si>`/`<t>`, фонетика `<rPh>` пропускается), листы `xl/worksheets/sheet*.xml`: `t="s"` (shared), `t="inlineStr"`, `t="b"` → `TRUE/FALSE`, `t="str"`, числа; ячейки через `\t`, строки через `\n`;
  - PPTX (`pptx/pptm/ppsx/ppsm/potx/potm`): `ppt/slides/slide*.xml`, текст `<a:t>`;
  - zip-лимиты: число записей, размер одной XML-части и суммарный распакованный объём; ошибки контейнеров → `error`.
- `index.rs`:
  - `SearchIndex::open(data_paths, root)` — путь `<data>/indexes/<16 hex sha256(path_key)>.sqlite`; `PRAGMA journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5s`; при повреждённом файле (`DatabaseCorrupt`/`NotADatabase`/«not a database»/«malformed») файл и `-wal`/`-shm` удаляются и индекс создаётся заново; при несовпадении `schema_version`/`indexer_version` таблицы пересоздаются;
  - схема: `meta(key, value)`, `files(id, rel_path UNIQUE, name, ext, kind, size, mtime, ctime, content_state, content_error, indexed_at)` + индексы по `kind/ext/mtime/size`, `files_fts(name, content, ocr_text)` FTS5 `unicode61 remove_diacritics 2`; `files_fts.rowid = files.id`;
  - `reindex(&IndexOptions { include_content, max_file_size_mb, max_text_kb }, &AtomicBool, progress)`:
    - обход `root` рекурсивно, без симлинков/скрытых/системных, с пропуском каталога данных Sorter;
    - решение по файлу: новый/изменённый → извлечь (или `disabled`, если контент отключён); тот же размер+mtime+имя+тип+расширение → не трогать; `disabled` при включении контента → извлечь; `too_big` при увеличении лимита → извлечь; `ok` при уменьшении лимита → `too_big`; отключение контента → `disabled` и очистка FTS;
    - обновления копятся батчами по 100 и пишутся одной транзакцией (`UPDATE/INSERT files`, `DELETE+INSERT files_fts`), извлечение идёт вне транзакции;
    - отмена между файлами; после полного скана удаляются строки исчезнувших `rel_path` и обновляется `last_indexed_at`; опции сохраняются в `meta` (`include_content`, `max_file_size_mb`, `max_text_kb`), `root_path` пишется при открытии;
  - `IndexReport { total_files, added_or_updated, extracted, unchanged, removed, errors, cancelled, elapsed_ms }`, `IndexProgress { done, total, current }`, `IndexStats { root, files, with_content, last_indexed_at }`;
  - `remap_relocated(&[(old_rel, new_rel)])` — обновляет `rel_path/name/ext/kind` и `files_fts.name` без переизвлечения (для будущей интеграции после сортировки); конфликт с существующей записью пропускается; `clear()`, `delete_index()`, `search_index_path()`.
- `query.rs`:
  - `SearchQuery { text, mode, match_mode, regex, case_sensitive, include_ocr, kinds, extensions, date_from, date_to, min_size, max_size, limit }` + `Default` (`Both`, `All`, `limit = 500`);
  - `SearchMode { Name, Content, Both }`, `MatchMode { All, Any }`, `MatchRange { start, end }` (байтовые смещения UTF-8), `SearchHit { rel_path, path, name, kind, ext, size, mtime, content_state, matched_name, matched_content, name_ranges, snippet, snippet_ranges }`, `SearchResults { hits, total_matches, truncated }`, `SearchProgress { done, total, current }`;
  - фильтры метаданных — SQL по `files` (`kind IN`, `ext IN`, `mtime` в локальных полуночных границах `[from, to+1 день)`, `size`), кандидаты в порядке `rel_path`;
  - имя — в Rust: regex (`RegexBuilder::case_insensitive(!case_sensitive)`) или слова (подстрока; регистронезависимо через `to_lowercase`, регистрозависимо по исходной строке; AND/OR), диапазоны совпадений для подсветки;
  - содержимое без regex и без учёта регистра — FTS5: термы в кавычках (кавычки удваиваются), `AND`/`OR`, фильтр колонок `content : (...)` или `{content ocr_text} : (...)`; `ORDER BY bm25(files_fts), f.rel_path`; сниппет `snippet(files_fts, -1, '', '', '…', 16)`; совпадения объединяются с найденными по имени (OR по id);
  - regex или регистрозависимость по содержимому — on-the-fly: для каждого кандидата `extract_text` с сохранёнными лимитами, прогресс по файлам и отмена (`CoreError::Cancelled`), сопоставление в Rust, сниппет ±60/120 байт вокруг первого совпадения с диапазонами;
  - пагинация: `total_matches` до `limit`, `truncated = total_matches > limit`; `limit = 0` — без ограничения.

### Бенчмарк

`crates/sorter-core/examples/search_bench.rs` создаёт 10 000 файлов в `target/test-tmp/search-bench` (7 000 TXT, 1 500 кода/CSV/JSON, 800 BIN, 200 JPG-заглушек, 200 DOCX, 100 XLSX, 100 PDF, 100 пустых) и удаляет каталог после прогона. Команда: `cargo run --release -p sorter-core --example search_bench`.

Результат (Windows 10 x64, Rust 1.100.1, release, диск: `target/test-tmp`):

| Операция | Время |
| --- | --- |
| Первичная индексация 10 000 файлов (8 900 с текстом, 0 ошибок) | **5 549 мс** |
| Повторная индексация без изменений | **160 мс** |
| Индекс: SQLite + WAL / после закрытия | 11,8 МБ / 7,2 МБ |
| Поиск по имени (`file-00123`) | **25 мс** (1 совпадение) |
| Поиск по имени regex (`^file-0012[0-9]\.txt$`) | **14 мс** (10) |
| FTS по содержимому (`needle`) | **26 мс** (540 совпадений, 500 возвращено) |
| FTS AND (`needle report`) | **28 мс** (504) |
| FTS OR (`needle редкоеслово`) | **28 мс** (554) |
| Имя + содержимое (`needle`) | **32 мс** (540) |
| Regex по содержимому on-the-fly (`needle\s+token`) | **902 мс** (440; 10 000 прогресс-вызовов) |
| Регистрозависимый поиск по содержимому on-the-fly (`needle`) | **698 мс** (540) |

Цели из 004 (`< 50 мс` имя, `< 200 мс` FTS) выполнены с запасом; on-the-fly занимает ~0.7–0.9 с на 10k файлов, отменяется и показывает прогресс.

## Тестирование и критерии приёмки

- `extract.rs` (9 тестов): простой текст/код/CSV, UTF-8 BOM, UTF-16LE/BE с BOM и без, CP1251, бинарные/пустые/слишком большие/неподдерживаемые файлы, обрезка по границе символа, DOCX (текст, таблицы, колонтитулы, сущности), XLSX (shared/inline/boolean/string/числа/пустые ячейки), PPTX, битые контейнеры и битый PDF без паник, минимальный PDF (текст извлекается).
- `index.rs` (8 тестов): инкрементальный reindex (без изменений/изменение/удаление), скрытые/системные пропускаются, переключение `include_content`, лимит размера и его повышение, отмена (батчи сохраняются, исчезнувшие не удаляются, `last_indexed_at` не меняется), восстановление после повреждения файла, пересоздание при смене `indexer_version`, `remap_relocated` (включая конфликт), прогресс/meta, каталог данных Sorter внутри root не индексируется.
- `query.rs` (11 тестов): пустой запрос и некорректный regex, имя (регистр кириллицы, regex, диапазоны), FTS содержимого (AND/OR, сниппеты, регистр кириллицы), режим «оба», on-the-fly regex и регистрозависимость (AND/OR, сниппеты, прогресс), фильтры типа/расширения/размера/даты, лимит/`truncated`, отмена поиска, расположение индекса/статистика/очистка, `include_ocr` (OCR-колонка ищется только при включённом флаге), проверка классификатора для фикстур.
- Бенчмарк 10 000 файлов — результаты выше.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — зелёные (см. `docs/STATUS.md`).

## Ограничения и открытые вопросы

- Вкладка «Поиск» (T-012) ещё не реализована: ядро готово, UI-интеграция (выбор папки, индексация в фоне, прогресс/отмена, результаты, подсветка, открытие/показ в папке/копирование пути, «Показать ещё», OCR-чекбокс, дубликаты) — следующая задача. `remap_relocated` пока не вызывается из UI после сортировки; до интеграции индекс обновится инкрементально (перемещённые файлы будут переизвлечены).
- OCR (T-014) не реализован; колонка `ocr_text` и флаг `include_ocr` подготовлены и покрыты тестом с синтетическим OCR-текстом.
- On-the-fly поиск последовательный (без rayon) — ~0.7–0.9 с на 10k файлов в бенчмарке; для больших PDF/архивов может быть медленнее, есть прогресс/отмена и предупреждение в UI (T-012).
- `pdf-extract` может не извлечь текст из сложных/сканированных PDF (без текстового слоя) — такие файлы дадут `skipped` или `error`; OCR PDF — T-014 (best-effort).
- Эвристика CP1251 намеренно предпочитает windows-1251 для не-UTF-8 текста с преобладанием кириллических байтов; другие однобайтовые кириллические кодировки (KOI8-R) не поддерживаются отдельно.
- Реальный перенос GUI на Linux и сборка legacy Win7 не проверялись; для bundled SQLite на Windows нужен C-компилятор (MSVC cl.exe) — см. `docs/DEVELOPMENT.md`.
