// Portable launcher for the pinned MCP memory server.
// The server resolves relative MEMORY_FILE_PATH against its own package directory,
// so we compute an absolute path to <project>/.opencode/memory/memory.jsonl here.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const projectRoot = resolve(here, "../../..");
const memoryFile = resolve(projectRoot, ".opencode/memory/memory.jsonl");
const server = resolve(here, "node_modules/@modelcontextprotocol/server-memory/dist/index.js");

if (!existsSync(server)) {
  console.error(
    "MCP memory server is not installed. Run: npm --prefix .opencode/mcp/memory install --ignore-scripts",
  );
  process.exit(1);
}
mkdirSync(dirname(memoryFile), { recursive: true });

const child = spawn(process.execPath, [server], {
  stdio: "inherit",
  env: { ...process.env, MEMORY_FILE_PATH: memoryFile },
});
child.on("error", (error) => {
  console.error(`Failed to start memory MCP server: ${error.message}`);
  process.exit(1);
});
child.on("exit", (code, signal) => {
  process.exit(code ?? (signal ? 1 : 0));
});
