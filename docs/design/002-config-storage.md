# 002. Конфигурация и хранилище

- Статус: accepted
- Дата: 2026-12-21
- Задачи: T-002, T-005

## Контекст и проблема

Настройки нужны на каждую выбранную родительскую папку; они должны переживать перезапуск, быть понятными и восстанавливаемыми после сбоя. Индекс и журнал не должны засорять сортируемые папки. Нужен переносимый режим.

## Требования и инварианты

- Общий конфиг приложения (JSON), настройки — по каноническому пути родительской папки.
- Автосохранение; атомарная запись; резервная копия последней валидной версии.
- При повреждении конфига приложение не падает: переименовывает повреждённый файл в `config.corrupt-<ts>.json` и стартует с дефолтами, показывая предупреждение.
- Неизвестные поля сохраняются? Нет: версия схемы строгая; неизвестные поля игнорируются при чтении, но не удаляются из файла? Проще: `#[serde(default)]`, неизвестные поля игнорируются; при записи теряются. Для прямой совместимости вперёд — хранить `extra`? Не нужно для v1; миграции по `version`.
- Portable-режим: если рядом с exe есть файл `sorter.portable` или передан `--portable`, данные хранятся в `<exe_dir>/sorter-data/`.

## Варианты и оценка

| Вариант | Плюсы | Минусы | Решение |
| --- | --- | --- | --- |
| Один JSON-конфиг в `%APPDATA%`/XDG | Просто, переносимо, видно | Один файл на всё | **выбран** |
| Отдельный JSON в каждой папке (`.sorter.json`) | Переносится с папкой | Мусор в сортируемых папках, конфликты, права | отклонён |
| SQLite для конфига | Транзакции | Сложнее править вручную, лишний файл | отклонён (SQLite — только индекс) |
| Реестр Windows / dconf | Нативно | Непереносимо, сложнее тесты | отклонён |

## Расположение данных

| Данные | Windows | Linux | Portable |
| --- | --- | --- | --- |
| Конфиг | `%APPDATA%\Sorter\data\config.json` | `~/.local/share/sorter/config.json` (XDG_DATA_HOME) | `<exe_dir>\sorter-data\config.json` |
| Журнал | `%APPDATA%\Sorter\data\journal\` | `~/.local/share/sorter/journal/` | `<exe_dir>\sorter-data\journal\` |
| Индексы | `%APPDATA%\Sorter\data\indexes\` | `~/.local/share/sorter/indexes/` | `<exe_dir>\sorter-data\indexes\` |
| Логи | `%APPDATA%\Sorter\data\logs\sorter.log` | `~/.local/share/sorter/logs/sorter.log` | `<exe_dir>\sorter-data\logs\` |
| Бэкапы перезаписи | `<data>/backups/<op_id>/` | то же | то же |

- Для Windows используется `directories::ProjectDirs::from("", "", "Sorter").data_dir()` → `%APPDATA%\Sorter\data`; для Linux — `~/.local/share/sorter`. Кэш/индекс можно вынести в `cache_dir` позже; в v1 — рядом с данными (проще бэкапить/переносить).
- Индекс: `indexes/<first16(sha256(canonical_path_lowercase_on_windows))>.sqlite` (+ `-wal`, `-shm`).
- Блокировка единственного экземпляра: `<data>/sorter.lock` (PID + время); при старте проверяется, жив ли процесс; stale-lock перезаписывается. (Реализация — `fsutil`/`paths`.)

## Схема `config.json` (version 2)

Версия 2 (T-023) добавила группы фильтров `include_groups` / `exclude_groups`; миграция v1→v2 выполняется в `AppConfig::normalize` (см. 008).

```jsonc
{
  "version": 2,
  "ui": {
    "language": "ru",                // ru | en — язык интерфейса
    "theme": "system",               // system | light | dark
    "software_renderer": false,      // запасной рендерер Slint
    "window": { "width": 1200, "height": 760, "maximized": false },
    "last_folder": "D:/Downloads",
    "last_tab": "sort"
  },
  "folders": {
    "D:/Downloads": {
      "date_source": "modified",     // modified | created | accessed | exif
      "conflict_policy": "ask",      // rename | skip | overwrite | ask
      "folder_language": "ru",       // ru | en — имена папок типов и «Папки»/«Folders»
      "include_hidden": false,       // всегда false в UI; поле для полноты/тестов
      "include_system": false,       // всегда false
      "include_globs": [],           // ручные шаблоны: ["*.pdf"]; ".txt" нормализуется в "*.txt"
      "exclude_globs": [],           // ручные шаблоны: ["*.iso", "temp_*"]
      "include_groups": ["photo", "video", "audio", "tables", "documents", "presentations", "pdf", "ebooks", "archives", "code", "executables", "fonts", "databases", "design", "three_d", "other"], // все группы по умолчанию
      "exclude_groups": [],          // выбранные группы для исключения
      "move_subfolders": true,       // вложенные папки → <дата>/Папки
      "type_overrides": {},          // { "ext": "type_id" } — переопределение классификации
      "search": {
        "index_content": true,
        "ocr_enabled": false,
        "ocr_languages": "rus+eng",
        "max_file_size_mb": 20,      // лимит извлечения текста/PDF/OOXML
        "max_text_kb": 256,          // лимит сохраняемого текста на файл
        "include_ocr_in_content": true
      },
      "autosort": {
        "enabled": false,
        "trigger": "logon",          // logon | schedule
        "schedule": "daily@03:00"    // формат уточняется в T-016
      }
    }
  },
  "indexes": {
    "rebuild_on_version_change": true
  },
  "advanced": {
    "log_level": "info",
    "keep_backups_days": 30
  }
}
```

### Правила

- **Ключ папки** — канонизированный абсолютный путь (Windows: `dunce::canonicalize` или `std::fs::canonicalize` + снятие `\\?\` для отображения; сравнение без учёта регистра на Windows, с учётом — на Linux). Хранить в конфиге в нормализованном виде с прямыми слешами? Нет: в JSON — как `PathBuf` (сериализуется строкой); для ключей используется `normalize_key()`.
- `date_source`: по умолчанию `modified`; `exif` применим только к фото; если EXIF нет — fallback на `modified` (отмечается в плане).
- `conflict_policy`: по умолчанию `ask` (безопасно); `overwrite` всегда требует подтверждения в UI и сохраняет вытесненный файл в backup.
- `folder_language`: по умолчанию `ru`; смена влияет только на новые перемещения; UI предупреждает, если в папке уже есть датированные подпапки с другим языком имён.
- `include_hidden`/`include_system` — не давать включать в UI (требование), оставить в схеме только для тестов/будущего; при чтении принудительно `false` в рабочем режиме.
- ~~`allow_program_files`~~: поле удалено в T-020 (Program Files и Program Files (x86) запрещены всегда, см. 007). Старые `config.json` с этим полем читаются: неизвестное поле игнорируется и исчезает при следующем сохранении.
- `include_groups`/`exclude_groups`: id файловых типов из `FileType::FILTER_GROUPS` (16 типов, без `folders`); хранятся уникальными в каноническом порядке; по умолчанию `include_groups` = все группы, `exclude_groups` = пусто. Ручные шаблоны и группы объединяются (OR), исключение приоритетнее включения; повторы удаляются при нормализации (см. 008).
- Миграция `version: 1 → 2`: если у папки `include_globs` пуст — `include_groups` = все группы (эквивалент прежнего «включение не фильтрует»), если непуст — `include_groups` пуст (сохраняется ручное ограничение); `exclude_groups` пуст. Новые папки и сброс настроек получают все группы.
- `type_overrides`: ключ — расширение без точки в нижнем регистре; значение — id типа из 005; неизвестный id → ошибка валидации (поле игнорируется с предупреждением).
- `autosort.enabled=false` по умолчанию; при `conflict_policy=ask` headless-режим трактует конфликты как `skip` (никогда не перезаписывает и не спрашивает).
- `advanced.log_level` (`error`/`warn`/`info`/`debug`, по умолчанию `info`) управляет порогом локального `logs/sorter.log` (T-027, [016-safety-confirm-logging.md](016-safety-confirm-logging.md)); выбор доступен в «Настройках» → «Общие» и сохраняется автоматически. `advanced.keep_backups_days` (1..=3650, по умолчанию 30) используется при старте для очистки устаревших каталогов/файлов в `<data>/backups/` (`backups::cleanup_old_backups`, T-028); поля в UI пока нет, значение задаётся в `config.json`.
- `autosort.schedule` — `daily@HH:MM` (24-часовой формат, строго две цифры; проверяется `AppConfig::validate`). `trigger`: `logon` или `schedule`; в headless-режиме (T-016, [015-autostart.md](015-autostart.md)) несколько папок агрегируются в один logon-запуск и по одному расписанию на уникальное время; записи ОС и манифест `autostart.json` создаются только при явном включении.

## Атомарная запись и восстановление

1. Сериализовать в `config.json.tmp` в том же каталоге.
2. `write_all` + `sync_all`.
3. Если `config.json` существует — скопировать в `config.json.bak` (или rename старого в `.bak`).
4. `rename(tmp, config.json)`; на Windows при необходимости `ReplaceFile`/повтор после удаления `.bak` (см. `fsutil::atomic_write`).
5. При ошибке — оставить старый файл, вернуть ошибку в UI.

При старте: если `config.json` не парсится — попытаться `config.json.bak`; если и он плох — переименовать повреждённый в `config.corrupt-<ts>.json`, создать дефолтный, показать предупреждение. Если `config.json` отсутствует, но `config.json.bak` валиден, конфигурация восстанавливается из него, файл `config.json` переписывается атомарно, а UI получает уведомление `ConfigNotice::RecoveredFromBackup` (T-028); отсутствие/повреждение и `.bak` при отсутствующем `config.json` — обычный первый запуск со значениями по умолчанию.

## Миграции

- `version` — целое. `migrate(value)` последовательно применяет миграции `1→2→…`; неизвестная будущая версия → ошибка с предложением сбросить/открыть вручную (не перезаписывать файл автоматически).
- Тесты: фикстуры v1, повреждённый JSON, отсутствующие поля, неизвестные поля, будущая версия.

## Настройки на папку: значения по умолчанию

| Поле | По умолчанию | Примечание |
| --- | --- | --- |
| `date_source` | `modified` | варианты в UI: изменён / создан / открыт / EXIF |
| `conflict_policy` | `ask` | в headless `ask` → `skip` |
| `folder_language` | `ru` | `ru`/`en` |
| `include_globs`/`exclude_globs` | `[]` | glob по имени файла/папки; регистронезависимо на Windows |
| `move_subfolders` | `true` | папки → `<дата>/Папки` |
| `search.index_content` | `true` | если false — только имена |
| `search.ocr_enabled` | `false` | отдельная опция, проверка Tesseract |
| `search.max_file_size_mb` | `20` | 1…512 |
| `search.max_text_kb` | `256` | 16…4096 |
| `autosort.enabled` | `false` | — |

## Валидация

- Пути: только абсолютные, канонизированные; папка должна существовать при добавлении; настройки несуществующей папки сохраняются (папка может вернуться), но помечаются в UI.
- Числа: диапазоны (см. таблицу); строки — лимиты длины; enum — строгое значение.
- Ошибки валидации → `CoreError::Config` с путём/полем; UI показывает понятное сообщение.

## План реализации и задачи

- T-005: `config.rs` + `paths.rs` + `fsutil::atomic_write` + тесты; UI-вкладка «Настройки» — T-013.
- T-016: `autosort` использует те же настройки; headless-режим не пишет в UI-поля.

## Тестирование и критерии приёмки

- Round-trip сериализации; дефолты; миграции; повреждённый/будущий конфиг; атомарная запись (эмуляция сбоя); portable-режим; нормализация ключей Windows/Linux (cfg-тесты); валидация диапазонов; `ask→skip` в headless.
- Все тесты — только во временных каталогах (`tempfile`), без записи в реальный `%APPDATA%`.
