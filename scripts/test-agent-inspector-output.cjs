const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const source = fs.readFileSync(require.resolve("../src/components/agent/inspectorOutput.ts"), "utf8");
const compiled = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const output = {};
new Function("exports", compiled.outputText)(output);
const { inspectorOutput } = output;

const failed = { status: "failed" };
const shell = { ...failed, view: { kind: "terminal", exit_code: 1 } };
const receipt = "❌ 执行失败\n命令退出码: 1\n[stderr]\ncat: kinetic-reel/SKILL.md: 没有那个文件或目录";
const once = { error: "", expandOutput: false };
assert.deepEqual(inspectorOutput({ ...shell, rawResult: receipt }, receipt), once);
const result = { stderr: "missing", stdout: "other output" };
assert.deepEqual(inspectorOutput({ ...shell, result }, JSON.stringify(result)), once);
const spawn = { ...failed, view: { kind: "terminal", spawn_error: "ENOENT" } };
assert.deepEqual(inspectorOutput({ ...spawn, result: "ENOENT" }, "ENOENT"), once);
assert.equal(inspectorOutput({ ...spawn, result }, JSON.stringify(result)).error, "missing");
assert.deepEqual(inspectorOutput({ ...failed, result: receipt }, receipt), { error: receipt, expandOutput: false });
assert.deepEqual(inspectorOutput({ status: "success", result: "ok" }, "ok"), { error: "", expandOutput: true });
console.log("Inspector output checks passed");
