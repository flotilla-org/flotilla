#!/usr/bin/env node
// The Codex feeder against a scripted fake app-server, over its stdio.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { fakeAppServer } from './fake-app-server.mjs';

const FEEDER = fileURLToPath(new URL('./codex-feeder.mjs', import.meta.url));
const FAKE_CODEX = fileURLToPath(new URL('./fake-codex.mjs', import.meta.url));
const MAIN = 'th-main';
const CHILD = 'th-child';

const skills = [[{ name: 'lint', description: 'Lint the code', shortDescription: 'Lint', enabled: true, path: '/s/lint', scope: 'repo' },
  { name: 'off', description: 'Disabled', enabled: false, path: '/s/off', scope: 'repo' }]];
const answered = [];
const readLimits = { rateLimits: { limitId: 'codex', primary: { usedPercent: 25, windowDurationMins: 300, resetsAt: 1800000000 }, secondary: null },
  rateLimitsByLimitId: null };
const app = fakeAppServer({
  'thread/start': () => ({ thread: { id: MAIN } }),
  'thread/list': () => ({ data: [{ id: MAIN, name: 'Main', cwd: '/w' }, { id: 'th-other', preview: 'Other', cwd: '/w' }], nextCursor: null }),
  'skills/list': () => ({ data: [{ cwd: '/w', skills: skills[0], errors: [] }] }),
  'thread/backgroundTerminals/terminate': () => ({ terminated: true }),
  'account/rateLimits/read': () => readLimits,
  fuzzyFileSearch: () => ({ files: [
    { root: '/w', path: 'src/lib.rs', match_type: 'file', file_name: 'lib.rs', score: 9, indices: null },
    { root: '/w', path: 'src', match_type: 'directory', file_name: 'src', score: 5, indices: null }] }),
}, (response) => answered.push(response));

const until = async (predicate, what) => {
  const deadline = Date.now() + 5000;
  for (;;) {
    const found = predicate();
    if (found) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
};
const requested = async (method, match = () => true) => (await until(() => app.requests.findLast((r) => r.method === method && match(r.params)), method)).params;

// The feeder as the server runs it: lines out, of events and replies; controls in.
function startFeeder(args) {
  const child = spawn(process.execPath, [FEEDER, ...args], { stdio: ['pipe', 'pipe', 'pipe'] });
  const feeder = { child, lines: [], replies: new Map(), stderr: '', next: 1 };
  createInterface({ input: child.stdout }).on('line', (line) => {
    const parsed = JSON.parse(line);
    if (parsed.type) feeder.lines.push(parsed);
    else feeder.replies.get(parsed.id)?.(parsed);
  });
  child.stderr.on('data', (chunk) => { feeder.stderr += chunk; });
  feeder.ask = (control) => new Promise((resolve) => {
    const id = String(feeder.next++);
    feeder.replies.set(id, resolve);
    child.stdin.write(JSON.stringify({ id, ...control }) + '\n');
  });
  // A thread's events, and its declarations, in the order written.
  feeder.thread = (id) => feeder.lines.filter((e) => e.threadId === id);
  feeder.declared = (id) => feeder.thread(id).findLast((e) => e.type === 'Hello');
  return feeder;
}

let feeder;
const documents = (events, key) => events.filter((e) => e.type === 'StateSnapshot' && e.key === key).map((e) => e.snapshot);
const latest = (thread, key, predicate = () => true, what = key) => until(() => documents(feeder.thread(thread), key).findLast(predicate), what);
const prompt = (thread, text, to = feeder) => to.ask({ control: 'run', threadId: thread, input: { messages: [{ id: `m-${text}`, role: 'user', content: text }] } });

before(async () => {
  const port = await app.listen();
  feeder = startFeeder(['--url', `ws://127.0.0.1:${port}`, '--new', '--cwd', '/w', '--model', 'gpt-test']);
  await until(() => feeder.stderr.includes(`thread ${MAIN}:`), 'the feeder to take controls');
});

after(() => {
  feeder?.child.kill();
  app.close();
});

test('the feeder declares itself first, and the main thread offers commands and file search', async () => {
  assert.deepEqual(feeder.lines[0], { type: 'Hello', contract: 2, capabilities: { input: true } });
  assert.deepEqual((await requested('initialize')).capabilities, { experimentalApi: true });
  assert.deepEqual(await requested('thread/start'), { cwd: '/w', model: 'gpt-test' });
  const hello = feeder.declared(MAIN);
  assert.equal(hello.capabilities.commands, true);
  assert.deepEqual(hello.capabilities.roots, [{ path: '/w', local: true, search: true }]);
  assert.deepEqual([hello.title, hello.cwd], ['Main', '/w']);
  assert.ok(feeder.lines.every((e) => e.seq === undefined), 'the server numbers events');
  const commands = await latest(MAIN, 'commands');
  assert.deepEqual(commands.find((c) => c.name === 'compact'), { name: 'compact', description: 'Summarize the conversation to free context', insert: '/compact ' });
  assert.equal(commands.find((c) => c.name === 'review').hint, '[instructions]');
  assert.deepEqual(commands.filter((c) => c.group === 'Skills'), [{ name: 'lint', description: 'Lint', insert: '$lint ', group: 'Skills' }]);
});

test('the account\'s rate limits are published as the app-server reports them: read once, then each update', async () => {
  assert.deepEqual(await latest(MAIN, 'rate-limits'), readLimits);
  const update = { rateLimits: { limitId: 'codex', primary: { usedPercent: 31, windowDurationMins: 300, resetsAt: 1800000000 } } };
  app.notify('account/rateLimits/updated', update);
  assert.deepEqual(await latest(MAIN, 'rate-limits', (d) => d.rateLimits.primary.usedPercent === 31, 'the update'), update);
});

test('a skills change republishes the commands', async () => {
  skills[0] = [...skills[0], { name: 'deploy', description: 'Deploy it', enabled: true, path: '/s/deploy', scope: 'user' }];
  app.notify('skills/changed', {});
  const commands = await latest(MAIN, 'commands', (c) => c.some((e) => e.name === 'deploy'), 'the new skill');
  assert.deepEqual(commands.at(-1), { name: 'deploy', description: 'Deploy it', insert: '$deploy ', group: 'Skills' });
  assert.equal((await requested('skills/list', (p) => p.forceReload)).forceReload, true);
});

test('command texts become app-server calls and other text goes as typed', async () => {
  assert.deepEqual((await prompt(MAIN, '/compact')).result, { accepted: true });
  assert.deepEqual((await requested('thread/compact/start')), { threadId: MAIN });
  assert.ok(feeder.thread(MAIN).some((e) => e.type === 'Custom' && e.name === 'command' && e.value.name === 'compact'));
  await prompt(MAIN, '/review the parser');
  assert.deepEqual(await requested('review/start'), { threadId: MAIN, target: { type: 'custom', instructions: 'the parser' } });
  await prompt(MAIN, '/review-branch main');
  assert.deepEqual((await requested('review/start', (p) => p.target.type === 'baseBranch')).target, { type: 'baseBranch', branch: 'main' });
  await prompt(MAIN, '/init');
  assert.match((await requested('turn/start', (p) => p.clientUserMessageId === 'm-/init')).input[0].text, /AGENTS\.md/);
  await prompt(MAIN, '/plan fast');
  assert.deepEqual((await requested('turn/start', (p) => p.clientUserMessageId === 'm-/plan fast')).input, [{ type: 'text', text: '/plan fast' }]);
  assert.deepEqual((await feeder.ask({ control: 'run', threadId: MAIN, input: {} })).error, { kind: 'refused', reason: 'no user message' });
});

test('a plan update is the checklist', async () => {
  app.notify('turn/plan/updated', { threadId: MAIN, turnId: 't0', explanation: null,
    plan: [{ step: 'Read the code', status: 'completed' }, { step: 'Fix it', status: 'inProgress' }, { step: 'Test it', status: 'pending' }] });
  assert.deepEqual(await latest(MAIN, 'checklist'), [
    { id: '1', content: 'Read the code', status: 'completed' },
    { id: '2', content: 'Fix it', status: 'in_progress' },
    { id: '3', content: 'Test it', status: 'pending' }]);
});

test('an approval is an interrupt, and its answer goes to Codex', async () => {
  app.notify('turn/started', { threadId: MAIN, turn: { id: 't-ask', items: [], status: 'inProgress' } });
  const asked = app.ask('item/commandExecution/requestApproval', { threadId: MAIN, turnId: 't-ask', itemId: 'cmd-ask', reason: 'Run the tests?' });
  const finished = await until(() => feeder.thread(MAIN).findLast((e) => e.type === 'RunFinished' && e.outcome?.type === 'interrupt'), 'the interrupt');
  const [interrupt] = finished.outcome.interrupts;
  assert.deepEqual([interrupt.id, interrupt.reason, interrupt.message, interrupt.toolCallId], [String(asked), 'approval', 'Run the tests?', 'cmd-ask']);
  assert.equal(await latest(MAIN, 'status', (s) => s === 'requires_action'), 'requires_action');
  const answer = (decision) => ({ control: 'run', threadId: MAIN, input: { resume: [{ interruptId: interrupt.id, status: 'resolved', payload: { decision } }] } });
  assert.deepEqual((await feeder.ask(answer('maybe'))).error.kind, 'refused');
  assert.deepEqual((await feeder.ask(answer('accept'))).result, { accepted: true });
  assert.deepEqual(await until(() => answered.find((r) => r.id === asked), 'the answer'), { id: asked, result: { decision: 'accept' } });
  const resumed = feeder.thread(MAIN).findLast((e) => e.type === 'RunStarted');
  assert.deepEqual(resumed.input, { resume: [{ interruptId: interrupt.id, status: 'resolved', payload: { decision: 'accept' } }] });
  assert.equal((await feeder.ask(answer('decline'))).error.kind, 'conflict');
  app.notify('turn/completed', { threadId: MAIN, turn: { id: 't-ask', items: [], status: 'completed' } });
});

test('a question is an interrupt whose every answer must be given', async () => {
  const asked = app.ask('item/tool/requestUserInput', { threadId: MAIN, turnId: 't-q', itemId: 'q-item', questions: [
    { id: 'colour', header: 'Colour', question: 'Which colour?', options: [{ label: 'Red', description: 'Warm' }, { label: 'Blue' }], isOther: true }] });
  const finished = await until(() => feeder.thread(MAIN).findLast((e) => e.outcome?.interrupts?.some((i) => i.id === String(asked))), 'the question');
  const question = finished.outcome.interrupts.find((i) => i.id === String(asked));
  assert.equal(question.reason, 'question');
  assert.deepEqual(question.responseSchema.required, ['colour']);
  assert.match(finished.runId, /^th-main\.\d+$/, 'a run outside a turn is named for its thread');
  const answer = (payload) => ({ control: 'run', threadId: MAIN, input: { resume: [{ interruptId: String(asked), status: 'resolved', payload }] } });
  assert.equal((await feeder.ask(answer({ shape: 'Round' }))).error.kind, 'refused');
  assert.equal((await feeder.ask(answer({ colour: 3 }))).error.kind, 'refused');
  assert.equal((await feeder.ask(answer({ colour: 'Red', shape: 'Round' }))).error.kind, 'refused');
  assert.deepEqual((await feeder.ask(answer({ colour: 'Teal' }))).result, { accepted: true });
  assert.deepEqual(await until(() => answered.find((r) => r.id === asked), 'the answer'), { id: asked, result: { answers: { colour: { answers: ['Teal'] } } } });
});

test('a feeder without an app-server to reach, or with a bad flag, exits at once', async () => {
  const url = ['--url', 'ws://127.0.0.1:1'];
  for (const args of [[], [...url, '--approval', 'sometimes'], [...url, '--new', '--model'], ['--url'], [...url, '--spawn'], [...url, '--codex', 'codex'], [...url, '--config', 'a=1'], ['--spawn', '--new', '--config']]) {
    const child = spawn(process.execPath, [FEEDER, ...args], { stdio: ['ignore', 'ignore', 'pipe'] });
    const code = await new Promise((resolve) => child.on('exit', resolve));
    assert.equal(code, 2, args.join(' '));
  }
});

test('a subagent is a task and a child thread, and stops', async () => {
  app.notify('turn/started', { threadId: MAIN, turn: { id: 't1', items: [], status: 'inProgress' } });
  app.notify('item/started', { threadId: MAIN, turnId: 't1', startedAtMs: 1000, item: { type: 'collabAgentToolCall', id: 'call-spawn',
    tool: 'spawnAgent', status: 'inProgress', senderThreadId: MAIN, receiverThreadIds: [], prompt: 'Audit the lexer', agentsStates: {} } });
  // The child's first events can come before the call that names it.
  app.notify('turn/started', { threadId: CHILD, turn: { id: 'ct1', items: [], status: 'inProgress' } });
  app.notify('item/completed', { threadId: CHILD, turnId: 'ct1', item: { type: 'agentMessage', id: 'cm1', text: 'Reading the lexer.' } });
  const childAsks = app.ask('item/commandExecution/requestApproval', { threadId: CHILD, turnId: 'ct1', itemId: 'cmd-child', reason: 'Read the lexer?' });
  app.notify('item/completed', { threadId: MAIN, turnId: 't1', completedAtMs: 2000, item: { type: 'collabAgentToolCall', id: 'call-spawn',
    tool: 'spawnAgent', status: 'completed', senderThreadId: MAIN, receiverThreadIds: [CHILD], prompt: 'Audit the lexer',
    agentsStates: { [CHILD]: { status: 'running', message: null } } } });
  const [task] = await latest(MAIN, 'tasks');
  assert.deepEqual(task, { id: CHILD, kind: 'subagent', title: 'Audit the lexer', status: 'running', startedAt: 2000,
    toolCallId: 'call-spawn', childThreadId: CHILD, awaited: false });
  assert.ok(feeder.thread(MAIN).some((e) => e.type === 'ToolCallStart' && e.toolCallId === 'call-spawn' && e.kind === 'agent'));

  const child = feeder.declared(CHILD);
  assert.deepEqual(child.parent, { threadId: MAIN, toolCallId: 'call-spawn' });
  assert.deepEqual(child.capabilities, { input: false, roots: [{ path: '/w', local: true, search: true }] });
  assert.ok(feeder.thread(CHILD).indexOf(child) < feeder.thread(CHILD).findIndex((e) => e.type !== 'Hello'), 'declared before its events');
  assert.deepEqual(feeder.thread(CHILD).find((e) => e.type === 'RunStarted').parent, { threadId: MAIN, toolCallId: 'call-spawn' });
  await until(() => feeder.thread(CHILD).some((e) => e.type === 'TextMessageContent' && e.delta === 'Reading the lexer.'), 'the child message');
  // Its approval, asked before its thread was known, waited for it.
  const asked = (thread) => feeder.thread(thread).filter((e) => e.outcome?.type === 'interrupt').flatMap((e) => e.outcome.interrupts.map((i) => i.id));
  assert.ok(asked(CHILD).includes(String(childAsks)), 'the approval is the child\'s');
  assert.ok(!asked(MAIN).includes(String(childAsks)), 'and not the main thread\'s');
  // A subagent's checklist is its own thread's.
  app.notify('turn/plan/updated', { threadId: CHILD, turnId: 'ct1', plan: [{ step: 'Scan tokens', status: 'inProgress' }] });
  assert.deepEqual(await latest(CHILD, 'checklist'), [{ id: '1', content: 'Scan tokens', status: 'in_progress' }]);
  assert.equal((await prompt(CHILD, 'hello')).error.kind, 'conflict');

  assert.deepEqual((await feeder.ask({ control: 'stop-task', threadId: MAIN, taskId: CHILD })).result, { stopped: true });
  assert.deepEqual(await requested('turn/interrupt'), { threadId: CHILD, turnId: 'ct1' });
  app.notify('turn/completed', { threadId: CHILD, turn: { id: 'ct1', items: [], status: 'interrupted' } });
  const [stopped] = await latest(MAIN, 'tasks', ([t]) => t.status !== 'running', 'the stopped task');
  assert.equal(stopped.status, 'cancelled');
  assert.equal(typeof stopped.endedAt, 'number');
  assert.deepEqual((await feeder.ask({ control: 'stop-task', threadId: MAIN, taskId: 'nothing' })).error, { kind: 'not_found', reason: 'no task nothing' });
  assert.equal((await feeder.ask({ control: 'read-output', threadId: MAIN, taskId: CHILD })).error.kind, 'not_found');
  assert.equal((await feeder.ask({ control: 'stop', threadId: 'th-nowhere' })).error.kind, 'not_found');
  assert.equal((await feeder.ask({ control: 'unheard-of', threadId: MAIN })).error.kind, 'not_found');
});

test('a terminal left running is a task until it ends', async () => {
  app.notify('item/started', { threadId: MAIN, turnId: 't1', startedAtMs: 3000, item: { type: 'commandExecution', id: 'cmd-dev',
    command: 'npm run dev', cwd: '/w', processId: '4242', source: 'unifiedExecStartup', status: 'inProgress', commandActions: [] } });
  app.notify('item/started', { threadId: MAIN, turnId: 't1', item: { type: 'commandExecution', id: 'cmd-ls',
    command: 'ls', cwd: '/w', processId: '4243', status: 'inProgress', commandActions: [] } });
  app.notify('item/commandExecution/outputDelta', { threadId: MAIN, turnId: 't1', itemId: 'cmd-dev', delta: 'listening on 3000\n' });
  app.notify('item/completed', { threadId: MAIN, turnId: 't1', item: { type: 'commandExecution', id: 'cmd-ls',
    command: 'ls', cwd: '/w', processId: '4243', status: 'completed', exitCode: 0, aggregatedOutput: 'src\n', commandActions: [] } });
  app.notify('turn/completed', { threadId: MAIN, turn: { id: 't1', items: [], status: 'completed' } });
  const tasks = await latest(MAIN, 'tasks', (ts) => ts.some((t) => t.id === 'cmd-dev'), 'the terminal task');
  assert.deepEqual(tasks.map((t) => t.id), [CHILD, 'cmd-dev']);
  assert.deepEqual(tasks[1], { id: 'cmd-dev', kind: 'shell', title: 'npm run dev', status: 'running', startedAt: 3000, toolCallId: 'cmd-dev',
    awaited: false, output: { url: `/threads/${MAIN}/tasks/cmd-dev/output`, mediaType: 'text/x-ansi' } });

  const output = await feeder.ask({ control: 'read-output', threadId: MAIN, taskId: 'cmd-dev' });
  assert.deepEqual(output.result, { data: 'listening on 3000\n', mediaType: 'text/x-ansi' });
  assert.deepEqual((await feeder.ask({ control: 'stop-task', threadId: MAIN, taskId: 'cmd-dev' })).result, { stopped: true });
  assert.deepEqual(await requested('thread/backgroundTerminals/terminate'), { threadId: MAIN, processId: '4242' });
  app.notify('item/completed', { threadId: MAIN, turnId: 't1', completedAtMs: 4000, item: { type: 'commandExecution', id: 'cmd-dev',
    command: 'npm run dev', cwd: '/w', processId: '4242', status: 'failed', exitCode: 143, aggregatedOutput: 'listening on 3000\nterminated\n', commandActions: [] } });
  const ended = await latest(MAIN, 'tasks', (ts) => ts[1] && ts[1].status !== 'running', 'the ended terminal');
  assert.deepEqual([ended[1].status, ended[1].endedAt], ['cancelled', 4000]);
  assert.equal((await feeder.ask({ control: 'read-output', threadId: MAIN, taskId: 'cmd-dev' })).result.data, 'listening on 3000\nterminated\n');
});

test('a failed turn ends in an error in Codex\'s words, and its name for it', async () => {
  const failures = [
    ["You've hit your usage limit.", 'usageLimitExceeded', 'usageLimitExceeded'],
    ['stream disconnected', { responseStreamDisconnected: { httpStatusCode: 502 } }, 'responseStreamDisconnected'],
    ['something else', null, undefined],
  ];
  for (const [i, [message, codexErrorInfo, code]] of failures.entries()) {
    const id = `t-failed-${i}`;
    app.notify('turn/started', { threadId: MAIN, turn: { id, items: [], status: 'inProgress' } });
    app.notify('turn/completed', { threadId: MAIN, turn: { id, items: [], status: 'failed', error: { message, codexErrorInfo, additionalDetails: null } } });
    const failed = await until(() => feeder.thread(MAIN).find((e) => e.type === 'RunError' && e.message === message), 'the error');
    assert.deepEqual(failed, { type: 'RunError', threadId: MAIN, message, ...(code ? { code } : {}) });
    assert.ok(!feeder.thread(MAIN).some((e) => e.type === 'RunFinished' && e.runId === id), 'it did not finish too');
    await latest(MAIN, 'status', (s) => s === 'idle');
  }
});

test('a usage limit says when the windows it used up have all reset', async () => {
  const fail = async (id) => {
    app.notify('turn/started', { threadId: MAIN, turn: { id, items: [], status: 'inProgress' } });
    app.notify('turn/completed', { threadId: MAIN, turn: { id, items: [], status: 'failed', error: { message: id, codexErrorInfo: 'usageLimitExceeded' } } });
    return until(() => feeder.thread(MAIN).find((e) => e.type === 'RunError' && e.message === id), 'the error');
  };
  const window = (usedPercent, resetsAt) => ({ usedPercent, windowDurationMins: 300, resetsAt });
  app.notify('account/rateLimits/updated', { rateLimits: { limitId: 'codex', primary: window(100, 1800000100), secondary: window(40, 1800009000) } });
  assert.equal((await fail('t-limit-one')).resetsAt, 1800000100000);
  app.notify('account/rateLimits/updated', { rateLimits: { limitId: 'codex', secondary: window(100, 1800009000) } });
  assert.equal((await fail('t-limit-both')).resetsAt, 1800009000000);
});

test('the root search goes to fuzzyFileSearch', async () => {
  const found = await feeder.ask({ control: 'search', threadId: MAIN, query: 'lib', limit: 50 });
  assert.deepEqual(found.result, [{ path: 'src/lib.rs', kind: 'file' }, { path: 'src', kind: 'dir' }]);
  assert.deepEqual(await requested('fuzzyFileSearch'), { query: 'lib', roots: ['/w'], cancellationToken: null });
  assert.deepEqual((await feeder.ask({ control: 'search', threadId: MAIN, query: 'lib', limit: 1 })).result, [{ path: 'src/lib.rs', kind: 'file' }]);
});

test('a queued prompt is withdrawn before it starts, and not after', async () => {
  assert.equal(feeder.declared(MAIN).capabilities.withdraw, true);
  const queue = (id, text) => feeder.ask({ control: 'run', threadId: MAIN, input: { mode: 'queue', messages: [{ id, role: 'user', content: text }] } });
  const withdraw = (messageId) => feeder.ask({ control: 'withdraw', threadId: MAIN, messageId });
  const started = (id) => app.requests.some((r) => r.method === 'turn/start' && r.params.clientUserMessageId === id);
  app.notify('turn/started', { threadId: MAIN, turn: { id: 't-w1', items: [], status: 'inProgress' } });
  await latest(MAIN, 'status', (s) => s === 'running');
  await queue('m-w-first', 'first');
  await queue('m-w-second', 'second');
  assert.deepEqual((await withdraw('m-w-first')).result, { withdrawn: true });
  assert.deepEqual((await withdraw('m-w-first')).result, { withdrawn: false });
  app.notify('turn/completed', { threadId: MAIN, turn: { id: 't-w1', items: [], status: 'completed' } });
  await requested('turn/start', (p) => p.clientUserMessageId === 'm-w-second');
  assert.ok(!started('m-w-first'), 'the withdrawn prompt never went');

  app.notify('turn/started', { threadId: MAIN, turn: { id: 't-w2', items: [], status: 'inProgress' } });
  await until(() => feeder.thread(MAIN).some((e) => e.type === 'RunStarted' && e.runId === 't-w2'), 'the second turn');
  assert.deepEqual((await withdraw('m-w-second')).result, { withdrawn: false });
  assert.deepEqual((await withdraw('m-nowhere')).result, { withdrawn: false });
  assert.ok(!app.requests.some((r) => r.method === 'turn/interrupt' && r.params.turnId === 't-w2'), 'the started turn runs on');
  assert.equal(documents(feeder.thread(MAIN), 'status').at(-1), 'running');
  app.notify('turn/completed', { threadId: MAIN, turn: { id: 't-w2', items: [], status: 'completed' } });
  await latest(MAIN, 'status', (s) => s === 'idle');
});

test('a resumed thread reads its subagents\' history as their own threads', async () => {
  const turns = {
    'th-old': [{ id: 'ot1', status: 'completed', startedAt: 5, items: [
      { type: 'userMessage', id: 'u1', content: [{ type: 'text', text: 'Audit it' }] },
      { type: 'collabAgentToolCall', id: 'old-spawn', tool: 'spawnAgent', status: 'completed', senderThreadId: 'th-old',
        receiverThreadIds: ['th-old-child'], prompt: 'Audit the lexer', agentsStates: { 'th-old-child': { status: 'completed', message: 'Sound.' } } }] }],
    'th-old-child': [{ id: 'oct1', status: 'completed', startedAt: 6, items: [{ type: 'agentMessage', id: 'ocm1', text: 'Sound.' }] }],
  };
  const old = fakeAppServer({
    'thread/turns/list': (p) => ({ data: [...turns[p.threadId]].reverse(), nextCursor: null }),
    'skills/list': () => ({ data: [] }),
  });
  const port = await old.listen();
  const resumed = startFeeder(['--url', `ws://127.0.0.1:${port}`, '--thread', 'th-old', '--cwd', '/w']);
  try {
    await until(() => resumed.stderr.includes('thread th-old:'), 'the resumed feeder to take controls');
    assert.match(resumed.stderr, /thread th-old: 1 turns of history/);
    assert.deepEqual(documents(resumed.thread('th-old'), 'tasks').at(-1), [{ id: 'th-old-child', kind: 'subagent', title: 'Audit the lexer', status: 'completed',
      startedAt: 5000, toolCallId: 'old-spawn', childThreadId: 'th-old-child', awaited: false, endedAt: 5000 }]);
    const childEvents = resumed.thread('th-old-child');
    assert.deepEqual(childEvents.find((e) => e.type === 'RunStarted').parent, { threadId: 'th-old', toolCallId: 'old-spawn' });
    assert.ok(childEvents.some((e) => e.type === 'TextMessageContent' && e.delta === 'Sound.'));
    assert.deepEqual(documents(childEvents, 'status'), ['idle']);
  } finally {
    resumed.child.kill();
    old.close();
  }
});

// #5561: a prompt Codex took and never shows, as a stopped turn drops one, keeps its thread from
// idle no longer than its turn, whether Codex answers before that turn's end or after it.
test('a prompt its turn dropped leaves the thread idle', async () => {
  let turns = 0;
  const codex = fakeAppServer({
    'thread/start': () => ({ thread: { id: MAIN } }),
    'skills/list': () => ({ data: [] }),
    'turn/start': () => ({ turn: { id: `d${++turns}` } }),
    'turn/steer': (p) => {
      if (p.input[0].text === 'late') end(p.expectedTurnId);
      return { turnId: p.expectedTurnId };
    },
  });
  const end = (turn) => codex.notify('turn/completed', { threadId: MAIN, turn: { id: turn, items: [], status: 'interrupted' } });
  const port = await codex.listen();
  const dropped = startFeeder(['--url', `ws://127.0.0.1:${port}`, '--new', '--cwd', '/w']);
  const statuses = () => documents(dropped.thread(MAIN), 'status');
  try {
    await until(() => dropped.stderr.includes(`thread ${MAIN}:`), 'the feeder to take controls');
    for (const [turn, steered] of [['d1', 'early'], ['d2', 'late']]) {
      await prompt(MAIN, `start ${turn}`, dropped);
      codex.notify('turn/started', { threadId: MAIN, turn: { id: turn, items: [], status: 'inProgress' } });
      await until(() => statuses().at(-1) === 'running', 'the turn');
      assert.deepEqual((await prompt(MAIN, steered, dropped)).result, { accepted: true });
      if (steered === 'early') end(turn);
      await until(() => statuses().at(-1) === 'idle', `idle after ${steered}`);
    }
    assert.deepEqual(statuses(), ['idle', 'running', 'idle', 'running', 'idle']);
  } finally {
    dropped.child.kill();
    codex.close();
  }
});

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

test('a feeder whose app-server dies unasked exits non-zero, and one told to stop exits cleanly', async () => {
  for (const asked of [false, true]) {
    const spawned = startFeeder(['--spawn', '--codex', FAKE_CODEX, '--new', '--cwd', '/w']);
    try {
      const exited = new Promise((resolve) => spawned.child.on('exit', resolve));
      await until(() => spawned.stderr.includes(`thread ${MAIN}:`), 'the spawned feeder to take controls');
      if (asked) spawned.child.stdin.end();
      else process.kill(Number(spawned.stderr.match(/fake-codex (\d+) listening/)[1]), 'SIGKILL');
      assert.equal(await exited, asked ? 0 : 1);
    } finally {
      spawned.child.kill();
    }
  }
});

test("--config reaches the app-server --spawn starts, as Codex's own -c", async () => {
  const servers = 'mcp_servers.mine={command="mine",args=["mcp"]}';
  for (const start of [['--new'], ['--thread', MAIN]]) {
    const spawned = startFeeder(['--spawn', '--codex', FAKE_CODEX, ...start, '--cwd', '/w', '--config', servers, '--config', 'a.b=1']);
    try {
      await until(() => spawned.stderr.includes('fake-codex given '), 'the app-server');
      assert.deepEqual(JSON.parse(spawned.stderr.match(/fake-codex given (.*)/)[1]), ['-c', servers, '-c', 'a.b=1']);
    } finally {
      spawned.child.kill();
    }
  }
});

test('--spawn starts the app-server on a loopback port and ends it with the feeder', async () => {
  const spawned = startFeeder(['--spawn', '--codex', FAKE_CODEX, '--new', '--cwd', '/w']);
  try {
    await until(() => spawned.stderr.includes(`thread ${MAIN}:`), 'the spawned feeder to take controls');
    const [, pid, url] = spawned.stderr.match(/fake-codex (\d+) listening on (ws:\/\/127\.0\.0\.1:\d+)/);
    assert.notEqual(new URL(url).port, '0');
    assert.deepEqual((await prompt(MAIN, 'hello', spawned)).result, { accepted: true });
    await until(() => spawned.thread(MAIN).some((e) => e.type === 'TextMessageContent' && e.delta === 'echo: hello'), 'the echo');
    assert.ok(alive(Number(pid)));
    spawned.child.kill('SIGTERM');
    await until(() => !alive(Number(pid)), 'the app-server to end with its feeder');
  } finally {
    spawned.child.kill();
  }
});
