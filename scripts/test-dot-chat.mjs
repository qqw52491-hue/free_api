// Real AgentView and Dot components. Only Tauri persistence and replies are fixtures.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp } from 'vue';
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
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
const preview = document.createElement('canvas');
preview.width=72;preview.height=60;
const ctx = preview.getContext('2d');
ctx.fillStyle='#dbeafe';ctx.fillRect(0,0,72,60);
ctx.fillStyle='#3773ba';ctx.fillRect(0,0,72,12);
ctx.fillStyle='#fff';ctx.fillRect(5,16,62,39);
ctx.fillStyle='#93a8c0';ctx.fillRect(9,20,41,5);ctx.fillRect(9,30,52,5);ctx.fillRect(9,40,29,5);
const f = window.f = {
    picture:preview.toDataURL(),
    drag:type=>emit('tauri://drag-'+type,{paths:['/local/核对表.csv','/local/gone.txt'],position:{x:120,y:90}}),
    messages:[],works:[],sent:[],answers:[],staged:[],reads:0,busy:false,hold:false,work,event,
    subtasks:true,promoted:[],
    models:[
        {id:'m',name:'deepseek-flash',display_name:'轻量模型',platform_name:'本地',effort_tiers:['auto','轻快','max'],selected:[]},
        {id:'custom',name:'custom',display_name:'后台专用',platform_name:'测试平台',effort_tiers:['auto','精细'],selected:[]},
        {id:'base',name:'base',display_name:'',platform_name:'测试平台',effort_tiers:['auto'],selected:[]},
        ...Array.from({length:25},(_,i)=>({id:'extra'+i,name:'模型 '+(i+1),display_name:'',platform_name:'备用平台',effort_tiers:['auto'],selected:[]})),
    ],
    message(role,content,id,links=[]) { f.messages.push({role,content,id,links,created_at:now}); },
    async reply(content,withWork=false) {
        if (withWork) f.works=[work];
        f.message('assistant',content,(withWork?'dot-reply-':'dot-body-')+f.messages.length,withWork?link():[]);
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
        case 'get_sessions': return [work,...f.promoted].map(w=>({
            id:w.session_id,title:w.title,created_at:now,updated_at:now,message_count:1,model_id:'m'}));
        case 'dot_promote_work': {
            const row=f.works.find(w=>w.work_id===args.workId&&w.run_id===args.runId&&w.dot_activity);
            if(!row) throw Error('工作已变化');
            delete row.dot_activity;
            f.promoted.push(row);
            return f.event('dot_promoted',row.session_id);
        }
        case 'get_all_models_with_platform':return [
            {id:'m',name:'m',display_name:'本地测试',platform_name:'mock',effort_tiers:['auto','轻快','max']},
            {id:'custom',name:'custom',display_name:'后台专用',platform_name:'mock',effort_tiers:['auto','精细']}];
        case 'plugin:dialog|open':return ['/unshared/报告.txt'];
        case 'inspect_dragged_paths':
            return args.paths.map(path=>({path,name:path.split('/').at(-1),is_dir:false,
                exists:!path.endsWith('gone.txt'),size_bytes:42}));
        case 'read_clipboard_image':
            f.clipboardReads=(f.clipboardReads||0)+1;
            if (f.holdPaste) await new Promise(resolve=>f.releasePaste=resolve);
            return {file_paths:f.copiedPaths||[],data_urls:[preview.toDataURL('image/jpeg'),f.picture]};
        case 'parse_attachment_file':
            if (args.path==='/local/too-large.png') return {image_data_url:null,size_bytes:10485761};
            return {image_data_url:f.picture,size_bytes:384};
        case 'dot_stage_attachment':{
            const {source}=args;
            f.staged.push(source);
            return {id:'staged-'+f.staged.length,digest:'signed',name:source.name||'报告.txt',size_bytes:42};
        }
        case 'get_agent_checkpoint':return null;
        case 'dot_work_models': return structuredClone(f.models);
        case 'dot_set_work_model': {
            if (f.denyModel) throw new Error("档位已变化，请刷新后重选。");
            f.models.find(m=>m.id===args.modelId).selected=[...args.tiers];
            return;
        }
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
            const group=args.tray && f.works.filter(w=>!!w.dot_activity===args.tray.subtasks);
            const tray=group && {subtasks:args.tray.subtasks,ids:group.slice(0,args.tray.limit).map(w=>w.work_id),more:group.length>args.tray.limit};
            const ref=args.tray?.expanded;
            f.expanded=ref;
            const expanded=ref && group.find(w=>w.work_id===ref.work_id && w.run_id===ref.run_id);
            if(expanded) {
                const findings=f.messages.filter(m=>m.id.startsWith('dot-progress-') && m.links[0]?.work_id===ref.work_id
                    && m.links[0].run_id===ref.run_id).slice(-5).reverse()
                    .map(m=>({kind:m.links[0].finding_kind,text:m.content,created_at:m.created_at}));
                tray.detail={...ref,findings,step_count:expanded.steps||3,result:expanded.result,reason:expanded.reason};
            }
            const works=f.works.filter(w=>!w.archived||args.linkedWorkIds?.includes(w.work_id)||tray?.ids.includes(w.work_id));
            return JSON.parse(JSON.stringify({ messages,works,busy:f.busy,tray,subtasks_supported:f.subtasks,work_models_supported:true,
                next_before_id:end>60?messages[0].id:undefined }));
        }
        case 'dot_send': {
            const {input}=args;
            if ('workMode' in input || 'work_mode' in input) throw new Error('strict input envelope');
            f.sent.push({ ...input, delegate: args.delegate, workMode:args.workMode });
            if (f.hold) await new Promise(resolve=>f.release=resolve);
            if (f.reject) throw new Error("暂时无法保存");
            f.message('user',input.text,'dot-user-'+input.id);
            if (input.options) Object.assign(f.messages.at(-1),input.options);
            if (input.action.kind==='supplement') f.messages.at(-1).supplement_to=input.action;
            f.busy=true;
            return {accepted:true};
        }
        default:return [];
    }
},{shouldMockEvents:true});
mockWindows('main');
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
    const settings='.work-model-settings';
    const modelRow=id=>'.models-row[data-model="'+id+'"]';
    const check=id=>modelRow(id)+' input';
    assert.ok(await evaluate(el(settings)+'.innerText.includes("跟随 Agent")'));
    await click(settings);
    await click(check('m'));
    await waitFor(el(check('m'))+'?.checked===true');
    assert.deepEqual(await evaluate('f.models[0].selected'),['auto','轻快','max']);
    await click(modelRow('m')+' .models-tiers button:first-child');
    await click(modelRow('m')+' .models-tiers button:nth-child(2)');
    assert.deepEqual(await evaluate('f.models[0].selected'),['max']);
    await click(modelRow('custom')+' .models-tiers button:last-child');
    await waitFor(el(check('custom'))+'?.checked===true');
    assert.deepEqual(await evaluate('f.models[1].selected'),['精细']);
    await waitFor('!'+el('.dot-popup.settings:not(.model-settings)'));
    await frame();
    await settle();
    await screenshot('dot-models.png');
    await fill('DEEPSEEK','.models-search');
    assert.equal(await evaluate('document.querySelectorAll(".models-row").length'),1);
    await fill('测试平台','.models-search');
    assert.equal(await evaluate('document.querySelectorAll(".models-row").length'),2);
    await evaluate('f.denyModel=true');
    await click(check('base'));
    await waitFor(el('.models-error')+'?.innerText.includes("档位已变化")');
    assert.equal(await evaluate(el(check('base'))+'.checked'),false);
    await evaluate('f.denyModel=false');
    await click('.models-error button');
    await click(check('base'));
    await waitFor(el(check('base'))+'?.checked===true');
    await click(check('base'));
    await click('.models-head button:first-child');
    await waitFor(el(settings)+'?.innerText.includes("Dot 自选 · 2 个")');
    await click('.dot-id');
    await fill('帮我检查移动端的消息重试。');
    assert.equal(await enter({isComposing:true}),true);
    assert.equal(await enter({shiftKey:true}),true);
    assert.equal(await evaluate('f.sent.length'),0);
    assert.equal(await enter({}),false);
    await waitFor('!!'+el('.dot-typing'));
    assert.equal(await evaluate(bubbleMotion),true,'outgoing bubble springs once');
    assert.equal(await evaluate('f.sent[0].action.kind'),'chat');
    assert.equal(await evaluate('f.sent[0].workMode'),'auto');
    assert.equal(await evaluate('f.sent[0].effort'),'轻快');
    assert.equal(await evaluate('f.sent[0].delegate'),true);
    assert.equal(await evaluate('f.sent[0].routing.flash_reasoning_effort'),'auto','Dot tier does not change Work routing');
    await reply('断网重连可能触发两次发送。',true);
    await waitFor('!!'+el('[data-dot-id="dot-reply-1"] .dot-answer'));
    assert.equal(await evaluate('!!'+el('.dot-thread [data-work]')),false);
    assert.equal(await evaluate(el('[data-dot-id="dot-reply-1"] .dot-answer')+'.innerText'),'断网重连可能触发两次发送。');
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
    await click('.dot-tray');
    await click('.work-drawer [data-work="w"] .work-add');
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
    await waitFor('!!'+el('[data-dot-id="work-report-a"] .dot-answer'));
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread [data-work=w]").length'),0);
    assert.equal(await evaluate(el('[data-dot-id="dot-reply-1"] .dot-answer')+'.innerText'),'断网重连可能触发两次发送。');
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
    await waitFor(el('.dot-once .placeholder-text')+'?.innerText==="Dot 自选"');
    await click('.dot-projects > button:last-child');
    await send('在这个项目里排查');
    await waitFor('f.sent.length===5');
    assert.deepEqual(await evaluate('f.sent[4].action'),{kind:'work',project_id:'one'});
    assert.equal(await evaluate('f.sent[4].workMode'),'agent');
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
    await waitFor(el('[data-dot-id="work-report-a"] .dot-answer')+'?.innerText.includes("已完成")','old reports cannot target the new attempt');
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
    // Receipt and report can be on different pages. Neither should grow a
    // card on pagination, even for two distinct tasks with the same title.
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
    await waitFor('!!'+el('[data-dot-id="work-report-more"] .dot-answer'));
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-status"]')),false);
    assert.equal(await evaluate('!!'+el('.dot-thread [data-work]')),false);
    await settle();
    const stable=el('[data-dot-id="page-0"] .dot-bundle')+'.getBoundingClientRect().top';
    const originalTop=await evaluate(stable);
    await click('.dot-older');
    await waitFor(el('[data-dot-id="receipt-r2"] .dot-answer')+'?.innerText==="继续后台检查"');
    await frame();
    assert.ok(Math.abs(await evaluate(stable)-originalTop)<2,'loading a receipt must not jump the page');
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-status"]')),false,'no extra status on earlier pages');
    assert.equal(await evaluate(el('[data-dot-id="work-report-more"] .dot-answer')+'.innerText'),'两项检查的结果');
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread [data-work]").length'),0);
    await evaluate(`(()=>{
        const report=[f.work.title+"  ·  已完成","","补充说明".repeat(310),"","| 测试 | 结果 |","| --- | --- |","| [重试](https://example.org/retry) | 通过 |","","报告尾段"];
        f.message("assistant",report.join(String.fromCharCode(10)),"work-report-long",[{work_id:"w",run_id:"r2"}]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="work-report-long"] .report-more')+'?.innerText==="展开全文"');
    assert.equal(await evaluate('!!'+el('[data-dot-id="work-report-long"] table')),false);
    await click('[data-dot-id="work-report-long"] .report-more');
    await waitFor('!!'+el('[data-dot-id="work-report-long"] table td a'));
    assert.equal(await evaluate(el('[data-dot-id="work-report-long"] .dot-answer')+'.innerText.includes("报告尾段")'),true);
    await click('[data-dot-id="work-report-long"] .report-more');
    await waitFor('!'+el('[data-dot-id="work-report-long"] table'));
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
    await click('.work-drawer [data-work="w"] .work-summary');
    await click('.work-drawer [data-work="w"] .work-open');
    await waitFor('!!'+el('[data-session-composer="work-a"]'));
    await click('.dot-entry');
    await resize(1200,810);
    await evaluate(`(()=>{
        f.messages=[];f.busy=false;f.work.status='succeeded';f.work.questions=[];
        f.works=[f.work,{...f.work,work_id:'other',run_id:'ro',title:'Work · 对照昨天的设计',session_id:'other-s',status:'running'}];
        f.message('assistant','方案一只检查消息记录，方案二同时复核文件。','options');
        f.message('user','选第一个','pick');
        f.message('assistant','好，交给后台了。完成后我在这里告诉你。','dot-reply-legacy',[{work_id:'w',run_id:f.work.run_id}]);
        f.message('assistant','消息记录已经查完，发现两处差异。','work-report-1',[{work_id:'w',run_id:f.work.run_id}]);
        return f.event();
    })()`);
    await fill('');
    await waitFor('!!'+el('[data-dot-id="work-report-1"] .dot-answer'));
    assert.equal(await evaluate('!!'+el('[data-dot-id="dot-reply-legacy"]')),false);
    await click('[data-dot-id="options"] .dot-quote');
    await click('.dot-tray');
    await click('.work-drawer [data-work="w"] .continue-work');
    await click('.dot-plus');
    await waitFor(el('.dot-once .placeholder-text')+'?.innerText==="跟随 Agent"');
    await click('.dot-once .model-select-trigger');
    await click('.group-models-container .model-option-row:last-child');
    await click('.dot-once .effort-step-btn[title="精细"]');
    await settle();
    await screenshot('dot-work-options.png');
    await click('.dot-add-files');
    await waitFor('!!'+el('.dot-file'));
    const attach=kind=>evaluate(`(()=>{
        const data=new DataTransfer();
        const sample=Uint8Array.from(atob(f.picture.split(',')[1]),ch=>ch.charCodeAt(0));
        data.items.add(new File([sample],'示例截图.png',{type:'image/png'}));
        const target=document.querySelector('.dot-input textarea');
        target.dispatchEvent(${kind==="paste"?"new ClipboardEvent('paste',{clipboardData:data,bubbles:true,cancelable:true})":"new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true})"});
    })()`);
    await attach('paste');
    await attach('drop');
    await waitFor('document.querySelectorAll(".dot-file").length===3');
    await waitFor('Array.from(document.querySelectorAll(".dot-file img")).filter(i=>i.naturalWidth===72).length===2');
    await click('.dot-file:last-child button');
    await fill('把这份报告和截图也一起核对一下。');
    assert.equal(await evaluate('f.staged.length'),0,'discarding draft attachments must not stage them');
    await settle();
    await screenshot('dot-work-draft.png');
    await enter({});
    await waitFor('f.sent.length===11');
    const sent=await evaluate('f.sent[10]');
    assert.equal(sent.workMode,'manual');
    assert.equal(sent.action.kind,'work');
    assert.equal(sent.options.quote,'options');
    assert.deepEqual(sent.options.based_on,{work_id:'w',run_id:'r2'});
    assert.equal(sent.options.attachments.length,2);
    assert.ok(!JSON.stringify(sent).includes('data:image') && !JSON.stringify(sent).includes('/unshared/'));
    assert.equal(await evaluate('f.staged[0].kind==="local" && f.staged[1].kind==="pasted"'),true);
    assert.equal(sent.routing.pro,'custom');
    assert.equal(sent.routing.flash,'custom');
    assert.equal(sent.routing.pro_reasoning_effort,'精细');
    assert.equal(sent.routing.flash_reasoning_effort,'精细');
    assert.equal(sent.routing.role_models.planner,'custom');
    assert.equal(sent.routing.role_models.executor,'custom');
    assert.equal(sent.effort,'轻快');
    assert.equal(sent.model,'m');
    assert.equal(await evaluate('!!'+el('.dot-target')),false);
    await reply('收到，按这两份材料继续。');
    await waitFor(el('[data-dot-id="dot-user-'+sent.id+'"]')+'?.querySelectorAll(".dot-reference").length===2');
    await click('.dot-tray');
    await click('.work-drawer [data-work="other"] .work-add');
    await attach('paste');
    await enter({});
    await waitFor('f.sent.length===12');
    assert.deepEqual(await evaluate('f.sent[11].action'),{kind:'supplement',work_id:'other',run_id:'ro'});
    assert.deepEqual(await evaluate('f.sent[11].routing'),await evaluate('f.sent[9].routing'));
    assert.equal(await evaluate('f.sent[11].options.attachments.length'),1);
    await evaluate(`(()=>{
        f.busy=false;
        f.message('assistant','已把补充发给后台。','ack',[{work_id:'other',run_id:'ro',input_id:'u'}]);
        f.messages.at(-1).supplement={input_id:'u',state:'queued'};
        return f.event();
    })()`);
    await waitFor(el('.dot-input-receipt')+'?.innerText.includes("已排队")');
    await waitFor(el('.dot-thread')+'.innerText.includes("补充给 · 对照昨天的设计")');
    await evaluate('f.works[1].recent_inputs=[{input_id:"u",state:"context"}]; f.event("work_input","other-s")');
    await waitFor(el('.dot-input-receipt')+'?.innerText.includes("已进入任务上下文")');
    await evaluate('f.message("assistant","检查完成，正在汇总两个版本的差异。","dot-progress-ro-1",[{work_id:"other",run_id:"ro",finding_kind:"milestone"}]);f.event()');
    await waitFor(el('[data-dot-id="dot-progress-ro-1"] .dot-answer')+'?.innerText.includes("检查完成")');
    assert.equal(await evaluate(el('.dot-thread')+'.innerText.includes("阶段进展")'),false);
    await resize(390,820);
    await click('.dot-tray');
    await click('.compare-toggle');
    await click('.work-drawer [data-work="w"] .compare-check');
    await click('.work-drawer [data-work="other"] .compare-check');
    await waitFor(el('.dot-compare button')+'?.disabled===false');
    await settle();
    await screenshot('dot-compare-mobile.png');
    assert.ok(await evaluate('document.querySelector(".dot-chat").scrollWidth<=390'));
    await click('.dot-compare button');
    await enter({});
    await waitFor('f.sent.length===13');
    assert.equal(await evaluate('f.sent[12].action.kind'),'chat');
    assert.deepEqual(await evaluate('f.sent.slice(11,13).map(x=>x.workMode)'),['agent','agent']);
    assert.deepEqual(await evaluate('f.sent[12].options.compare'),[{work_id:'w',run_id:'r2'},{work_id:'other',run_id:'ro'}]);
    await send('继续聊天');
    await waitFor('f.sent.length===14');
    assert.equal(await evaluate('!!f.sent[13].options'),false);

    // WebKitGTK may expose a paste event with no DataTransfer at all. Never
    // turn plain text (even path-shaped text) into an attachment.
    assert.equal(await evaluate(`(()=>{
        const clipboardData=new DataTransfer();
        clipboardData.setData('text/plain','/home/普通文字.png');
        return document.querySelector('.dot-input textarea').dispatchEvent(
            new ClipboardEvent('paste',{clipboardData,bubbles:true,cancelable:true}));
    })()`),true);
    assert.equal(await evaluate('f.clipboardReads||0'),0);
    const nativePaste=()=>evaluate(`document.querySelector('.dot-input textarea').dispatchEvent(
        new ClipboardEvent('paste',{bubbles:true,cancelable:true}))`);
    await fill('只把截图发给新工作');
    await evaluate('f.holdPaste=true;f.reject=true');
    await nativePaste();
    await waitFor('!!f.releasePaste');
    await enter({});
    assert.equal(await evaluate('f.sent.length'),14);
    await evaluate('f.holdPaste=false;f.releasePaste()');
    await waitFor('!!'+el('.dot-file'));
    await waitFor(el('.dot-file img')+'?.naturalWidth===72');
    assert.equal(await evaluate('document.querySelectorAll(".dot-file").length'),1,'alternate clipboard encodings must not duplicate the same screenshot');
    const oldCount=await evaluate('f.staged.length');
    await enter({});
    await waitFor('!!'+el('.dot-failure'));
    await evaluate('f.reject=false');
    await click('.dot-failure button');
    await waitFor('f.sent.length===16');
    assert.equal(await evaluate('f.sent[14].action.kind'),'subtask');
    assert.equal(await evaluate('f.staged.length'),oldCount+1);
    assert.equal(await evaluate('f.staged.at(-1).kind'),'pasted');
    assert.equal(await evaluate('f.staged.at(-1).name'),'粘贴图片.png');
    assert.deepEqual(await evaluate('f.sent[14]'),await evaluate('f.sent[15]'));
    assert.equal(await evaluate('JSON.stringify(f.sent[14]).includes("data:image")'),false);
    await evaluate('f.copiedPaths=["/local/picture.jpg","/local/picture.jpg"]');
    await nativePaste();
    await waitFor('!!'+el('.dot-file'));
    assert.equal(await evaluate('document.querySelectorAll(".dot-file").length'),1);
    assert.ok(await evaluate(el('.dot-file')+'.innerText.includes("picture.jpg")'));
    await waitFor(el('.dot-file img')+'?.naturalWidth===72');
    await evaluate('f.copiedPaths=["/local/too-large.png"]');
    await nativePaste();
    await waitFor(el('.dot-alert')+'?.innerText.includes("10 MB")');
    await enter({});
    assert.equal(await evaluate('f.sent.length'),16);
    await click('.dot-file:last-child button');
    await evaluate('f.picture=""');
    await enter({});
    await waitFor('f.sent.length===17');
    assert.equal(await evaluate('f.staged.at(-1).name'),'picture.jpg');
    assert.equal(await evaluate('f.staged.at(-1).data'),await evaluate('f.staged.at(-2).data'));
    assert.equal(await evaluate('JSON.stringify(f.sent.at(-1)).includes("/local/")'),false);
    // The OS drag event travels via the workbench, not the textarea's drop handler.
    await evaluate('f.drag("enter")');
    await waitFor('document.body.innerText.includes("松开将文件添加到 Dot 草稿")');
    await evaluate('f.drag("drop")');
    await waitFor(el('.dot-file')+'?.innerText.includes("核对表.csv")');
    assert.equal(await evaluate('document.querySelectorAll(".dot-file").length'),1);
    assert.equal(await evaluate('f.sent.length'),17);
    await enter({});
    await waitFor('f.sent.length===18');
    assert.equal(await evaluate('f.sent[17].action.kind'),'subtask');
    assert.deepEqual(await evaluate('f.staged.at(-1)'),{kind:'local',path:'/local/核对表.csv'});
    assert.equal(await evaluate('JSON.stringify(f.sent[17]).includes("/local/")'),false);
    await resize(1100,720);
    await evaluate(`(()=>{
        document.documentElement.dataset.theme='dark';
        f.messages=[]; f.busy=false;
        const link={work_id:'fresh',run_id:'fresh-run'};
        f.works=[{...link,session_id:'fresh-s',title:'Work · 离线部署测试清单.md',status:'running',dot_activity:'task'}];
        f.message('user','这个写的咋样','file-request');
        f.messages.at(-1).attachments=[{name:'离线部署测试清单.md',size_bytes:42}];
        f.message('assistant','','dot-reply-fresh',[link]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="dot-reply-fresh"] .dot-answer')+'?.innerText==="后台执行中…"');
    assert.equal(await evaluate('!!'+el('[data-dot-id="dot-reply-fresh"] :is(.dot-work,.dot-activity,.dot-quote,.dot-chat-note)')),false);
    await settle();
    await screenshot('dot-quiet-start.png');

    // Independent Work uses the same chat bubbles. Once another topic
    // intervenes a tiny source line disambiguates a late update.
    await evaluate(`(()=>{
        f.messages=[];
        const link=f.pelican={work_id:'pelican',run_id:'pelican-run'};
        f.works=[{...link,session_id:'pelican-s',title:'Work · 鹈鹕骑单车动画',status:'running',steps:16,
            work_model:{name:'deepseek-flash',platform:'本地',effort:'max',source:'dot'}}];
        f.message('user','给我做一个鹈鹕骑单车的 HTML 动画','pelican-user');
        f.message('assistant','','dot-reply-pelican',[link]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="dot-reply-pelican"] .dot-answer')+'?.innerText==="后台执行中…"');
    const simpleThread=async()=>assert.equal(await evaluate('!!'+el('.dot-thread :is(.dot-work,.dot-progress,.dot-activity,.work-add,[data-work])')),false);
    await simpleThread();
    await evaluate(`(()=>{
        const stage={...f.pelican,finding_kind:'milestone'};
        f.message('assistant','单文件已写好，脚本语法检查通过。','dot-progress-pelican-run-3',[stage]);
        f.message('assistant','桌面画面正常，正在检查手机显示。','dot-progress-pelican-run-7',[stage]);
        f.message('user','我还能接着和你聊吗？','interleaved-user');
        f.message('assistant','可以，动画还在后台做。','interleaved-reply');
        f.message('assistant','桌面和手机画面都检查过了，接下来验证暂停功能。','dot-progress-pelican-run-16',[stage]);
        return f.event('dot_sync');
    })()`);
    const newest='[data-dot-id="dot-progress-pelican-run-16"]';
    await waitFor(el(newest+' .dot-answer')+'?.innerText.includes("暂停功能")');
    assert.equal(await evaluate(el(newest+' .dot-source')+'.innerText'),'↳ 鹈鹕骑单车动画');
    assert.equal(await evaluate('!!'+el('[data-dot-id="dot-reply-pelican"],[data-dot-id="dot-progress-pelican-run-7"]')),false);
    await simpleThread();
    await settle();
    await screenshot('dot-progress-chat.png');
    await click('.dot-tray');
    const job='.work-drawer [data-work="pelican"]';
    await click(job+' .work-summary');
    await waitFor('document.querySelectorAll(".work-detail .work-finding").length===3');
    assert.deepEqual(await evaluate('f.expanded'),{work_id:'pelican',run_id:'pelican-run'});
    assert.ok(await evaluate(el(job+' .work-finding')+'.innerText.includes("暂停功能")'));
    assert.ok(await evaluate(el(job+' .work-detail-head')+'.innerText.includes("16 步")'));
    await settle();
    await screenshot('dot-progress-drawer.png');
    await click(job+' .work-summary');
    await waitFor('!'+el(job+' .work-detail'));
    await click('.dot-tray');
    await evaluate(`(()=>{
        f.works[0].status='failed';
        f.works[0].reason='模型指令恢复已用完 2 次尝试。收到 DSML 工具调用标签。';
        f.message('assistant',f.works[0].reason,'work-report-pelican',[f.pelican]);
        f.messages.at(-1).report_preview='模型返回的操作指令格式有误，任务中断了。';
        return f.event();
    })()`);
    const stopped='[data-dot-id="work-report-pelican"]';
    await waitFor(el(stopped+' .dot-answer')+'?.innerText.includes("中断")');
    assert.equal(await evaluate('!!'+el(newest)),false);
    assert.equal(await evaluate(el('.dot-thread')+'.innerText.includes("DSML")'),false);
    await click(stopped+' .report-more');
    await waitFor(el(stopped+' .dot-answer')+'?.innerText.includes("DSML")');
    await simpleThread();
    // Full Markdown survives compact previews. Expanding it anchors the
    // beginning of the reply instead of jumping to the end of the report.
    await evaluate(`(()=>{
        f.messages=[];
        const link={work_id:'retry',run_id:'retry-run'};
        f.works=[{...link,session_id:'retry-s',title:'Work · 离线消息重试',status:'succeeded',dot_activity:'task'}];
        f.message('user','帮我看看手机断线重连时消息会不会发两次。','retry-user');
        f.message('assistant','','dot-reply-retry',[link]);
        f.message('assistant','复现了。断线后重试会生成新编号，服务器会把它当成两条消息。','dot-progress-retry-run-4',[{...link,finding_kind:'breakthrough'}]);
        f.message('user','好，接着修吧。','retry-go');
        f.message('assistant','已经修好了。'+String.fromCharCode(10,10)+'详细测试过程。'.repeat(1200),'work-report-retry',[link]);
        f.messages.at(-1).report_preview='修好了。重连时会复用原来的消息编号，模拟断网测试只发出了一条。还没在真机上验证。';
        return f.event();
    })()`);
    const completed='[data-dot-id="work-report-retry"]';
    await waitFor(el(completed+' .dot-answer')+'?.innerText.includes("真机")');
    await simpleThread();
    assert.equal(await evaluate(el('.dot-thread')+'.innerText.includes("详细测试过程")'),false);
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread .dot-answer").length'),2);
    await frame();
    await settle();
    await screenshot('dot-brief-result.png');
    await click(completed+' .report-more');
    await waitFor(el(completed+' .dot-answer')+'?.innerText.includes("详细测试过程")');
    await frame();
    assert.ok(await evaluate(el(completed+' .dot-answer')+'.getBoundingClientRect().top>='+el('.dot-scroll')+'.getBoundingClientRect().top-2'));
    await click(completed+' .report-more');
    await waitFor(el(completed+' .dot-answer')+'?.innerText.includes("真机")');
    assert.equal(await evaluate('f.sent.length'),18,'viewing updates never sends a new model prompt');

    // Search gets one status line. A different job with the same title and
    // a different attempt must never claim it, even on a later refresh.
    await evaluate(`(()=>{
        f.messages=[];
        const link={work_id:'weather',run_id:'weather-run'};
        f.weather={...link,session_id:'weather-s',title:'Work · 太原今日天气',dot_activity:'search',status:'queued',
            work_model:{name:'deepseek-flash',platform:'本地',effort:'max',source:'dot'}};
        f.works=[f.weather,{...f.work,questions:[],status:'succeeded'}];
        f.message('user','帮我查查太原今天的天气','weather-user');
        f.message('assistant','','dot-reply-weather',[link]);
        return f.event();
    })()`);
    const line='[data-dot-id="dot-reply-weather"] .dot-answer';
    const sidebar='[data-reference-session="weather-s"]';
    await waitFor(el(line)+'?.innerText==="已在后台排队。"');
    await evaluate('f.weather.status="running";f.event("work_started","weather-s")');
    await waitFor(el(line)+'?.innerText.includes("我正在搜索「太原今日天气」")');
    assert.equal(await evaluate('!!'+el('.dot-thread :is(.dot-work,.dot-activity,.work-add)')),false);
    assert.equal(await evaluate('!!'+el(sidebar)),false);
    await settle();
    await screenshot('dot-search-running.png');
    await click('.dot-tray');
    await waitFor('!!'+el('.work-drawer [data-work="weather"] .work-add'));
    assert.equal(await evaluate(el('.work-drawer [data-work="weather"] .work-model')+'.innerText'),'Dot 选择 · deepseek-flash · max');
    assert.ok(await evaluate(el('.work-drawer [data-work="weather"] .work-summary')+'.title.includes("max · 本地")'));
    assert.equal(await evaluate('!!'+el('.work-drawer [data-work="w"]')),false);
    await settle();
    await screenshot('dot-subtasks.png');
    await click('.tray-groups button:last-child');
    await waitFor('!!'+el('.work-drawer [data-work="w"]'));
    assert.equal(await evaluate('!!'+el('.work-drawer [data-work="weather"]')),false);
    await click('.tray-groups button:first-child');
    await click('.work-drawer [data-work="weather"] .work-summary');
    await click('.work-drawer [data-work="weather"] .work-open');
    await waitFor('!!'+el('[data-session-composer="weather-s"]'));
    await evaluate('window.dispatchEvent(new Event("focus"))');
    await frame();
    assert.equal(await evaluate('!!'+el(sidebar)),false,'opening a subtask never pins it to Tasks');
    await click('.dot-entry');
    await evaluate(`(()=>{
        const link={work_id:'weather',run_id:'weather-run',finding_kind:'milestone'};
        f.message('assistant','找到了预报','dot-progress-weather-run-1',[link]);
        f.message('assistant','正在核对更新时间','dot-progress-weather-run-2',[link]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="dot-progress-weather-run-2"] .dot-answer')+'?.innerText.includes("正在核对更新时间")');
    assert.equal(await evaluate('!!'+el(line)),false);
    assert.equal(await evaluate('!!'+el('.dot-thread .dot-progress')),false);
    assert.equal(await evaluate(el('.dot-thread')+'.innerText.includes("找到了预报")'),false);
    await evaluate(`(()=>{
        f.weather.status='succeeded';
        const text=[f.weather.title+'  ·  已完成','','示例预报显示，太原今天晴，出门带件外套。'];
        f.message('assistant',text.join(String.fromCharCode(10)),'work-report-weather',[{work_id:'weather',run_id:'weather-run'}]);
        return f.event();
    })()`);
    const weatherReport='[data-dot-id="work-report-weather"] .dot-answer';
    await waitFor('!!'+el(weatherReport));
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread .dot-activity").length'),0);
    assert.equal(await evaluate('document.querySelectorAll(".dot-thread .dot-answer").length'),1);
    assert.equal(await evaluate(el('.dot-thread .dot-answer')+'.innerText'),'示例预报显示，太原今天晴，出门带件外套。');
    assert.equal(await evaluate('!!'+el('.dot-thread .dot-work')),false);
    await settle();
    await screenshot('dot-search-finished.png');
    await evaluate(`(()=>{
        f.second={...f.weather,session_id:"weather-b",work_id:"b",run_id:"b-run",status:"running"};
        f.works.push(f.second);
        f.message('assistant','','dot-reply-second',[{work_id:"b",run_id:"b-run"}]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="dot-reply-second"] .dot-answer')+'?.innerText.includes("我正在搜索")');
    await evaluate(`(()=>{
        f.message('assistant','来源暂时不可用','dot-progress-b-run-3',[{work_id:'b',run_id:'b-run',finding_kind:'warning'}]);
        return f.event();
    })()`);
    await waitFor(el('[data-dot-id="dot-progress-b-run-3"] .dot-answer')+'?.innerText.includes("来源暂时不可用")');
    await evaluate('f.second.status="failed";f.event("failed","weather-b")');
    await waitFor(el('[data-dot-id="dot-reply-second"] .dot-answer')+'?.innerText.includes("未完成")');
    assert.ok(await evaluate(el(weatherReport)+'.innerText.includes("晴")'));
    await resize(390,820);
    await click('.dot-tray');
    await waitFor('!!'+el('.work-drawer [data-work="weather"] .continue-work'));
    await click('.work-drawer [data-work="weather"] .work-summary');
    await waitFor('document.querySelectorAll(".work-detail .work-finding").length===2');
    assert.ok(await evaluate(el('.work-detail .work-finding')+'.innerText.includes("正在核对更新时间")'));
    assert.equal(await evaluate(el('.work-detail')+'.innerText.includes("来源暂时不可用")'),false);
    await settle();
    await screenshot('dot-subtasks-mobile.png');
    assert.ok(await evaluate(el('.work-drawer')+'.scrollWidth<='+el('.work-drawer')+'.clientWidth'));
    await click('.work-drawer [data-work="weather"] .work-promote');
    await waitFor('!!'+el('.work-drawer [data-work="weather"]')+' && !'+el('.work-drawer [data-work="weather"] .work-promote'));
    assert.equal(await evaluate('!!'+el('.dot-thread [data-work="weather"]')),false);
    assert.ok(await evaluate(el(weatherReport)+'.innerText.includes("晴")'));
    await resize(1100,720);
    await waitFor('!!'+el(sidebar));
    await waitFor('!!'+el('.task-list .task-row:first-child'+sidebar));
    assert.equal(await evaluate('!!'+el(line)),false);
    assert.equal(await evaluate('f.sent.length'),18,'promotion must not dispatch another run');
    assert.equal(await evaluate('f.promoted[0].run_id'),'weather-run');

    // Late results follow their actual attempts, not the order of the questions.
    await evaluate(`(()=>{
        const refs=['a1','a2'].map(id=>({work_id:id,run_id:'run-'+id}));
        for(const ref of refs){
            f.works.push({...f.second,...ref,session_id:'s-'+ref.work_id,status:'succeeded'});
            f.message('assistant','','dot-reply-'+ref.work_id,[ref]);
        }
        for(const ref of refs.reverse()) f.message('assistant','结果-'+ref.work_id,'work-report-'+ref.work_id,[ref]);
        for(let n=0;n<33;n++) f.works.push({...f.second,archived:true,work_id:'old-'+n,run_id:'r-'+n,session_id:'s-'+n});
        return f.event();
    })()`);
    for (const id of ['a1','a2']) {
        const result = '[data-dot-id="work-report-'+id+'"]';
        await waitFor('!!'+el(result+' .dot-answer'));
        assert.equal(await evaluate(el(result+' .dot-answer')+'.innerText'),'结果-'+id);
        assert.equal(await evaluate('!!'+el('[data-dot-id="dot-reply-'+id+'"]')),false);
    }
    await click('.tray-groups button:first-child');
    await waitFor('!!'+el('.tray-more'));
    assert.equal(await evaluate('!!'+el('.work-drawer [data-work="old-32"]')),false);
    await click('.tray-more');
    await waitFor('!!'+el('.work-drawer [data-work="old-32"]'));
    assert.equal(await evaluate('!!'+el('.tray-more')),false);
    await click('.compare-toggle');
    await click('.work-drawer [data-work="old-32"] .compare-check');
    await click('.tray-groups button:last-child');
    await waitFor('f.linked.includes("old-32")');
    await click('.work-drawer [data-work="weather"] .compare-check');
    await waitFor(el('.dot-compare button')+'?.disabled===false');
    await click('.dot-compare button');
    await enter({});
    await waitFor('f.sent.length===19');
    assert.deepEqual(await evaluate('f.sent[18].options.compare'),[
        {work_id:'old-32',run_id:'r-32'},{work_id:'weather',run_id:'weather-run'}]);
    await evaluate('f.reply("对比完成")');
    await resize(385,730);
    await click('.dot-id');
    await click(settings);
    await click('.models-controls div button:last-child');
    await waitFor('document.querySelectorAll(".models-row").length===2');
    await click('.models-controls .pause');
    await waitFor(el('.models-intro')+'?.innerText.includes("已暂停")');
    await settle();
    assert.ok(await evaluate(el('.model-settings')+'.scrollWidth <= '+el('.model-settings')+'.clientWidth'));
    await screenshot('dot-models-mobile.png');
    await click('.models-head button:last-child');
    await fill('暂停时用 Agent 的配置');
    await enter({});
    await waitFor('f.sent.length===20');
    assert.equal(await evaluate('f.sent[19].workMode'),'agent');
    await click('.dot-id');
    await click(settings);
    await waitFor(el(check('m'))+'?.checked');
    await click('.models-controls .pause');
    await click(check('m'));
    await click(check('custom'));
    await click('.models-head button:first-child');
    await waitFor(el(settings)+'?.innerText.includes("跟随 Agent")');
    assert.ok(await evaluate('f.models.every(m=>!m.selected.length)'));
});
console.log('PASS: Dot navigation, motion, handoff, models, attachments, retries, chat updates, compact reports, drawer details, comparison, delegated decisions and promotion');
