// Exercise real sidebar pointer capture with a disposable project/session store.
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
const sessions = Array.from({length: 48}, (_, i) => ({
    id: 'chat-' + i, title: '对话 ' + i, model_id: 'model', project_id: null,
    created_at: now, updated_at: now, message_count: 1,
}));
window.moves = [];
mockIPC((cmd, args) => {
    switch (cmd) {
        case 'get_sessions': return sessions;
        case 'list_agent_projects': return [
            {id: 'a', name: '文档整理', root_path: '/a'},
            {id: 'b', name: '服务开发', root_path: '/b'},
        ];
        case 'list_agent_project_sessions': return sessions.filter(s => s.project_id === args.projectId);
        case 'move_agent_session_to_project': {
            const chat = sessions.find(s => s.id === args.sessionId);
            if (window.failMove) throw Error('任务正在执行');
            if (chat.project_id !== args.previousProjectId) throw Error('stale source');
            window.moves.push([chat.id, chat.project_id, args.projectId]);
            chat.project_id = args.projectId;
            return null;
        }
        case 'get_all_models_with_platform': return [{ id:'model', name:'model', display_name:'model', platform_name:'test' }];
        case 'control_child_task': return { tasks: [] };
        case 'get_agent_checkpoint': return null;
        default: return [];
    }
}, { shouldMockEvents: true });
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({ entry }, async ({ call, evaluate, waitFor, screenshot }) => {
    await call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
    const row = '[data-move-session="chat-1"]';
    const a = '[data-session-target="a"]', b = '[data-session-target="b"]';
    const has = selector => '!!document.querySelector(' + JSON.stringify(selector) + ')';
    const point = selector => evaluate(`(() => {
        const rect = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
        return {x: rect.left + 62, y: rect.top + rect.height / 2};
    })()`);
    const mouse = (type, position) => call('Input.dispatchMouseEvent', {
        type, ...position, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1,
    });
    // WebKit may start a selection on adjacent text even when the source row is unselectable.
    const canSelect = () => evaluate(`document.querySelector('.project-name').dispatchEvent(
        new Event('selectstart', { bubbles: true, cancelable: true }))`);
    const dragTo = async (target, source = row) => {
        const start = await point(source);
        const end = await point(target);
        await mouse('mousePressed', start);
        assert.equal(await canSelect(), false, 'block selection before the drag threshold');
        await mouse('mouseMoved', { ...start, x: start.x + 10 });
        await mouse('mouseMoved', end);
        assert.equal(await canSelect(), false, 'block selection over other rows');
        assert.equal(await evaluate('window.getSelection().toString()'), '');
        return async () => {
            await mouse('mouseReleased', end);
            assert.equal(await canSelect(), true, 'restore selection on release');
        };
    };
    await waitFor(has(row) + ' && ' + has(b));
    const active = await evaluate('document.querySelector(".task-row.active")?.dataset.moveSession');
    // Exercise native selection even in Chromium, where the row normally suppresses it via CSS.
    await evaluate(`window.selectionStyle = document.createElement('style');
        selectionStyle.textContent = '.task-label, .leaf-label { user-select:text !important; }';
        document.head.append(selectionStyle)`);
    let release = await dragTo(a);
    await waitFor(has(a + '[data-drag-over]'));
    await screenshot('move-to-project.png', { clip: { x: 0, y: 0, width: 420, height: 820, scale: 1 } });
    await release();
    await waitFor(has(row + '[data-from-project="a"]'));
    await evaluate('selectionStyle.remove()');
    assert.equal(await evaluate(has('.task-row' + row)), false);
    release = await dragTo(a);
    assert.equal(await evaluate(has('[data-drag-over]')), false);
    await release();
    release = await dragTo(b);
    await call('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape' });
    assert.equal(await canSelect(), true, 'restore selection on Escape');
    await release();
    assert.equal(await evaluate(has('.session-drag-hint')), false);
    assert.equal(await evaluate('moves.length'), 1);
    await evaluate('window.failMove = true');
    release = await dragTo(b);
    await release();
    await waitFor('document.querySelector(".toast-text")?.textContent.includes("任务正在执行")');
    assert.equal(await evaluate(has(row + '[data-from-project="a"]')), true);
    await evaluate('window.failMove = false');
    release = await dragTo(b);
    await release();
    await waitFor(has(row + '[data-from-project="b"]'));
    assert.equal(await evaluate(has(row + '[data-from-project="a"]')), false);
    release = await dragTo('.tasks-section .section-title');
    await waitFor(has('.tasks-section[data-drag-over]'));
    await release();
    await waitFor(has('.task-row' + row));
    assert.deepEqual(await evaluate('moves'), [['chat-1',null,'a'], ['chat-1','a','b'], ['chat-1','b',null]]);
    assert.equal(await evaluate('document.querySelector(".task-row.active")?.dataset.moveSession'), active);
    await evaluate('window.list = document.querySelector(".sidebar-scrollable-body"); list.scrollTop = 300');
    const edge = await evaluate('({x:100,y:list.getBoundingClientRect().top+3})');
    await mouse('mousePressed', await point('[data-move-session="chat-12"]'));
    await mouse('mouseMoved', edge);
    await waitFor('list.scrollTop < 150', 'auto-scroll up');
    await mouse('mouseReleased', { x: 510, y: 350 });
    assert.equal(await evaluate('moves.length'), 3);
    await evaluate('list.scrollTop = 0; document.querySelector(".nav-row.new-task").click()');
    await waitFor(has('.task-row.is-draft'));
    const draft = await evaluate('document.querySelector(".task-row.is-draft").dataset.moveSession');
    release = await dragTo(a, '.task-row.is-draft');
    await release();
    await waitFor(has('.session-leaf.is-draft[data-from-project="a"]'));
    assert.equal(await evaluate('document.querySelector(".session-leaf.is-draft").dataset.moveSession'), draft);
    release = await dragTo('.tasks-section .section-title', '.session-leaf.is-draft');
    await release();
    await waitFor(has('.task-row.is-draft'));
    assert.equal(await evaluate('moves.length'), 3, 'unsaved drafts stay local');
    const search = await point('.task-search-input');
    await mouse('mousePressed', search);
    assert.equal(await canSelect(), true, 'search field is not a drag handle');
    await mouse('mouseReleased', search);
    const label = await point(row);
    for (const clickCount of [1, 2]) {
        for (const type of ['mousePressed', 'mouseReleased']) {
            await call('Input.dispatchMouseEvent', {
                type, ...label, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount,
            });
        }
    }
    await waitFor(has('.task-rename-box'));
    const rename = await point('.task-rename-box');
    await mouse('mousePressed', rename);
    assert.equal(await canSelect(), true, 'renaming still allows selection');
    await mouse('mouseMoved', { ...rename, x: rename.x - 54 });
    await mouse('mouseReleased', { ...rename, x: rename.x - 54 });
    assert.equal(await evaluate('document.querySelector(".task-rename-box").selectionEnd > document.querySelector(".task-rename-box").selectionStart'), true);
    console.log('PASS: sidebar session moves, cancellation, rejection, auto-scroll, drag selection and editing');
});
