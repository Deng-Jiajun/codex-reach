// Opt-in Windows integration test. Run from the repository root after a Rust build.
// Uses the real bundled CLI and Reach, a simulated desktop, and a loopback Responses API.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { createServer as httpServer } from 'node:http';
import { createServer as netServer } from 'node:net';
import { basename, isAbsolute, join, resolve, sep } from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';

const cli = process.argv[2];
const binary = resolve(process.argv[3] || 'server/target/debug/codex-reach-server.exe');
assert.equal(process.platform, 'win32');
assert(cli && isAbsolute(cli) && existsSync(cli) && basename(cli).toLowerCase() === 'codex.exe');
assert(existsSync(binary) && basename(binary) === 'codex-reach-server.exe');
const version = JSON.parse(readFileSync('package.json', 'utf8')).version;
const parent = resolve('artifacts/ws-control');
mkdirSync(parent, { recursive: true });
const dir = mkdtempSync(join(parent, 'run-'));
assert(realpathSync(dir).startsWith(realpathSync(parent) + sep));
const root = join(dir, 'workspace');
const home = join(dir, 'home');
const reachHome = join(dir, 'reach');
for (const sub of ['workspace', 'home', 'reach', 'user', 'tmp', 'local', 'roaming']) mkdirSync(join(dir, sub));

const env = {
  CODEX_HOME: home, CODEX_REACH_HOME: reachHome, HOME: join(dir, 'user'), USERPROFILE: join(dir, 'user'),
  LOCALAPPDATA: join(dir, 'local'), APPDATA: join(dir, 'roaming'), TEMP: join(dir, 'tmp'), TMP: join(dir, 'tmp'),
  NO_PROXY: '127.0.0.1,localhost', HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1',
  ALL_PROXY: 'http://127.0.0.1:1', GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', GIT_CEILING_DIRECTORIES: dir,
};
for (const key of ['SystemRoot', 'SystemDrive', 'Path', 'PATHEXT', 'WINDIR', 'ComSpec', 'ProgramFiles',
  'ProgramFiles(x86)', 'ProgramW6432', 'PROCESSOR_ARCHITECTURE', 'NUMBER_OF_PROCESSORS', 'OS']) {
  if (process.env[key]) env[key] = process.env[key];
}
const childOptions = { cwd: root, env, windowsHide: true, stdio: 'ignore' };
const pipeName = '\\\\.\\pipe\\reach-isolated-' + crypto.randomUUID();
const testKey = crypto.randomUUID();
const events = [], inputs = [], streams = [], unexpected = [];
let mode = 'hold', controller, reach, ws, origin, seq = 0, output = '';

const model = httpServer(async (req, res) => {
  if (req.method !== 'POST' || !req.url.endsWith('/responses')) {
    res.writeHead(404).end('{}');
    return;
  }
  let body = '';
  for await (const chunk of req) body += chunk;
  const request = JSON.parse(body);
  const n = inputs.push(JSON.stringify(request.input));
  const id = 'resp_' + n;
  const send = (type, data) => res.write('data: ' + JSON.stringify({ type, ...data }) + '\n\n');
  const finish = item => {
    send('response.output_item.done', { output_index: 0, item });
    send('response.completed', { response: { id, status: 'completed', output: [item],
      usage: { input_tokens: 8, output_tokens: 2, total_tokens: 10 } } });
    res.end();
  };
  res.writeHead(200, { 'Content-Type': 'text/event-stream' });
  send('response.created', { response: { id, status: 'in_progress', output: [] } });
  if (mode === 'question' || mode === 'approval') {
    const question = mode === 'question';
    const args = question ? {
      questions: [{ id: 'q', header: 'Example', question: 'Choose', options: [
        { label: 'One', description: 'First option' }, { label: 'Two', description: 'Second option' },
      ] }],
    } : { cmd: 'Write-Output isolated', sandbox_permissions: 'require_escalated', justification: 'Cancel this test' };
    const call = { type: 'function_call', id: 'fc_' + n, call_id: 'call_' + n,
      name: question ? 'request_user_input' : 'exec_command', arguments: JSON.stringify(args) };
    mode = 'finish';
    send('response.output_item.added', { output_index: 0, item: { ...call, arguments: '' } });
    finish(call);
    return;
  }
  const message = { id: 'msg_' + n, type: 'message', role: 'assistant', status: 'completed',
    phase: 'final_answer', content: [{ type: 'output_text', text: 'Synthetic answer' }] };
  const delta = text => send('response.output_text.delta',
    { item_id: message.id, output_index: 0, content_index: 0, delta: text });
  send('response.output_item.added', { output_index: 0, item: { ...message, status: 'in_progress', content: [] } });
  delta('Synthetic answer');
  const stream = { delta, done: () => finish(message), closed: false };
  res.on('close', () => { stream.closed = true; });
  streams.push(stream);
  if (mode === 'finish') stream.done();
});

async function until(check, label, timeout = 15000) {
  const end = Date.now() + timeout;
  for (;;) {
    if (controller?.exitCode != null) throw Error('Test owner exited during ' + label);
    const value = await check();
    if (value) return value;
    if (Date.now() >= end) throw Error('Timed out waiting for ' + label);
    await wait(40);
  }
}

async function rpc(method, params) {
  const id = ++seq;
  ws.send(JSON.stringify({ id, method, params }));
  const reply = await until(() => events.find(e => e.id === id && !e.method), method);
  assert(!reply.error, method + ' failed');
  return reply.result;
}
const read = threadId => rpc('thread/read', { threadId, includeTurns: false });
const turn = async threadId => (await rpc('turn/start', { threadId,
  input: [{ type: 'text', text: 'Synthetic test', text_elements: [] }] })).turn.id;
const completed = async id => (await until(() => events.find(e => e.method === 'turn/completed'
  && e.params.turn.id === id), 'turn completion')).params.turn.status;
async function thread() {
  const result = await rpc('thread/start', { cwd: root, ephemeral: false, threadSource: 'user',
    model: 'gpt-5.4', modelProvider: 'localfixture', approvalPolicy: 'on-request', approvalsReviewer: 'user',
    sandbox: 'read-only', historyMode: 'paginated' });
  assert.equal(result.modelProvider, 'localfixture');
  if (result.thread.path) assert(resolve(result.thread.path).startsWith(home + sep));
  return result.thread.id;
}

// The real desktop can accept pipe connections before a window handles tools.
const startupFailures = [];
let startupProbes = 0;
// Restrict the simulated App Tools endpoint to read operations.
const pipe = netServer(socket => {
  let data = Buffer.alloc(0);
  socket.on('error', () => {});
  socket.on('data', async chunk => {
    data = Buffer.concat([data, chunk]);
    if (data.length < 4 || data.length < data.readUInt32LE(0) + 4) return;
    const packet = JSON.parse(data.subarray(4).toString('utf8'));
    const { tool, arguments: args } = packet.params;
    let result = {};
    if (tool === 'list_threads') result = { threads: [], pinnedThreads: [] };
    else if (tool === 'list_projects') result = { projects: [] };
    else if (tool === 'read_thread') result = { thread: (await read(args.threadId)).thread, turns: [] };
    else unexpected.push(tool);
    let reply = { result: { success: true,
      contentItems: [{ type: 'inputText', text: JSON.stringify(result) }] } };
    if (startupFailures.length) {
      assert.equal(tool, 'list_threads');
      assert.deepEqual(args, { mode: 'history', source: 'codex', hostId: 'local', limit: 1 });
      assert(!existsSync(join(reachHome, 'queue.db')));
      startupProbes++;
      reply = { error: startupFailures.shift() };
    }
    const bytes = Buffer.from(JSON.stringify({ id: packet.id, ...reply }));
    const length = Buffer.alloc(4);
    length.writeUInt32LE(bytes.length);
    socket.end(Buffer.concat([length, bytes]));
  });
});

async function api(path, body) {
  const response = await fetch(origin + path, { method: body ? 'POST' : 'GET', redirect: 'error',
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + testKey },
    body: body ? JSON.stringify(body) : undefined, signal: AbortSignal.timeout(25000) });
  assert(response.ok, 'Unexpected HTTP status ' + response.status);
  return response.json();
}
async function receipt(path, fields, expected = 'accepted') {
  const body = { requestId: crypto.randomUUID(), ...fields };
  const poll = '/requests/' + body.requestId;
  const first = await api(path, body);
  await until(async () => (await api(poll)).status !== 'sending', 'receipt');
  assert.equal((await api(poll)).status, expected);
  assert.equal((await api(path, body)).status, expected);
  assert.equal(first.requestId, body.requestId);
}
async function live(path, match) {
  return until(async () => {
    const view = await api(path + '/live');
    return match(view) && view;
  }, 'live state');
}

let launch;
async function start() {
  model.listen(0, '127.0.0.1');
  await once(model, 'listening');
  const config = [
    'model = "gpt-5.4"', 'model_provider = "localfixture"', 'check_for_update_on_startup = false',
    'web_search = "disabled"', 'approval_policy = "on-request"', 'sandbox_mode = "read-only"',
    '[analytics]', 'enabled = false', '[features]', 'default_mode_request_user_input = true',
    '[model_providers.localfixture]', 'name = "Reach isolated test provider"',
    'base_url = "http://127.0.0.1:' + model.address().port + '/v1"', 'wire_api = "responses"',
    'requires_openai_auth = false', 'request_max_retries = 0', 'stream_max_retries = 0',
    '[projects.' + JSON.stringify(root) + ']', 'trust_level = "trusted"',
  ];
  writeFileSync(join(home, 'config.toml'), config.join('\n') + '\n');
  controller = spawn('pwsh.exe', ['-NoProfile', '-NonInteractive', '-File',
    resolve('scripts/shared-test-owner.ps1'), cli, String(process.pid)], { ...childOptions, stdio: 'pipe' });
  controller.stdout.on('data', b => { output += b.toString(); });
  controller.stderr.resume();
  const endpoint = await until(() => output.match(/ws:\/\/127\.0\.0\.1:([1-9]\d+)/), 'local listener', 25000);
  ws = new WebSocket(endpoint[0]);
  ws.onmessage = e => events.push(JSON.parse(e.data));
  await once(ws, 'open');
  const init = await rpc('initialize', { clientInfo: { name: 'reach_lab_host', version: '0.0.1' },
    capabilities: { experimentalApi: true } });
  if (init.codexHome) assert.equal(realpathSync(init.codexHome), realpathSync(home));
  ws.send(JSON.stringify({ method: 'initialized' }));
  await until(() => output.includes('paired'), 'desktop pairing');
  pipe.listen(pipeName);
  await once(pipe, 'listening');
  const probe = netServer().listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const port = probe.address().port;
  await new Promise(ok => probe.close(ok));
  writeFileSync(join(reachHome, 'server.json'), JSON.stringify({
    appToolsPipe: pipeName, serverId: crypto.randomUUID(), callerThreadId: crypto.randomUUID(),
    apiKey: testKey, listen: ['127.0.0.1:' + port],
  }));
  origin = 'http://127.0.0.1:' + port + '/api/' + version;
  launch = ids => spawn(binary, ['--shared=' + endpoint[1] + ':' + ids, '--web-dir=' + resolve('dist')], childOptions);
  for (const ids of ['0', '4294967294:4294967294', process.pid + ':4294967294']) {
    const bad = launch(ids);
    try {
      assert.equal((await once(bad, 'exit', { signal: AbortSignal.timeout(9000) }))[0], 1);
      assert(!existsSync(join(reachHome, 'queue.db')));
    } finally {
      if (bad.exitCode === null) bad.kill();
    }
  }
  for (const error of [{ code: -32602, message: 'Invalid params' }, { code: -32000, message: 'Other failure' }]) {
    const before = startupProbes;
    startupFailures.push(error);
    await expectRefusal(9000);
    assert.equal(startupProbes, before + 1);
  }
  const notReady = { code: -32000, message: 'Codex app tool request failed' };
  if (process.argv.includes('--expiry')) {
    const began = Date.now();
    const before = startupProbes;
    startupFailures.push(...Array(100).fill(notReady));
    await expectRefusal(38000);
    assert(Date.now() - began >= 30000);
    assert(startupProbes > before + 1 && startupFailures.length > 0);
    startupFailures.length = 0;
    console.log('Verified a continuously unavailable window times out before opening the queue.');
  }
  const before = startupProbes;
  startupFailures.push(...Array(3).fill(notReady));
  await startReach();
  assert.equal(startupProbes, before + 3);
  assert.equal(startupFailures.length, 0);
  console.log('Verified delayed desktop readiness and immediate refusal of invalid requests.');
}

async function expectRefusal(timeout) {
  const invalid = launch(process.pid + ':' + process.pid);
  try {
    assert.equal((await once(invalid, 'exit', { signal: AbortSignal.timeout(timeout) }))[0], 1);
    assert(!existsSync(join(reachHome, 'queue.db')));
  } finally {
    if (invalid.exitCode === null) invalid.kill();
  }
}

async function startReach() {
  reach = launch(process.pid + ':' + process.pid);
  await until(async () => {
    assert.equal(reach.exitCode, null);
    try {
      const status = await api('/status');
      assert(status.desktopConnected && status.controlConnected);
      return true;
    } catch (err) {
      if (err.cause?.code !== 'ECONNREFUSED') throw err;
    }
  }, 'Reach startup');
}

async function check() {
  const id = await thread();
  const path = '/threads/' + id;
  assert.equal((await api(path + '/live')).control, false);
  assert.equal(inputs.length, 0);
  const running = await turn(id);
  await until(() => streams.length === 1, 'first stream');
  const text = view => view.turns.at(-1)?.messages.at(-1)?.text;
  const view = await live(path, v => v.control && v.activeTurnId === running && text(v) === 'Synthetic answer');
  assert.equal(view.editableTurn, null);
  const other = await thread();
  const second = await turn(other);
  await until(() => streams.length === 2, 'concurrent stream');
  const pending = api(path + '/live?after=' + encodeURIComponent(view.revision));
  await wait(100);
  streams[0].delta(' plus');
  const changed = await pending;
  assert.notEqual(changed.revision, view.revision);
  assert.equal(text(changed), 'Synthetic answer plus');
  await receipt(path + '/messages', { prompt: 'stale', steerTurnId: second }, 'failed');
  await receipt(path + '/stop', { expectedTurnId: second }, 'failed');
  assert(!streams[0].closed && !streams[1].closed);
  await receipt(path + '/stop', { expectedTurnId: running });
  assert.equal(await completed(running), 'interrupted');
  assert(!streams[1].closed);
  streams[1].done();
  assert.equal(await completed(second), 'completed');
  await live(path, v => v.status === 'idle' && !v.activeTurnId);
  assert.equal((await api(path + '/approval')).source, 'live');
  await api(path + '/approval', { mode: 'ask' });
  assert.equal((await api(path + '/approval')).mode, 'ask');
  console.log('Verified desktop pairing, streaming, turn identity, isolation and saved permissions.');

  let last;
  for (const kind of ['question', 'approval']) {
    mode = kind;
    const current = await turn(id);
    const ready = v => v.activeTurnId === current && v.requests?.length;
    let request = (await live(path, ready)).requests[0];
    assert.equal(request.desktopRequired, false);
    const response = kind === 'question' ? { answers: { q: { answers: ['One'] } } } : { decision: 'cancel' };
    if (kind === 'question' && process.argv.includes('--expiry')) {
      await wait(94000);
      assert((await read(id)).thread.status.activeFlags.includes('waitingOnUserInput'));
      const renewed = (await live(path, ready)).requests[0];
      assert.notEqual(renewed.id, request.id);
      await receipt(path + '/respond', { approvalRequestId: request.id, response }, 'failed');
      request = renewed;
    }
    if (kind === 'approval') {
      assert.equal(request.method, 'item/commandExecution/requestApproval');
      assert(request.params.availableDecisions.includes('cancel'));
      assert(!request.params.availableDecisions.includes('decline'));
      await receipt(path + '/respond', { approvalRequestId: request.id, response: { decision: 'decline' } }, 'failed');
      await receipt(path + '/respond', last, 'failed');
      assert.equal((await api(path + '/live')).requests[0].id, request.id);
    }
    last = { approvalRequestId: request.id, response };
    await receipt(path + '/respond', last);
    assert.equal(await completed(current), kind === 'question' ? 'completed' : 'interrupted');
    if (kind === 'question') assert(inputs.at(-1).includes('One'));
    await live(path, v => v.status === 'idle' && !v.requests.length);
  }
  console.log('Verified question, approval cancellation, invalid decision, stale response and receipt replay.');

  mode = 'hold';
  const active = await turn(id);
  await live(path, v => v.activeTurnId === active);
  await receipt(path + '/messages', { prompt: 'follow up', steerTurnId: active });
  const queued = await turn(other);
  await rpc('thread/queue/add', { threadId: other, clientUserMessageId: crypto.randomUUID(),
    input: [{ type: 'text', text: 'next only', text_elements: [] }] });
  const queue = async () => (await rpc('thread/queue/list', { threadId: other })).data;
  const before = await queue();
  assert.equal(before.length, 1);
  await live('/threads/' + other, v => v.control && v.activeTurnId === queued);
  assert.deepEqual(await queue(), before);
  assert.deepEqual(unexpected, []);
  await stopReach();
  await wait(300);
  assert.equal((await read(id)).thread.status.type, 'active');
  assert.equal((await read(other)).thread.status.type, 'active');
  assert.deepEqual(await queue(), before);
  console.log('Verified steering and that running work and the queued message survive Reach shutdown.');
  await startReach();
  await live(path, v => v.activeTurnId === active);
  const closed = once(ws, 'close');
  ws.close();
  await closed;
  assert.equal((await api('/status')).controlConnected, false);
  console.log('Verified control becomes unavailable after the desktop client disconnects.');
}

async function stopReach() {
  if (reach && reach.exitCode === null && reach.signalCode === null) {
    const exited = once(reach, 'exit');
    reach.kill();
    await exited;
  }
}
try {
  await start();
  await check();
} finally {
  await stopReach();
  if (pipe.listening) pipe.close();
  ws?.close();
  if (controller && controller.exitCode === null && controller.signalCode === null) {
    const exited = once(controller, 'exit');
    controller.stdin.end('done\n');
    await exited;
  }
  model.closeAllConnections();
  model.close();
}
