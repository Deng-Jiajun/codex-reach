import assert from 'node:assert/strict';
import test from 'node:test';
import { imageLayout } from '../src/image-viewer.ts';

test('a wide photo fits, zooms around the tapped pixel and cannot be dragged out of the viewport', () => {
  const frame = { width: 400, height: 700 };
  const layout = imageLayout(frame, { width: 1800, height: 900 });
  const start = layout.view(layout.initial, 0, 0);
  assert.deepEqual(start, { x: 0, y: 250, scale: 400 / 1800 });
  const zoomed = layout.move(start, start.scale * 4, { x: 250, y: 350 });
  assert.deepEqual(zoomed, { x: -750, y: -50, scale: start.scale * 4 });
  const moved = layout.move(zoomed, zoomed.scale, { x: 200, y: 200 }, { x: 260, y: 225 });
  assert.equal(moved.x, -690);
  assert.equal(moved.y, -25);
  assert.deepEqual(layout.view(moved.scale, -4000, 4000), { x: -1200, y: 0, scale: moved.scale });
  assert.deepEqual(layout.move(moved, 0, { x: 400, y: 700 }), start);
  const narrow = imageLayout({ width: 393, height: 700 }, { width: 1800, height: 900 });
  const zoom = narrow.view(narrow.fit * 1.5, 0, 0);
  assert.equal(narrow.move(zoom, zoom.scale / 1.5, { x: 120, y: 300 }).scale, narrow.fit);
});

test('long screenshots start at the top, pan to the end and fit completely on demand', () => {
  const layout = imageLayout({ width: 360, height: 640 }, { width: 1440, height: 3200 });
  const top = layout.view(layout.initial, 0, 0);
  assert.deepEqual(top, { x: 0, y: 0, scale: 0.25 });
  assert.equal(layout.move(top, top.scale, { x: 0, y: 600 }, { x: 0, y: 100 }).y, -160);
  assert.deepEqual(layout.view(layout.fit, 0, 0), { x: 36, y: 0, scale: 0.2 });
  assert.equal(layout.move(top, 100, { x: 50, y: 100 }).scale, layout.max);
});
