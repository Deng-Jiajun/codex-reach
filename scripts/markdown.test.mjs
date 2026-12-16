import test from 'node:test';
import assert from 'node:assert/strict';
import { answerMarkdown, markdown } from '../src/markdown.ts';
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
