import assert from 'node:assert/strict';
import test from 'node:test';
import { predictionTarget, matchesAnswer } from '../src/prediction.ts';
import { persistentChoice, switchesPersistent } from '../src/task-options.ts';

test('only explicit changes into and out of Persistent need an immediate settings write', () => {
  const regular = { model: 'one', thinking: 'high' };
  const persistent = { model: 'one', thinking: 'persistent' };
  assert.equal(switchesPersistent(persistent, regular), true);
  assert.equal(switchesPersistent(regular, persistent), true);
  assert.equal(switchesPersistent({ ...persistent, model: 'two' }, persistent), true);
  assert.equal(switchesPersistent(persistent, {}), true);
  assert.equal(switchesPersistent({}, persistent), false);
  assert.equal(switchesPersistent({ thinking: 'persistent' }, regular), false);
  assert.equal(switchesPersistent(persistent, persistent), false);
  assert.equal(switchesPersistent({ model: 'two', thinking: 'medium' }, regular), false);
});

const message = { id: 'last', kind: 'assistant', text: '执行完毕', phase: 'final_answer' };
const turn = { id: 'turn', status: 'completed', messages: [message] };
const target = { turnId: 'turn', messageId: 'last' };

test('only a final answer in idle live state or unloaded history can request a prediction', () => {
  assert.deepEqual(predictionTarget(turn, 'idle'), target);
  assert.deepEqual(predictionTarget({ ...turn, status: 'unknown' }, 'notLoaded'), target);
  for (const status of [null, 'active', 'systemError', 'failed']) assert.equal(predictionTarget(turn, status), null);
  for (const status of ['inProgress', 'interrupted', 'failed']) {
    assert.equal(predictionTarget({ ...turn, status }, 'idle'), null);
  }
  for (const changes of [{ phase: 'commentary' }, { kind: 'user' }, { text: ' ' }, { questions: [{}] }]) {
    assert.equal(predictionTarget({ ...turn, messages: [{ ...message, ...changes }] }, 'idle'), null);
  }
  assert.equal(predictionTarget({ ...turn, messages: [] }, 'idle'), null);
  assert.equal(predictionTarget(undefined, 'idle'), null);
});

test('a prediction belongs to exactly one turn and answer', () => {
  assert.equal(matchesAnswer(target, { ...target, text: '继续验证' }), true);
  assert.equal(matchesAnswer(target, { ...target, turnId: 'stale' }), false);
  assert.equal(matchesAnswer(target, { ...target, messageId: 'stale' }), false);
});

test('Persistent shortcut follows the desktop model catalog without guessing a model', () => {
  const regular = { model: 'standard', supportedReasoningEfforts: [{ reasoningEffort: 'high' }] };
  const able = { model: 'deep', supportedReasoningEfforts: [{ reasoningEffort: 'persistent' }] };
  const another = { ...able, model: 'alternate' };
  assert.equal(persistentChoice([regular], 'standard'), undefined);
  assert.equal(persistentChoice([regular, able], ''), able);
  assert.equal(persistentChoice([regular, able], 'standard'), able);
  assert.equal(persistentChoice([able, another], ''), undefined);
  assert.equal(persistentChoice([able, another], 'alternate'), another);
});
