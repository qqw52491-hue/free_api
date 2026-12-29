// Exercise real session events and the actual timeline projection; no model or Tauri calls.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const vue = require('vue');
const {session, emit, load} = require('./test-agent-task-resume.cjs');
const {deliveryLabel} = load(path.resolve(__dirname, '../src/components/agent/deliveryDisplay.ts'));
const {formatStepOperation} = load(path.resolve(__dirname, '../src/components/agent/diff/toolOperation.ts'));
const {updateReviewWorkerSteps} = load(path.resolve(__dirname, '../src/components/agent/reviewWorkerSteps.ts'));
const component = fs.readFileSync(path.resolve(__dirname, '../src/components/agent/AgentChatStream.vue'), 'utf8');
const source = component.split('<script setup lang="ts">')[1].split('</script>')[0];
// Compile the actual pending-status element rather than inventing a parallel view model.
const compiler = require('@vue/compiler-dom');
const templateAst = compiler.parse(require('@vue/compiler-sfc').parse(component).descriptor.template.content);
function findPending(node) {
    if (node.type === 1 && node.props.some(p => p.type === 7 && p.name === 'if' && p.exp?.content === 'completionPending && isRunning && !completionMessage')) return node;
    for (const child of node.children || []) {
        const found = findPending(child);
        if (found) return found;
    }
}
const pendingNode = findPending(templateAst);
const pendingTemplate = pendingNode?.loc.source;
assert(pendingTemplate, 'pending status must be mounted in the real template');
const pendingRender = new Function('Vue', compiler.compile(pendingTemplate, {mode:'function'}).code)(vue);
const pendingView = (s, overrides={}) => pendingRender({completionPending:s.completionPending.value,
    isRunning:s.isRunning.value,completionMessage:s.completionMessage.value,
    ...overrides}, []);
function viewText(node) {
    if (typeof node === 'string') return node;
    if (Array.isArray(node)) return node.map(viewText).join('');
    return node?.type === vue.Comment ? '' : viewText(node?.children || '');
}
const ast = ts.createSourceFile('component.ts', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
const projection = ast.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === 'currentTimeline');
const byTurnTime = ast.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === 'compareTurnEntries');
const liveVisibility = ast.statements.find(n => ts.isVariableStatement(n)
    && n.declarationList.declarations.some(d => d.name.getText(ast) === 'showLiveTimeline'));
assert(projection, 'test must execute the real currentTimeline');
assert(liveVisibility, 'test must execute the real live timeline visibility rule');
const code = ts.transpileModule(liveVisibility.getText(ast) + '\n' + byTurnTime.getText(ast) + '\n' + projection.getText(ast) + '\ncurrentTimeline;', {
    compilerOptions: {module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022},
}).outputText;
function timeline(s, {historyTurns = [], liveRunId} = {}) {
    const props = {historyTurns, liveRunId, humanInterventions: []};
    for (const key of ['deliveryFacts','steps','currentGoal','isRunning','completionMessage','finalSummary','finalArtifacts','hasError','runState','isThinking','thought']) {
        Object.defineProperty(props, key, {get: () => s[key].value});
    }
    const current = vm.runInNewContext(code, {
        props, computed: vue.computed, activeThoughtStartedAt: {value: 0},
        planEntries: () => [], assignInterventionAnchors: () => {},
    });
    return () => current().filter(entry => entry.type === 'completion');
}
const progress = p => emit('agent-progress-existing-session', p);
const tool = p => emit('agent-tool-event-existing-session', p);
const state = (state, message) => emit('agent-run-state-existing-session', {state, message, run_id:'fixture-run-58'});
async function start() {
    const s = await session('failed', {invoke: {
        cancel_agent_execution: ({runId}) => ({delivered:true,has_active_run:true,active_run_id:runId}),
    }});
    await emit('channel-run-started', {session_id:'existing-session', run_id: 'fixture-run-58', goal:'final answer regression'});
    return s;
}
function draft(text, done = false) { progress({type:'summary_stream', content:text, done}); }
async function main() {
    const receipt = {receipt:'r1', review:{status:'passed',model_id:'none'}, verification:{status:'verified'}, notices:[]};
    const committed = {summary:'done', details:'重要局限仍然可见', finalization_receipt:'r1', delivery_facts:receipt,
        evidence_items:[{title:'来源', detail:'折叠内容',output_ids:['a','a','b']}, null, {}, '无引用的补充说明']};
    const history = await session('succeeded', {traces:[
        {id:'old',goal:'one',status:'succeeded',started_at:'2026-10-01T01:00:00Z',steps:[],completion:committed},
        {id:'new',goal:'two',status:'succeeded',started_at:'2026-10-01T02:00:00Z',steps:[],completion:{...committed,finalization_receipt:'r2'}},
    ]});
    assert.equal(history.historyTurns.value.find(t => t.id === 'old').deliveryFacts.receipt,'r1');
    assert.equal(history.historyTurns.value.find(t => t.id === 'new').deliveryFacts,undefined);
    const saved = history.historyTurns.value.find(t => t.id === 'old');
    assert.equal(saved.summary,'done\n\n重要局限仍然可见');
    const live = await start();
    progress({type:'complete',success:true,finish:committed});
    assert.equal(live.finalSummary.value,saved.summary);
    for (const facts of [live.deliveryFacts.value, saved.deliveryFacts]) {
        assert.equal(facts.evidenceItems.length,2);
        assert.equal(facts.evidenceItems[0].detail,'折叠内容');
        assert.equal(facts.evidenceItems[0].outputIds.join(','),'a,b');
    }
    const legacy = await start();
    progress({type:'complete',success:true,output:JSON.stringify(committed)});
    assert.equal(legacy.deliveryFacts.value,undefined);

    const fixtures = JSON.parse(fs.readFileSync(path.resolve(__dirname, '../test/fixtures/finish-summary-fragments.json'), 'utf8'));
    for (const fixture of fixtures) {
        let s = await start();
        progress({type:'complete',success:true,finish:{summary:fixture.raw}});
        assert.equal(s.finalSummary.value, fixture.expected, `live: ${fixture.name}`);
        s = await session('succeeded', {
            traces: [{id:'saved-run',goal:'review',status:'succeeded',started_at:'2026-10-13T08:00:00Z',
                completed_at:'2026-10-13T08:01:00Z',steps:[],completion:{summary:fixture.raw}}],
            messages: [{id:'saved-message',role:'assistant',content:fixture.raw,created_at:'2026-10-13T08:01:00Z'}],
        });
        assert.equal(s.historyTurns.value[0].summary, fixture.expected, `history: ${fixture.name}`);
        assert.equal(s.historyTurns.value[0].messages.length, 0, 'saved final message must not be displayed twice');
        assert.equal(s.conversationMessages.value[0].content, fixture.raw, 'raw conversation record remains unchanged');
    }
    let s = await start();
    let entries = timeline(s);
    assert.equal(entries().length, 0);
    const long = '已完成全部修复（尚未验收的草稿）\n'.repeat(2500);
    let summaryChanges = 0, pendingChanges = 0;
    const stopSummary = vue.watch(s.finalSummary, () => summaryChanges++, {flush:'sync'});
    // Vue computed must not notify the UI for each long-summary chunk.
    assert(s.completionPending, 'session exposes only a boolean delivery-in-progress signal');
    const stopPending = vue.watch(s.completionPending, () => pendingChanges++, {flush:'sync'});
    for (let n = 128; n < long.length; n += 128) {
        draft(long.slice(0,n));
        assert.equal(s.finalSummary.value, '', 'unaccepted draft must not become a final summary');
        assert.equal(entries().length, 0, 'no final response while generating a summary');
    }
    // The UI coalesces streaming chunks; the real final chunk flushes the batch.
    draft(long, true);
    progress({type:'content_stream',streaming_summary:long,chunk:long,accumulated:long});
    assert.equal(s.completionPending.value, false, 'unparsed streaming prose is not an acceptance state');
    const startDraft = {id:7,tool:'finish',description:'提交验收',command:{summary:long}};
    progress({type:'step_new', step:startDraft});
    assert.equal(s.completionPending.value, true);
    assert.equal(pendingView(s).type, pendingNode.tag);
    assert(viewText(pendingView(s)).includes('通过后展示最终答复'));
    assert(!component.includes('completionPreview'), 'the real template has no prose preview');
    assert(!viewText(pendingView(s)).includes(long), 'status never interpolates the long candidate body');
    assert.equal(pendingView(s,{isRunning:false}).type, vue.Comment);
    assert.equal(pendingView(s,{completionMessage:'已提交'}).type, vue.Comment);
    assert.equal(summaryChanges, 0);
    assert.equal(pendingChanges, 1, 'unchanged status must not repaint on every chunk');
    tool({event_type:'started',step_id:7,tool:'finish',params:{summary:long}});
    assert.equal(entries().length,0);
    tool({event_type:'finish_challenged',step_id:7,tool:'finish',success:false,result:'证据不足，补正后重交'});
    assert.equal(s.completionPending.value,false);
    assert.equal(pendingView(s).type,vue.Comment);
    assert.equal(entries().length,0,'rejection never retracts a previously published final response');
    assert.equal(s.steps.value.at(-1).status,'challenged');
    progress({type:'step_start',step_id:7});
    assert.equal(s.steps.value.at(-1).status,'challenged','a delayed start cannot reopen a rejected attempt');
    progress({type:'step_done',step_id:7,output:'交付未提交，请先 submit_plan'});
    assert.equal(s.steps.value.at(-1).status,'challenged','legacy completion of step recording must preserve rejection');
    progress({type:'step_done',step_id:7,status:'finish_challenged',output:'交付未提交，请先 submit_plan'});
    assert.equal(formatStepOperation(s.steps.value.at(-1)).badgeLabel,'交付被拦','recording an attempt must preserve its rejected status');
    assert.equal(s.steps.value.at(-1).rawParams,undefined,'draft must not leak via live tool parameters');
    stopSummary(); stopPending();

    // A non-streaming finish still shows a short pending state.
    progress({type:'step_new',step:{id:8,tool:'finish',command:{summary:'修正后交付'}}});
    assert.equal(s.completionPending.value,true);
    await state('finalizing','正在整理最终状态');
    assert.equal(entries().length,0,'finalizing is not the completion event');
    tool({event_type:'succeeded',step_id:8,tool:'finish',success:true,result:'submitted'});
    assert.equal(entries().length,0,'a tool event alone cannot publish the final response');
    assert.equal(formatStepOperation(s.steps.value.at(-1)).badgeLabel,'提交交付');
    progress({type:'complete',step_id:8,success:true,message:'任务已通过验收并提交',finish:{...committed,summary:'修正后交付',details:'完整验收后说明',artifacts:['tmp/result.md']}});
    assert.equal(formatStepOperation(s.steps.value.at(-1)).badgeLabel,'终态交付');
    assert.equal(formatStepOperation(s.steps.value.find(step => step.stepId === 7)).badgeLabel,'交付被拦');
    assert.equal(s.finalSummary.value,'修正后交付\n\n完整验收后说明');
    assert.equal(s.completionPending.value,false);
    assert.equal(entries().length,1);
    assert.equal(entries()[0].summary,s.finalSummary.value);
    assert.equal(entries()[0].failed,false);
    assert.equal(entries()[0].artifacts.length,1);
    assert.equal(entries()[0].facts.receipt,'r1');
    assert.equal(entries()[0].evidenceSteps,s.steps.value);
    assert.equal(entries()[0].evidenceSteps.some(step => step.status === 'challenged'),true);
    progress({type:'complete',step_id:8,success:true,finish:{summary:'同一提交的重复通知'}});
    assert.equal(entries().length,1);
    assert.equal(s.steps.value.filter(step => deliveryLabel(step) === '终态交付').length,1);
    draft('迟到的草稿');
    assert.equal(s.finalSummary.value,'修正后交付\n\n完整验收后说明');

    s = await start(); entries = timeline(s);
    progress({type:'step_new',step:{id:9,tool:'core',action:'finish',command:{summary:'成功提交'}}});
    progress({type:'complete',step_id:9,success:true,finish:{summary:'成功提交'}});
    tool({event_type:'succeeded',step_id:9,tool:'core',action:'finish',success:true});
    assert.equal(deliveryLabel(s.steps.value.at(-1)),'终态交付','the commit can arrive before the tool event');
    assert.equal(entries().length,1);

    s = await session('succeeded', {traces: [{
        id:'saved-delivery',goal:'跨模块只读调查',status:'succeeded',started_at:'2026-10-13T08:00:00Z',
        completed_at:'2026-10-13T08:01:00Z',completion:{summary:'审查后交付'},
        steps:[{id:28,tool:'finish',status:'finish_challenged',command:{summary:long},output:'阻塞证据'},{id:29,tool:'submit_plan',status:'succeeded'},
            {id:31,tool:'prepare_finish',status:'succeeded'},{id:32,tool:'core',action:'finish',status:'succeeded'}],
    }, {
        id:'saved-cancel',goal:'停止在提交前',status:'cancelled',steps:[{id:1,tool:'finish',status:'succeeded',output:long}],
    }]});
    const delivered = s.historyTurns.value.find(turn => turn.id === 'saved-delivery');
    const cancelled = s.historyTurns.value.find(turn => turn.id === 'saved-cancel');
    assert.deepEqual(delivered.steps.slice(2).map(delivery => formatStepOperation(delivery).badgeLabel),['交付预检','终态交付']);
    assert.equal(deliveryLabel(delivered.steps[0]),'交付被拦');
    assert.equal(delivered.steps[0].rawParams,undefined);
    assert.equal(delivered.steps[0].result,'阻塞证据');
    assert.equal(cancelled.steps[0].result,undefined);
    assert.equal(delivered.steps.filter(step => deliveryLabel(step) === '终态交付').length,1);
    assert.equal(deliveryLabel(cancelled.steps[0]),'提交交付');
    assert.equal(deliveryLabel(delivered.steps.at(-1),'child'),'子任务交接');
    assert.equal(deliveryLabel(delivered.steps.at(-1),'review'),'审查结果');
    assert.equal(deliveryLabel({tool:'artifact_delivery',status:'succeeded'}),undefined);
    let reviewSteps = updateReviewWorkerSteps([], {type:'step_new',step:{id:1,tool:'finish'}});
    reviewSteps = updateReviewWorkerSteps(reviewSteps,{type:'step_done',step_id:1,status:'finish_challenged'});
    assert.equal(deliveryLabel(reviewSteps.at(-1),'review'),'审查结果未提交');
    reviewSteps = updateReviewWorkerSteps(reviewSteps,{type:'step_new',step:{id:2,tool:'finish'}});
    reviewSteps = updateReviewWorkerSteps(reviewSteps,{type:'returned',execution_status:'succeeded'});
    assert.equal(deliveryLabel(reviewSteps.at(-1),'review'),'审查结果');

    s = await start(); entries = timeline(s); draft(long);
    progress({type:'fatal_error',message:'审查通道失败，任务未完成',finish:{summary:long}});
    assert.equal(s.finalSummary.value,'','failed completion must not publish an attempted finish payload');
    assert.equal(entries().length,1);
    assert.equal(entries()[0].summary,'审查通道失败，任务未完成');
    assert.equal(entries()[0].failed,true);
    assert.equal(entries()[0].outcome,'failed');

    s = await start(); entries = timeline(s); draft(long);
    assert.equal(await s.requestStop(), true);
    assert.equal(entries().length, 0, 'stop request acknowledgment cannot publish a terminal result');
    await state('cancelled','任务已停止');
    assert.equal(s.finalSummary.value,'');
    assert.equal(s.completionPending.value,false);
    assert.equal(entries().length,1);
    assert.equal(entries()[0].failed,true,'manual stop is not successful delivery');
    assert.equal(entries()[0].outcome,'cancelled','manual stop keeps its own presentation state');
    assert(!entries()[0].summary.includes(long));
    progress({type:'complete',success:true,finish:{summary:long}});
    assert.equal(s.finalSummary.value,'','late completion cannot revive a cancelled draft');

    s = await start(); entries = timeline(s); draft(long);
    const fullReason='连接失败，无法继续\n'+'完整错误诊断'.repeat(100);
    await state('failed',fullReason);
    assert.equal(entries()[0].summary,fullReason,'full failure reason is retained even when topbar description is shortened');
    assert.equal(entries()[0].failed,true);
    assert.equal(s.finalSummary.value,'');

    s = await start(); entries = timeline(s); draft(long);
    progress({type:'complete',success:false,message:'任务未完成，已停止',output:long});
    assert.equal(entries()[0].summary,'任务未完成，已停止');
    assert.equal(s.finalSummary.value,'');

    s = await start(); entries = timeline(s); draft(long);
    progress({type:'complete',success:true,message:'服务已确认完成'});
    assert.equal(s.finalSummary.value,'','missing result body must not promote an unverified stream fallback');
    assert.equal(entries()[0].summary,'服务已确认完成');

    s = await start(); entries = timeline(s);
    progress({type:'step_new',step:{id:10,tool:'prepare_finish',command:{summary:long}}});
    assert.equal(s.completionPending.value,true,'preflight can show acceptance status');
    assert.equal(s.steps.value.at(-1).rawParams,undefined);
    tool({event_type:'succeeded',step_id:10,tool:'prepare_finish',success:true,result:'预检通过'});
    assert.equal(s.completionPending.value,false);
    assert.equal(entries().length,0,'preflight never publishes a response');

    s = await start(); entries = timeline(s);
    progress({type:'complete',success:true,finish:{summary:'直接回答，不需要独立终审'}});
    assert.equal(entries().length,1,'unreviewed Q&A still publishes immediately on completion');
    assert.equal(s.finalSummary.value,'直接回答，不需要独立终审');

    for (const output of [JSON.stringify({summary:'旧版结构化结果',details:'完整说明'}),'旧版纯文本结果']) {
        s = await start(); entries = timeline(s);
        progress({type:'complete',success:true,output});
        assert.equal(entries().length,1,'legacy committed result remains supported');
        assert(s.finalSummary.value.includes('旧版'));
    }
    // Running=false, an artifact, or a caller-supplied draft is not confirmation.
    s = await start(); entries = timeline(s);
    s.finalArtifacts = {value:['tmp/not-yet-accepted.md']};
    s.finalSummary = {value:long};
    assert.equal(entries().length,0);
    s.isRunning.value = false;
    assert.equal(entries().length,0,'background stop without a completion message must not claim success');
    // A background-started new run cannot carry the predecessor's final answer.
    s = await start(); entries = timeline(s);
    progress({type:'complete',success:true,finish:{summary:'上轮已交付'}});
    assert.equal(entries().length,1);
    await emit('channel-run-started',{session_id:'existing-session',run_id: 'fixture-run-185', goal:'new background task'});
    assert.equal(s.completionMessage.value,'');
    assert.equal(s.finalSummary.value,'');
    assert.equal(entries().length,0);
    // Existing persisted completion suppresses the live duplicate.
    s = await start();
    progress({type:'complete',success:true,finish:{summary:'已提交'}});
    const historyTurns = [{id:'saved-run',goal:s.currentGoal.value,status:'succeeded'}];
    assert.equal(timeline(s, {historyTurns, liveRunId:'saved-run'})().length,0);
    s.isRunning.value = true;
    assert.equal(timeline(s, {historyTurns, liveRunId:'saved-run'})().length,0,'a matching terminal history wins during a status race');
    assert.equal(timeline(s, {historyTurns, liveRunId:'different-run'})().length,1);
    console.log('PASS: streamed draft isolation, stable pending status, rejection, confirmed success, failure/cancel, legacy completion, artifact-only guard, persisted dedup; real event/computed/timeline paths');
}
main().then(()=>process.exit(0), e=>{console.error(e);process.exit(1);});
