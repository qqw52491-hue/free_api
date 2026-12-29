// Real sidebar, inspector, composer, history rendering and invocation. Only the
// desktop IPC is simulated. The Rust tests exercise the SQLite projection.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import '/src/style.css';
import '/src/themes.css';
import AgentView from '/src/views/AgentView.vue';
document.documentElement.dataset.theme = 'dark';
document.documentElement.dataset.appearance = 'v3';
const now = new Date().toISOString();
const sessions = ['current', 'history', 'other', 'project-chat'].map((id, i) => ({
    id, title: ['本轮回归测试', '上次聊过的移动端方案', '长程上下文', '项目中的讨论'][i],
    model_id:'model', project_id:i===3?'p':null, updated_at:now, created_at:now, message_count:1,
}));
const pointer = s => ({session_id:s.id, title:s.title, updated_at:now, project_name:s.project_id?'开发项目':null});
const preview = '手机端先测两件事。切换会话后，未发送的草稿要留在原对话里。断线重连后，已经收到的消息不能重复显示。';
window.fixture = { reads: [], moves: [], goals: [] };
mockIPC((cmd,args) => {
    switch(cmd) {
        case 'get_sessions': return sessions;
        case 'list_agent_projects': return [{id:'p',name:'开发项目',root_path:'/project'}];
        case 'list_agent_project_sessions': return sessions.filter(s=>s.project_id===args.projectId);
        case 'get_all_models_with_platform': return [{id:'model',name:'model',display_name:'测试模型',platform_name:'test'}];
        case 'get_agent_checkpoint': return null;
        case 'control_child_task': return { tasks: [] };
        case 'move_agent_session_to_project': fixture.moves.push(args); return;
        case 'run_agent_main_loop': fixture.goals.push(args); return new Promise(()=>{});
        case 'browse_agent_sessions': {
            fixture.reads.push(args);
            const p=args.params;
            if (!p.session_id) return {sessions: sessions.filter(s=>s.id!==args.currentSessionId &&
                (s.title.includes(p.query) || (s.id==='history' && p.query==='更早的消息'))).map(pointer)};
            if (fixture.deleted) throw Error('未找到该普通对话');
            const session=pointer(sessions.find(s=>s.id===p.session_id));
            if (p.message_id) return {session, text:p.offset ? '结尾' : preview+'手机端完整原文', next_offset:p.offset?null:preview.length+7};
            const older=!!p.before_id || p.query==='更早的消息';
            return {session, progress:{recorded_status:'running',active_in_process:true,
                waiting_human:true,step_count:3,goal:'核对移动端',recent_steps:[{description:'运行移动端回归',status:'succeeded'}]},
                messages:[{message_id:older?'old':'recent',role:older?'user':'assistant',created_at:now,
                    text:older?'更早的消息':preview+'…',truncated:!older}], next_before_id:older?null:'recent'};
        }
        default: return [];
    }
}, {shouldMockEvents:true});
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({ entry }, async ({ call, evaluate, waitFor, screenshot }) => {
    await call('Emulation.setDeviceMetricsOverride', {width:1440,height:920,deviceScaleFactor:1,mobile:false});
    const el = s => 'document.querySelector(' + JSON.stringify(s) + ')';
    const exists = s => waitFor('!!' + el(s), s);
    const click = async s => { await exists(s); await evaluate(el(s) + '.click()'); };
    const fill = (s, text) => evaluate(`(() => { const n=${el(s)}; n.value=${JSON.stringify(text)};
        n.dispatchEvent(new Event('input',{bubbles:true})); })()`);
    const point = s => evaluate(`(() => { const r=${el(s)}.getBoundingClientRect(); return {x:r.left+r.width*.38,y:r.top+r.height*.5}; })()`);
    const row = id => '[data-reference-session="' + id + '"]';
    const box = id => '[data-session-composer="' + id + '"]';
    const drag = async (from, to) => {
        const start = await point(row(from)), end = await point(box(to) + ' textarea');
        const mouse = (type,p) => call('Input.dispatchMouseEvent',
            {type, ...p,button:'left',buttons:type==='mouseReleased'?0:1,clickCount:1});
        await mouse('mousePressed',start);
        await mouse('mouseMoved',{...start,x:start.x+12});
        await mouse('mouseMoved',end);
        assert.equal(await evaluate(`!!${el(box(to) + '[data-drag-over]')}`), from !== to);
        await mouse('mouseReleased',end);
    };
    const current = box('current');
    const pane = '.agent-panel-frame.is-active .conversation-pane';
    await click(row('current'));
    await exists(current + ' textarea');
    await fill(current+' textarea','对照上次的移动端方案，看看这次还漏了哪些测试？');
    await drag('current','current');
    assert.equal(await evaluate('!!'+el(current+' .conversation-chip')),false);
    await drag('history','current');
    await drag('history','current');
    assert.equal(await evaluate(el(current)+'.querySelectorAll(".conversation-chip").length'),1);
    assert.equal(await evaluate('fixture.reads.length + fixture.moves.length + fixture.goals.length'),0);
    assert.equal(await evaluate(el(current+' textarea')+'.value'),'对照上次的移动端方案，看看这次还漏了哪些测试？');
    await click(current+' .reference-open');
    await exists(pane+' .message');
    assert.equal(await evaluate('fixture.reads[0].params.session_id'),'history');
    assert.equal(await evaluate('fixture.reads[0].currentSessionId'),'current');
    await click(pane+' summary');
    await waitFor(el(pane)+'.textContent.includes("等待回答")');
    await screenshot('conversation-reference.png');
    await click(pane+' .read-more');
    await waitFor(el(pane)+'.textContent.includes("手机端完整原文")');
    await click(pane+' .read-more');
    await waitFor(el(pane)+'.textContent.includes("手机端完整原文结尾")');
    await click(pane+' .load-more');
    await waitFor(el(pane)+'.textContent.includes("更早的消息")');
    assert.equal(await evaluate('fixture.reads.at(-1).params.before_id'),'recent');
    await click(current+' .reference-remove');
    await click(pane+' .cite');
    await click(current+' .conversation-picker');
    await exists(pane+' .session-row');
    await fill(pane+' input','更早的消息');
    await click(pane+' form button');
    await waitFor(el(pane)+'.querySelectorAll(".session-row").length===1');
    await click(pane+' .session-link');
    await waitFor(el(pane)+'?.querySelector(".message-text")?.textContent==="更早的消息"');
    assert.equal(await evaluate('fixture.reads.at(-1).params.query'),'更早的消息');
    await click(pane+' .back');
    await exists(pane+' .session-row');
    await fill(pane+' input','项目中');
    await click(pane+' form button');
    await waitFor(el(pane)+'.querySelectorAll(".session-row").length===1');
    await click(pane+' .session-row .cite');
    await waitFor(el(current)+'.querySelectorAll(".conversation-chip").length===2');
    await screenshot('conversation-search.png');
    await click(current+' .submit-control');
    await waitFor('fixture.goals.length===1');
    const sent=await evaluate('fixture.goals[0]');
    assert.equal(sent.sessionId,'current');
    assert.match(sent.goal,/对照上次的移动端方案/);
    assert.match(sent.goal,/"session_id":"history"/);
    assert.match(sent.goal,/"session_id":"project-chat"/);
    assert.doesNotMatch(sent.goal,/手机端先测|断线重连|完整原文|更早的消息|updated_at|project_name/);
    assert.equal(await evaluate('!!'+el(current+' .conversation-chip')),false);
    const bubble='.agent-panel-frame.is-active .user-message-bubble';
    await exists(bubble+' .reference-open');
    assert.equal(await evaluate(el(bubble)+'.querySelectorAll(".conversation-chip").length'),2);
    assert.doesNotMatch(await evaluate(el(bubble)+'.innerText'),/session_id|task_store.sessions/);
    await evaluate('fixture.deleted=true');
    await click(bubble+' .reference-open');
    await waitFor(el(pane)+'?.textContent.includes("未找到该普通对话")');
    assert.equal(await evaluate('!!'+el(pane+' .message')),false);
    await click(row('other'));
    await exists(box('other'));
    await drag('current','other');
    await exists(box('other')+' .conversation-chip');
    assert.equal(await evaluate('!!'+el('[data-move-session="current"]')),false);
    // Drop a project conversation onto the right pane while the left pane
    // has a different unsent reference. Neither operation can move a project.
    await evaluate('fixture.deleted=false');
    await click(row('history')+' .split-btn');
    await exists('.is-split .is-right-pane '+box('history'));
    await click('[data-session-target="p"] .tree-arrow');
    await exists(row('project-chat'));
    await drag('project-chat','history');
    assert.equal(await evaluate(el(box('other')+' .reference-open')+'.textContent.trim()'),'本轮回归测试');
    assert.equal(await evaluate(el(box('history')+' .reference-open')+'.textContent.trim()'),'项目中的讨论');
    await drag('project-chat','other');
    await waitFor(el(box('other'))+'.querySelectorAll(".conversation-chip").length===2');
    assert.equal(await evaluate(el(box('history'))+'.querySelectorAll(".conversation-chip").length'),1);
    await screenshot('conversation-split.png');
    await click(box('history')+' .reference-open');
    await exists('.is-right-pane .conversation-pane .message');
    assert.equal(await evaluate('fixture.reads.at(-1).currentSessionId'),'history');
    assert.equal(await evaluate('fixture.reads.at(-1).params.session_id'),'project-chat');
    assert.equal(await evaluate('fixture.moves.length'),0);
    assert.equal(await evaluate('fixture.goals.length'),1);
    console.log('PASS: read-only conversation lookup, drag, preview, pagination, compact citations, reopening and running-source isolation');
});
