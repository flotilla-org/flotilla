#!/usr/bin/env node
// An Agent Client Protocol feeder (docs/feeders.md): runs any ACP harness from
// a data entry in harnesses/, as one session whose updates go out as contract
// events on stdout, with controls in on stdin. Diagnostics go to stderr.
//
//   node feeders/acp/acp-feeder.mjs --harness NAME (--new | --thread ID) [--cwd DIR] [--model M]
//     [--approval ask|never] [--home DIR] [--key-file FILE] [--program PATH]
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { appendFileSync, mkdirSync, readFileSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const args = process.argv.slice(2);
const say = (s) => process.stderr.write(s);
const fail = (why, code = 2) => { say(`acp-feeder: ${why}\n`); process.exit(code); };
// The server stops a feeder with TERM; exiting runs the handler that ends the harness.
process.on('SIGTERM', () => end(143));
const opt = (name) => {
  const i = args.indexOf(name);
  if (i < 0) return undefined;
  if (args[i + 1] === undefined || args[i + 1].startsWith('--')) fail(`${name} takes a value`);
  return args[i + 1];
};
const read = (path, what) => { try { return readFileSync(path, 'utf8'); } catch (err) { return fail(`${what} can't be read: ${err.message}`); } };

// What differs between harnesses is all in its entry (README.md names the fields). `--harness`
// takes the name of one in harnesses/, or a path to one.
const named = opt('--harness') ?? fail('--harness names the harness to run');
const entry = JSON.parse(read(named.endsWith('.json') ? named : fileURLToPath(new URL(`harnesses/${named}.json`, import.meta.url)), `harness ${named}`));
if (args.includes('--new') === args.includes('--thread')) fail('--new starts a thread and --thread resumes one: give one of them');
const resumed = opt('--thread');
const cwd = resolve(opt('--cwd') ?? process.cwd());
const model = opt('--model');
const approval = opt('--approval') ?? 'ask';
if (!['ask', 'never'].includes(approval)) fail('--approval takes ask or never');
const home = opt('--home') && resolve(opt('--home'));

// The harness's environment: the feeder's own, its entry's, and the home and key it is given.
function environment() {
  const env = { ...process.env, ...entry.env };
  if (home) for (const [name, value] of Object.entries(entry.home ?? {})) env[name] = value.replaceAll('{home}', home);
  if (approval === 'ask') Object.assign(env, entry.asking);
  const file = opt('--key-file');
  if (file && entry.key) env[entry.key] = read(file, `${entry.name}'s key`).trim();
  if (entry.key && !env[entry.key]) {
    fail(`${entry.name} has no key: ${file ? `${file} is empty` : `${entry.key} is not set, and no --key-file names one`}. No other login is used.`, 1);
  }
  return env;
}

const write = (line) => process.stdout.write(JSON.stringify(line) + '\n');
// The declaration comes first: this feeder takes controls.
write({ type: 'Hello', contract: 2, capabilities: { input: true } });

// ---- JSON-RPC over the harness's stdio. It lives and dies with this feeder.
let env = environment();
const program = opt('--program') ?? entry.command[0];
// What writes the conversation's log, for a harness whose own state can't be shipped as it is.
let log = null;
let ending = false;
if (entry.log && home) {
  const [bin, ...rest] = entry.log.command;
  log = await (await import(new URL(`logs/${entry.log.as}.mjs`, import.meta.url))).open({ home, env, cwd, say, thread: resumed,
    quiet: entry.log.quiet,
    command: [bin === entry.command[0] ? program : bin, ...rest], secret: entry.key && env[entry.key] })
    .catch((err) => fail(`the conversation can't be carried on: ${err.message}`, 1));
  env = log.env;
}
const harness = spawn(program, entry.command.slice(1), { cwd, env, stdio: ['pipe', 'pipe', 'inherit'] });
harness.on('error', (err) => fail(`${program} didn't start: ${err.message}`, 1));
harness.stdin.on('error', () => {});
process.on('exit', () => harness.kill());
const ended = new Promise((resolve) => { harness.once('close', resolve); });
// Ends the feeder, once the log has the last of the conversation.
async function end(code) {
  if (ending) return;
  ending = true;
  if (log) {
    const whole = await log.finish();
    harness.stdin.end();
    await ended;
    await log.ended(whole);
  }
  process.exit(code);
}
let nextId = 1;
const pending = new Map();
const send = (message) => harness.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
const notify = (method, params) => send({ method, params });
class Refused extends Error {
  constructor(error) { super(error.message ?? 'the harness refused'); this.code = error.code; this.data = error.data; }
}
const request = (method, params) => new Promise((resolve, reject) => {
  const id = nextId++;
  pending.set(id, { resolve, reject });
  send({ id, method, params });
});
createInterface({ input: harness.stdout }).on('line', (line) => {
  let msg;
  try { msg = JSON.parse(line); } catch { return say(`[not JSON-RPC] ${line}\n`); }
  if (msg.method) return msg.id != null ? onRequest(msg) : onNotification(msg.method, msg.params ?? {});
  const waiting = pending.get(msg.id);
  pending.delete(msg.id);
  if (msg.error) waiting?.reject(new Refused(msg.error)); else waiting?.resolve(msg.result ?? {});
});
// `close` rather than `exit`: it comes once what the harness last said has been read.
harness.once('close', async (code, signal) => {
  if (ending) return;
  ending = true;
  await log?.ended(false);
  fail(`${entry.name} exited (${code ?? signal})`, 1);
});

// ---- threads: the session, and its subagents' as the harness tells of them.
const threads = new Map();
let main = null;
// While the session's history is told no thread is declared, so none is given a prompt: the
// server knows a repeat by the history.
let telling = false;
// What the harness advertised in `initialize`.
let offers = { load: false, resume: false, close: false, steer: false, probe: false, subagents: false };

const emit = (thread, type, fields) => write({ type, threadId: thread.id, ...fields });
const publish = (thread, key, mediaType, snapshot) => emit(thread, 'StateSnapshot', { key, mediaType, snapshot });
const setStatus = (thread, value) => {
  if (value === thread.status) return;
  thread.status = value;
  publish(thread, 'status', 'application/json', value);
};

function addThread(id, parent, title) {
  const thread = { id, parent, title, status: null, runId: null, runOpen: false, message: null, calls: new Map(), commands: false };
  threads.set(id, thread);
  if (!telling) declare(thread);
  return thread;
}

// A thread's declaration: what its watchers may do and what lists it. The feeder holds the
// queue itself; it steers only where the harness does. A subagent takes no input.
function declare(thread) {
  const roots = [{ path: cwd, local: true }];
  write({ type: 'Hello', contract: 2, threadId: thread.id, cwd,
    capabilities: thread.parent ? { input: false, roots }
      : { input: true, modes: offers.steer ? ['steer', 'queue'] : ['queue'], withdraw: true, commands: thread.commands, roots },
    ...(thread.title ? { title: thread.title } : {}), ...(thread.parent ? { parent: thread.parent } : {}) });
}

function startRun(thread, input) {
  thread.runId = randomUUID();
  thread.runOpen = true;
  emit(thread, 'RunStarted', { runId: thread.runId, ...(telling ? {} : { timestamp: Date.now() }), ...(input ? { input } : {}),
    ...(thread.parent ? { parent: thread.parent } : {}) });
}

// Ends a run with its open message and calls: a call its turn left has no result to come.
function endRun(thread, end = {}) {
  closeMessage(thread);
  for (const [id, call] of thread.calls) if (!call.done) finishCall(thread, id, call, { status: 'cancelled' });
  if (!thread.runOpen) startRun(thread);
  if (end.error) emit(thread, 'RunError', end.error);
  else emit(thread, 'RunFinished', { runId: thread.runId, ...(end.cancelled ? { outcome: { type: 'cancelled' } } : {}) });
  thread.runOpen = false;
}

// ---- messages and tool calls
function closeMessage(thread) {
  if (thread.message) emit(thread, `${thread.message.type}End`, { messageId: thread.message.id });
  thread.message = null;
}
// Chunks of one message name it; a harness that names none has its next kind of update end it.
function chunk(thread, type, update, start = {}) {
  const text = update.content?.type === 'text' ? update.content.text : '';
  if (!text) return;
  if (thread.message?.type !== type || (update.messageId && thread.message.id !== update.messageId)) {
    closeMessage(thread);
    thread.message = { type, id: update.messageId ?? randomUUID() };
    emit(thread, `${type}Start`, { messageId: thread.message.id, ...start });
  }
  emit(thread, `${type}Content`, { messageId: thread.message.id, delta: text });
}
function userMessage(thread, id, text) {
  closeMessage(thread);
  const messageId = id ?? randomUUID();
  emit(thread, 'TextMessageStart', { messageId, role: 'user' });
  emit(thread, 'TextMessageContent', { messageId, delta: text });
  emit(thread, 'TextMessageEnd', { messageId });
}

const KINDS = { read: 'read', edit: 'edit', delete: 'edit', move: 'edit', search: 'search', execute: 'shell', fetch: 'web' };
const at = (value, path) => path.reduce((v, key) => v?.[key], value);
const pathOf = (path) => { const r = relative(cwd, path); return r && !r.startsWith('..') ? r : path; };

// One hunk from the first line that differs to the last, with three lines around it.
function diff({ path, oldText, newText }) {
  const lines = (text) => (text ? text.replace(/\n$/, '').split('\n') : []);
  const [a, b] = [lines(oldText), lines(newText)];
  let head = 0;
  while (head < Math.min(a.length, b.length) && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < Math.min(a.length, b.length) - head && a.at(-1 - tail) === b.at(-1 - tail)) tail++;
  const from = Math.max(0, head - 3);
  const after = Math.min(3, tail);
  const range = (all) => { const n = all.length - tail + after - from; return `${n ? from + 1 : from},${n}`; };
  return [`--- a/${pathOf(path)}`, `+++ b/${pathOf(path)}`, `@@ -${range(a)} +${range(b)} @@`,
    ...a.slice(from, head).map((l) => ` ${l}`), ...a.slice(head, a.length - tail).map((l) => `-${l}`),
    ...b.slice(head, b.length - tail).map((l) => `+${l}`), ...a.slice(a.length - tail, a.length - tail + after).map((l) => ` ${l}`)].join('\n');
}

const textOf = (content) => (content ?? []).filter((c) => c.type === 'content' && c.content?.type === 'text').map((c) => c.content.text).join('\n');

function finishCall(thread, id, call, { status, content, rawOutput }) {
  sendInput(thread, id, call);
  call.done = true;
  const diffs = (content ?? []).filter((c) => c.type === 'diff');
  const error = typeof rawOutput?.error === 'string' ? rawOutput.error : '';
  const [mediaType, text] = diffs.length && status === 'ok' ? ['text/x-diff', diffs.map(diff).join('\n')]
    : [call.kind === 'shell' ? 'text/x-ansi' : 'text/plain', textOf(content) || error];
  emit(thread, 'ToolCallResult', { toolCallId: id, messageId: `${id}-result`, status, mediaType, content: text,
    ...(call.title ? { title: call.title } : {}), kind: call.kind });
}
// A call may be told of before its input is: that is sent once, when it comes.
function sendInput(thread, id, call) {
  if (call.sent) return;
  call.sent = true;
  emit(thread, 'ToolCallArgs', { toolCallId: id, delta: JSON.stringify(call.input ?? {}) });
  emit(thread, 'ToolCallEnd', { toolCallId: id, ...(call.title ? { title: call.title } : {}), kind: call.kind });
}

function toolCall(thread, u) {
  const id = u.toolCallId;
  let call = thread.calls.get(id);
  // A subagent's calls carry its title in front of theirs, which its thread has already.
  const prefix = thread.parent && thread.title ? `${thread.title}: ` : '';
  const title = u.title?.startsWith(prefix) ? u.title.slice(prefix.length) : u.title;
  if (!call) {
    closeMessage(thread);
    call = { kind: KINDS[u.kind] ?? 'other', title, output: '' };
    thread.calls.set(id, call);
    emit(thread, 'ToolCallStart', { toolCallId: id, toolCallName: u.name ?? u.title ?? u.kind ?? 'tool', ...(title ? { title } : {}), kind: call.kind,
      ...(telling ? {} : { timestamp: Date.now() }) });
  }
  if (call.done) return;
  if (title) call.title = title;
  if (u.kind) call.kind = KINDS[u.kind] ?? 'other';
  if (u.rawInput) call.input = u.rawInput;
  const child = offers.subagents && at(u.rawOutput, entry.subagents.started);
  if (child) { call.kind = 'agent'; startedSubagent(thread, id, child); }
  if (u.status === 'completed' || u.status === 'failed') return finishCall(thread, id, call, { ...u, status: u.status === 'failed' ? 'failed' : 'ok' });
  if (u.status === 'in_progress') sendInput(thread, id, call);
  // Content is sent whole each time: what it adds is the call's output so far.
  const output = textOf(u.content);
  if (output.length > call.output.length && output.startsWith(call.output)) {
    emit(thread, 'ToolCallOutput', { toolCallId: id, delta: output.slice(call.output.length), ...(call.output ? {} : { mediaType: call.kind === 'shell' ? 'text/x-ansi' : 'text/plain' }) });
    call.output = output;
  }
}

// ---- the main thread's turn. One is prompted, by the session/prompt in flight, or unprompted: the
// harness goes on by itself, as when a background subagent reports, and names neither its start nor
// its end. Any output outside a prompt starts one; `watch` finds its end.
let prompting = false;
// The last prompt given: settled once its turn has ended.
let prompted = null;
let unprompted = false;
// A subagent ended, whose report the harness may be answering without having said anything yet.
let expecting = false;
let stopping = false;
let steering = 0;
let watching = false;
let last = 0;
const queued = [];
const turning = () => prompting || unprompted;

function output(thread) {
  last = Date.now();
  if (thread === main && !telling && !turning()) { unprompted = true; watch(); }
  // While something waits for an answer its run is over; what comes meanwhile has none.
  if (!thread.runOpen && !waiting(thread)) startRun(thread);
  if (!telling) setStatus(thread, waiting(thread) ? 'requires_action' : 'running');
}

const waiting = (thread) => thread === main && waits.size > 0;
const outstanding = () => [...subagents.values()].some((s) => s.task.status === 'running');

// The server takes an idle thread to hold no prompt, and nothing the harness is still to answer.
function rest() {
  if (turning() || steering || stopping || waits.size) return;
  const next = queued.shift();
  if (next) { prompted = prompt(next); return; }
  if (expecting) { setStatus(main, 'running'); return void watch(); }
  setStatus(main, outstanding() ? 'running' : 'idle');
}

const POLL = 250;
// How long nothing has come before a turn the harness says is over has told all of itself.
const SETTLED = 1000;
// The same for a harness that can't be asked: longer, as a model may be quiet for a while.
const QUIET = entry.quiet ?? 10_000;

// Whether the harness runs a turn, asked without changing it: a steer whose content it can't take
// is refused while a turn runs, and answered `promptRequired` while none does. The entry has that
// content. Undefined where there is none to ask with, or steering isn't advertised.
async function turnRuns() {
  if (!offers.probe) return undefined;
  try {
    return (await steer(entry.turnProbe)).outcome !== 'promptRequired';
  } catch { return true; }
}

async function watch() {
  if (watching) return;
  watching = true;
  while ((unprompted || expecting) && !prompting && !stopping) {
    await sleep(POLL);
    if (waits.size) continue;
    const seen = last;
    const runs = await turnRuns();
    if (prompting || stopping) break;
    if (runs) {
      // It thinks before it speaks: the run starts with it.
      if (!unprompted) { unprompted = true; expecting = false; startRun(main); setStatus(main, 'running'); }
      continue;
    }
    const open = [...main.calls.values()].some((call) => !call.done);
    if (seen !== last || waits.size || Date.now() - last < (runs === undefined ? QUIET : SETTLED) || (runs === undefined && open)) continue;
    expecting = false;
    if (unprompted) { unprompted = false; endRun(main); }
  }
  watching = false;
  rest();
}

const steer = (content) => request('_session/steering', { sessionId: main.id, prompt: content });
const textContent = (text) => [{ type: 'text', text }];

// What ended a turn in an error: the harness's words, and its name for it.
const NAMES = { [-32000]: 'auth_required', [-32602]: 'invalid_params', [-32603]: 'internal_error' };
function failure(err) {
  const signIn = err.code === -32000 ? `${entry.name} refused the ${entry.key ? 'key' : 'login'} it was given: ` : '';
  const code = err.data?.errorName ?? NAMES[err.code] ?? (err.code != null ? String(err.code) : undefined);
  const after = err.code === entry.usageLimit ? err.data?.retryAfterMs : undefined;
  return { message: signIn + err.message, ...(code ? { code } : {}), ...(after ? { resetsAt: Date.now() + after } : {}) };
}
const ENDS = { max_tokens: 'the model stopped at its token limit', max_turn_requests: 'the turn made as many model requests as it may',
  refusal: 'the model refused to go on' };

async function prompt({ text, id }) {
  prompting = true;
  startRun(main);
  setStatus(main, 'running');
  sent(id, text);
  userMessage(main, id, text);
  let end;
  try {
    const { stopReason } = await request('session/prompt', { sessionId: main.id, prompt: textContent(text) });
    end = stopReason === 'cancelled' ? { cancelled: true } : ENDS[stopReason] ? { error: { message: ENDS[stopReason], code: stopReason } } : {};
  } catch (err) {
    say(`[prompt] ${err.message}\n`);
    end = { error: failure(err) };
  }
  prompting = false;
  finishTurn(end);
}

// What the turn itself asked has no answer to come; a subagent's question outlives it.
function finishTurn(end) {
  const asked = [...waits.values()].filter((w) => !w.subagent).map((w) => ({ interruptId: w.interrupt.id, status: 'cancelled' }));
  if (asked.length) answer(asked, false);
  endRun(main, end);
  if (waits.size) interrupt();
  rest();
}

// ---- subagents, each a thread of its own and a task of its parent's. Their updates may come
// before the call that started them says so, and wait for it.
const subagents = new Map();
const ENDED = { completed: 'completed', failed: 'failed', interrupted: 'cancelled' };
const publishTasks = (thread) => publish(thread, 'tasks', 'application/vnd.flotilla.tasks+json',
  [...subagents.values()].filter((s) => s.parent === thread.id).map((s) => s.task));

function subagent(p) {
  let s = subagents.get(p.childSessionId);
  if (!s) {
    s = { id: p.childSessionId, parent: p.parentSessionId, early: [], thread: null,
      task: { id: p.childSessionId, kind: 'subagent', title: p.title ?? 'subagent', status: 'running', startedAt: Date.now(), childThreadId: p.childSessionId, awaited: false } };
    subagents.set(s.id, s);
  }
  return s;
}
function startedSubagent(parent, toolCallId, id) {
  const s = subagents.get(id);
  if (s && !s.thread) introduce(s, parent, toolCallId);
}
function introduce(s, parent, toolCallId) {
  s.task.toolCallId = toolCallId;
  s.thread = addThread(s.id, { threadId: parent.id, toolCallId }, s.task.title);
  publishTasks(parent);
  for (const p of s.early.splice(0)) childUpdate(p);
}
function childUpdate(p) {
  const s = subagent(p);
  if (!s.thread && ENDED[p.status]) introduce(s, threads.get(s.parent) ?? main, '');
  if (!s.thread) return s.early.push(p);
  if (p.type === 'update') return onUpdate(s.thread, p.update);
  const parent = threads.get(s.parent) ?? main;
  if (!ENDED[p.status]) {
    // Asked again after it ended, a subagent runs again.
    if (s.task.status !== 'running') { s.task.status = 'running'; delete s.task.endedAt; publishTasks(parent); }
    return output(s.thread);
  }
  // Stopped by this feeder, it may be told of again.
  if (s.task.status !== 'running') return;
  s.task.status = ENDED[p.status];
  s.task.endedAt = last = Date.now();
  if (s.thread.runOpen) endRun(s.thread, { cancelled: p.status === 'interrupted', ...(p.status === 'failed' ? { error: { message: p.error?.message ?? 'the subagent failed' } } : {}) });
  setStatus(s.thread, 'idle');
  publishTasks(parent);
  expecting = true;
  rest();
}

// ---- what the harness tells of the session
function onUpdate(thread, u) {
  if (telling && u.sessionUpdate !== 'user_message_chunk') tell(thread);
  switch (u.sessionUpdate) {
    case 'agent_message_chunk': output(thread); return chunk(thread, 'TextMessage', u, { role: 'assistant' });
    case 'agent_thought_chunk': output(thread); return chunk(thread, 'ReasoningMessage', u);
    // A prompt of this feeder's is shown as it is sent; only a history's comes from the harness.
    case 'user_message_chunk': return telling ? told(thread, u) : undefined;
    case 'tool_call': output(thread); return toolCall(thread, u);
    // News of a call whose turn is over starts nothing.
    case 'tool_call_update':
      if (!thread.calls.has(u.toolCallId) || thread.calls.get(u.toolCallId).done) return;
      output(thread); return toolCall(thread, u);
    case 'plan':
      return publish(thread, 'checklist', 'application/vnd.flotilla.checklist+json',
        (u.entries ?? []).map((e, i) => ({ id: String(i + 1), content: e.content, status: e.status ?? 'pending' })));
    case 'compaction_update': return u.status === 'completed' ? emit(thread, 'Custom', { name: 'compaction', value: {} }) : undefined;
    case 'available_commands_update':
      if (thread !== main) return;
      publish(thread, 'commands', 'application/vnd.flotilla.commands+json', (u.availableCommands ?? []).map((c) => (
        { name: c.name, description: c.description ?? '', ...(c.input?.hint ? { hint: c.input.hint } : {}), insert: `/${c.name} ` })));
      if (!thread.commands) { thread.commands = true; if (!telling) declare(thread); }
      return;
    case 'config_option_update': return thread === main ? inForce(u.configOptions) : undefined;
    case 'session_info_update':
      if (typeof u.title === 'string' && u.title && u.title !== thread.title) { thread.title = u.title; if (!telling) declare(thread); }
  }
}
// The harness may tell of the session before it answers with its id, which then waits.
const early = [];
function onNotification(method, p) {
  if (!main) {
    // The model named before the caller's is chosen is not the one in force once it is.
    if (p.update?.sessionUpdate === 'config_option_update') return inForce(p.update.configOptions);
    return void early.push([method, p]);
  }
  if (method === 'session/update') { if (p.sessionId === main.id && p.update) onUpdate(main, p.update); return; }
  if (offers.subagents && method === entry.subagents.update) { if (p.rootSessionId === main.id) childUpdate(p); return; }
  // The harness no longer waits for this answer.
  if (method === '$/cancel_request') {
    const asked = [...waits.values()].find((w) => w.id === p.requestId);
    if (asked) answer([{ interruptId: asked.interrupt.id, status: 'cancelled' }]);
  }
}

// ---- permissions and questions, each an interrupt until it is answered.
const waits = new Map();
const cancelled = { [`session/request_permission`]: { outcome: { outcome: 'cancelled' } }, 'elicitation/create': { action: 'cancel' } };

function onRequest(msg) {
  const p = msg.params ?? {};
  const asker = entry.subagents && p.toolCall?._meta?.[entry.subagents.asker]?.id;
  const child = subagents.get(asker);
  if (msg.method === 'session/request_permission') {
    const options = p.options ?? [];
    const allow = ['allow_once', 'allow_always'].map((kind) => options.find((o) => o.kind === kind)).find(Boolean);
    if (approval === 'never' && allow) return send({ id: msg.id, result: { outcome: { outcome: 'selected', optionId: allow.optionId } } });
    const decision = { title: 'Decision', oneOf: options.map((o) => ({ const: o.optionId, title: o.name })) };
    ask(msg, child, { reason: 'approval', ...(child ? { message: `${child.task.title}: ${p.toolCall.title}` } : { toolCallId: p.toolCall?.toolCallId }),
      responseSchema: { type: 'object', required: ['decision'], properties: { decision } } });
  } else if (msg.method === 'elicitation/create' && p.requestedSchema) {
    ask(msg, child, { reason: 'question', ...(p.message ? { message: p.message } : {}), responseSchema: p.requestedSchema });
  } else {
    send({ id: msg.id, error: { code: -32601, message: `the ACP feeder does not handle ${msg.method}` } });
  }
}
// A subagent's question is shown on the main thread, where a person looks for what waits for them.
function ask(msg, child, fields) {
  last = Date.now();
  if (!child && !turning()) { unprompted = true; watch(); }
  const interruptId = randomUUID();
  waits.set(interruptId, { id: msg.id, method: msg.method, subagent: !!child, interrupt: { id: interruptId, ...fields } });
  interrupt();
}
// The run ends on what the harness waits for, every open interrupt named again.
function interrupt() {
  closeMessage(main);
  if (!main.runOpen) startRun(main);
  emit(main, 'RunFinished', { runId: main.runId, outcome: { type: 'interrupt', interrupts: [...waits.values()].map((w) => w.interrupt) } });
  main.runOpen = false;
  setStatus(main, 'requires_action');
}

// The harness's answer from a resume entry; null if the entry gives none it asked for.
function reply(wait, { status, payload = {} }) {
  if (status === 'cancelled') return cancelled[wait.method];
  const { required = [], properties = {} } = wait.interrupt.responseSchema;
  if (Object.keys(payload).some((key) => !properties[key]) || required.some((key) => payload[key] == null)) return null;
  if (wait.method === 'elicitation/create') return { action: 'accept', content: payload };
  return properties.decision.oneOf.some((o) => o.const === payload.decision) ? { outcome: { outcome: 'selected', optionId: payload.decision } } : null;
}
// Answers go to the harness, and a run starts from them, so watchers see them on its RunStarted;
// anything still waiting ends that run again at once.
function answer(entries, reopen = true) {
  for (const e of entries) {
    const wait = waits.get(e.interruptId);
    waits.delete(e.interruptId);
    send({ id: wait.id, result: reply(wait, e) });
  }
  last = Date.now();
  startRun(main, { resume: entries });
  if (!reopen) return;
  if (waits.size) interrupt();
  else if (turning()) setStatus(main, 'running');
  else { endRun(main); rest(); }
}

// ---- controls from the server, each answered by a reply with its id.
const refused = (kind, reason) => ({ error: { kind, reason } });

async function run(input) {
  const resume = input.resume ?? [];
  const message = (input.messages ?? []).filter((m) => m.role === 'user').at(-1);
  const text = typeof message?.content === 'string' ? message.content
    : (message?.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
  // All of it is checked before anything is answered, so a refused request changes nothing.
  if (message ? !text : !resume.length) return refused('refused', 'no user message');
  if (new Set(resume.map((e) => e.interruptId)).size !== resume.length) return refused('refused', 'an interrupt answered twice');
  for (const e of resume) {
    if (!waits.has(e.interruptId)) return refused('not_found', `no interrupt ${e.interruptId}`);
    if (!reply(waits.get(e.interruptId), e)) return refused('refused', `no such choice for ${e.interruptId}`);
  }
  if (resume.length) answer(resume);
  if (message) await given({ text, id: message.id }, input.mode);
  return { result: { accepted: true } };
}

// A prompt starts a turn, or joins the one running: at once where the harness steers, and otherwise
// once that turn has ended, as with `queue`.
async function given(next, mode) {
  if (!turning() && !steering && !stopping && !waits.size) { prompted = prompt(next); return; }
  if (mode === 'queue' || !offers.steer || !turning() || stopping) return void queued.push(next);
  steering++;
  try {
    const { outcome } = await steer(textContent(next.text));
    if (outcome === 'injected') { sent(next.id, next.text); userMessage(main, next.id, next.text); }
    // The turn ended first.
    else queued.unshift(next);
  } finally {
    steering--;
    rest();
  }
}

// Ends the turn, and the subagents that would start another. ACP cancels a prompt only: a turn
// nobody prompted ends with its session, closed and then taken up again.
async function stop() {
  queued.length = 0;
  const running = [...subagents.values()].filter((s) => s.task.status === 'running');
  if (!turning() && !running.length && !expecting) return { stopped: false };
  const whole = offers.close && offers.resume;
  if (!whole && !prompting) return { stopped: false };
  stopping = true;
  try {
    const cancelling = prompting;
    if (cancelling) notify('session/cancel', { sessionId: main.id });
    // Whatever waits for an answer gets one, as the protocol asks of a cancel.
    if (waits.size) answer([...waits.keys()].map((interruptId) => ({ interruptId, status: 'cancelled' })), false);
    if (cancelling) await prompted;
    if (whole && (unprompted || running.length || expecting)) {
      for (const s of running) await endSubagent(s);
      await request('session/close', { sessionId: main.id });
      await request('session/resume', { sessionId: main.id, cwd, mcpServers: [] });
      expecting = unprompted = false;
    }
    if (main.runOpen) endRun(main, { cancelled: true });
  } finally {
    stopping = false;
    if (unprompted) watch();
    rest();
  }
  return { stopped: true };
}
// The session closed after this tells no more of it, so its end is told here.
async function endSubagent(s) {
  await request('session/close', { sessionId: s.id });
  if (s.task.status === 'running') childUpdate({ childSessionId: s.id, type: 'status', status: 'interrupted' });
}

async function control(c) {
  const thread = threads.get(c.threadId);
  if (!thread) return refused('not_found', `no thread ${c.threadId}`);
  if (thread !== main && c.control !== 'stop') return refused('conflict', 'a subagent takes no direct input');
  switch (c.control) {
    case 'run': return run(c.input ?? {});
    case 'stop': return { result: thread === main ? await stop() : { stopped: await stopTask(thread.id) } };
    case 'withdraw': {
      const found = c.messageId == null ? -1 : queued.findIndex((q) => q.id === c.messageId);
      if (found >= 0) queued.splice(found, 1);
      return { result: { withdrawn: found >= 0 } };
    }
    case 'stop-task': return subagents.has(c.taskId) ? { result: { stopped: await stopTask(c.taskId) } } : refused('not_found', `no task ${c.taskId}`);
    default: return refused('not_found', `no control ${c.control}`);
  }
}
async function stopTask(id) {
  const s = subagents.get(id);
  if (s.task.status !== 'running' || !offers.close) return false;
  await endSubagent(s);
  return true;
}

function controls() {
  // The server closes stdin to stop a feeder, which a platform without TERM has no other way to hear.
  createInterface({ input: process.stdin }).on('close', () => end(0)).on('line', async (line) => {
    let c;
    try { c = JSON.parse(line); } catch { return say(`[not a control] ${line}\n`); }
    let result;
    try { result = await control(c); } catch (err) { result = refused('internal', err.message); }
    write({ id: c.id, ...result });
  });
}

// ---- the ids prompts were given under. ACP has no place for them and a history names its prompts
// by the harness's own, so they are kept in the home, in order, each with its text's hash.
const hash = (text) => createHash('sha256').update(text).digest('hex');
const givenIn = home && join(home, 'fearnought-prompts');
const givenFile = (id) => join(givenIn, `${encodeURIComponent(id)}.jsonl`);
function sent(id, text) {
  if (!givenIn || !id) return;
  try {
    mkdirSync(givenIn, { recursive: true });
    appendFileSync(givenFile(main.id), JSON.stringify({ id, text: hash(text) }) + '\n');
  } catch (err) { say(`[prompt ids] ${err.message}\n`); }
}
let givenIds = [];
function readGiven(id) {
  if (!givenIn) return;
  let lines = [];
  try { lines = readFileSync(givenFile(id), 'utf8').split('\n').filter(Boolean); } catch { /* none was given */ }
  // The last may have been cut short.
  givenIds = lines.flatMap((line) => { try { return [JSON.parse(line)]; } catch { return []; } });
}
function givenAs(text) {
  const found = givenIds.findIndex((g) => g.text === hash(text));
  return found < 0 ? undefined : givenIds.splice(0, found + 1).at(-1).id;
}

// ---- a history's prompts, each starting the run of its turn. A prompt's chunks share its id.
let untold = null;
function told(thread, u) {
  const text = u.content?.type === 'text' ? u.content.text : '';
  if (untold && untold.id === u.messageId) { untold.text += text; return; }
  tell(thread);
  untold = { id: u.messageId, text };
}
function tell(thread) {
  if (!untold) return;
  const { id, text } = untold;
  untold = null;
  if (!text) return;
  if (thread.runOpen) endRun(thread);
  startRun(thread);
  userMessage(thread, givenAs(text) ?? id, text);
}

// ---- the model: the session option the entry names. What is in force is published, as a harness
// left to itself picks its own.
let current = null;
function inForce(options) {
  const value = (options ?? []).find((o) => o.id === entry.model)?.currentValue;
  if (value == null || value === current) return;
  current = value;
  if (main) publish(main, 'model', 'application/json', value);
}
async function choose(sessionId) {
  if (!model || model === current) return;
  if (!entry.model) fail(`${entry.name} takes no model from its caller`, 1);
  try {
    inForce((await request('session/set_config_option', { sessionId, configId: entry.model, value: model })).configOptions);
  } catch (err) {
    fail(`${entry.name} did not take the model ${model}: ${err.message}. It offers only the models its ${entry.key ? 'key' : 'login'} reaches.`, 1);
  }
}

async function open() {
  const subagentsAs = entry.subagents?.advertised;
  const { agentCapabilities: can = {}, agentInfo, _meta } = await request('initialize', {
    protocolVersion: 1, clientInfo: { name: 'fearnought-acp-feeder', version: '0.1.0' },
    clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false, elicitation: { form: {} }, session: { compaction: {} },
      ...(subagentsAs ? { _meta: { [subagentsAs]: true } } : {}) } });
  const session = can.sessionCapabilities ?? {};
  offers = { load: !!can.loadSession, resume: !!session.resume, close: !!session.close, steer: !!_meta?.steering?.supported,
    probe: !!_meta?.steering?.supported && !!entry.turnProbe,
    subagents: !!subagentsAs && !!can._meta?.[subagentsAs] };
  let id = resumed;
  let opened;
  if (!id) {
    opened = await request('session/new', { cwd, mcpServers: [] });
    id = opened.sessionId;
    log?.follow(id);
    inForce(opened.configOptions);
    // Before the thread is declared, so one whose model is refused takes no prompt.
    await choose(id);
  } else {
    // A load tells the history; a harness with only a resume has none to tell.
    const method = offers.load ? 'session/load' : offers.resume ? 'session/resume' : fail(`${entry.name} can't resume a session`, 1);
    telling = true;
    readGiven(id);
    main = addThread(id, null);
    opened = await request(method, { sessionId: id, cwd, mcpServers: [] });
    tell(main);
    if (main.runOpen) endRun(main);
    inForce(opened.configOptions);
    await choose(id);
    telling = false;
    declare(main);
  }
  main ??= addThread(id, null);
  if (!resumed && current) publish(main, 'model', 'application/json', current);
  setStatus(main, 'idle');
  for (const [method, p] of early.splice(0)) onNotification(method, p);
  say(`thread ${id}: ${[entry.name, agentInfo?.version].filter(Boolean).join(' ')} on ${current ?? 'a model it does not name'}\n`);
  controls();
}
open().catch((err) => fail(`${entry.name}: ${failure(err).message}`, 1));
