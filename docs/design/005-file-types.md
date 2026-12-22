# 005. Типы файлов и правила классификации

- Статус: accepted
- Дата: 2026-12-21
- Задача: T-003 (часть T-002)
- Реализация: `sorter-core/src/classify.rs`, `folder_language` в `config.json`

## Правила

1. Расширение = часть имени после последней точки, приведённая к нижнему регистру; ведущая точка у dotfile не считается расширением (`Path::extension()`).
2. Сначала проверяются **именные правила** (файлы без расширения/особые имена), затем **таблица расширений**, затем `overrides` из настроек папки (`type_overrides`), затем `Прочее`.
   - Приоритет: `type_overrides` > именные правила > встроенная таблица > `Прочее`. (Пользователь может переопределить и особое имя, и расширение.)
3. Один extension → ровно один тип (таблица проверяется тестом на уникальность).
4. Составные расширения классифицируются по последнему: `.tar.gz` → `gz` → Архивы, `.d.ts` → `ts` → Код.
5. Скрытые/системные и временные файлы обрабатываются до классификации (см. 003): временный файл получает тип/дату постоянного.
6. Папки, лежащие в родительской, получают специальный тип `folders` → `<дата>/Папки` (или `Folders`).
7. Имя папки типа берётся из `folder_language` (по умолчанию `ru`). Смена языка влияет на новые перемещения; уже созданные папки не переименовываются.
8. Каталоги с именем ровно из 4 цифр (`YYYY`, например `2026`) в родительской папке считаются контейнерами дат Sorter и пропускаются сканером (`SkipReason::DateFolder`), чтобы повторная сортировка не перемещала их внутрь себя. Это ограничение действует и для пользовательской папки с таким именем.
9. **Фильтры и «Прочее» (T-021, T-023, см. 007–008):** фильтры состоят из ручных шаблонов (`include_globs`/`exclude_globs`, glob `*`/`?`, `.txt` понимается как `*.txt`) и групп типов (`include_groups`/`exclude_groups`, 16 файловых типов `FileType::FILTER_GROUPS`). Включение — OR выбранных групп и шаблонов; исключение — OR групп и шаблонов, оно приоритетнее включения. Файлы, не прошедшие включение (и не исключённые), получают тип `other` → `<дата>/Прочее` (`Other`). Пересечения «группа + шаблон» и повторы не дублируют обработку. Базовая настройка новой папки и сброс включают все группы. Временные файлы следуют за постоянным (в том числе в «Прочее»). Вложенные папки группами не фильтруются: вне ручного include-фильтра они пропускаются и в «Прочее» не попадают.

## Таблица типов

| ID | Папка RU (по умолчанию) | Папка EN | Что попадает |
| --- | --- | --- | --- |
| `photo` | Фото | Photos | Растровые изображения и RAW |
| `video` | Видео | Videos | Видеофайлы и DVD-структуры |
| `audio` | Аудио | Audio | Музыка, звук, MIDI |
| `tables` | Таблицы | Spreadsheets | Электронные таблицы и табличные данные |
| `documents` | Текстовые документы | Documents | Тексты, офисные документы, разметка, логи |
| `presentations` | Презентации | Presentations | Презентации и шаблоны |
| `pdf` | PDF | PDF | PDF/XPS |
| `ebooks` | Книги | Books | Электронные книги и комиксы |
| `archives` | Архивы | Archives | Архивы, пакеты, образы дисков |
| `code` | Код | Code | Исходники, скрипты, конфиги, разметка |
| `executables` | Программы | Programs | Исполняемые файлы, библиотеки, установщики |
| `fonts` | Шрифты | Fonts | Шрифты |
| `databases` | Базы данных | Databases | Файлы СУБД |
| `design` | Дизайн и графика | Design & graphics | Редакторы, вектор, CAD 2D |
| `three_d` | 3D | 3D | 3D-модели и CAD |
| `other` | Прочее | Other | Всё остальное (fallback) |
| `folders` | Папки | Folders | Вложенные папки (спец. тип) |

## Расширения по типам

### photo — Фото
`jpg, jpeg, jpe, jfif, png, apng, gif, bmp, dib, tif, tiff, webp, avif, heic, heif, hif, jxl, jp2, j2k, jpf, jpx, 3fr, ari, arw, bay, cr2, cr3, crw, dcr, dng, erf, fff, iiq, k25, kdc, mrw, nef, nrw, orf, pef, raf, raw, rw2, rwl, sr2, srw, srf, x3f`

### video — Видео
`mp4, m4v, mkv, avi, mov, qt, wmv, flv, f4v, webm, mpg, mpeg, mpe, m2v, mts, m2ts, 3gp, 3g2, ogv, vob, ifo, rm, rmvb, asf, divx, xvid, mxf, dv, m1v, m2p, hevc`

### audio — Аудио
`mp3, wav, wave, flac, aac, ogg, oga, opus, wma, m4a, m4b, m4r, aiff, aif, aifc, alac, ape, wv, mpc, tta, dsf, dff, mid, midi, amr, ac3, dts, mka, au, snd, ra, ram`

### tables — Таблицы
`xls, xlsx, xlsm, xlsb, xlt, xltx, xltm, ods, ots, csv, tsv, numbers, et, ett, fods, gnumeric, prn, dif, slk, parquet, avro, orc`

### documents — Текстовые документы
`doc, docx, docm, dot, dotx, dotm, rtf, odt, ott, txt, text, md, markdown, rst, tex, latex, pages, wps, wpt, log, nfo`

### presentations — Презентации
`ppt, pptx, pptm, pps, ppsx, ppsm, pot, potx, potm, odp, otp, key, dps, dpt`

### pdf — PDF
`pdf, xps, oxps`

### ebooks — Книги
`epub, mobi, azw, azw3, kf8, fb2, fbz, ibooks, lit, prc, cbz, cbr, cb7, cbt, cba, djvu, djv`

### archives — Архивы
`zip, zipx, rar, r00, 7z, tar, gz, tgz, bz2, tbz, tbz2, xz, txz, lz, lzma, zst, zstd, cab, arj, lzh, lha, ace, cpio, z, iso, img, wim, esd, jar, war, ear, apk, xapk, ipa, deb, rpm, pkg, dmg, vhd, vhdx, vmdk`

### code — Код
`rs, py, pyw, pyi, js, mjs, cjs, ts, tsx, jsx, c, h, cc, cpp, cxx, hpp, hh, hxx, cs, java, kt, kts, go, rb, php, phtml, swift, m, mm, scala, sc, clj, cljs, ex, exs, erl, hrl, hs, lua, pl, pm, r, jl, dart, groovy, gradle, vue, svelte, astro, html, htm, xhtml, css, scss, sass, less, styl, json, jsonc, json5, xml, xsl, xslt, xsd, yaml, yml, toml, ini, cfg, conf, properties, sql, graphql, gql, proto, thrift, avsc, sh, bash, zsh, fish, bat, cmd, ps1, psm1, psd1, vbs, vbe, awk, sed, ipynb, reg, lock, cmake, mk, make, diff, patch, asm, s, vb, vba`

### executables — Программы
`exe, com, msi, msix, msixbundle, appx, appxbundle, msp, scr, cpl, msc, sys, dll, ocx, drv, so, dylib, efi, bin, run, appimage, a, lib, o, class, pyc, pyo, wasm, elf, ko`

### fonts — Шрифты
`ttf, ttc, otf, otc, woff, woff2, eot, pfb, pfm, afm, fon, fnt, bdf, pcf, psf, dfont, suit`

### databases — Базы данных
`db, db3, sqlite, sqlite3, sqlitedb, s3db, sl3, mdb, accdb, accde, accdr, accdt, dbf, frm, ibd, myd, myi, mdf, ldf, ndf, realm, mdbx, duckdb`

### design — Дизайн и графика
`psd, psb, ai, eps, epsf, indd, indt, idml, cdr, cdrx, cmx, sketch, fig, xd, xcf, afdesign, afphoto, afpub, kra, ora, clip, sai, sai2, svg, svgz, ico, cur, ani, icns, dwg, dxf, dgn, cgm, wmf, emf`

### three_d — 3D
`stl, obj, fbx, 3ds, 3mf, blend, dae, gltf, glb, ply, off, amf, step, stp, iges, igs, max, ma, mb, c4d, lwo, lws, skp, usd, usda, usdc, usdz, abc, x3d, x3db, wrl, vrml, 3dm, f3d, sldprt, sldasm, slddrw, ipt, iam, idw, catpart, catproduct, catdrawing`

### other — Прочее
Всё, что не подошло: неизвестные расширения, файлы без расширения (кроме именных правил), `lnk`, `url`, `desktop`, `torrent`, `ics`, `vcf`, `eml`, `msg`, `bak`, `old`, `dat`, `dmp`, `mdmp`, `pak`, `rom`, `sav` и т.п.

## Именные правила (без расширения / особые имена)

- **Код:** `dockerfile`, `containerfile`, `makefile`, `gnumakefile`, `cmakelists.txt`, `justfile`, `rakefile`, `gemfile`, `podfile`, `vagrantfile`, `procfile`, `brewfile`, `.gitignore`, `.gitattributes`, `.gitmodules`, `.editorconfig`, `.env`, `.npmrc`, `.yarnrc`, `.prettierrc`, `.eslintrc`, `.babelrc`, `.dockerignore`, `.gitkeep` (пустой маркер; можно `other`, решено — `code`).
- **Системные имена (исключаются до классификации):** `thumbs.db`, `desktop.ini`, `$recycle.bin`, `system volume information` (на Linux — по точному имени; на Windows скрытые/системные ловятся атрибутами).

## Неоднозначные случаи

| Расширение | Решение | Почему |
| --- | --- | --- |
| `.ts` | `code` (TypeScript) | Встречается гораздо чаще, чем MPEG-TS; транспортные потоки — `.m2ts`, `.mts` |
| `.m` | `code` | Objective-C / MATLAB / Mathematica — всё код |
| `.r` | `code` | R; на Windows регистр неразличим |
| `.pl`, `.pm` | `code` | Perl; `.pm` также может быть иным, но редко |
| `.svg` | `design` | Векторная графика/дизайн, а не фото |
| `.ico`, `.icns`, `.cur`, `.ani` | `design` | Иконки/курсоры — графика |
| `.eps` | `design` | Векторный дизайн, не PDF-документ |
| `.dwg`, `.dxf` | `design` | 2D CAD; 3D CAD (`step`, `ipt`, …) — в `three_d` |
| `.djvu`, `.djv` | `ebooks` | Сканы книг |
| `.iso`, `.img`, `.wim`, `.esd`, `.vhd(x)`, `.vmdk` | `archives` | Образы/контейнеры |
| `.jar`, `.war`, `.ear`, `.apk`, `.ipa`, `.deb`, `.rpm`, `.pkg`, `.dmg` | `archives` | Пакеты/архивы; не исполняемые напрямую в нашей классификации |
| `.bin` | `executables` | Бинарники; `.dat` — `other` |
| `.parquet`, `.avro`, `.orc` | `tables` | Табличные данные |
| `.log`, `.nfo` | `documents` | Текстовые |
| `.csv`, `.tsv` | `tables` | Табличные данные |
| `.tex`, `.latex` | `documents` | Исходники документов, не «код» |
| `.reg` | `code` | Скрипт/конфиг реестра |
| `.lock` | `code` | Файлы блокировок зависимостей (Cargo.lock и т.п.) |
| `.tmp`, `.temp`, `.part`, `.crdownload`, `.download`, `.opdownload` | не классифицируются | Временные: только вместе с постоянным, иначе пропуск |
| `.lnk`, `.url`, `.desktop` | `other` | Ярлыки |
| без расширения | `other` (кроме именных правил) | — |

## Переопределения пользователя

- `type_overrides` в настройках папки: `{ "ext": "type_id" }`, например `{ "ts": "video", "svg": "photo" }`.
- Валидация: `ext` — без точки, нижний регистр; `type_id` — из таблицы (кроме `folders`); неизвестные значения игнорируются с предупреждением в UI.
- Переопределение действует и на уже существующие файлы при следующем анализе; на уже перемещённые не влияет.

## План реализации (T-003 → код в T-006)

- `FileType` enum (17 значений) + `id()`, `folder_name(FolderLanguage)`.
- Статическая таблица `EXT_TABLE: &[(&str, FileType)]`, отсортированная; бинарный поиск; тест на уникальность/сортировку.
- `NAME_RULES`, `classify(path, overrides)`.
- Тесты: все расширения из документа присутствуют; нет дублей; неоднозначности; именные правила; overrides; fallback `other`; регистр; dotfiles.
- Папки: `folders` → `<folders_folder>` (RU «Папки» / EN «Folders»).

## Критерии приёмки

- Таблица выше реализована 1:1; тесты подтверждают отсутствие пересечений расширений.
- Классификация не зависит от ОС (кроме регистронезависимости имён на Windows при сопоставлении).
- Смена `folder_language` меняет имена только для новых перемещений; UI предупреждает о смешении языков в одной папке.
