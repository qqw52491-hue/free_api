// Real Vue component in a headless browser; no model, database or desktop host required.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `import {createApp} from 'vue';
import '/src/themes.css';
import Page from '/src/views/ChildWorkflowView.vue';
window.testState={saved:JSON.parse(localStorage.getItem('test-defaults')||'{"plan_mode":null,"completion":null,"stages":{}}'),fail:false,calls:[]};
window.__TAURI_INTERNALS__={invoke:async(name,args)=>{window.testState.calls.push({name,args});if(window.testState.fail)throw Error('test save failed');if(name==='get_child_workflow_defaults')return structuredClone(window.testState.saved);window.testState.saved=structuredClone(args.config);localStorage.setItem('test-defaults',JSON.stringify(args.config));}};
createApp(Page).mount('#app');`;

await withAgentBrowser({
 entry,
 style: 'html,body,#app{margin:0;height:100%;font-family:system-ui,sans-serif}',
}, async ({ call, evaluate: evalJS, waitFor, screenshot }) => {
 await waitFor('!!document.querySelector(".delivery-options")');
 assert.equal(await evalJS('!!document.querySelector(".save-button")'),true,await evalJS('document.body.innerText'));
 await call('Emulation.setDeviceMetricsOverride',{width:1200,height:1000,deviceScaleFactor:1,mobile:false});
 await screenshot('child-workflow-preview.png');
 const act=async expression=>{await evalJS(expression);await new Promise(r=>setTimeout(r,50))};
 assert.equal(await evalJS('document.querySelector(".save-button").disabled'),true);
 await act('document.querySelectorAll(".delivery-options button")[1].click()');
 assert.equal(await evalJS('document.querySelector(".outcome-preview strong").textContent'),'交回结果，父任务集成验收');
 await act(`(()=>{const e=document.querySelector('.plan-field select');e.value='plan_approval';e.dispatchEvent(new Event('change',{bubbles:true}));})()`);
 await act('document.querySelector(".save-button").click()');
 assert.equal(await evalJS('testState.saved.plan_mode'),'plan_approval');
 assert.equal(await evalJS('testState.saved.completion'),'handoff');
 assert.equal(await evalJS('document.querySelector(".save-button").disabled'),true);
 await evalJS('testState.beforeReload=true');
 await call('Page.reload');
 await waitFor('window.testState && !testState.beforeReload && !!document.querySelector(".delivery-options")');
 assert.equal(await evalJS('document.querySelector(".plan-field select").value'),'plan_approval');
 await act('document.querySelector(".advanced").open=true');
 await call('Emulation.setDeviceMetricsOverride',{width:1200,height:1100,deviceScaleFactor:1,mobile:false});
 await screenshot('child-workflow-desktop.png', { captureBeyondViewport: true });
 await act('testState.fail=true;document.querySelector(".reset-button").click()');
 await act('document.querySelector(".save-button").click()');
 assert.match(await evalJS('document.querySelector("[role=alert]").textContent'),/保存失败/);
 assert.equal(await evalJS('testState.saved.plan_mode'),'plan_approval');
 await act('testState.fail=false;document.querySelector(".save-button").click()');
 assert.equal(await evalJS('testState.saved.plan_mode'),null);
 assert.deepEqual(await evalJS('testState.saved.stages'),{});
 await call('Emulation.setDeviceMetricsOverride',{width:390,height:844,deviceScaleFactor:1,mobile:true});
 await new Promise(r=>setTimeout(r,100));
 assert.equal(await evalJS('document.documentElement.scrollWidth <= 390'),true);
 await screenshot('child-workflow-mobile.png', { captureBeyondViewport: true });
 console.log('PASS child workflow page: load, selection, save, reload, error preservation, reset, desktop and mobile layout');
});
