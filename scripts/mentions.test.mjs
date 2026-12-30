import assert from 'node:assert/strict';
import test from 'node:test';
import { editedMentions, isMentionTrigger, mentionLabel, splitMentions, withMentions } from '../src/mentions.ts';

const file = path => ({ kind: 'file', value: { path, name: '规范.md', image: false, directory: false } });
const first = file('C:/a/规范.md'), second = file('C:/b/规范.md');
const skill = { kind: 'skill', value: { path: 'C:/s/SKILL.md', name: 'review' } };
const thread = { kind: 'thread', value: { id: 't', title: '下周计划' } };

test('Chinese text and punctuation trigger a picker, email and literal repeated @ do not', () => {
  for (const text of ['@', '按照@', '参照（@', ' *@']) assert.equal(isMentionTrigger(text, text.length), true);
  for (const text of ['a@', 'hi+abc@', '@@', '中文']) assert.equal(isMentionTrigger(text, text.length), false);
});

test('same names retain exact targets after UTF-16 edits, replacing a label unbinds only that occurrence', () => {
  const label = mentionLabel(first);
  const pair = [{ start: 0, target: first }, { start: label.length, target: second }];
  const text = label + label;
  assert.deepEqual(editedMentions(pair, text, label, 0), [{ start: 0, target: second }]);
  assert.deepEqual(editedMentions(pair, text, label, label.length), [pair[0]]);
  assert.deepEqual(editedMentions(pair, text, text, label.length, { start: 0, end: label.length }), [pair[1]]);
  assert.deepEqual(editedMentions(pair, text, text + '。', text.length + 1, { start: 0, end: text.length }), []);
  assert.deepEqual(editedMentions(pair, text, '🙂按' + text, 3), pair.map(m => ({ ...m, start: m.start + 3 })));
  assert.deepEqual(editedMentions(pair, text, label + '@新', label.length + 2), [pair[0]]);
  assert.deepEqual(editedMentions(pair, text, '', 0), []);
  assert.deepEqual(editedMentions([], '', label, label.length), []);
});

test('queue and new chat keep inline references separate from ordinary attachments, deduplicating native targets', () => {
  const base = { attachments: [first.value], skills: [], threadRefs: [], thinking: 'high' };
  let text = '按';
  const mentions = [skill, first, second, thread, first].map(target => {
    const start = text.length;
    text += mentionLabel(target) + ' ';
    return { start, target };
  });
  const packed = withMentions(base, mentions);
  assert.deepEqual(packed.attachments, [first.value, second.value]);
  assert.deepEqual(packed.skills, [skill.value]);
  assert.deepEqual(packed.threadRefs, [thread.value]);
  const restored = splitMentions(text, JSON.parse(JSON.stringify(packed)));
  assert.deepEqual(restored, { mentions, base });
  assert.deepEqual(withMentions(restored.base, restored.mentions.slice(0, 1)).attachments, [first.value]);
  assert.deepEqual(splitMentions('原来的队列', base), { base, mentions: [] });
});
