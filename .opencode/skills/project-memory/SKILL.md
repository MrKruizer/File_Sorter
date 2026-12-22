---
name: Project Memory
description: Работа с долговременной памятью проекта Sorter — memory MCP (граф знаний) и docs/MEMORY.md. Использовать в начале сессии, после решений, при смене контекста и перед компактификацией.
---

# Память проекта (project-memory)

## Два уровня памяти

1. **Граф знаний (MCP `memory`)** — официальный сервер `@modelcontextprotocol/server-memory`, файл `.opencode/memory/memory.jsonl`. Инструменты: `create_entities`, `create_relations`, `add_observations`, `search_nodes`, `open_nodes`, `read_graph`, удаление.
2. **Человекочитаемая память** — `docs/MEMORY.md` (решения, ограничения, факты, предпочтения, открытые вопросы) и `docs/PROJECT_STATE.md` (краткое состояние). Для быстрой записи заметки использовать инструмент `project_note`.

## Когда читать

- В начале новой сессии/задачи: `search_nodes` по ключевым словам (`sorter`, `decision`, `requirement`, тема задачи) или `read_graph`, если граф небольшой; затем `docs/MEMORY.md` и `docs/PROJECT_STATE.md`.
- Перед проектированием и перед изменением безопасности/форматов.

## Что сохранять

- Решения и их обоснования (`decision:stack-slint`, `decision:undo-journal`).
- Требования и ограничения пользователя (`requirement:...`, `constraint:...`).
- Устойчивые факты о среде (`env:windows-dev`: версии Rust, ОС, доступность Tesseract).
- Компоненты и связи (`component:core`, `component:ui`, `component:index`; `project uses component`).
- Проверенные результаты экспериментов (замеры, найденные ограничения Win7).
- Предпочтения пользователя по стилю/языку.

## Что не сохранять

- Секреты, токены, пароли, содержимое чужих файлов.
- Сырые логи, большие дампы, временный шум, то, что легко перечитать из кода/документов.
- Предположения без пометки «не проверено».

## Соглашения об именах

- Сущности: `project:sorter`, `requirement:sorting`, `decision:stack-slint`, `component:core`, `env:windows-dev`, `task:T-001` (если нужно связать).
- Типы: `project`, `requirement`, `decision`, `component`, `constraint`, `environment`, `experiment`.
- Связи: `has_requirement`, `uses_component`, `decided_by`, `depends_on`, `supersedes`, `verified_on`.
- Наблюдения — короткие атомарные факты с датой, если важно: `"2026-12-21: выбран Slint из-за низкого потребления памяти"`.

## Алгоритм записи

1. Найти существующую сущность (`search_nodes` / `open_nodes`), не дублировать.
2. Новую сущность создать через `create_entities`; факт добавить через `add_observations`.
3. Связи — через `create_relations`.
4. Кратко продублировать важное в `docs/MEMORY.md` через `project_note` (kind: decision/fact/constraint/preference/open-question).
5. При устаревании — добавить наблюдение `"superseded by ..."` и обновить `docs/PROJECT_STATE.md`; не удалять историю без необходимости.

## Гигиена

- Не превращать память в свалку: одна сущность — одна тема, 3–10 наблюдений.
- Периодически (в конце крупного этапа) сверять граф с `docs/PROJECT_STATE.md`.
- Если MCP `memory` недоступен — работать через `docs/MEMORY.md` и сообщить пользователю.
