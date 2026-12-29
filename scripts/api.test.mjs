import assert from 'node:assert/strict';
import test from 'node:test';
import manifest from '../package.json' with { type: 'json' };
import { ReachClient, ReachError } from '../src/api.ts';

const connection = { url: 'http://reach.test', key: 'fixture', serverId: 'test' };
const base = connection.url + '/api/' + manifest.version;

test('restored clients verify the service once before concurrent business requests', async t => {
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    calls.push([url, options.method]);
    assert.equal(options.headers.Authorization, 'Bearer fixture');
    return Response.json(url.endsWith('/status') ? { version: manifest.version, serverId: 'test' } : {});
  });
  const client = new ReachClient(connection);
  await Promise.all([client.request('/projects'), client.request('/threads', 'POST', {})]);
  assert.deepEqual(calls, [[base + '/status', 'GET'], [base + '/projects', 'GET'], [base + '/threads', 'POST']]);
});

test('old, missing or mismatched service versions prevent writes and allow reconnect after upgrade', async t => {
  let status;
  let writes = 0;
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    if (url === base + '/status') return status();
    assert.equal(url, base + '/threads');
    assert.equal(options.method, 'POST');
    writes++;
    return Response.json({});
  });
  const client = new ReachClient(connection);
  for (status of [
    () => new Response(null, { status: 404 }),
    () => Response.json({ serverId: 'test' }),
    () => Response.json({ version: '0.6.8' }),
  ]) {
    await assert.rejects(client.request('/threads', 'POST', {}), error =>
      error instanceof ReachError && error.status === 412 && error.message.includes('同步更新'));
  }
  assert.equal(writes, 0);
  status = () => Response.json({ version: manifest.version, serverId: 'test' });
  await client.request('/threads', 'POST', {});
  assert.equal(writes, 1);
});

test('only a newer paired Android build can offer a download, while business writes stay blocked', async t => {
  const apk = { bytes: 20480000, sha256: 'a'.repeat(64) };
  const next = { version: '1.0.0-preview', androidVersionCode: manifest.androidVersionCode + 1, apk };
  let reply = next;
  let status = 412;
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.equal(url, base + '/status');
    assert.equal(options.method, 'GET');
    return Response.json({ error: '版本不匹配', ...reply }, { status });
  });
  const client = new ReachClient(connection);
  reply = { ...next, apk: { ...apk, url: 'https://other.invalid' } };
  await assert.rejects(client.request('/threads', 'POST', {}), error => {
    assert.equal(error.status, 412);
    assert.deepEqual(error.release, next);
    return true;
  });
  for (reply of [
    {}, { ...next, apk: null }, { ...next, version: manifest.version },
    { ...next, version: '../other' }, { ...next, androidVersionCode: manifest.androidVersionCode },
    { ...next, androidVersionCode: manifest.androidVersionCode - 1 },
    { ...next, apk: { ...apk, bytes: 0 } }, { ...next, apk: { ...apk, sha256: '' } },
  ]) {
    await assert.rejects(client.request('/threads', 'POST', {}), error =>
      error instanceof ReachError && error.status === 412 && !error.release?.apk);
  }
  status = 401;
  reply = next;
  await assert.rejects(client.getStatus(), error => error.status === 401 && !error.release);
});

test('a version change invalidates an already checked client until the next successful status check', async t => {
  const calls = [];
  t.mock.method(globalThis, 'fetch', async url => {
    calls.push(url);
    if (calls.length === 1) return Response.json({ version: manifest.version, serverId: 'test' });
    return Response.json({ version: '1.0.0-preview', androidVersionCode: manifest.androidVersionCode + 1 }, { status: 412 });
  });
  const client = new ReachClient(connection);
  await assert.rejects(client.request('/projects'), error => error.status === 412);
  await assert.rejects(client.request('/threads', 'POST', {}), error => error.status === 412);
  assert.deepEqual(calls, [base + '/status', base + '/projects', base + '/status']);
});
