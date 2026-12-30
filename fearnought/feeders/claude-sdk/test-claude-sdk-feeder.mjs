#!/usr/bin/env node
// feeders/claude-sdk/claude-sdk-feeder.mjs against a scripted stand-in for the
// Agent SDK, over its stdio: no credentials, no network.
//
//   node feeders/claude-sdk/test-claude-sdk-feeder.mjs
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const FEEDER = fileURLToPath(new URL('./claude-sdk-feeder.mjs', import.meta.url));
const FAKE = fileURLToPath(new URL('./fake-sdk.mjs', import.meta.url));
const TRANSLATOR = fileURLToPath(new URL('../claude-log/claude-to-events.py', import.meta.url));
const RECORDINGS = fileURLToPath(new URL('./recordings/claude-code-2.1.354/', import.meta.url));
const FIXTURES = fileURLToPath(new URL('../../crates/conversation-events/fixtures/claude-code/', import.meta.url));

const until = async (predicate, what) => {
  const deadline = Date.now() + 5000;
  for (;;) {
    const found = predicate();
    if (found) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
};

const dir = mkdtempSync(join(tmpdir(), 'claude-sdk-feeder-'));

// The one `claude` on the feeders' PATH.
const CLAUDE = join(dir, 'bin', 'claude');
mkdirSync(join(dir, 'bin'));
writeFileSync(CLAUDE, '');
chmodSync(CLAUDE, 0o755);
// What a session asks of the SDK to be Claude Code as a terminal runs it: its
// prompt, its executable, and no word on setting sources, so all of them load.
const CLAUDE_CODES_OWN = { systemPrompt: { type: 'preset', preset: 'claude_code' }, claude: CLAUDE };

// The feeder as the server runs it, on the stand-in: lines out, of events and
// replies; controls in. An API key in its environment must not reach the SDK.
function startFeeder(args, env = {}) {
  const record = join(dir, `record-${Math.random().toString(36).slice(2)}.jsonl`);
  const child = spawn(process.execPath, [FEEDER, ...args], { stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...process.env, PATH: `${join(dir, 'bin')}:/usr/bin:/bin`, FEARNOUGHT_CLAUDE_SDK: FAKE, FAKE_SDK_RECORD: record, ANTHROPIC_API_KEY: 'synthetic-key', ...env } });
  const feeder = { child, lines: [], replies: new Map(), stderr: '', next: 1 };
  createInterface({ input: child.stdout }).on('line', (line) => {
    const parsed = JSON.parse(line);
    if (parsed.type) feeder.lines.push(parsed);
    else feeder.replies.get(parsed.id)?.push(parsed);
  });
  child.stderr.on('data', (chunk) => { feeder.stderr += chunk; });
  // Every reply to one control, through the last.
  feeder.askAll = (control) => {
    const id = String(feeder.next++);
    const replies = [];
    feeder.replies.set(id, replies);
    child.stdin.write(JSON.stringify({ id, ...control }) + '\n');
    return until(() => replies.at(-1) && !replies.at(-1).more && replies, `the replies to ${control.control}`);
  };
  feeder.ask = async (control) => (await feeder.askAll(control))[0];
  feeder.release = () => writeFileSync(`${record}.release`, '');
  feeder.recorded = () => (existsSync(record) ? readFileSync(record, 'utf-8').split('\n').filter(Boolean).map((l) => JSON.parse(l)) : []);
  feeder.events = () => feeder.lines.filter((e) => e.type !== 'Hello');
  return feeder;
}

let feeder, thread;
const documents = (key) => feeder.events().filter((e) => e.type === 'StateSnapshot' && e.key === key).map((e) => e.snapshot);
const latest = (key, predicate = () => true, what = key) => until(() => documents(key).findLast(predicate), what);
const prompt = (text) => feeder.ask({ control: 'run', threadId: thread, input: { messages: [{ id: `m-${text}`, role: 'user', content: text }] } });
const idle = () => latest('status', (s) => s === 'idle' && feeder.events().at(-1)?.key === 'status', 'the turn to end');

before(async () => {
  feeder = startFeeder(['--new', '--cwd', '/w']);
  await until(() => feeder.stderr.includes('turns of history'), 'the feeder to take controls');
  thread = feeder.lines.find((e) => e.type === 'Hello' && e.threadId).threadId;
});

after(() => {
  feeder?.child.kill();
  rmSync(dir, { recursive: true, force: true });
});

test('a feeder that asks for nothing gives the acknowledgement the SDK requires of it', async () => {
  const unattended = startFeeder(['--new', '--cwd', '/w', '--permission-mode', 'bypassPermissions']);
  try {
    const opened = await until(() => unattended.recorded().find((r) => r.call === 'query' && r.permissionMode === 'bypassPermissions'), 'the query');
    assert.equal(opened.skipPermissions, true);
  } finally {
    unattended.child.kill();
  }
});

test('the feeder declares itself and its session, on OAuth credentials', async () => {
  assert.deepEqual(feeder.lines[0], { type: 'Hello', contract: 2, capabilities: { input: true } });
  const declared = await until(() => feeder.lines.findLast((e) => e.type === 'Hello' && e.title), 'the session title');
  assert.deepEqual(declared, { type: 'Hello', contract: 2, threadId: thread, cwd: '/w', title: 'Synthetic session',
    capabilities: { input: true, modes: ['steer', 'queue'], withdraw: true, commands: true, roots: [{ path: '/w', local: true }] } });
  const [opened] = feeder.recorded().filter((r) => r.call === 'query');
  assert.deepEqual(opened, { call: 'query', cwd: '/w', sessionId: thread, permissionMode: 'default', apiKey: false, ...CLAUDE_CODES_OWN });
  const commands = await latest('commands');
  assert.deepEqual(commands.find((c) => c.name === 'compact'), { name: 'compact', description: 'Compact the conversation', hint: '[instructions]',
    insert: '/compact ' });
});

test('a prompt goes to the session and its answer streams back', async () => {
  assert.deepEqual((await prompt('hello')).result, { accepted: true });
  await idle();
  const said = feeder.events().filter((e) => e.type === 'TextMessageStart').map((e) => [e.messageId, e.role]);
  assert.deepEqual(said.slice(-2), [['m-hello', 'user'], ['msg_1', 'assistant']]);
  assert.ok(feeder.events().some((e) => e.type === 'TextMessageContent' && e.delta === 'echo: hello'));
  assert.ok(feeder.lines.every((e) => e.seq === undefined), 'the server numbers events');
  assert.equal(feeder.recorded().find((r) => r.call === 'prompt').message.message.content, 'hello');
  assert.deepEqual((await feeder.ask({ control: 'run', threadId: thread, input: {} })).error, { kind: 'refused', reason: 'no user message' });
});

test('an approval is an interrupt, and the first answer goes to the SDK', async () => {
  await prompt('ask');
  const finished = await until(() => feeder.events().findLast((e) => e.type === 'RunFinished' && e.outcome?.type === 'interrupt'), 'the interrupt');
  const [interrupt] = finished.outcome.interrupts;
  assert.deepEqual([interrupt.reason, interrupt.message, interrupt.toolCallId], ['approval', 'Run make test?', 'toolu_2']);
  assert.deepEqual(interrupt.responseSchema.properties.decision.oneOf.map((o) => o.const), ['allow', 'allowSession', 'deny']);
  const answer = (decision) => ({ control: 'run', threadId: thread, input: { resume: [{ interruptId: interrupt.id, status: 'resolved', payload: { decision } }] } });
  assert.equal((await feeder.ask(answer('maybe'))).error.kind, 'refused');
  assert.deepEqual((await feeder.ask(answer('allowSession'))).result, { accepted: true });
  assert.equal((await feeder.ask(answer('deny'))).error.kind, 'conflict');
  const decided = await until(() => feeder.recorded().find((r) => r.call === 'canUseTool'), 'the decision');
  assert.deepEqual(decided.decision, { behavior: 'allow', updatedInput: { command: 'make test' },
    updatedPermissions: [{ type: 'addRules', rules: [{ toolName: 'Bash' }] }] });
  await idle();
  const result = feeder.events().findLast((e) => e.type === 'ToolCallResult');
  assert.deepEqual([result.toolCallId, result.status, result.content], ['toolu_2', 'ok', 'tests pass']);
});

test('a background task is listed, its output read in parts, and it stops', async () => {
  await prompt('task');
  const [task] = await latest('tasks', ([t]) => t?.status === 'completed', 'the ended task');
  assert.deepEqual([task.id, task.kind, task.title, task.awaited], ['k1', 'shell', 'make serve', false]);
  assert.deepEqual(task.output.url, `/threads/${thread}/tasks/k1/output`);
  const parts = await feeder.askAll({ control: 'read-output', threadId: thread, taskId: 'k1' });
  assert.deepEqual(parts.map((p) => p.result), [{ data: 'serving\n', mediaType: 'text/x-ansi' }]);
  assert.deepEqual((await feeder.ask({ control: 'stop-task', threadId: thread, taskId: 'k1' })).result, { stopped: true });
  assert.ok(feeder.recorded().some((r) => r.call === 'stopTask' && r.id === 'k1'));
  assert.equal((await feeder.ask({ control: 'stop-task', threadId: thread, taskId: 'k9' })).error.kind, 'not_found');
  assert.equal((await feeder.ask({ control: 'search', threadId: thread, query: 'x', limit: 5 })).error.kind, 'not_found');
  assert.equal((await feeder.ask({ control: 'stop', threadId: 'another' })).error.kind, 'not_found');
  await idle();
});

test('an output is read in parts cut between characters, and an empty one is read too', async () => {
  await prompt('task big');
  await latest('tasks', (ts) => ts.some((t) => t.id === 'k2' && t.status === 'completed'), 'the big task');
  const parts = await feeder.askAll({ control: 'read-output', threadId: thread, taskId: 'k2' });
  assert.equal(parts.length, 3);
  assert.ok(parts.every((p) => Buffer.byteLength(p.result.data) <= 256 * 1024 && !p.result.data.includes('\ufffd')));
  assert.equal(parts.map((p) => p.result.data).join(''), 'é'.repeat(300000));
  await idle();
  await prompt('task empty');
  await latest('tasks', (ts) => ts.some((t) => t.id === 'k3' && t.status === 'completed'), 'the empty task');
  assert.deepEqual((await feeder.askAll({ control: 'read-output', threadId: thread, taskId: 'k3' })).map((p) => p.result),
    [{ data: '', mediaType: 'text/x-ansi' }]);
  await idle();
});

test('a subagent is a child thread, linked from its task', async () => {
  await prompt('subagent');
  await idle();
  const child = 'agent-toolu_agent';
  const parent = { threadId: thread, toolCallId: 'toolu_agent' };
  const declared = feeder.lines.find((e) => e.type === 'Hello' && e.threadId === child);
  assert.deepEqual(declared, { type: 'Hello', contract: 2, threadId: child, cwd: '/w', capabilities: { input: false, roots: [{ path: '/w', local: true }] }, parent });
  const mine = feeder.events().filter((e) => e.threadId === child);
  assert.deepEqual(mine.map((e) => e.type), ['RunStarted', 'TextMessageStart', 'TextMessageContent', 'TextMessageEnd',
    'TextMessageStart', 'TextMessageContent', 'TextMessageEnd', 'RunFinished']);
  assert.deepEqual(mine[0].parent, parent);
  assert.deepEqual(mine.filter((e) => e.type === 'TextMessageContent').map((e) => e.delta), ['Find the entry point', 'main.rs it is']);
  const task = (await latest('tasks', (ts) => ts.some((t) => t.id === 'a1'))).find((t) => t.id === 'a1');
  assert.deepEqual([task.kind, task.toolCallId, task.childThreadId, task.status], ['subagent', 'toolu_agent', child, 'completed']);
  assert.ok(!feeder.events().some((e) => e.threadId === thread && e.delta === 'main.rs it is'), 'the subagent stays out of the main thread');
});

test('stop while an approval waits denies it and drops a queued prompt', async () => {
  await prompt('ask');
  await until(() => feeder.recorded().filter((r) => r.call === 'prompt' && r.message.message.content === 'ask').length === 2, 'the second ask');
  await until(() => feeder.events().at(-1)?.key === 'status' && feeder.events().at(-1).snapshot === 'requires_action', 'the approval');
  const queued = await feeder.ask({ control: 'run', threadId: thread, input: { mode: 'queue', messages: [{ id: 'm-later', role: 'user', content: 'later' }] } });
  assert.deepEqual(queued.result, { accepted: true });
  assert.deepEqual((await feeder.ask({ control: 'stop', threadId: thread })).result, { stopped: true });
  const decisions = await until(() => { const d = feeder.recorded().filter((r) => r.call === 'canUseTool'); return d.length === 2 && d; }, 'the denial');
  assert.deepEqual(decisions[1].decision, { behavior: 'deny', message: 'The user stopped the turn.' });
  await idle();
  assert.ok(!feeder.recorded().some((r) => r.call === 'prompt' && r.message.message.content === 'later'), 'the queued prompt never went');
});

test('a queued prompt is withdrawn before it starts, and not after', async () => {
  const run = (id, text, mode) => feeder.ask({ control: 'run', threadId: thread, input: { mode, messages: [{ id, role: 'user', content: text }] } });
  const withdraw = (messageId) => feeder.ask({ control: 'withdraw', threadId: thread, messageId });
  const prompted = () => feeder.recorded().filter((r) => r.call === 'prompt').map((r) => r.message.message.content);
  const interrupts = () => feeder.recorded().filter((r) => r.call === 'interrupt').length;
  const [before, interrupted] = [prompted().length, interrupts()];
  await run('m-w-hold', 'hold');
  await until(() => prompted().length === before + 1, 'the held turn');
  await run('m-w-first', 'first', 'queue');
  await run('m-w-second', 'hold', 'queue');
  assert.deepEqual((await withdraw('m-w-first')).result, { withdrawn: true });
  assert.deepEqual((await withdraw('m-w-first')).result, { withdrawn: false });
  feeder.release();
  await until(() => prompted().length === before + 2, 'the second prompt');
  assert.deepEqual(prompted().slice(before), ['hold', 'hold']);
  assert.ok(!feeder.events().some((e) => e.messageId === 'm-w-first'), 'the withdrawn prompt never showed');

  assert.deepEqual((await withdraw('m-w-second')).result, { withdrawn: false });
  assert.deepEqual((await withdraw('m-nowhere')).result, { withdrawn: false });
  assert.equal(documents('status').at(-1), 'running');
  assert.equal(interrupts(), interrupted, 'the started turn runs on');
  feeder.release();
  await idle();
  assert.deepEqual(prompted().slice(before), ['hold', 'hold']);
});

test('stop interrupts the turn, which ends cancelled', async () => {
  await prompt('hang');
  await until(() => feeder.recorded().some((r) => r.call === 'prompt' && r.message.message.content === 'hang'), 'the hanging turn');
  assert.deepEqual((await feeder.ask({ control: 'stop', threadId: thread })).result, { stopped: true });
  await until(() => feeder.events().findLast((e) => e.type === 'RunFinished')?.outcome?.type === 'cancelled', 'the cancelled run');
  assert.ok(feeder.recorded().some((r) => r.call === 'interrupt'));
  assert.deepEqual((await feeder.ask({ control: 'stop', threadId: thread })).result, { stopped: false });
});

// What the SDK sent for real turns of Claude Code 2.1.354, against an API that
// refused them (record-turns.mjs).
const recorded = (name) => readFileSync(join(RECORDINGS, `${name}.jsonl`), 'utf-8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
const REFUSED = { weekly: 'usage_limit_reached', today: 'usage_limit_reached', 'five-hour': 'usage_limit_reached', auth: 'authentication_failed',
  'no-login': 'no_credential', 'bad-request': 'invalid_request_error', 'server-error': 'server_error' };
for (const [name, code] of Object.entries(REFUSED)) {
  test(`a turn refused (${name}) ends in an error in Claude Code's words, said once`, async () => {
    const from = feeder.events().length;
    await prompt(`recorded ${name}`);
    await idle();
    const turn = feeder.events().slice(from);
    const result = recorded(name).at(-1);
    const limit = recorded(name).find((m) => m.type === 'rate_limit_event')?.rate_limit_info;
    assert.deepEqual(turn.filter((e) => e.type.startsWith('Run')).map(({ runId, timestamp, ...e }) => e), [
      { type: 'RunStarted', threadId: thread },
      { type: 'RunError', threadId: thread, message: result.result, code, ...(limit ? { resetsAt: limit.resetsAt * 1000 } : {}) },
    ]);
    assert.ok(!turn.some((e) => e.type === 'TextMessageStart' && e.role === 'assistant'), 'the error is not a message too');
    assert.deepEqual((await feeder.ask({ control: 'stop', threadId: thread })).result, { stopped: false }, 'the turn is over');
  });
}

test('a turn that ends well publishes the account\'s usage windows', async () => {
  const from = feeder.events().length;
  await prompt('recorded ok');
  await idle();
  assert.deepEqual(feeder.events().slice(from).filter((e) => e.type.startsWith('Run')).map((e) => e.type), ['RunStarted', 'RunFinished']);
  assert.deepEqual(documents('rate-limits'), [recorded('ok').find((m) => m.type === 'rate_limit_event').rate_limit_info]);
});

test('a session takes the settings, the MCP servers and the claude it is given', async () => {
  const servers = { mine: { type: 'stdio', command: 'mine', args: ['mcp'] } };
  const given = startFeeder(['--new', '--cwd', '/w', '--settings', 'user,project', '--settings-file', '/w/overlay.json',
    '--mcp-servers', JSON.stringify(servers), '--claude', '/opt/claude']);
  const isolated = startFeeder(['--new', '--cwd', '/w', '--settings', ''], { PATH: '/usr/bin:/bin' });
  try {
    const asked = async (from) => {
      await until(() => from.recorded().length, 'the session');
      const { settingSources, settings, mcpServers, claude } = from.recorded()[0];
      return { settingSources, settings, mcpServers, claude };
    };
    assert.deepEqual(await asked(given), { settingSources: ['user', 'project'], settings: '/w/overlay.json', mcpServers: servers, claude: '/opt/claude' });
    assert.deepEqual(await asked(isolated), { settingSources: [], settings: undefined, mcpServers: undefined, claude: undefined });
  } finally {
    given.child.kill();
    isolated.child.kill();
  }
});

test('a resumed session reads its history through the log translator', async () => {
  const config = join(dir, 'claude');
  const session = 'checklist';
  const transcript = readdirJsonl(join(FIXTURES, session));
  mkdirSync(join(config, 'projects', 'synthetic'), { recursive: true });
  const id = transcript.replace(/\.jsonl$/, '');
  copyFileSync(join(FIXTURES, session, transcript), join(config, 'projects', 'synthetic', transcript));
  const resumed = startFeeder(['--session', id], { CLAUDE_CONFIG_DIR: config });
  try {
    await until(() => resumed.stderr.includes('turns of history'), 'the resumed feeder to take controls');
    const replayed = execFileSync('python3', [TRANSLATOR, join(config, 'projects', 'synthetic', transcript)], { encoding: 'utf-8' })
      .split('\n').filter(Boolean).map((l) => JSON.parse(l)).filter((e) => e.type !== 'Hello' && e.threadId === id)
      .map(({ seq, source, ...event }) => event);
    const served = resumed.events().slice(0, replayed.length);
    assert.deepEqual(served, replayed);
    assert.match(resumed.stderr, new RegExp(`${replayed.filter((e) => e.type === 'RunStarted').length} turns of history`));
    const { cwd, ...asked } = resumed.recorded().find((r) => r.call === 'query');
    assert.deepEqual(asked, { call: 'query', resume: id, permissionMode: 'default', apiKey: false, ...CLAUDE_CODES_OWN });
  } finally {
    resumed.child.kill();
  }
});

test('a new session starts with the id it is given', async () => {
  const id = '5e5e5e5e-5e5e-4e5e-8e5e-5e5e5e5e5e5e';
  const chosen = startFeeder(['--new', '--session-id', id, '--cwd', '/w']);
  try {
    await until(() => chosen.stderr.includes('turns of history'), 'the new feeder to take controls');
    assert.equal(chosen.lines.find((e) => e.type === 'Hello' && e.threadId).threadId, id);
    assert.equal(chosen.recorded().find((r) => r.call === 'query').sessionId, id);
  } finally {
    chosen.child.kill();
  }
});

test('an id is refused for a session that is resumed', async () => {
  const id = '5e5e5e5e-5e5e-4e5e-8e5e-5e5e5e5e5e5e';
  for (const args of [['--session', id, '--session-id', id], ['--session-id', id], ['--new', '--session-id', 'not-a-uuid']]) {
    const refused = startFeeder(args);
    const code = await new Promise((resolve) => refused.child.on('exit', resolve));
    assert.equal(code, 2, args.join(' '));
  }
});

function readdirJsonl(path) {
  return execFileSync('ls', [path], { encoding: 'utf-8' }).split('\n').find((f) => f.endsWith('.jsonl'));
}
