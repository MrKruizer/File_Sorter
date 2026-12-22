# Аудит расширений разработки

Дата: 2026-12-21. Цель: установить в проект минимальный набор навыков, плагинов и MCP для проектирования, памяти, карты проекта, задач и тестирования, проверив источники и содержимое до установки.

## Правила проверки

1. Только официальные/известные источники; фиксация версии или commit.
2. Скачивание в изолированный каталог (`%TEMP%\opencode-extension-audit`), распаковка и просмотр состава до подключения.
3. Проверка метаданных пакета: repository, license, scripts (`preinstall`/`install`/`postinstall`/`prepare`), зависимости, `integrity`/SHA.
4. Поиск подозрительных конструкций: сетевые вызовы, `child_process`/`exec`, `eval`, обфускация, обращения к секретам/SSH, скрытые инструкции в markdown («ignore previous instructions», «silently send…» и т.п.).
5. Для MCP/плагинов — запуск в ограниченном виде (stdio, локальные файлы) и smoke-тест.
6. Фиксация вывода и остаточных рисков в этом файле.

## Итоговая таблица

| Компонент | Тип | Источник / версия | Лицензия | Проверка | Решение |
| --- | --- | --- | --- | --- | --- |
| `project-*`, `ui-design` | навыки (локальные) | написаны в проекте | — | собственный код/текст | установлены |
| Sumi (5 навыков) | навыки (вендор) | github.com/phazurlabs/sumi, commit `8d73b162b6049d4504bc9f2e0ceb1b57fb79cd63`, v4.3.0 | Apache-2.0 | см. ниже | установлены только markdown-навыки и references |
| `project-toolkit` | плагин (локальный) | `.opencode/plugins/project-toolkit/` | — | 0 внешних зависимостей, только `node:fs`/`node:path`/`node:url` | установлен |
| `memory` | MCP (локальный) | `@modelcontextprotocol/server-memory@2.2.4`, npm `modelcontextprotocol/servers` | Apache-2.0 / MIT (переход) | integrity, состав, код, smoke-тест | установлен локально, версия закреплена |

Внешние плагины и иные MCP в проект **не устанавливались**.

## Sumi (курируемый набор)

- Репозиторий: `https://github.com/phazurlabs/sumi`, commit `8d73b162b6049d4504bc9f2e0ceb1b57fb79cd63` (shallow clone), версия 4.3.0, лицензия Apache-2.0 (`LICENSE`, `NOTICE` сохранены в `.opencode/third_party/sumi/`).
- Состав репозитория: 292 `.md`, 4 `.py`, 3 `.mjs`, 1 `.js`, 4 `.html`, 9 `.json` и ассеты. Скрипты относятся к проверке корпуса, захвату референсов и рендеру README; навыки их не запускают.
- Проверка markdown: поиск инструкций по инъекциям промпта, скрытой отправки данных, `curl | sh`, `rm -rf`, обращения к `~/.ssh`, API-ключам и т.п. Подозрительных инструкций не найдено; найденные упоминания `rm -rf`, `API_KEY`, `base64`, `webhook` относятся к учебным примерам кода в references.
- Проверка кода: сетевые вызовы только в `scripts/awwwards.mjs` (публичные страницы Awwwards) и `assets/src/render.mjs` (локальный Chrome для скриншотов); `child_process` используется для запуска Chrome/`screencapture` в macOS-скриптах; скрытых обращений к секретам нет.
- Установлены только 5 навыков (markdown + references), без скриптов/агентов/команд:
  - `sumi-desktop-app-design`
  - `sumi-accessibility-inclusive-design`
  - `sumi-nng-ux-heuristics`
  - `sumi-micro-copy-intelligence`
  - `sumi-visual-design-mastery`
- Манифест SHA-256 скопированных файлов: `docs/extensions/sumi-files.sha256` (24 файла).
- Остаточный риск: это внешние текстовые инструкции, они могут влиять на решения агента; используются только как справочник по UX/UI, не как источник команд. Некоторые references ориентированы на web/mobile — применять с поправкой на Slint/desktop.

## Memory MCP

- Пакет: `@modelcontextprotocol/server-memory@2.2.4` (официальный репозиторий `modelcontextprotocol/servers`).
- Tarball: `server-memory-2.2.4.tgz`, 41 803 байта; SHA-512 сверен с метаданными:
  `sha512-8ltZxbSU3+dQKDB49UTfCMhSILKdvvTCtsGf8CKiLWq9Plq73fRmSKSJV9tS1Sa+OsKeexln+WXjWPkK9bg+Ow==` — совпадает.
- Установка: `npm install --ignore-scripts` с зеркала `registry.npmmirror.com` в `.opencode/mcp/memory/` (registry.npmjs.org недоступен). `package-lock.json` зафиксирован.
- Состав (8 пакетов, все `installScript=false`):
  - `@modelcontextprotocol/server-memory@2.2.4`
  - `@modelcontextprotocol/server@2.6.0`
  - `@modelcontextprotocol/node@2.1.3`
  - `@modelcontextprotocol/core@2.6.0`
  - `@hono/node-server@2.1.13`
  - `hono@4.13.27`
  - `@opentelemetry/api@1.9.1`
  - `zod@4.6.7`
- Проверка кода: сервер работает по stdio (HTTP-транспорт не включён), хранит граф в JSONL по `MEMORY_FILE_PATH`, сетевых вызовов при stdio-режиме нет; запись — только в указанный файл.
- Smoke-тест: `initialize` (2025-11-25), `tools/list` — 9 инструментов (`create_entities`, `create_relations`, `add_observations`, `delete_entities`, `delete_observations`, `delete_relations`, `read_graph`, `search_nodes`, `open_nodes`); `create_entities` + `search_nodes` + запись в JSONL — успешно.
- Ограничение: `npm audit` на зеркале не реализован (HTTP 404 `/-/npm/v1/security/*`); уязвимости через npm audit не проверялись. Компенсация: официальный источник, закреплённая версия, отсутствие install-скриптов, минимальные зависимости, локальный stdio.
- Файл памяти: `.opencode/memory/memory.jsonl` (в проекте, не в `node_modules`).

## Локальный плагин `project-toolkit`

- Исходник: `.opencode/plugins/project-toolkit/index.js`; внешних зависимостей нет (только встроенные модули Node).
- Инструменты: `project_map` (чтение/обновление `docs/PROJECT_MAP.md`), `project_tasks` (`docs/tasks.json` + `docs/TASKS.md`), `project_note` (заметки в `docs/MEMORY.md`).
- Безопасность: фиксированные пути внутри корня проекта, нет сети, нет запуска процессов, нет `eval`, входные строки ограничены по длине, запись — только в `docs/`.
- Проверка: загружается сервером OpenCode, инструменты доступны в каталоге; создание задач и заметок проверено.

## Как обновлять/перепроверять

- Sumi: `git clone --depth 1 https://github.com/phazurlabs/sumi.git` во временный каталог, проверить diff/commit, повторить поиск по шаблонам, обновить выбранные каталоги и манифест SHA-256.
- Memory MCP: обновлять версию только после проверки метаданных/`integrity`, состава и smoke-теста; фиксировать новую версию в `package.json` и этом файле.
- Плагин: после изменений запускать `node --check` и smoke-тест через инструменты OpenCode.
