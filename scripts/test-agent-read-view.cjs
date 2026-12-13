// Run: node scripts/test-agent-read-view.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const ts = require('typescript');
const vue = require('vue');
const { parse, compileScript } = require('@vue/compiler-sfc');

function evaluate(source, require, globals = {}) {
    const box = { exports: {} };
    const code = ts.transpileModule(source, {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    vm.runInNewContext(code, { module: box, exports: box.exports, require, console, setTimeout, clearTimeout, ...globals });
    return box.exports;
}

const readOutput = evaluate(fs.readFileSync('src/components/agent/views/readOutput.ts', 'utf8'), require);
const { readOutputLines, highlightReadLines, highlightReadText } = readOutput;
const original = '📄 文件: 目录/canvas.vue | 共 1235 行\n---\n 490:         <div>中文</div>\n 491:             <span>内容</span>\n 492:         </div>\n';
const rows = readOutputLines(original, 490, 492);
assert.equal(rows[0].text, '📄 文件: 目录/canvas.vue | 共 1235 行');
assert.equal(rows[0].number, null);
assert.equal(rows[2].number, 490);
assert.equal(rows[2].text, '<div>中文</div>');
assert.equal(rows[3].text, '    <span>内容</span>', 'relative indentation is preserved');
assert.equal(original.includes('490:         <div>中文</div>'), true, 'original output remains unchanged');
assert.equal(readOutputLines(' 490: a\n 492: b', 490, 492), null, 'gaps must fall back to original output');
assert.equal(readOutputLines(' 491: a', 490, 492), null, 'wrong start must fall back');
assert.equal(readOutputLines(' 490: a\n 491: b', 490, 490), null, 'outside range must fall back');
assert.equal(readOutputLines('plain unnumbered output', 1, 2), null);
assert.equal(readOutputLines(' 490: \t中文\r\n 491: \t\t下一行\r\n', 490, 491)[1].text, '\t下一行');

// Highlight the entire snippet before splitting rows so multiline syntax remains intact.
const commentRows = readOutputLines(' 1: /* comment\n 2: still a comment */\n 3: const value = "中文";', 1, 3);
const colored = highlightReadLines(commentRows, 'file.ts');
assert(colored[0].html.includes('hljs-comment'));
assert(colored[1].html.includes('hljs-comment'));
assert(colored[2].html.includes('hljs-keyword'));
assert(colored[2].html.includes('hljs-string'));
const unescape = html => html.replace(/<[^>]*>/g, '').replace(/&(amp|lt|gt|quot|#x27);/g, (_, entity) => ({amp:'&',lt:'<',gt:'>',quot:'"','#x27':"'"})[entity]);
for (let i = 0; i < colored.length; i++) {
    assert.equal(unescape(colored[i].html), commentRows[i].text, 'highlighting preserves code text');
    assert.equal((colored[i].html.match(/<span\b/g) || []).length, (colored[i].html.match(/<\/span>/g) || []).length, 'each row closes its spans');
}
const unsafe = '<img src=x onerror="alert(1)"> & 中文';
for (const filename of ['a.vue', 'a.ts', 'unknown.txt']) {
    const html = highlightReadText(unsafe, filename);
    assert(!html.includes('<img'), 'file content must never create executable HTML');
    assert.equal(unescape(html), unsafe);
}
assert(highlightReadText('<button class="run">运行</button>', 'canvas.vue').includes('hljs-name'));

// Execute the real compiled setup: an immediate watcher used to read activeTab before initialization.
const descriptor = parse(fs.readFileSync('src/components/agent/AgentInspector.vue', 'utf8')).descriptor;
const stubs = {
    './workerUtils': { extractSubagentsFromStep: () => [], workerStatusText: s => s, formatWorkerName: s => s },
    './diffUtils': { formatStepOperation: s => ({badgeLabel:s.tool}) },
};
const resolveModule = name => {
    if (name === 'vue') return vue;
    if (stubs[name]) return stubs[name];
    if (name === './delegatedTaskState') return evaluate(fs.readFileSync('src/components/agent/delegatedTaskState.ts', 'utf8'), require);
    if (name === './useInspectorTabs') return evaluate(fs.readFileSync('src/components/agent/useInspectorTabs.ts', 'utf8'), resolveModule);
    return {}; // Child rendering and backend calls are outside this setup regression.
};
const component = evaluate(compileScript(descriptor, { id: 'read-inspector-regression' }).content, resolveModule).default;

async function main() {
    const props = vue.reactive({ selectedStep: { id: 'read-first', stepId: 0, tool: 'local_file' }, steps: [], resources: [], llmParseErrors: [] });
    const scope = vue.effectScope();
    const state = scope.run(() => component.setup(props, { expose() {} }));
    assert.equal(state.activeTab.value, 'detail');
    assert.equal(state.selectedAgentId.value, 'master');
    // Passive data refreshes must not steal the user's tab. A user click goes through AgentPanel.
    state.switchTab('team');
    props.selectedStep = { id: 'refreshed', stepId: 1, tool: 'local_file' };
    await vue.nextTick();
    assert.equal(state.activeTab.value, 'team');
    const panel = parse(fs.readFileSync('src/components/AgentPanel.vue', 'utf8')).descriptor.scriptSetup.content;
    const ast = ts.createSourceFile('panel.ts', panel, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
    const clickHandlers = ast.statements.filter(n => ts.isFunctionDeclaration(n)
        && ['clearNarrativeSelection', 'handleStepSelect'].includes(n.name?.text));
    const inspectorCollapsed = vue.ref(true);
    const panelActions = evaluate(clickHandlers.map(fn => fn.getText(ast)).join('\n') + '\nexport { handleStepSelect };',
        require, { inspectorRef: vue.shallowRef(state), inspectorCollapsed, selectedSubpart: vue.ref(null),
            selectedHumanEventId: vue.ref(null), selectedActiveThought: vue.ref(false),
            session: { selectedStep:vue.toRef(props,'selectedStep'), liveStepsRunId:vue.ref('root'), steps:vue.ref([]),
                selectStep(id) { props.selectedStep = { id, stepId: 2, tool: 'local_file' }; } } });
    panelActions.handleStepSelect('read-next');
    await vue.nextTick();
    assert.equal(props.selectedStep.id, 'read-next');
    assert.equal(inspectorCollapsed.value, false);
    assert.equal(state.activeTab.value, 'detail', 'selecting an ordinary step exits the team tab');
    const mainKey = state.activeKey.value;
    assert.equal(state.activeStep.value.step.id, 'read-next');
    panelActions.handleStepSelect('read-next');
    assert.equal(state.tabs.value.length, 2, 'team and one tool detail');
    // Identical labels and repeated step numbers belong to distinct child runs.
    props.teamState = { workers: ['a','b','c'].map(id => ({id, name:'检查', status:'running', steps:[]})) };
    state.selectWorker('a');
    state.activeWorkerTab.value.view.top = 132;
    state.selectWorker('b');
    state.selectWorker('a');
    assert.equal(state.workerTabs.value.length, 2);
    assert.equal(state.activeWorkerTab.value.view.top, 132);
    props.teamState.workers[1].steps.push({stepNumber: 1});
    props.teamState.workers[1].status = 'succeeded';
    assert.equal(state.workerTabs.value[1].count, 1);
    assert.equal(state.workerTabs.value[1].status, 'succeeded');
    state.selectWorker('c');
    state.closeTab(state.workerTabs.value.find(t=>t.id==='b').key);
    assert.equal(state.activeWorkerTab.value.id, 'c');
    state.closeTab(state.workerTabs.value.find(t=>t.id==='c').key);
    assert.equal(state.activeWorkerTab.value.id, 'a');
    state.closeTab(state.workerTabs.value.find(t=>t.id==='a').key);
    assert.equal(state.activeTab.value, 'detail');
    assert.equal(props.teamState.workers.length, 3);
    assert.equal(state.activeKey.value, mainKey);
    const tool = { id: 'read-next', stepId:2, tool:'read', result:'child A' };
    state.openStep(tool, 'tool', props.teamState.workers[0], 'a');
    const firstChild = state.activeKey.value;
    state.openStep({...tool,result:'child B'}, 'tool', props.teamState.workers[1], 'b');
    assert.equal(state.selectedStep.value.result,'child B');
    assert.equal(state.tabs.value.length,4);
    state.activate(firstChild);
    assert.equal(state.selectedStep.value.result,'child A');
    state.openStep(tool, 'thought', props.teamState.workers[0], 'a');
    assert.equal(state.selectedSubpart.value,'thought');
    state.switchTab('context');
    state.switchTab('resources');
    state.switchTab('context');
    assert.equal(state.tabs.value.length,7);
    state.openDiff({filePath:'f',stepId:'1'}, 'a');
    state.openDiff({filePath:'f',stepId:'1'}, 'b');
    assert.equal(state.tabs.value.length,9);
    state.activate(mainKey);
    assert.equal(state.selectedStep.value.tool,'local_file');
    props.childTasks = [{child_run_id:'history',total_steps:12,execution_ended:true,handoff_accepted:true,
        recent_steps:[{seq:12,description:'核验',tool:'read',status:'succeeded'}]}];
    state.selectWorker('history');
    assert.equal(state.activeWorkerTab.value.count,12);
    assert.equal(state.focusedWorker.value.steps[0].stepNumber,12);
    props.sessionId = 'other';
    await vue.nextTick();
    assert.equal(state.tabs.value.length, 0);
    scope.stop();

    // Use the real copy handler; visual common-indent folding must not alter copied evidence.
    let copied;
    const cleanup = [];
    const expandable = evaluate(fs.readFileSync('src/components/agent/views/useExpandable.ts', 'utf8'), () => vue);
    const readDescriptor = parse(fs.readFileSync('src/components/agent/views/ReadView.vue', 'utf8')).descriptor;
    const readComponent = evaluate(compileScript(readDescriptor, { id: 'read-copy-regression' }).content, name => {
        if (name === 'vue') return { ...vue, onBeforeUnmount: callback => cleanup.push(callback) };
        if (name === './useExpandable') return expandable;
        if (name === './readOutput') return readOutput;
        return {};
    }, { navigator: { clipboard: { async writeText(text) { copied = text; } } } }).default;
    const readState = readComponent.setup({ view: { path: '目录/canvas.vue', start_line: 490, end_line: 492 }, detail: true, output: original }, { expose() {} });
    await readState.copyOutput();
    assert.equal(copied, original, 'copy preserves the exact original output including indentation');
    assert.equal(readState.copyLabel.value, '已复制');
    cleanup.forEach(callback => callback());
    console.log('PASS: numbered output, multiline syntax highlighting, escaped HTML, Unicode/CRLF, initial selection, tab switching and exact original copy');
}
main().catch(error => { console.error(error); process.exitCode = 1; });
