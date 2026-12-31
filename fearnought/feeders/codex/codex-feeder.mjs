#!/usr/bin/env node
// A Codex feeder (docs/feeders.md): a Codex app-server client whose thread and
// its subagents' threads go out as contract events on stdout, with controls
// in on stdin. Diagnostics go to stderr.
//
//   node feeders/codex/codex-feeder.mjs (--url ws://127.0.0.1:PORT | --spawn [--codex PATH])
//     (--new [--cwd DIR] | --thread ID) [--approval untrusted|on-request|never] [--model M]
//     [--config KEY=VALUE]...
import { spawn } from 'node:child_process';
import { connect, createServer } from 'node:net';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const args = process.argv.slice(2);
const fail = (why) => { process.stderr.write(`codex-feeder: ${why}\n`); process.exit(2); };
// The server stops a feeder with TERM; exiting runs the handlers that end what it started.
process.on('SIGTERM', () => process.exit(143));
const opt = (name) => {
  const i = args.indexOf(name);
  if (i < 0) return undefined;
  if (args[i + 1] === undefined || args[i + 1].startsWith('--')) fail(`${name} takes a value`);
  return args[i + 1];
};
// The app-server is trusted, so --url should stay on loopback.
const own = args.includes('--spawn');
if (own === args.includes('--url')) fail('--url names an app-server started elsewhere, and --spawn starts one: give one of them');
if (!own && args.includes('--codex')) fail('--codex is the program --spawn starts');
if (!own && args.includes('--config')) fail('--config is for the app-server --spawn starts');
if (args.at(-1) === '--config') fail('--config takes a value');
// Codex's own `-c`, for this session alone: nothing is written to its config file.
const overrides = args.flatMap((arg, i) => (args[i - 1] === '--config' ? ['-c', arg] : []));
const url = own ? await startAppServer(opt('--codex') ?? 'codex', overrides) : opt('--url');
const cwd = opt('--cwd') ?? process.cwd();
// Codex's approval policy for the turns it starts.
const approvalPolicy = opt('--approval');
if (approvalPolicy && !['untrusted', 'on-request', 'never'].includes(approvalPolicy)) fail('--approval takes untrusted, on-request or never');
// The model the thread runs on, for its caller to know rather than Codex's default.
const model = opt('--model');

// Starts `codex app-server` on a loopback port picked here, and returns its
// URL once it accepts connections. It lives and dies with this feeder, so one
// feeder is one process tree: stdin closing and TERM end the feeder, and the
// feeder's exit ends the app-server. Its stdout is the feeder's stderr, as
// this feeder's own stdout is the protocol's. Codex gives no readiness
// signal, so the port is tried until it accepts.
async function startAppServer(codex, overrides) {
  // Another process can take the port between the probe closing and codex
  // binding it, and the feeder would then reach that process; loopback only
  // narrows that.
  const probe = createServer();
  await new Promise((resolve) => probe.listen(0, '127.0.0.1', resolve));
  const { port } = probe.address();
  await new Promise((resolve) => probe.close(resolve));
  const child = spawn(codex, ['app-server', '--listen', `ws://127.0.0.1:${port}`, ...overrides], { stdio: ['ignore', 2, 'inherit'] });
  let died = null;
  child.on('error', (err) => { died = `didn't start: ${err.message}`; });
  child.on('exit', (code, signal) => { died = `exited: ${signal ?? code}`; });
  process.on('exit', () => child.kill());
  const accepting = () => new Promise((resolve) => {
    const socket = connect(port, '127.0.0.1', () => { socket.destroy(); resolve(true); });
    socket.on('error', () => resolve(false));
  });
  while (!(await accepting())) {
    if (died) fail(`${codex} app-server ${died}`);
    await sleep(25);
  }
  return `ws://127.0.0.1:${port}`;
}

const write = (line) => process.stdout.write(JSON.stringify(line) + '\n');
// The declaration comes first: this feeder takes controls.
write({ type: 'Hello', contract: 2, capabilities: { input: true } });

// The served thread first, then its subagents' as Codex spawns them.
const threads = new Map();
let main = null;
// While the main thread's history is told no thread is declared, so none is given a prompt: the
// server knows a repeat by the history.
let telling = false;

function addThread(id, parent) {
  const thread = { id, parent, status: null,
    turnId: null, runId: null, runOpen: false, runs: 0, open: new Set(), terminals: new Map(), waits: new Map(),
    queued: [], sent: new Map(), ended: new Set(), tasks: new Map(), title: null, listed: null };
  threads.set(id, thread);
  declare(thread);
  return thread;
}

// The server numbers each thread's events.
const emit = (thread, type, fields) => write({ type, threadId: thread.id, ...fields });

// State documents by key, each sent whole.
const publish = (thread, key, mediaType, snapshot) => emit(thread, 'StateSnapshot', { key, mediaType, snapshot });
const setStatus = (thread, value) => {
  if (value === thread.status) return;
  thread.status = value;
  publish(thread, 'status', 'application/json', value);
};

// The server takes an idle thread to hold no prompt, and gives one offered again once it is idle.
function rest(thread) {
  if (!thread.turnId && !thread.sent.size && !thread.queued.length) setStatus(thread, 'idle');
}

// What the app-server reports of the account's usage windows, as it wrote it: the
// `account/rateLimits/read` result, then each `account/rateLimits/updated`'s params.
// They are the account's, not a thread's, so the served thread carries them.
const publishRateLimits = (reported) => {
  if (!main || !reported?.rateLimits) return;
  publish(main, 'rate-limits', 'application/json', reported);
  // An update names only the windows that moved, of the limit the last answer counted against.
  const { limitId, primary, secondary } = reported.rateLimits;
  const held = limit.id === limitId ? limit : {};
  limit = { id: limitId, primary: primary ?? held.primary, secondary: secondary ?? held.secondary };
};
let limit = {};
// When the limit last reported lets a turn run again, in milliseconds: once every window of it
// that is used up has reset. Codex's error names no time of its own.
const limitResets = () => Math.max(0, ...[limit.primary, limit.secondary]
  .filter((window) => window?.usedPercent >= 100 && window.resetsAt).map((window) => window.resetsAt * 1000));

const route = (thread, ...parts) => ['', 'threads', thread.id, ...parts].map(encodeURIComponent).join('/');

// A thread's declaration: what its watchers may do and what lists it. A
// subagent takes no direct input from the app-server's clients; only its
// approvals are answered. Its root's search is the server's route to this
// feeder's `search`.
function declare(thread) {
  if (telling) return;
  const title = thread.title ?? thread.listed;
  write({ type: 'Hello', contract: 2, threadId: thread.id, cwd,
    capabilities: !thread.parent
      ? { input: true, modes: ['steer', 'queue'], withdraw: true, commands: true, roots: [{ path: cwd, local: true, search: true }] }
      : { input: false, roots: [{ path: cwd, local: true, search: true }] },
    ...(title ? { title } : {}), ...(thread.parent ? { parent: thread.parent } : {}) });
}

// The app-server's names for the served threads, which it has no
// notification for until one is renamed.
async function listTitles() {
  const listed = await request('thread/list', { limit: 50 }).catch(() => ({ data: [] }));
  for (const t of listed.data ?? []) {
    const thread = threads.get(t.id);
    const title = t.name ?? t.preview ?? null;
    if (thread && title !== thread.listed) { thread.listed = title; declare(thread); }
  }
}

const KINDS = { commandExecution: 'shell', fileChange: 'edit', mcpToolCall: 'mcp', dynamicToolCall: 'other',
  webSearch: 'web', collabAgentToolCall: 'agent', subAgentActivity: 'agent', imageView: 'read' };
const userText = (item) => (item.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
const reasoningText = (item) => [...(item.summary ?? []), ...(item.summary?.length ? [] : item.content ?? [])]
  .map((s) => (typeof s === 'string' ? s : s.text ?? '')).join('\n\n');
const shorten = (text) => { const t = text.split(/\s+/).filter(Boolean).join(' '); return t.length <= 120 ? t : `${t.slice(0, 119)}…`; };

function toolTitle(item) {
  switch (item.type) {
    case 'commandExecution': return item.command;
    case 'fileChange': return (item.changes ?? []).map((c) => c.path).join(', ');
    case 'mcpToolCall': return `${item.server}.${item.tool}`;
    case 'dynamicToolCall': return item.tool;
    case 'webSearch': {
      const a = item.action ?? {};
      if (a.type === 'search') return (a.queries ?? [a.query]).filter(Boolean).join(' · ') || item.query;
      if (a.type === 'openPage') return a.url;
      if (a.type === 'findInPage') return `“${a.pattern}” in ${a.url}`;
      return item.query;
    }
    case 'imageView': return item.path;
    case 'collabAgentToolCall': return item.prompt ? `${item.tool}: ${shorten(item.prompt)}` : item.tool;
    case 'subAgentActivity': return `${item.kind}: ${item.agentPath}`;
    default: return item.tool ?? item.type;
  }
}

function diffOf(item) {
  return (item.changes ?? []).map((c) => {
    const d = c.diff ?? '';
    return d.startsWith('---') || d.startsWith('diff ') ? d : `--- a/${c.path}\n+++ b/${c.path}\n${d}`;
  }).join('\n');
}

function toolResult(item) {
  const failed = item.status === 'failed' || item.status === 'declined' ||
    (item.type === 'commandExecution' && item.exitCode != null && item.exitCode !== 0) || item.success === false;
  const status = failed ? 'failed' : item.status === 'interrupted' ? 'cancelled' : 'ok';
  const base = { toolCallId: item.id, messageId: `${item.id}-result`, status,
    ...(item.type === 'webSearch' ? { title: toolTitle(item) || undefined } : {}) };
  switch (item.type) {
    case 'commandExecution': return { ...base, mediaType: 'text/x-ansi', content: item.aggregatedOutput ?? '' };
    case 'fileChange': return { ...base, mediaType: 'text/x-diff', content: diffOf(item) };
    case 'mcpToolCall': return { ...base, mediaType: 'text/plain', content: JSON.stringify(item.error ?? item.result ?? null, null, 2) };
    case 'webSearch': return { ...base, mediaType: 'text/markdown', content: (item.results ?? []).map((r) =>
      `- [${(r.title || r.url).replace(/[[\]]/g, '')}](${r.url}) · ${r.domain ?? ''}${r.snippet ? `\n  ${r.snippet.replace(/\s+/g, ' ')}` : ''}`).join('\n') };
    case 'collabAgentToolCall': return { ...base, mediaType: 'text/plain', content: Object.entries(item.agentsStates ?? {})
      .map(([id, s]) => `${id}: ${s.status}${s.message ? `\n${s.message}` : ''}`).join('\n\n') };
    case 'subAgentActivity': return { ...base, mediaType: 'text/plain', content: item.agentThreadId };
    default: return { ...base, mediaType: 'text/plain', content: JSON.stringify(item.contentItems ?? item.results ?? '', null, 2) };
  }
}

// ---- the checklist: Codex's update_plan sends the whole plan, as its own
// notification rather than an item, so a thread's history has none.
const STEPS = { pending: 'pending', inProgress: 'in_progress', completed: 'completed' };
const publishChecklist = (thread, plan) => publish(thread, 'checklist', 'application/vnd.flotilla.checklist+json',
  plan.map((p, i) => ({ id: String(i + 1), content: p.step, status: STEPS[p.status] ?? 'pending' })));

const OUTPUT_KEPT = 1 << 20;

// ---- tasks: subagents, and terminals left running in the background. A task
// keeps its final status once it ends.
const publishTasks = (thread) => publish(thread, 'tasks', 'application/vnd.flotilla.tasks+json',
  [...thread.tasks.values()].map(({ processId, stopping, ...task }) => task));
const AGENT_ENDS = { completed: 'completed', errored: 'failed', interrupted: 'cancelled', shutdown: 'completed' };
function setTask(task, status, when = Date.now()) {
  if (task.status === status) return false;
  // Asked again after it ended, a subagent runs again.
  if (status === 'running') delete task.endedAt;
  else task.endedAt = when;
  task.status = status;
  return true;
}

// A subagent's thread, spawned by a call in this one; its notifications and
// requests may come before the call that names it, so they wait for it.
const early = new Map();
const EARLY_THREADS = 100;
const EARLY_EACH = 1000;
const REQUEST = Symbol('request');
function spawned(parent, item, childId, when) {
  let changed = false;
  if (!parent.tasks.has(childId)) {
    parent.tasks.set(childId, { id: childId, kind: 'subagent', title: shorten(item.prompt ?? item.agentPath ?? childId),
      status: 'running', startedAt: when, toolCallId: item.id, childThreadId: childId, awaited: false });
    changed = true;
  }
  if (!threads.has(childId)) {
    const child = addThread(childId, { threadId: parent.id, toolCallId: item.id });
    setStatus(child, 'idle');
    listTitles();
    for (const [method, params] of early.get(childId) ?? []) {
      if (method === REQUEST) onServerRequest(params);
      else onNotification(method, params);
    }
    early.delete(childId);
  }
  return changed;
}

function agentItem(thread, item, when) {
  let changed = false;
  if (item.type === 'subAgentActivity') {
    if (item.kind === 'started') changed = spawned(thread, item, item.agentThreadId, when);
    else if (thread.tasks.has(item.agentThreadId)) {
      const status = { interacted: 'running', interrupted: 'cancelled', completed: 'completed' }[item.kind];
      if (status) changed = setTask(thread.tasks.get(item.agentThreadId), status, when);
    }
  } else {
    if (item.tool === 'spawnAgent') for (const id of item.receiverThreadIds ?? []) changed = spawned(thread, item, id, when) || changed;
    for (const [id, state] of Object.entries(item.agentsStates ?? {})) {
      const task = thread.tasks.get(id);
      const status = state.status === 'running' || state.status === 'pendingInit' ? 'running' : AGENT_ENDS[state.status];
      if (task && status) changed = setTask(task, status, when) || changed;
    }
  }
  if (changed) publishTasks(thread);
}

// A terminal is background work once its call has returned and it still runs:
// its turn ended, or the model wrote to it.
function backgrounded(thread, itemId) {
  const command = thread.terminals.get(itemId);
  if (!command?.processId || thread.tasks.has(itemId) || !thread.open.has(itemId)) return;
  thread.tasks.set(itemId, { id: itemId, kind: 'shell', title: command.command, status: 'running', startedAt: command.startedAt,
    toolCallId: itemId, awaited: false, processId: command.processId,
    output: { url: route(thread, 'tasks', itemId, 'output'), mediaType: 'text/x-ansi' } });
  publishTasks(thread);
}

// Live items open on item/started, grow by deltas and close on item/completed;
// history items arrive closed. Both go through these two.
function itemStarted(thread, item, when = item.startedAtMs) {
  if (thread.open.has(item.id)) return;
  if (item.type === 'agentMessage') {
    thread.open.add(item.id); emit(thread, 'TextMessageStart', { messageId: item.id, role: 'assistant' });
  } else if (item.type === 'reasoning') {
    // Reasoning opens on its first text: Codex often sends none, and an empty
    // Block would show as a gap.
  } else if (KINDS[item.type]) {
    thread.open.add(item.id);
    // A web search's query arrives only when it completes, as a later title.
    emit(thread, 'ToolCallStart', { toolCallId: item.id, toolCallName: item.type, title: toolTitle(item) || undefined, kind: KINDS[item.type] });
    const input = item.type === 'commandExecution' ? { command: item.command, cwd: item.cwd }
      : item.type === 'collabAgentToolCall' ? { tool: item.tool, prompt: item.prompt } : item.arguments ?? {};
    emit(thread, 'ToolCallArgs', { toolCallId: item.id, delta: JSON.stringify(input) });
    emit(thread, 'ToolCallEnd', { toolCallId: item.id });
    if (item.type === 'commandExecution') thread.terminals.set(item.id, { command: item.command, processId: item.processId, startedAt: when ?? Date.now(), output: '' });
  }
}
function itemCompleted(thread, item, live, when = item.completedAtMs) {
  if (item.type === 'userMessage') {
    thread.sent.delete(item.clientId);
    // A prompt keeps the id its sender gave it, so the sender sees it arrive.
    const id = item.clientId ?? item.id;
    emit(thread, 'TextMessageStart', { messageId: id, role: 'user' });
    emit(thread, 'TextMessageContent', { messageId: id, delta: userText(item) });
    emit(thread, 'TextMessageEnd', { messageId: id });
    return;
  }
  if (item.type === 'contextCompaction') { emit(thread, 'Custom', { name: 'compaction', value: {} }); return; }
  if (item.type === 'reasoning') {
    const text = reasoningText(item);
    if (!thread.open.has(item.id) && text) {
      emit(thread, 'ReasoningMessageStart', { messageId: item.id });
      emit(thread, 'ReasoningMessageContent', { messageId: item.id, delta: text });
      emit(thread, 'ReasoningMessageEnd', { messageId: item.id });
    } else if (thread.open.delete(item.id)) {
      emit(thread, 'ReasoningMessageEnd', { messageId: item.id });
    }
    return;
  }
  const wasOpen = thread.open.has(item.id);
  if (!wasOpen) itemStarted(thread, item);
  if (!thread.open.has(item.id)) return;
  thread.open.delete(item.id);
  if (item.type === 'agentMessage') {
    // A live message already streamed its text as deltas.
    if (!(live && wasOpen) && item.text) emit(thread, 'TextMessageContent', { messageId: item.id, delta: item.text });
    emit(thread, 'TextMessageEnd', { messageId: item.id });
    return;
  }
  const result = toolResult(item);
  emit(thread, 'ToolCallResult', result);
  const task = thread.tasks.get(item.id);
  if (task?.kind === 'shell') {
    thread.terminals.get(item.id).output = item.aggregatedOutput ?? thread.terminals.get(item.id).output;
    setTask(task, task.stopping ? 'cancelled' : result.status === 'ok' ? 'completed' : 'failed', when);
    publishTasks(thread);
  } else {
    // Only a task's output is served once its call ends.
    thread.terminals.delete(item.id);
  }
  if (live && (item.type === 'collabAgentToolCall' || item.type === 'subAgentActivity')) agentItem(thread, item, when ?? Date.now());
}

// ---- JSON-RPC over the app-server's WebSocket
const ws = new WebSocket(url);
let nextId = 1;
const pending = new Map();
const request = (method, params) => new Promise((resolve, reject) => {
  const id = nextId++;
  pending.set(id, { resolve, reject, method });
  ws.send(JSON.stringify({ id, method, params }));
});
const notify = (method, params) => ws.send(JSON.stringify(params ? { method, params } : { method }));
const say = (s) => process.stderr.write(s);

// No outcome is success; Codex's interrupted turn is AG-UI's cancelled run.
const outcome = (turn) => (turn.status === 'interrupted' ? { outcome: { type: 'cancelled' } } : {});
// What failed a turn, in Codex's words, and its name for it: a bare name, or
// one naming its details.
function failure(turn) {
  const info = turn.error?.codexErrorInfo;
  const code = typeof info === 'string' ? info : Object.keys(info ?? {})[0];
  const resetsAt = code === 'usageLimitExceeded' && limitResets();
  return { message: turn.error?.message || 'the turn failed', ...(code ? { code } : {}), ...(resetsAt ? { resetsAt } : {}) };
}
const TURN_ENDS = { completed: 'completed', interrupted: 'cancelled', failed: 'failed' };

function onNotification(m, p) {
  if (m === 'skills/changed') { publishCommands(true); return; }
  if (m === 'account/rateLimits/updated') { publishRateLimits(p); return; }
  const thread = threads.get(p?.threadId);
  if (!thread) {
    if (!p?.threadId || !main) return;
    // The app-server's other threads are never named, so what they send is bounded.
    if (!early.has(p.threadId)) early.set(p.threadId, []);
    if (early.size > EARLY_THREADS) early.delete(early.keys().next().value);
    const waiting = early.get(p.threadId);
    if (waiting && waiting.length < EARLY_EACH) waiting.push([m, p]);
    return;
  }
  const quiet = thread !== main;
  switch (m) {
    case 'turn/started':
      thread.turnId = thread.runId = p.turn.id; thread.runOpen = true;
      emit(thread, 'RunStarted', { runId: thread.runId, timestamp: Date.now(), ...(thread.parent ? { parent: thread.parent } : {}) });
      setStatus(thread, 'running'); if (!quiet) say('\n[turn started]\n');
      if (thread.parent) {
        const task = threads.get(thread.parent.threadId)?.tasks.get(thread.id);
        if (task && setTask(task, 'running')) publishTasks(threads.get(thread.parent.threadId));
      }
      break;
    case 'turn/completed': {
      // A stopped turn leaves what it waited on unanswered: those are cancelled.
      // Codex holds each request open until it is answered, so each still gets one.
      if (thread.waits.size) resume_(thread, [...thread.waits.keys()].map((interruptId) => ({ interruptId, status: 'cancelled' })), false);
      if (!thread.runOpen) startRun(thread, {});
      if (p.turn.status === 'failed') emit(thread, 'RunError', failure(p.turn));
      else emit(thread, 'RunFinished', { runId: thread.runId, ...outcome(p.turn) });
      thread.runOpen = false;
      thread.turnId = null;
      // Codex shows what a turn took before the turn ends: the rest it dropped.
      for (const [prompt, turn] of thread.sent) if (turn === p.turn.id) thread.sent.delete(prompt);
      if ([...thread.sent.values()].includes(null)) thread.ended.add(p.turn.id);
      // Its terminals still running were left for later.
      // The rest are forgotten: a call cut short may never complete.
      for (const id of thread.terminals.keys()) {
        backgrounded(thread, id);
        if (!thread.tasks.has(id)) thread.terminals.delete(id);
      }
      if (!quiet) say('\n[turn done]\n');
      if (thread.parent) {
        // A subagent's turn ending ends its task, unless it is asked again.
        const parent = threads.get(thread.parent.threadId);
        const task = parent?.tasks.get(thread.id);
        if (task && setTask(task, TURN_ENDS[p.turn.status] ?? 'completed')) publishTasks(parent);
      }
      startQueued(thread);
      break;
    }
    case 'turn/plan/updated': publishChecklist(thread, p.plan ?? []); break;
    case 'item/started':
      itemStarted(thread, p.item, p.startedAtMs);
      if (p.item.type === 'collabAgentToolCall' || p.item.type === 'subAgentActivity') agentItem(thread, p.item, p.startedAtMs ?? Date.now());
      if (p.item.type === 'commandExecution' && !quiet) say(`\n$ ${p.item.command}\n`);
      break;
    case 'item/completed':
      itemCompleted(thread, p.item, true, p.completedAtMs);
      if (quiet) break;
      if (p.item.type === 'userMessage') say(`\n> ${userText(p.item)}\n`);
      if (p.item.type === 'fileChange') say(`\n[edit ${toolTitle(p.item)}]\n`);
      break;
    case 'item/commandExecution/outputDelta': {
      // The result's aggregated output replaces what streamed.
      const command = thread.terminals.get(p.itemId);
      const first = !command?.output;
      // A task keeps only its output's tail.
      if (command) command.output = (command.output + p.delta).slice(-OUTPUT_KEPT);
      emit(thread, 'ToolCallOutput', { toolCallId: p.itemId, delta: p.delta, ...(first ? { mediaType: 'text/x-ansi' } : {}) });
      break;
    }
    case 'item/commandExecution/terminalInteraction': backgrounded(thread, p.itemId); break;
    case 'item/agentMessage/delta': emit(thread, 'TextMessageContent', { messageId: p.itemId, delta: p.delta }); if (!quiet) say(p.delta); break;
    case 'item/reasoning/summaryTextDelta':
      if (!thread.open.has(p.itemId)) { thread.open.add(p.itemId); emit(thread, 'ReasoningMessageStart', { messageId: p.itemId }); }
      emit(thread, 'ReasoningMessageContent', { messageId: p.itemId, delta: p.delta }); break;
    case 'thread/compacted': emit(thread, 'Custom', { name: 'compaction', value: {} }); break;
    case 'thread/name/updated': thread.title = p.threadName ?? null; declare(thread); break;
  }
}

// Codex's decisions for an approval, as the producer offers them (#695): the
// View draws each as a choice. Its cancel, which also stops the turn, stays
// the Stop button.
const DECISIONS = {
  'item/commandExecution/requestApproval': [['accept', 'Approve'], ['acceptForSession', 'Approve for this session'], ['decline', 'Deny']],
  'item/fileChange/requestApproval': [['accept', 'Approve'], ['acceptForSession', 'Approve for this session'], ['decline', 'Deny']],
  execCommandApproval: [['approved', 'Approve'], ['approved_for_session', 'Approve for this session'], ['denied', 'Deny']],
  applyPatchApproval: [['approved', 'Approve'], ['approved_for_session', 'Approve for this session'], ['denied', 'Deny']],
};

function approvalInterrupt(id, method, p) {
  const decision = { title: 'Decision', oneOf: DECISIONS[method].map(([value, title]) => ({ const: value, title })) };
  return { id, reason: 'approval', ...(p.reason ? { message: p.reason } : {}), toolCallId: p.itemId ?? p.callId,
    responseSchema: { type: 'object', required: ['decision'], properties: { decision } } };
}

// A question's options are consts; free text, Codex's "Other", is a string.
function questionInterrupt(id, p) {
  const properties = {};
  for (const q of p.questions) {
    const options = (q.options ?? []).map((o) => ({ const: o.label, title: o.label, description: o.description }));
    const free = q.isOther || !options.length ? [{ type: 'string', title: 'Other' }] : [];
    properties[q.id] = { title: q.header, description: q.question, anyOf: [...options, ...free], ...(q.isSecret ? { writeOnly: true } : {}) };
  }
  return { id, reason: 'question', responseSchema: { type: 'object', required: Object.keys(properties), properties } };
}

function startRun(thread, input) {
  // A request can come outside a turn, which has no id then.
  thread.runId = `${thread.turnId ?? thread.id}.${++thread.runs}`;
  thread.runOpen = true;
  emit(thread, 'RunStarted', { runId: thread.runId, timestamp: Date.now(), ...(Object.keys(input).length ? { input } : {}),
    ...(thread.parent ? { parent: thread.parent } : {}) });
}

// The run ends on what Codex waits for, every open Interrupt named again.
function interrupt(thread) {
  if (!thread.runOpen) startRun(thread, {});
  emit(thread, 'RunFinished', { runId: thread.runId, outcome: { type: 'interrupt', interrupts: [...thread.waits.values()].map((w) => w.interrupt) } });
  thread.runOpen = false;
  setStatus(thread, 'requires_action');
}

function onServerRequest(msg) {
  const p = msg.params ?? {};
  const id = String(msg.id);
  const named = p.threadId ?? p.conversationId;
  if (named && !threads.has(named) && main && (DECISIONS[msg.method] || msg.method === 'item/tool/requestUserInput')) {
    // A subagent's request before its thread is known waits with its notifications.
    if (!early.has(named)) early.set(named, []);
    if (early.size > EARLY_THREADS) early.delete(early.keys().next().value);
    early.get(named)?.push([REQUEST, msg]);
    return;
  }
  const thread = threads.get(named) ?? main;
  if (DECISIONS[msg.method]) {
    thread.waits.set(id, { msgId: msg.id, method: msg.method, interrupt: approvalInterrupt(id, msg.method, p) });
    say(`\n[approval ${id}: ${msg.method}] ${p.command ?? p.reason ?? ''}\n`);
  } else if (msg.method === 'item/tool/requestUserInput') {
    thread.waits.set(id, { msgId: msg.id, method: msg.method, interrupt: questionInterrupt(id, p) });
    say(`\n[question ${id}] ${p.questions.map((q) => q.question).join(' / ')}\n`);
  } else {
    ws.send(JSON.stringify({ id: msg.id, error: { code: -32601, message: `the Codex feeder does not handle ${msg.method}` } }));
    return;
  }
  interrupt(thread);
}

// Codex's answer to what it waits on, from a resume entry; null if the entry
// names no choice it offered.
function codexAnswer(waiting, entry) {
  const payload = entry.payload ?? {};
  if (waiting.method === 'item/tool/requestUserInput') {
    if (entry.status === 'cancelled') return { answers: {} };
    // Every question asked, and only those, each answered with a choice's text or free text.
    const asked = waiting.interrupt.responseSchema.required;
    if (Object.keys(payload).some((q) => !asked.includes(q)) || asked.some((q) => typeof payload[q] !== 'string')) return null;
    const answers = {};
    for (const [qid, value] of Object.entries(payload)) answers[qid] = { answers: [String(value)] };
    return { answers };
  }
  const choices = DECISIONS[waiting.method];
  const decision = entry.status === 'cancelled' ? choices[2][0] : payload.decision;
  return choices.some(([value]) => value === decision) ? { decision } : null;
}

// Answers go to Codex, and a run starts from them, so watchers see them on its
// RunStarted (#690); anything still waiting ends that run again at once.
function resume_(thread, entries, reopen = true) {
  for (const entry of entries) {
    const waiting = thread.waits.get(entry.interruptId);
    thread.waits.delete(entry.interruptId);
    answers.set(entry.interruptId, entry);
    if (answers.size > ANSWERS_KEPT) answers.delete(answers.keys().next().value);
    ws.send(JSON.stringify({ id: waiting.msgId, result: codexAnswer(waiting, entry) }));
  }
  startRun(thread, { resume: entries });
  if (thread.waits.size && reopen) interrupt(thread);
  else if (thread.turnId) setStatus(thread, 'running');
  else rest(thread);
}

// ---- commands: the app-server has no list, so the bridge offers its own,
// which it maps to app-server calls as codex-acp does, and the skills.
const INIT_PROMPT = 'Generate a file named AGENTS.md that serves as a contributor guide for this repository: '
  + 'its layout, how to build, test and run it, its coding style, and its commit and pull request conventions. '
  + 'Keep it concise and specific to this repository.';
const COMMANDS = [
  { name: 'compact', description: 'Summarize the conversation to free context', call: () => ['thread/compact/start', {}] },
  { name: 'review', description: 'Review the current changes', hint: '[instructions]',
    call: (rest) => ['review/start', { target: rest ? { type: 'custom', instructions: rest } : { type: 'uncommittedChanges' } }] },
  { name: 'review-branch', description: 'Review the changes against a branch', hint: '<branch>',
    call: (rest) => rest && ['review/start', { target: { type: 'baseBranch', branch: rest } }] },
  { name: 'review-commit', description: 'Review the changes a commit made', hint: '<sha>',
    call: (rest) => rest && ['review/start', { target: { type: 'commit', sha: rest, title: null } }] },
  { name: 'init', description: 'Write an AGENTS.md with instructions for Codex', prompt: INIT_PROMPT },
];

async function publishCommands(reload = false) {
  let skills = [];
  try {
    const listed = await request('skills/list', { cwds: [cwd], ...(reload ? { forceReload: true } : {}) });
    skills = listed.data.flatMap((entry) => entry.skills).filter((s) => s.enabled !== false);
  } catch (err) { say(`\n[skills] ${err.message}\n`); }
  publish(main, 'commands', 'application/vnd.flotilla.commands+json', [
    ...COMMANDS.map(({ name, description, hint }) => ({ name, description, ...(hint ? { hint } : {}), insert: `/${name} ` })),
    ...skills.map((s) => ({ name: s.name, description: s.interface?.shortDescription ?? s.shortDescription ?? s.description,
      insert: `$${s.name} `, group: 'Skills' })),
  ]);
}

// A prompt is the last user message of an AG-UI RunAgentInput; the harness
// keeps the history, so only new messages count. While a turn runs, it
// steers that turn.
// `queue` waits for the running turn to end; `steer`, or no mode, joins it.
// A queued prompt starts at once, so the thread doesn't show idle between;
// one that fails to start gives way to the next.
function startQueued(thread) {
  const next = thread.queued.shift();
  if (!next) return rest(thread);
  prompt(thread, next.text, next.clientId).catch((err) => { say(`\n[error] ${err.message}\n`); startQueued(thread); });
}

// A queued prompt is the feeder's alone until it starts, so withdrawing one
// only takes it out of the queue; one already started is past withdrawing.
function withdraw(queued, messageId) {
  const at = messageId == null ? -1 : queued.findIndex((q) => q.clientId === messageId);
  if (at >= 0) queued.splice(at, 1);
  return at >= 0;
}

// The bridge's own command texts become app-server calls; any other text,
// slash or not, goes to Codex as typed.
function command(text) {
  const [, name, rest] = /^\/(\S+)\s*([\s\S]*)$/.exec(text.trim()) ?? [];
  const known = COMMANDS.find((c) => c.name === name);
  if (!known) return null;
  if (known.prompt) return { prompt: known.prompt, name, rest };
  const call = known.call(rest.trim());
  return call ? { call, name, rest } : null;
}

// Codex answers a prompt apart from its turns' notices: a turn that ended before the prompt may be
// told of after its answer. Each is kept until it shows, or the turn its answer names has ended.
async function submit(thread, method, params) {
  const sent = params.clientUserMessageId ?? Symbol('unnamed');
  thread.sent.set(sent, null);
  try {
    const answer = await request(method, params);
    const turn = answer.turn?.id ?? answer.turnId;
    if (!turn || thread.ended.has(turn)) thread.sent.delete(sent);
    else if (thread.sent.has(sent)) thread.sent.set(sent, turn);
    return answer;
  } catch (err) {
    thread.sent.delete(sent);
    throw err;
  } finally {
    if (![...thread.sent.values()].includes(null)) thread.ended.clear();
    rest(thread);
  }
}

async function prompt(thread, text, clientId, mode) {
  if (thread.turnId && mode === 'queue') return thread.queued.push({ text, clientId });
  const mapped = command(text);
  if (mapped) emit(thread, 'Custom', { name: 'command', value: { name: mapped.name, ...(mapped.rest ? { args: mapped.rest } : {}) } });
  if (mapped?.call) {
    const [method, params] = mapped.call;
    return request(method, { threadId: thread.id, ...params });
  }
  const input = [{ type: 'text', text: mapped?.prompt ?? text }];
  if (thread.turnId) return submit(thread, 'turn/steer', { threadId: thread.id, expectedTurnId: thread.turnId, input, clientUserMessageId: clientId });
  return submit(thread, 'turn/start', { threadId: thread.id, input, clientUserMessageId: clientId, ...(approvalPolicy ? { approvalPolicy } : {}) });
}

// The first answer to an approval wins; a second gets 409 naming it. The
// server holds the same rule for every feeder, so only the newest are kept.
const answers = new Map();
const ANSWERS_KEPT = 1000;

async function run(thread, input) {
  const resume = input.resume ?? [];
  const message = (input.messages ?? []).filter((m) => m.role === 'user').at(-1);
  const text = typeof message?.content === 'string' ? message.content
    : (message?.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
  // All of it is checked before anything is answered, so a refused request
  // changes nothing.
  if (message ? !text : !resume.length) return [400, { error: 'no user message' }];
  if (message && thread !== main) return [409, { error: 'a subagent takes no direct input' }];
  if (new Set(resume.map((e) => e.interruptId)).size !== resume.length) return [400, { error: 'an interrupt answered twice' }];
  for (const entry of resume) {
    if (answers.has(entry.interruptId)) return [409, { error: 'answered', by: answers.get(entry.interruptId) }];
    const waiting = thread.waits.get(entry.interruptId);
    if (!waiting) return [404, { error: `no interrupt ${entry.interruptId}` }];
    if (!codexAnswer(waiting, entry)) return [400, { error: `no such choice for ${entry.interruptId}` }];
  }
  if (resume.length) resume_(thread, resume);
  try {
    if (message) await prompt(thread, text, message.id, input.mode);
  } catch (err) {
    if (!resume.length) throw err;
    return [500, { error: `the answers were given, but the prompt failed: ${err.message}` }];
  }
  return [202, { accepted: true }];
}

async function stopTask(thread, task) {
  if (task.status !== 'running') return false;
  if (task.kind === 'shell') {
    task.stopping = true;
    const { terminated } = await request('thread/backgroundTerminals/terminate', { threadId: thread.id, processId: task.processId });
    return terminated;
  }
  // A subagent stops as any thread's turn does; Codex has no call to close it.
  const child = threads.get(task.childThreadId);
  if (!child?.turnId) return false;
  await request('turn/interrupt', { threadId: child.id, turnId: child.turnId });
  return true;
}

async function search(q, limit) {
  if (!q) return [];
  const { files } = await request('fuzzyFileSearch', { query: q, roots: [cwd], cancellationToken: null });
  return files.slice(0, limit).map((f) => ({ path: f.path, kind: f.match_type === 'directory' ? 'dir' : 'file' }));
}

// ---- controls from the server, each answered by a reply with its id.
const KINDS_OF = { 400: 'refused', 404: 'not_found', 409: 'conflict' };
const refused = (kind, reason) => ({ error: { kind, reason } });

async function control(c) {
  const thread = threads.get(c.threadId);
  if (!thread) return refused('not_found', `no thread ${c.threadId}`);
  const task = c.taskId != null ? thread.tasks.get(c.taskId) : undefined;
  if (c.taskId != null && !task) return refused('not_found', `no task ${c.taskId}`);
  switch (c.control) {
    case 'run': {
      const [code, body] = await run(thread, c.input ?? {});
      return code === 202 ? { result: body } : refused(KINDS_OF[code] ?? 'internal', body.error);
    }
    case 'stop': {
      thread.queued.length = 0;
      // The turn ends, clearing turnId, before the interrupt is answered.
      const stopping = thread.turnId;
      if (stopping) await request('turn/interrupt', { threadId: thread.id, turnId: stopping });
      return { result: { stopped: !!stopping } };
    }
    case 'withdraw': return { result: { withdrawn: withdraw(thread.queued, c.messageId) } };
    case 'stop-task': return { result: { stopped: await stopTask(thread, task) } };
    case 'read-output':
      if (!task.output?.url) return refused('not_found', `task ${c.taskId} serves no output`);
      return { result: { data: thread.terminals.get(c.taskId)?.output ?? '', mediaType: 'text/x-ansi' } };
    case 'search': return { result: await search(c.query ?? '', c.limit ?? 50) };
    default: return refused('not_found', `no control ${c.control}`);
  }
}

function controls() {
  // The server closes stdin to stop a feeder, which a platform without TERM has no other way to hear.
  createInterface({ input: process.stdin }).on('close', () => process.exit(0)).on('line', async (line) => {
    let c;
    try { c = JSON.parse(line); } catch { return say(`\n[not a control] ${line}\n`); }
    let answer;
    try { answer = await control(c); } catch (err) { answer = refused('internal', err.message); }
    write({ id: c.id, ...answer });
  });
}

// History: pages newest first, emitted oldest first. It is all read here,
// before any control is taken. The subagents it spawned are read after it,
// as their own threads.
async function history(thread) {
  const turns = [];
  let cursor = null;
  do {
    const page = await request('thread/turns/list', { threadId: thread.id, cursor, limit: 50, sortDirection: 'desc', itemsView: 'full' });
    turns.push(...page.data);
    cursor = page.nextCursor;
  } while (cursor);
  const known = new Set(threads.keys());
  for (const t of turns.reverse()) {
    emit(thread, 'RunStarted', { runId: t.id, ...(thread.parent ? { parent: thread.parent } : {}) });
    for (const item of t.items ?? []) {
      itemCompleted(thread, item, false);
      if (item.type === 'collabAgentToolCall' || item.type === 'subAgentActivity') agentItem(thread, item, item.startedAtMs ?? (t.startedAt ?? 0) * 1000);
    }
    if (t.status === 'inProgress') { thread.turnId = t.id; continue; }
    // An error is news of a turn that just failed: one long over only ended.
    emit(thread, 'RunFinished', { runId: t.id, ...outcome(t) });
  }
  setStatus(thread, thread.turnId ? 'running' : 'idle');
  if (telling) {
    telling = false;
    for (const told of threads.values()) declare(told);
  }
  for (const child of [...threads.values()].filter((c) => !known.has(c.id))) {
    await history(child).catch((err) => say(`\n[history of ${child.id}] ${err.message}\n`));
  }
  return turns.length;
}

ws.addEventListener('message', (e) => {
  const msg = JSON.parse(e.data);
  if (msg.id != null && msg.method) return onServerRequest(msg);
  if (msg.id != null) {
    const r = pending.get(msg.id); pending.delete(msg.id);
    if (!r) return;
    return msg.error ? r.reject(new Error(`${r.method}: ${JSON.stringify(msg.error)}`)) : r.resolve(msg.result);
  }
  onNotification(msg.method, msg.params);
});
ws.addEventListener('error', (e) => { console.error('websocket error', e.message ?? e); process.exit(1); });
// A feeder told to stop has exited before its connection closes: here the app-server went unasked.
ws.addEventListener('close', () => { say('\n[app-server closed]\n'); process.exit(1); });

ws.addEventListener('open', async () => {
  // Background terminals are stopped through an experimental method.
  await request('initialize', { clientInfo: { name: 'fearnought-codex-feeder', version: '0.1.0' }, capabilities: { experimentalApi: true } });
  notify('initialized');
  let turns = 0;
  if (!opt('--thread')) {
    const r = await request('thread/start', { cwd, ...(model ? { model } : {}) });
    main = addThread(r.thread.id, null);
    setStatus(main, 'idle');
  } else {
    await request('thread/resume', { threadId: opt('--thread'), excludeTurns: true, ...(model ? { model } : {}) });
    telling = true;
    main = addThread(opt('--thread'), null);
    // A new thread has no history until its first prompt.
    turns = await history(main);
  }
  await listTitles();
  await publishCommands();
  // Once, when the thread is served: later figures arrive as updates. A login with no
  // ChatGPT plan has none to read.
  await request('account/rateLimits/read', {}).then(publishRateLimits, () => {});
  say(`thread ${main.id}: ${turns} turns of history\n`);
  controls();
});
