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
        ['--theme-text-muted','--theme-bg-panel']]) {
        const [lo,hi] = [fg,bg].map(key => luminance(resolve(key))).sort((a,b) => a-b);
        assert.ok((hi+.05)/(lo+.05) >= 4.5, mode+' '+fg+' / '+bg);
    }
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
