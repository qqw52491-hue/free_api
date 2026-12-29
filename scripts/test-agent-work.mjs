// Real AgentView, tab navigation, human form and composer. IPC only is simulated.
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
const now=new Date().toISOString();
const sessions=['source','work-a','work-b','work-c'].map((id,i)=>({
    id,title:['今天的计划','Work · 汇总项目进度','Work · 检查文档','Work · 跑项目测试'][i],
    created_at:now,updated_at:now,model_id:'m',message_count:1,project_id:null,
}));
const notice=(index,status,event_id)=>({work_id:'id-'+index,session_id:sessions[index].id,title:sessions[index].title,
    status,event_id,run_id:'run-'+index});
window.fixture={queued:true,saved:false,pending:[],dismissed:[],messages:[],reports:[],answers:[],goals:[],notify:async()=>{
    fixture.pending=[notice(1,'waiting_human','run-1:wait:wait-1'),notice(2,'succeeded','run-2:succeeded')];
    await emit("channel-session-event",{kind:"waiting_human",session_id:"work-a"});
}};
fixture.startQueued=async()=>{
    fixture.queued=false;
    await emit("channel-session-event",{kind:"work_started",session_id:"work-c"});
};
fixture.notifyReport=()=>emit("channel-session-event",{kind:"message",session_id:"source"});
fixture.workDone=()=>emit("channel-run-done",{status:"done",session_id:"work-c",run_id:"run-3"});
fixture.notifySaved=()=>emit("channel-session-event",{kind:"start",session_id:"work-b"});
mockIPC((cmd,args)=>{
    switch(cmd) {
        case 'get_sessions':return sessions;
        case 'get_messages':return args.sessionId==='source' ? [...fixture.reports] : [];
        case 'submit_agent_message':
            fixture.messages.push(args);
            if (args.message==='测试投递失败') throw Error("任务刚刚结束");
            return {ok:true,id:'inbox-'+args.messageId};
        case 'get_all_models_with_platform':return [{id:'m',name:'m',display_name:'本地测试',platform_name:'mock'}];
        case 'get_agent_checkpoint':return null;
        case 'control_child_task':return {tasks:[]};
        case 'agent_work_notices':return fixture.pending;
        case 'dismiss_agent_work_notice':
            fixture.dismissed.push(args);
            fixture.pending=fixture.pending.filter(n=>n.event_id!==args.eventId || n.work_id!==args.workId);
            return;
        case 'get_agent_execution_snapshot':
            if (args.sessionId==='work-c') return {active:{
                run_id:'run-3',goal:'跑项目测试',started_at:now,work_queued:fixture.queued
            }};
            if (args.sessionId==='work-b' && fixture.saved) return {active:null,waiting_checkpoint:{
                version:8,user_goal:'检查文档',last_error:'文档用什么语言？',form:{kind:'text',title:'文档用什么语言？'}
            }};
            return args.sessionId==='work-a'&&!fixture.answers.length ? {active:{
                run_id:'run-1',goal:'请确认后汇总',started_at:now,
                wait_id:'wait-1',question:'按什么时间段汇总？',form:{kind:'text',title:'按什么时间段汇总？'},
            }}:{active:null};
        case 'send_human_intervention': fixture.answers.push(args);return {id:'reply-1'};
        case 'run_agent_main_loop':fixture.goals.push(args);return new Promise(()=>{});
        default:return [];
    }
},{shouldMockEvents:true});
createApp(AgentView).mount('#app');
`;

await withAgentBrowser({entry},async({call,evaluate,waitFor,screenshot})=>{
    await call('Emulation.setDeviceMetricsOverride',{width:1360,height:820,deviceScaleFactor:1,mobile:false});
    const el=s=>'document.querySelector('+JSON.stringify(s)+')';
    const click=async s=>{await waitFor('!!'+el(s),s);await evaluate(el(s)+'.click()');};
    const fill=(s,text)=>evaluate(`(()=>{const n=${el(s)};n.value=${JSON.stringify(text)};n.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    const source='[data-session-composer="source"] textarea';
    const target='[data-session-composer="work-a"]';
    await click('[data-reference-session="source"]');
    await waitFor('!!'+el(source));
    await fill(source,'顺便帮我看看下周的计划');
    await evaluate('fixture.notify()');
    await waitFor(el('.work-notice')+'?.textContent.includes("去回答")');
    assert.equal(await evaluate(el(source)+'.value'),'顺便帮我看看下周的计划');
    const capture=async name=>{
        if (!process.env.AGENT_UI_SCREENSHOT_DIR) return;
        await evaluate("Promise.all(document.getAnimations().filter(a=>a.effect?.getComputedTiming().endTime<1000).map(a=>a.finished.catch(()=>{})))");
        await screenshot(name);
    };
    await capture('work-notification.png');
    await click('.work-next');
    assert.ok((await evaluate(el('.work-title')+'.textContent')).includes('检查文档'));
    await click('.work-dismiss');
    await waitFor(el('.work-state')+'?.textContent.includes("等你回答")');
    await click('.work-open');
    await waitFor('!!'+el(target+' [title="回答当前请求"]'));
    assert.equal(await evaluate('fixture.answers.length+fixture.goals.length'),0);
    assert.deepEqual(await evaluate('fixture.dismissed'),[
        {workId:'id-2',eventId:'run-2:succeeded'},{workId:'id-1',eventId:'run-1:wait:wait-1'}]);
    await capture('work-question.png');
    await fill(target+' textarea','按月份汇总');
    await click(target+' [title="回答当前请求"]');
    await waitFor('fixture.answers.length === 1');
    assert.deepEqual(await evaluate('fixture.answers[0]'),
        {sessionId:'work-a',runId:'run-1',waitId:'wait-1',message:'按月份汇总'});
    assert.equal(await evaluate('fixture.goals.length'),0);
    await click('[data-reference-session="source"]');
    assert.equal(await evaluate(el(source)+'.value'),'顺便帮我看看下周的计划');
    assert.equal(await evaluate('!!'+el('.work-notice')),false);
    await evaluate(`(async()=>{
        fixture.reports.push({id:'work-report-r1',session_id:'source',role:'assistant',
            created_at:new Date().toISOString(),content:'Work · 汇总项目进度  ·  已完成\\n\\n已按月份汇总。'});
        await fixture.notifyReport();
    })()`);
    await waitFor('!!'+el('[data-tl="work-report-r1"]'));
    assert.equal(await evaluate(el(source)+'.value'),'顺便帮我看看下周的计划');
    await capture('work-report.png');

    await click('[data-reference-session="work-c"]');
    await waitFor('document.body.innerText.includes("工作区空闲后将自动开始")');
    assert.ok(await evaluate('document.body.innerText.includes("排队中")'));
    await capture('work-queued.png');
    await evaluate('fixture.startQueued()');
    await waitFor('!document.body.innerText.includes("工作区空闲后将自动开始")');
    const current='[data-session-composer="work-c"] ';
    const mode=el(current+'[data-submit-mode]');
    await waitFor(mode+'?.dataset.submitMode==="message"');
    for (const action of ['queue','interrupt','message']) {
        await click(current+'[data-submit-mode]');
        if (action==='queue') await capture('work-send-modes.png');
        await click(current+'[data-send-mode="'+action+'"]');
        await waitFor(mode+'?.dataset.submitMode==="'+action+'"');
    }
    const enter=options=>evaluate(`${el(current+'textarea')}.dispatchEvent(new KeyboardEvent('keydown',
        {key:'Enter',bubbles:true,cancelable:true,...${JSON.stringify(options)}}))`);
    await fill(current+'textarea','先跑已有用例');
    assert.equal(await enter({isComposing:true}), true);
    assert.equal(await enter({shiftKey:true}), true);
    assert.equal(await evaluate('fixture.messages.length'),0);
    assert.equal(await enter({}), false);
    await fill(current+'textarea','再看看手机端');
    await click(current+'.submit-control');
    await waitFor('fixture.messages.length === 2');
    assert.deepEqual(await evaluate('fixture.messages.map(m=>[m.sessionId,m.runId,m.message])'),
        [['work-c','run-3','先跑已有用例'],['work-c','run-3','再看看手机端']]);
    await waitFor('document.querySelectorAll(\'[data-tl^="inbox-"]\').length===2');
    await capture('work-messages.png');
    await fill(current+'textarea','测试投递失败');
    await click(current+'.submit-control');
    await waitFor(el(current+'textarea')+'.value==="测试投递失败"');
    assert.equal(await evaluate('fixture.answers.length'),1);
    assert.equal(await evaluate('fixture.goals.length'),0);
    // A saved wait follows a different path. Returning to its conversation
    // must neither answer it nor start a fresh task.
    await evaluate(`(async()=>{
        fixture.saved=true;
        fixture.pending=[{work_id:'id-2',session_id:'work-b',title:'Work · 检查文档',
            status:'waiting_human',event_id:'run-2:saved:8',saved_wait:true}];
        await fixture.notifySaved();
    })()`);
    await click('.work-open');
    const saved='[data-session-composer="work-b"]';
    await waitFor('!!'+el(saved+' [title="回答当前请求"]'));
    assert.equal(await evaluate('fixture.goals.length'),0);
    await fill(saved+' textarea','使用中文');
    await click(saved+' [title="回答当前请求"]');
    await waitFor('fixture.goals.length === 1');
    assert.deepEqual(await evaluate('fixture.goals.map(g=>[g.sessionId,g.taskStartMode,g.waitingCheckpointVersion,g.goal])'),
        [['work-b','resume',8,'使用中文']]);
    assert.equal(await evaluate('fixture.answers.length'),1);
    await click('[data-reference-session="work-c"]');
    await waitFor('!!'+el(current+'textarea'));
    await fill(current+'textarea','这个排在下一轮');
    assert.equal(await enter({altKey:true}),false);
    await waitFor('!!'+el(current+'.queue-pill'));
    assert.equal(await evaluate('fixture.goals.length'),1);
    await fill(current+'textarea','我还在打字');
    await evaluate('fixture.workDone()');
    await waitFor('fixture.goals.length===2');
    assert.equal(await evaluate('fixture.goals[1].goal'),'这个排在下一轮');
    assert.equal(await evaluate(el(current+'textarea')+'.value'),'我还在打字');
});
console.log('Work notifications, foreground draft and scoped human reply passed.');
