import assert from "node:assert/strict";
import { withAgentBrowser } from "./agent-browser-fixture.mjs";

const html = `<!doctype html><html lang="zh"><head><title>目录</title></head><body>
<a href="#_2"><b>二、硬件配置</b></a><div style="height:1200px"></div>
<h2 id="_2">硬件配置</h2><div style="height:900px"></div>
<script>
let clicked = 0;
document.querySelector("a").onclick = () => clicked++;
window.addEventListener("load", () => requestAnimationFrame(() => {
  const a = document.querySelector("a");
  const proceeded = a.querySelector("b").dispatchEvent(new MouseEvent("click", {bubbles:true,cancelable:true}));
  requestAnimationFrame(() => parent.postMessage({page:location.href, clicked, proceeded,
    height:window.innerHeight,y:window.scrollY,offset:document.querySelector("h2").getBoundingClientRect().top}, "*"));
}));
</script></body></html>`;
const md = [
  "[跳转](./report.md#%E6%B5%8B%E8%AF%95-1)", "[不存在](#elsewhere)", "[百分号](#100%)",
  "示例代码 `<div>`", "## 测试", "段落\n\n".repeat(20),
  "![图](charts/a%20b.png)", "参见 ![同图](charts/a%20b.png) 如上。", "## 测试",
  "正文\n\n".repeat(25), "## 100%", "结束\n\n".repeat(30)
].join("\n\n");
const entry = `
import {createApp,h,ref} from 'vue';
import {mockIPC} from '@tauri-apps/api/mocks';
import Canvas from '/src/components/agent/InspectorCanvasPreview.vue';
import {useGlobalLinkInterceptor} from '/src/composables/useGlobalLinkInterceptor.ts';
window.reads=[];
mockIPC((cmd,args)=>{
  if(cmd!=='read_artifact_preview_image')throw new Error(cmd);
  window.reads.push(args);
  return Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='),c=>c.charCodeAt(0)).buffer;
});
window.addEventListener('message',e=>{if(e.data?.page)window.jumped=e.data;});
const current=ref('html');
window.report=id=>current.value=id;
createApp({setup(){
  useGlobalLinkInterceptor();
  return ()=>h(Canvas, {tabKey:current.value,content: current.value==='html' ? ${JSON.stringify(html)} :
    {format:'md',artifactId:current.value,localPath:'/documents/report.md',text:${JSON.stringify(md)}}});
}}).mount('#app');
const other=document.createElement('div');
other.id='other';other.style.cssText='overflow:auto;height:110px';
other.innerHTML='<div style="height:900px"></div><h2 id="elsewhere">other</h2>';
document.body.prepend(other);
`;
const style = '#app{display:flex;height:390px}*{box-sizing:border-box}';
await withAgentBrowser({ entry, style }, async ({evaluate,waitFor}) => {
    await waitFor("!!window.jumped", "sandboxed report jump");
    const jump = await evaluate("window.jumped");
    assert.equal(jump.page,"about:srcdoc");
    assert.equal(jump.clicked,1);
    assert.equal(jump.proceeded,false);
    assert(Math.abs(jump.offset)<2,JSON.stringify(jump));
    assert.equal(await evaluate("document.querySelector('iframe').sandbox.contains('allow-same-origin')"),false);
    await evaluate("report('report-1')");
    await waitFor('document.querySelectorAll(".canvas-scroll-content img[src^=blob]").length===2', 'gallery and inline image');
    assert.deepEqual(await evaluate("reads"),[{artifactId:"report-1",relative:"charts/a b.png"}]);
    await evaluate(`window.pane=document.querySelector('.canvas-scroll-content');
        window.jump=i=>pane.querySelectorAll('a')[i].click();window.offset=i=>pane.querySelectorAll('h2')[i].getBoundingClientRect().top-pane.getBoundingClientRect().top; jump(0)`);
    await waitFor("Math.abs(offset(1)-12)<3", "same document and duplicate heading");
    await evaluate("jump(1);jump(2)");
    await waitFor("Math.abs(offset(2)-12)<3", "literal percent");
    assert.equal(await evaluate('document.querySelector("#other").scrollTop'),0);
    await evaluate("report('report-2')");
    await waitFor("reads.length===2", "same text, different artifact");
    assert.equal(await evaluate("reads.at(-1).artifactId"), "report-2");
});
console.log('PASS: sandbox TOC, Markdown document scope and headings, relative charts and tab isolation');

const panel = `
import {createApp} from 'vue';
import {mockIPC} from '@tauri-apps/api/mocks';
import Panel from '/src/components/AgentPanel.vue';
const time='2026-01-01T01:00:00Z';
const artifacts=['first','second'].map(id=>({artifact_id:id, local_path:'/reports/'+id+'.md', name:id+'.md',format:'md',kind:'document'}));
window.paths=[];
mockIPC((cmd,args)=>{
    if(cmd==='get_session_run_traces')return [{id:'run',goal:'test',status:'succeeded',started_at:time,updated_at:time,
        completed_at:time,completion:{summary:'files',artifacts},steps:[]}];
    if(cmd==='control_child_task')return {tasks:[]};
    if(cmd==='get_agent_checkpoint')return null;
    if(cmd==='read_artifact_by_id'){
        if(args.artifactId==='first'&&!window.finishFirst)return new Promise(resolve=>{window.finishFirst=resolve});
        return '# Same text\\n\\n![Chart](plot.png)';
    }
    if(cmd==='read_artifact_preview_image'){paths.push(args.artifactId);return new ArrayBuffer(0)}
    return [];
},{shouldMockEvents:true});
const app=createApp(Panel,{panelId:'test',allModels:[]});
app.config.warnHandler=()=>{};
app.mount('#app');
window.openReport=i=>document.querySelectorAll('.artifact-card .btn-preview')[i].click();
`;
await withAgentBrowser({entry:panel,style},async({evaluate,waitFor})=>{
    await waitFor("document.querySelectorAll('.artifact-card .btn-preview').length===2",'saved report cards');
    await evaluate('openReport(0)');
    await waitFor('!!window.finishFirst');
    await evaluate('openReport(1)');
    await waitFor('paths.includes("second")','active document identity');
    await evaluate('finishFirst("# Late first report");new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))');
    assert.equal(await evaluate('document.querySelector(".canvas-scroll-content h1").textContent'),'Same text');
    await evaluate('openReport(0)');
    await waitFor('paths.includes("first")','separate tab for identical text');
    assert.equal(await evaluate('document.querySelector(".canvas-scroll-content [data-document-path]").dataset.documentPath'),'/reports/first.md');
});
console.log('PASS: artifact card click order and independent document tabs');
