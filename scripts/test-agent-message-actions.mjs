import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry=`import {createApp,h,reactive} from 'vue';import Chat from '/src/components/agent/AgentChatStream.vue';
Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>{if(window.denyClipboard) throw Error('denied');window.copied=text}},configurable:true});
window.forks=[];window.copied=null;
const props=reactive({currentGoal:'',legacyMessages:[{id:'u1',role:'user',content:'长用户问题\\n'.repeat(100),created_at:'2026-11-05T05:38:32Z'},{id:'a1',role:'assistant',content:'正常正文\\n\\n---\\\\n\\n\\n## 后续章节\\n正文',created_at:'2026-11-05T05:39:00Z'}],historyTurns:[],steps:[],selectedStepId:null,selectedSubpart:null,selectedNarrative:null,thought:'',isThinking:false,humanInterventions:[],stateDescription:'',isRunning:false,completionMessage:'',finalSummary:'',finalArtifacts:[],hasError:false,onFork:p=>window.forks.push(p)});window.fixtureProps=props;createApp({render:()=>h(Chat,props)}).mount('#app');`;
await withAgentBrowser({
 entry,
 style: 'html,body,#app{margin:0;height:100%;display:flex;flex-direction:column;width:100%}',
}, async ({ call, evaluate, waitFor, screenshot }) => {
 await call('Emulation.setFocusEmulationEnabled',{enabled:true});
 await call('Emulation.setDeviceMetricsOverride',{width:1000,height:700,deviceScaleFactor:1,mobile:false});
 await waitFor('!!document.querySelector(".saved-message .msg-copy-btn")', 'chat to mount');

 const mouse=async(type,x,y)=>call('Input.dispatchMouseEvent',{type,x,y,...(type==='mouseMoved'?{}:{button:'left',clickCount:1})});
 const click=async selector=>{
  await evaluate(`document.querySelector(${JSON.stringify(selector)}).scrollIntoView({block:'center'})`);
  assert(await evaluate(`(()=>{let b=document.querySelector(${JSON.stringify(selector)}),m=b.closest('.from-user,.user-message'),bubble=m?.querySelector('.user-message-bubble');return !bubble||!b.closest('.msg-side-actions')||b.getBoundingClientRect().top>=bubble.getBoundingClientRect().bottom})()`),'actions stay below the painted bubble');
  const r=await evaluate(`(()=>{let b=document.querySelector(${JSON.stringify(selector)}),r=b.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()`);
  await mouse('mouseMoved',r.x,Math.max(1,r.y-25));
  await mouse('mouseMoved',r.x,r.y);
  // The old disappearing toolbar fails here after the hover grace period.
  await new Promise(r=>setTimeout(r,700));
  assert(await evaluate(`document.elementFromPoint(${r.x},${r.y})?.closest('button,[role="button"]')===document.querySelector(${JSON.stringify(selector)})`),'button hit target: '+selector);
  await mouse('mousePressed',r.x,r.y);await mouse('mouseReleased',r.x,r.y);
 };
 const user='.saved-message.from-user';
 const copy=user+' .msg-copy-btn', fork=user+' .msg-fork-btn';
 await click(copy);await waitFor('window.copied!==null');
 assert.equal(await evaluate('window.copied'),'长用户问题\n'.repeat(100).trim());
 await click(fork);assert.equal(await evaluate('window.forks.length'),1);
 assert.equal(await evaluate('document.querySelectorAll(".markdown-content hr").length'),1);
 await click('.saved-message.from-agent .msg-copy-btn');
 assert((await evaluate('window.copied')).includes(String.raw`---\n`),'copy retains literal source escapes');
 await click(user+' .user-text-expandbar');
 await click(copy);assert((await evaluate('window.copied')).startsWith('长用户问题'));
 await evaluate('window.fixtureProps.isRunning=true');
 await waitFor(`document.querySelector(${JSON.stringify(fork)}).disabled`);
 assert.equal(await evaluate(`document.querySelector(${JSON.stringify(copy)}).disabled`),false);
 await evaluate('window.fixtureProps.isRunning=false');
 await call('Emulation.setDeviceMetricsOverride',{width:420,height:760,deviceScaleFactor:1,mobile:false});
 await evaluate("window.fixtureProps.legacyMessages[0].content='短消息'");
 await waitFor("document.querySelector('.user-text-content').textContent==='短消息'");
 await click(copy);assert.equal(await evaluate('window.copied'),'短消息');
 await click(fork);assert.equal(await evaluate('window.forks.length'),2);
 // Moving slowly through the visual gap must keep the footer interactive.
 await evaluate('document.activeElement?.blur()');
 const gap=await evaluate(`(()=>{let m=document.querySelector(${JSON.stringify(user)}),b=m.querySelector('.user-message-bubble').getBoundingClientRect(),a=m.querySelector('.msg-side-actions').getBoundingClientRect();return {x:a.right-12,y:(b.bottom+a.top)/2}})()`);
 await mouse('mouseMoved',gap.x,gap.y);
 await new Promise(r=>setTimeout(r,900));
 assert.equal(await evaluate(`getComputedStyle(document.querySelector(${JSON.stringify(user+' .msg-side-actions')})).opacity`),'1');
 await mouse('mouseMoved',0,0);
 await evaluate(`window.copied=null;document.querySelector(${JSON.stringify(copy)}).focus()`);
 assert.equal(await evaluate(`getComputedStyle(document.querySelector(${JSON.stringify(user+' .msg-side-actions')})).opacity`),'1');
 await call('Input.dispatchKeyEvent',{type:'keyDown',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,text:'\r'});
 await call('Input.dispatchKeyEvent',{type:'keyUp',key:'Enter',code:'Enter',windowsVirtualKeyCode:13});
 await waitFor('window.copied!==null');assert.equal(await evaluate('window.copied'),'短消息');
 await evaluate("window.denyClipboard=true;document.execCommand=()=>false");
 await click(copy);await waitFor(`document.querySelector(${JSON.stringify(copy)}).textContent.includes('复制失败')`);
 await evaluate("document.execCommand=()=>{window.fallbackText=document.activeElement.value;return true}");
 await click(copy);await waitFor(`document.querySelector(${JSON.stringify(copy)}).textContent.includes('已复制')`);
 assert.equal(await evaluate('window.fallbackText'),'短消息');
 assert.equal(await evaluate('document.querySelectorAll("textarea").length'),0);
 await screenshot('agent-message-actions.png');
 // Current tasks use a second template, separate from legacy messages.
 await evaluate("window.denyClipboard=false;window.fixtureProps.currentGoal='当前任务正文'");
 await waitFor("!!document.querySelector('.user-message .msg-copy-btn')");
 await click('.user-message .msg-copy-btn');
 assert.equal(await evaluate('window.copied'),'当前任务正文');
 await click('.user-message .msg-fork-btn');
 assert.equal(await evaluate('window.forks.length'),3);

 // Pending delivery shows status only. Exercise text selection on the committed response.
 const response = '.final-response[data-tl="live-completion"] .summary-rich .markdown-segment p';
 await call('Emulation.setDeviceMetricsOverride',{width:1000,height:1000,deviceScaleFactor:1,mobile:false});
 await evaluate('window.fixtureProps.isRunning=true;window.copied=null');
 await waitFor('!!document.querySelector(".process-tree.is-running")');
 await evaluate('window.fixtureProps.completionPending=true');
 await waitFor(`document.querySelector('.completion-pending-banner[role="status"]')?.textContent.includes('正在验收')`);
 assert.equal(await evaluate(`!!document.querySelector('.final-response')`),false,'pending delivery must not show an answer');
 await evaluate(`Object.assign(window.fixtureProps, {
  isRunning:false,completionPending:false,completionMessage:'任务已完成',finalSummary:'alpha bravo charlie delta echo'
 })`);
 await waitFor(`document.querySelector(${JSON.stringify(response)})?.textContent==='alpha bravo charlie delta echo'`);
 assert.equal(await evaluate(`!!document.querySelector('.completion-pending-banner')`),false);
 const rangePoint = async offset => evaluate(`(()=>{
  const p=document.querySelector(${JSON.stringify(response)});
  const range=document.createRange();range.setStart(p.firstChild,${offset});range.setEnd(p.firstChild,${offset}+1);
  const {left,right,top,bottom}=range.getBoundingClientRect();return {x:(left+right)/2,y:(top+bottom)/2};
 })()`);
 await evaluate(`document.querySelector(${JSON.stringify(response)}).scrollIntoView({block:'nearest',behavior:'instant'})`);
 const start = await rangePoint(0);
 assert(await evaluate(`document.elementFromPoint(${start.x},${start.y})?.matches(${JSON.stringify(response)})`),'drag starts over the delivered text');
 await mouse('mouseMoved',start.x,start.y);
 await mouse('mousePressed',start.x,start.y);
 const dragEnd = await rangePoint(11);
 await call('Input.dispatchMouseEvent',{type:'mouseMoved',x:dragEnd.x,y:dragEnd.y,button:'left',buttons:1});
 await evaluate(`(()=>{const t=document.querySelector(${JSON.stringify(response)}).firstChild;getSelection().setBaseAndExtent(t,0,t,11)})()`);
 const selected = await evaluate('getSelection().toString()');
 assert.equal(selected,'alpha bravo');
 await evaluate(`window.fixtureProps.finalSummary+=' foxtrot golf hotel'`);
 await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
 assert.equal(await evaluate(`document.querySelector(${JSON.stringify(response)}).textContent`),'alpha bravo charlie delta echo','response updates preserve text nodes during a drag');
 await mouse('mouseReleased',dragEnd.x,dragEnd.y);
 assert.equal(await evaluate('getSelection().toString()'),selected,'releasing the pointer leaves the selected text intact');
 assert.equal(await evaluate('window.copied'),null,'drag selection does not write to the clipboard');
 await mouse('mousePressed',start.x,start.y);await mouse('mouseReleased',start.x,start.y);
 await waitFor(`getSelection().isCollapsed && document.querySelector(${JSON.stringify(response)})?.textContent.endsWith('foxtrot golf hotel')`);
 const word = await rangePoint(2);
 for (const count of [1,2]) {
  for (const type of ['mousePressed','mouseReleased']) await call('Input.dispatchMouseEvent',{type,x:word.x,y:word.y,button:'left',clickCount:count});
 }
 assert.equal(await evaluate('getSelection().toString()'),'alpha','double-click keeps native word selection');
 assert.equal(await evaluate('window.copied'),null);
 await call('Input.dispatchKeyEvent',{type:'keyDown',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
 await call('Input.dispatchKeyEvent',{type:'keyUp',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
 assert(await evaluate('getSelection().isCollapsed'),'Escape dismisses a chat selection');

 await evaluate(`Object.assign(window.fixtureProps, {completionMessage:'',finalSummary:''});
 window.fixtureProps.legacyMessages[1].content='Selectable <span class="code-copy-btn" data-code="unwanted">text</span>\\n\\n| Container | Status |\\n| --- | --- |\\n| service-a | Running |\\n\\n\x60\x60\x60text\\nactual code\\n\x60\x60\x60';`);
 await waitFor('!!document.querySelector(".code-block-header > button.code-copy-btn")');
 await evaluate('document.querySelector("span.code-copy-btn").click()');
 assert.equal(await evaluate('window.copied'),null,'a CSS class on ordinary text cannot initiate copy');
 await evaluate(`(() => {
  const message = document.querySelector('.saved-message.from-agent');
  const table = message.querySelector('table');
  const first = table.querySelector('th').firstChild;
  const last = table.querySelector('td:last-child').firstChild;
  const selectCells = () => getSelection().setBaseAndExtent(first, 0, last, last.length);
  selectCells();
  // Reapply the range during the release, after the pointerdown handler has cleared it.
  document.addEventListener('mousedown', event => event.preventDefault(), {once:true});
  document.addEventListener('mouseup', event => { event.preventDefault(); selectCells(); }, {once:true});
 })()`);
 await click('button.code-copy-btn');
 assert(await evaluate('getSelection().isCollapsed'),'clicking a control dismisses the old cross-cell selection');
 await waitFor('window.copied==="actual code"');
 await evaluate('window.denyClipboard=true;document.execCommand=()=>false');
 await click('button.code-copy-btn');
 await waitFor('document.querySelector("button.code-copy-btn").textContent==="复制失败"');
 await evaluate(`window.reviewAnswers=[];Object.assign(window.fixtureProps, {
  isWaitingForHuman:true,humanWaitKey:'live:run-a:wait-a',isSendingHuman:false,
  humanForm:{kind:'manual_final_review_finding',requestId:'request-a',title:'复核终审问题 FR-1',description:'原审查意见：空值处理失败\\nAgent 提交的修复证据：output-1',options:[]},
  onSubmitHuman:(...args)=>window.reviewAnswers.push(args),
 });`);
 await waitFor(`!!document.querySelector('.manual-review-evidence')`);
 assert.equal(await evaluate(`document.querySelector('.manual-review-evidence').textContent`), '原审查意见：空值处理失败\nAgent 提交的修复证据：output-1');
 assert.equal(await evaluate(`document.querySelectorAll('.human-intervention-card button').length`),2);
 await click('.human-intervention-card .approve-btn');
 assert.deepEqual(await evaluate('window.reviewAnswers'), [['【终审复核】确认已修复。\n<!--final-review-fixed:request-a-->','live:run-a:wait-a']]);
 await click('.human-intervention-card .revise-btn');
 assert.deepEqual(await evaluate('window.reviewAnswers[1]'), ['【终审复核】保留未解决。\n<!--final-review-open:request-a-->','live:run-a:wait-a']);
 await evaluate(`Object.assign(window.fixtureProps, {
  humanWaitKey:'live:run-a:wait-b',
  humanForm:{kind:'final_review_takeover',requestId:'takeover-b',title:'接管本任务终审',description:'AI 终审未取得结论',options:[]},
 });`);
 await waitFor(`document.querySelector('.human-intervention-card .approve-btn')?.textContent.includes('确认接管终审')`);
 await click('.human-intervention-card .approve-btn');
 assert.deepEqual(await evaluate('window.reviewAnswers[2]'), ['【终审接管】确认转人工验收。\n<!--final-review-takeover:takeover-b-->','live:run-a:wait-b']);

 await evaluate(`Object.assign(window.fixtureProps, {
  currentGoal:'', isWaitingForHuman:false, humanForm:null,
  legacyMessages:Array.from({length:36}, (_, index)=>[
   {id:'nav-q-'+index, role:'user', content:'Question '+index, created_at:'2026-11-05T05:38:32Z'},
   {id:'nav-a-'+index, role:'assistant', content:('History paragraph '+index+'\\n\\n').repeat(12), created_at:'2026-11-05T05:39:00Z'},
  ]).flat(),
 });
 window.selectAcrossHistory = () => {
  const paragraphs = document.querySelectorAll('.saved-message.from-agent .markdown-segment p');
  const first = paragraphs[0].firstChild;
  const last = paragraphs[paragraphs.length-1].firstChild;
  getSelection().setBaseAndExtent(first, 0, last, last.length);
 };`);
 const firstTick = '.question-nav-tick[data-preview-id="legacy-nav-q-0"]';
 const lastTick = '.question-nav-tick[data-preview-id="legacy-nav-q-35"]';
 await waitFor(`!!document.querySelector(${JSON.stringify(firstTick)}) && document.querySelectorAll('.saved-message.from-agent .markdown-segment p').length > 50`);
 assert.equal(await evaluate(`document.querySelector('[data-tl="legacy-nav-q-0"]')`), null, 'the first question starts outside the mounted history');
 await evaluate(`(() => { const stream = document.querySelector('.process-tree'); stream.scrollTop = stream.scrollHeight; window.selectAcrossHistory(); })()`);
 assert(await evaluate(`getSelection().toString().includes('History paragraph 35') && document.querySelector('.process-tree').scrollTop > 1000`));
 await click(firstTick);
 assert(await evaluate('getSelection().isCollapsed'), 'one question-marker click removes a range spanning several messages');
 await waitFor(`(() => {
  const first = document.querySelector('[data-tl="legacy-nav-q-0"]')?.getBoundingClientRect();
  const stream = document.querySelector('.process-tree').getBoundingClientRect();
  return first && first.top >= stream.top && first.bottom < stream.bottom;
 })()`);

 const lastPoint = await evaluate(`(() => {const r = document.querySelector(${JSON.stringify(lastTick)}).getBoundingClientRect(); return { x:r.x+r.width/2, y:r.y+r.height/2 };})()`);
 await mouse('mouseMoved',lastPoint.x,lastPoint.y);
 await waitFor(`document.querySelector(${JSON.stringify(lastTick)}).hasAttribute('aria-describedby')`);
 await evaluate('window.selectAcrossHistory()');
 await call('Input.dispatchKeyEvent',{type:'keyDown',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
 await call('Input.dispatchKeyEvent',{type:'keyUp',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
 assert(await evaluate('getSelection().isCollapsed'), 'Escape clears cross-message selection even with a question preview open');
 await waitFor(`!document.querySelector(${JSON.stringify(lastTick)}).hasAttribute('aria-describedby')`);
 console.log('PASS question rail: one click reveals far history, cross-message selection clears, and Escape also closes the open preview');
 console.log('PASS manual final-review card: original finding and evidence, approve/reject bound to the displayed request');
 console.log('PASS real AgentChatStream: copy/fork, keyboard and fallback, delivery status and selection preservation, single-click deselection, native double-click, explicit code copy');
});
