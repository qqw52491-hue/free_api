// Real Vue component in a headless browser; no model, database or desktop host required.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `import {createApp,h,reactive} from 'vue';
import Role from '/src/components/agent/RoleExecutionSettings.vue';
const state=reactive({raw:JSON.stringify({profile:'task',execution:{allowed_tools:['read_file'],workflow:{plan_mode:'auto',completion:'delivery'},stages:{plan:true}}}),allowed:['task'],answer:true,confirmations:[]});
window.testState=state;window.confirm=msg=>{state.confirmations.push(msg);return state.answer};
createApp({render:()=>h(Role,{modelValue:state.raw,allowedKinds:state.allowed,'onUpdate:modelValue':v=>state.raw=v,'onProfile-change':v=>{if(state.allowed.length&&!state.allowed.includes(v))state.allowed.push(v)}})}).mount('#app');`;

await withAgentBrowser({ entry }, async ({ call, evaluate: evalJS, waitFor, screenshot }) => {
 await waitFor('!!document.querySelector(".execution-settings select")');
 const choose=async(selector,value)=>{await evalJS(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)throw Error('missing select');e.value=${JSON.stringify(value)};e.dispatchEvent(new Event('change',{bubbles:true}))})()`);await new Promise(r=>setTimeout(r,30))};
 const tools='section[aria-label="工具权限"] select'; const stages='section[aria-label="工作流程"] fieldset select'; const roles='section[aria-label="执行方式"] select';
 assert.equal(await evalJS(`document.querySelector(${JSON.stringify(tools)}).options[0].textContent`),'由 AI 按需选择（默认）');
 await evalJS('testState.answer=false'); await choose(tools,'inherit');
 assert.equal(await evalJS(`document.querySelector(${JSON.stringify(tools)}).value`),'allowlist'); assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.allowed_tools'),['read_file']);
 await evalJS('testState.answer=true');await choose(stages,'off');
 assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.allowed_tools'),['read_file']); assert.equal(await evalJS('JSON.parse(testState.raw).execution.stages.plan'),false);
 await evalJS('testState.answer=false');await choose(roles,'worker'); assert.equal(await evalJS('JSON.parse(testState.raw).profile'),'task'); assert.deepEqual(await evalJS('JSON.parse(JSON.stringify(testState.allowed))'),['task']);
 await evalJS('testState.answer=true');await choose(roles,'worker'); assert.equal(await evalJS('JSON.parse(testState.raw).profile'),'worker'); assert.deepEqual(await evalJS('JSON.parse(JSON.stringify(testState.allowed))'),['task','worker']); assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.allowed_tools'),['read_file']);
 await choose(tools,'inherit'); assert.equal(await evalJS('Object.hasOwn(JSON.parse(testState.raw).execution,"allowed_tools")'),false); assert.equal(await evalJS('JSON.parse(testState.raw).execution.stages.plan'),false);
 await choose(tools,'allowlist');
 await evalJS(`(()=>{const e=document.querySelector('section[aria-label="工具权限"] textarea');e.value='read_file';e.dispatchEvent(new Event('input',{bubbles:true}))})()`);await new Promise(r=>setTimeout(r,30));
 const flow='section[aria-label="工作流程"] > label select';
 await choose(flow,'inherit');
 assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.allowed_tools'),['read_file']);
 assert.equal(await evalJS('JSON.parse(testState.raw).profile'),'worker');
 assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.workflow'),{});
 assert.equal(await evalJS('document.querySelectorAll(".enable input").length'),0);
 await choose(flow,'custom');assert.equal(await evalJS('JSON.parse(testState.raw).execution.stages.plan'),false);
 await evalJS(`testState.raw=JSON.stringify({execution:{allowed_tools:[]}})`);await new Promise(r=>setTimeout(r,50));
 assert.equal(await evalJS(`document.querySelector(${JSON.stringify(roles)}).value`),'');
 assert.equal(await evalJS(`document.querySelector(${JSON.stringify(flow)}).value`),'inherit');
 await evalJS(`testState.raw='{broken';testState.answer=false`);await new Promise(r=>setTimeout(r,50));await evalJS('document.querySelector(".error button").click()');assert.equal(await evalJS('testState.raw'),'{broken');
 await evalJS(`testState.answer=true;document.querySelector('.error button').click()`);await new Promise(r=>setTimeout(r,50));assert.deepEqual(await evalJS('JSON.parse(testState.raw).execution.workflow'),{});
 assert.equal(await evalJS(`document.querySelector(${JSON.stringify(tools)}).value`),'inherit');
 await evalJS(`testState.raw=JSON.stringify({profile:'reviewer'})`);
 assert.match(await evalJS(`document.querySelector('section[aria-label="工具权限"]').textContent`), /外部 MCP.*审查工具/);
 await call('Emulation.setDeviceMetricsOverride',{width:1100,height:1050,deviceScaleFactor:1,mobile:false});
 await screenshot('role-independent-settings.png');
 console.log('PASS real role settings: independent workflow and permissions, cancelled/confirmed expansion, corrupted-config protection');
});
