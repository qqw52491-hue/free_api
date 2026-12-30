// Exercise the actual child card across consecutive waits in one running child.
import assert from 'node:assert/strict';
import { withAgentBrowser } from './agent-browser-fixture.mjs';

const entry = `
import { createApp } from 'vue';
import { mockIPC } from '@tauri-apps/api/mocks';
import AgentDelegatedTasks from '/src/components/agent/AgentDelegatedTasks.vue';
const f = window.f = {
    answers: [], reads: 0,
    task: { child_run_id: 'child', execution_status: 'running', execution_ended: false },
    show(wait_id, form) {
        this.task.human_request = {wait_id, form, message: wait_id || '缺少编号'};
        window.dispatchEvent(new CustomEvent('agent:child-task-progress',
            {detail:{sessionId:'work',childRunId:'child'}}));
    }
};
mockIPC(async(cmd, {action,params,sessionId})=>{
    if(cmd!=='control_child_task') return [];
    if(action==='list') {
        f.reads++;
        return {tasks:[structuredClone(f.task)]};
    }
    if(action==='answer') {
        f.answers.push({sessionId,...params});
        if(!params.wait_id || f.task.human_request?.wait_id!==params.wait_id)
            throw Error('此人工问题已处理或已更换，回答未提交');
        if(f.hold) await new Promise(resolve=>f.release=resolve);
        if(f.task.human_request?.wait_id===params.wait_id) delete f.task.human_request;
        return {answer_sent:true};
    }
    throw Error('Unexpected child action '+action);
});
f.show('A');
createApp(AgentDelegatedTasks, {sessionId:'work',active:true}).mount('#app');
`;

await withAgentBrowser({entry},async({evaluate,waitFor})=>{
    const el=s=>'document.querySelector('+JSON.stringify(s)+')';
    const click=async s=>{await waitFor('!!'+el(s));await evaluate(el(s)+'.click()');};
    const type=async(s,text)=>evaluate(`(()=>{const e=${el(s)};e.value=${JSON.stringify(text)};e.dispatchEvent(new Event("input",{bubbles:true}))})()`);
    const title=el('.intervention-title');
    const show=async(id,form)=>{
        await evaluate('f.show('+JSON.stringify(id)+','+JSON.stringify(form)+')');
        await waitFor(title+'?.textContent==='+JSON.stringify(id));
    };
    const textarea='.intervention-textarea';
    const submit='.submit-intervention-btn';
    await waitFor(title+'?.textContent==="A"');
    await type(textarea,'仅回答 A');
    await evaluate('f.show("A")');
    await waitFor('f.reads>=2');
    assert.equal(await evaluate(el(textarea)+'.value'),'仅回答 A','polls preserve the same draft');
    await show('B');
    assert.equal(await evaluate(el(textarea)+'.value'),'','a different wait cannot inherit a draft');
    await type(textarea,'仅回答 B');
    // Simulate Dot answering before the next desktop event reaches the card.
    await evaluate('f.task.human_request.wait_id="C"; f.task.human_request.message="C"');
    await click(submit);
    await waitFor(el('.error-notice')+'?.innerText.includes("回答未提交")');
    assert.deepEqual(await evaluate('f.answers[0]'),{sessionId:'work',child_run_id:'child',wait_id:'B',message:'仅回答 B'});
    const options=[{id:'a',label:'本地'},{id:'b',label:'云端'}];
    await show('choice-1',{kind:'single_select',options});
    await click('.option-item:last-child');
    assert.equal(await evaluate(el('.option-item.selected')+'.innerText'),'云端');
    await show('choice-2',{kind:'single_select',options});
    assert.equal(await evaluate(el('.option-item.selected')+'.innerText'),'本地');
    await click('.dock-header');
    await show('next',{kind:'multi_select',options});
    await click('.option-item:last-child');
    await evaluate('f.hold=true; document.querySelector(".submit-intervention-btn").click(); document.querySelector(".submit-intervention-btn").click()');
    await waitFor('!!f.release');
    await show('approval',{kind:'plan_approval',description:'计划说明'});
    await evaluate('f.hold=false; f.release()');
    await waitFor('!'+el('.approve-btn')+'?.disabled');
    assert.equal(await evaluate('f.answers.length'),2,'one answer for the selected wait');
    assert.equal(await evaluate('f.answers[1].wait_id'),'next');
    assert.match(await evaluate('f.answers[1].message'),/云端/);
    await click('.approve-btn');
    await waitFor('!'+title);
    assert.equal(await evaluate('f.answers[2].wait_id'),'approval');
    assert.match(await evaluate('f.answers[2].message'),/<!--plan-decision:{"approved":true}-->/);
    for (const [kind,marker] of [
        ['stage_review_arbitration','stage-review-approval'],
        ['manual_final_review_finding','final-review-fixed'],
        ['final_review_takeover','final-review-takeover'],
    ]) {
        await show(kind,{kind,request_id:'decision-id'});
        await click('.approve-btn');
        await waitFor('!'+title);
        assert.equal(await evaluate('f.answers.at(-1).wait_id'),kind);
        assert.ok((await evaluate('f.answers.at(-1).message')).includes('<!--'+marker+':decision-id-->'));
    }
    await evaluate('f.show(null)');
    await waitFor(el('.subagent-detail')+'?.innerText.includes("问题编号")');
    assert.equal(await evaluate('!!'+el('.human-intervention-card')),false);
});
console.log('PASS: child answer wait identity, drafts, choices, duplicate clicks and approval markers');
