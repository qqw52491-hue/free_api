// Real session event handling and historical normalization, mocked Tauri I/O.
const assert = require('node:assert/strict');
const path = require('node:path');
const { load, session, emit } = require('./test-agent-task-resume.cjs');
const { computeParseStepFileChanges: files } = load(path.resolve(__dirname, '../src/components/agent/diff/stepFileParser.ts'));
const params = {action:'edit',path:'a.txt',target_content:'old',replacement_content:'new'};
const view = {kind:'tool_results',tool_views:[
    {tool:'local_file',params,success:true,route:'local_file:edit:success',view:{kind:'diff',path:'a.txt',start_line:4}},
    {tool:'local_file',params:{...params,path:'failed.txt'},success:false,route:'local_file:edit:failed'},
]};
const registered = {
    artifact_id: 'art_registered_report', name: '报告.md', format: 'md', kind: 'document',
    size_bytes: 512, canonical_path: '/tmp/existing-session/报告.md', status: 'ready',
};
const registration = {tool:'artifact_manager',params:{action:'register_file',path:'tmp/报告.md'}};
const registeredView = {kind:'registered_artifact',artifact:registered};
const registeredBatch = {kind:'tool_results',tool_views:[
    {tool:'artifact_manager',success:true,view:registeredView},
    {tool:'artifact_manager',success:false,view:{kind:'registered_artifact',artifact:{
        ...registered, artifact_id:'art_failed',
    }}},
]};
const trace = (id, steps, completion = {summary:'已登记'}) => ({
    id, goal:'登记报告', status:'succeeded', started_at:'2026-10-28T02:00:00Z',
    completed_at:'2026-10-28T02:01:00Z', steps, completion,
});
const ledgerRecord = {
    id:registered.artifact_id, session_id:'existing-session', display_name:registered.name,
    canonical_path:registered.canonical_path, format:'md', kind:'document', size_bytes:512,
    status:'ready', origin:'workspace_write',
};

async function checkArtifactCards() {
    const live = await session('failed');
    await emit('channel-run-started', {session_id:'existing-session',run_id:'current',goal:'登记报告'});
    const progress = payload => emit('agent-progress-existing-session', {run_id:'current',...payload});
    progress({type:'step_new',step:{id:0,tool:'pipeline',command:{commands:[registration]}}});
    assert.equal(live.finalArtifacts.value.length, 0);
    await emit('agent-tool-event-existing-session', {
        run_id:'current',event_type:'failed',tool:'pipeline',action:'pipeline',step_id:0,
        result_summary:'批次中后续步骤失败，摘要里没有登记信息',view:registeredBatch,
    });
    progress({type:'step_error',step_id:0,output:'第二个步骤失败'});
    progress({type:'complete',success:true,finish:{summary:'已登记',artifacts:[registered.canonical_path]}});
    assert.deepEqual(live.finalArtifacts.value.map(item => item.artifactId), [registered.artifact_id]);

    const commands = [{tool:'local_file',params:{action:'write',path:'tmp/报告.md'}}, registration];
    const legacyStep = {
        id:0,tool:'pipeline',status:'succeeded',command:{commands},
        output:'\n[Step 1 Result]: {"path":"tmp/报告.md"}\n[Step 2 Result]: ' + JSON.stringify(registered,null,2),
        view,
    };
    let ledgerReads = 0;
    const restored = await session('failed', {
        traces:[
            trace('new', [{id:0,tool:'plan_tree',status:'failed',output:'摘要不含完整回执',view:registeredBatch}]),
            trace('old', [legacyStep]),
            trace('old-missing', [{...legacyStep,output:legacyStep.output.replace(registered.artifact_id, 'art_absent')}]),
            trace('old-wrong-step', [{...legacyStep,command:{commands:[commands[0],{tool:'artifact_manager',action:'read_artifact'}]}}]),
            trace('old-ambiguous', [{...legacyStep,output:legacyStep.output + '\n[Step 2 Result]: ' + JSON.stringify(registered)}]),
            trace('standalone', [{id:0,tool:'artifact_manager',action:'create_document',status:'succeeded',output:JSON.stringify(registered)}]),
            trace('unrelated', []),
        ],
        invoke:{list_session_artifacts:({sessionId}) => {
            assert.equal(sessionId, 'existing-session');
            ledgerReads++;
            return [ledgerRecord, {...ledgerRecord,id:'art_unrelated'}];
        }},
    });
    assert.equal(ledgerReads, 1);
    for (const [id, expected] of [
        ['new', [registered.artifact_id]], ['old', [registered.artifact_id]], ['standalone', [registered.artifact_id]],
        ['old-missing', []], ['old-wrong-step', []], ['old-ambiguous', []], ['unrelated', []],
    ]) {
        assert.deepEqual(restored.historyTurns.value.find(turn => turn.id === id).artifacts.map(item => item.artifactId), expected, id);
    }
    console.log('PASS: artifact receipts reach live and saved cards in the correct run, including legacy pipelines');
}

function checkMultiEdit() {
    const { computeFormatStepOperation: describe } = load(path.resolve(__dirname, '../src/components/agent/diff/toolOperation.ts'));
    const params = {action:'multi_edit',path:'batch.txt',edits:[
        {target_content:'third',replacement_content:''},
        {target_content:'first',replacement_content:'new'},
    ]};
    const view = {kind:'diff',path:params.path,start_line:2,end_line:9,ranges:[
        {index:1,start_line:2,end_line:2}, {index:0,start_line:9,end_line:9},
    ]};
    const step = {id:1, tool:'local_file',action:params.action,params,view,status:'succeeded'};
    const receipt = {tool:'local_file',params,success:true,route:'local_file:multi_edit:success',view};
    const composite = {id:2,tool:'pipeline',status:'failed',view:{kind:'tool_results',tool_views:[receipt]}};
    for (const item of [step,composite]) {
        const [chip] = files(item).chips;
        assert.equal(chip.path,params.path);
        assert.equal(chip.oldContent,'first\n...\nthird');
        assert.equal(chip.additions,1);
        assert.equal(chip.deletions,2);
    }
    assert.equal(describe(step).badgeLabel,'修改');
    assert.deepEqual(describe(step).diffStat,{additions:1,deletions:2});
}

async function main() {
    checkMultiEdit();
    const s = await session('failed');
    await emit('channel-run-started', {session_id:'existing-session',run_id:'current',goal:'edit files'});
    await emit('agent-progress-existing-session', {type:'step_new',step:{id:0,tool:'pipeline',command:{commands:[]}}});
    await emit('agent-progress-existing-session', {type:'step_error',step_id:0,output:'second call failed',view});
    const live = files(s.steps.value[0]);
    assert.equal(live.chips.length,1);
    assert.equal(live.chips[0].path,'a.txt');
    assert.equal(live.chips[0].isIntercepted,false);
    const restored = await session('failed',{traces:[{
        id:'current',goal:'edit files',status:'failed',started_at:'2026-10-28T02:00:00Z',
        updated_at:'2026-10-28T02:01:00Z',steps:[{id:'0-attempt-1',tool:'pipeline',status:'failed',output:'second call failed',view}],
    }]});
    const history = files(restored.historyTurns.value[0].steps[0]);
    assert.equal(history.chips.length,1);
    assert.equal(history.chips[0].newContent,'new');
    console.log('PASS: partial-failure file receipts survive live events and historical reload');
    await checkArtifactCards();
}
main().then(() => process.exit(0), error => { console.error(error); process.exit(1); });
