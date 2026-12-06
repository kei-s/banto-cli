// Tests of bnt-sdk-host with the fake query and the fake BANTO_BIN of testlib/helpers.ts.
// Each test is a top-level test() (no describe), so a test name can be found with git grep.
import test from 'node:test';
import assert from 'node:assert/strict';
import net from 'node:net';
import { spawn } from 'node:child_process';
import type { ChildProcess } from 'node:child_process';
import { mkdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { dirname } from 'node:path';
import type { Hold, StateJson } from '../src/host.ts';
import { rig, SESSION_ID, request, eventsUntil, eventsNow, lastEvent, untilIdle, settled, result, initMessage, MAX_ACCOUNT } from '../testlib/helpers.ts';

type Refusal = { error: string; reason?: string };

test('env drops api keys and cloud routes and keeps HOME', async (t) => {
  const drop = {
    ANTHROPIC_API_KEY: 'k1',
    ANTHROPIC_AUTH_TOKEN: 'k2',
    CLAUDE_CODE_OAUTH_TOKEN: 'k3',
    ANTHROPIC_BASE_URL: 'http://127.0.0.1:1',
    CLAUDE_CODE_USE_BEDROCK: '1',
    CLAUDE_CODE_USE_VERTEX: '1',
    CLAUDE_CODE_USE_FOUNDRY: '1',
  };
  const r = rig({ env: { ...drop, KEEP_ME: 'yes' } });
  t.after(r.cleanup);
  const q = await r.queried;
  const env = q.params.options.env as Record<string, string | undefined>;
  for (const k of Object.keys(drop)) assert.equal(env[k], undefined, k);
  assert.equal(env.HOME, r.home);
  assert.equal(env.PATH, process.env.PATH ?? '/usr/bin:/bin');
  assert.equal(env.KEEP_ME, 'yes');
  assert.equal(env.BANTO_SURFACE, 'sdk');
  assert.equal(env.CLAUDE_CODE_SILENT_TURN_REMINDER, '0');
  assert.equal(env.CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP, '1');
});

test('stops before first turn when apiKeySource is not none', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  await r.host.listening;
  // an input sent before the guard is not passed either
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'hello', input_id: 'i1' })).status, 202);
  const pull = q.pull().catch(() => null);
  q.ready({ ...MAX_ACCOUNT, apiKeySource: 'ANTHROPIC_API_KEY' });
  assert.notEqual(await r.done, 0);
  assert.deepEqual(r.bntCalls(), ['sdk state t1 lost --why api-key --epoch 3']);
  assert.ok(q.closed, 'claude is stopped');
  await settled(pull);
  assert.equal(q.received.length, 0);
});

test('stops before first turn when subscriptionType is not a subscription', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  await r.host.listening;
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'hello', input_id: 'i1' })).status, 202);
  const pull = q.pull().catch(() => null);
  q.ready({ apiProvider: 'firstParty' });
  assert.notEqual(await r.done, 0);
  assert.deepEqual(r.bntCalls(), ['sdk state t1 lost --why api-key --epoch 3']);
  assert.ok(q.closed);
  await settled(pull);
  assert.equal(q.received.length, 0);
});

test('any subscription passes unless subscriptions narrow it', async (t) => {
  const pro = { subscriptionType: 'Claude Pro', apiProvider: 'firstParty', apiKeySource: 'none' };
  const r = rig();
  t.after(r.cleanup);
  (await r.queried).ready(pro);
  await untilIdle(r);
  assert.deepEqual(r.bntCalls().filter((l) => l.startsWith('sdk claim')), [`sdk claim t1 --epoch 3 --pid ${process.pid} --cc-version 2.1.327`]);
  const r2 = rig({ args: ['--subscriptions', 'Claude Max'] });
  t.after(r2.cleanup);
  (await r2.queried).ready(pro);
  assert.notEqual(await r2.done, 0);
  assert.deepEqual(r2.bntCalls(), ['sdk state t1 lost --why api-key --epoch 3']);
});

test('stops when init apiKeySource is not none', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'first', input_id: 'i1' })).status, 202);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'second', input_id: 'i2' })).status, 202);
  await q.pull();
  q.emit(initMessage('ANTHROPIC_API_KEY'));
  assert.notEqual(await r.done, 0);
  assert.ok(q.interrupts >= 1, 'interrupts without waiting for the answer');
  assert.ok(q.closed);
  assert.deepEqual(r.bntCalls().filter((l) => l.includes('lost')), ['sdk state t1 lost --why api-key --epoch 3']);
  q.emit(result());
  await settled(q.pull().catch(() => null));
  assert.equal(q.received.length, 1, 'the second input is not passed');
});

test('init failure reports lost with version', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.account.resolve(MAX_ACCOUNT);
  q.init.reject(new Error('protocol_version_mismatch'));
  assert.notEqual(await r.done, 0);
  assert.deepEqual(r.bntCalls(), ['sdk state t1 lost --why version --epoch 3']);
  assert.ok(q.closed);
});

test('pending canUseTool is listed and answered', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const canUseTool = q.params.options.canUseTool!;
  const ac = new AbortController();
  const decision = canUseTool('Bash', { command: 'ls' }, { signal: ac.signal, toolUseID: 'tu1', requestId: 'r1' });
  const p = lastEvent(await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'pending'), 'pending').request;
  assert.equal(p.toolName, 'Bash');
  assert.deepEqual(p.input, { command: 'ls' });
  const st = (await request(r.host.socketPath, 'GET', '/state')).json<StateJson>();
  assert.equal(st.pending.length, 1);
  assert.equal(st.pending[0].request_id, p.request_id);
  const a = await request(r.host.socketPath, 'POST', '/answer', {
    request_id: p.request_id,
    behavior: 'allow',
    updatedInput: { command: 'ls -la' },
  });
  assert.equal(a.status, 200);
  assert.deepEqual(await decision, { behavior: 'allow', updatedInput: { command: 'ls -la' } });
  assert.equal((await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().pending.length, 0);
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'answered' && e.request_id === p.request_id);
  // a permission that the abort removed is cancelled
  const ac2 = new AbortController();
  const d2 = canUseTool('Edit', { file_path: '/x' }, { signal: ac2.signal, toolUseID: 'tu2', requestId: 'r2' }).catch(() => null);
  const p2 = lastEvent(await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'pending' && e.request.toolName === 'Edit'), 'pending').request;
  ac2.abort();
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'cancelled' && e.request_id === p2.request_id);
  await d2;
  assert.equal((await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().pending.length, 0);
});

test('canUseTool is resolved only by answer', async (t) => {
  const r = rig({ role: 'banto' });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const decision = q.params.options.canUseTool!('Bash', { command: 'rm -rf x' }, {
    signal: new AbortController().signal,
    toolUseID: 'tu1',
    requestId: 'r1',
  });
  const p = lastEvent(await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'pending'), 'pending').request;
  // none of the other routes settles it
  assert.equal((await request(r.host.socketPath, 'POST', '/answer', { request_id: 'nope', behavior: 'allow' })).status, 404);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'well?', input_id: 'i1' })).status, 202);
  assert.equal((await request(r.host.socketPath, 'POST', '/interrupt')).status, 200);
  assert.equal((await request(r.host.socketPath, 'POST', '/run', { command: 'true' })).status, 409);
  assert.equal(await settled(decision), false);
  const a = await request(r.host.socketPath, 'POST', '/answer', { request_id: p.request_id, behavior: 'deny', message: 'no' });
  assert.equal(a.status, 200);
  assert.deepEqual(await decision, { behavior: 'deny', message: 'no' });
  // a second answer to the same permission is refused
  assert.equal((await request(r.host.socketPath, 'POST', '/answer', { request_id: p.request_id, behavior: 'allow' })).status, 404);
});

test('run executes in cwd and sends result as user message', async (t) => {
  const r = rig({ role: 'banto' });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const command = 'pwd; echo "out-$BANTO_SURFACE"; exit 3';
  const res = await request(r.host.socketPath, 'POST', '/run', { command });
  assert.equal(res.status, 202);
  const evs = await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'run_finished');
  assert.equal(lastEvent(evs, 'run_finished').exit, 3);
  assert.ok(evs.some((e) => e.event === 'run_started'));
  const m = await q.pull();
  assert.equal(m.message.role, 'user');
  const text = m.message.content;
  assert.equal(typeof text, 'string');
  // the command, and its output: the cwd and the env of claude
  for (const want of [command, `${r.cwd}\n`, 'out-sdk\n']) assert.ok((text as string).includes(want), `${want} in ${text}`);
});

test('run is refused for non banto', async (t) => {
  const r = rig({ role: 'lead' });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const res = await request(r.host.socketPath, 'POST', '/run', { command: 'touch ran' });
  assert.equal(res.status, 403);
  assert.throws(() => statSync(`${r.cwd}/ran`));
});

test('input after close is refused with 409', async (t) => {
  const r = rig({ lingerMs: 600000 });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  assert.equal((await request(r.host.socketPath, 'POST', '/close')).status, 200);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'still there?', input_id: 'i9' })).status, 409);
  assert.equal((await request(r.host.socketPath, 'POST', '/run', { command: 'true' })).status, 409);
  assert.equal((await request(r.host.socketPath, 'POST', '/answer', { request_id: 'x', behavior: 'allow' })).status, 409);
  assert.ok(q.closed);
});

test('input_passed is emitted when input reaches the query', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  // after the guard the host claims with the claude version and a pid; the fake query starts no claude, so the pid is
  // the host's own. /state shows the versions too.
  assert.deepEqual(r.bntCalls().filter((l) => l.startsWith('sdk claim')), [`sdk claim t1 --epoch 3 --pid ${process.pid} --cc-version 2.1.327`]);
  const st = (await request(r.host.socketPath, 'GET', '/state')).json<StateJson>();
  assert.equal(st.claude_code_version, '2.1.327');
  const pinned = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')).peerDependencies['@anthropic-ai/claude-agent-sdk'];
  assert.equal(st.sdk_version, pinned);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'hi', input_id: 'in-1' })).status, 202);
  // not taken yet, so no input_passed
  assert.ok(!(await eventsNow(r.host.socketPath, 0)).some((e) => e.event === 'input_passed'));
  const m = await q.pull();
  assert.equal(m.message.content, 'hi');
  const evs = await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'input_passed');
  assert.equal(lastEvent(evs, 'input_passed').input_id, 'in-1');
  assert.ok(evs.every((e, i) => e.seq === i + 1), 'seq counts up from 1');
});

test('interrupt reaches the query', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const res = await request(r.host.socketPath, 'POST', '/interrupt');
  assert.equal(res.status, 200);
  assert.equal(q.interrupts, 1);
});

test('input while working is sent after result', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  await request(r.host.socketPath, 'POST', '/input', { text: 'first', input_id: 'a' });
  assert.equal((await q.pull()).message.content, 'first');
  await request(r.host.socketPath, 'POST', '/input', { text: 'second', input_id: 'b' });
  const second = q.pull();
  assert.equal(await settled(second), false, 'nothing is passed while working');
  q.emit(result());
  assert.equal((await second).message.content, 'second');
});

test('stale socket is removed before listen', async (t) => {
  const r0 = rig();
  const sock = r0.host.socketPath;
  await r0.cleanup();
  t.after(() => rmSync(r0.dir, { recursive: true, force: true }));
  mkdirSync(dirname(sock), { recursive: true });
  // leave a socket that does not answer (SIGKILL the child that listens on it)
  const child = spawn(process.execPath, ['-e', `require('net').createServer().listen(${JSON.stringify(sock)}, () => console.log('ready'))`], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  await new Promise<void>((res) => child.stdout!.once('data', () => res()));
  const gone = new Promise((res) => child.once('exit', res));
  child.kill('SIGKILL');
  await gone;
  assert.ok(statSync(sock).isSocket());
  await assert.rejects(new Promise((res, rej) => net.connect(sock).once('connect', res).once('error', rej)));

  const r = rig({ env: { BANTO_ROOT: dirname(dirname(sock)) } });
  t.after(r.cleanup);
  assert.equal(r.host.socketPath, sock);
  await r.host.listening;
  assert.equal((await request(sock, 'GET', '/state')).status, 200);
  assert.equal(statSync(sock).mode & 0o777, 0o600);

  // a socket that answers means another host is there, so the start stops
  const r2 = rig({ env: { BANTO_ROOT: dirname(dirname(sock)) } });
  t.after(r2.cleanup);
  assert.notEqual(await r2.done, 0);
  assert.equal((await request(sock, 'GET', '/state')).status, 200);
});

test('claim passes claude pid from spawnClaudeCodeProcess', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  // what the SDK does to start claude: it calls the host's spawnClaudeCodeProcess (here with sleep)
  const spawnFn = q.params.options.spawnClaudeCodeProcess!;
  const ac = new AbortController();
  const child = spawnFn({ command: '/bin/sleep', args: ['30'], cwd: r.cwd, env: { PATH: '/usr/bin:/bin' }, signal: ac.signal }) as unknown as ChildProcess;
  t.after(() => {
    child.kill('SIGKILL');
  });
  assert.ok(child.pid && child.pid !== process.pid);
  q.ready();
  await untilIdle(r);
  assert.deepEqual(r.bntCalls().filter((l) => l.startsWith('sdk claim')), [`sdk claim t1 --epoch 3 --pid ${child.pid} --cc-version 2.1.327`]);
});

test('stale relaunch with existing session reports lost and does not start claude', async (t) => {
  // the conversation of --session-id exists (getSessionMessages returns rows)
  const r = rig({ history: async () => [{ uuid: 'u1' }] });
  t.after(r.cleanup);
  assert.notEqual(await r.done, 0);
  await assert.rejects(r.queried, /before query/, 'no query (claude) is started');
  assert.deepEqual(r.bntCalls(), ['sdk state t1 lost --why stale-relaunch --epoch 3']);

  // the same when the SDK refuses with "already in use"
  const r2 = rig();
  t.after(r2.cleanup);
  const q = await r2.queried;
  q.account.resolve(MAX_ACCOUNT);
  q.init.reject(new Error(`Session ID ${SESSION_ID} is already in use.`));
  assert.notEqual(await r2.done, 0);
  assert.deepEqual(r2.bntCalls(), ['sdk state t1 lost --why stale-relaunch --epoch 3']);
});

test('resume continues the conversation even when it exists', async (t) => {
  // --resume is for a conversation that exists, so the stale relaunch check does not apply
  const r = rig({ resume: true, history: async () => [{ uuid: 'u1' }] });
  t.after(r.cleanup);
  const q = await r.queried;
  assert.equal(q.params.options.resume, SESSION_ID);
  assert.equal(q.params.options.sessionId, undefined);
  q.ready();
  await untilIdle(r);
  assert.ok(!r.bntCalls().some((l) => l.includes('lost')), r.bntCalls().join('\n'));
});

test('state changes are reported to bnt in order after claim', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  await request(r.host.socketPath, 'POST', '/input', { text: 'hi', input_id: 'a' });
  await q.pull();
  q.emit(result());
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'state' && e.state === 'idle' && e.seq > 3);
  // wait until the last call of the chain (the idle report) has run
  for (let i = 0; i < 200 && r.bntCalls().length < 4; i++) await new Promise((res) => setTimeout(res, 10));
  assert.deepEqual(r.bntCalls().map((l) => l.replace(/--pid \d+ /, '')), [
    'sdk claim t1 --epoch 3 --cc-version 2.1.327',
    'sdk state t1 idle --pending 0 --epoch 3',
    'sdk state t1 working --pending 0 --epoch 3',
    'sdk state t1 idle --pending 0 --epoch 3',
  ]);
});

test('banto host runs sdk tick on its timer while idle', async (t) => {
  const r = rig({ args: ['--tick-ms', '20'] });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  // wait for the line (the timer fires every 20 ms), not for a fixed time
  for (let i = 0; i < 500 && !r.bntCalls().includes('sdk tick t1 --epoch 3'); i++) await new Promise((res) => setTimeout(res, 10));
  assert.ok(r.bntCalls().includes('sdk tick t1 --epoch 3'), r.bntCalls().join('\n'));
});

test('claude --tools and --plugin-dir map to options.tools and options.plugins', async (t) => {
  const r = rig({ claudeArgs: ['--plugin-dir', '/h/.local/share/banto/plugin', '--tools=Bash,Read,AskUserQuestion', '--permission-mode', 'auto'] });
  t.after(r.cleanup);
  const o = (await r.queried).params.options;
  assert.deepEqual(o.tools, ['Bash', 'Read', 'AskUserQuestion']);
  assert.deepEqual(o.plugins, [{ type: 'local', path: '/h/.local/share/banto/plugin' }]);
  assert.equal(o.permissionMode, 'auto');
  assert.equal(o.extraArgs, undefined);
});

test('hold refuses input and run with 409 handoff until released or expired', async (t) => {
  let now = 1_000_000;
  const r = rig({ now: () => now, args: ['--hold', 'handoff', '--hold-ttl-ms', '5000'] });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const sock = r.host.socketPath;
  // the launch arguments start it held
  assert.deepEqual((await request(sock, 'GET', '/state')).json<StateJson>().hold, { reason: 'handoff', since: 1_000_000, until: 1_005_000 });
  const refused = await request(sock, 'POST', '/input', { text: 'not yet', input_id: 'i0' });
  assert.equal(refused.status, 409);
  assert.equal(refused.json<Refusal>().reason, 'handoff');
  const run = await request(sock, 'POST', '/run', { command: 'true' });
  assert.equal(run.status, 409);
  assert.equal(run.json<Refusal>().reason, 'handoff');
  // released: accepted
  assert.deepEqual((await request(sock, 'POST', '/hold', { release: true })).json<{ hold: Hold | null }>(), { hold: null });
  assert.equal((await request(sock, 'GET', '/state')).json<StateJson>().hold, null);
  assert.equal((await request(sock, 'POST', '/input', { text: 'released', input_id: 'i1' })).status, 202);
  // POST /hold holds, and the hold ends by itself after until
  now = 2_000_000;
  assert.deepEqual((await request(sock, 'POST', '/hold', { reason: 'handoff', ttl_ms: 1000 })).json<{ hold: Hold | null }>(), {
    hold: { reason: 'handoff', since: 2_000_000, until: 2_001_000 },
  });
  assert.equal((await request(sock, 'POST', '/input', { text: 'held', input_id: 'i2' })).status, 409);
  now = 2_001_000;
  assert.equal((await request(sock, 'POST', '/input', { text: 'expired', input_id: 'i3' })).status, 202);
  const evs = (await eventsNow(sock, 0)).filter((e) => e.event === 'hold' || e.event === 'hold_released');
  assert.deepEqual(
    evs.map(({ seq: _s, ...e }) => e),
    [
      { event: 'hold', hold: { reason: 'handoff', since: 1_000_000, until: 1_005_000 } },
      { event: 'hold_released', reason: 'handoff', why: 'release' },
      { event: 'hold', hold: { reason: 'handoff', since: 2_000_000, until: 2_001_000 } },
      { event: 'hold_released', reason: 'handoff', why: 'expired' },
    ],
  );
});

test('input with through_hold passes while held', async (t) => {
  const r = rig({ args: ['--hold', 'handoff', '--hold-ttl-ms', '600000'] });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'start prompt', input_id: 'boot', through_hold: true })).status, 202);
  assert.equal((await q.pull()).message.content, 'start prompt');
});

test('close returns inputs that got no response as unprocessed', async (t) => {
  const r = rig({ lingerMs: 600000 });
  t.after(r.cleanup);
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  const sock = r.host.socketPath;
  await request(sock, 'POST', '/input', { text: 'answered', input_id: 'a' });
  await q.pull();
  q.emit({ type: 'assistant', message: { role: 'assistant', content: [] } });
  q.emit(result());
  await eventsUntil(sock, 0, (e) => e.event === 'state' && e.state === 'idle' && e.seq > 3);
  await request(sock, 'POST', '/input', { text: 'only passed', input_id: 'b' });
  await q.pull();
  await request(sock, 'POST', '/input', { text: 'left over', input_id: 'c' });
  const c = await request(sock, 'POST', '/close');
  assert.equal(c.status, 200);
  assert.deepEqual(c.json<{ unprocessed: Array<{ input_id: string; text: string }> }>().unprocessed, [
    { input_id: 'b', text: 'only passed' },
    { input_id: 'c', text: 'left over' },
  ]);
});

/** An assistant message as the SDK streams it: one content block per message */
function assistant(uuid: string, content: unknown[], parent: string | null = null): Record<string, unknown> {
  return { type: 'assistant', uuid, parent_tool_use_id: parent, message: { role: 'assistant', content }, session_id: SESSION_ID };
}
const TEXT = (text: string) => ({ type: 'text', text });
const TOOL_USE = { type: 'tool_use', id: 'tu1', name: 'Bash', input: { command: 'bnt ask --conv' } };

/** Emits the messages and waits until the host handled the last one; returns /state turn */
async function turnAfter(r: ReturnType<typeof rig>, q: Awaited<ReturnType<typeof rig>['queried']>, ms: Record<string, unknown>[]): Promise<StateJson['turn']> {
  for (const m of ms) q.emit(m);
  const last = ms[ms.length - 1];
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'sdk' && e.message !== null && (e.message as Record<string, unknown>).uuid === last.uuid);
  return (await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().turn;
}

async function passedInput(r: ReturnType<typeof rig>, input_id: string): Promise<Awaited<ReturnType<typeof rig>['queried']>> {
  const q = await r.queried;
  q.ready();
  await untilIdle(r);
  assert.equal((await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().turn, null);
  await request(r.host.socketPath, 'POST', '/input', { text: 'hi', input_id });
  await q.pull();
  return q;
}

test('turn keeps the text message uuid apart from the last assistant uuid', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await passedInput(r, 'in-1');
  const turn = await turnAfter(r, q, [assistant('u-text', [TEXT('Which one?')]), assistant('u-tool', [TOOL_USE])]);
  assert.deepEqual(turn, { input_id: 'in-1', assistant_uuid: 'u-tool', text_uuid: 'u-text' });
});

test('turn of a tool_use-only message has no text uuid', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await passedInput(r, 'in-1');
  const turn = await turnAfter(r, q, [assistant('u-tool', [TOOL_USE, TEXT('  ')])]);
  assert.deepEqual(turn, { input_id: 'in-1', assistant_uuid: 'u-tool', text_uuid: null });
});

test('a sub-agent assistant message does not change turn', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await passedInput(r, 'in-1');
  await turnAfter(r, q, [assistant('u-text', [TEXT('Which one?')])]);
  const turn = await turnAfter(r, q, [assistant('u-sub', [TEXT('sub-agent text')], 'tu9')]);
  assert.deepEqual(turn, { input_id: 'in-1', assistant_uuid: 'u-text', text_uuid: 'u-text' });
});

test('a new input resets turn', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await passedInput(r, 'in-1');
  await turnAfter(r, q, [assistant('u-text', [TEXT('Which one?')])]);
  q.emit(result());
  await request(r.host.socketPath, 'POST', '/input', { text: 'next', input_id: 'in-2' });
  await q.pull();
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'input_passed' && e.input_id === 'in-2');
  const turn = (await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().turn;
  assert.deepEqual(turn, { input_id: 'in-2', assistant_uuid: null, text_uuid: null });
});

/** A turn that ends on an API error: the top-level assistant message with `error`, then a result with is_error */
async function erroredTurn(r: ReturnType<typeof rig>, q: Awaited<ReturnType<typeof rig>['queried']>, error: string): Promise<void> {
  q.emit({ ...assistant('u-err', [TEXT('You have hit your limit')]), error });
  q.emit({ type: 'result', subtype: 'success', is_error: true, result: 'You have hit your limit', session_id: 's' });
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'sdk' && (e.message as Record<string, unknown>).type === 'result');
}

/** Starts a turn of in-1, queues `held` during it and ends the turn on the usage limit */
async function limitedWithQueued(r: ReturnType<typeof rig>): Promise<Awaited<ReturnType<typeof rig>['queried']>> {
  const q = await passedInput(r, 'in-1');
  await request(r.host.socketPath, 'POST', '/input', { text: 'held', input_id: 'in-2' });
  await erroredTurn(r, q, 'rate_limit');
  return q;
}

test('an input queued during a turn that hit the usage limit stays queued', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await limitedWithQueued(r);
  assert.equal(await settled(q.pull()), false, 'nothing is passed while the limit holds');
  const st = (await request(r.host.socketPath, 'GET', '/state')).json<StateJson>();
  assert.equal(st.state, 'idle');
  assert.equal(st.queued, 1);
  assert.equal(st.limit_hold, true);
  const evs = await eventsNow(r.host.socketPath, 0);
  assert.ok(!evs.some((e) => e.event === 'input_passed' && e.input_id === 'in-2'));
  assert.ok(evs.some((e) => e.event === 'limit_hold'));
});

test('a new input after the usage limit passes the held input first', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await limitedWithQueued(r);
  assert.equal((await request(r.host.socketPath, 'POST', '/input', { text: 'new', input_id: 'in-3' })).status, 202);
  assert.equal((await q.pull()).message.content, 'held');
  q.emit(result());
  assert.equal((await q.pull()).message.content, 'new');
  assert.equal((await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().limit_hold, false);
  assert.ok((await eventsNow(r.host.socketPath, 0)).some((e) => e.event === 'limit_released'));
});

test('a result without error releases the usage limit hold', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await limitedWithQueued(r);
  const next = q.pull();
  assert.equal(await settled(next), false);
  q.emit(result());
  assert.equal((await next).message.content, 'held');
});

test('an API error other than the usage limit passes the queued input at once', async (t) => {
  const r = rig();
  t.after(r.cleanup);
  const q = await passedInput(r, 'in-1');
  await request(r.host.socketPath, 'POST', '/input', { text: 'retry', input_id: 'in-2' });
  await erroredTurn(r, q, 'overloaded');
  assert.equal((await q.pull()).message.content, 'retry');
  assert.equal((await request(r.host.socketPath, 'GET', '/state')).json<StateJson>().limit_hold, false);
});
