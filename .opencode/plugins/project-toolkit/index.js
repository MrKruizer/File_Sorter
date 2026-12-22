// Project toolkit plugin for Sorter.
// Zero external dependencies: only Node.js built-ins are used.
// Tools: project_map, project_tasks, project_note.
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

const SKIP_DIRS = new Set([
  ".git",
  "target",
  "node_modules",
  "dist",
  "build",
  ".idea",
  ".vscode",
  ".cache",
  "__pycache__",
  ".venv",
  "venv",
]);

const SKIP_REL_PREFIXES = [
  ".opencode/mcp",
  ".opencode/memory",
  ".opencode/third_party",
  ".opencode/node_modules",
];

const TREE_START = "<!-- AUTO-TREE:START -->";
const TREE_END = "<!-- AUTO-TREE:END -->";

const TASK_STATUSES = ["todo", "in_progress", "blocked", "done", "cancelled"];
const TASK_PRIORITIES = ["P0", "P1", "P2", "P3"];
const NOTE_KINDS = {
  decision: "Решения",
  constraint: "Ограничения",
  fact: "Факты",
  preference: "Предпочтения",
  "open-question": "Открытые вопросы",
};

const nowIso = () => new Date().toISOString();

function resolveRoot(ctx) {
  return (
    ctx?.location?.directory ||
    ctx?.directory ||
    ctx?.worktree ||
    process.cwd()
  );
}

function ensureDirFor(file) {
  mkdirSync(dirname(file), { recursive: true });
}

function readText(file, fallback = "") {
  try {
    return readFileSync(file, "utf8");
  } catch {
    return fallback;
  }
}

function clip(text, max = 4000) {
  const s = String(text ?? "");
  return s.length > max ? s.slice(0, max) + "\n… (обрезано)" : s;
}

function normalizeRel(root, full) {
  return relative(root, full).split(sep).join("/");
}

// ---------------------------------------------------------------------------
// Project map
// ---------------------------------------------------------------------------

function shouldSkipDir(root, full, name) {
  if (SKIP_DIRS.has(name)) return true;
  const rel = normalizeRel(root, full);
  return SKIP_REL_PREFIXES.some((p) => rel === p || rel.startsWith(p + "/"));
}

function buildTree(root, maxDepth = 4, maxEntries = 450) {
  const lines = [];
  let count = 0;
  let truncated = false;

  function walk(dir, prefix, depth) {
    if (truncated) return;
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      lines.push(prefix + "└─ [нет доступа]");
      return;
    }
    entries = entries
      .filter((e) => {
        if (e.isSymbolicLink()) return false;
        if (e.isDirectory()) return !shouldSkipDir(root, join(dir, e.name), e.name);
        return !/\.(tmp|log)$/i.test(e.name) && e.name !== "probe-ctx.json";
      })
      .sort((a, b) => {
        const d = Number(b.isDirectory()) - Number(a.isDirectory());
        return d !== 0 ? d : a.name.localeCompare(b.name, "ru");
      });

    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      if (count >= maxEntries) {
        lines.push(prefix + "└─ … (список сокращён)");
        truncated = true;
        return;
      }
      count++;
      const last = i === entries.length - 1;
      const connector = last ? "└─ " : "├─ ";
      const isDir = e.isDirectory();
      const full = join(dir, e.name);
      if (isDir && depth >= maxDepth) {
        lines.push(prefix + connector + e.name + "/ …");
        continue;
      }
      lines.push(prefix + connector + e.name + (isDir ? "/" : ""));
      if (isDir) walk(full, prefix + (last ? "   " : "│  "), depth + 1);
    }
  }

  lines.push(".");
  walk(root, "", 0);
  return { text: lines.join("\n"), count, truncated };
}

function defaultMapTemplate() {
  return `# Карта проекта Sorter

> Раздел между маркерами обновляется инструментом \`project_map\` (плагин \`project-toolkit\`).
> Остальные разделы пишутся вручную и не затираются.

## Назначение и статус

Sorter — десктоп-приложение (Rust + Slint) для сортировки файлов по датам в \`ГГГГ/ММ/ДД/<тип>\`,
папок — в \`ГГГГ/ММ/ДД/Папки\`, с обзором, поиском по имени/содержимому, настройками на папку и безопасным откатом.

Статус: подготовка окружения и расширений (см. \`docs/PROJECT_STATE.md\`).

## Стек

- Rust (stable; Win7 — отдельная legacy-сборка), Slint (UI), см. \`docs/design/\`.
- Расширения разработки: \`.opencode/\` (навыки, плагин, memory MCP).

## Структура (авто)

${TREE_START}
(ещё не сгенерировано)
${TREE_END}

## Модули и поток данных

(заполняется по мере появления кода)

## Ключевые файлы

- \`docs/REQUIREMENTS.md\` — согласованные требования.
- \`docs/PROJECT_STATE.md\` — текущее состояние.
- \`docs/TASKS.md\` / \`docs/tasks.json\` — доска задач.
- \`docs/MEMORY.md\` — долговременные заметки.
- \`docs/design/\` — дизайн-документы и ADR.

## Инварианты безопасности

- Только перемещение, без удаления; предпросмотр и подтверждение перед реальными операциями.
- Журнал пишется до операции; откат безопасный и проверяемый.
- Системные каталоги блокируются; Program Files — только явное разрешение.
- Временные файлы перемещаются вместе с постоянным.
- Тесты файловых операций — только во временных каталогах.

## Запуск и тесты

(заполняется после появления Rust-проекта)

## Известные ограничения и долги

(заполняется по мере работы)
`;
}

export function updateMap(root, { refresh = true } = {}) {
  const file = join(root, "docs", "PROJECT_MAP.md");
  const tree = buildTree(root);
  const section = [
    TREE_START,
    `_Обновлено: ${nowIso()} · записей: ${tree.count}${tree.truncated ? " (сокращено)" : ""}_`,
    "",
    "```text",
    tree.text,
    "```",
    TREE_END,
  ].join("\n");

  let content = existsSync(file) ? readText(file) : defaultMapTemplate();
  const start = content.indexOf(TREE_START);
  const end = content.indexOf(TREE_END);
  if (start !== -1 && end !== -1 && end > start) {
    content = content.slice(0, start) + section + content.slice(end + TREE_END.length);
  } else {
    content = content.trimEnd() + "\n\n## Структура (авто)\n\n" + section + "\n";
  }
  if (refresh) {
    ensureDirFor(file);
    writeFileSync(file, content, "utf8");
  }
  return { file, content, count: tree.count, truncated: tree.truncated };
}

export function toolMap(root, input = {}) {
  const refresh = input.refresh !== false;
  const res = updateMap(root, { refresh });
  return `Карта проекта: ${res.file}\nЗаписей в дереве: ${res.count}${res.truncated ? " (сокращено)" : ""}\n\n${clip(res.content, 12000)}`;
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

function tasksPaths(root) {
  return {
    json: join(root, "docs", "tasks.json"),
    md: join(root, "docs", "TASKS.md"),
  };
}

function emptyStore() {
  return { version: 1, next_id: 1, tasks: [] };
}

function loadStore(root) {
  const { json } = tasksPaths(root);
  if (!existsSync(json)) return emptyStore();
  const raw = JSON.parse(readText(json, "{}"));
  if (Array.isArray(raw)) {
    return { version: 1, next_id: raw.length + 1, tasks: raw };
  }
  return {
    version: 1,
    next_id: Number.isInteger(raw.next_id) ? raw.next_id : 1,
    tasks: Array.isArray(raw.tasks) ? raw.tasks : [],
  };
}

function sortedTasks(tasks) {
  const statusOrder = { in_progress: 0, todo: 1, blocked: 2, done: 3, cancelled: 4 };
  return [...tasks].sort((a, b) => {
    const s = (statusOrder[a.status] ?? 9) - (statusOrder[b.status] ?? 9);
    if (s !== 0) return s;
    const p = TASK_PRIORITIES.indexOf(a.priority) - TASK_PRIORITIES.indexOf(b.priority);
    if (p !== 0) return p;
    return String(a.id).localeCompare(String(b.id));
  });
}

function renderTasksMarkdown(store) {
  const tasks = sortedTasks(store.tasks);
  const counts = Object.fromEntries(TASK_STATUSES.map((s) => [s, 0]));
  for (const t of store.tasks) counts[t.status] = (counts[t.status] || 0) + 1;
  const lines = [
    "# Задачи проекта Sorter",
    "",
    "> Файл генерируется из `docs/tasks.json` инструментом `project_tasks`. Не редактировать вручную.",
    `> Обновлено: ${nowIso()}`,
    "",
    "## Сводка",
    "",
    ...TASK_STATUSES.map((s) => `- \`${s}\`: ${counts[s] || 0}`),
    "",
    "## Доска",
    "",
    "| ID | Статус | Приоритет | Область | Зависит от | Заголовок |",
    "| --- | --- | --- | --- | --- | --- |",
  ];
  if (tasks.length === 0) {
    lines.push("| — | — | — | — | — | Задач пока нет |");
  } else {
    for (const t of tasks) {
      lines.push(
        `| ${t.id} | ${t.status} | ${t.priority} | ${t.area || "—"} | ${
          (t.depends_on || []).join(", ") || "—"
        } | ${String(t.title).replace(/\|/g, "\\|")} |`,
      );
    }
  }
  lines.push("", "## Детали", "");
  for (const t of tasks) {
    lines.push(`### ${t.id} — ${t.title}`, "");
    lines.push(`- Статус: \`${t.status}\``);
    lines.push(`- Приоритет: \`${t.priority}\``);
    lines.push(`- Область: \`${t.area || "general"}\``);
    if ((t.depends_on || []).length) lines.push(`- Зависит от: ${t.depends_on.join(", ")}`);
    lines.push(`- Создано: ${t.created_at || "—"}`);
    lines.push(`- Обновлено: ${t.updated_at || "—"}`);
    if (t.completed_at) lines.push(`- Завершено: ${t.completed_at}`);
    lines.push("", "**Критерии приёмки:**", "", t.acceptance || "—", "");
    if (t.notes) lines.push("**Заметки:**", "", t.notes, "");
  }
  return lines.join("\n") + "\n";
}

function saveStore(root, store) {
  const { json, md } = tasksPaths(root);
  ensureDirFor(json);
  writeFileSync(json, JSON.stringify(store, null, 2) + "\n", "utf8");
  writeFileSync(md, renderTasksMarkdown(store), "utf8");
}

function requireString(value, name, { min = 1, max = 4000 } = {}) {
  if (typeof value !== "string") throw new Error(`Поле "${name}" должно быть строкой`);
  const v = value.trim();
  if (v.length < min) throw new Error(`Поле "${name}" не должно быть пустым`);
  if (v.length > max) throw new Error(`Поле "${name}" длиннее ${max} символов`);
  return v;
}

function formatTask(t) {
  return [
    `${t.id} [${t.status}] ${t.priority} · ${t.area || "general"} — ${t.title}`,
    t.depends_on?.length ? `  зависит от: ${t.depends_on.join(", ")}` : null,
    t.acceptance ? `  приёмка: ${clip(t.acceptance, 400).replace(/\n/g, " ")}` : null,
    t.notes ? `  заметки: ${clip(t.notes, 400).replace(/\n/g, " ")}` : null,
  ]
    .filter(Boolean)
    .join("\n");
}

export function tasksAction(root, input = {}) {
  const action = input.action;
  const store = loadStore(root);

  if (action === "list") {
    let tasks = sortedTasks(store.tasks);
    if (input.status) tasks = tasks.filter((t) => t.status === input.status);
    if (!tasks.length) return "Задач нет.";
    return tasks.map(formatTask).join("\n\n");
  }

  if (action === "next") {
    const tasks = sortedTasks(
      store.tasks.filter((t) => t.status === "todo" || t.status === "in_progress"),
    ).slice(0, 8);
    if (!tasks.length) return "Нет открытых задач (todo / in_progress).";
    return tasks.map(formatTask).join("\n\n");
  }

  if (action === "add") {
    const title = requireString(input.title, "title", { max: 200 });
    const priority = input.priority ?? "P1";
    if (!TASK_PRIORITIES.includes(priority)) throw new Error(`Недопустимый приоритет: ${priority}`);
    const area = input.area ? requireString(input.area, "area", { max: 40 }) : "general";
    const acceptance = input.acceptance ? requireString(input.acceptance, "acceptance", { max: 8000 }) : "";
    const notes = input.notes ? requireString(input.notes, "notes", { max: 8000 }) : "";
    const depends_on = Array.isArray(input.depends_on)
      ? input.depends_on.map((x) => String(x).trim()).filter(Boolean)
      : [];
    for (const dep of depends_on) {
      if (!store.tasks.some((t) => t.id === dep)) throw new Error(`Зависимость не найдена: ${dep}`);
    }
    const id = `T-${String(store.next_id).padStart(3, "0")}`;
    const ts = nowIso();
    const task = {
      id,
      title,
      status: "todo",
      priority,
      area,
      depends_on,
      acceptance,
      notes,
      created_at: ts,
      updated_at: ts,
    };
    store.next_id += 1;
    store.tasks.push(task);
    saveStore(root, store);
    return `Создана задача:\n${formatTask(task)}`;
  }

  if (action === "update") {
    const id = requireString(input.id, "id", { max: 20 });
    const task = store.tasks.find((t) => t.id === id);
    if (!task) throw new Error(`Задача не найдена: ${id}`);
    if (input.title !== undefined) task.title = requireString(input.title, "title", { max: 200 });
    if (input.status !== undefined) {
      if (!TASK_STATUSES.includes(input.status)) throw new Error(`Недопустимый статус: ${input.status}`);
      task.status = input.status;
      if (input.status === "done") task.completed_at = nowIso();
    }
    if (input.priority !== undefined) {
      if (!TASK_PRIORITIES.includes(input.priority)) throw new Error(`Недопустимый приоритет: ${input.priority}`);
      task.priority = input.priority;
    }
    if (input.area !== undefined) task.area = requireString(input.area, "area", { max: 40 });
    if (input.acceptance !== undefined) task.acceptance = requireString(input.acceptance, "acceptance", { max: 8000 });
    if (input.notes !== undefined) task.notes = String(input.notes ?? "").slice(0, 8000);
    if (input.depends_on !== undefined) {
      const deps = Array.isArray(input.depends_on) ? input.depends_on.map((x) => String(x).trim()).filter(Boolean) : [];
      for (const dep of deps) {
        if (dep === id) throw new Error("Задача не может зависеть от самой себя");
        if (!store.tasks.some((t) => t.id === dep)) throw new Error(`Зависимость не найдена: ${dep}`);
      }
      task.depends_on = deps;
    }
    task.updated_at = nowIso();
    saveStore(root, store);
    return `Обновлена задача:\n${formatTask(task)}`;
  }

  throw new Error(`Неизвестное действие: ${action}. Допустимо: list, next, add, update`);
}

export function toolTasks(root, input = {}) {
  try {
    return tasksAction(root, input);
  } catch (e) {
    return `Ошибка project_tasks: ${e.message}`;
  }
}

// ---------------------------------------------------------------------------
// Memory notes
// ---------------------------------------------------------------------------

export function addNote(root, input = {}) {
  const kind = input.kind;
  if (!Object.hasOwn(NOTE_KINDS, kind)) {
    throw new Error(`Недопустимый kind: ${kind}. Допустимо: ${Object.keys(NOTE_KINDS).join(", ")}`);
  }
  const title = requireString(input.title, "title", { max: 200 });
  const body = requireString(input.body, "body", { max: 8000 });
  const tags = Array.isArray(input.tags)
    ? input.tags.map((t) => String(t).trim()).filter(Boolean).slice(0, 12)
    : [];
  const file = join(root, "docs", "MEMORY.md");
  let content = existsSync(file)
    ? readText(file)
    : "# Память проекта Sorter\n\n> Долговременные решения, ограничения, факты и открытые вопросы. Граф знаний — в memory MCP.\n";
  const heading = `## ${NOTE_KINDS[kind]}`;
  const stamp = nowIso().slice(0, 19).replace("T", " ") + " UTC";
  const id = "M-" + nowIso().replace(/[-:T.Z]/g, "").slice(0, 17);
  const entry = [
    `### ${id} — ${title}`,
    "",
    `- Дата: ${stamp}`,
    ...(tags.length ? [`- Теги: ${tags.join(", ")}`] : []),
    "",
    body,
    "",
  ].join("\n");

  let idx = content.indexOf(heading + "\n");
  if (idx === -1) {
    content = content.trimEnd() + "\n\n" + heading + "\n\n" + entry;
  } else {
    const sectionStart = idx + heading.length + 1;
    const nextHeading = content.indexOf("\n## ", sectionStart);
    if (nextHeading === -1) {
      content = content.slice(0, sectionStart) + "\n" + entry + content.slice(sectionStart);
    } else {
      content = content.slice(0, nextHeading) + "\n" + entry + content.slice(nextHeading);
    }
  }
  ensureDirFor(file);
  writeFileSync(file, content, "utf8");
  return `Заметка добавлена: ${id} (${NOTE_KINDS[kind]}) — ${title}\nФайл: ${file}`;
}

export function toolNote(root, input = {}) {
  try {
    return addNote(root, input);
  } catch (e) {
    return `Ошибка project_note: ${e.message}`;
  }
}

// ---------------------------------------------------------------------------
// OpenCode plugin entrypoint
// ---------------------------------------------------------------------------

const commonStrings = { type: "string" };

export default {
  id: "project-toolkit",
  async setup(ctx) {
    const root = resolveRoot(ctx);
    if (!ctx?.tool?.transform) return;

    await ctx.tool.transform((editor) => {
      editor.namespace({
        name: "project",
        description: "Project map, task board and durable memory notes for Sorter",
      });

      editor.add({
        name: "map",
        description:
          "Read or refresh docs/PROJECT_MAP.md (auto-generated project tree between markers). Use refresh=true after structural changes.",
        input: {
          type: "object",
          properties: {
            refresh: {
              type: "boolean",
              description: "Regenerate the auto-tree section and write docs/PROJECT_MAP.md (default true).",
            },
          },
          additionalProperties: false,
        },
        options: { namespace: "project", codemode: true },
        execute: async (input) => ({ content: toolMap(root, input || {}) }),
      });

      editor.add({
        name: "tasks",
        description:
          "Manage the durable task board docs/tasks.json + docs/TASKS.md. Actions: list, next, add, update. Statuses: todo, in_progress, blocked, done, cancelled. Priorities: P0..P3.",
        input: {
          type: "object",
          properties: {
            action: { type: "string", enum: ["list", "next", "add", "update"] },
            id: { type: "string", description: "Task ID for update, e.g. T-001" },
            title: commonStrings,
            status: { type: "string", enum: TASK_STATUSES },
            priority: { type: "string", enum: TASK_PRIORITIES },
            area: { type: "string", description: "env, design, core, ui, search, undo, ocr, packaging, tests, docs, general" },
            acceptance: { type: "string", description: "Acceptance criteria (markdown)" },
            notes: { type: "string", description: "Progress notes, verification results, blockers" },
            depends_on: { type: "array", items: { type: "string" }, description: "Task IDs this task depends on" },
          },
          required: ["action"],
          additionalProperties: false,
        },
        options: { namespace: "project", codemode: true },
        execute: async (input) => ({ content: toolTasks(root, input || {}) }),
      });

      editor.add({
        name: "note",
        description:
          "Append a durable note to docs/MEMORY.md (sections: decision, constraint, fact, preference, open-question). Mirror important decisions into the memory MCP graph.",
        input: {
          type: "object",
          properties: {
            kind: { type: "string", enum: Object.keys(NOTE_KINDS) },
            title: commonStrings,
            body: commonStrings,
            tags: { type: "array", items: { type: "string" } },
          },
          required: ["kind", "title", "body"],
          additionalProperties: false,
        },
        options: { namespace: "project", codemode: true },
        execute: async (input) => ({ content: toolNote(root, input || {}) }),
      });
    });
  },
};

// ---------------------------------------------------------------------------
// Tiny CLI for bootstrapping and smoke tests:
//   node index.js map
//   node index.js tasks list|next
//   node index.js note <kind> <title> <body>
// ---------------------------------------------------------------------------

function isMain() {
  if (!process.argv[1]) return false;
  try {
    return import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
  } catch {
    return false;
  }
}

if (isMain()) {
  const [cmd, ...args] = process.argv.slice(2);
  const root = process.cwd();
  try {
    if (cmd === "map") {
      const res = updateMap(root, { refresh: true });
      console.log(`Обновлена карта: ${res.file} (записей: ${res.count}${res.truncated ? ", сокращено" : ""})`);
    } else if (cmd === "tasks") {
      console.log(toolTasks(root, { action: args[0] || "list" }));
    } else if (cmd === "note") {
      console.log(addNote(root, { kind: args[0], title: args[1], body: args.slice(2).join(" ") }));
    } else {
      console.log("Использование: node index.js map | tasks [list|next] | note <kind> <title> <body>");
    }
  } catch (e) {
    console.error("Ошибка: " + e.message);
    process.exitCode = 1;
  }
}
