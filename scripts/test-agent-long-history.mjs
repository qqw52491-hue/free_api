import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp, nextTick } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import AgentPanel from '/src/components/AgentPanel.vue';
const traces = Array.from({length:80}, (_,i) => {
    const time = new Date(1700000000000+i*10000).toISOString();
    return {
        id:'run-'+i, goal:'question '+i, status:'succeeded', started_at:time, updated_at:time,
        completed_at:time, completion:{summary:'answer '+i},
        steps:Array.from({length:23}, (_,j) => ({
            id:j, tool:'local_shell', action:'exec', command:{command:'echo '+j},
            description:'read '+j, plan_id:'plan', plan_title:'work', status:'succeeded',
            detail_seq:100+j, output_id:i+'-'+j, view:{kind:'terminal',command:'echo '+j,output_tail:'tail '+j}
        })),
    };
});
window.reads = [];
mockIPC((cmd,args) => {
    if (cmd === 'get_session_run_traces') {
        window.compact = args.compact;
        return traces;
    }
    if (cmd === 'get_session_step_output') {
        reads.push(args);
        if (args.seq === 100) return new Promise(resolve => window.resolveFirst = resolve);
        if (args.seq === 102 && !window.failed) { window.failed = true; throw Error('read failure'); }
        return 'original-'+args.outputId;
    }
    if (cmd === 'control_child_task') return {tasks:[]};
    if (cmd === 'get_agent_checkpoint') return null;
    return [];
}, {shouldMockEvents:true});
const app = createApp(AgentPanel,{panelId:'history-test',allModels:[]});
app.config.warnHandler = () => {};
const vm = app.mount('#app');
window.testSession = vm.$.setupState.session;
window.root = document.querySelector('.process-tree');
window.lastPlan = () => Array.from(root.querySelectorAll('.history-plan')).at(-1);
window.step = n => lastPlan().querySelectorAll('[data-preview-run-id]')[n];
window.frame = () => nextTick().then(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))));
`;
const style = 'html,body,#app{margin:0;height:100%;display:flex;flex-direction:column;width:100%}';
const output = 'document.querySelector(".inspector-scroll")?.textContent';

await withAgentBrowser({ entry, style }, async ({ evaluate, waitFor }) => {
    await waitFor('window.root && lastPlan() && step(3)', 'last saved plan');
    await evaluate('frame()');
    assert.equal(await evaluate('compact && reads.length === 0'), true);
    assert.equal(await evaluate('!!step(4)'), false);
    await evaluate('lastPlan().querySelector(".ambient-stream-expand-btn").click();frame()');
    assert.equal(await evaluate('!!step(22)'), true);
    await evaluate('step(0).click();frame()');
    await waitFor('reads.length === 1', 'first output requested');
    assert.deepEqual(await evaluate('reads[0]'), {sessionId:'history-test', runId:'run-79',seq:100,outputId:'79-0'});
    await evaluate('step(1).click();frame()');
    await waitFor(output+'.includes("original-79-1")', 'second output');
    await evaluate('resolveFirst("late-first");frame()');
    assert.equal(await evaluate(output+'.includes("late-first")'), false);
    await evaluate('step(0).click();frame()');
    await waitFor(output+'.includes("late-first")', 'cached first output');
    assert.equal(await evaluate('reads.length'), 2);
    await evaluate('step(2).click();frame()');
    await waitFor(output+'.includes("read failure")', 'error placeholder');
    await evaluate('document.querySelector(".inspector-scroll [role=status] button").click();frame()');
    await waitFor(output+'.includes("original-79-2")', 'retry');
    await evaluate('document.querySelector("[title=收起面板]").click();lastPlan().querySelector(".ambient-stream-expand-btn").click();frame()');
    await evaluate('testSession.isRunning.value=true;frame()');
    assert.equal(await evaluate('!!step(4)'), false, 'a new run must leave history folded');
    await evaluate('testSession.isRunning.value=false;frame()');
    await evaluate('root.querySelector(".history-load-all").click();frame()');
    await waitFor('root.querySelectorAll(".history-plan").length===80', 'all history positions');
    assert(await evaluate('root.querySelectorAll("[data-preview-run-id]").length < 100'));
    await evaluate('document.querySelectorAll(".question-nav-tick")[18].click();frame()');
    await waitFor('root.querySelector("[data-preview-run-id=run-18]")', 'question navigation hydrates its plan');
    await evaluate('frame()');
    assert(await evaluate(`(() => {
        const top=root.querySelector('[data-tl="history-user-run-18"]').getBoundingClientRect().top;
        const box=root.getBoundingClientRect();
        return top>=box.top && top<box.bottom;
    })()`), 'question stays visible after measuring nearby rows');
    await evaluate('root.scrollTop=0;frame()');
    await waitFor('root.querySelector("[data-preview-run-id=run-0]")', 'first plan hydrated');
    await evaluate('frame()');
    assert(await evaluate('root.scrollTop<10 && !step(0)'), 'reader remains at the first question');
    await evaluate('root.scrollTop=root.scrollHeight;frame()');
    await waitFor('step(3) && !root.querySelector("[data-preview-run-id=run-0]")', 'latest plan rehydrated');
    await evaluate('step(3).dispatchEvent(new PointerEvent("pointerenter"));frame()');
    await waitFor('reads.some(r=>r.outputId==="79-3")', 'hover loads the same saved output');
    await waitFor('document.querySelector(".preview-payload[data-section=output]")?.textContent.includes("original-79-3")', 'preview shows full output');
    await evaluate('step(3).click();frame()');
    await waitFor(output+'.includes("original-79-3")', 'inspector shares the preview result');
    assert.equal(await evaluate('reads.length'), 5);
});
console.log('PASS: long history window, saved step folding, on-demand output, race, retry and hover');
