import test from 'node:test';
import assert from 'node:assert/strict';
import { answerMarkdown, markdown, streamingAnswer } from '../src/markdown.ts';
test('Chinese punctuation next to strong closing markers retains inline code', () => {
  const html = markdown.parse('**停止时固定 `sleep 5` 不合适。**建议修改');
  assert.match(html, /<strong>停止时固定 <code>sleep 5<\/code> 不合适。<\/strong>建议修改/);
});
test('code examples and escaped stars remain literal', () => {
  assert.equal(markdown.parse('`**示例。**后文`').includes('<strong>'), false);
  assert.equal(markdown.parse('```text\n**示例。**后文\n```').includes('<strong>'), false);
  assert.equal(markdown.parse(String.raw`\*\*示例。\*\*后文`).includes('<strong>'), false);
});

const mark = value => '\uE200visualize\uE202' + JSON.stringify(value) + '\uE201';

const workbook = ':codex-file-citation{path="E:/folder_a/示例/测试用例.xlsx" artifact_kind="workbook" purpose="source" sheet="主流程测试用例" range="A434:E473"}';
const annotation = ':codex-annotation{id="pick_1" index = "1" }';

test('assistant citations are inline Markdown tokens, independent of source lookup', () => {
  const found = [];
  const parser = answerMarkdown(() => assert.fail(), value => '<i>' + found.push(value) + '</i>');
  const html = parser.parse('见**这里' + annotation + '**。另外，' + workbook + ' 已有覆盖。:codex-annotation{index="2"}');
  assert.deepEqual(found, [
    { kind: 'annotation', index: 0, id: 'pick_1' },
    { kind: 'file', path: 'E:/folder_a/示例/测试用例.xlsx', sheet: '主流程测试用例', range: 'A434:E473' },
    { kind: 'annotation', index: 1, id: undefined },
  ]);
  assert.match(html, /见<strong>这里<i>1<\/i><\/strong>。另外，<i>2<\/i> 已有覆盖。<i>3<\/i>/);
  assert.doesNotMatch(html, /:codex-|folder_a/);
});

test('code, links, invalid markers, and plain Markdown files leave examples untouched', () => {
  const parser = answerMarkdown(() => assert.fail(), () => assert.fail('example became a citation'));
  for (const text of [
    '\x60' + annotation + '\x60', '~~~text\n' + workbook + '\n~~~', '<code>' + annotation + '</code>',
    '[' + annotation + '](https://example.org/)', '\\' + annotation,
    ':codex-annotation{index="0"}', ':codex-annotation{index="1" index="2"}', ':codex-annotation{index="1"',
    ':codex-file-citation{path="https://example.org/a.xlsx"}',
  ]) assert.match(parser.parse(text), /:codex-/);
  assert.match(markdown.parse('比如' + annotation), /:codex-annotation/);
});

test('streaming omits unfinished protocol data and a complete screenshot-style visualization survives replay', () => {
  const path = 'C:/Users/Example/.codex/visualizations/2026/12/14/session/segment-controls.html';
  const visual = mark({ path });
  for (const ref of [visual, workbook, workbook.replace('folder_a', 'folder_{a}'), annotation]) {
    const start = ref === visual ? 1 : ':codex'.length;
    for (let i = start; i < ref.length; i++) assert.equal(streamingAnswer('前文\n' + ref.slice(0, i)), '前文\n');
    assert.equal(streamingAnswer('前文\n' + ref), '前文\n' + ref);
  }
  assert.equal(streamingAnswer(annotation + ' 和 :codex-file-cit'), annotation + ' 和 ');
  for (const text of ['普通标点:', '文档 :code', ':codex-other', '示例 ' + visual.slice(0, -1)]) assert.equal(streamingAnswer(text), text);
  for (const text of [visual, '说明\n\n' + visual + '\n\n## 后文', '说明\n' + visual + '\n## 后文']) {
    const parser = answerMarkdown(value => { assert.deepEqual(value, { path }); return '<div>chart</div>'; }, () => assert.fail());
    const html = parser.parse(JSON.parse(JSON.stringify(text)));
    assert.match(html, /<div>chart<\/div>/);
    assert.doesNotMatch(html, /visualize|segment-controls/);
  }
});

test('visualize blocks preserve order, JSON path escapes and wide titles before inline parsing', () => {
  const visuals = [];
  const parser = answerMarkdown(value => '<div>slot' + visuals.push(value) + '</div>');
  const first = { path: 'C:/Example/a.html' };
  const second = { path: 'D:\\演示\\x_y 2.html', title: '图表 **B** <b>&"标题"', mode: 'wide' };
  const html = parser.parse(['前文', mark(first), '  ' + mark(second), '后文 **对。**继续'].join('\r\n'));
  assert.deepEqual(visuals, [first, second]);
  assert.match(html, /^<p>前文<\/p>\s*<div>slot1<\/div><div>slot2<\/div><p>后文 <strong>对。<\/strong>继续<\/p>/);
  assert.doesNotMatch(html, /visualize|\.html|标题/);
});

test('visualize examples, incomplete references and non-HTML targets never open a preview', () => {
  const parser = answerMarkdown(() => assert.fail('unexpected preview'));
  const valid = mark({ path: 'C:/Example/example.html' });
  for (const source of [
    '语法 ' + valid, valid + ' 示例', '~~~text\n' + valid + '\n~~~', '    ' + valid, '\x60' + valid + '\x60',
    '> ' + valid, '- ' + valid,
    valid.slice(0, -1), '\uE200visualize\uE202{bad}\uE201', mark({}), mark({ path: 'demo.html' }),
    mark({ path: 'https://example.org/a.html' }), mark({ path: 'C:/Example/demo.txt' }),
    mark({ path: 'C:/demo.html', title: {} }),
  ]) assert.match(parser.parse(source), /visualize/);
  assert.match(markdown.parse(valid), /visualize/);
});
