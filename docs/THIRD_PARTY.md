# Сторонние компоненты и лицензии

Sorter распространяется под **GPL-3.0-only** (см. [LICENSE](../LICENSE)). Ниже перечислены сторонние компоненты, входящие в сборку приложения.

## Slint (UI)

- Пакет: `slint` / `slint-build` **1.19.1** (и `i-slint-*`), © SixtyFPS GmbH, <https://slint.dev>.
- Лицензирование: тройное — `GPL-3.0-only`, `Slint Royalty-free Desktop, Mobile and Web Applications License 2.0`, коммерческая.
- В Sorter Slint используется по варианту **GPL-3.0-only**: проект целиком распространяется под GPLv3, поэтому дополнительные требования Royalty-free-лицензии (виджет `AboutSlint` или бейдж «Made with Slint» на публичной странице) не применяются. Уведомления о лицензии и авторских правах в исходниках Slint сохраняются; исходники доступны на crates.io и <https://github.com/slint-ui/slint>.
- Для Win7 legacy-сборки (T-017, [design/017-packaging.md](design/017-packaging.md)) используется Slint 1.9.2 (MSRV 1.77) в отдельном staging-дереве; основная сборка остаётся на Slint 1.19.1.

## Rust-крейты

Полный набор зафиксирован в `Cargo.lock`. Основные зависимости: `chrono`, `directories`, `dunce`, `kamadak-exif`, `serde`, `serde_json`, `sha2`, `thiserror`, `uuid`, `tempfile`/`filetime` (dev; `tempfile` также подключён как dev-зависимость `sorter-app` для теста экспорта дубликатов — новых пакетов в `Cargo.lock` не добавлено). Для нативного диалога выбора папки на Windows используется `windows-sys 0.61.2` (© Microsoft Corporation, лицензия MIT OR Apache-2.0; официальные Win32-привязки, уже входившие в дерево зависимостей winit/Slint) — только для целевой платформы `cfg(windows)`. Для вкладки «Обзор» напрямую подключены `arboard 3.7.0` (© arboard contributors, MIT OR Apache-2.0; буфер обмена для «Копировать путь», уже входил в `Cargo.lock` как зависимость winit-бэкенда Slint, подключён с `default-features = false`) и `chrono` (уже используется ядром; форматирование даты изменения в локальном времени). Лицензии перечислены в метаданных соответствующих крейтов. Логирование T-027 (`logs/sorter.log`) и подтверждения/предупреждения перезаписи реализованы на существующих `std`/`chrono`/`serde_json`, без новых пакетов в `Cargo.lock`.

### Поиск и индекс (T-011)

Ядро поиска использует следующие закреплённые зависимости (полный список с транзитивными крейтами — в `Cargo.lock`):

- `rusqlite 0.31.0` и `libsqlite3-sys 0.28.0` (© The rusqlite Developers; MIT) с вкомпилированной SQLite (`bundled`, SQLite — public domain; FTS5 включён). SQLite компилируется C-компилятором при сборке.
- `regex 1.13.2` (© The Rust Project Developers; MIT OR Apache-2.0) — regex по имени и содержимому.
- `encoding_rs 0.8.35` (© Mozilla Foundation; Apache-2.0 OR MIT, а также BSD-3-Clause для части файлов) и `chardetng 1.0.0` (© Mozilla Foundation; Apache-2.0 OR MIT) — декодирование и автоопределение кодировок.
- `quick-xml 0.39.4` (© quick-xml contributors; MIT) и `zip 2.2.2` (© zip-rs contributors; MIT) — чтение DOCX/XLSX/PPTX (с `flate2`, `zopfli`, `crc32fast`, `indexmap` и др. транзитивными крейтами).
- `pdf-extract 0.7.12` (MIT) с транзитивными `lopdf 0.34.0` (MIT), `adobe-cmap-parser 0.4.1` (MIT), `postscript 0.14.1` (Apache-2.0/MIT), `type1-encoding-parser 0.1.1` (MIT), `pom 1.1.0` (MIT), `euclid 0.20.14` (MIT/Apache-2.0), `rangemap 1.6.0` (MIT/Apache-2.0), `time 0.3.36` (MIT OR Apache-2.0), `md-5 0.10.6` (MIT OR Apache-2.0), `unicode-normalization 0.1.26` (MIT OR Apache-2.0 AND Unicode-3.0) — извлечение текста из PDF.
- `zopfli 0.8.1` (Apache-2.0), `time 0.3.36` и `rangemap 1.6.0` закреплены в `Cargo.lock` в версиях, совместимых с MSRV ядра 1.77 (для Win7 legacy-сборки). Полный файл уведомлений для бинарных релизов — `THIRD_PARTY_NOTICES.md` в корне (генерируется `scripts/gen_third_party_notices.py` из `Cargo.lock`: 591 пакет, лицензии, авторы, репозитории и дедуплицированные тексты лицензий); он входит в portable-zip, установщик и Linux-пакеты вместе с `LICENSE`.

## Внешние программы (не входят в сборку)

- **Tesseract OCR 5.x** (© Tesseract OCR contributors, Apache-2.0; зависит от Leptonica, BSD-2-Clause) — **необязательная** внешняя программа для OCR (T-014). Sorter сначала ищет встроенный пакет `<exe_dir>/ocr/tesseract.exe` (Unix — `<exe_dir>/ocr/tesseract`), затем уже установленный локальный `tesseract` (PATH или стандартные каталоги Windows). Без Tesseract OCR-опции отключены с пояснением; на работу поиска и сортировки это не влияет.

## Необязательный OCR-пакет (T-030)

В дистрибутивы T-030 входит отделяемый OCR-пакет для Windows x64 (устанавливается компонентом `ocr` в `<install_dir>\ocr` или лежит в `ocr/` рядом с portable `sorter.exe`; отдельный zip — `Sorter-OCR-5.4.0-windows-x64.zip`). Состав: stripped `tesseract.exe` 5.4.0.20240606 + 26 DLL рекурсивных зависимостей + `tessdata_fast` `eng`/`rus` + 26 файлов лицензий + `NOTICE.txt` + `README.txt` + `manifest.json` (57 файлов, ~30,9 МБ; zip ~12,7 МБ). `PATH` и реестр не изменяются; удаление папки `ocr`/деинсталляция удаляет пакет.

Сторонние компоненты пакета (подробный перечень с файлами, версиями и ссылками на исходники — в `ocr/NOTICE.txt` внутри пакета и в `packaging/ocr/NOTICE.txt` репозитория):

- **Tesseract OCR 5.4.0.20240606** (`tesseract.exe`, `libtesseract-5.dll`) — Apache-2.0; `tessdata_fast` (`eng.traineddata`, `rus.traineddata`) — Apache-2.0 (SHA-256 совпадают с официальными файлами `tesseract-ocr/tessdata_fast`).
- **Leptonica 1.84.1** (`libleptonica-6.dll`) — BSD-2-Clause.
- **libarchive 3.7.4** — BSD-2-Clause; **libbz2 1.0.8** — bzip2 license; **libdeflate** — MIT; **Expat** — MIT; **giflib 5.2.1** — MIT; **libwebp 1.4.0** (`libwebp`, `libwebpmux`, `libsharpyuv`) — BSD-3-Clause; **libtiff 4.6.0** — libtiff license; **libpng 1.6.43** — PNG Reference Library License v2; **libjpeg-turbo 3.0.1** — IJG/BSD-3/zlib; **OpenJPEG 2.5.2** — BSD-2-Clause; **LERC** — Apache-2.0; **Zstandard 1.5.6** — BSD-3-Clause; **zlib 1.3.x** — zlib license; **LZ4 1.9.4** — BSD-2-Clause; **XZ Utils liblzma 5.6.2** — 0BSD; **libb2** — CC0-1.0.
- **OpenSSL 3.3.1** (`libcrypto-3-x64.dll`) — Apache-2.0.
- **MinGW-w64 runtime:** `libgcc_s_seh-1.dll`, `libstdc++-6.dll` — GPL-3.0-or-later WITH GCC Runtime Library Exception 3.1; `libwinpthread-1.dll` — MIT.
- **JBIG-KIT 2.1** (`libjbig-0.dll`) — GPL-2.0-or-later; **GNU libiconv 1.17** (`libiconv-2.dll`) — LGPL-2.1-or-later. Исходники доступны по ссылкам в `ocr/NOTICE.txt`.
- Модификация: у всех 27 PE-файлов удалены debug-секции (`strip --strip-debug`, GNU Binutils 2.28); исполняемый код не изменялся. SHA-256 исходных файлов Tesseract зафиксированы в `packaging/ocr/source.sha256`, итоговых файлов — в `ocr/manifest.json`.

Linux-пакеты `.deb` не включают Windows-пакет и используют `Recommends: tesseract-ocr, tesseract-ocr-rus, tesseract-ocr-eng`.
