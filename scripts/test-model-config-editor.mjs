// Exercise the actual model editor through ApiManager, with no provider requests.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import ApiManager from '/src/views/ApiManager.vue';
import '/src/style.css';
import '/src/themes.css';
Object.assign(document.documentElement.dataset, {theme:'dark',appearance:'v3'});
const first = {
  id:'one', platform_id:'local', name:'thinking-model', display_name:'规划模型',
  max_tokens:16384, context_window:256000, request_timeout_secs:0, enabled:true, status:'unknown',
  provider_capabilities:JSON.stringify({cache:{keep:true},thinking:{effort:{field:'level',map:{high:'high',max:'001'}}}}),
};
const models=[first,{...first,id:'two',name:'model-with-long-id-'.repeat(9),
  display_name:'第二个模型',provider_capabilities:'{}'}];
const f = window.f = {models, previews:[], tests:[], saves:[], changes:0};
Object.defineProperty(navigator, 'clipboard', {value:{async writeText(text){f.copied=text;}}});
mockIPC(async (cmd,args) => {
  if (cmd==='get_platforms') return [{id:'local',name:'本地服务',api_key:'fixture',base_url:'http://localhost'}];
  if (cmd==='get_models') return models;
  if (cmd==='preview_model_request') {
    f.previews.push(args);
    const profile = JSON.parse(args.providerCapabilities);
    const tiers=[...new Set(['auto', ...[profile.tiers,profile.tier_options,profile.thinking?.effort?.map]
      .flatMap(m => Object.keys(m ?? {})).filter(t=>t!=='default')])];
    const exact_json = profile.base?.seed ? {auto:args.providerCapabilities} : undefined;
    return {tiers, exact_json, request_timeout_secs:args.requestTimeoutSecs, call_budget_secs:args.requestTimeoutSecs||240, warnings:[],diagnostics:Object.fromEntries(tiers.map(t=>[t,{matched_tier:profile.tiers?.[t]?t:null,profile_applied:!!profile.base||!!profile.tiers?.[t]}])),
      requests:Object.fromEntries(tiers.map(t=>[t,{testTier:t,limit:args.maxTokens}]))};
  }
  if (cmd==='test_model') {
    f.tests.push(args);
    if (f.holdTest) await new Promise(r=>f.releaseTest=r);
    if (f.throwTest) throw new Error('模拟网络异常');
    const fail = args.effort==='high' || args.modelId==='two';
    return {status:fail?'offline':'online',message:fail?'上游 HTTP 422 · 参数有误':'连接正常',latency_ms:135,
      reply:fail?'':'{"ok":true}',warnings:[],
      diagnostics:{http_status:200,upstream_status:fail?422:null,payload:{model:args.modelId}}};
  }
  if (cmd==='update_model') {
    f.saves.push(args);
    if (f.fail) throw new Error('模拟保存失败');
    if (f.hold) await new Promise(r=>f.release=r);
    return true;
  }
  throw Error('Unexpected IPC ' + cmd);
});
createApp(ApiManager, {onModelsUpdated(){f.changes++}}).mount('#app');
`;

await withAgentBrowser({ entry }, async ({ call, evaluate, waitFor, screenshot }) => {
  const el = s => 'document.querySelector(' + JSON.stringify(s) + ')';
  const click = async s => {
    await waitFor('!!' + el(s), s);
    await evaluate(el(s) + '.click()');
  };
  const fill = (s, value, event = 'input') =>
    evaluate('(()=>{const e=' + el(s) + ';e.value=' + JSON.stringify(value)
      + ';e.dispatchEvent(new Event("' + event + '",{bubbles:true}))})()');
  const value = s => evaluate(el(s) + '.value');
  const resize = (width, height) => call('Emulation.setDeviceMetricsOverride', {width,height,deviceScaleFactor:1,mobile:false});
  const settle = () => evaluate('Promise.all([...document.getAnimations()].filter(a=>a.effect?.getComputedTiming().endTime<800).map(a=>a.finished.catch(()=>null))).then(()=>true)');
  const tab = id => click('#model-tab-' + id);
  const open = async (which=1) => {
    const trigger = '.model-card:nth-child(' + which + ') [title="配置"]';
    await waitFor('!!' + el(trigger));
    await evaluate(el(trigger) + '.focus()');
    await click(trigger);
    await waitFor('!!document.querySelector(".model-config-modal[open]")');
    await settle();
  };
  const measure = () => evaluate(`(()=>{
    const d=document.querySelector('dialog.model-config-modal');
    const body=[...d.querySelectorAll('[role=tabpanel]')].find(e=>e.offsetHeight);
    const rect=e=>e.getBoundingClientRect();
    const save=rect(d.querySelector('footer .btn-primary'));
    return {fits:body.scrollWidth<=body.clientWidth && d.scrollWidth<=d.clientWidth,
      scroll:body.scrollHeight-body.clientHeight, footer:save.bottom<=innerHeight && save.top>=rect(body).bottom,
      onscreen:rect(d).left>=0 && rect(d).right<=innerWidth};
  })()`);
  const close = '.model-config-modal footer .btn-ghost';
  const save = '.model-config-modal footer .btn-primary';
  const preset = id => fill('#model-template',id,'change');
  const probe = '.test-tier';
  const result = () => evaluate(el('.test-info') + '.innerText');
  const json = '#model-raw-json';

  await resize(1180, 790);
  await open();
  assert.deepEqual(await measure(), {fits:true,scroll:0,footer:true,onscreen:true});
  assert.equal(await evaluate('document.querySelectorAll(".model-config-modal [role=tab]").length'),3);
  assert.equal(await evaluate('!!document.querySelector("#thinking-protocol-mode")'),false);
  assert.equal(await evaluate('document.activeElement.id'),'model-config-title');
  assert.equal(await value('#context_window'),'256000');
  assert.equal(await value('#max_tokens'),'16384');
  assert.equal(await evaluate('f.previews.length'),0,'Do not construct a preview for the basic tab');
  assert.equal(await value('#request_timeout_secs'),'');
  await fill('#request_timeout_secs', '-1');
  assert(await evaluate(el(save)+'.disabled'));
  await fill('#request_timeout_secs', '2.5');
  assert(await evaluate(el(save)+'.disabled'));
  await fill('#request_timeout_secs', '600');
  assert(!await evaluate(el(save)+'.disabled'));
  await screenshot('model-editor-basic.png');

  await click('.quick-pills button:last-child');
  assert.equal(await value('#context_window'),'1048576');
  await click('footer .feedback button');
  assert.equal(await value('#context_window'),'256000');
  assert.equal(await value('#request_timeout_secs'),'','Undo restores the inherited timeout');
  await fill('#request_timeout_secs', '600');
  await fill('#model-display-name','测试别名');
  await fill('#max_tokens', '24576');
  await click('#model-tab-basic');
  await evaluate('document.querySelector("#model-tab-basic").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowRight",bubbles:true}))');
  assert.equal(await evaluate('document.activeElement.id'),'model-tab-json');
  const config = JSON.parse(await value(json));
  assert.equal(config.thinking.effort.map.max, '001');
  assert.equal(config.cache.keep,true);
  await preset('json-no-effort');
  assert(JSON.parse(await value(json)).remove_fields.includes('reasoning_effort'));
  await screenshot('model-editor-json.png');
  await preset('budget');
  assert.equal(JSON.parse(await value(json)).tiers.high.thinking.budget_tokens,8192);
  await click('.undo-template');
  await click('.undo-template');
  assert.deepEqual(JSON.parse(await value(json)),config);
  await fill(json,'{bad');
  assert(await evaluate(el(save)+'.disabled'));
  await preset('auto');
  assert.equal(await value(json),'{}');
  await click('.undo-template');
  assert.equal(await value(json),'{bad','Invalid drafts can be recovered');
  await tab('basic');
  assert.equal(await value('#model-display-name'),'测试别名');
  await tab('preview');
  assert.equal(await evaluate('f.previews.length'),0);
  assert.equal(await evaluate('!!document.querySelector(".test-tier")'),false);
  await tab('json');
  config.thinking.effort.extra='preserved';
  config.thinking.effort.map.high='xhigh';
  await fill(json, JSON.stringify(config));
  await click('.editor-tools button:last-child');
  assert.deepEqual(JSON.parse(await value(json)),config);
  assert.match(await value(json),/\n  "thinking"/);
  await tab('preview');
  await waitFor('!!document.querySelector(".preview-tiers [title=max]")');
  assert.equal(await evaluate('document.querySelector(".preview-tiers [aria-pressed=true]").title'),'auto');
  await click('.preview-tiers [title=max]');
  assert.equal(await evaluate('f.previews.length'),1,'Changing tier should reuse the preview');
  const preview=await evaluate('f.previews[0]');
  assert.equal(preview.id,'one');
  assert.equal(preview.maxTokens,24576);
  assert.equal(preview.requestTimeoutSecs,600);
  assert.match(await evaluate(el('.preview-meta')+'.innerText'),/600 秒/);
  assert.deepEqual(JSON.parse(preview.providerCapabilities),config);
  assert.equal(await evaluate('JSON.parse(document.querySelector(".request-preview-pre").innerText).testTier'),'max');
  assert.equal(await evaluate('f.tests.length + f.saves.length'),0);
  await evaluate('f.holdTest=true');
  await click(probe);
  await waitFor('!!f.releaseTest');
  await click(probe);
  const {id,...draft} = preview;
  assert.deepEqual(await evaluate('f.tests'),[{modelId:id,effort:'max',draft}]);
  await click('.preview-tiers [title=high]');
  await evaluate('f.holdTest=false;f.releaseTest()');
  await waitFor('!document.querySelector(".test-tier").disabled');
  assert.doesNotMatch(await result(),/连接正常/);
  await click(probe);
  await waitFor('document.querySelector(".test-info").innerText.includes("422")');
  await click('.preview-tiers [title=max]');
  assert.match(await result(),/连接正常/);
  assert.match(await result(),/135 ms/);
  assert.equal(await evaluate('f.tests.length'),2);
  assert.equal(await evaluate('f.models[0].status'),'unknown');
  assert.equal(await evaluate('f.saves.length'),0);
  await evaluate('f.holdTest=true;f.releaseTest=null');
  await click(probe);
  await waitFor('!!f.releaseTest');
  await tab('basic');
  await fill('#max_tokens','20000');
  await evaluate('f.holdTest=false;f.releaseTest()');
  await tab('preview');
  await waitFor('!!document.querySelector(".test-tier")');
  assert.doesNotMatch(await result(),/连接正常|135 ms/,'A late result cannot be attached to different settings');
  await evaluate('f.throwTest=true');
  await click(probe);
  await waitFor('document.querySelector(".test-info").innerText.includes("模拟网络异常")');
  await evaluate('f.throwTest=false');
  await tab('basic');
  await fill('#max_tokens','24576');
  await evaluate('f.fail=true');
  await click(save);
  await waitFor('document.querySelector(".model-config-modal").innerText.includes("模拟保存失败")');
  assert.equal(await evaluate('f.changes'),0);
  await evaluate('f.fail=false; f.hold=true');
  await click(save);
  await waitFor('!!f.release');
  await click(save);
  assert(await evaluate(el(close)+'.disabled'));
  assert.equal(await evaluate('f.saves.length'),2,'A pending save cannot run twice');
  await evaluate('f.release()');
  await waitFor('!document.querySelector(".model-config-modal")');
  assert.equal(await evaluate('f.changes'),1);
  assert.deepEqual(await evaluate('f.saves[1]'),{...preview,displayName:'测试别名'});
  await open();
  assert.equal(await value('#model-display-name'),'测试别名');
  assert.equal(await value('#max_tokens'),'24576');
  assert.equal(await value('#request_timeout_secs'),'600');
  await click('.timeout-heading button');
  assert.equal(await value('#request_timeout_secs'),'');
  await click('.profile-link');
  assert.deepEqual(JSON.parse(await value(json)), config);
  await click(close);
  assert.equal(await evaluate('document.activeElement.title'),'配置','Closing returns keyboard focus to the model row');

  await open(2);
  assert.equal(await value('#request_timeout_secs'),'','Timeout belongs to one model');
  await evaluate('document.documentElement.dataset.theme="light"');
  assert.equal(await value(json),'{}');
  await tab('json');
  await tab('preview');
  await waitFor('!!document.querySelector(".test-tier")');
  const tierNames = () => evaluate('Array.from(document.querySelectorAll(".preview-tiers button"), b => b.title)');
  assert.deepEqual(await tierNames(), ['auto']);
  assert.match(await evaluate(el('.preview-meta') + '.innerText'), /基础参数/);
  await tab('json');
  const scope = value => fill('#model-edit-scope',value,'change');
  await scope('base');
  await fill(json,'{"top_p":0.85}');
  await click('.scope-tools button');
  await fill('#model-tier-name', 'default');
  assert(await evaluate(el('.scope-tools button') + '.disabled'));
  await fill('#model-tier-name', ' 深度 ');
  await click('.scope-tools button');
  assert.equal(await value('#model-edit-scope'),'tier:深度');
  await fill(json,'{"reasoning_effort":"max", "flag":false}');
  await click('.scope-tools button');
  await fill('#model-tier-name','深度');
  assert(await evaluate(el('.scope-tools button')+'.disabled'));
  await fill('#model-tier-name','快速');
  await click('.scope-tools button');
  await fill(json,'{"temperature":0');
  assert(await evaluate(el(save)+'.disabled'));
  assert(await evaluate(el('#model-edit-scope')+'.disabled'));
  await tab('preview');
  assert.equal(await evaluate('!!document.querySelector(".test-tier")'),false);
  await tab('json');
  assert.equal(await value(json),'{"temperature":0');
  await fill(json,'{"temperature":0}');
  await screenshot('model-editor-tier.png');
  await tab('preview');
  await waitFor('!!document.querySelector(".test-tier")');
  assert.deepEqual(await tierNames(),['auto','深度','快速']);
  assert.equal(await evaluate(el('.preview-tiers [aria-pressed=true]')+'.title'),'快速');
  const custom = {base:{top_p:0.85},tiers:{深度:{reasoning_effort:'max',flag:false},快速:{temperature:0}}};
  assert.deepEqual(JSON.parse(await evaluate('f.previews.at(-1).providerCapabilities')), custom);
  await tab('json');
  await click('.scope-tools button:last-child');
  assert.deepEqual(Object.keys(JSON.parse(await value(json)).tiers), ['深度']);
  await click('.undo-template');
  assert.deepEqual(JSON.parse(await value(json)),custom);
  await preset('custom');
  await scope('tier:深度');
  await click('.scope-tools button:last-child');
  assert(!JSON.parse(await value(json)).tier_options,'Remove the matching controls with their tier');
  await click('.undo-template');
  assert(JSON.parse(await value(json)).tier_options.深度);
  await click('footer .feedback button');
  const bigSeed = '{"base":{"seed":9123456789123456789}}';
  await fill(json,bigSeed);
  assert(await evaluate(el('#model-edit-scope')+'.disabled'));
  await tab('preview');
  await waitFor('!!document.querySelector(".preview-meta button")');
  await click('.preview-meta button');
  assert.equal(await evaluate('f.copied'),bigSeed,'The preview copies the original digits without floating-point rounding');
  await tab('json');
  await fill(json,'[');
  assert(await evaluate(el(save)+'.disabled'));
  await click('footer .feedback button');
  assert.equal(await value(json),'{}','Undo is available while JSON is invalid');
  await preset('effort');
  assert.equal(JSON.parse(await value(json)).tiers.high.reasoning_effort,'high');
  await tab('basic');
  await fill('#context_window', '-5');
  assert(await evaluate(el(save)+'.disabled'));
  await fill('#context_window','512000');
  assert(!await evaluate(el(save)+'.disabled'));
  for (const [width,height] of [[390,812],[320,535],[740,410]]) {
    await resize(width,height);
    for (const page of ['basic','json','preview']) {
      await tab(page);
      if (page === 'preview') await waitFor('!!document.querySelector(".test-tier")');
      if (width===390 && page!=='basic') await screenshot('model-editor-mobile-' + page + '.png');
      const layout=await measure();
      assert(layout.fits && layout.onscreen && layout.footer,JSON.stringify({width,height,page,layout}));
      if (width===390 && page==='basic') {
        assert.equal(layout.scroll,0);
        await settle();
        await screenshot('model-editor-mobile.png');
      }
    }
  }
  await call('Input.dispatchKeyEvent',{type:'keyDown',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
  await call('Input.dispatchKeyEvent',{type:'keyUp',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
  await waitFor('!document.querySelector(".model-config-modal")');
  assert.equal(await evaluate('f.saves.length'),2);
  await open(2);
  assert.equal(await value(json),'{}','Cancelling leaves the original model untouched');
  await click(close);
  await resize(1180, 790);
  // Change the stored model while its list probe is still pending, then
  // finish that obsolete probe while the replacement probe is running.
  const listTest = '.model-card:first-child .btn-success';
  await evaluate('f.holdTest=true;f.hold=false;f.releaseTest=null');
  await click(listTest);
  await waitFor('!!f.releaseTest');
  await evaluate('f.old=f.releaseTest;f.releaseTest=null');
  await open();
  await fill('#max_tokens','12000');
  await click(save);
  await waitFor('!document.querySelector(".model-config-modal")');
  assert(await evaluate('!!document.querySelector(".model-card:first-child .badge-unknown")'));
  await click(listTest);
  await waitFor('!!f.releaseTest');
  await evaluate('f.old()');
  assert(await evaluate('!!document.querySelector(".model-card:first-child .badge-testing")'));
  await evaluate('f.holdTest=false;f.releaseTest()');
  await waitFor('!!document.querySelector(".model-card:first-child .badge-online")');
  await evaluate('f.tests=[]');
  await click('[data-testid=test-current-platform]');
  await waitFor('!!document.querySelector(".batch-test-summary")');
  assert.match(await evaluate(el('.batch-test-summary')+'.innerText'), /已检测 2 个：1 可用，1 不可用/);
  assert.deepEqual(await evaluate('f.tests'), [{modelId:'one'},{modelId:'two'}]);
  await click('.model-card:nth-child(2) .btn-diag-badge');
  await waitFor('document.querySelector(".diag-overview-box")?.innerText.includes("上游 HTTP 422")');
  assert.match(await evaluate(el('.diag-overview-box')+'.innerText'),/HTTP 200/);
  console.log('PASS JSON presets, undo, draft testing, tier isolation, lazy preview, retry, compact layouts and saved batch diagnostics');
});
