import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp, h, reactive, nextTick } from 'vue';
import '/src/style.css';
import '/src/themes.css';
import Chat from '/src/components/agent/AgentChatStream.vue';
import Rich from '/src/components/charts/RichContentRenderer.vue';

window.checkParagraphBoundary = async (finishTogether) => {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const state = reactive({content: '标题段落\\n\\n已确认原因并完成测试\\n\\n', streaming: true});
    const app = createApp({render: () => h(Rich, state)});
    app.mount(host);
    try {
        const first = host.querySelector('p');
        const faded = () => host.querySelectorAll('p:nth-child(2) .stream-tail-fade').length;
        const before = faded();
        state.content += '接下来复核结果。';
        if (!finishTogether) await nextTick();
        state.streaming = false;
        await nextTick();
        return { before, after: faded(), sameFirst: first === host.querySelector('p'),
            paragraphs: host.querySelectorAll('p').length };
    } finally {
        app.unmount();
        host.remove();
    }
};

document.documentElement.dataset.theme = 'dark';
document.documentElement.dataset.appearance = 'v3';

window.flushChatRender = nextTick;
window.testChat = reactive({
    currentGoal: '',
    isRunning: false,
    completionPending: false,
    completionMessage: '',
    finalSummary: '',
    finalArtifacts: [],
    steps: [],
    historyTurns: [],
    humanInterventions: [],
    legacyMessages: [],
    activeRunId: null,
    liveRunId: null,
});
createApp({ render: () => h(Chat, window.testChat) }).mount('#app');
`;

const css = 'html,body,#app{margin:0;height:100%;display:flex;flex-direction:column;width:100%}';

await withAgentBrowser({ entry, style: css }, async ({ call, evaluate, waitFor }) => {
    await call('Emulation.setDeviceMetricsOverride', { width: 1100, height: 860, deviceScaleFactor: 1, mobile: false });
    await waitFor('!!document.querySelector(".process-tree")', 'chat mounted');

    // 1. Incremental Markdown streaming: settled DOM nodes persist, no lone surrogates, no end flash.
    const multiBlockReply = [
        '## Streaming Check',
        '',
        'First paragraph is completely settled before the code block begins. ' + 'Alpha beta gamma delta. '.repeat(4),
        '',
        '```',
        'const x = 1;',
        'const y = 2;',
        'console.log(x + y);',
        '```',
        '',
        'Second paragraph arrives after the code block 🚀✨🎉 with multi-byte emojis! ' + 'Smooth reveal content continues cleanly. '.repeat(8),
        '',
        'Third paragraph confirms the tail transitions to clean text nodes without any flash. ' + 'Final verification wording here. '.repeat(6),
    ].join('\n');

    await evaluate(`Object.assign(testChat, {
        currentGoal: 'Test incremental streaming',
        isRunning: true,
        activeRunId: 'run-inc',
        liveRunId: 'run-inc',
        historyTurns: [],
        steps: [],
        completionMessage: '',
        finalSummary: '',
    });`);
    await waitFor('!!document.querySelector(".user-message")', 'goal mounted');

    await evaluate(`Object.assign(testChat, {
        isRunning: false,
        activeRunId: null,
        completionMessage: '完成',
        finalSummary: ${JSON.stringify(multiBlockReply)},
    });`);
    await waitFor('!!document.querySelector(".final-response .markdown-segment h2") && !!document.querySelector(".final-response .markdown-segment pre") && document.querySelectorAll(".final-response .markdown-segment p").length >= 2', 'heading, code, and second paragraph mid-stream');

    const incResult = await evaluate(`(async () => {
        const seg = document.querySelector('.final-response .markdown-segment');
        const h2Ref = seg.querySelector('h2');
        const firstPRef = seg.querySelector('p');
        const preRef = seg.querySelector('pre');
        let loneSurrogate = false;
        let sameH2 = true;
        let sameFirstP = true;
        let samePre = true;
        const loneRe = /[\\uD800-\\uDBFF](?![\\uDC00-\\uDFFF])/;
        const start = performance.now();
        while (performance.now() - start < 4000) {
            const text = seg.textContent || '';
            if (loneRe.test(text)) loneSurrogate = true;
            if (seg.querySelector('h2') !== h2Ref) sameH2 = false;
            if (seg.querySelector('p') !== firstPRef) sameFirstP = false;
            if (seg.querySelector('pre') !== preRef) samePre = false;
            const streaming = !!document.querySelector('.final-response.is-streaming');
            if (!streaming) break;
            await new Promise(requestAnimationFrame);
        }
        await flushChatRender();
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        const fadeSpansLeft = seg.querySelectorAll('.stream-tail-fade').length;
        const lastP = Array.from(seg.querySelectorAll('p')).at(-1);
        const firstChildIsText = lastP?.firstChild?.nodeType === Node.TEXT_NODE;
        const settledAnims = [
            ...(seg.querySelector('h2')?.getAnimations() || []),
            ...(seg.querySelector('p')?.getAnimations() || []),
            ...(seg.querySelector('pre')?.getAnimations() || []),
        ].length;
        const stillStreaming = !!document.querySelector('.final-response.is-streaming');
        return { sameH2, sameFirstP, samePre, loneSurrogate, fadeSpansLeft, firstChildIsText, settledAnims, stillStreaming };
    })()`);

    assert.equal(incResult.stillStreaming, false, 'reveal must finish');
    assert.equal(incResult.sameH2, true, 'settled h2 node must stay mounted during reveal');
    assert.equal(incResult.sameFirstP, true, 'settled first p node must stay mounted during reveal');
    assert.equal(incResult.samePre, true, 'settled pre node must stay mounted during reveal');
    assert.equal(incResult.loneSurrogate, false, 'must never split UTF-16 surrogate pairs');
    assert.equal(incResult.fadeSpansLeft, 0, 'no stream-tail-fade spans may remain after completion');
    assert.equal(incResult.firstChildIsText, true, 'final paragraph firstChild must be a clean Text node');
    assert.equal(incResult.settledAnims, 0, 'settled blocks must not replay entrance animations');

    for (const together of [true, false]) {
        const boundary = await evaluate(`checkParagraphBoundary(${together})`);
        assert.deepEqual(boundary, { before: 10, after: 0, sameFirst: true, paragraphs: 3 },
            'previous tail must settle even when the final frame adds a paragraph');
    }

    // 2. Seamless live-to-history handoff: active typewriter transfers exact progress; older turn renders instantly.
    const oldSummary = 'Older saved summary content that must appear immediately. '.repeat(8);
    const longSummary = 'Handoff smooth answer segment. '.repeat(80);
    for (const withSnapshot of [false, true]) {
        await evaluate(`Object.assign(testChat, {
            currentGoal: 'Test handoff',
            isRunning: true,
            activeRunId: 'run-handoff-${withSnapshot}',
            liveRunId: 'run-handoff-${withSnapshot}',
            completionMessage: '',
            finalSummary: '',
            historyTurns: [{
                id: 'run-old', goal: 'Old goal', status: 'succeeded',
                startedAt: Date.now() - 60000, completedAt: Date.now() - 50000,
                steps: [], messages: [], artifacts: [], summary: ${JSON.stringify(oldSummary)},
            }, ...(${withSnapshot} ? [{
                id: 'run-handoff-${withSnapshot}', goal: 'Test handoff', status: 'running',
                startedAt: Date.now(), steps: [], messages: [], artifacts: [], summary: '',
            }] : [])],
        });`);
        await evaluate('flushChatRender()');
        await waitFor('!!document.querySelector("[data-tl=history-completion-run-old]")', 'old turn mounted');
        const oldImmediateLen = await evaluate('document.querySelector("[data-tl=history-completion-run-old] .markdown-segment").textContent.length');
        assert(oldImmediateLen >= oldSummary.trim().length - 1, 'older saved turn must render 100% immediately');

        await evaluate(`Object.assign(testChat, {
            isRunning: false,
            activeRunId: null,
            completionMessage: '完成',
            finalSummary: ${JSON.stringify(longSummary)},
        });`);
        await waitFor('!!document.querySelector("[data-tl=live-completion] .markdown-segment")', 'live completion started');
        await evaluate('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
        const handoffCheck = await evaluate(`(async () => {
            const liveLen = document.querySelector('[data-tl=live-completion] .markdown-segment').textContent.length;
            const full = ${JSON.stringify(longSummary)};
            testChat.historyTurns = [
                ...testChat.historyTurns.filter(turn => turn.id === 'run-old'),
                {
                    id: 'run-handoff-${withSnapshot}', goal: 'Test handoff', status: 'succeeded',
                    startedAt: Date.now() - 2000, completedAt: Date.now(),
                    steps: [], messages: [], artifacts: [], summary: full,
                },
            ];
            await flushChatRender();
            const histEl = document.querySelector('[data-tl=history-completion-run-handoff-${withSnapshot}] .markdown-segment');
            const histLenAtMount = histEl ? histEl.textContent.length : -1;
            const start = performance.now();
            while (performance.now() - start < 4000) {
                if (!document.querySelector('[data-tl=history-completion-run-handoff-${withSnapshot}].is-streaming')) break;
                await new Promise(requestAnimationFrame);
            }
            await flushChatRender();
            const histFinalLen = document.querySelector('[data-tl=history-completion-run-handoff-${withSnapshot}] .markdown-segment').textContent.length;
            return { liveLen, histLenAtMount, histFinalLen, fullLen: full.trim().length };
        })()`);
        assert(handoffCheck.liveLen > 0 && handoffCheck.liveLen < handoffCheck.fullLen * 0.8, 'live completion must be mid-reveal before handoff: ' + JSON.stringify(handoffCheck));
        assert.equal(handoffCheck.histLenAtMount, handoffCheck.liveLen, 'saved reply must inherit the exact live prefix');
        assert(handoffCheck.histLenAtMount > 0 && handoffCheck.histLenAtMount < handoffCheck.fullLen * 0.9, 'history completion must continue from carried-over length instead of snapping to 100%: ' + JSON.stringify(handoffCheck));
        assert(handoffCheck.histFinalLen >= handoffCheck.fullLen - 1, 'handoff completion must finish to full length: ' + JSON.stringify(handoffCheck));
    }

    // 3. Step bars, repeat groups, ambient expand, and ticker-flip without filter: blur.
    await evaluate(`Object.assign(testChat, {
        currentGoal: 'Step animations test',
        isRunning: true,
        activeRunId: 'run-steps',
        liveRunId: 'run-steps',
        completionMessage: '',
        finalSummary: '',
        steps: [
            ...Array.from({ length: 14 }, (_, i) => ({
                id: 'rs-' + i, planId: 'p1', planTitle: '阶段一', timestamp: Date.now() + i,
                description: '执行步骤 ' + i, status: i === 13 ? 'running' : 'succeeded',
                tool: 'local_file', action: 'read', params: { path: 'src/file-' + i + '.ts' },
            })),
        ],
    });`);
    await waitFor('!!document.querySelector(".ambient-stream-expand-btn") || !!document.querySelector(".ambient-live-text-row")', 'ambient running stream');

    // Add a repeat group & saved plan to test ambient expand and repeat group details.
    await evaluate(`Object.assign(testChat, {
        isRunning: false, activeRunId: null,
        steps: [],
        historyTurns: [
            {
                id: 'run-steps-saved', goal: 'Steps saved', status: 'succeeded',
                startedAt: Date.now() - 5000, completedAt: Date.now() - 1000,
                summary: 'ok', artifacts: [], messages: [],
                steps: [
                    ...Array.from({ length: 10 }, (_, i) => ({
                        id: 'ss-' + i, planId: 'p-saved', planTitle: '长阶段测试', timestamp: Date.now() + i,
                        description: '读取文件 ' + i, status: 'succeeded',
                        tool: 'local_file', action: 'read', params: { path: 'src/file-' + i + '.ts' },
                    })),
                    ...Array.from({ length: 3 }, (_, i) => ({
                        id: 'rep-' + i, planId: 'p-saved', planTitle: '长阶段测试', timestamp: Date.now() + 20 + i,
                        description: '重复读取同一文件 ' + i, status: 'succeeded', source: '内部',
                        tool: 'local_file', action: 'read', params: { path: 'src/same.ts' },
                        view: { kind: 'read', path: 'src/same.ts' }, result: 'content',
                    })),
                ],
            },
        ],
    });`);
    await waitFor('!!document.querySelector(".ambient-stream-expand-btn")', 'ambient expand button');
    await evaluate(`(async () => {
        document.querySelector('.ambient-stream-expand-btn').click();
        await new Promise(r => setTimeout(r, 320));
    })()`);
    const ambientStyle = await evaluate(`(() => {
        const el = document.querySelector('.ambient-plan-stream');
        return { overflow: el.style.overflow, height: el.style.height, count: el.querySelectorAll('[data-preview-id]').length };
    })()`);
    assert.equal(ambientStyle.overflow, '', 'ambient stream must clear inline overflow after expand');
    assert.equal(ambientStyle.height, '', 'ambient stream must clear inline height after expand');
    assert(ambientStyle.count > 4, 'ambient stream must show expanded steps');

    // Verify repeat group expands and collapses cleanly without stray inline styles.
    await waitFor('!!document.querySelector(".action-group-toggle-btn")', 'repeat group toggle button');
    await evaluate(`(async () => {
        document.querySelector('.action-group-toggle-btn').click();
        await new Promise(r => setTimeout(r, 300));
    })()`);
    const repeatOpen = await evaluate(`(() => {
        const list = document.querySelector('.ambient-action-group-list');
        return list ? { height: list.style.height, overflow: list.style.overflow, count: list.querySelectorAll('.ambient-action-sub-row').length } : null;
    })()`);
    assert(repeatOpen && repeatOpen.count === 3, 'repeat group must reveal all 3 rows: ' + JSON.stringify(repeatOpen));
    assert.equal(repeatOpen.overflow, '', 'repeat group must clear inline overflow');
    assert.equal(repeatOpen.height, '', 'repeat group must clear inline height');
    await evaluate(`(async () => {
        document.querySelector('.action-group-toggle-btn').click();
        await new Promise(r => setTimeout(r, 300));
    })()`);
    assert.equal(await evaluate('!!document.querySelector(".ambient-action-group-list")'), false, 'repeat group must collapse cleanly');

    // Switch to detailed mode and test rapid double-click on plan expand/collapse.
    await evaluate('document.querySelectorAll(".toggle-btn")[1].click()');
    await waitFor('!!document.querySelector(".plan-row")', 'detailed plan row');
    await evaluate(`(async () => {
        const row = document.querySelector('.plan-row');
        row.click();
        await new Promise(requestAnimationFrame);
        row.click(); // interrupt opening immediately
        await new Promise(requestAnimationFrame);
        row.click(); // re-open cleanly
        await new Promise(r => setTimeout(r, 320));
    })()`);
    const openPlanState = await evaluate(`(() => {
        const inner = document.querySelector('.plan-children-inner');
        return inner ? { clientHeight: inner.clientHeight, overflow: inner.style.overflow, height: inner.style.height } : null;
    })()`);
    assert(openPlanState && openPlanState.clientHeight >= 239, 'detailed plan must open cleanly to full max-height: ' + JSON.stringify(openPlanState));
    assert.equal(openPlanState.overflow, '', 'opened plan must not leave inline overflow');
    assert.equal(openPlanState.height, '', 'opened plan must not leave inline height');

    await evaluate(`(async () => {
        document.querySelector('.plan-row').click();
        await new Promise(r => setTimeout(r, 300));
    })()`);
    assert.equal(await evaluate('!!document.querySelector(".plan-children-inner")'), false, 'collapsed plan must unmount inner cleanly');

    // Verify ticker-flip transition does not animate filter: blur.
    const tickerTransition = await evaluate(`(() => {
        const tree = document.querySelector('.process-tree');
        const scopeAttr = Array.from(tree.attributes).find(a => a.name.startsWith('data-v-'))?.name;
        const probe = document.createElement('span');
        if (scopeAttr) probe.setAttribute(scopeAttr, '');
        probe.className = 'ticker-flip-enter-active';
        tree.appendChild(probe);
        const prop = getComputedStyle(probe).transitionProperty;
        probe.remove();
        return prop;
    })()`);
    assert(!tickerTransition.includes('filter'), 'ticker-flip must not transition filter: ' + tickerTransition);
    assert(tickerTransition.includes('transform') && tickerTransition.includes('opacity'), 'ticker-flip must transition transform & opacity: ' + tickerTransition);

    // 4. Reduced motion: instant reveal, zero vLiveEntry animations, instant plan toggle.
    await call('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
    const reducedText = 'Reduced motion immediate full answer. '.repeat(20);
    await evaluate(`Object.assign(testChat, {
        currentGoal: 'Reduced motion check',
        isRunning: true,
        activeRunId: 'run-rm',
        liveRunId: 'run-rm',
        completionMessage: '',
        finalSummary: '',
        steps: [],
    });`);
    await flushAndCheck();
    async function flushAndCheck() {
        await evaluate('flushChatRender()');
        const userAnims = await evaluate('document.querySelector("[data-tl=live-user-goal]")?.getAnimations().length ?? 0');
        assert.equal(userAnims, 0, 'reduced motion must not animate vLiveEntry');
    }
    await evaluate(`Object.assign(testChat, {
        isRunning: false,
        activeRunId: null,
        completionMessage: '完成',
        finalSummary: ${JSON.stringify(reducedText)},
    });`);
    await evaluate('flushChatRender()');
    const rmLen = await evaluate('document.querySelector("[data-tl=live-completion] .markdown-segment")?.textContent.length ?? 0');
    assert(rmLen >= reducedText.trim().length - 1, 'reduced motion must reveal full answer immediately: ' + rmLen);

    console.log('PASS: incremental streaming, surrogate safety, seamless handoff, step/plan collapse, no filter blur, reduced motion');
});
