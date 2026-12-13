// Exercise the real Markdown formatter, including the text used by code-copy buttons.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const root = path.resolve(__dirname, '..');
const file = path.join(root, 'src/components/agent/format.ts');
const compiled = ts.transpileModule(fs.readFileSync(file, 'utf8') + '\nexport { markdownCache };', {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true },
}).outputText;
const m = { exports: {} };
vm.runInThisContext('(function(require,module,exports){' + compiled + '\n})', { filename: file })(id => {
  if (id.endsWith('.css')) return {};
  if (id === '@tauri-apps/api/core') return { convertFileSrc: value => value };
  return require(id);
}, m, m.exports);
const { renderMarkdown, normalizeStreamingMarkdown, markdownCache } = m.exports;

function copiedCode(markdown) {
  const html = renderMarkdown(markdown);
  const match = html.match(/class="code-copy-btn" data-code="([^"]*)"/);
  assert(match, 'the report still renders a copyable code block');
  return decodeURIComponent(match[1]);
}

// Same shape as an audit response in a final report: escaped Markdown inside JSON.
const packet = { code: 0, data: [{ model_output: '## 回复\n\n一段回答\n', detail: 'A\tB' }] };
const json = JSON.stringify(packet, null, 2);
const report = '### 接口返回\n\n```json\n' + json + '\n```\n\n后续说明。';
const copied = copiedCode(report);
assert.equal(copied, json, 'JSON escapes must survive rendering and copying verbatim');
assert.deepEqual(JSON.parse(copied), packet, 'rendered JSON must remain valid and retain the original values');

for (const [lang, code] of [
  ['js', String.raw`const lines = text.split(/\n/); const tab = "\t";`],
  ['python', String.raw`print("first\nsecond\tcolumn")`],
  ['text', String.raw`C:\new\temp\notes.txt`],
  ['diff', String.raw`-const separator = "\t";` + '\n' + String.raw`+const separator = "\n";`],
]) {
  assert.equal(copiedCode('```' + lang + '\n' + code + '\n```'), code, lang + ' code-copy content must be lossless');
}

const inline = String.raw`使用 \n 与 \t；正则写成 ` + '`' + String.raw`/\n\t/` + '`。';
assert.equal(normalizeStreamingMarkdown(inline), inline, 'literal escapes in prose and inline code are not transport encoding');
assert.equal(normalizeStreamingMarkdown('### 标题\n\n第一段。\n\n第二段。'), '### 标题\n\n第一段。\n\n第二段。');
assert(renderMarkdown('### 标题\n\n第一段。\n\n第二段。').includes('<h3'), 'real Markdown line breaks still render normally');
const unfinished = '```js\n' + String.raw`const text = "a\nb";`;
assert.equal(normalizeStreamingMarkdown(unfinished), unfinished + '\n```', 'streaming fence completion must preserve escapes');
assert.equal(copiedCode(unfinished), String.raw`const text = "a\nb";`);
console.log('PASS Markdown escapes: audit JSON, copy fidelity, regex, strings, Windows paths, diff, inline/prose, real newlines, unfinished streaming fences');

// Real report shape: one literal backslash+n following a standalone separator.
// Repair its visual block only; source, code and ordinary escape examples stay intact.
for (const marker of ['---', '-----']) {
  const source = '第一节\n\n' + marker + String.raw`\n` + '\n\n## 第二节\n正文';
  assert.equal((renderMarkdown(source).match(/<hr\b/g) || []).length, 1);
  assert.equal(normalizeStreamingMarkdown(source), source, 'transport data remains untouched');
  assert.equal(copiedCode('```text\n' + marker + String.raw`\n` + '\n```'), marker + String.raw`\n`);
}
for (const source of [String.raw`解释 ---\n 的含义`, '`' + String.raw`---\n` + '`', String.raw`---\\n`, '    ' + String.raw`---\n`]) {
  assert(!renderMarkdown(source).includes('<hr'), 'only a standalone non-code separator is repaired');
}
console.log('PASS standalone escaped separators: visible hr, raw source unchanged, code/inline/prose/indent/double escapes preserved');

markdownCache.clear();
const stableMarkdown = '## 已交付\n\n历史正文。';
const stableHtml = renderMarkdown(stableMarkdown);
const streamedMarkdown = '## 正在生成\n\n| 项目 | 状态 |\n| --- | --- |\n| 测试 | ✅ |\n\n```js\nconst text = "a\\nb";\n```\n\n$E=mc^2$';
for (let length = 1; length <= streamedMarkdown.length; length++) {
  renderMarkdown(streamedMarkdown.slice(0, length), { cache: false });
}
assert.deepEqual([...markdownCache.keys()], [stableMarkdown], 'streaming prefixes must not accumulate or displace stable entries');
assert.equal(renderMarkdown(stableMarkdown, { cache: false }), stableHtml);
const previewHtml = renderMarkdown(streamedMarkdown, { cache: false });
assert.equal(renderMarkdown(streamedMarkdown), previewHtml, 'bypassing the cache preserves the formatted HTML');
assert.equal(markdownCache.get(streamedMarkdown), previewHtml, 'the published message can still be cached');
console.log('PASS streamed Markdown bypasses the formatter cache and preserves the final HTML');

// Real GFM renderer, cached and streaming paths. Keep the scroll region local to the table.
const wideTable = [
  '| 步骤 | 操作 | 检查内容 | 运行结果 | 说明 | 状态 |',
  '| --- | --- | --- | --- | --- | ---: |',
  '| 1 | 配置检查 | 核对开发服务监听地址 | 成功 | `' + 'long-path/'.repeat(20) + '` | ✅ |',
].join('\n');
for (const cache of [true, false]) {
  const html = renderMarkdown('前文\n\n' + wideTable + '\n\n后文', {cache});
  assert.match(html, /前文[\s\S]*<div class="md-table-scroll"[^>]*><table>[\s\S]*<\/table>\s*<\/div>[\s\S]*后文/);
  assert.equal((html.match(/<td\b/g) || []).length, 6);
  assert.match(html, /<td align="right"><span class="codex-check-badge is-pass"/);
  assert.ok(!renderMarkdown('```md\n' + wideTable + '\n```', {cache}).includes('md-table-scroll'));
}
console.log('PASS: Chinese wide tables, status cells and code examples');
