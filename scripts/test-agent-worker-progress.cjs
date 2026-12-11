// Render the real member component and drive real session events, without a model.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const vue = require('vue');
const sfc = require('@vue/compiler-sfc');
const { session, emit, load } = require('./test-agent-task-resume.cjs');
const base = path.resolve(__dirname, '../src/components/agent');
const descriptor = sfc.parse(fs.readFileSync(path.join(base, 'AgentWorkerProgress.vue'), 'utf8')).descriptor;
const code = sfc.compileScript(descriptor, { id: 'worker-test', inlineTemplate: true }).content;
const moduleObject = { exports: {} };
vm.runInThisContext('(function(require,module,exports){' + ts.transpileModule(code, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText + '\n})')(id => id.startsWith('.') ? load(path.resolve(base, id + '.ts')) : require(id), moduleObject, moduleObject.exports);
const Component = moduleObject.exports.default;

function node(type, text = '') { return { type, text, children: [], props: {}, parent: null }; }
const renderer = vue.createRenderer({
    createElement: node, createText: text => node('#text', text), createComment: text => node('#comment', text),
    setText: (el, text) => el.text = text, setElementText: (el, text) => { el.text = text; el.children = []; },
    patchProp: (el, key, _old, value) => el.props[key] = value,
    parentNode: el => el.parent, nextSibling: el => el.parent?.children[el.parent.children.indexOf(el) + 1],
    insert: (el, parent, anchor) => {
        if (el.parent) el.parent.children.splice(el.parent.children.indexOf(el), 1);
        el.parent = parent;
        const i = anchor ? parent.children.indexOf(anchor) : -1;
        parent.children.splice(i < 0 ? parent.children.length : i, 0, el);
    },
    remove: el => { if (el.parent) el.parent.children.splice(el.parent.children.indexOf(el), 1); },
});
function all(el, predicate) { return [el, ...el.children.flatMap(child => all(child, predicate))].filter(predicate); }
function text(el) { return el.type === '#comment' ? '' : el.text + el.children.map(text).join(''); }
function toggle(el) { return all(el, child => String(child.props.class).includes('worker-thought-toggle'))[0]; }

async function main() {
    const s = await session('failed');
    await emit('channel-run-started', { session_id: 'existing-session', run_id: 'current-run', goal: 'member progress fixture' });
    const progress = payload => emit('agent-progress-existing-session', payload);
    progress({ type: 'action_phase', description: '主 Agent 正在等待会审' });
    const phase = s.actionPhaseText.value;
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-A', role_label: '架构评审专家', stream_type: 'thinking', chunk: 'A 独立检查布局，保留原始思考。' });
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-B', role_label: '性能评审专家', stream_type: 'thinking', chunk: 'B 独立检查性能。' });
    assert.equal(s.actionPhaseText.value, phase, 'child chunks must not replace the main Agent activity');
    const root = node('root');
    let inspected = '';
    const app = renderer.createApp({ render: () => vue.h('section', [
        ...s.teamWorkers.value.map(worker => vue.h(Component, { key: worker.id, worker, isRunning: s.isRunning.value, onInspect: () => inspected = worker.id })),
        ...s.reviewProgress.value.map(review => vue.h(Component, { key: 'final-' + review.id, review, isRunning: s.isRunning.value })),
    ]) });
    const { executionModelLabelKey, resolveExecutionModelLabel } = load(path.join(base, 'executionModelDisplay.ts'));
    const configuredId = '4a13493a-5016-4fcf-a34b-238529d71b21';
    const unknownId = '4a13493a-5016-4fcf-a34b-238529d71b22';
    const catalog = vue.ref(new Map());
    app.provide(executionModelLabelKey, (...values) => resolveExecutionModelLabel(catalog.value, ...values));
    const { stopReviewKey } = load(path.join(base, 'reviewCancellation.ts'));
    const stopRequests = [];
    let rejectStop = false;
    app.provide(stopReviewKey, async id => {
        stopRequests.push(id);
        if (rejectStop) throw Error('stop request failed');
        await s.stopReview(id);
    });
    app.mount(root);
    const cards = () => all(root, el => el.type === 'article');
    assert.equal(cards().length, 2);
    assert(text(cards()[0]).includes('A 独立检查布局'));
    assert(!text(cards()[0]).includes('B 独立检查性能'));
    assert(!text(cards()[0]).includes('代码质量审查员'), 'show the named reviewer once, without a redundant generic title');
    const brightLabel = card => all(card, el => String(el.props.class).includes('worker-line-model'))[0];
    progress({ type: 'child_worker_action', child_run_id: 'model-worker', model_id: configuredId, action: 'read_file', step: 1 });
    progress({ type: 'child_worker_action', child_run_id: 'model-unavailable', model_id: unknownId, action: 'read_file', step: 1 });
    await vue.nextTick();
    const modelCard = cards().find(el => el.props['data-worker-id'] === 'model-worker');
    const unknownCard = cards().find(el => el.props['data-worker-id'] === 'model-unavailable');
    assert.equal(text(brightLabel(modelCard)), '未记录模型名称');
    assert.equal(text(brightLabel(unknownCard)), '未记录模型名称');
    catalog.value = new Map([[configuredId, {display_name:'DeepSeek Flash（配置名）', name:'deepseek-v4.1-flash-1017'}]]);
    await vue.nextTick();
    assert.equal(text(brightLabel(modelCard)), 'DeepSeek Flash（配置名）', 'resolve a run configuration ID from the catalog reactively');
    progress({ type: 'child_worker_stream', child_run_id: 'model-worker', model: 'deepseek-v4.1-flash-1017', stream_type: 'thinking', chunk: '检查中' });
    await vue.nextTick();
    assert.equal(text(brightLabel(modelCard)), 'deepseek-v4.1-flash-1017', 'actual runtime model name improves an earlier ID-only row');
    assert.equal(text(brightLabel(unknownCard)), '未记录模型名称', 'one member must not inherit another member’s model');
    assert.equal(s.teamWorkers.value.find(w => w.id === 'model-worker').model, configuredId, 'display does not rewrite the model record');
    assert.equal(resolveExecutionModelLabel(new Map(), '', 'provider/model-20261211'), 'provider/model-20261211');
    assert.equal(resolveExecutionModelLabel(new Map([[configuredId, {display_name:' ',name:'provider/model'}]]), configuredId), 'provider/model');
    assert.equal(resolveExecutionModelLabel(new Map(), null, [], undefined), '');
    const childBodies = el => all(el, child => String(child.props.class).includes('worker-live-body'));
    assert.equal(childBodies(cards()[0]).length, 1, 'single/plan reviewer starts expanded just like final review');
    assert.equal(childBodies(cards()[1]).length, 1);
    assert.equal(all(cards()[0], el => el.type === 'pre').length, 0, 'full thought is lazy, not a giant default panel');
    toggle(cards()[0]).props.onClick(); await vue.nextTick();
    assert.equal(toggle(cards()[0]).props['aria-expanded'], false);
    assert.equal(childBodies(cards()[0]).length, 0);
    assert.equal(childBodies(cards()[1]).length, 1, 'manual collapse is private to this child');
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-A', stream_type: 'thinking', chunk: '新片段不强行展开。' });
    await vue.nextTick();
    assert.equal(childBodies(cards()[0]).length, 0, 'stream cannot reopen a manually collapsed child');
    toggle(cards()[0]).props.onClick(); await vue.nextTick();
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-B', stream_type: 'content', chunk: '{"decision":"approved","findings":[]}' });
    await vue.nextTick();
    assert(text(cards()[1]).includes('正在生成结论'));
    assert(!text(cards()[1]).includes('"decision"'), 'structured result fragments must not become a thought ticker');
    assert.equal(s.actionPhaseText.value, phase);
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-A', stream_type: 'thinking', chunk: '\n追加来源 A，未串到 B。' });
    await vue.nextTick();
    assert(text(cards()[0]).includes('追加来源 A'));
    assert(!text(cards()[1]).includes('追加来源 A'));
    all(cards()[0], el => el.props.class === 'worker-identity')[0].props.onClick();
    assert.equal(inspected, 'review-A');
    s.teamWorkers.value[0].status = 'succeeded'; s.teamWorkers.value[0].currentStep = '已回收结论';
    await vue.nextTick();
    assert(text(cards()[0]).includes('已回收结论'));
    assert.equal(all(cards()[0], el => el.props.class === 'worker-thought-preview').length, 0);
    assert.equal(childBodies(cards()[0]).length, 0, 'completion automatically collapses the child in place');
    toggle(cards()[0]).props.onClick(); await vue.nextTick();
    assert(text(cards()[0]).includes('追加来源 A'), 'finished thought remains available on demand');
    const full = all(cards()[0], el => el.type === 'details')[0];
    full.props.onToggle({ target: { open: true } }); await vue.nextTick();
    assert.equal(all(cards()[0], el => el.type === 'pre')[0].text, s.teamWorkers.value[0].thought);
    assert.equal(childBodies(cards()[1]).length, 1, 'one completion does not collapse other live children');
    const fullCommand = 'printf "<not-an-html-tag>"\n' + 'rg --line-number "License" src/ '.repeat(70);
    progress({ type: 'child_worker_action', child_run_id: 'purpose-worker', step: 1, action: 'run_command', intent: '核对授权失效后是否仍会跳转登录页', params: { command: fullCommand, api_key: 'DO_NOT_RENDER_UNRELATED_ARGS' } });
    await vue.nextTick();
    const purposeWorker = s.teamWorkers.value.find(w => w.id === 'purpose-worker');
    const purposeCard = cards().find(el => el.props['data-worker-id'] === 'purpose-worker');
    assert.equal(purposeWorker.currentStep, '核对授权失效后是否仍会跳转登录页');
    assert.equal(purposeWorker.steps.at(-1).description, purposeWorker.currentStep, 'host intent survives composable projection');
    const purposeLine = all(purposeCard, el => el.props.class === 'worker-action-purpose').at(-1);
    const commandBlock = all(purposeCard, el => String(el.props.class).split(' ').includes('worker-command')).at(-1);
    assert.equal(text(purposeLine), purposeWorker.currentStep);
    assert.equal(all(commandBlock, el => el.type === 'code')[0].text, 'run_command\n' + fullCommand);
    assert.equal(all(commandBlock, el => el.type === 'pre')[0].text, 'run_command\n' + fullCommand, 'expandable source preserves complete multiline command');
    assert(!commandBlock.props.open, 'full command starts collapsed');
    const commandSummary = all(commandBlock, el => el.type === 'summary')[0];
    assert(text(commandSummary).indexOf('run_command\n') < text(commandSummary).indexOf(purposeWorker.currentStep), 'child invocation is followed by its explanation on the same summary row');
    assert(!text(purposeCard).includes('DO_NOT_RENDER_UNRELATED_ARGS'), 'do not dump arbitrary parameters into the command line');
    assert.equal(all(purposeCard, el => el.type === 'not-an-html-tag').length, 0, 'command renders as text');
    progress({ type: 'child_worker_action', child_run_id: 'purpose-worker', step: 2, action: 'read_file', params: { path: 'src/login.vue', start_line: 10, end_line: 30 } });
    await vue.nextTick();
    assert(text(purposeCard).includes('read_file · src/login.vue · #L10-30'));
    assert.equal(purposeWorker.steps.at(-1).description, undefined, 'missing intent does not acquire a guessed purpose');
    // Real resume shape: the input id is the OLD attempt; the receipt owns a new row.
    progress({ type: 'step_new', step: { id: 5, tool: 'resume_child', params: { child_run_id: 'review-A', message: '请核对修订' }, description: '对质续跑' } });
    progress({ type: 'step_start', step_id: 5 });
    progress({ type: 'child_reviewer_action', child_run_id: 'review-A-resumed', step: 1, action: 'deliberate', params: { round: 1 } });
    progress({ type: 'step_done', step_id: 5, output: '审查专家对质已启动：child_run_id=review-A-resumed。继承原任务上下文；其他成员结论保留。' });
    progress({ type: 'child_reviewer_stream', child_run_id: 'review-A-resumed', stream_type: 'thinking', chunk: '续接后的独立思考' });
    await vue.nextTick();
    const resumedCard = () => cards().find(el => el.props['data-worker-id'] === 'review-A-resumed');
    assert(text(resumedCard()).includes('架构评审专家'), 'new receipt inherits only its exact predecessor label');
    assert(text(resumedCard()).includes('续接'));
    assert.equal(childBodies(resumedCard()).length, 1);
    assert(text(resumedCard()).includes('续接后的独立思考'));
    assert(!text(cards()[0]).includes('续接后的独立思考'), 'old completed attempt remains separate');
    progress({ type: 'child_reviewer_action', child_run_id: 'review-A-resumed', step: 2, action: 'read_file', params: { path: 'src/current.rs' } });
    await vue.nextTick();
    assert(text(resumedCard()).includes('读取 src/current.rs'), 'actual tool action supersedes prior stream');
    assert(text(resumedCard()).includes('此前思考'), 'retained thought is labeled historical during tool work');
    progress({ type: 'step_new', step: { id: 6, tool: 'wait_jobs', params: { job_ids: ['review-A-resumed'] } } });
    progress({ type: 'step_done', step_id: 6, output: '- 【任务 ID: review-A-resumed | 类型: child_reviewer】状态: succeeded, 耗时: 4200ms\n  输出: {"findings":[]}' });
    await vue.nextTick();
    assert.equal(childBodies(resumedCard()).length, 0, 'real wait receipt collapses only resumed member');
    assert(text(resumedCard()).includes('4.2s'));
    const streamSource = fs.readFileSync(path.join(base, 'AgentChatStream.vue'), 'utf8').split('<script setup lang="ts">')[1].split('</script>')[0];
    const ast = ts.createSourceFile('stream.ts', streamSource, ts.ScriptTarget.Latest, true);
    const names = ['getPlanRunningPreview', 'getLine3DisplayText', 'getLine3FullText', 'getLine3Key'];
    const functions = ast.statements.filter(n => ts.isFunctionDeclaration(n) && names.includes(n.name?.text));
    const props = vue.reactive({ isThinking: false, thought: '主 Agent 已结束的旧思考', currentGoal: '任务' });
    const { getRunningStagePreview } = load(path.join(base, 'diff/stagePreview.ts'));
    const api = vm.runInNewContext(ts.transpileModule(functions.map(n => n.getText(ast)).join('\n') + '\n({getPlanRunningPreview,getLine3DisplayText,getLine3FullText,getLine3Key});', {
        compilerOptions: { target: ts.ScriptTarget.ES2022 },
    }).outputText, { props, getRunningStagePreview, liveThoughtInfo: vue.computed(() => ({ text: props.thought, lineKey: 1 })) });
    const entry = { id: 'p', title: '会审', isThinking: true, steps: [{ id: 'wait', tool: 'wait_jobs', params: {}, status: 'running', description: '等待两位审查员' }] };
    assert.notEqual(api.getPlanRunningPreview(entry).line3.actionKind, 'think', 'stale entry flag cannot promote old main thought to live thinking');
    assert(!api.getLine3DisplayText(entry).includes('旧思考'));
    props.isThinking = true; props.thought = '主 Agent 新思考';
    assert.equal(api.getLine3DisplayText(entry), props.thought);
    assert.equal(api.getLine3FullText(entry), props.thought);
    progress({ type: 'step_new', step: { id: 7, tool: 'finish', description: '交付前终审' } });
    progress({ type: 'step_start', step_id: 7 });
    const start = Date.now() + 100;
    const reviewBase = { type: 'finish_review_progress', started_at_ms: start, elapsed_ms: 65000, round: 3, tool_steps: 2, tool_budget: 8, received_chars: 342, model: 'test-model' };
    const reviewEvent = (member, fields) => progress({ ...reviewBase, review_id: 'final-' + member, member_key: member, role_label: member + '评审专家', ...fields });
    reviewEvent('架构', { phase: 'responding', stream_kind: 'thinking', description: '已收到思考片段', last_request_round: 2, last_request_output_tokens: 100, last_request_ttft_ms: 3000, last_request_tokens_per_second: 50 });
    reviewEvent('性能', { phase: 'tool', description: '正在取证：read_file（第 3/8 步）' });
    reviewEvent('安全', { phase: 'passed', description: '终审通过' });
    await vue.nextTick();
    const reviews = () => cards().filter(el => el.props['data-review-id']);
    assert.equal(reviews().length, 3, 'final members render without child events');
    assert(reviews().every(el => !el.props['data-worker-id']), 'do not fabricate child IDs');
    assert(text(reviews()[0]).includes('正在思考'));
    assert(text(reviews()[0]).includes('50.0 tok/s'));
    assert(text(reviews()[0]).includes('均速'));
    assert(text(reviews()[0]).includes('首片') && text(reviews()[0]).includes('3.0s'));
    assert(text(reviews()[0]).includes('test-model'), 'model pill is visible on running member');
    assert(text(reviews()[0]).includes('诊断详情'), 'diagnostics fold is visible on running member');
    assert(!text(reviews()[1]).includes('50.0 tok/s'), 'speed belongs to one member only');
    assert(text(reviews()[1]).includes('test-model'), 'every member displays its diagnostic model');
    assert(text(reviews()[1]).includes('read_file'));
    assert(text(reviews()[2]).includes('通过'));
    const bodies = el => all(el, child => child.props.class === 'review-live-body');
    assert.equal(bodies(reviews()[0]).length, 1, 'running member starts expanded');
    assert.equal(bodies(reviews()[1]).length, 1);
    assert.equal(bodies(reviews()[2]).length, 0, 'completed member starts collapsed');
    assert.equal(s.reviewProgress.value[0].anchor.stepId, 'step-7');
    assert.equal(s.reviewProgress.value[0].anchor.runId, 'current-run');
    assert(!text(root).includes('联合终审'), 'no standalone review heading');
    toggle(reviews()[0]).props.onClick(); await vue.nextTick();
    assert.equal(bodies(reviews()[0]).length, 0);
    reviewEvent('架构', { phase: 'responding', stream_kind: 'thinking', elapsed_ms: 66000, description: '已收到思考片段' });
    await vue.nextTick();
    assert.equal(bodies(reviews()[0]).length, 0, 'heartbeat respects manual collapse');
    assert.equal(bodies(reviews()[1]).length, 1, 'other member remains expanded');
    assert(text(reviews()[0]).includes('50.0 tok/s'), 'speed remains displayed across heartbeat and stream fragments');
    toggle(reviews()[0]).props.onClick(); await vue.nextTick();
    assert(text(reviews()[0]).includes('3 次'));
    assert(text(reviews()[0]).includes('取证已用 2 / 上限 8 次') || text(reviews()[0]).includes('2/8 步'));
    assert.equal(inspected, 'review-A', 'no nonexistent child inspector');
    const pane = all(reviews()[1], el => String(el.props.class).includes('review-activity-scroll'))[0];
    pane.scrollHeight = 500; pane.clientHeight = 66; pane.scrollTop = 100;
    pane.props.onWheelPassive();
    reviewEvent('性能', { phase: 'tool', description: '正在取证：read_file（第 4/8 步）', elapsed_ms: 66000, tool_steps: 3 });
    await vue.nextTick(); await vue.nextTick();
    assert.equal(pane.scrollTop, 100, 'activity update must not drag a reader back down');
    pane.scrollTop = 434; pane.props.onScrollPassive();
    reviewEvent('性能', { phase: 'tool', description: '正在取证：read_file（第 5/8 步）', elapsed_ms: 67000, tool_steps: 4 });
    await vue.nextTick(); await vue.nextTick();
    assert.equal(pane.scrollTop, 500, 'returning to bottom resumes local auto-follow');
    reviewEvent('架构', { phase: 'failed', failure_kind: 'timeout', elapsed_ms: 67000, description: '响应超时' });
    reviewEvent('性能', { phase: 'rejected', description: '存在阻塞', elapsed_ms: 68000 });
    await vue.nextTick();
    assert(text(reviews()[0]).includes('响应超时'));
    assert.equal(bodies(reviews()[0]).length, 0, 'terminal event automatically collapses an expanded member');
    assert.equal(bodies(reviews()[1]).length, 0);
    toggle(reviews()[0]).props.onClick(); await vue.nextTick();
    assert(text(reviews()[0]).includes('不是代码被判不通过'));
    assert(text(reviews()[0]).includes('67.0s'), 'finished row retains measured duration');
    assert(String(reviews()[0].props.class).includes('status-challenged'));
    assert(String(reviews()[1].props.class).includes('status-failed'));
    reviewEvent('架构', { review_id: 'fallback', started_at_ms: start + 1000, phase: 'waiting', description: '等待备用模型' });
    await vue.nextTick();
    assert.equal(reviews().length, 3, 'fallback replaces only its member');
    assert(text(reviews()[0]).includes('等待响应'));
    assert.equal(bodies(reviews()[0]).length, 1, 'new attempt opens its live activity');
    assert.equal(s.reviewProgress.value[0].activities.length, 1, 'fallback history resets');
    s.isRunning.value = false; await vue.nextTick();
    assert(text(reviews()[0]).includes('未完成'));
    assert(!String(reviews()[0].props.class).includes('status-running'));
    assert.equal(bodies(reviews()[0]).length, 0, 'parent stop also collapses without moving the row');
    const { placeReviewRows, activeReviewAnchor, applyReviewProgress } = load(path.join(base, 'reviewProgress.ts'));
    for (const sample of [undefined, -1, Infinity, NaN]) {
        const projected = applyReviewProgress([], { ...reviewBase, review_id: 'speed', member_key: 'speed', phase: 'waiting', last_request_round: 1, last_request_output_tokens: 100, last_request_tokens_per_second: sample }, 0)[0];
        assert.equal(projected.lastRequestTokensPerSecond, null, 'missing/invalid speed never becomes zero or a made-up rate');
    }
    const unknownUsage = applyReviewProgress([], { ...reviewBase, review_id: 'speed', member_key: 'speed', phase: 'waiting', last_request_round: 1, last_request_tokens_per_second: 50 }, 0)[0];
    assert.equal(unknownUsage.lastRequestTokensPerSecond, null, 'a rate without actual reported tokens is not accepted');
    const initialWithSpeed = applyReviewProgress([], { ...reviewBase, review_id: 'retain', member_key: 'retain', phase: 'waiting', last_request_round: 1, last_request_output_tokens: 100, last_request_tokens_per_second: 50 }, 0);
    assert.equal(initialWithSpeed[0].lastRequestTokensPerSecond, 50);
    const retained = applyReviewProgress(initialWithSpeed, { ...reviewBase, review_id: 'retain', member_key: 'retain', phase: 'tool', description: '正在取证', last_request_tokens_per_second: null }, 0);
    assert.equal(retained[0].lastRequestTokensPerSecond, 50, 'speed is retained when update has null speed');
    assert.equal(retained[0].lastRequestRound, 1, 'round is retained');
    let observations = [];
    for (let i = 0; i < 50; i++) observations = applyReviewProgress(observations, { ...reviewBase, review_id: 'bounded', member_key: 'bounded', phase: 'tool', description: '宿主动作 ' + i, elapsed_ms: i }, 0);
    assert.equal(observations[0].activities.length, 24, 'activity window stays bounded');
    assert.equal(observations[0].activities[23].description, '宿主动作 49');
    const observed = vue.ref(observations);
    const signature = vue.computed(() => JSON.stringify(observed.value.map(({ id, anchor }) => ({ id, anchor }))));
    let placements = 0;
    const stop = vue.watchEffect(() => { signature.value; placements++; }, { flush: 'sync' });
    for (let i = 50; i < 150; i++) observed.value = applyReviewProgress(observed.value, { ...reviewBase, review_id: 'bounded', member_key: 'bounded', phase: 'tool', description: '宿主动作 49', elapsed_ms: i, received_chars: i }, 0);
    assert.equal(placements, 1, '100 count/heartbeat updates must not regroup the timeline');
    stop();
    assert.equal(activeReviewAnchor([{ id: 'prepare', stepId: 6, tool: 'prepare_finish', status: 'running' }], 'current-run').stepId, 'prepare', 'precheck reviews attach to their actual precheck step');
    const final = s.reviewProgress.value[0];
    assert.equal(activeReviewAnchor([{ id: 'x', stepId: 1, tool: 'read_file', status: 'running' }], 'x'), undefined, 'never anchor to an unrelated current step');
    const historyStep = { id: 'history-current-run-step-7-0', stepId: 7, tool: 'finish' };
    const historyEntries = [{ id: 'older', type: 'plan', runId: 'old-run', steps: [{ ...historyStep, id: 'wrong-run' }] }, { id: 'current', type: 'plan', runId: 'current-run', steps: [historyStep] }];
    const placement = placeReviewRows([final], historyEntries);
    assert.deepEqual(placement.owners.get(historyStep.id), [final.id], 'completion archive stays under same-run finish, never at answer tail');
    assert(!placement.owners.has('wrong-run'));
    const retry = { ...historyStep, id: 'retry' };
    assert.deepEqual(placeReviewRows([{ ...final, anchor: { ...final.anchor, occurrence: 1 } }], [{ ...historyEntries[1], steps: [historyStep, retry] }]).owners.get('retry'), [final.id], 'logical retries stay distinct');
    assert.deepEqual(placeReviewRows([{ id: 'unanchored' }], historyEntries).unplaced, ['unanchored']);
    const step30Anchor = { stepId: 'live-step-30', stepNumber: 30, occurrence: 0, runId: 'run-retry' };
    const step31Anchor = { stepId: 'live-step-31', stepNumber: 31, occurrence: 0, runId: 'run-retry' };
    let retryItems = applyReviewProgress([], { ...reviewBase, review_id: 'rev-step-30', member_key: 'finish-review', role_label: '基础审查员', model: 'nex-n2.6', started_at_ms: 100, phase: 'failed', description: '模型未响应', elapsed_ms: 8653 }, 0, step30Anchor);
    retryItems = applyReviewProgress(retryItems, { ...reviewBase, review_id: 'rev-step-31', member_key: 'finish-review', role_label: '基础审查员', model: 'nex-n2.6', started_at_ms: 200, phase: 'passed', description: '通过', elapsed_ms: 34950 }, 0, step31Anchor);
    assert.equal(retryItems.length, 2, 'retry on a subsequent finish step preserves earlier failed review attempt');
    assert.equal(retryItems[0].anchor.stepId, 'live-step-30');
    assert.equal(retryItems[1].anchor.stepId, 'live-step-31');
    let pending = applyReviewProgress([retryItems[0]], { ...reviewBase, review_id: 'pending', member_key: 'finish-review', started_at_ms: 200, phase: 'preparing' }, 0);
    assert.equal(pending.length, 2, 'unanchored new review cannot overwrite an earlier attempt');
    pending = applyReviewProgress(pending, { ...reviewBase, review_id: 'pending', member_key: 'finish-review', started_at_ms: 200, phase: 'waiting' }, 0, step31Anchor);
    assert.equal(pending[1].anchor.stepId, 'live-step-31');
    assert.equal(activeReviewAnchor([{ id: 'late', stepId: 31, tool: 'finish', status: 'failed' }], 'run-retry', 31).stepId, 'late');
    const repeatedStep = activeReviewAnchor([
        { id: 'first-7', stepId: 7, tool: 'finish', status: 'failed' },
        { id: 'second-7', stepId: 7, tool: 'finish', status: 'running' },
    ], 'run-retry', 7);
    assert.equal(repeatedStep.stepId, 'second-7');
    const newSample = applyReviewProgress(initialWithSpeed, { ...reviewBase, review_id: 'retain', member_key: 'retain', phase: 'waiting', last_request_round: 2, last_request_output_tokens: null, last_request_tokens_per_second: null, last_request_ttft_ms: 3000 }, 0);
    assert.equal(newSample[0].lastRequestTokensPerSecond, null);
    assert.equal(newSample[0].lastRequestRound, 2);
    assert.equal(newSample[0].lastRequestTtftMs, 3000);
    const step30History = { id: 'h-30', stepId: 30, tool: 'finish' };
    const step31History = { id: 'h-31', stepId: 31, tool: 'finish' };
    const retryPlaced = placeReviewRows(retryItems, [{ id: 'p-retry', type: 'plan', runId: 'run-retry', steps: [step30History, step31History] }]);
    assert.deepEqual(retryPlaced.owners.get('h-30'), ['rev-step-30']);
    assert.deepEqual(retryPlaced.owners.get('h-31'), ['rev-step-31']);
    assert.deepEqual(retryPlaced.unplaced, []);
    const sameStepReplaced = applyReviewProgress(retryItems, { ...reviewBase, review_id: 'rev-step-31-backup', member_key: 'finish-review', role_label: '基础审查员', model: 'backup-m', started_at_ms: 300, phase: 'waiting', description: '备用接手', elapsed_ms: 0 }, 0, step31Anchor);
    assert.equal(sameStepReplaced.length, 2, 'same-step failover replaces only its own step slot');
    assert.equal(sameStepReplaced[0].id, 'rev-step-30');
    assert.equal(sameStepReplaced[1].id, 'rev-step-31-backup');
    const timelineStatement = ast.statements.find(n => ts.isVariableStatement(n) && n.declarationList.declarations.some(d => d.name.getText(ast) === 'timelineEntries'));
    const timelines = vm.runInNewContext(ts.transpileModule(timelineStatement.getText(ast) + '\n timelineEntries.value;', { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, { computed: vue.computed, baseTimelineEntries: vue.ref([{ id: 'finish-plan', type: 'plan' }, { id: 'live-completion', type: 'completion' }]), reviewPlacement: vue.ref({ unplaced: ['unanchored'] }), unplacedLiveReviewers: vue.ref([]), unplacedReviewEntry: { id: 'unplaced-final-review', type: 'review', timestamp: 0 }, props: { isRunning: false } });
    assert.equal(timelines[1].type, 'review'); assert.equal(timelines[2].type, 'completion', 'unanchored fallback is before final response, not after');
    assert(text(reviews()[2]).includes('通过'), 'completed conclusion retained');
    await emit('channel-run-started', { session_id: 'existing-session', run_id: 'fixture-run-298', goal: 'next run' });
    await vue.nextTick();
    assert.equal(reviews().length, 0);
    progress({ type:'child_reviewer_stream', child_run_id:'stop-one', role_label:'慢审查员', stream_type:'thinking', chunk:'先前片段' });
    progress({ type:'child_reviewer_stream', child_run_id:'keep-one', role_label:'正常审查员', stream_type:'thinking', chunk:'继续核对' });
    await vue.nextTick();
    const stoppedCard = () => cards().find(el => el.props['data-worker-id'] === 'stop-one');
    const keptCard = () => cards().find(el => el.props['data-worker-id'] === 'keep-one');
    const stopButton = card => all(card, el => el.props.class === 'worker-stop-review')[0];
    await stopButton(stoppedCard()).props.onClick({stopPropagation(){}}); await vue.nextTick();
    assert.equal(stopRequests.at(-1),'stop-one');
    assert(text(stoppedCard()).includes('已停止'));
    assert(!stopButton(stoppedCard()));
    assert(stopButton(keptCard()), 'other reviewer remains independently stoppable and running');
    assert.equal(s.isRunning.value,true, 'single cancellation must not stop the parent');
    progress({ type:'child_reviewer_action', child_run_id:'stop-one', step:9, action:'read_file', params:{path:'late.rs'} });
    progress({ type:'child_reviewer_stream', child_run_id:'stop-one', stream_type:'thinking', chunk:'late chunk must not reopen' });
    await vue.nextTick();
    assert(s.teamWorkers.value.find(w=>w.id==='stop-one').reviewStopped);
    assert(!text(stoppedCard()).includes('late chunk'));
    rejectStop=true;
    await stopButton(keptCard()).props.onClick({stopPropagation(){}}); await vue.nextTick();
    assert(text(keptCard()).includes('stop request failed'), 'request failures remain visible and do not pretend success');
    rejectStop=false;
    const stopStart=Date.now()+1000;
    progress({type:'finish_review_progress',review_id:'final-stop',member_key:'final-stop',role_label:'终审员',phase:'waiting',started_at_ms:stopStart,elapsed_ms:100});
    await vue.nextTick();
    const finalStop = () => cards().find(el=>el.props['data-review-id']==='final-stop');
    await stopButton(finalStop()).props.onClick({stopPropagation(){}}); await vue.nextTick();
    progress({type:'finish_review_progress',review_id:'final-stop',member_key:'final-stop',role_label:'终审员',phase:'passed',started_at_ms:stopStart,elapsed_ms:200});
    await vue.nextTick();
    assert.equal(s.reviewProgress.value.find(r=>r.id==='final-stop').phase,'cancelled', 'late success cannot overwrite manual cancellation');
    assert(!stopButton(finalStop()));

    // Production relay shape. Plan review may be registered by submit_plan
    // without a visible dispatch row; its wait still carries the exact ID.
    const planReview = { type: 'child_task_progress', child_run_id: 'plan-review-executor', review: { label: '技术主管', model: 'fixture' } };
    progress({ ...planReview, event: { type: 'started' } });
    progress({ type: 'step_new', step: { id: 11, tool: 'wait_jobs', params: { job_ids: ['plan-review-executor', 'shell-job'] } } });
    const planWait = s.steps.value.find(step => step.stepId === 11);
    const { extractSubagentsFromStep } = load(path.join(base, 'workerUtils.ts'));
    assert.deepEqual(Array.from(extractSubagentsFromStep(planWait, s.steps.value, s.teamWorkers.value), w => w.id), ['plan-review-executor']);
    progress({ ...planReview, event: { type: 'step_new', step: {
        id: 0, tool: 'parallel', description: '核对服务状态',
        params: { parallel: [{ tool: 'run_command', params: { command: 'printf status' } }, { tool: 'read_file', params: { path: 'service.log', start_line: 15 } }] },
    } } });
    progress({ ...planReview, event: { type: 'step_start', step_id: 0 } });
    await vue.nextTick();
    const planCard = () => cards().find(el => el.props['data-worker-id'] === 'plan-review-executor');
    assert(text(planCard()).includes('run_command\nprintf status'));
    assert(text(planCard()).includes('read_file · service.log · #L15'));
    progress({ ...planReview, event: { type: 'step_error', step_id: 0, duration_ms: 19 } });
    await vue.nextTick();
    assert(text(planCard()).includes('执行失败'));
    progress({ ...planReview, event: { type: 'returned', execution_status: 'succeeded', duration_ms: 1234 } });
    progress({ ...planReview, event: { type: 'step_start', step_id: 0 } });
    await vue.nextTick();
    const planWorker = s.teamWorkers.value.find(w => w.id === 'plan-review-executor');
    assert.equal(planWorker.status, 'succeeded');
    assert.equal(planWorker.steps[0].status, 'failed');
    assert(text(planCard()).includes('已保存审查结果'));

    const finalBase = { type: 'finish_review_progress', review_id: 'final-executor-member', member_key: 'final-executor', role_label: '终审员', phase: 'preparing', started_at_ms: stopStart };
    progress(finalBase);
    progress({ ...planReview, child_run_id: 'real-final-child', review: { member_id: 'final-executor-member' }, event: { type: 'started' } });
    await vue.nextTick();
    const finalCard = () => cards().find(el => el.props['data-review-id'] === 'final-executor-member');
    assert(text(finalCard()).includes('等待响应'), 'executor start immediately moves card out of preparing');
    assert(!text(finalCard()).includes('准备中'));
    progress({ ...planReview, child_run_id: 'real-final-child', review: { member_id: 'final-executor-member' }, event: {
        type: 'step_new', step: { id: 0, tool: 'get_step_output', params: { output_id: 'evidence-1' } },
    } });
    progress({ ...finalBase, phase: 'tool', description: '正在取证：读取步骤回执', elapsed_ms: 50 });
    progress({ ...planReview, child_run_id: 'real-final-child', review: { member_id: 'final-executor-member' }, event: {
        type: 'step_start', step_id: 0, description: '读取步骤回执',
    } });
    await vue.nextTick();
    assert(text(finalCard()).includes('取证中') || text(finalCard()).includes('读取步骤回执'));
    progress({ ...finalBase, phase: 'converging', description: '正在校验并收口终审结论', elapsed_ms: 100 });
    progress({ ...planReview, child_run_id: 'real-final-child', review: { member_id: 'final-executor-member' }, event: { type: 'step_start', step_id: 1, description: '提交判决' } });
    progress({ ...planReview, child_run_id: 'real-final-child', review: { member_id: 'final-executor-member' }, event: { type: 'step_done', step_id: 1 } });
    assert.equal(s.reviewProgress.value.find(item => item.id === 'final-executor-member').phase, 'converging');
    progress({ ...finalBase, phase: 'passed', elapsed_ms: 250 });
    await vue.nextTick();
    assert(!s.teamWorkers.value.some(w => w.id === 'real-final-child'), 'final executor belongs to its existing member card');
    toggle(finalCard()).props.onClick(); await vue.nextTick();
    assert(text(finalCard()).includes('get_step_output · output_id=evidence-1'));

    const { historicalReviewer } = load(path.join(base, 'reviewWorkerSteps.ts'));
    const saved = historicalReviewer({ id: 'plan-review-executor', purpose: 'plan_review', status: 'running', steps: [
        { id: 0, tool: 'read_file', status: 'succeeded', params: { path: 'service.log' } },
    ] });
    assert.equal(extractSubagentsFromStep(planWait, [planWait], [saved])[0].steps[0].tool, 'read_file');
    assert.equal(saved.status, 'challenged', 'historical running status does not imply an attached executor');
    app.unmount();
    await checkAllWorkerRoles();
    console.log('PASS member UI: all child roles, single/multi reviewers, bounded live thought/steps, independent scrolling, terminal collapse, compact finals, fallback, stop, reset');
}
async function checkAllWorkerRoles() {
    const worker = vue.ref(null);
    const running = vue.ref(true);
    const root = node('root');
    const app = renderer.createApp({ render: () => worker.value ? vue.h(Component, { worker: worker.value, isRunning: running.value }) : null });
    app.mount(root);
    const card = () => all(root, el => el.type === 'article')[0];
    const body = () => all(card(), el => String(el.props.class).includes('worker-live-body'));
    for (const [role, label] of [['reviewer', '方案审查员'], ['reviewer', '阶段审查员'], ['coder', '写入 Agent'], ['researcher', '侦察 Agent'], ['worker', '通用 Agent'], ['master', '协作 Agent']]) {
        worker.value = { id: role + label, name: role, role, roleLabel: label, status: 'pending', progress: 0, startedAt: 1000 };
        await vue.nextTick();
        assert.equal(body().length, 1, 'even one pending/no-thought member starts with visible state: ' + label);
        assert(text(card()).includes('等待中'));
        worker.value.status = 'running';
        worker.value.currentStep = '读取方案依据';
        worker.value.currentTool = 'read_file';
        worker.value.steps = [{ stepNumber: 1, title: '读取方案依据', tool: 'read_file', status: 'succeeded', durationMs: 120 }];
        worker.value.thought = '早期内容'.repeat(2000) + '\n最新判断：正在核对边界。';
        await vue.nextTick(); await vue.nextTick();
        assert(text(card()).includes('1 步'));
        assert(text(card()).includes('当前工具') && text(card()).includes('read_file'));
        assert(text(card()).includes('最新判断'));
        const fragment = all(card(), el => el.props.class === 'worker-thought-fragment')[0];
        assert(text(fragment).endsWith(worker.value.thought.slice(-4000)), 'bounded preview retains latest real thought');
        assert(text(fragment).length <= 4005, 'default thought DOM remains bounded including its source label');
        assert(worker.value.thought.length > 4000);
        const pane = all(card(), el => String(el.props.class).includes('worker-activity-scroll'))[0];
        pane.scrollHeight = 500; pane.clientHeight = 66; pane.scrollTop = 100;
        pane.props.onWheelPassive();
        worker.value.thought += '新增'; await vue.nextTick(); await vue.nextTick();
        assert.equal(pane.scrollTop, 100, 'child streaming respects a reader scrolling up');
        pane.scrollTop = 434; pane.props.onScrollPassive();
        worker.value.thought += '继续'; await vue.nextTick(); await vue.nextTick();
        assert.equal(pane.scrollTop, 500, 'child returns to local tail only after reader returns');
        toggle(card()).props.onClick(); await vue.nextTick();
        worker.value.currentStep = '核对下一项'; await vue.nextTick();
        assert.equal(body().length, 0, 'new action respects manual collapse');
        toggle(card()).props.onClick(); await vue.nextTick();
        const originalCard = card();
        worker.value.status = 'succeeded'; worker.value.currentStep = '已完成'; worker.value.durationMs = 12340;
        await vue.nextTick();
        assert.equal(card(), originalCard, 'terminal updates do not relocate/remount member');
        assert.equal(body().length, 0);
        assert(text(card()).includes('12.3s'));
        toggle(card()).props.onClick(); await vue.nextTick();
        assert.equal(body().length, 1, 'completed details can be reopened');
    }
    worker.value = { ...worker.value, id: 'stopped-child', status: 'running', currentStep: '执行中' };
    await vue.nextTick(); assert.equal(body().length, 1);
    running.value = false; await vue.nextTick();
    assert.equal(body().length, 0); assert(text(card()).includes('状态待核对'));
    running.value = true; worker.value = { ...worker.value, id: 'failed-child', status: 'running' };
    await vue.nextTick(); worker.value.status = 'failed'; worker.value.currentStep = '调用失败'; await vue.nextTick();
    assert.equal(body().length, 0); assert(text(card()).includes('调用失败'));
    app.unmount();
    const budgetReview = { id: 'budget', memberKey: 'budget', label: '审查员', model: 'test-model', phase: 'waiting', round: 11, toolSteps: 8, toolBudget: 8, receivedChars: 0, elapsedMs: 20000 };
    const budgetHtml = await snapshot([budgetReview]);
    assert(budgetHtml.includes('11 次'));
    assert(budgetHtml.includes('取证已用 8 / 上限 8 次') || budgetHtml.includes('8/8 步'), 'tool cap is not a cap on model requests');
    const expandedBudgetHtml = await snapshot([{ ...budgetReview, toolSteps: 9, toolBudget: 30 }]);
    assert(expandedBudgetHtml.includes('取证已用 9 / 上限 30 次') || expandedBudgetHtml.includes('9/30 步'), 'actual backend budget replaces the old default in the rendered row');
    assert(!expandedBudgetHtml.includes('上限 8 次') && !expandedBudgetHtml.includes('8 步'));
    const disabledHtml = await snapshot([{ ...budgetReview, toolSteps: 0, toolBudget: 0 }]);
    assert(disabledHtml.includes('关闭'));
    assert(!disabledHtml.includes('0/0'));
    const modelWorker = { id: 'w-model', name: '审查 · 架构专家', role: 'reviewer', roleLabel: '架构专家', model: 'gemini-3.8-flash', status: 'running', progress: 50, startedAt: Date.now() };
    const workerModelHtml = await snapshot([], -1, true, [modelWorker]);
    assert(workerModelHtml.includes('gemini-3.8-flash'), 'worker model must be visible in the rendered member progress');
    assert(workerModelHtml.includes('worker-line-model'), 'worker model pill is visible in progress line');
    assert(workerModelHtml.includes('执行模型：gemini-3.8-flash'), 'worker model is visible in expanded diagnostics');

    const { historicalReviewer: mapHistoricalReviewer, placeHistoricalStepReviewers } = load(path.join(base, 'reviewWorkerSteps.ts'));
    const step30History = { id: 'h-30', stepId: 30, tool: 'finish' };
    const step31History = { id: 'h-31', stepId: 31, tool: 'finish' };
    const failedHist = mapHistoricalReviewer({
        id: 'hist-30', purpose: 'final_review', label: '基础审查员', model: 'nex-n2.6', status: 'failed',
        duration_ms: 8653, parent_step_id: 30, error_detail: '模型指令恢复已用完 2 次尝试',
        steps: [{ id: 0, tool: 'list_dir', status: 'succeeded', params: { path: 'out/check' } }],
    });
    const passedHist = mapHistoricalReviewer({
        id: 'hist-31', purpose: 'final_review', label: '基础审查员', model: 'nex-n2.6', status: 'succeeded',
        verdict: 'passed', duration_ms: 34950, parent_step_id: 31, steps: [],
    });
    const legacyHist = mapHistoricalReviewer({
        id: 'hist-legacy', purpose: 'final_review', model: 'nex-n2.6', status: 'failed', steps: [],
    });
    const typedFailure = mapHistoricalReviewer({ id: 'typed-failure', status: 'failed', error_kind: 'invalid_output' });
    assert.equal(typedFailure.currentStep, '模型输出无效或缺失');
    assert.equal(failedHist.roleLabel, '基础审查员');
    assert.equal(failedHist.extra.parentStepId, 30);
    assert.equal(passedHist.currentStep, '已保存审查结果');
    const histPlacement = placeHistoricalStepReviewers([step30History, step31History], [failedHist, passedHist, legacyHist], new Set(['hist-31']));
    assert.deepEqual(histPlacement.owners.get(step30History)?.map(w => w.id), ['hist-30']);
    assert.equal(histPlacement.owners.has(step31History), false, 'live-covered review is not duplicated');
    assert.equal(histPlacement.placedIds.has('hist-30'), true);
    assert.equal(histPlacement.placedIds.has('hist-legacy'), false, 'missing parent_step_id never guesses a step');
    const sameNumberRetry = { id: 'h-30-retry', stepId: 30, tool: 'finish' };
    const historicalRetry = mapHistoricalReviewer({ id: 'retry-hist', purpose: 'final_review', status: 'failed', parent_step_id: 30, parent_step_occurrence: 1 });
    const repeatedHistory = placeHistoricalStepReviewers([step30History, sameNumberRetry], [historicalRetry, failedHist], new Set());
    assert.deepEqual(repeatedHistory.owners.get(sameNumberRetry)?.map(w => w.id), ['retry-hist']);
    assert.equal(repeatedHistory.placedIds.has('hist-30'), false, 'old ambiguous records remain unplaced');
    const expandedFailedHistHtml = await snapshot([], 0, false, [failedHist]);
    assert(expandedFailedHistHtml.includes('基础审查员'));
    assert(expandedFailedHistHtml.includes('nex-n2.6'));
    assert(expandedFailedHistHtml.includes('模型指令恢复已用完 2 次尝试'));

    const source = fs.readFileSync(path.join(base, 'AgentChatStream.vue'), 'utf8');
    const template = sfc.parse(source).descriptor.template.content;
    assert(template.includes('v-for="worker in getAmbientWorkerRows(item.step)"'));
    assert(template.includes('v-for="worker in getAmbientWorkerRows(step)"'), 'both display modes use the same owned member rows');
    assert(template.includes('v-for="worker in getStepHistoricalReviews(item.step)"'));
    assert(template.includes('v-for="worker in getStepHistoricalReviews(step)"'));
    assert(!template.includes('class="subagent-orchestration-card"'), 'old duplicated collaboration large card is not mounted');
}
async function snapshot(reviews, expandedIndex = -1, isRunning = true, workers = []) {
    const root = node('root');
    const app = renderer.createApp({ render: () => vue.h('div', { class: 'ambient-workers-list' }, [...workers.map(worker => vue.h(Component, { key: worker.id, worker, isRunning })), ...reviews.map(review => vue.h(Component, { key: review.id, review, isRunning }))]) });
    app.mount(root);
    if (expandedIndex >= 0) { toggle(all(root, el => el.type === 'article')[expandedIndex]).props.onClick(); await vue.nextTick(); }
    const escape = value => String(value).replace(/[&<>\"]/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '\"': '&quot;' }[ch]));
    function serialize(el) {
        if (el.type === '#comment') return '';
        if (el.type === '#text') return escape(el.text);
        const attrs = Object.entries(el.props).filter(([key, value]) => !key.startsWith('on') && value != null).map(([key, value]) => ` ${key}="${escape(value)}"`).join('');
        return `<${el.type}${attrs}>${escape(el.text)}${el.children.map(serialize).join('')}</${el.type}>`;
    }
    const html = root.children.map(serialize).join('');
    app.unmount();
    return html;
}
module.exports = { snapshot, css: descriptor.styles.map(style => style.content).join('\n') };
if (require.main === module) main().then(() => process.exit(0), e => { console.error(e); process.exit(1); });
