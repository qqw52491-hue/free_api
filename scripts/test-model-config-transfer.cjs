const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const ts = require('typescript');
const source = fs.readFileSync('src/utils/modelConfigTransfer.ts', 'utf8');
const compiled = ts.transpileModule(source, {compilerOptions: {module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022}}).outputText;
const context = {exports: {}};
vm.runInNewContext(compiled, context);
const {selectConfig, selectedConfig, toggleConfigPlatform, MODEL_CONFIG_EXAMPLE} = context.exports;
const config = {version: 1, platforms: [
  {name: 'A', base_url: 'https://a.test/v1', api_key: 'private-a', key_round_robin: true, shared_rate_limit: true, models: [{name: 'one', enabled: true}, {name: 'two', enabled: false}]},
  {name: 'B', base_url: 'https://b.test/v1', api_key: 'private-b', models: [{name: 'three'}]},
  {name: 'Empty', base_url: 'http://localhost:11434/v1', models: []},
]};
const before = JSON.stringify(config);
const rows = selectConfig(config);
assert.equal(rows.length, 3);
assert(rows.every(r => r.selected && r.models.every(m => m.selected)), 'imports and exports default to all selected, including disabled models');
assert(!JSON.stringify(selectedConfig(rows, false)).includes('private-'), 'public exports omit keys');
assert(!JSON.stringify(selectedConfig(rows, false)).includes('api_key'));
assert.equal(selectedConfig(rows, false).platforms[0].key_round_robin, true);
assert.equal(selectedConfig(rows, false).platforms[0].shared_rate_limit, true);
rows[0].models[1].selected = false;
toggleConfigPlatform(rows[1], false);
let selected = selectedConfig(rows, true);
assert.equal(selected.platforms.length, 2);
assert.equal(selected.platforms[0].api_key, 'private-a');
assert.equal(selected.platforms[0].models.length, 1);
assert.equal(selected.platforms[0].models[0].name, 'one');
assert.equal(selected.platforms[1].models.length, 0, 'platform-only export is supported');
assert(!JSON.stringify(selected).includes('selected'));
toggleConfigPlatform(rows[1], true);
assert(rows[1].models.every(m => m.selected));
rows.forEach(r => toggleConfigPlatform(r, false));
assert.equal(selectedConfig(rows, true).platforms.length, 0);
assert.equal(JSON.stringify(config), before, 'selection never mutates source configuration');
assert.equal(JSON.parse(MODEL_CONFIG_EXAMPLE).version, 1);
console.log('PASS model config transfer: default/selective/platform-only selection, key omission, reselect, no source mutation, portable JSON');

const {filterConfigPlatforms, toggleConfigMatch} = context.exports;
const searchRows = selectConfig(config);
let matches = filterConfigPlatforms(searchRows, '  b.TEST  ');
assert.equal(matches.length, 1);
assert.equal(matches[0].row, searchRows[1], 'filter results retain original selection identity');
assert.equal(matches[0].models.length, 1);
assert.equal(matches[0].sourceIndex, 1, 'stable source identity is independent of the filtered list index');
matches = filterConfigPlatforms(searchRows, 'two');
assert.equal(matches.length, 1);
assert.equal(matches[0].models[0], searchRows[0].models[1]);
toggleConfigMatch(matches[0], false);
assert.equal(searchRows[0].models[0].selected, true, 'hidden selections are untouched by cancel-matches');
assert.equal(searchRows[0].models[1].selected, false);
assert.equal(searchRows[0].selected, true);
toggleConfigPlatform(searchRows[0], false);
toggleConfigMatch(matches[0], true);
assert.equal(searchRows[0].selected, true);
assert.equal(searchRows[0].models[0].selected, false, 'select-matches must not select a hidden model');
assert.equal(searchRows[0].models[1].selected, true);
assert.equal(selectedConfig(searchRows, true).platforms[0].models[0].name, 'two');
assert.equal(filterConfigPlatforms(searchRows, 'private-a').length, 0, 'credentials are never part of search');
assert.equal(filterConfigPlatforms(searchRows, 'missing').length, 0);
assert.equal(filterConfigPlatforms(searchRows, 'empty')[0].models.length, 0, 'platform-only entries remain searchable');
assert.equal(filterConfigPlatforms(searchRows, '  ').length, 3);
assert.equal(filterConfigPlatforms(searchRows, '')[0].models[1].selected, true, 'clearing search preserves selections');
const aliasRows = selectConfig({version: 1, platforms: [{name: '供应商甲', base_url: 'https://alias.test', models: [{name: 'actual-api-id', display_name: '中文别名'}]}]});
assert.equal(filterConfigPlatforms(aliasRows, '中文别名')[0].models[0].model.name, 'actual-api-id');
console.log('PASS config search: platform/endpoint/model/alias matching, case and whitespace, reference preservation, scoped batch choices, no credential matching, platform-only and empty results');

// Execute the real model-add handlers and verify no spec-dictionary or hardcoded vendor UI remains.
const managerSource = fs.readFileSync('src/views/ApiManager.vue', 'utf8');
for (const forbidden of ['SpecSelectDropdown', '规格词典', 'Moonshot', 'GPT-5', 'Anthropic', '火山方舟']) {
  assert(!managerSource.includes(forbidden), `ApiManager.vue must not contain ${forbidden}`);
}
const managerScript = managerSource.split('<script setup lang="ts">')[1].split('</script>')[0];
const ast = ts.createSourceFile('manager.ts', managerScript, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
const handlerNames = ['editPlatform', 'closePlatformModal', 'savePlatform', 'addModel', 'executeImportRemoteModels'];
const handlers = ast.statements.filter(n => ts.isFunctionDeclaration(n) && handlerNames.includes(n.name?.text));
assert.equal(handlers.length, handlerNames.length);
const modelName = {value: ''}, ipc = [];
const remoteFetchResult = {value: null};
const handlerCode = ts.transpileModule(handlers.map(n => n.getText(ast)).join('\n') + `\n({${handlerNames.join(', ')}});`, {compilerOptions: {target: ts.ScriptTarget.ES2022}}).outputText;
const pForm = {value: {}};
const actual = vm.runInNewContext(handlerCode, {
  ...context.exports,
  pForm, editingPlatform: {value: null}, showAddPlatform: {value: false},
  showKey: {value: false}, formError: {value: ''}, loadPlatforms: async () => {},
  selectedPlatformId: {value: 'platform-a'}, newModelName: modelName,
  invoke: async (name, args) => {
    ipc.push({name, args});
    return {added_count: 1, updated_count: 1};
  },
  remoteFetchResult, remoteFetchPlatformId: {value: ''}, isImportingRemoteModels: {value: false},
  remoteModelFetchError: {value: ''}, importSuccessMsg: {value: ''},
  selectPlatform: async () => {}, refreshModelCounts: async () => {}, emit: () => {},
});
async function testModelNaming() {
  await actual.addModel();
  assert.equal(ipc.length, 0, 'empty model name must not be submitted');
  modelName.value = '  my-real-model  ';
  await actual.addModel();
  assert.equal(ipc.length, 1);
  assert.equal(ipc[0].name, 'add_model_with_spec');
  assert.equal(ipc[0].args.name, 'my-real-model');
  assert.equal(ipc[0].args.displayName, 'my-real-model');
  assert.equal(ipc[0].args.contextWindow, 256000);
  assert.equal(ipc[0].args.maxTokens, 16384);
  assert.equal(modelName.value, '');
  console.log('PASS model naming: explicit model name trimmed, default limits applied, and no spec dictionary or hardcoded vendor presets');
}

function testModelCapabilities() {
  const capSource = fs.readFileSync('src/utils/modelCapabilities.ts', 'utf8');
  const capCompiled = ts.transpileModule(capSource, {compilerOptions: {module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022}}).outputText;
  const capContext = {exports: {}};
  vm.runInNewContext(capCompiled, capContext);
  const {
    EFFORT_TIER_FIELDS,
    PURE_JSON_TIERS_TEMPLATE,
    THINKING_PROTOCOL_OPTIONS,
    applyThinkingPreset,
    defaultTogglesForMode,
    parseCapabilityForm,
    addTierTemplate,
    serializeCapabilityForm,
    summarizeCapabilityForm,
  } = capContext.exports;

  assert.equal(EFFORT_TIER_FIELDS.length, 6);
  assert.equal(THINKING_PROTOCOL_OPTIONS.length, 6);
  for (const opt of THINKING_PROTOCOL_OPTIONS) {
    assert(!/openai|anthropic|claude|gemini|deepseek|kimi|moonshot|gpt-|火山|字节/i.test(opt.label + opt.hint), `option should be vendor/model agnostic: ${opt.label}`);
  }

  for (const mode of ['standard', 'reasoning_effort', 'reasoning_effort_max', 'budget_tokens', 'thinking_bool', 'force_only']) {
    for (const forceJsonOutput of [false, true]) {
      const toggles = defaultTogglesForMode(mode);
      const serialized = serializeCapabilityForm('{}', {
        thinkingMode: mode,
        removeSampling: toggles.removeSampling,
        forceEnabled: toggles.forceEnabled,
        forceJsonOutput,
      });
      const reparsed = parseCapabilityForm(serialized);
      assert.equal(reparsed.valid, true);
      assert.equal(reparsed.thinkingMode, mode);
      assert.equal(reparsed.removeSampling, mode === 'standard' ? false : toggles.removeSampling);
      assert.equal(reparsed.forceEnabled, mode === 'standard' ? false : toggles.forceEnabled);
      assert.equal(reparsed.forceJsonOutput, forceJsonOutput);
    }
  }

  const withExtra = serializeCapabilityForm('{"mid_conversation_system":true}', {
    thinkingMode: 'reasoning_effort',
    removeSampling: true,
    forceEnabled: false,
    forceJsonOutput: true,
  });
  const parsedWithExtra = parseCapabilityForm(withExtra);
  assert.equal(parsedWithExtra.valid, true);
  assert.equal(parsedWithExtra.thinkingMode, 'reasoning_effort');
  assert.equal(parsedWithExtra.forceJsonOutput, true);
  assert.equal(parsedWithExtra.hasExtraFields, true);
  assert.equal(JSON.parse(withExtra).mid_conversation_system, true);

  const customRaw = JSON.stringify({thinking: {field: 'custom_think', enabled_value: 'yes', disabled_value: 'no'}});
  const customParsed = parseCapabilityForm(customRaw);
  assert.equal(customParsed.valid, true);
  assert.equal(customParsed.thinkingMode, 'custom');
  const customUpdated = serializeCapabilityForm(customRaw, {
    thinkingMode: 'custom',
    removeSampling: true,
    forceEnabled: false,
    forceJsonOutput: true,
  });
  const customJson = JSON.parse(customUpdated);
  assert.equal(customJson.thinking.field, 'custom_think');
  assert.equal(customJson.thinking.remove_sampling_when_enabled, true);
  assert.deepEqual(customJson.response_format, {type: 'json_object'});

  const invalidParsed = parseCapabilityForm('{broken');
  assert.equal(invalidParsed.valid, false);
  assert.equal(summarizeCapabilityForm(invalidParsed), 'JSON 格式错误');

  for (const mode of ['standard', 'reasoning_effort', 'reasoning_effort_max', 'budget_tokens', 'thinking_bool', 'force_only', 'custom']) {
    const presetRaw = applyThinkingPreset('{"mid_conversation_system":true}', mode);
    const presetObj = JSON.parse(presetRaw);
    assert.equal(presetObj.mid_conversation_system, true);
    const reparsed = parseCapabilityForm(presetRaw);
    assert.equal(reparsed.valid, true);
    assert.equal(reparsed.thinkingMode, mode);
    assert.equal(reparsed.hasExtraFields, true);
  }

  const customizedRaw = serializeCapabilityForm('{}', {
    thinkingMode: 'custom',
    removeSampling: true,
    forceEnabled: false,
    forceJsonOutput: false,
    switchField: 'enable_thinking',
    enabledValue: 'true',
    disabledValue: 'false',
    effortField: 'thinking_level',
    effortMap: {
      auto: '',
      off: '',
      low: '1024',
      medium: 'medium',
      high: 'xhigh',
      default: 'medium',
    },
  });
  const customizedJson = JSON.parse(customizedRaw);
  assert.equal(customizedJson.thinking.field, 'enable_thinking');
  assert.strictEqual(customizedJson.thinking.enabled_value, true);
  assert.strictEqual(customizedJson.thinking.disabled_value, false);
  assert.equal(customizedJson.thinking.effort.field, 'thinking_level');
  assert.strictEqual(customizedJson.thinking.effort.map.low, 1024);
  assert.equal(customizedJson.thinking.effort.map.high, 'xhigh');
  assert.equal(customizedJson.thinking.effort.default, 'medium');
  assert(!('auto' in customizedJson.thinking.effort.map));
  assert(!('off' in customizedJson.thinking.effort.map));

  const customizedParsed = parseCapabilityForm(customizedRaw);
  assert.equal(customizedParsed.switchField, 'enable_thinking');
  assert.equal(customizedParsed.enabledValue, 'true');
  assert.equal(customizedParsed.disabledValue, 'false');
  assert.equal(customizedParsed.effortField, 'thinking_level');
  assert.equal(customizedParsed.effortMap.low, '1024');
  assert.equal(customizedParsed.effortMap.high, 'xhigh');
  assert.equal(customizedParsed.effortMap.default, 'medium');

  const objectSwitchRaw = serializeCapabilityForm('{}', {
    thinkingMode: 'custom',
    removeSampling: false,
    forceEnabled: false,
    forceJsonOutput: false,
    switchField: 'thinking',
    enabledValue: '{"type":"enabled"}',
    disabledValue: '{"type":"disabled"}',
    effortField: '',
    effortMap: {auto: '', off: '', low: '', medium: '', high: '', default: ''},
  });
  assert.deepEqual(JSON.parse(objectSwitchRaw).thinking.enabled_value, {type: 'enabled'});
  assert.deepEqual(JSON.parse(objectSwitchRaw).thinking.disabled_value, {type: 'disabled'});

  const maxSeed = applyThinkingPreset('{"mid_conversation_system":true}', 'reasoning_effort_max');
  const maxParsed = parseCapabilityForm(maxSeed);
  maxParsed.effortMap.high = 'ultra';
  const maxUpdatedRaw = serializeCapabilityForm(maxSeed, maxParsed);
  const maxUpdatedJson = JSON.parse(maxUpdatedRaw);
  assert.equal(maxUpdatedJson.mid_conversation_system, true);
  assert.equal(maxUpdatedJson.thinking.effort.map.max, 'max');
  assert.equal(maxUpdatedJson.thinking.effort.map.high, 'ultra');

  const pureJsonParsed = parseCapabilityForm(PURE_JSON_TIERS_TEMPLATE);
  assert.equal(pureJsonParsed.valid, true);
  assert.equal(pureJsonParsed.thinkingMode, 'custom');
  assert.equal(summarizeCapabilityForm(pureJsonParsed), '纯 JSON 自定义');

  const existing = {
    cache: {block_size: 128}, custom: 'keep', base: {temperature: 0.2},
    tiers: {default: {reasoning_effort:'low'}, high: {reasoning_effort:'max'}},
    tier_options: {high: {remove_fields:['temperature']}}, remove_fields: ['top_p'],
  };
  assert.deepEqual(JSON.parse(addTierTemplate(JSON.stringify(existing))), existing);
  assert.throws(() => addTierTemplate('{'));
  assert.equal(parseCapabilityForm('{"tier_options":{"high":{"remove_fields":["top_p"]}}}').thinkingMode, 'custom');
  assert.equal(JSON.parse(addTierTemplate('{"tiers":{"high":{"x":1}}}')).tiers.high.x, 1);
  console.log('PASS model capabilities: protocol presets, custom tiers, template preservation and backend preview wiring');
}

async function testRemoteDefaults() {
  const unmatched = {selected: true, matched_spec_id: null, context_window: 256000, max_tokens: 16384};
  remoteFetchResult.value = {models: [
    {...unmatched, name: 'existing-model', exists: true},
    {...unmatched, name: 'new-model', exists: false},
  ]};
  await actual.executeImportRemoteModels();
  const request = ipc.at(-1);
  assert.equal(request.name, 'import_remote_models');
  const [existing, added] = JSON.parse(JSON.stringify(request.args.models));
  assert(!Object.hasOwn(existing, 'context_window'));
  assert(!Object.hasOwn(existing, 'max_tokens'));
  assert.equal(added.context_window, 256000);
  assert.equal(added.max_tokens, 16384);
  console.log('PASS remote import: fallback limits apply to new models and preserve existing limits');
}

async function testPlatformRouting() {
  actual.editPlatform({...config.platforms[0], id: 'p'});
  assert.equal(pForm.value.key_round_robin, true);
  assert.equal(pForm.value.shared_rate_limit, true);
  pForm.value.key_round_robin = false;
  await actual.savePlatform();
  assert.equal(ipc.at(-1).name, 'update_platform');
  assert.equal(ipc.at(-1).args.keyRoundRobin, false);
  assert.equal(ipc.at(-1).args.sharedRateLimit, true);
  assert.equal(pForm.value.shared_rate_limit, false);
  Object.assign(pForm.value, {name: 'new', base_url: 'https://example.test', api_key: 'fake'});
  await actual.savePlatform();
  assert.equal(ipc.at(-1).name, 'add_platform');
  assert.equal(ipc.at(-1).args.keyRoundRobin, false);
  assert.equal(ipc.at(-1).args.sharedRateLimit, false);
  console.log('PASS platform key routing: edit, reset, new platform defaults and IPC');
}

async function testPreviewTransport() {
  const watcher = ast.statements.find(n => ts.isExpressionStatement(n)
    && n.getText(ast).startsWith('watch(') && n.getText(ast).includes('preview_model_request'));
  assert(watcher);
  const { ref, watch, nextTick } = require('vue');
  const editingModel = ref({id: 'draft-a'}), previewData = ref(), previewError = ref('');
  const mForm = ref({provider_capabilities: '{"tiers":{"max":{"x":1}}}', max_tokens: 4096, context_window: 65536});
  const previewEffort = ref('max'), showRequestPreview = ref(true);
  const requests = [];
  let scheduled;
  const stop = vm.runInNewContext(ts.transpileModule(watcher.getText(ast), {compilerOptions: {target: ts.ScriptTarget.ES2022}}).outputText, {
    watch, editingModel, mForm, previewData, previewError, showRequestPreview, previewEffort,
    window: {setTimeout(fn) { scheduled = fn; }, clearTimeout() { scheduled = undefined; }},
    invoke: (name, args) => new Promise(resolve => requests.push({name, args, resolve})),
  });
  editingModel.value = {id:'draft-b'};
  await nextTick();
  const old = scheduled();
  assert.equal(requests[0].name, 'preview_model_request');
  assert.equal(requests[0].args.id, 'draft-b');
  assert.equal(requests[0].args.maxTokens, 4096);
  assert.equal(requests[0].args.contextWindow, 65536);
  assert.equal(requests[0].args.providerCapabilities, mForm.value.provider_capabilities);
  mForm.value.max_tokens = 2048;
  await nextTick();
  const current = scheduled();
  requests[1].resolve({tiers:['high','max'], requests:{max:{limit:2048}}});
  await current;
  requests[0].resolve({tiers:['high'], requests:{high:{limit:4096}}});
  await old;
  assert.equal(previewData.value.requests.max.limit,2048);
  assert.equal(previewEffort.value,'max');
  showRequestPreview.value=false;
  await nextTick();
  assert.equal(scheduled, undefined);
  stop();
  console.log('PASS actual preview watcher: draft IPC, custom tier and late response isolation');
}

testModelNaming().then(() => testModelCapabilities()).then(testPreviewTransport).then(testRemoteDefaults).then(testPlatformRouting).catch(error => {console.error(error); process.exitCode = 1;});
