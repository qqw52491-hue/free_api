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
    messages:[],works:[],sent:[],answers:[],reads:0,busy:false,hold:false,work,event,
    message(role,content,id,links=[]) { f.messages.push({role,content,id,links,created_at:now}); },
    async reply(content,withWork=false) {
        if (withWork) f.works=[work];
        f.message('assistant',content,'reply-'+f.messages.length,withWork?link():[]);
        f.messages.at(-1).chat_only = !withWork && f.sent.at(-1)?.action.kind === 'chat';
        f.busy=false;
        await event();
    },
    async finish() {
        work.status='succeeded';
        const content=[work.title+'  ·  已完成','','手机端检查完了。断线重试时保留原消息编号，就不会重复发送。','',
            '| 场景 | 结果 |','| --- | --- |','| [断网重连](https://example.org/reconnect) | 只发送一次 |'];
        f.message('assistant',content.join(String.fromCharCode(10)),'work-report-a',link());
        f.busy=false;
        await event();
    },
};
mockIPC(async(cmd,args)=>{
    switch (cmd) {
        case 'get_sessions': return [{id:'work-a',title:work.title,created_at:now,updated_at:now,message_count:1,model_id:'m'}];
        case 'get_all_models_with_platform':return [{id:'m',name:'m',display_name:'本地测试',platform_name:'mock',effort_tiers:['auto','轻快','max']}];
        case 'get_agent_checkpoint':return null;
        case 'get_agent_execution_snapshot':return {active:null};
        case 'control_child_task':return {tasks:[]};
        case 'list_agent_projects':return [{id:'one', name:'移动端', root_path:'/projects/mobile'}];
        case 'send_human_intervention': {
            f.answers.push(args);
            if (f.holdAnswer) await new Promise(resolve=>f.releaseAnswer=resolve);
            if (f.expired) throw new Error('此人工问题已处理或已更换，回答未提交');
            return {id:'reply'};
        }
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
            f.sent.push({ ...input, delegate: args.delegate });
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
    const fill=(text,selector='.dot-input textarea')=>evaluate(`(()=>{const e=${el(selector)};e.value=${JSON.stringify(text)};e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    const enter=options=>evaluate(`${el('.dot-input textarea')}.dispatchEvent(new KeyboardEvent('keydown',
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
    await click('.dot-id');
    await waitFor('!!'+el('.dot-chat-tier .effort-step-btn[title="auto"].active'));
    const delegate='input[aria-label="后台判断交给 Dot"]';
    assert.equal(await evaluate(el(delegate)+'.checked'),true);
    await click('.dot-chat-tier .effort-step-btn[title="轻快"]');
    await settle();
    await screenshot('dot-tier.png');
    await click('.dot-id');
    await fill('帮我检查移动端的消息重试。');
    assert.equal(await enter({isComposing:true}),true);
    assert.equal(await enter({shiftKey:true}),true);
    assert.equal(await evaluate('f.sent.length'),0);
    assert.equal(await enter({}),false);
    await waitFor('!!'+el('.dot-typing'));
    assert.equal(await evaluate(bubbleMotion),true,'outgoing bubble springs once');
    assert.equal(await evaluate('f.sent[0].action.kind'),'chat');
    assert.equal(await evaluate('f.sent[0].effort'),'轻快');
    assert.equal(await evaluate('f.sent[0].delegate'),true);
    assert.equal(await evaluate('f.sent[0].routing.flash_reasoning_effort'),'auto','Dot tier does not change Work routing');
    await reply('好，我放到后台查。你可以继续聊。',true);
    await waitFor('!!'+el('[data-work="w"]'));
    assert.equal(await evaluate('!!'+el('.dot-chat-note')),false,'a real receipt is authoritative');
    await evaluate('f.hold=true');
    await send('对了，昨天的论文聊到哪了？');
    await send('就讲最关键的一点。');
    await waitFor('document.querySelectorAll(".dot-line.user").length === 3');
    assert.equal(await evaluate('f.sent.length'),2,'UI accepts the next bubble while the receipt is pending');
    await evaluate('f.hold=false;f.release()');
    await waitFor('f.sent.length === 3 && f.messages.length === 4');
    await reply('我们聊到的是按需检索。平时只保留线索，等你问到具体细节时，再去翻原文。');
    await waitFor('!!'+el('.dot-chat-note'));
    assert.equal(await evaluate(el('.dot-chat-note')+'.innerText.includes("本轮未新建任务")'),true);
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
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread [data-work=w]").length'),1,'completion reuses the original work card');
    assert.equal(await evaluate(el('[data-dot-id="reply-1"] [data-work=w] small')+'.innerText'),'已完成');
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-a"] .dot-work')),false);
    assert.equal(await evaluate(el('[data-dot-id="work-report-a"] .dot-answer')+'.innerText.startsWith("手机端检查完了")'),true);
    assert.equal(await evaluate(el('[data-dot-id="work-report-a"] table td a')+'.href'),'https://example.org/reconnect');
    assert.equal(await evaluate(el('.dot-chat textarea')+'.value'),'草稿还在这里');
    await settle();
    await screenshot('dot-report.png');
    assert.equal(await evaluate('!!'+el('.dot-chat-note')),false,'no repeated status beneath a Work report');
    await evaluate('f.event()');
    await frame();
    assert.equal(await evaluate(bubbleMotion),false,'refreshes must not replay history');
    await click('.dot-id');
    await click(delegate);
    await click('.dot-id');
    await click('.dot-plus');
    await click('.dot-projects > button:last-child');
    await send('在这个项目里排查');
    await waitFor('f.sent.length===5');
    assert.deepEqual(await evaluate('f.sent[4].action'),{kind:'work',project_id:'one'});
    assert.equal(await evaluate('f.sent.slice(0,4).every(m=>m.delegate===true) && f.sent[4].delegate===false'),true);
    assert.equal(await evaluate('localStorage.getItem("free-api.dot.delegate")'),'false');
    await call('Emulation.setEmulatedMedia',{features:[{name:'prefers-reduced-motion',value:'reduce'}]});
    await frame();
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
    await reply('我直接派个后台任务去翻历史，有结果我把数据发你。');
    await waitFor('!!'+el('.dot-line:last-child .dot-chat-note'));
    assert.equal(await evaluate('document.querySelectorAll(".dot-chat-note").length'),1);
    assert.equal(await evaluate('!!'+el('.dot-line:last-child .dot-work')),false,
        'a sentence cannot create a receipt or a second Work');
    await screenshot('dot-chat-only.png');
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
    // The launch receipt may be on an unloaded page. Keep its link on the
    // report until that page is loaded, then move it back without losing text.
    await evaluate(`(()=>{
        const first={work_id:"w",run_id:"r2"};
        const second={work_id:"w2",run_id:"r3"};
        f.work.status="succeeded";
        f.works.push({...f.work,...second,session_id:"work-b"});
        f.message("assistant","继续后台检查","receipt-r2",[first]);
        f.message("assistant",f.work.title+"  ·  已完成","work-report-status",[first]);
        for(let i=0;i<58;i++) f.message("user","聊天 "+i,"page-"+i);
        f.message("assistant","两项检查的结果","work-report-more",[first,second]);
        return f.event();
    })()`);
    await waitFor('!!'+el('[data-dot-id="work-report-status"] [data-work=w]'));
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-more"] [data-work=w]')),false);
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-more"] [data-work=w2]')),true,'same title, different work');
    await settle();
    const stable=el('[data-dot-id="page-0"] .dot-bundle')+'.getBoundingClientRect().top';
    const originalTop=await evaluate(stable);
    await click('.dot-older');
    await waitFor('!!'+el('[data-dot-id="receipt-r2"] [data-work=w]'));
    await frame();
    assert.ok(Math.abs(await evaluate(stable)-originalTop)<2,'moving a status-only card must not jump the page');
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-status"]')),false,'no empty row for status-only duplicate');
    assert.equal(await evaluate(el('[data-dot-id="work-report-more"] .dot-answer')+'.innerText'),'两项检查的结果');
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread [data-work]").length'),2);
    await evaluate(`(()=>{
        const report=[f.work.title+"  ·  已完成","","补充说明".repeat(310),"","| 测试 | 结果 |","| --- | --- |","| [重试](https://example.org/retry) | 通过 |","","报告尾段"];
        f.message("assistant",report.join(String.fromCharCode(10)),"work-report-long",[{work_id:"w",run_id:"r2"}]);
        return f.event();
    })()`);
    await waitFor('!!'+el('[data-dot-id="work-report-long"] table td a'));
    assert.equal(await evaluate(el('[data-dot-id="work-report-long"] .dot-answer')+'.innerText.endsWith("报告尾段")'),true);
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-long"] .dot-work')),false);
    // A background question never consumes the ordinary Dot composer or
    // silently follows the same child to a different wait.
    await evaluate(`(()=>{
        f.work.status="waiting_human";
        f.messages=[];
        f.message("user","检查一下手机端消息的重试机制。","ask-user");
        f.message("assistant","好，我交给后台检查。","ask-receipt",[{work_id:"w",run_id:"r2"}]);
        f.work.questions=[
            {session_id:"child-a",run_id:"child-r",wait_id:"a",can_reply:true,child:true,question:"断网后重试几次？"},
            {session_id:"work-a",run_id:"r2",wait_id:"b",can_reply:false,child:false,question:"需要人工审批"}
        ];
        f.works[1].status="waiting_human";
        f.works[1].title="Work · 对照发布清单";
        return f.event("waiting_human","work-a");
    })()`);
    await waitFor(el('.ask-notice')+'?.innerText.includes("3 项")');
    await send('接着聊之前的论文');
    await waitFor('f.sent.length===10');
    assert.equal(await evaluate('f.sent[9].action.kind'),'chat');
    assert.equal(await evaluate('f.answers.length'),0);
    await reply('之前聊到的是怎样按需检索历史。');
    await fill('另一个独立的草稿');
    await settle();
    await screenshot('dot-question-notice.png');
    await click('.ask-notice');
    await waitFor('document.querySelectorAll(".ask-open").length===3');
    assert.equal(await evaluate('document.querySelectorAll(".ask-reply").length'),1,'approval and missing question must open Work');
    await settle();
    await screenshot('dot-questions.png');
    await click('.ask-reply');
    await fill('第一次草稿','.ask-panel textarea');
    await evaluate('f.work.questions[0].wait_id="c"; f.event("message","child-a")');
    await waitFor('!!'+el('.ask-panel [role=alert]'));
    assert.equal(await evaluate(el('.ask-submit')+'.disabled'),true);
    assert.equal(await evaluate(el('.ask-panel textarea')+'.value'),'第一次草稿');
    await click('.ask-actions button');
    await click('.ask-reply');
    await fill('只发给这个问题','.ask-panel textarea');
    await evaluate('f.expired=true');
    await click('.ask-submit');
    await waitFor(el('.ask-panel [role=alert]')+'?.innerText.includes("回答未提交")');
    assert.equal(await evaluate(el('.ask-submit')+'.disabled'),true);
    assert.equal(await evaluate(el('.dot-input textarea')+'.value'),'另一个独立的草稿');
    await click('.ask-actions button');
    await evaluate('f.expired=false; f.holdAnswer=true; f.work.questions[0].wait_id="d"; f.work.questions[0].question="最多重试几次？"; f.event()');
    await waitFor(el('.ask-panel')+'.innerText.includes("最多重试几次")');
    await click('.ask-reply');
    await fill(' 两次 ','.ask-panel textarea');
    await screenshot('dot-answer.png');
    await evaluate('document.querySelector(".ask-submit").click(); document.querySelector(".ask-submit").click()');
    await waitFor('f.answers.length===2 && !!f.releaseAnswer');
    assert.deepEqual(await evaluate('f.answers[1]'),{sessionId:"child-a",runId:"child-r",waitId:"d",message:"两次"});
    await evaluate('f.releaseAnswer()');
    await waitFor('document.querySelectorAll(".ask-open").length===2');
    assert.equal(await evaluate('!!'+el('.ask-reply')),false,'no duplicate submit while waiting for a new snapshot');
    assert.equal(await evaluate('f.sent.length'),10,'no automatic chat fallback');
    assert.equal(await evaluate(el('.dot-input textarea')+'.value'),'另一个独立的草稿');
    await evaluate(`(()=>{
        f.work.questions=[{session_id:"work-a",run_id:"r2",wait_id:"next",can_reply:true,child:false,question:"补充哪些报告？"}];
        f.works[1].status="running";
        return f.event("dot_question");
    })()`);
    await waitFor(el('.ask-panel')+'.innerText.includes("补充哪些报告")');
    await click('.ask-reply');
    await fill('移动端通知','.ask-panel textarea');
    await click('.ask-submit');
    await waitFor('f.answers.length===3');
    assert.deepEqual(await evaluate('f.answers[2]'),{sessionId:'work-a',runId:'r2',waitId:'next',message:'移动端通知'});
    await evaluate('f.work.questions=[{...f.work.questions[0],wait_id:"approval",can_reply:false,question:"打开工作完成审批"}]; f.event("dot_question")');
    await waitFor(el('.ask-submit')+'?.disabled');
    await evaluate('f.releaseAnswer()');
    await waitFor(el('.ask-panel')+'?.innerText.includes("打开工作完成审批")');
    assert.equal(await evaluate('!!'+el('.ask-reply')),false);
    await click('.ask-open');
    await waitFor('!!'+el('[data-session-composer="work-a"]'));
    await click('.dot-entry');
    await evaluate('f.works.forEach(w=>w.status="running"); f.event()');
    await waitFor('!'+el('.ask-notice'));
    await click('.dot-tray');
    await click('.work-drawer .work-open');
    await waitFor('!!'+el('[data-session-composer="work-a"]'));
});
console.log('PASS: Dot navigation, motion, work handoff, report cards, model settings, delegated decisions and targeted replies');
