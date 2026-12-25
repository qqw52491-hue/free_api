import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp, h, reactive, nextTick } from 'vue';
window.flushChatRender = nextTick;
import Chat from '/src/components/agent/AgentChatStream.vue';
window.testChat = reactive({
    currentGoal: '', isRunning: false, completionPending: false, completionMessage: '',
    finalSummary: '', finalArtifacts: [], steps: [], historyTurns: [], humanInterventions: [],
    legacyMessages: Array.from({length: 12}, (_, i) => ({
        id: 'old-' + i, role: i % 2 ? 'assistant' : 'user',
        content: '历史内容 ' + i + '\\n\\n'.repeat(2) + ('历史段落。\\n\\n').repeat(12),
    })),
});
createApp({render: () => h(Chat, window.testChat)}).mount('#app');
`;
const css = 'html,body,#app{margin:0;height:100%;display:flex;flex-direction:column;width:100%}';
const viewport = 'document.querySelector(".process-tree")';
const bottom = `(${viewport}.scrollHeight - ${viewport}.scrollTop - ${viewport}.clientHeight < 4)`;
const waitFrames = 'new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(r))))';

await withAgentBrowser({ entry, style: css }, async ({ evaluate, waitFor }) => {
    await waitFor(`${viewport}?.scrollHeight > ${viewport}?.clientHeight * 2`, 'chat with scrollable history');
    await evaluate(`${viewport}.scrollTop = 80;${waitFrames}`);
    await evaluate("Object.assign(testChat,{currentGoal:'新问题',isRunning:true})");
    await waitFor(bottom, 'send follows the new question from older history');
    await evaluate(`window.progress = {
        0: {finding:'先核对原始数据。', findingKind:'start'},
        12: {finding:'已定位差异，接下来核对公式。', findingKind:'breakthrough'},
        20: {finding:'公式已修正，正在复查总数。'},
        21: {thinking:'内部推理'},
    };
    window.makeSteps = n => Array.from({length:n}, (_, i) => ({
        ...window.progress[i],
        id: 'step-' + i, planId:'check', planTitle:'检查文档', timestamp:Date.now()+i,
        description:'处理文档第 ' + i + ' 项', status:i===n-1 ? 'running':'succeeded',
        tool:i%2?'local_shell':'local_file', action:i%2?'exec':'read'
    }));${waitFrames}`);
    const liveGaps = await evaluate(`(async () => {
        const el = ${viewport};
        const gap = () => el.scrollHeight - el.clientHeight - el.scrollTop;
        const results = [];
        for (const n of [1,8,16,23]) {
            testChat.steps = makeSteps(n);
            await flushChatRender();
            results.push(gap());
            await ${waitFrames};
            results.push(gap());
        }
        testChat.steps = makeSteps(1);
        await flushChatRender();
        gap(); // layout shrinks and clamps scrollTop before the replacement renders
        testChat.steps = makeSteps(24);
        await flushChatRender();
        await ${waitFrames};
        results.push(gap());
        return results;
    })()`);
    assert(liveGaps.every(gap => gap < 4), 'new steps and replacement must follow in the same render: ' + liveGaps);
    await evaluate(`${viewport}.scrollTop = 120; ${waitFrames}`);
    const duringRead = await evaluate(`${viewport}.scrollTop`);
    await evaluate(`testChat.steps = makeSteps(26); ${waitFrames}`);
    assert.equal(await evaluate(`${viewport}.scrollTop`), duringRead, 'new steps leave a reader in history');
    await evaluate(`document.querySelector('.follow-latest').click(); ${waitFrames}`);
    await waitFor(bottom, 'jump to latest while running');
    const notes = 'Array.from(document.querySelectorAll(".ambient-narrative"), el => el.textContent.trim())';
    const expected = ['先核对原始数据。', '已定位差异，接下来核对公式。', '公式已修正，正在复查总数。'];
    assert.deepEqual(await evaluate(notes), expected, 'live progress includes unclassified findings');
    assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll(".ambient-narrative"),
        el => el.nextElementSibling.dataset.previewId)`), ['step-0','step-12','step-20'], 'each update precedes its own action');
    await evaluate(`document.querySelectorAll('.toggle-btn')[1].click(); ${waitFrames}`);
    assert.deepEqual(await evaluate(notes), expected.slice(-1), 'collapsed running plan keeps the latest update');
    await evaluate(`document.querySelector('.plan-row.is-running-row').click(); ${waitFrames}`);
    assert.deepEqual(await evaluate(notes), expected, 'expanded detailed view keeps updates in order');
    const pane = 'document.querySelector(".plan-children-inner")';
    const paneBottom = `(${pane}.scrollHeight - ${pane}.clientHeight - ${pane}.scrollTop < 4)`;
    await waitFor(`${pane}?.scrollHeight > 400 && ${pane}.clientHeight >= 239 && ${paneBottom}`, 'expanded plan scrolls to its last step');
    await evaluate(`testChat.steps = makeSteps(30); ${waitFrames}`);
    await waitFor(paneBottom, 'new steps in expanded plan');
    await evaluate(`${pane}.querySelector('.plan-children').style.paddingBottom='140px'; ${waitFrames}`);
    assert(await evaluate(paneBottom), 'late step layout growth follows inside a fixed-height plan');
    await evaluate(`${pane}.scrollTop = 45; ${waitFrames}`);
    await evaluate(`testChat.steps = makeSteps(33); ${waitFrames}`);
    assert.equal(await evaluate(`${pane}.scrollTop`), 45, 'expanded plan respects manual reading');
    await evaluate(`document.querySelector('.resume-plan-follow-btn').click(); ${waitFrames}`);
    await waitFor(paneBottom, 'resume expanded plan');
    await evaluate(`document.querySelectorAll('.toggle-btn')[0].click(); ${waitFrames}`);
    // The host may still have the in-progress snapshot after the completion
    // event. Keep the long plan until it folds in the same patch as the answer.
    await evaluate(`Object.assign(testChat, {
        activeRunId: 'saved-run', liveRunId: 'saved-run',
        historyTurns: [{id:'saved-run', goal:testChat.currentGoal, status:'running',
            startedAt: Date.now()-1000, steps:[], messages:[], artifacts:[]}],
    });${waitFrames}`);
    await evaluate('testChat.completionPending = true');
    await waitFor('!!document.querySelector(".completion-pending-banner")');
    await waitFor(bottom, 'pending review follows newly mounted content');

    const finish = (prefix) => evaluate(`Object.assign(testChat, {
        isRunning: false, activeRunId: null, completionPending: false, completionMessage: '完成',
        finalSummary: (${JSON.stringify(prefix)} + '\\n\\n').repeat(70)
    })`);
    await finish('这是终审通过后显示的长回答。');
    await waitFor('!!document.querySelector(".final-response")');
    assert.equal(await evaluate('document.querySelectorAll(".user-message").length'), 1,
        'the stale running snapshot must not redisplay the question after completion');
    const revealGaps = await evaluate(`(async () => {
        const el = ${viewport};
        const gaps = [];
        for (let frame = 0; frame < 10; frame++) {
            await new Promise(resolve => requestAnimationFrame(resolve));
            await flushChatRender();
            gaps.push(el.scrollHeight - el.clientHeight - el.scrollTop);
        }
        return gaps;
    })()`);
    assert(revealGaps.every(gap => gap < 4), 'Markdown reveal must follow before paint: ' + revealGaps);
    await waitFor(bottom, 'approved long answer remains at the bottom when running turns off');
    // The host fetches the saved run after displaying the approved reply. That
    // swaps the entire live subtree for the saved timeline, not just its text.
    const replacementGaps = await evaluate(`(async () => {
        const historyRun = {
            id: 'saved-run', goal: testChat.currentGoal, status: 'succeeded',
            startedAt: Date.now() - 1000, completedAt: Date.now(),
            summary: testChat.finalSummary, artifacts: [],
            steps: testChat.steps.map(step => ({...step, id:'history-'+step.id, status:'succeeded'})),
            messages: [{
                id: 'late-saved-message', role: 'assistant', timestamp: Date.now() - 1,
                content: ('历史记录补齐的段落。\\n\\n').repeat(50),
            }],
        };
        testChat.liveRunId = historyRun.id;
        const samples = [];
        function sample() {
            const el = ${viewport};
            samples.push(el.scrollHeight - el.clientHeight - el.scrollTop);
        }
        testChat.historyTurns = [historyRun];
        await flushChatRender();
        sample(); // Visible history exists, before the next frame correction.
        await new Promise(resolve => requestAnimationFrame(() => { sample(); resolve(); }));
        return samples;
    })()`);
    assert(replacementGaps.every(gap => gap < 4), 'live-to-history must not expose a displaced viewport: ' + replacementGaps);
    await waitFor('!!document.querySelector("[data-tl=history-completion-saved-run]")', 'saved answer replaces its live copy');
    await evaluate(`document.querySelector('.ambient-stream-expand-btn').click(); ${waitFrames}`);
    assert.deepEqual(await evaluate(notes), expected, 'saved steps retain their progress updates');

    await evaluate(`Object.assign(testChat,{finalSummary:'',completionMessage:'',currentGoal:'下一条',steps:[],isRunning:true,activeRunId:null,liveRunId:null})`);
    await waitFor(bottom, 'second send follows the latest turn');
    await evaluate(`${viewport}.scrollTop = 120;${waitFrames}`);
    const readingTop = await evaluate(`${viewport}.scrollTop`);
    await finish('翻看历史时不应被新答案拉走。');
    await evaluate(waitFrames);
    assert.equal(await evaluate(`${viewport}.scrollTop`), readingTop, 'finishing never pulls a reader out of history');
    await evaluate('document.querySelector(".follow-latest").click()');
    await waitFor(bottom, 'jump to latest works after completion');

    // Simulate intrinsic size changes after the final text was already committed.
    await evaluate(`document.querySelector('.final-response').style.minHeight = (document.querySelector('.final-response').offsetHeight + 800) + 'px';${waitFrames}`);
    await waitFor(bottom, 'late layout growth keeps the viewport following');
    console.log('PASS: send, live steps, detailed plan, reviewed completion, live-to-history handoff, manual reading and late layout growth');
});
