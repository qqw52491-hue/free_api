// Exercise the mounted workbench with the desktop theme and a long session list.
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
window.projectLoads = 0;
mockIPC((cmd, args) => {
    switch (cmd) {
        case 'get_sessions': return Array.from({ length: 200 }, (_, i) => ({
            id: 'session-' + i, title: '测试历史任务 ' + i, model_id: 'model',
            created_at: now, updated_at: now, message_count: 100,
        }));
        case 'get_messages': return Array.from({ length: 100 }, (_, i) => ({
            id: 'msg-' + i, session_id: args.sessionId, role: i % 2 ? 'assistant' : 'user',
            content: '测试对话段落 ' + i + ' 用于观察换行和布局变化。'.repeat(i % 2 ? 30 : 1),
            created_at: now, model_id: 'model',
        }));
        case 'list_agent_projects':
            window.projectLoads++;
            return [{ id: 'project', name: '示例项目', root_path: '/fixture', created_at: now, updated_at: now }];
        case 'get_all_models_with_platform': return [{ id: 'model', name: 'model', display_name: 'model', platform_name: 'test' }];
        case 'control_child_task': return { tasks: [] };
        case 'get_agent_checkpoint': return null;
        default: return [];
    }
}, { shouldMockEvents: true });
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({ entry }, async ({ call, evaluate, waitFor }) => {
    const resize = width => call('Emulation.setDeviceMetricsOverride', { width, height: 850, deviceScaleFactor: 1, mobile: false });
    const click = selector => evaluate(`document.querySelector('${selector}').click()`);
    const sidebarWidth = () => evaluate('document.querySelector(".app-sidebar").offsetWidth');
    await resize(1280);
    await waitFor('document.querySelectorAll(".task-row").length === 200 && document.querySelector(".tree-arrow") && document.querySelector(".manus-composer")', 'loaded sidebar');
    await click('.tree-arrow');
    await waitFor('!!document.querySelector(".project-children")', 'open project');
    await evaluate(`
        window.list = document.querySelector('.sidebar-scrollable-body');
        window.tree = document.querySelector('.project-sidebar-tree');
        list.scrollTop = 420;
        window.toggleSample = async () => {
            const nav = document.querySelector('.app-sidebar');
            const main = document.querySelector('.app-main-content');
            const icons = [...nav.querySelectorAll('.nav-row svg')];
            const label = nav.querySelector('.nav-row span');
            const positions = () => icons.map(icon => icon.getBoundingClientRect().x);
            const start = positions(), height = label.offsetHeight;
            const widths = new Set(), times = [];
            let drift = 0, wrapped = false;
            const t0 = performance.now();
            nav.querySelector('header button').click();
            do {
                await new Promise(requestAnimationFrame);
                times.push(performance.now());
                widths.add(main.offsetWidth);
                drift = Math.max(drift, ...positions().map((x, i) => Math.abs(x - start[i])));
                wrapped ||= label.offsetHeight !== height;
            } while (performance.now() - t0 < 300);
            return {
                widths: [...widths], drift, wrapped, hidden: getComputedStyle(list).visibility === 'hidden',
                firstFrameMs: Math.round(times[0] - t0),
                frameGapMs: Math.round(Math.max(...times.slice(1).map((t,i) => t - times[i]))),
            };
        }; void 0
    `);
    const loads = await evaluate('projectLoads');
    for (const collapsed of [true, false]) {
        const sample = await evaluate('toggleSample()');
        console.log(collapsed ? 'collapse' : 'expand', sample);
        assert.deepEqual(sample.widths, [1280 - (collapsed ? 64 : 268)]);
        assert.equal(sample.drift, 0);
        assert.equal(sample.wrapped, false);
        assert.equal(sample.hidden, collapsed);
        if (collapsed) {
            assert.equal(await evaluate(`(() => {
                const search = list.querySelector('input');
                search.focus();
                return document.activeElement === search || list.contains(document.elementFromPoint(100, 600));
            })()`), false, 'collapsed tasks cannot take focus or intercept clicks');
        }
        assert.equal(await evaluate('tree.isConnected && list.isConnected && !!tree.querySelector(".project-children")'), true);
        assert.equal(await evaluate('list.scrollTop'), 420);
    }
    assert.equal(await evaluate('projectLoads'), loads);

    // Drag through actual pointer capture, then reverse a running animation.
    const mouse = (type, x) => call('Input.dispatchMouseEvent', {
        type, x, y: 300, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1,
    });
    await mouse('mousePressed', 267);
    await mouse('mouseMoved', 350);
    await waitFor('document.querySelector(".app-sidebar").offsetWidth === 351', 'live drag');
    await mouse('mouseReleased', 350);
    await waitFor('localStorage.getItem("agent.navigation-width") === "351"', 'saved width');
    await click('.brand-toggle-btn');
    await evaluate('new Promise(requestAnimationFrame).then(() => document.querySelector(".brand-collapsed-logo").click())');
    await waitFor('!document.querySelector(".chat-column").getAnimations().length', 'motion settled');
    assert.equal(await sidebarWidth(), 351);
    assert.equal(await evaluate('document.querySelector(".app-main-content").getBoundingClientRect().x'), 351);

    await call('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
    await click('.brand-toggle-btn');
    assert.equal(await sidebarWidth(), 64);
    assert.equal(await evaluate('document.querySelector(".chat-column").getAnimations().length'), 0);
    await resize(420);
    await waitFor('getComputedStyle(list).visibility === "visible"', 'desktop collapse cleared for mobile drawer');
    await click('.mobile-menu-trigger');
    await waitFor('document.querySelector(".app-sidebar").getBoundingClientRect().x === 0', 'drawer visible');
    assert.equal(await sidebarWidth(), 280);
    await resize(1280);
    await waitFor('getComputedStyle(list).visibility === "hidden" && !document.querySelector(".mobile-sidebar-backdrop")', 'restored desktop rail');
    await click('.brand-collapsed-logo');
    assert.equal(await sidebarWidth(), 351);
    console.log('PASS: fixed icons, one workspace resize, preserved list, drag, rapid toggle, reduced motion and mobile drawer');
});
