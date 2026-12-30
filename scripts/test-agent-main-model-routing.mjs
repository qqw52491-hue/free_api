// Exercise the desktop Vue UI with a stubbed model catalog and task launch.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const storageKey = 'free-api.agent.model-routing.v1';
const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import '/src/style.css';
import '/src/themes.css';
import AgentView from '/src/views/AgentView.vue';

const model = (id, label, effort_tiers = ['auto']) => ({ id, name: id, display_name: label, platform_name: '测试平台', effort_tiers });
const existing = model('existing', '已有模型', ['auto','off','high']);
const addedModels = [model('new-pro', '新规划', ['auto','max','none','深度']), model('new-flash', '新执行', ['auto','极速','精细工作模式特别长']), model('new-vision', '新视觉')];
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
    assert.equal(await evaluate(`!!${element('.agent-panel-frame .budget-chip')}`), false);
    const cardChip = '.agent-panel-frame .state-card-chip';
    const selectedCard = '.state-card-dropdown-menu .state-card-menu-item.selected';
    const openCards = async () => {
        await click(cardChip);
        await waitFor(`!!${element(selectedCard)}`, 'selected state card');
    };
    assert.equal((await stored()).state_card_level, 'minimal');
    assert(!Object.hasOwn(await stored(), 'context_budget_mode'));
    assert.equal(await text(cardChip), '状态卡 · 精简');
    await openCards();
    assert.equal(await text(`${selectedCard} strong`), '精简');
    assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll('.state-card-dropdown-menu button strong'), n => n.textContent.trim())`), ['自动', '极简', '精简', '全量']);
    for (const [label, level] of [['全量', 'full'], ['极简', 'off'], ['自动', 'auto']]) {
        await evaluate(`Array.from(document.querySelectorAll('.state-card-dropdown-menu button')).find(b => b.querySelector('strong')?.textContent.trim() === '${label}').click()`);
        assert.equal((await stored()).state_card_level, level);
        await evaluate('fixture.beforeCardReload = true');
        await call('Page.reload');
        await waitFor(`window.fixture && !fixture.beforeCardReload && ${element(chipName)}?.textContent.trim() === '已有模型'`, 'reload card preference');
        await openCards();
        assert.equal(await text(`${selectedCard} strong`), label);
        assert.equal(await text(cardChip), `状态卡 · ${label}`);
    }
    await evaluate(`(() => {
        localStorage.setItem(${JSON.stringify(storageKey)}, JSON.stringify({
            pro_reasoning_effort: 'max', flash_reasoning_effort: 'none', state_card_level: 'minimal',
            context_budget_mode: 'cost_saving',
        }));
        fixture.beforeMigration = true;
    })()`);
    await call('Page.reload');
    await waitFor(`window.fixture && !fixture.beforeMigration && ${element(chipName)}?.textContent.trim() === '已有模型'`, 'legacy preferences loaded');
    const migrated = await stored();
    assert.equal(migrated.pro_reasoning_effort, 'high');
    assert.equal(migrated.flash_reasoning_effort, 'off');
    assert.equal(migrated.state_card_level, 'minimal');
    assert(!Object.hasOwn(migrated, 'context_budget_mode'));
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

    const proTiers = () => evaluate(`Array.from(document.querySelectorAll('.model-routing-popover .pro-tier .effort-step-btn'), b=>b.title)`);
    const flashTier = '.model-routing-popover .flash-tier .effort-segmented-wrap select';
    const chooseFlash = value => evaluate(`(() => { const menu = ${element(flashTier)};
        menu.value = ${JSON.stringify(value)}; menu.dispatchEvent(new Event("change",{bubbles:true})); })()`);
    const pickTier = (role, tier) => click('.model-routing-popover .' + role + '-tier .effort-step-btn[title="' + tier + '"]');
    assert.deepEqual(await proTiers(), ['auto','max','none','深度']);
    assert.deepEqual(await evaluate(`Array.from(${element(flashTier)}.options, option=>option.value)`), ['auto','极速','精细工作模式特别长']);
    assert.equal(await evaluate('!!document.querySelector(".vision-tier .effort-segmented-wrap")'), false);
    assert.equal((await stored()).pro_reasoning_effort,'auto');
    assert.equal((await stored()).flash_reasoning_effort,'auto');
    await pickTier('pro', 'max');
    await chooseFlash('极速');
    assert.equal((await stored()).pro_reasoning_effort, 'max');
    assert.equal((await stored()).flash_reasoning_effort, '极速');
    assert.match(await text('[data-testid=active-reasoning-policy]'), /推理 max · 执行 极速/);
    const beforeRefresh = await evaluate('fixture.modelReads');
    await evaluate('fixture.catalogFails = true');
    await click('.model-routing-popover .close-popover-btn');
    await click(chip);
    await waitFor(`fixture.modelReads > ${beforeRefresh}`, 'catalog refresh');
    assert.deepEqual(await selections(), ['新规划', '新执行', '新视觉']);
    assert.equal(await text(chipName), '新规划', 'a failed refresh must preserve the last successful catalog');
    assert.equal((await stored()).pro_reasoning_effort,'max','temporarily unavailable catalog retains custom choices');
    await evaluate('fixture.catalogFails = false');
    await click('.model-routing-popover .vision-tier .btn-trigger-clear');
    assert.equal((await stored()).vision, '');
    assert.equal(await evaluate(`${element(submit)}.disabled`), false, 'Vision is optional');
    await click('.model-routing-popover .flash-tier .btn-trigger-clear');
    assert.equal((await stored()).flash, '');
    assert.equal(await text(hint), '请选择执行模型。');
    assert.equal(await evaluate(`${element(submit)}.disabled`), true);

    // A complete set of stored slots takes the fast path with no default model setup.
    await evaluate(`(() => {
        const key = ${JSON.stringify(storageKey)};
        const saved = JSON.parse(localStorage.getItem(key));
        localStorage.setItem(key, JSON.stringify({ ...saved, context_budget_mode: 'ultra_fast' }));
        fixture.beforeReload = true;
    })()`);
    await call('Page.reload');
    await waitFor(`window.fixture && !fixture.beforeReload && ${element(chipName)}?.textContent.trim() === '新规划'`, 'reopened conversation');
    await click(chip);
    assert.deepEqual(await selections(), ['新规划', '', '']);
    assert.equal(await text(hint), '请选择执行模型。');
    await enterGoal();
    assert.equal((await stored()).pro_reasoning_effort, 'max','reload must not translate max to high');
    await choose('flash', '新规划');
    await pickTier('flash','none');
    await click('.model-routing-popover .close-popover-btn');
    await click(submit);
    await waitFor('fixture.launches.length > 0', 'desktop task launch');
    const launched = await evaluate('fixture.launches[0]');
    assert.deepEqual([launched.pro, launched.flash, launched.vision], ['new-pro', 'new-pro', '']);
    assert.equal(launched.pro_reasoning_effort, 'max');
    assert.equal(launched.flash_reasoning_effort, 'none');
    assert.equal(launched.state_card_level, 'minimal', 'valid preference survives reload and reaches launch');
    assert(!Object.hasOwn(launched, 'context_budget_mode'));
    assert(!Object.hasOwn(await stored(), 'context_budget_mode'));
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
    assert.equal(await evaluate(`!!${element('.project-workspace-view .budget-mode-picker')}`), false);
    const beforeProjectRefresh = await evaluate('fixture.modelReads');
    await click('.project-workspace-view .model-chip');
    await waitFor(`fixture.modelReads > ${beforeProjectRefresh}`, 'project catalog refresh');
    assert.deepEqual(await proTiers(), ['auto','max','none','深度']);
    await pickTier('pro','深度');
    assert.equal((await stored()).pro_reasoning_effort, '深度');
    await evaluate(`fixture.models.push({ id: 'project-pro', name: 'project-pro', display_name: '项目规划', effort_tiers: ['auto','审阅'] })`);
    await choose('pro', '项目规划');
    assert.equal(await text('.project-workspace-view .model-badge-chip'), '项目规划');
    assert.equal((await stored()).pro, 'project-pro');
    assert.deepEqual(await proTiers(), ['auto','审阅']);
    assert.equal((await stored()).pro_reasoning_effort,'auto');
    await click('.model-routing-popover .pro-tier .btn-trigger-clear');
    assert.equal(await text('.project-workspace-view .model-badge-chip'), '未配置规划模型');
    assert.equal((await stored()).pro, '');
    await choose('pro', '项目规划');
    await choose('flash', '新执行');
    await pickTier('pro','审阅');
    await chooseFlash('极速');

    await click('.nav-row[title="Agent 对话"]');
    await waitFor(`${element(chipName)}?.textContent.trim() === '项目规划'`, 'model change in the already open conversation');
    assert.equal(await evaluate(`${element('.agent-panel-frame')}.dataset.sameSession`), 'mounted');
    assert.equal(await text('.agent-panel-frame .flash-tag'), '执行 · 新执行');
    await enterGoal();
    await click(submit);
    await waitFor('fixture.launches.length === 2', 'second launch from the same conversation');
    const next = await evaluate('fixture.launches[1]');
    assert.equal(next.pro_reasoning_effort,'审阅');
    assert.equal(next.flash_reasoning_effort,'极速');
    assert.deepEqual([next.pro, next.flash, next.vision], ['project-pro', 'new-flash', '']);
    assert.deepEqual([launched.pro, launched.flash], ['new-pro', 'new-pro'], 'first launch kept the old choice');

    await evaluate("fixture.models.find(m=>m.id==='project-pro').effort_tiers = ['auto']");
    await click(chip);
    await waitFor(`JSON.parse(localStorage.getItem(${JSON.stringify(storageKey)})).pro_reasoning_effort === "auto"`, 'removed tier reconciled');
    assert.deepEqual(await proTiers(), []);
    await choose('pro', '新规划');
    await click('.model-routing-popover .close-popover-btn');
    await click('.project-details-btn');
    await waitFor(`${element('.project-workspace-view .model-badge-chip')}?.textContent.trim() === '新规划'`, 'session changes visible on the project page');

    // A long model name must leave room for the card menu in both split panes.
    await call('Emulation.setDeviceMetricsOverride', { width: 1120, height: 800, deviceScaleFactor: 1, mobile: false });
    await evaluate("fixture.models.find(m => m.id === 'new-pro').display_name = 'long-model-'.repeat(8)");
    await click('.nav-row[title="Agent 对话"]');
    await click(chip);
    await waitFor(`${element(chipName)}?.textContent.includes('long-model')`, 'long model name');
    await click('.model-routing-popover .close-popover-btn');
    await waitFor("!!document.querySelector('.split-toggle-btn:enabled')", 'split available');
    await click('.split-toggle-btn');
    await waitFor(`document.querySelectorAll('.is-split .agent-panel-frame .state-card-chip').length === 2`, 'two composers');
    assert.equal(await evaluate(`Array.from(document.querySelectorAll('.is-split .composer-bottom-row')).every(row => {
        const model = row.querySelector('.model-chip').getBoundingClientRect();
        const button = row.querySelector('.state-card-chip');
        const card = button.getBoundingClientRect();
        return row.scrollWidth <= row.clientWidth && model.right <= card.left
            && button.contains(document.elementFromPoint(card.x + card.width / 2, card.y + card.height / 2));
    })`), true);

    console.log('PASS: shared model routing, state cards in split panes, launch payloads, legacy preferences, reload and clear');
});
