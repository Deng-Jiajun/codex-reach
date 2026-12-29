import assert from 'node:assert/strict';
import test from 'node:test';
import { planSend } from '../src/send-mode.ts';

const active = { status: 'active', control: false, activeTurnId: 'turn-1', waiting: false };

test('a live desktop turn without IPC accepts follow-ups and still offers next-turn delivery', () => {
  const options = { model: 'example', thinking: 'persistent' };
  const immediate = planSend(active, options, 'immediate');
  assert.equal(immediate.steerTurnId, 'turn-1');
  assert.equal(immediate.queued, false);
  assert.equal(immediate.canChoose, true);
  const queued = planSend(active, options, 'queue');
  assert.equal(queued.steerTurnId, null);
  assert.equal(queued.queued, true);
  assert.equal(queued.canChoose, true);
  assert.equal(active.control, false);
});

test('idle threads ignore a previous queue choice and never target an old turn', () => {
  for (const status of ['idle', 'notLoaded']) {
    const plan = planSend({ ...active, status }, {}, 'queue');
    assert.equal(plan.queued, false);
    assert.equal(plan.canChoose, false);
    assert.equal(plan.steerTurnId, null);
  }
});

test('a missing target, a pending approval or a first message never becomes a relay', () => {
  for (const [view, options] of [
    [{ ...active, activeTurnId: null }, {}],
    [{ ...active, waiting: true }, {}],
    [active, { expectedPermission: 'ask' }],
  ]) {
    const plan = planSend(view, options, 'immediate');
    assert.equal(plan.canChoose, false);
    assert.equal(plan.queued, true);
    assert.equal(plan.steerTurnId, null);
  }
});

test('desktop relay keeps text references and reserves native image and skill parts for the queue', () => {
  const refs = { attachments: [{ image: false }], threadRefs: [{ id: 'other' }] };
  assert.equal(planSend(active, refs, 'immediate').steerTurnId, 'turn-1');
  for (const options of [{ attachments: [{ image: false }, { image: true }] }, { skills: [{ name: 'example' }] }]) {
    const relay = planSend(active, options, 'immediate');
    assert.equal(relay.queued, true);
    assert.equal(relay.canChoose, false);
    assert.equal(relay.steerTurnId, null);
    assert.match(relay.queueOnly, /排队/);
    const native = planSend({ ...active, control: true }, options, 'immediate');
    assert.equal(native.steerTurnId, 'turn-1');
    assert.equal(native.queued, false);
  }
});
