// Exercise the actual completion rows, disclosure state and step navigation in Chrome.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp, h, reactive } from 'vue';
import Chat from '/src/components/agent/AgentChatStream.vue';
import '/src/themes.css';
document.documentElement.dataset.theme = 'dark';
const step = { id:'step-a', stepId:0, outputId:'source-a', status:'succeeded', tool:'local_shell',
    description:'查询服务状态', planId:'check', planTitle:'核对运行状态', timestamp:Date.now() };
const facts = { receipt:'r', notices:[], verification:{status:'not_required'}, review:{status:'passed'},
    evidenceItems:[
        {title:'服务状态', detail:'服务管理器返回 active。', outputIds:['source-a']},
        {title:'访问记录', detail:'查询时段内没有外部请求记录。', outputIds:[]}
    ] };
window.chat = reactive({
    currentGoal:'服务现在可以从外部访问吗？', legacyMessages:[], historyTurns:[], steps:[step],
    humanInterventions:[], isRunning:false, runState:'succeeded', completionMessage:'已提交',
    finalSummary:'**服务正在运行。**\\n\\n尚未从外部发起请求，无法确认外部访问是否正常。',
    finalArtifacts:[], deliveryFacts:facts, onSelectStep:id => window.selected = id,
});
createApp({ render: () => h(Chat, window.chat) }).mount('#app');
`;
const style = 'html,body,#app{margin:0;height:100%;display:flex;flex-direction:column;width:100%;color:var(--text-1);background:var(--bg-1);font:15px sans-serif}';
await withAgentBrowser({ entry, style }, async ({ call, evaluate, waitFor, screenshot }) => {
    const size = width => call('Emulation.setDeviceMetricsOverride', {width,height:540,deviceScaleFactor:1,mobile:false});
    await size(780);
    await waitFor('document.querySelector(".delivery-evidence summary")?.innerText.includes("2 项")');
    await waitFor('document.querySelector(".summary-rich:not(.is-streaming-text)")?.innerText.includes("无法确认外部访问是否正常。")');
    assert.equal(await evaluate('!!document.querySelector(".evidence-list")'), false);
    await evaluate('document.fonts.ready.then(() => true)');
    await screenshot('collapsed.png');
    await evaluate('document.querySelector(".delivery-evidence summary").click()');
    await waitFor('!!document.querySelector(".evidence-list button")');
    assert.equal(await evaluate('document.querySelectorAll(".evidence-item").length'), 2);
    assert.equal(await evaluate('document.body.innerText.includes("source-a")'), false);
    await evaluate('document.querySelector(".evidence-list button").click()');
    assert.equal(await evaluate('window.selected'), 'step-a');
    await screenshot('expanded.png');
    await evaluate('chat.steps.push({...chat.steps[0],id:"step-b",stepId:1})');
    await waitFor('!document.querySelector(".evidence-list button")');
    await evaluate('chat.steps.pop()');
    await size(360);
    await evaluate(`chat.deliveryFacts.evidenceItems[1] = {title:'来源', detail:'<img src=x>'+'x'.repeat(180),outputIds:['other']}`);
    await waitFor('document.body.innerText.includes("未匹配到本轮步骤")');
    assert.equal(await evaluate('!!document.querySelector(".evidence-list img")'), false);
    assert.equal(await evaluate('document.querySelector(".evidence-list").scrollWidth <= document.querySelector(".evidence-list").clientWidth'), true);
    await evaluate(`chat.liveRunId = 'saved';
        chat.historyTurns = [{id:'saved',status:'succeeded',goal:chat.currentGoal,steps:chat.steps,
            messages:[], summary:chat.finalSummary,artifacts:[],startedAt:Date.now(),completedAt:Date.now(),
            deliveryFacts:chat.deliveryFacts}]`);
    await waitFor('document.querySelector(".delivery-evidence")?.open === false');
    assert.equal(await evaluate('document.querySelectorAll(".delivery-evidence").length'), 1);
    await evaluate('chat.deliveryFacts.evidenceItems = []');
    await waitFor('!document.querySelector(".delivery-evidence")');
    assert.equal(await evaluate('document.querySelector(".summary-rich").innerText.includes("尚未从外部")'), true);
});
console.log('PASS: collapsed live and saved evidence, optional rows, narrow layout, safe text and exact step navigation');
