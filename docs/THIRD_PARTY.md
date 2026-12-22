# Сторонние компоненты и лицензии

Sorter распространяется под **GPL-3.0-only** (см. [LICENSE](../LICENSE)). Ниже перечислены основные сторонние компоненты.

## Slint (UI)

- Пакет: `slint` / `slint-build` **1.19.1** (и `i-slint-*`), © SixtyFPS GmbH, <https://slint.dev>.
- Лицензирование: тройное — `GPL-3.0-only`, `Slint Royalty-free Desktop, Mobile and Web Applications License 2.0`, коммерческая.
- В Sorter Slint используется по варианту **GPL-3.0-only**: проект целиком распространяется под GPLv3, поэтому дополнительные требования Royalty-free-лицензии (виджет `AboutSlint` или бейдж «Made with Slint» на публичной странице) не применяются. Уведомления о лицензии и авторских правах в исходниках Slint сохраняются; исходники доступны на crates.io и <https://github.com/slint-ui/slint>.
- Для Win7 legacy-сборки (T-017) планируется Slint 1.9.2 (MSRV 1.77).

## Rust-крейты

Полный набор зафиксирован в `Cargo.lock`. Основные зависимости: `chrono`, `directories`, `dunce`, `kamadak-exif`, `serde`, `serde_json`, `sha2`, `thiserror`, `uuid`, `tempfile`/`filetime` (dev). Лицензии перечислены в метаданных соответствующих крейтов. Перед бинарным релизом (T-017) необходимо подготовить полный файл уведомлений (например, через `cargo-about`/`cargo-deny`) и включить его в дистрибутив.

## Sumi skills (только для разработки)

- Курируемый набор из 5 навыков: `desktop-app-design`, `accessibility-inclusive-design`, `nng-ux-heuristics`, `micro-copy-intelligence`, `visual-design-mastery`.
- Источник: <https://github.com/phazurlabs/sumi>, commit `8d73b162b6049d4504bc9f2e0ceb1b57fb79cd63` (v4.3.0).
- Лицензия: **Apache-2.0**; тексты `LICENSE` и `NOTICE` — в `.opencode/third_party/sumi/`.
- В `.opencode/skills/sumi-*` скопированы только markdown-навыки и их references; скрипты/агенты/команды не устанавливались. В состав приложения не входят.

## MCP memory server (только для разработки)

- `@modelcontextprotocol/server-memory@2.2.4` и транзитивные зависимости (`@modelcontextprotocol/server`, `@modelcontextprotocol/node`, `@modelcontextprotocol/core`, `hono`, `@hono/node-server`, `zod`, `@opentelemetry/api`).
- Источник: официальный репозиторий `modelcontextprotocol/servers`; лицензия перехода MIT → Apache-2.0 (текст в пакете).
- Установка закреплена в `.opencode/mcp/memory/package.json` / `package-lock.json`; `node_modules` в git не входит. В состав приложения не входит.
