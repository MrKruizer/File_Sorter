# Сторонние компоненты и лицензии

Sorter распространяется под **GPL-3.0-only** (см. [LICENSE](../LICENSE)). Ниже перечислены сторонние компоненты, входящие в сборку приложения.

## Slint (UI)

- Пакет: `slint` / `slint-build` **1.19.1** (и `i-slint-*`), © SixtyFPS GmbH, <https://slint.dev>.
- Лицензирование: тройное — `GPL-3.0-only`, `Slint Royalty-free Desktop, Mobile and Web Applications License 2.0`, коммерческая.
- В Sorter Slint используется по варианту **GPL-3.0-only**: проект целиком распространяется под GPLv3, поэтому дополнительные требования Royalty-free-лицензии (виджет `AboutSlint` или бейдж «Made with Slint» на публичной странице) не применяются. Уведомления о лицензии и авторских правах в исходниках Slint сохраняются; исходники доступны на crates.io и <https://github.com/slint-ui/slint>.
- Для Win7 legacy-сборки (T-017) планируется Slint 1.9.2 (MSRV 1.77).

## Rust-крейты

Полный набор зафиксирован в `Cargo.lock`. Основные зависимости: `chrono`, `directories`, `dunce`, `kamadak-exif`, `serde`, `serde_json`, `sha2`, `thiserror`, `uuid`, `tempfile`/`filetime` (dev). Для нативного диалога выбора папки на Windows используется `windows-sys 0.61.2` (© Microsoft Corporation, лицензия MIT OR Apache-2.0; официальные Win32-привязки, уже входившие в дерево зависимостей winit/Slint) — только для целевой платформы `cfg(windows)`. Для вкладки «Обзор» напрямую подключены `arboard 3.7.0` (© arboard contributors, MIT OR Apache-2.0; буфер обмена для «Копировать путь», уже входил в `Cargo.lock` как зависимость winit-бэкенда Slint, подключён с `default-features = false`) и `chrono` (уже используется ядром; форматирование даты изменения в локальном времени). Лицензии перечислены в метаданных соответствующих крейтов. Перед бинарным релизом (T-017) необходимо подготовить полный файл уведомлений (например, через `cargo-about`/`cargo-deny`) и включить его в дистрибутив.
