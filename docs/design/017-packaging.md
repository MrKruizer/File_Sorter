# 017. Упаковка, установщик, portable-режим, Win7 legacy и Linux

- Статус: accepted
- Дата: 2026-12-23
- Задачи: T-017 (развитие T-004, T-016, T-027; зависит от T-004; проверка Linux выделена в T-031)
- Опора: [001-architecture.md](001-architecture.md), [002-config-storage.md](002-config-storage.md), [015-autostart.md](015-autostart.md), [016-safety-confirm-logging.md](016-safety-confirm-logging.md), [REQUIREMENTS.md](../REQUIREMENTS.md)

## Контекст и проблема

Приложение собирается как `sorter.exe` (Windows MSVC) / `sorter` (Linux), но до T-017 нет:

- воспроизводимого релизного артефакта: установщика Windows и portable-пакета;
- иконки приложения (окно, exe, установщик, Linux `.desktop`) и версии в метаданных PE;
- отдельной Win7 legacy-сборки (Rust 1.77.2 + Slint 1.9.2) — основная сборка требует Rust 1.95 и Windows 10+;
- Linux-пакета и инструкций сборки;
- полного файла сторонних уведомлений для бинарного дистрибутива (GPLv3 + лицензии крейтов).

Требования: только перемещение файлов, отсутствие сети/телеметрии, portable-режим (`sorter.portable` или `--portable`), автозапуск только по явному согласию, никаких изменений `PATH`/реестра при установке, сохранение данных пользователя при удалении программы.

## Требования и инварианты

- Версия берётся из `[workspace.package] version` (`0.1.0` на момент T-017) и попадает в название артефактов, `VERSIONINFO` PE, установщик, `About` и `README.txt`.
- Иконка одна для всех платформ и мест: `assets/icon.png` (256×256, окно Slint, Linux) и `assets/icon.ico` (16…256, PE-ресурс и установщик). Исходник иконки генерируется `scripts/gen_icon.py` (Pillow нужен только для перегенерации; готовые файлы лежат в репозитории).
- Windows-сборка (основная): `cargo build --release --locked -p sorter-app` со статическим CRT (`RUSTFLAGS=-C target-feature=+crt-static`) → `target/release/sorter.exe` без зависимости от `VCRUNTIME140.dll`/UCRT; установщик и portable-архив собираются из этого exe.
- Portable-пакет Windows: каталог и zip `Sorter-<version>-windows-x64-portable.zip` с `sorter.exe`, **маркером `sorter.portable`**, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`. При наличии маркера данные пишутся в `<exe_dir>/sorter-data/`; без маркера — в `%APPDATA%\Sorter\data`.
- Установщик Windows: Inno Setup 6 (закреплённая версия 6.7.4, официальный релиз, SHA-256 сверяется при аудите), один EXE `Sorter-<version>-windows-x64-setup.exe`. Устанавливает `sorter.exe`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt` (без маркера `sorter.portable`); создаёт ярлык в меню «Пуск» и опциональный ярлык на рабочем столе; деинсталлятор удаляет только установленные файлы и **не удаляет** `%APPDATA%\Sorter\data` и пользовательские файлы.
- Установщик не изменяет `PATH`, переменные среды и реестр автозапуска; автозапуск включается только в «Настройках» Sorter (T-016). Установка по умолчанию — для текущего пользователя (`PrivilegesRequired=lowest`), с возможностью выбора «для всех пользователей» при наличии прав администратора; `MinVersion=10.0` для основной сборки, `6.1sp1` для Win7-варианта.
- Релизные артефакты не подписываются Authenticode (сертификата нет); это явно указывается в документации. Сборка не требует сети, кроме загрузки зависимостей Cargo и (опционально) инструмента установщика.
- Win7 legacy: отдельный staging-каталог (не меняет основной `Cargo.toml`/`Cargo.lock`), toolchain Rust 1.77.2, Slint/Slint-build 1.9.2, статический CRT (`+crt-static`) для переносимости на чистую Win7 SP1; отдельные артефакты `Sorter-<version>-win7-x64-portable.zip` и `Sorter-<version>-win7-x64-setup.exe`. Проверка запуска на реальной Win7/VM обязательна и не заменяется запуском на Windows 10; если сборка/проверка невозможна в текущем окружении, это фиксируется в `docs/STATUS.md`.
- Linux: `scripts/package-linux.sh` собирает release-бинарник и формирует `Sorter-<version>-linux-x64.tar.gz` (portable-каталог с `sorter`, `sorter.portable`, `sorter.desktop`, `sorter.png`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`) и, если доступен `dpkg-deb`, `sorter_<version>_amd64.deb` (устанавливает `/usr/bin/sorter`, `.desktop`, иконку и документацию; данные — `~/.local/share/sorter`). Проверено в T-031 на Debian 12 (QEMU TCG, кросс-сборка Rust+Zig, `SKIP_BUILD=1`; Docker на этом ПК недоступен): тесты, headless, GUI под Xvfb/software renderer, tar.gz/.deb, установка/удаление; `Depends` дополнен `libxcursor1`.
- `THIRD_PARTY_NOTICES.md` генерируется из `Cargo.lock` (`scripts/gen_third_party_notices.py`), содержит перечень 591 внешнего крейта, их лицензии/авторов/репозитории и дедуплицированные тексты лицензий; входит в каждый дистрибутив вместе с `LICENSE` (GPL-3.0-only).
- Все артефакты складываются в `dist/` (игнорируется git) и сопровождаются `SHA256SUMS.txt`; исходники и скрипты сборки — в git.

## Варианты и оценка

| Решение | Варианты | Плюсы | Минусы | Выбор |
| --- | --- | --- | --- | --- |
| Установщик Windows | Inno Setup 6.7.4 / NSIS 3.13 / WiX MSI / IExpress / 7-Zip SFX | Inno: один EXE, русский/английский мастер, ярлыки, деинсталлятор, LZMA2, per-user без администратора, поддержка Win7 | Нужен внешний компилятор (не входит в Rust); нет MSI/Group Policy | **Inno Setup 6.7.4** (официальный релиз, pinned; MSI избыточен для alpha и требует WiX) |
| Portable Windows | zip с маркером `sorter.portable` / один exe с `--portable` / оба | Zip с маркером — предсказуемо и не требует аргументов; `--portable` остаётся для одиночного exe | Zip нужно распаковывать | **zip + маркер** (плюс существующий флаг `--portable`) |
| Иконка/версия PE | `winres`/`winresource` crate / `rc.exe` из Windows SDK в `build.rs` | `rc.exe` без новых Rust-зависимостей, использует SDK, который и так нужен MSVC | Требует Windows SDK при сборке (у MSVC-сборки он есть) | **`rc.exe` в `build.rs`** |
| Win7 legacy | Сделать основной Slint 1.9.2 / отдельный staging с 1.77.2 + 1.9.2 / tier-3 цель | Staging не ломает основную сборку и `Cargo.lock`; можно проверять на Windows 10 | Дублирование lock-файла/сборочный скрипт; реальная Win7 требует VM | **отдельный staging-скрипт** |
| Linux | Только tar.gz / tar.gz + `.deb` / AppImage/Flatpak | tar.gz + deb без тяжёлых упаковщиков; AppImage/Flatpak избыточны | `.deb` требует `dpkg-deb` (есть в Linux/Docker) | **tar.gz + опциональный `.deb`** |
| Сторонние уведомления | `cargo-about`/`cargo-deny` / собственный скрипт на stdlib Python | Без установки дополнительных cargo-плагинов, читает уже скачанные крейты, детерминированно | Простой парсер SPDX-выражений (для статистики, не для юридической экспертизы) | **собственный скрипт + проверенный файл в git** |
| Код-подпись | Самоподписанный сертификат / нет подписи / покупной | Нет сертификата и секретов; честно указать в документации | SmartScreen предупреждает о неизвестном издателе | **без подписи**, с заметкой в README/STATUS |

## Выбранное решение

### Версия и иконка

- `Cargo.toml`: `[workspace.package] version = "0.1.0"`, `authors`, `repository`; `sorter-core`/`sorter-app` наследуют `authors.workspace`/`repository.workspace`.
- `assets/icon.png`/`assets/icon.ico` генерируются `scripts/gen_icon.py` (синий скруглённый квадрат, белая папка с тремя отсортированными строками). `ui/app.slint`: `Window.icon` → `@image-url("../../../assets/icon.png")`.
- `crates/sorter-app/build.rs` на `target_os = "windows"` находит `rc.exe` (`RC`, `PATH`, `%ProgramFiles(x86)%`/`%ProgramFiles%`/`%ProgramW6432%` → `Windows Kits\10\bin\<ver>\x64\rc.exe`, свежая версия первой), генерирует `sorter.rc` с `1 ICON` и `1 VERSIONINFO` (`FileVersion`/`ProductVersion` из `CARGO_PKG_VERSION`), компилирует в `OUT_DIR/sorter.res` и добавляет `cargo:rustc-link-arg-bins=...`. Если `rc.exe` не найден — понятная ошибка сборки. Новых Cargo-зависимостей нет.
- `crates/sorter-app/src/main.rs`: `#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]` — release-GUI не открывает консольное окно; debug-сборка и headless-режим сохраняют консоль для разработки/тестов. В release `--autosort` пишет итог в `logs/autosort.log` и возвращает код выхода.
- В окне «О программе» версия уже берётся из `sorter_core::CORE_VERSION` (`CARGO_PKG_VERSION`).

### Windows: portable и установщик

Скрипт `scripts/package-windows.ps1` (PowerShell 5+, выполняется из корня/любого каталога):

1. Читает версию из `Cargo.toml`; при необходимости вызывает `cargo build --release --locked -p sorter-app` с `RUSTFLAGS=-C target-feature=+crt-static` (env восстанавливается после сборки).
2. Создаёт `dist/Sorter-<version>-windows-x64-portable/`: `sorter.exe`, пустой `sorter.portable`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt` (шаблон `packaging/windows/README.txt`, подстановка версии).
3. Упаковывает каталог в `dist/Sorter-<version>-windows-x64-portable.zip` (`7z.exe`, если найден, иначе `Compress-Archive`).
4. Находит `ISCC.exe` (`ISCC` env, `PATH`, `%LOCALAPPDATA%\Programs\Inno Setup 6`, `Program Files (x86)\Inno Setup 6`, `Program Files\Inno Setup 6`) и компилирует `packaging/windows/installer.iss` с `/D`-определениями `AppVersion`, `SourceDir`, `OutputDir`, `OutputBaseName`, `MinWindowsVersion=10.0`, `ArchMode=x64compatible`, `RepoRoot`. Установщик кладёт в `{app}` только `sorter.exe`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`.
5. Пишет `dist/SHA256SUMS.txt` для zip и setup.

Inno Setup (`packaging/windows/installer.iss`):

- `AppId` — стабильный GUID Sorter (обновления ставятся поверх, деинсталлятор один).
- `PrivilegesRequired=lowest`, `PrivilegesRequiredOverridesAllowed=dialog` — по умолчанию установка для текущего пользователя в `{autopf}\Sorter` (`%LOCALAPPDATA%\Programs\Sorter`), без администратора; при наличии прав можно выбрать установку для всех.
- `MinVersion` задаётся параметром: `10.0` для основной сборки, `6.1sp1` для Win7 legacy.
- `ChangesEnvironment=no`, `ChangesAssociations=no`; никаких записей автозапуска/PATH. `CloseApplications=yes` (перезапуск не выполняется), `RestartApplications=no`.
- Языки мастера: русский и английский. `LicenseFile=LICENSE`. Ярлык в меню «Пуск»; ярлык на рабочем столе — задача `desktopicon`, снятая по умолчанию. `LaunchProgram` после установки — с `skipifsilent`.
- Деинсталлятор удаляет только файлы установки/ярлыки; каталог данных `%APPDATA%\Sorter` не трогается.

### Win7 legacy

Скрипт `scripts/build-win7.ps1`:

- Требует установленный toolchain `1.77.2` (`rustup toolchain install 1.77.2 --profile minimal`); при отсутствии — останавливается с инструкцией.
- Создаёт изолированное дерево `target/win7-src/` (копирует `Cargo.toml`, `crates/`, `assets/`, `packaging/`, `scripts/`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, при необходимости `.cargo`), заменяет в `crates/sorter-app/Cargo.toml` версии `slint`/`slint-build` на `=1.9.2`, `rust-version` на `"1.77"` и в `sorter-core` `directories = "=5.0.1"`; использует закреплённый `packaging/win7/Cargo.lock` (собран MSRV-резолвером с `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback` и ручными пинами для крейтов без `rust-version`: `fontdue 0.9.3`, `immutable-chunkmap 2.0.6`, `linked_hash_set 0.1.5` и др., см. `packaging/win7/README.md`) и собирает с `RUSTFLAGS=-C target-feature=+crt-static` в `target/win7-target`.
- Артефакты именуются `...-win7-x64...` и используют тот же `installer.iss` с `MinWindowsVersion=6.1sp1`; в portable-архив входит `README-win7.txt`.
- `folder_picker.rs` вызывает `CoTaskMemFree` напрямую из `ole32.dll` (на Win7–11), т.к. `windows-sys 0.61` импортирует его из `combase.dll`, отсутствующего в Windows 7. `dumpbin /dependents` legacy-exe подтверждает отсутствие `combase.dll`, `VCRUNTIME140.dll` и `api-ms-win-crt-*`.
- Сборка и запуск legacy-exe на Windows 10 проверены (GUI, headless, установка/удаление); проверка на реальной Win7/VM обязательна и не заменяется Windows 10.

### Linux

`scripts/package-linux.sh`:

1. Читает версию из `Cargo.toml`; `cargo build --release --locked -p sorter-app`.
2. Создаёт `dist/Sorter-<version>-linux-x64/` с `sorter`, `sorter.portable`, `README.txt`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `sorter.desktop`, `sorter.png`; tar.gz с этим каталогом.
3. Если есть `dpkg-deb`, собирает `dist/sorter_<version>_amd64.deb`: `/usr/bin/sorter`, `/usr/share/applications/sorter.desktop`, `/usr/share/icons/hicolor/256x256/apps/sorter.png`, `/usr/share/doc/sorter/{copyright,README.txt,LICENSE,THIRD_PARTY_NOTICES.md}`; `Depends` — `libc6, libgcc-s1, libx11-6, libxcb1, libxcursor1, libxkbcommon0, libxkbcommon-x11-0, libgl1` (`libxcursor1` добавлен в T-031: winit X11 загружает `libXcursor.so.1`), `Recommends` — `tesseract-ocr`, `tesseract-ocr-rus`, `tesseract-ocr-eng`, `zenity | kdialog`; `ldd` бинаря показывает только `libm`/`libc`, остальные библиотеки загружаются через dlopen.
4. Пишет `dist/SHA256SUMS-linux.txt`.

На Linux portable-маркер включает данные в `<exe_dir>/sorter-data/`; `.deb`-версия без маркера хранит данные в `~/.local/share/sorter/`. `sorter.desktop` не добавляет автозапуск.

### Сторонние уведомления

`scripts/gen_third_party_notices.py`:

- `cargo metadata --locked --format-version 1`; для каждого внешнего пакета (591) — имя, версия, SPDX-лицензия, авторы, репозиторий, источник; собираются файлы `LICENSE*`/`LICENCE*`/`COPYING*`/`NOTICE*` из каталога крейта.
- Одинаковые тексты дедуплицируются по SHA-256 (296 уникальных текстов, ~0.94 МБ); для крейтов без файла лицензии подставляется стандартный текст MIT/Apache/BSD из другого крейта с тем же SPDX-токеном, иначе остаётся ссылка на SPDX/репозиторий.
- Результат — `THIRD_PARTY_NOTICES.md` в корне (детерминированный порядок), включается во все дистрибутивы; `docs/THIRD_PARTY.md` остаётся кратким описанием.

### Аудит инструмента сборки

Inno Setup 6.7.4 скачан с официального релиза GitHub `jrsoftware/issrc` (`is-6_7_4`, asset `innosetup-6.7.4.exe`, 10 604 576 байт). SHA-256 `a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c` совпал с digest GitHub release API; Authenticode-подпись валидна (`CN=Pyrsys B.V.`, thumbprint `E0AB19C8D38CBF9C44709925122A7A02F8C70CB7`). Установлен только локально для текущего пользователя в `%LOCALAPPDATA%\Programs\Inno Setup 6` (не входит в репозиторий и дистрибутивы Sorter). Подробности — в локальном `docs/extensions/EXTENSIONS_AUDIT.md`.

## Безопасность

- Установщик не трогает `PATH`, реестр автозапуска, пользовательские данные; деинсталляция оставляет `%APPDATA%\Sorter` и `sorter-data`.
- Portable-пакет включает маркер, поэтому не пишет в `%APPDATA%`; установленная версия не включает маркер, поэтому данные в `%APPDATA%`.
- Все сборки/тесты запускаются только с временными/проектными каталогами (`target/test-tmp`, `%TEMP%\opencode`); реальные файлы пользователя не используются.
- Артефакты не содержат секретов; сборка офлайн после загрузки зависимостей. Подписи Authenticode нет — это ограничение, а не ошибка безопасности.
- Иконка/ресурсы не добавляют нативных зависимостей и не меняют `unsafe`-политику (`#![deny(unsafe_code)]`).

## Совместимость

- Windows 10/11 x64: основная сборка Rust 1.100.1 + Slint 1.19.1; установщик `MinVersion=10.0`.
- Windows 7 SP1 x64: отдельная legacy-сборка Rust 1.77.2 + Slint 1.9.2 + статический CRT; проверка на реальной Win7/VM — обязательна и не может быть заменена Docker/Windows 10.
- Linux x64: tar.gz + `.deb`; проверено в T-031 на Debian 12 в QEMU TCG (кросс-сборка Rust 1.100.1 + Zig 0.17.1 для `x86_64-unknown-linux-gnu`/glibc 2.36, запуск ELF и упаковка в VM). Docker на этом ПК недоступен (нет прав администратора, WSL2, расширений виртуализации CPU); нативная сборка внутри Linux остаётся рекомендуемой для релиза.

## План реализации

1. Иконка, `build.rs` с PE-ресурсами, `Window.icon`, версия/метаданные.
2. `packaging/windows/installer.iss`, `packaging/windows/README.txt`, `scripts/package-windows.ps1`.
3. `THIRD_PARTY_NOTICES.md` + генератор; `packaging/linux/*`, `scripts/package-linux.sh`.
4. `scripts/build-win7.ps1` + фактическая попытка legacy-сборки.
5. Проверка Windows: portable-запуск, установка/деинсталляция во временный каталог, версия/иконка PE, headless, отсутствие изменений вне установки.
6. Документация: `README.md`, `DEVELOPMENT.md`, `STATUS.md`, `ROADMAP.md`, `THIRD_PARTY.md`, `CODE_MAP.md`, `design/000-index.md`, этот файл; аудит в `docs/extensions/`.

## Тестирование и критерии приёмки

- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — зелёные (основная сборка не ломается).
- `python scripts/gen_third_party_notices.py` идемпотентен; файл содержит 591 пакет и тексты лицензий.
- Windows: `scripts/package-windows.ps1` создаёт portable zip и setup; в portable zip есть `sorter.exe`, `sorter.portable`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`; `sorter.exe` имеет иконку и `FileVersion`/`ProductVersion` `0.1.0`; установка в temp-каталог создаёт файлы/ярлык/деинсталлятор, запуск установленного exe с `--portable`/headless работает, деинсталляция удаляет установленные файлы и не трогает данные; `%APPDATA%`/реестр/`PATH` не изменяются (кроме стандартных записей деинсталлятора Windows в HKCU).
- Linux: `bash -n scripts/package-linux.sh`; в T-031 выполнены Linux-clippy (кросс, `-D warnings`), ELF-тесты 175+45, OCR smoke, `scripts/package-linux.sh` (`SKIP_BUILD=1`), headless, GUI под Xvfb/software renderer и установка/удаление `.deb` в Debian 12 VM (Docker на этом ПК недоступен; нативная сборка внутри Linux не выполнялась).
- Win7 legacy: попытка сборки и запуска на Windows 10 с явной пометкой, что это не проверка Win7; при неудаче — точная причина и следующие шаги.

## Открытые вопросы

- Нет сертификата Authenticode — SmartScreen будет предупреждать; в будущем можно добавить опциональную подпись через `signtool` без изменения скриптов.
- Точный список Linux runtime-зависимостей `.deb` проверен в T-031 (`libxcursor1` добавлен); GUI проверялся под Xvfb/software renderer, Wayland/OpenGL и клики по UI на Linux остаются непроверенными.
- Реальная Win7 SP1 VM/устройство для проверки legacy-сборки недоступны в текущем окружении.
- OCR-пакет (T-030) добавлен в установщик/portable отдельным опциональным компонентом (`ocr/`, см. [013-ocr.md](013-ocr.md)); при отсутствии `dist/ocr` скрипты собирают артефакты без него.

## Результаты T-017 (2026-12-23)

- **Windows 10/11 x64 (с OCR-пакетом T-030):** `scripts/package-windows.ps1` с `RUSTFLAGS=-C target-feature=+crt-static` и `dist/ocr` собрал `Sorter-0.1.0-windows-x64-portable.zip` (21 443 894 Б; с `ocr/`) и `Sorter-0.1.0-windows-x64-setup.exe` (18 369 716 Б; с опциональным компонентом `ocr`) через Inno Setup 6.7.4; `SHA256SUMS.txt` совпал; smoke-проверка (распаковка zip, `FileVersion`/`ProductVersion` `0.1.0` и иконка exe, portable-GUI с маркером, headless `--autosort` с фикстурой, silent-установка/запуск установленного exe с `--portable`/деинсталляция, `/COMPONENTS=""` без OCR, OCR из установленного пакета, неизменность `PATH`/`HKCU\...\Run`/`%APPDATA%\Sorter`) прошла. Импорты release-exe (20 256 256 Б): без `combase.dll`, `VCRUNTIME140.dll` и `api-ms-win-crt-*` (статический CRT); `folder_picker.rs` использует `CoTaskMemFree` из `ole32.dll`.
- **Windows 7 legacy (с OCR-пакетом T-030):** `cargo +1.77.2 check -p sorter-app` в staging-дереве с `packaging/win7/Cargo.lock` прошёл; `scripts/build-win7.ps1` собрал `Sorter-0.1.0-win7-x64-portable.zip` (18 546 268 Б; с `ocr/`) и `Sorter-0.1.0-win7-x64-setup.exe` (15 752 240 Б, `MinVersion=6.1sp1`, с компонентом `ocr`); `sorter.exe` 15 968 256 Б. `dumpbin /dependents`: нет `combase.dll`, `VCRUNTIME140.dll`, `api-ms-win-crt-*`; статический CRT. Smoke на **Windows 10** (GUI с маркером, headless-перенос фикстуры, silent-установка с `ocr/` и OCR, удаление) прошёл; это не проверка реальной Windows 7 SP1/VM.
- **OCR-пакет T-030:** `dist/ocr` (57 файлов, 30 928 147 Б), `Sorter-OCR-5.4.0-windows-x64.zip` (12 708 762 Б, SHA-256 `6e91608e…f68cecb`), `manifest.json` 57 записей; 29 исходных файлов `source.sha256`, 27 PE stripped, 26 файлов лицензий; подробности и проверки — в [013-ocr.md](013-ocr.md), `STATUS.md` и `packaging/ocr/NOTICE.txt`.
- **Linux (T-031, 2026-12-23):** Docker на этом ПК недоступен (Windows 10 Pro 19045 x64 без elevation, WSL2 не установлен, расширения виртуализации CPU не доступны); Linux проверен в Debian 12 VM (QEMU 11.2.0 TCG) на кросс-собранном Rust 1.100.1 + Zig 0.17.1 бинаре: Linux-clippy `-D warnings` (после 4 исправлений Unix-специфичных предупреждений), ELF-тесты 175 `sorter-core` + 45 `sorter-app`, OCR smoke с системным Tesseract, `scripts/package-linux.sh` (`SKIP_BUILD=1`) → tar.gz 10 822 778 Б (SHA-256 `ffe9e232…916f6a`) и `.deb` 7 916 372 Б (SHA-256 `53d3ec52…1a68ed`), `SHA256SUMS-linux.txt` сошёлся; headless `--autosort` (logon/schedule/ошибки CLI, файл+папка, журнал/лог без имён) и GUI под Xvfb 1280x800x24 + `SLINT_BACKEND=winit-software` (окно `Sorter` 1200x760) работают; `.deb` (`Depends` с `libxcursor1`) установлен с `--no-install-recommends` и удалён с сохранением `~/.local/share/sorter`; VM/образы/QEMU/Zig удалены, хост не изменён. Не проверялись: нативная сборка внутри Linux (только кросс-сборка + запуск в VM), Wayland/OpenGL и UI/OCR-клики на Linux, systemd user автозапуск, реальная Win7/VM. Подробности — локальный `docs/extensions/T-031-linux-qemu.md`.
- `python scripts/gen_third_party_notices.py` идемпотентен: `THIRD_PARTY_NOTICES.md` (1 146 443 Б, 591 пакет, 296 текстов) не меняется при повторном запуске.
- **Не проверялось:** интерактивный мастер установки (RU/EN), ярлык рабочего стола (снят по умолчанию) и реальная Windows 7 SP1/VM; Authenticode-подпись отсутствует.
