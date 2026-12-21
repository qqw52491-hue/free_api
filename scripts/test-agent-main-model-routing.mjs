// Exercise the desktop Vue UI with a stubbed model catalog and task launch.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const storageKey = 'free-api.agent.model-routing.v1';
const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import AgentView from '/src/views/AgentView.vue';

const model = (id, label) => ({ id, name: id, display_name: label, platform_name: '测试平台' });
const existing = model('existing', '已有模型');
const addedModels = [model('new-pro', '新规划'), model('new-flash', '新执行'), model('new-vision', '新视觉')];
window.fixture = {
    models: sessionStorage.getItem('models-added') ? [existing, ...addedModels] : [existing],
    addModels() {
        this.models.push(...addedModels);
        sessionStorage.setItem('models-added', 'true');
    },
    modelReads: 0,
    launches: [],
};
const project = { id: 'project', name: '测试项目', root_path: '/fixture', created_at: '', updated_at: '' };
mockIPC((cmd, args) => {
    switch (cmd) {
        case 'get_all_models_with_platform':
            fixture.modelReads++;
            if (fixture.catalogFails) throw Error('catalog unavailable');
            return structuredClone(fixture.models);
        case 'list_agent_projects': return [project];
        case 'control_child_task': return { tasks: [] };
        case 'create_session': return { id: 'saved-session' };
        case 'run_agent_main_loop': fixture.launches.push(args.modelRouting); return;
        case 'get_agent_checkpoint': return null;
        default: return [];
    }
}, { shouldMockEvents: true });
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({ entry }, async ({ call, evaluate, waitFor }) => {
    const element = selector => `document.querySelector(${JSON.stringify(selector)})`;
    const text = selector => evaluate(`${element(selector)}?.textContent.trim()`);
    const click = selector => evaluate(`${element(selector)}.click()`);
    const stored = () => evaluate(`JSON.parse(localStorage.getItem(${JSON.stringify(storageKey)}))`);
    const selections = () => evaluate(`Array.from(document.querySelectorAll('.model-routing-popover .route-controls .model-select-trigger'), button => button.querySelector('.selected-display-name')?.textContent.trim() || '')`);
    const choose = async (slot, label) => {
        await waitFor(`!${element('.model-dropdown-popover')}`, 'previous dropdown to close');
        await click(`.model-routing-popover .${slot}-tier .model-select-trigger`);
        const option = `Array.from(document.querySelectorAll('.model-dropdown-popover .model-option-row')).find(button => button.querySelector('.option-display-name')?.textContent.trim() === ${JSON.stringify(label)})`;
        await waitFor(`!!${option}`, label);
        await evaluate(`${option}.click()`);
    };
    const chip = '.agent-panel-frame .model-chip';
    const chipName = `${chip} .model-name-text`;
    const hint = '.agent-panel-frame .model-setup-hint';
    const submit = '.agent-panel-frame .submit-control';
    const textarea = '.agent-panel-frame .composer-input-surface textarea';
    const enterGoal = () => evaluate(`(() => {
        const input = ${element(textarea)};
        input.value = '验证已选择的模型';
        input.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);

    await waitFor(`${element(chipName)}?.textContent.trim() === '已有模型'`, 'initial model defaults');
    const budgetChip = '.agent-panel-frame .budget-chip';
    const selectedCard = '.budget-dropdown-menu .budget-menu-header:nth-of-type(2) ~ .budget-menu-item.selected';
    const openCards = async () => {
        await click(budgetChip);
        await waitFor(`!!${element(selectedCard)}`, 'selected state card');
    };
    assert.equal((await stored()).state_card_level, 'minimal');
    await openCards();
    assert.equal(await text(`${selectedCard} strong`), '精简');
    for (const [label, level] of [['全量', 'full'], ['极简', 'off'], ['跟随模式', 'auto']]) {
        await evaluate(`Array.from(document.querySelectorAll('.budget-dropdown-menu button')).find(b => b.querySelector('strong')?.textContent.trim() === '${label}').click()`);
        assert.equal((await stored()).state_card_level, level);
        await evaluate('fixture.beforeCardReload = true');
        await call('Page.reload');
        await waitFor(`window.fixture && !fixture.beforeCardReload && ${element(chipName)}?.textContent.trim() === '已有模型'`, 'reload card preference');
        await openCards();
        assert.equal(await text(`${selectedCard} strong`), label);
    }
    await evaluate(`(() => {
        localStorage.setItem(${JSON.stringify(storageKey)}, JSON.stringify({
            pro_reasoning_effort: 'max', flash_reasoning_effort: 'none', state_card_level: 'minimal',
        }));
        fixture.beforeMigration = true;
    })()`);
    await call('Page.reload');
    await waitFor(`window.fixture && !fixture.beforeMigration && ${element(chipName)}?.textContent.trim() === '已有模型'`, 'legacy preferences loaded');
    const migrated = await stored();
    assert.equal(migrated.pro_reasoning_effort, 'high');
    assert.equal(migrated.flash_reasoning_effort, 'off');
    assert.equal(migrated.state_card_level, 'minimal');
    await enterGoal();
    await evaluate('fixture.addModels()');
    await click(chip);
    await choose('pro', '新规划');
    await choose('flash', '新执行');
    await choose('vision', '新视觉');
    assert.deepEqual(await selections(), ['新规划', '新执行', '新视觉']);
    assert.equal(await text(chipName), '新规划', 'the chip must see models added after the page loaded');
    assert.equal(await text('.agent-panel-frame .flash-tag'), '执行 · 新执行');
    assert.equal(await evaluate(`!!${element(hint)}`), false);
    assert.equal(await evaluate(`${element(submit)}.disabled`), false);
    const { pro, flash, vision } = await stored();
    assert.deepEqual({ pro, flash, vision }, { pro: 'new-pro', flash: 'new-flash', vision: 'new-vision' });

    const beforeRefresh = await evaluate('fixture.modelReads');
    await evaluate('fixture.catalogFails = true');
    await click('.model-routing-popover .close-popover-btn');
    await click(chip);
    await waitFor(`fixture.modelReads > ${beforeRefresh}`, 'catalog refresh');
    assert.deepEqual(await selections(), ['新规划', '新执行', '新视觉']);
    assert.equal(await text(chipName), '新规划', 'a failed refresh must preserve the last successful catalog');
    await evaluate('fixture.catalogFails = false');
    await click('.model-routing-popover .vision-tier .btn-trigger-clear');
    assert.equal((await stored()).vision, '');
    assert.equal(await evaluate(`${element(submit)}.disabled`), false, 'Vision is optional');
    await click('.model-routing-popover .flash-tier .btn-trigger-clear');
    assert.equal((await stored()).flash, '');
    assert.equal(await text(hint), '请选择执行模型。');
    assert.equal(await evaluate(`${element(submit)}.disabled`), true);

    await evaluate('fixture.beforeReload = true');
    await call('Page.reload');
    await waitFor(`window.fixture && !fixture.beforeReload && ${element(chipName)}?.textContent.trim() === '新规划'`, 'reopened conversation');
    await click(chip);
    assert.deepEqual(await selections(), ['新规划', '', '']);
    assert.equal(await text(hint), '请选择执行模型。');
    await enterGoal();
    await choose('flash', '新规划');
    await click('.model-routing-popover .close-popover-btn');
    await click(submit);
    await waitFor('fixture.launches.length > 0', 'desktop task launch');
    const launched = await evaluate('fixture.launches[0]');
    assert.deepEqual([launched.pro, launched.flash, launched.vision], ['new-pro', 'new-pro', '']);
    assert.equal(launched.state_card_level, 'minimal', 'valid preference survives reload and reaches launch');
    await evaluate(`${element('.agent-panel-frame')}.dataset.sameSession = 'mounted'`);

    await click('.project-name');
    await waitFor(`!!${element('.project-children')}`, 'expanded project');
    assert.equal(await evaluate(`!!${element('.project-workspace-view')}`), false);
    await click('.tree-arrow');
    await waitFor(`!${element('.project-children')}`, 'collapsed project');
    await evaluate(`${element('.tree-arrow')}.focus()`);
    assert.equal(await evaluate(`${element('.project-details-btn')}.offsetWidth > 0`), true);
    await click('.project-details-btn');
    await waitFor(`!!${element('.project-workspace-view .model-chip')}`, 'project workspace');
    assert.equal(await evaluate(`!!${element('.project-children')}`), false, 'details must not toggle the tree');
    const beforeProjectRefresh = await evaluate('fixture.modelReads');
    await click('.project-workspace-view .model-chip');
    await waitFor(`fixture.modelReads > ${beforeProjectRefresh}`, 'project catalog refresh');
    await evaluate(`fixture.models.push({ id: 'project-pro', name: 'project-pro', display_name: '项目规划' })`);
    await choose('pro', '项目规划');
    assert.equal(await text('.project-workspace-view .model-badge-chip'), '项目规划');
    assert.equal((await stored()).pro, 'project-pro');
    await click('.model-routing-popover .pro-tier .btn-trigger-clear');
    assert.equal(await text('.project-workspace-view .model-badge-chip'), '未配置规划模型');
    assert.equal((await stored()).pro, '');
    await choose('pro', '项目规划');
    await choose('flash', '新执行');

    await click('.nav-row[title="Agent 对话"]');
    await waitFor(`${element(chipName)}?.textContent.trim() === '项目规划'`, 'model change in the already open conversation');
    assert.equal(await evaluate(`${element('.agent-panel-frame')}.dataset.sameSession`), 'mounted');
    assert.equal(await text('.agent-panel-frame .flash-tag'), '执行 · 新执行');
    await enterGoal();
    await click(submit);
    await waitFor('fixture.launches.length === 2', 'second launch from the same conversation');
    const next = await evaluate('fixture.launches[1]');
    assert.deepEqual([next.pro, next.flash, next.vision], ['project-pro', 'new-flash', '']);
    assert.deepEqual([launched.pro, launched.flash], ['new-pro', 'new-pro'], 'first launch kept the old choice');

    await click(chip);
    await choose('pro', '新规划');
    await click('.model-routing-popover .close-popover-btn');
    await click('.project-details-btn');
    await waitFor(`${element('.project-workspace-view .model-badge-chip')}?.textContent.trim() === '新规划'`, 'session changes visible on the project page');

    console.log('PASS: project and mounted conversation share model changes, exact launch payloads, legacy effort migration, reload and clear');
});
