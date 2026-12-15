const assert = require('node:assert/strict');
const fs = require('node:fs');
const ts = require('typescript');
const vue = require('vue');
const compiler = require('@vue/compiler-sfc');

const read = path => fs.readFileSync('src/components/' + path, 'utf8');
const compile = code => ts.transpileModule(code, {compilerOptions: {
    module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
}}).outputText;
const api = {};
new Function('exports', compile(read('agent/workbenchLayout.ts')))(api);
const { inspectorLayout, readingSize } = api;
assert.equal(inspectorLayout(1440 - 228, 0, false).width, 446);
assert.equal(inspectorLayout(1212, 480, false).width, 480);
assert.equal(inspectorLayout(1212, 480, true).width, 580);
assert.equal(inspectorLayout(1212, NaN, false).width, 446);
assert.equal(inspectorLayout(863, 480, false).overlay, true);
assert.equal(inspectorLayout(864, 480, false).overlay, false);
for (let width = 864; width <= 2560; width += 7) {
    for (const saved of [0, 340, 480, 1024, 3000]) {
        for (const wide of [true, false]) {
            const layout = inspectorLayout(width, saved, wide);
            assert(layout.width >= 340 && width - layout.width - 6 >= 500);
        }
    }
}
assert.deepEqual(['compact','standard','comfortable','unknown'].map(readingSize),[12,15,16,15]);

// Compile the real settings section and exercise its selected state and emitted events.
const settings = compiler.parse(read('agent/AgentSettingsDrawer.vue')).descriptor.template.content;
const start = settings.indexOf('<section>');
const section = settings.slice(start, settings.indexOf('</section>', start) + '</section>'.length);
const render = new Function('Vue', require('@vue/compiler-dom').compile(section, {mode:'function'}).code)(vue);
const events = [];
const nodes = v => Array.isArray(v) ? v.flatMap(nodes) : v && typeof v === 'object' ? [v,...nodes(v.children)] : [];
const buttons = nodes(render({...api, readingMode:'standard', $emit:(...args) => events.push(args)},[]))
    .filter(v => v.type === 'button');
assert.deepEqual(buttons.slice(1).map(b => b.props['aria-pressed']), [false,true,false]);
buttons[3].props.onClick();
buttons[0].props.onClick();
assert.deepEqual(events,[['update:readingMode','comfortable'],['reset-width']]);

// Run the panel's pointer handlers without starting Tauri or a real task.
const panel = compiler.parse(read('AgentPanel.vue')).descriptor.scriptSetup.content;
const handlers = panel.slice(panel.indexOf('const readingMode ='), panel.indexOf('function openPromptContextInspector'));
const window = new EventTarget();
const document = {body:{style:{cursor:'default', userSelect:'text'}}};
const state = new Function('env', 'const {useStorage,useElementSize,ref,computed,inspectorLayout,onBeforeUnmount,window,document}=env;'+
    compile(handlers)+';return {availableWidth,layout,preferredWidth,inspectorCollapsed,startResize,nudgeWidth,resetWidth,toggleInspectorWide}')({
        ...vue, window, document, inspectorLayout, onBeforeUnmount:()=>{},
        useStorage:(_,initial)=>vue.ref(initial), useElementSize:()=>({width:vue.ref(1212)}),
    });
state.inspectorCollapsed.value = false;
state.startResize({button:0,clientX:600,preventDefault(){}});
window.dispatchEvent(Object.assign(new Event('mousemove'),{clientX:540}));
assert.equal(state.layout.value.width,506);
assert.equal(state.preferredWidth.value,0);
window.dispatchEvent(new Event('mouseup'));
assert.equal(document.body.style.cursor,'default');
assert.equal(state.preferredWidth.value,506);
state.availableWidth.value = 876;
assert.equal(state.layout.value.width,370);
state.availableWidth.value = 1212;
assert.equal(state.layout.value.width,506);
state.toggleInspectorWide();
assert.equal(state.layout.value.width,580);
state.toggleInspectorWide();
assert.equal(state.layout.value.width,506);
state.nudgeWidth(-24);
assert.equal(state.preferredWidth.value,482);
state.resetWidth();
assert.equal(state.layout.value.width,446);
console.log('PASS: workspace widths, display options, resize, narrow window, wide mode and reset');

// Exercise the same pointer capture and width preference used by the navigation divider.
const navigationSource = compiler.parse(read('../views/AgentView.vue')).descriptor.scriptSetup.content;
const navigationCode = navigationSource.slice(navigationSource.indexOf('const sidebarWidth ='), navigationSource.indexOf('const mobileSidebarOpen ='));
const nav = new Function('env', 'const {ref,computed,useStorage,useWindowSize,navigationLayout,navigationDefault,navigationMin}=env;'+
    compile(navigationCode)+';return {navigation,sidebarWidth,viewportWidth,startSidebarDrag,moveSidebarDrag,endSidebarDrag}')({
    ...vue, ...api, useStorage:(_,initial)=>vue.ref(initial), useWindowSize:()=>({width:vue.ref(1440)}),
});
assert.equal(nav.navigation.value.width,268);
const pointer = {pointerId:1,button:0,isPrimary:true,clientX:267,currentTarget:{setPointerCapture:id=>assert.equal(id,1)}};
nav.startSidebarDrag(pointer);
nav.moveSidebarDrag({...pointer,clientX:306});
assert.equal(nav.navigation.value.width,307);
assert.equal(nav.sidebarWidth.value,268);
nav.endSidebarDrag(pointer);
assert.equal(nav.sidebarWidth.value,307);
nav.startSidebarDrag({...pointer,clientX:307});
nav.moveSidebarDrag({...pointer,clientX:800});
nav.endSidebarDrag(pointer);
assert.equal(nav.navigation.value.width,440);
nav.viewportWidth.value = 900;
assert.equal(nav.navigation.value.width,360);
assert.equal(api.inspectorLayout(900-nav.navigation.value.width, 0, false).overlay,true);
nav.viewportWidth.value = 1440;
assert.equal(nav.navigation.value.width,440);
assert.equal(api.navigationLayout(1440,10).width,220);

// Use the compiled header so a missing tool or duplicated row fails this check.
const header = compiler.parse(read('AgentPanel.vue')).descriptor.template.content.match(/<header ref="headerElement"[\s\S]*?<\/header>/)[0];
const headerRender = new Function('Vue',require('@vue/compiler-dom').compile(header,{mode:'function'}).code)(vue);
const ctx = {session:{stateMeta:{value:{category:'运行中'}},runState:{value:'running'},isRunning:{value:true},
    stopRequested:{value:false},teamState:{value:{workers:[{}]}},logContext:{value:false}},telemetry:{elapsedLabel:'00:18'},
    activeProModelName:'model',activeFlashModelName:'model',activeReasoningProfileLabel:'high',inspectorCollapsed:true,
    forking:false,headerMenu:null,closeHeaderMenu(){},toggleHeaderMenu(){},toggleInspectorCollapse(){},openSettings(){},
    currentTurnIndex:1,totalTurnsCount:1,totalAllStepsCount:2,totalAllStagesCount:1,openPromptContextInspector(){}};
const renderHeader = () => nodes(headerRender(ctx,[])).filter(n=>n?.props);
assert(!renderHeader().some(n=>n.props.class==='header-popover action-list'));
ctx.headerMenu='actions';
assert.equal(renderHeader().filter(n=>n.props.class?.includes('menu-action')).length,4);
ctx.headerMenu='stats';
assert.equal(renderHeader().filter(n=>n.props.class==='telemetry-node').length,8);
console.log('PASS: navigation capture, saved width bounds and header disclosure');

// A legacy V2 preference must not change the initial palette.
const rootElement = { dataset: {} };
const bootScript = fs.readFileSync('index.html','utf8').match(/<script>([\s\S]*?)<\/script>/)[1];
new Function('document','localStorage',bootScript)({documentElement:rootElement},{getItem:()=> 'v2'});
assert.equal(rootElement.dataset.appearance, 'v3');
assert.match(read('../views/AgentView.vue'), /class="app-layout" data-appearance="v3"/);
assert.doesNotMatch(read('../views/AgentView.vue'), /appearance-switch|appearance-choice/);
assert.match(panel, /useStorage\("agent.v3.reading-mode", "comfortable"\)/);

const themeSheet = require('postcss').parse(require('node:fs').readFileSync('src/themes.css', 'utf8'));
function luminance(hex) {
    const full = hex.length === 4 ? hex.slice(1).replace(/./g, '$&$&') : hex.slice(1);
    const [r,g,b] = full.match(/../g).map(pair => {
        const x = parseInt(pair,16) / 255;
        return x <= .04045 ? x / 12.92 : ((x + .055) / 1.055) ** 2.4;
    });
    return .2126*r + .7152*g + .0722*b;
}
for (const mode of ['dark','light']) {
    const tokens = {};
    themeSheet.walkRules(rule => {
        if ([':root', ':root[data-theme="'+mode+'"]', ':root[data-appearance="v3"]',
             ':root[data-theme="'+mode+'"][data-appearance="v3"]'].includes(rule.selector)) {
            rule.walkDecls(d => { tokens[d.prop] = d.value; });
        }
    });
    const resolve = name => tokens[name].replace(/var\((--[\w-]+)\)/g, (_,key) => resolve(key));
    for (const [fg,bg] of [['--on-accent','--primary-fill'],['--on-accent','--primary-hover'],
        ['--theme-text-primary','--theme-bg-base'],['--theme-text-secondary','--theme-bg-raised'],
        ['--theme-text-muted','--theme-bg-panel'],
        ['--theme-md-body','--theme-bg-base'],['--theme-md-code-fg','--theme-bg-base']]) {
        const [lo,hi] = [fg,bg].map(key => luminance(resolve(key))).sort((a,b) => a-b);
        assert.ok((hi+.05)/(lo+.05) >= 4.5, mode+' '+fg+' / '+bg);
    }
    assert.notEqual(resolve('--theme-md-body'), resolve('--theme-text-primary'), mode+' md-body vs text-primary');
    assert.notEqual(resolve('--theme-md-code-fg'), resolve('--theme-md-body'), mode+' md-code-fg vs md-body');
    assert.notEqual(resolve('--theme-md-code-fg'), resolve('--theme-text-primary'), mode+' md-code-fg vs text-primary');
    assert.notEqual(resolve('--theme-md-code-border'), 'transparent', mode+' md-code-border');
}
console.log('PASS: global appearance and light/dark text contrast');

const streamSource = read('agent/AgentChatStream.vue');
const motionSource = streamSource.slice(streamSource.indexOf('let streamReady ='),streamSource.indexOf('</script>'));
let mountStream, reducedMotion = false, now = 0;
const motionProps = {viewActive:true,isRunning:true};
const animations = [];
const liveEntry = new Function('props','onMounted','document','window','performance',
    compile(motionSource)+';return vLiveEntry')(motionProps, fn => {mountStream = fn;},
    {documentElement: rootElement}, {matchMedia: () => ({matches:reducedMotion})}, {now:()=>now});
const mountEntry = value => liveEntry.mounted({animate:(frames, options) => animations.push(options.duration)}, {value});
mountEntry('live-user-goal');
mountStream();
mountEntry('history-user-1');
mountEntry('live-user-goal');
mountEntry('live-plan-1');
mountEntry('live-plan-2');
now += 220;
mountEntry('live-plan-3');
mountEntry('live-completion');
reducedMotion = true;
mountEntry('live-user-goal');
reducedMotion = false;

assert.deepEqual(animations,[200,180,180,220]);
console.log('PASS: live entrance timing, history, batching and reduced motion');

// Shared inspector tabs: template wiring.
const inspectorRaw = read('agent/AgentInspector.vue');
const inspectorTpl = compiler.parse(inspectorRaw).descriptor.template.content;
assert.match(inspectorTpl, /v-if="showMetrics && !currentTab" class="inspector-metrics"/);
assert.match(inspectorTpl, /<FileDiffViewer[\s\S]*?:key="activeKey"/);
assert.match(inspectorTpl, /:title="tab\.member \? '关闭标签，任务继续运行' : '关闭标签'"/);
assert.match(inspectorTpl, /@auxclick\.middle\.prevent="closeTab\(tab\.key\)"/);
assert.match(inspectorTpl, /@dblclick="pinTab\(tab\.key\)"/);
assert.match(inspectorTpl, /closeOtherTabs\(\)/);
assert.match(inspectorTpl, /toggle-maximize/);
assert.match(inspectorTpl, /toggleNavMenu\('add'\)/);
assert.match(inspectorTpl, /toggleNavMenu\('more'\)/);
assert.match(inspectorTpl, /togglePinTab\(activeKey\)/);
assert.ok((inspectorTpl.match(/v-if="!maximized"/g) || []).length >= 2, 'maximize/restore icon toggles in both tab bar and empty header');
assert.match(read('agent/InspectorCanvasPreview.vue'), /v-else-if="hasPreviewContent"\s+:key="tabKey"/);
const panelRaw = read('AgentPanel.vue');
const panelTpl = compiler.parse(panelRaw).descriptor.template.content;
assert.match(panelTpl, /is-maximized/);
assert.match(panelTpl, /@toggle-maximize="inspectorMaximized = !inspectorMaximized"/);
assert.match(panelRaw, /function onMaximizeEscape\(/);

// Executable composable behaviour.
const mod = { exports: {} };
const requireMap = {
    vue,
    './delegatedTaskState': { historicalWorkerSnapshot: w => w },
    './diffUtils': { formatStepOperation: step => ({ badgeLabel: step.tool }) },
    './workerUtils': { formatWorkerName: n => n, workerStatusText: st => st },
};
new Function('module', 'exports', 'require', compile(read('agent/useInspectorTabs.ts')))(mod, mod.exports, n => requireMap[n]);
const { useInspectorTabs, MAX_OPEN_TABS } = mod.exports;

function makeTabs(overrides = {}) {
    const props = vue.reactive({
        sessionId: 'draft-1', mainRunId: 'run-1', collapsed: false,
        steps: [{ id: 'step-1', stepId: 0, tool: 'shell', status: 'running', description: 'run test', timestamp: 1 }],
        selectedStep: null, selectedSubpart: null, activePreviewContent: '# Preview', childTasks: [],
        teamState: { workers: [{ id: 'w-1', name: 'worker-1', status: 'running',
            steps: [{ stepNumber: 1, title: 'read', tool: 'read_file', status: 'running', description: 'reading' }] }] },
        ...overrides,
    });
    const el = () => vue.shallowRef(undefined);
    const panes = { stepPane: el(), previewPane: el(), teamPane: el(), contextPane: el(), resourcesPane: el(), diffPane: el(), tabStrip: el() };
    const customDiffPayload = vue.ref(null);
    const displayedWorkersList = vue.computed(() => props.teamState.workers);
    const api = useInspectorTabs({
        sessionId: () => props.sessionId, mainRunId: () => props.mainRunId, collapsed: () => props.collapsed,
        steps: () => props.steps, selectedStepProp: () => props.selectedStep, selectedSubpartProp: () => props.selectedSubpart,
        teamStep: () => null, childTasks: () => props.childTasks, activePreviewContent: () => props.activePreviewContent,
        displayedWorkersList, effectiveDiffPayload: () => customDiffPayload.value, customDiffPayload,
        allFilesFromSteps: vue.computed(() => []),
        extractSubagents: (_s, _l, workers) => workers, emitSelectStep: () => {}, panes,
    });
    return { props, panes, customDiffPayload, ...api };
}
const mkStep = (n, extra = {}) => ({ id: 'step-' + n, stepId: n, tool: 'read', action: 'read', status: 'succeeded', description: 'd' + n, timestamp: n, ...extra });

// Scroll persistence for non-step tabs, with hidden-container guard.
{
    const t = makeTabs();
    const ctxEl = { scrollTop: 240, clientHeight: 300, clientWidth: 400 };
    t.panes.contextPane.value = ctxEl;
    t.switchTab('context');
    t.recordActiveScroll({ target: ctxEl });
    assert.equal(t.currentTab.value.top, 240);
    ctxEl.clientHeight = 0; ctxEl.scrollTop = 0;
    t.switchTab('team');
    assert.equal(t.opened.value.find(x => x.key === 'context').top, 240, 'hidden container must not wipe scroll');
    const diffEl = { scrollTop: 180, clientHeight: 400, clientWidth: 420, matches: () => true };
    t.panes.diffPane.value = { querySelector: () => diffEl };
    t.openDiff({ filePath: 'src/a.ts', fileName: 'a.ts', viewAll: true });
    assert.equal(t.currentTab.value.label, '全部变更');
    t.recordActiveScroll({ target: diffEl });
    assert.equal(t.currentTab.value.top, 180);
    t.handleDiffFileSelect({ filePath: 'src/b.ts', fileName: 'b.ts', stepId: 'step-2' });
    assert.equal(t.currentTab.value.label, '变更 · b.ts');
    assert.equal(t.currentTab.value.top, 0);
    assert.equal(diffEl.scrollTop, 0);
}

// Preview slot, pinning, reorder and bulk close.
{
    const t = makeTabs();
    const open = (n, options) => t.openStep(mkStep(n), 'tool', undefined, 'run-1', [], options);
    open(1, { preview: true });
    open(2, { preview: true });
    assert.equal(t.opened.value.length, 1, 'single click reuses the preview slot');
    assert.equal(t.opened.value[0].step.id, 'step-2');
    t.pinTab(t.opened.value[0].key);
    open(3, { preview: true });
    assert.equal(t.opened.value.length, 2, 'pinned tab survives the next preview');
    open(3, { preview: true });
    assert.equal(t.opened.value.length, 2, 'repeat preview open does not duplicate');
    assert.equal(t.tabs.value[1].preview, true);
    t.togglePinTab(t.tabs.value[1].key);
    assert.equal(t.tabs.value[1].preview, false, 'togglePinTab pins preview tab');
    t.togglePinTab(t.tabs.value[1].key);
    assert.equal(t.tabs.value[1].preview, true, 'togglePinTab converts pinned tab back to preview');
    open(3);
    assert.equal(t.tabs.value[1].preview, false, 'explicit open pins');
    t.switchTab('context');
    const [a, b, c] = t.opened.value.map(x => x.key);
    t.reorderTab(c, a);
    assert.deepEqual(t.opened.value.map(x => x.key), [c, a, b]);
    t.closeOtherTabs(a);
    assert.deepEqual(t.opened.value.map(x => x.key), [a]);
    assert.equal(t.activeKey.value, a);
    t.closeAllTabs();
    assert.equal(t.opened.value.length, 0);
    assert.equal(t.activeTab.value, 'detail');
}

// Tab count and cached traces are bounded; the active tab is never evicted.
{
    const t = makeTabs();
    for (let n = 0; n < MAX_OPEN_TABS + 6; n++) t.openStep(mkStep(n), 'tool', undefined, 'run-1', []);
    assert.equal(t.opened.value.length, MAX_OPEN_TABS);
    assert(t.opened.value.some(x => x.key === t.activeKey.value));
    const w = makeTabs();
    for (let n = 0; n < 9; n++) {
        w.selectWorker('w' + n, { id: 'w' + n, name: 'w' + n, status: 'succeeded' });
        w.opened.value.at(-1).view.trace = { steps: [], summary: '', goal: '' };
    }
    w.switchTab('team');
    assert(w.opened.value.filter(x => x.kind === 'worker' && x.view.trace).length <= 6);
}

// Draft promotion keeps tabs; switching to another real session clears them.
(async () => {
    const t = makeTabs();
    t.switchTab('context');
    t.props.sessionId = 'real-1';
    await vue.nextTick();
    assert.equal(t.opened.value.length, 1, 'draft promotion keeps tabs');
    t.props.sessionId = 'real-2';
    await vue.nextTick();
    assert.equal(t.opened.value.length, 0, 'different session clears tabs');
})().catch(err => { console.error(err); process.exit(1); });

// Child-worker step tabs follow live updates.
{
    const t = makeTabs();
    const owner = t.props.teamState.workers[0];
    t.openStep({ id: 'w-1/1', stepId: 0, tool: 'read_file', action: 'read_file', status: 'running', description: 'reading', timestamp: 1 }, 'tool', owner, 'w-1', []);
    assert.equal(t.selectedStep.value.status, 'running');
    t.props.teamState.workers[0].steps[0] = { stepNumber: 1, title: 'read', tool: 'read_file', status: 'succeeded', description: 'done', result: 'ok', durationMs: 42, timestamp: 2 };
    assert.equal(t.selectedStep.value.status, 'succeeded');
    assert.equal(t.selectedStep.value.result, 'ok');
}

// Hidden stream container must not clobber workerPosition.top.
const onStreamScrollCode = streamSource.slice(streamSource.indexOf('function onStreamScroll(event: Event)'), streamSource.indexOf('function resumeLiveFollow()'));
const workerPos = { top: 315, plans: {} };
const scrollFn = new Function('props', 'isNearBottom', 'navigationLeavingBottom', 'followLiveTail', 'programmaticScrollTop', 'followLatest', 'scheduleQuestionPosition',
    compile(onStreamScrollCode) + ';return onStreamScroll')({ workerPosition: workerPos }, () => false, false, vue.ref(false), null, () => {}, () => {});
scrollFn({ currentTarget: { scrollTop: 0, clientHeight: 0, clientWidth: 0 } });
assert.equal(workerPos.top, 315);
scrollFn({ currentTarget: { scrollTop: 420, clientHeight: 500, clientWidth: 400 } });
assert.equal(workerPos.top, 420);
assert.match(streamSource, /onBeforeUnmount\(\(\) => \{\s*const el = streamElement\.value;\s*if \(props\.workerPosition && el && el\.clientHeight > 0 && el\.clientWidth > 0\)/);

// Settled worker traces are cached across remounts and never flash a failure while running.
const workerStreamScript = compiler.parse(read('agent/AgentWorkerStream.vue')).descriptor.scriptSetup.content;
const traceWatchCode = workerStreamScript.slice(workerStreamScript.indexOf('const running ='), workerStreamScript.indexOf('const answer ='));
(async () => {
    let calls = 0;
    const pos = { plans: {} };
    const wProps = vue.reactive({ worker: { status: 'running' }, task: { child_run_id: 'child-1' }, position: pos,
        loadTrace: async () => { calls++; return calls === 1 ? undefined : { steps: [{ id: 'history-1', stepId: 0 }], summary: 'done', goal: 'g' }; } });
    const mountWorker = () => new Function('env', `const {computed,ref,shallowRef,watch,props}=env;${compile(traceWatchCode)};return {running,trace,loadFailed};`)({ ...vue, props: wProps });
    const first = mountWorker();
    await new Promise(r => setTimeout(r, 0));
    assert.equal(calls, 1);
    assert.equal(first.loadFailed.value, false);
    wProps.worker.status = 'succeeded';
    await vue.nextTick();
    await new Promise(r => setTimeout(r, 0));
    assert.equal(calls, 2);
    assert.equal(pos.traceSettled, true);
    const second = mountWorker();
    await new Promise(r => setTimeout(r, 0));
    assert.equal(calls, 2);
    assert.equal(second.trace.value.summary, 'done');
    console.log('PASS: single-layer tabs, preview/pin/reorder/bulk close, bounds, draft promotion, live sync, scroll guards, trace cache');
})().catch(err => { console.error(err); process.exit(1); });

// Maximize and temporary widening in the real panel handlers.
{
    const code = panel.slice(panel.indexOf('const readingMode ='), panel.indexOf('function openPromptContextInspector'));
    const win = new EventTarget();
    const s = new Function('env', 'const {useStorage,useElementSize,ref,computed,inspectorLayout,onBeforeUnmount,window,document}=env;' +
        compile(code) + ';return {layout,inspectorMaximized,autoWide,wide,toggleInspectorWide,resetWidth}')({
        ...vue, window: win, document: { body: { style: {} } }, inspectorLayout, onBeforeUnmount: () => {},
        useStorage: (_, init) => vue.ref(init), useElementSize: () => ({ width: vue.ref(1212) }) });
    assert.equal(s.inspectorMaximized.value, false);
    s.autoWide.value = true;
    assert.equal(s.layout.value.width, 580, 'temporary widening applies');
    s.autoWide.value = false;
    assert.equal(s.layout.value.width, 446, 'temporary widening can be released without touching the saved width');
    s.autoWide.value = true;
    s.toggleInspectorWide();
    assert.equal(s.wide.value, false, 'double click narrows an auto-widened panel');
    assert.equal(s.autoWide.value, false);
    assert.equal(s.layout.value.width, 446);
    console.log('PASS: maximize state and temporary widening');
}

// Split-pane layout bounds and ratio clamping.
{
    const { splitPaneLayout, splitMinWorkspaceWidth, splitPaneMinWidth, splitDividerWidth } = api;
    assert.equal(splitMinWorkspaceWidth, 820);
    assert.equal(splitPaneMinWidth, 360);
    assert.equal(splitPaneLayout(splitMinWorkspaceWidth - 1, 0.5).canSplit, false);
    assert.equal(splitPaneLayout(splitMinWorkspaceWidth, 0.5).canSplit, true);
    assert.equal(splitPaneLayout(NaN, NaN).canSplit, false);
    assert.equal(splitPaneLayout(NaN, NaN).leftWidth, 0);
    const half = splitPaneLayout(1206, 0.5);
    assert.equal(half.leftWidth, 600);
    assert.equal(half.rightWidth, 600);
    assert.equal(half.leftWidth + half.rightWidth + splitDividerWidth, 1206);
    const minClamped = splitPaneLayout(1206, 0.05);
    assert.equal(minClamped.leftWidth, splitPaneMinWidth);
    assert.equal(minClamped.rightWidth, 1206 - splitDividerWidth - splitPaneMinWidth);
    const maxClamped = splitPaneLayout(1206, 0.99);
    assert.equal(maxClamped.rightWidth, splitPaneMinWidth);
    assert.equal(maxClamped.leftWidth, 1206 - splitDividerWidth - splitPaneMinWidth);
    console.log('PASS: splitPaneLayout bounds, thresholds and ratio clamping');
}

// Multi-tab + split-pane session workbench state machine.
{
    const wbMod = { exports: {} };
    new Function('module', 'exports', 'require', compile(read('agent/useSessionWorkbench.ts')))(
        wbMod,
        wbMod.exports,
        name => (name === 'vue' ? vue : undefined),
    );
    const { useSessionWorkbench } = wbMod.exports;
    const wb = useSessionWorkbench();

    assert.equal(wb.openSession('s1').status, 'opened');
    assert.equal(wb.activeSessionId.value, 's1');
    assert.equal(wb.isSplit.value, false);
    assert.equal(wb.splitRight().status, 'needs_new_draft');
    assert.equal(wb.openSession('s1', 'right').status, 'already_sole_left');

    assert.equal(wb.openSession('s2').status, 'opened');
    assert.deepEqual(wb.leftTabIds.value, ['s1', 's2']);
    assert.equal(wb.activeSessionId.value, 's2');

    // Split right picks neighbor s1 and focuses right pane.
    const splitRes = wb.splitRight();
    assert.equal(splitRes.status, 'split');
    assert.equal(splitRes.sessionId, 's1');
    assert.equal(wb.isSplit.value, true);
    assert.deepEqual(wb.leftTabIds.value, ['s2']);
    assert.deepEqual(wb.rightTabIds.value, ['s1']);
    assert.equal(wb.focusedPane.value, 'right');
    assert.equal(wb.activeSessionId.value, 's1');
    assert.deepEqual(wb.visibleSessionIds.value, ['s2', 's1']);

    // Opening an already-open session in the other pane focuses it without duplicating.
    assert.equal(wb.openSession('s2').status, 'activated');
    assert.equal(wb.focusedPane.value, 'left');
    assert.equal(wb.activeSessionId.value, 's2');

    // Open s3 in focused (left) pane, reorder left tabs, then move s3 to right.
    assert.equal(wb.openSession('s3').status, 'opened');
    assert.deepEqual(wb.leftTabIds.value, ['s2', 's3']);
    assert.equal(wb.reorderTab('left', 1, 0), true);
    assert.deepEqual(wb.leftTabIds.value, ['s3', 's2']);
    assert.equal(wb.moveTabToPane('s3', 'right', 0), true);
    assert.deepEqual(wb.leftTabIds.value, ['s2']);
    assert.deepEqual(wb.rightTabIds.value, ['s3', 's1']);
    assert.equal(wb.rightActiveId.value, 's3');

    // Swap panes flips lists, active tabs, and focus.
    wb.swapPanes();
    assert.deepEqual(wb.leftTabIds.value, ['s3', 's1']);
    assert.deepEqual(wb.rightTabIds.value, ['s2']);
    assert.equal(wb.leftActiveId.value, 's3');
    assert.equal(wb.rightActiveId.value, 's2');
    assert.equal(wb.focusedPane.value, 'left');

    // Draft promotion updates open tab IDs cleanly without breaking split.
    assert.equal(wb.openSession('draft-9', 'right').status, 'opened');
    wb.promoteSession('draft-9', 'real-9');
    assert.deepEqual(wb.rightTabIds.value, ['s2', 'real-9']);
    assert.equal(wb.rightActiveId.value, 'real-9');

    // Closing split merges tabs back to left while preserving focused active tab.
    wb.closeSplit('right');
    assert.equal(wb.isSplit.value, false);
    assert.deepEqual(wb.leftTabIds.value, ['s3', 's1', 's2', 'real-9']);
    assert.equal(wb.leftActiveId.value, 'real-9');

    // Prune deleted & syncAvailable fallback.
    wb.pruneDeleted('real-9');
    assert.equal(wb.leftActiveId.value, 's2');
    wb.syncAvailable(new Set(['s1', 's9']), 's9');
    assert.deepEqual(wb.leftTabIds.value, ['s1']);
    wb.syncAvailable(new Set(['s9']), 's9');
    assert.deepEqual(wb.leftTabIds.value, ['s9']);
    assert.equal(wb.leftActiveId.value, 's9');
    console.log('PASS: useSessionWorkbench multi-tab & split-pane state machine');
}

// Template wiring for multi-tab bar and split-view panes.
{
    const agentViewRaw = read('../views/AgentView.vue');
    assert.match(agentViewRaw, /<AgentSessionTabBar/);
    assert.match(agentViewRaw, /workbench-split-divider/);
    assert.match(agentViewRaw, /:split-active="effectiveSplit"/);
    assert.match(agentViewRaw, /:pane-focused="/);
    assert.match(panelRaw, /props\.splitActive/);
    assert.match(panelRaw, /props\.paneFocused/);
    assert.match(agentViewRaw, /projectNamesById/);
    assert.match(agentViewRaw, /projectName:\s*tab\.projectId\s*\?\s*projectNamesById\.value\[tab\.projectId\]\s*:\s*undefined/);
    const tabBarRaw = read('agent/AgentSessionTabBar.vue');
    assert.match(tabBarRaw, /tab-project-badge/);
    assert.match(tabBarRaw, /tab\.projectName/);
    assert.match(tabBarRaw, /-webkit-user-select:\s*none/);
    assert.match(tabBarRaw, /-webkit-user-drag:\s*none/);
    assert.doesNotMatch(tabBarRaw, /draggable="true"/);
    assert.match(tabBarRaw, /DRAG_THRESHOLD_PX/);
    assert.match(tabBarRaw, /@selectstart\.prevent/);
    assert.match(tabBarRaw, /<span>分屏<\/span>/);
    const pluginViewRaw = read('../views/PluginView.vue');
    assert.match(pluginViewRaw, /\.plugin-card\s*\{[\s\S]*?min-width:\s*0/);
    assert.match(pluginViewRaw, /\.card-desc\s*\{[\s\S]*?overflow-wrap:\s*anywhere/);
    assert.match(streamSource, /watch\(\(\)\s*=>\s*props\.viewActive,[\s\S]*?flush:\s*"sync"/);
    assert.match(streamSource, /function recordVisibleStreamScroll\(/);
    assert.match(streamSource, /function applySavedStreamScroll\(/);
    assert.match(streamSource, /savedAtBottom/);
    assert.match(streamSource, /restoringScroll/);
    console.log('PASS: AgentView and AgentPanel split-pane wiring, scroll preservation, and project tab badges');
}
