// Render the shipped component, open its disclosure and follow the real step event.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const vue = require("vue");
const sfc = require("@vue/compiler-sfc");
const read = name => fs.readFileSync("src/components/agent/" + name + ".vue", "utf8");
const compile = code => ts.transpileModule(code, { compilerOptions: {
    module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
}}).outputText;
const source = sfc.parse(read("AgentDeliveryFacts")).descriptor;
const compiled = sfc.compileScript(source, {id:"facts", inlineTemplate:true});
const mod = {};
new Function("exports", "require", compile(compiled.content))(mod, require);
const steps = [
    {id:"test", stepId:0, status:"failed", view:{kind:"terminal",command:"npm test",exit_code:1}},
    {id:"read", stepId:1, status:"succeeded", view:{kind:"read",path:"app.ts"}},
    {id:"write", stepId:2, status:"succeeded", view:{kind:"write",path:"app.ts"}},
    {id:"edit", stepId:3, status:"succeeded", view:{kind:"diff",path:"app.ts"}},
    {id:"miss", stepId:5, status:"succeeded", view:{kind:"terminal",command:"grep -c old report.md",exit_code:1,outcome:"no_matches"}},
    {id:"cmd", stepId:4, status:"succeeded", view:{kind:"terminal",command:"echo OK",exit_code:0}},
];
const facts = {receipt:"r",notices:["材料已变化"],verification:{status:"verified",evidence:"step_1"},
    review:{status:"passed",model_id:"triage:mechanical_only"}};
const props = vue.reactive({steps, facts, failed:false});
const events = [];
const view = mod.default.setup(props, {});
const render = () => view({$emit:(...args) => events.push(args)}, []);
function nodes(node) {
    if (Array.isArray(node)) return node.flatMap(nodes);
    return node && typeof node === "object" ? [node,...nodes(node.children)] : [node];
}
function text() {return nodes(render()).filter(n=>typeof n === "string").join("");}
assert.match(text(), /1 步曾失败/);
assert.match(text(), /写入 1 个路径/);
assert.match(text(), /仅机械校验/);
assert.doesNotMatch(text(), /已恢复|已重试|验证通过|npm test/);
render().props.onToggle({target:{open:true}});
assert.match(text(), /材料已变化/);
assert.match(text(), /退出码 0/);
assert.match(text(), /收据未附宿主验证/);
const buttons = nodes(render()).filter(n=>n?.type === "button");
assert.equal(buttons.length,5);
assert.match(text(), /检索未命中 · 退出码 1/);
assert.match(text(), /失败 · 退出码 1/);
buttons[0].props.onClick();
assert.deepEqual(events,[["select-step","test"]]);
props.facts.review = {status:"delivered_with_warnings",blocking_count:2};
props.facts.host = {step:1,at:"now",checks:[{id:"build",exit:"0"}]};
assert.match(text(), /带警告交付/);
assert.match(text(), /build · 退出码 0/);
props.facts.review = {status:"taken_over_by_user"};
assert.match(text(), /人工接管/);
props.facts = undefined;
assert.match(text(), /未附收据详情/);
assert.doesNotMatch(text(), /材料已变化|人工接管/);
const stream = read("AgentChatStream");
const status = new Function(compile(stream.slice(stream.indexOf("function planStatus("),stream.indexOf("function planEntries(")))+";return planStatus")();
assert.equal(status(steps),"failed");
assert.equal(status([{status:"challenged"}]),"challenged");
assert.equal(status([{status:"pending"}]),"pending");
assert.equal(status(steps.slice(1)),"succeeded");
console.log("PASS: delivery facts, scope, receipt details, stage status and evidence selection");
