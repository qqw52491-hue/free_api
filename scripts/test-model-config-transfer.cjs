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
const dialogSource = fs.readFileSync('src/components/ModelConfigDialog.vue', 'utf8');
for (const forbidden of ['SpecSelectDropdown', '规格词典', 'Moonshot', 'GPT-5', 'Anthropic', '火山方舟']) {
  assert(!managerSource.includes(forbidden) && !dialogSource.includes(forbidden), `Model management must not contain ${forbidden}`);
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
  const { MODEL_REQUEST_TEMPLATES, tierLabel, inspectProfile, formatRequestJson } = capContext.exports;
  const profiles = new Map(MODEL_REQUEST_TEMPLATES.map(({id, label, profile}) => {
    assert(!/openai|anthropic|claude|gemini|deepseek|kimi|moonshot|gpt-|火山|字节/i.test(label));
    const inspected = inspectProfile(JSON.stringify(profile));
    assert.equal(inspected.error, '');
    return [id, JSON.parse(inspected.formatted)];
  }));
  assert.equal(profiles.size, MODEL_REQUEST_TEMPLATES.length);
  assert.deepEqual(profiles.get('auto'), {});
  assert.equal(profiles.get('json').base.response_format.type, 'json_object');
  assert.equal(profiles.get('json-no-effort').response_format.type, 'json_object');
  assert(profiles.get('json-no-effort').remove_fields.includes('reasoning_effort'));
  assert.equal(profiles.get('switch').tiers.off.thinking, false);
  assert.equal(typeof profiles.get('budget').tiers.high.thinking.budget_tokens, 'number');
  for (const tier of ['auto','off','low','medium','high']) {
    assert(profiles.get('effort').tiers[tier].reasoning_effort);
  }
  assert.deepEqual(Object.keys(profiles.get('custom').tiers), ['快速', '深度']);
  assert.equal(tierLabel('auto'), '默认');
  assert.equal(tierLabel('high', ['auto','high','高']), 'high');
  assert.equal(tierLabel('高', ['auto','high','高']), '高');
  for (const name of ['max', 'none', '快速', 'constructor', '__proto__']) assert.equal(tierLabel(name), name);
  for (const invalid of ['[1]', '"x"', 'null', '0', 'true', '{bad', '{"base": {},}']) {
    assert(inspectProfile(invalid).error, invalid);
    assert.equal(inspectProfile(invalid).formatted, invalid);
  }
  assert.equal(inspectProfile('  ').formatted, '{}');
  const escaped = { 'a"b': ['我说 "hi"', '\n,]}', null, { empty: [], zero: 0, quoted: '\\n' }] };
  assert.deepEqual(JSON.parse(formatRequestJson(escaped)), escaped);
  assert(formatRequestJson(profiles.get('effort')).split('\n').length <= 12);
  const existing = {
    cache: {block_size: 128}, custom: 'keep', base: {temperature: 0.2},
    thinking: {field:'switch', enabled_value:'true', disabled_value:'false',
      effort:{field:'level', extra:{key:'keep'}, map:{low:'001', high:'high', default:'012', max:'max'}}},
    tiers: {default: {reasoning_effort:'low'}, high: {reasoning_effort:'max'}},
    tier_options: {high: {remove_fields:['temperature']}}, remove_fields: ['top_p'],
  };
  assert.deepEqual(JSON.parse(inspectProfile(JSON.stringify(existing)).formatted), existing);
  const bigSeed = '{"base":{"seed":9123456789123456789}}';
  assert.equal(inspectProfile(bigSeed).formatted,bigSeed);
  assert(!/thinking-protocol-mode|model-panel-advanced|serializeCapabilityForm/.test(dialogSource));
  console.log('PASS JSON profiles: editable presets, strict objects, existing maps, custom fields and large integers');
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
  assert(!Object.hasOwn(existing, 'provider_capabilities'), 'Remote sync must not clear local tier JSON');
  assert(!Object.hasOwn(existing, 'request_timeout_secs'));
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
  const dialogScript = dialogSource.split('<script setup lang="ts">')[1].split('</script>')[0];
  const dialogAst = ts.createSourceFile('dialog.ts', dialogScript, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  const watcher = dialogAst.statements.find(n => ts.isExpressionStatement(n)
    && n.getText(dialogAst).startsWith('watch(') && n.getText(dialogAst).includes('preview_model_request'));
  assert(watcher);
  const { ref, watch, nextTick, computed } = require('vue');
  const editingModel = ref({id: 'draft-a'}), previewData = ref(), previewError = ref('');
  const mForm = ref({provider_capabilities: '{"tiers":{"max":{"x":1}}}', max_tokens: 4096, context_window: 65536});
  const previewEffort = ref('max'), tab = ref('preview'), problem = ref('');
  const draftStatement = dialogAst.statements.find(n => ts.isVariableStatement(n) && n.getText(dialogAst).startsWith('const draft ='));
  const draft = vm.runInNewContext(ts.transpileModule(draftStatement.getText(dialogAst) + '\ndraft;', {
    compilerOptions: {target: ts.ScriptTarget.ES2022}
  }).outputText, {computed, mForm, raw:ref(mForm.value.provider_capabilities), ...context.exports});
  const requests = [];
  let scheduled;
  const stop = vm.runInNewContext(ts.transpileModule(watcher.getText(dialogAst), {compilerOptions: {target: ts.ScriptTarget.ES2022}}).outputText, {
    watch, props: { get model() { return editingModel.value; } }, draft, previewData, previewError, tab, problem, previewEffort,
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
  tab.value='json';
  await nextTick();
  assert.equal(scheduled, undefined);
  stop();
  console.log('PASS actual preview watcher: draft IPC, custom tier and late response isolation');
}

testModelNaming().then(() => testModelCapabilities()).then(testPreviewTransport).then(testRemoteDefaults).then(testPlatformRouting).catch(error => {console.error(error); process.exitCode = 1;});
