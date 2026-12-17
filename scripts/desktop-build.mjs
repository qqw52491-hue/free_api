import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const root = fileURLToPath(new URL("../", import.meta.url));
function run(program, args, options) {
  const result = spawnSync(program, args, { cwd: root, stdio: "inherit", ...options });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

if (process.argv[2] === "sync-types") {
  const backend = join(root, "src-tauri");
  run("cargo", ["test", "--", "export_bindings"], { cwd: backend });
  const source = join(backend, "src/types/generated");
  const dest = join(root, "src/types/generated");
  mkdirSync(dest, { recursive: true });
  for (const name of readdirSync(source)) {
    if (name.endsWith(".ts")) cpSync(join(source, name), join(dest, name));
  }
} else if (process.argv[2] === "e2e") {
  run(process.execPath, [join(root, "node_modules/@tauri-apps/cli/tauri.js"),
    "build", "--debug", "--features", "wdio", "--no-bundle", "--config", "src-tauri/tauri.test.conf.json"],
    { env: { ...process.env, CARGO_TARGET_DIR: process.env.FREE_API_EVAL_TARGET_DIR || "target-eval" } });
} else {
  throw new Error("Expected sync-types or e2e");
}
