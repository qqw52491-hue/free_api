// Real AgentView and Dot components. Only Tauri persistence and replies are fixtures.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import AgentView from '/src/views/AgentView.vue';
import '/src/style.css';
import '/src/themes.css';
document.documentElement.dataset.theme='dark';
document.documentElement.dataset.appearance='v3';
const now = new Date().toISOString();
const work = {work_id:'w',run_id:'r1',session_id:'work-a',project_id:'one',title:'Work · 检查移动端消息',status:'running'};
const link = () => [{work_id:work.work_id,run_id:work.run_id}];
const event = (kind='message',session_id='dot-home') => emit('channel-session-event',{session_id, kind});
const f = window.f = {
    messages:[],works:[],sent:[],reads:0,busy:false,hold:false,work,event,
    message(role,content,id,links=[]) { f.messages.push({role,content,id,links,created_at:now}); },
    async reply(content,withWork=false) {
        if (withWork) f.works=[work];
        f.message('assistant',content,'reply-'+f.messages.length,withWork?link():[]);
        f.busy=false;
        await event();
    },
    async finish() {
        work.status='succeeded';
        f.message('assistant',work.title+'  ·  已完成'+String.fromCharCode(10,10)+'手机端检查完了。断线重试时保留原消息编号，就不会重复发送。','work-report-a',link());
        f.busy=false;
        await event();
    },
};
mockIPC(async(cmd,args)=>{
    switch (cmd) {
        case 'get_sessions': return [{id:'work-a',title:work.title,created_at:now,updated_at:now,message_count:1,model_id:'m'}];
        case 'get_all_models_with_platform':return [{id:'m',name:'m',display_name:'本地测试',platform_name:'mock'}];
        case 'get_agent_checkpoint':return null;
        case 'get_agent_execution_snapshot':return {active:null};
        case 'control_child_task':return {tasks:[]};
        case 'list_agent_projects':return [{id:'one', name:'移动端', root_path:'/projects/mobile'}];
        case 'dot_snapshot': {
            f.reads++;
            f.linked=args.linkedWorkIds;
            const end=args.beforeId ? f.messages.findIndex(m=>m.id===args.beforeId) : f.messages.length;
            const messages=f.messages.slice(Math.max(0,end-60),end);
            return JSON.parse(JSON.stringify({ messages,works:f.works,busy:f.busy,
                next_before_id:end>60?messages[0].id:undefined }));
        }
        case 'dot_send': {
            const {input}=args;
            f.sent.push(input);
            if (f.hold) await new Promise(resolve=>f.release=resolve);
            if (f.reject) throw new Error("暂时无法保存");
            f.message('user',input.text,'dot-user-'+input.id);
            f.busy=true;
            return {accepted:true};
        }
        default:return [];
    }
},{shouldMockEvents:true});
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({entry},async({call,evaluate,waitFor,screenshot})=>{
    const el = s => 'document.querySelector('+JSON.stringify(s)+')';
    const click=async s=>{await waitFor('!!'+el(s),s);await evaluate(el(s)+'.click()');};
    const resize=(width,height)=>call('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:1,mobile:false});
    const frame=()=>evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(1))))');
    const fill=text=>evaluate(`(()=>{const e=${el('.dot-chat textarea')};e.value=${JSON.stringify(text)};e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    const enter=options=>evaluate(`${el('.dot-chat textarea')}.dispatchEvent(new KeyboardEvent('keydown',
        {key:'Enter',bubbles:true,cancelable:true,...${JSON.stringify(options)}}))`);
    const send=async text=>{await fill(text);await enter({});};
    const reply=async(text,card=false)=>{
        await evaluate('f.reply('+JSON.stringify(text)+','+card+')');
        await waitFor(el('.dot-thread')+'.innerText.includes('+JSON.stringify(text.slice(0,4))+')');
    };
    const settle=()=>evaluate("Promise.all(document.getAnimations().filter(a=>a.effect?.getComputedTiming().endTime < 800).map(a=>a.finished.catch(()=>null))).then(()=>true)");
    const bubbleMotion='document.querySelectorAll(".dot-bundle").length && [...document.querySelectorAll(".dot-bundle")].some(n=>n.getAnimations().length)';
    await resize(1260,824);
    await waitFor('!!'+el('.dot-entry'));
    assert.equal(await evaluate('f.reads'),0);
    await click('.dot-entry');
    await waitFor('!!'+el('.dot-empty'));
    await screenshot('dot-empty.png');
    await fill('帮我检查移动端的消息重试。');
    assert.equal(await enter({isComposing:true}),true);
    assert.equal(await enter({shiftKey:true}),true);
    assert.equal(await evaluate('f.sent.length'),0);
    assert.equal(await enter({}),false);
    await waitFor('!!'+el('.dot-typing'));
    assert.equal(await evaluate(bubbleMotion),true,'outgoing bubble springs once');
    assert.equal(await evaluate('f.sent[0].action.kind'),'chat');
    await reply('好，我放到后台查。你可以继续聊。',true);
    await waitFor('!!'+el('[data-work="w"]'));
    await evaluate('f.hold=true');
    await send('对了，昨天的论文聊到哪了？');
    await send('就讲最关键的一点。');
    await waitFor('document.querySelectorAll(".dot-line.user").length === 3');
    assert.equal(await evaluate('f.sent.length'),2,'UI accepts the next bubble while the receipt is pending');
    await evaluate('f.hold=false;f.release()');
    await waitFor('f.sent.length === 3 && f.messages.length === 4');
    await reply('我们聊到的是按需检索。平时只保留线索，等你问到具体细节时，再去翻原文。');
    assert.equal(await evaluate('document.querySelectorAll(".dot-line.user").length'),3);
    assert.equal(await evaluate('f.work.status'),'running');
    await click('.dot-work .work-add');
    await send('记得测下断网重连。');
    await waitFor('f.sent.length===4');
    assert.deepEqual(await evaluate('f.sent[3].action'),{kind:"supplement",work_id:"w",run_id:"r1"});
    await reply('已经转达了。');
    await settle();
    await screenshot('dot-chat.png');
    await fill('草稿还在这里');
    await click('[title="Agent 对话"]');
    await evaluate('f.finish()');
    await waitFor('!!'+el('.dot-badge'));
    await click('.dot-entry');
    await waitFor('!!'+el('.status-light.succeeded'));
    assert.equal(await evaluate(el('[data-dot-id="work-report-a"] .dot-answer')+'.innerText.startsWith("手机端检查完了")'),true);
    assert.equal(await evaluate(el('.dot-chat textarea')+'.value'),'草稿还在这里');
    await settle();
    await screenshot('dot-report.png');
    await evaluate('f.event()');
    await frame();
    assert.equal(await evaluate(bubbleMotion),false,'refreshes must not replay history');
    await click('.dot-plus');
    await click('.dot-projects > button:last-child');
    await send('在这个项目里排查');
    await waitFor('f.sent.length===5');
    assert.deepEqual(await evaluate('f.sent[4].action'),{kind:'work',project_id:'one'});
    await call('Emulation.setEmulatedMedia',{features:[{name:'prefers-reduced-motion',value:'reduce'}]});
    await reply('我去看看。');
    assert.equal(await evaluate(bubbleMotion),false);
    await evaluate("document.documentElement.dataset.theme='light'");
    await resize(390,784);
    await frame();
    await screenshot('dot-mobile.png');
    assert.equal(await evaluate('getComputedStyle(document.querySelector(".dot-chat")).backgroundColor'),'rgb(245, 246, 248)');
    assert.equal(await evaluate('document.querySelector(".dot-chat").scrollWidth<=390'),true);
    await evaluate("f.reject=true");
    await send('请保留我的输入');
    await waitFor('!!'+el('.dot-failure'));
    await evaluate("f.reject=false");
    await click('.dot-failure button');
    await waitFor('f.sent.length===7');
    assert.equal(await evaluate('f.sent[5].id===f.sent[6].id'),true);
    await call('Emulation.setEmulatedMedia',{features:[{name:'prefers-reduced-motion',value:'no-preference'}]});
    await click('.dot-id');
    await click('.dot-setting input');
    await click('.dot-id');
    await reply('关闭动画时不再跳动');
    assert.equal(await evaluate(bubbleMotion),false);
    assert.equal(await evaluate('document.querySelector(".dot-eyes").getAnimations().length'),0);
    await click('.dot-id');
    await click('.dot-setting input');
    await click('.dot-id');
    await evaluate("f.work.run_id='r2'; f.work.status='running'; f.event()");
    await waitFor('!document.querySelector(".dot-thread .dot-work")','old reports cannot target the new attempt');
    assert.equal(await evaluate(el('[data-dot-id="work-report-a"] .dot-answer')+'.innerText.includes("已完成")'),true);
    await click('[title="Agent 对话"]');
    await evaluate("for(let i=0;i<85;i++) f.message(i%2?'assistant':'user','第 '+i+' 条历史消息','old-'+i); f.event()");
    await click('.dot-entry');
    await waitFor('!!'+el('.dot-older'));
    await settle();
    assert.equal(await evaluate('document.querySelectorAll(".dot-line").length'),60);
    await evaluate(el('.dot-scroll')+'.scrollTop=0');
    await waitFor('!!'+el('.dot-bottom'));
    const anchor=el('[data-dot-id="old-25"] .dot-bundle')+'.getBoundingClientRect().top';
    const previous=await evaluate(anchor);
    await click('.dot-older');
    await waitFor('!!'+el('[data-dot-id="old-0"]'));
    await frame();
    assert.ok(Math.abs(await evaluate(anchor)-previous)<2,'preserve reading position while loading history');
    assert.equal(await evaluate(bubbleMotion),false,'older pages do not replay');
    await reply('有一条新的消息到了');
    await waitFor(el('.dot-bottom')+'.innerText.includes("有新消息")');
    assert.ok(Math.abs(await evaluate(anchor)-previous)<2,'a new reply never pulls the reader to the bottom');
    assert.deepEqual(await evaluate('f.linked'),['w'],'refresh includes work ids from older pages');
    await click('.dot-bottom');
    await frame();
    await send('连续发一');
    await send('连续发二');
    await waitFor('f.sent.length===9');
    await settle();
    await frame();
    assert.equal(await evaluate('document.querySelector(".dot-scroll").scrollWidth<=document.querySelector(".dot-scroll").clientWidth+2'),true);
    assert.equal(await evaluate('!!document.querySelector(".dot-bottom")'),false,'animated transforms do not change scroll geometry');
    await evaluate("f.reply('长回复演示文字'.repeat(40))");
    await waitFor(el('.dot-thread')+'.innerText.includes("长回复演示")');
    assert.equal(await evaluate('document.querySelector(".dot-line:last-of-type .dot-bundle").getAnimations()[0]?.effect.getTiming().duration'),280);
    await settle();
    for (let batch=0; batch<9; batch++) {
        await evaluate("for(let i=0;i<24;i++) f.message('assistant','还有新进展','batch-"+batch+"-'+i); f.event()");
        await waitFor('!!'+el('[data-dot-id="batch-'+batch+'-23"]'));
        assert.ok(await evaluate('document.querySelectorAll(".dot-line").length < 120'),'following live updates retains fewer than two pages');
    }
    await evaluate(el('.dot-scroll')+'.scrollTop=0');
    await waitFor('!!'+el('.dot-bottom'));
    const loaded=await evaluate('document.querySelectorAll(".dot-line").length');
    await click('.dot-older');
    await waitFor('document.querySelectorAll(".dot-line").length === '+(loaded+60),'released history is still pageable');
    await click('.dot-tray');
    await click('.work-drawer .work-open');
    await waitFor('!!'+el('[data-session-composer="work-a"]'));
});
console.log('PASS: Dot navigation, input, motion, work handoff, live chat, hidden reports, project ids and safe retries');
