#!/usr/bin/env node
// A Claude Agent SDK feeder (docs/feeders.md): one session's events out on
// stdout, controls in on stdin, as feeders/codex serves a Codex thread.
// Diagnostics go to stderr.
//
//   npm ci --prefix feeders/claude-sdk
//   node feeders/claude-sdk/claude-sdk-feeder.mjs (--new [--session-id UUID] [--cwd DIR] | --session ID)
//     [--permission-mode default|acceptEdits|plan|...] [--model M] [--claude PATH]
//     [--settings user,project,local] [--settings-file FILE] [--mcp-servers JSON] [--trace FILE]
//
// Its session is Claude Code's own, as in a terminal: its system prompt, the
// settings, CLAUDE.md, skills, agents and commands it loads from its home and
// working directory, and the `claude` on PATH, or `--claude`'s, where there is
// one. `--settings` names fewer sources (`--settings ''` none), and
// `--settings-file` a settings file laid over them, as `claude --settings` does.
// `--mcp-servers` adds MCP servers, a JSON object by name, beside the ones it loads.
import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { accessSync, appendFileSync, constants, existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';

// The SDK, or a scripted stand-in for it in the feeder's test. Whoever sets
// a feeder's environment can run it as anything already.
const sdk = process.env.FEARNOUGHT_CLAUDE_SDK;
const { getSessionInfo, listSessions, query } = await import(sdk ? pathToFileURL(sdk).href : '@anthropic-ai/claude-agent-sdk');

const args = process.argv.slice(2);
const opt = (name) => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : undefined; };
let cwd = opt('--cwd') ?? process.cwd();
const permissionMode = opt('--permission-mode') ?? 'default';
const sources = opt('--settings');
const mcpServers = opt('--mcp-servers') && JSON.parse(opt('--mcp-servers'));
// The Claude Code a terminal here would run, so one version serves both; the
// SDK's own only where there is none.
function claudeOnPath() {
  for (const dir of (process.env.PATH ?? '').split(delimiter).filter(Boolean)) {
    const file = join(dir, 'claude');
    try {
      accessSync(file, constants.X_OK);
      if (statSync(file).isFile()) return file;
    } catch {}
  }
  return undefined;
}
const claude = opt('--claude') ?? claudeOnPath();
const resumed = opt('--session');
const chosen = opt('--session-id');
// The caller fixes a new session's id before launch, so it knows the thread
// without waiting to be told. A resumed session already has its own.
if (chosen && (resumed || !args.includes('--new'))) {
  console.error('--session-id names a new session: use it with --new, not --session');
  process.exit(2);
}
if (chosen && !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(chosen)) {
  console.error(`--session-id is not a UUID: ${chosen}`);
  process.exit(2);
}
const threadId = resumed ?? chosen ?? randomUUID();

const write = (line) => process.stdout.write(JSON.stringify(line) + '\n');
// The declaration comes first: this feeder takes controls.
write({ type: 'Hello', contract: 2, capabilities: { input: true } });

// ---- the thread's events, which the server numbers.
let emitting = threadId;
const emit = (type, fields) => write({ type, threadId: emitting, ...fields });

// State documents by key, each sent whole.
const publish = (key, mediaType, snapshot) => emit('StateSnapshot', { key, mediaType, snapshot });
let status = null;
const setStatus = (value) => {
  if (value === status) return;
  status = value;
  publish('status', 'application/json', value);
};

// The thread's declaration: what its watchers may do, and what lists it.
const declare = (title) => write({ type: 'Hello', contract: 2, threadId, cwd,
  capabilities: { input: true, modes: ['steer', 'queue'], withdraw: true, commands: true, roots: [{ path: cwd, local: true }] },
  ...(title ? { title } : {}) });

// ---- history: the session log through the replay translator, so live and
// replayed threads come from one mapping of Claude's tools.
const translator = fileURLToPath(new URL('../claude-log/claude-to-events.py', import.meta.url));
function history() {
  // Claude hashes long project directory names, so the log is found by its session id.
  const projects = join(process.env.CLAUDE_CONFIG_DIR ?? join(homedir(), '.claude'), 'projects');
  const file = readdirSync(projects).map((dir) => join(projects, dir, `${threadId}.jsonl`)).find(existsSync);
  if (!file) throw new Error(`no session log for ${threadId} in ${projects}`);
  const out = execFileSync('python3', [translator, file], { maxBuffer: 1 << 30, encoding: 'utf-8' });
  let turns = 0;
  for (const line of out.split('\n')) {
    if (!line) continue;
    // Replay serves the main thread only; a subagent's live thread starts with its first message.
    const { type, threadId: thread, seq, source, ...fields } = JSON.parse(line);
    if (type === 'Hello' || thread !== threadId) continue;
    emit(type, fields);
    if (type === 'RunStarted') turns++;
  }
  return turns;
}

// ---- tools, as the translator titles and kinds them.
const KINDS = { Bash: 'shell', Edit: 'edit', MultiEdit: 'edit', Write: 'edit', NotebookEdit: 'edit', Read: 'read',
  Grep: 'search', Glob: 'search', Agent: 'agent', Task: 'agent', WebFetch: 'web', WebSearch: 'web' };
const PATH_TITLES = { Read: 'file_path', Write: 'file_path', Edit: 'file_path', MultiEdit: 'file_path', NotebookEdit: 'notebook_path' };
const SUMMARY_TITLES = { Grep: 'pattern', Glob: 'pattern', Agent: 'description', Task: 'description', WebFetch: 'url',
  WebSearch: 'query', Skill: 'skill' };
const kindOf = (name) => (name.startsWith('mcp__') ? 'mcp' : KINDS[name] ?? 'other');
const shorten = (text) => { const t = text.split(/\s+/).filter(Boolean).join(' '); return t.length <= 120 ? t : `${t.slice(0, 119)}…`; };
function titleOf(name, input) {
  for (const key of name === 'Bash' ? ['description', 'command'] : []) if (typeof input[key] === 'string' && input[key].trim()) return shorten(input[key]);
  const key = PATH_TITLES[name] ?? SUMMARY_TITLES[name];
  if (typeof input[key] === 'string') return shorten(input[key]);
  if (name.startsWith('mcp__')) { const [server, tool] = name.slice(5).split('__'); return tool ? `${server}: ${tool}` : server; }
  const first = Object.values(input).find((v) => typeof v === 'string' && v.trim());
  return first ? shorten(first) : name;
}
const resultText = (content) => (typeof content === 'string' ? content
  : Array.isArray(content) ? content.filter((b) => b.type === 'text').map((b) => b.text).join('\n') : '');
function unifiedDiff(path, hunks) {
  const lines = [`--- ${path}`, `+++ ${path}`];
  for (const h of hunks) lines.push(`@@ -${h.oldStart ?? 0},${h.oldLines ?? 0} +${h.newStart ?? 0},${h.newLines ?? 0} @@`, ...(h.lines ?? []));
  return lines.join('\n') + '\n';
}

// ---- the checklist: TodoWrite sends the whole list; TaskCreate and
// TaskUpdate change one entry each, so the list is kept here.
let checklist = [];
const publishChecklist = () => publish('checklist', 'application/vnd.flotilla.checklist+json', checklist);
function checklistCall(name, input, result) {
  if (name === 'TodoWrite' && Array.isArray(input.todos)) {
    checklist = input.todos.map((t, i) => ({ id: String(i + 1), content: t.content, status: t.status, ...(t.activeForm ? { activeForm: t.activeForm } : {}) }));
  } else if (name === 'TaskCreate' && result?.task?.id) {
    checklist.push({ id: result.task.id, content: result.task.subject, status: 'pending', ...(input.activeForm ? { activeForm: input.activeForm } : {}) });
  } else if (name === 'TaskUpdate' && result?.success) {
    const entry = checklist.find((t) => t.id === input.taskId);
    if (!entry) return;
    if (input.status === 'deleted') checklist = checklist.filter((t) => t !== entry);
    else Object.assign(entry, input.status ? { status: input.status } : {}, input.subject ? { content: input.subject } : {},
      input.activeForm ? { activeForm: input.activeForm } : {});
  } else return;
  publishChecklist();
}

// ---- tasks: subagents and background shells, from the SDK's task messages.
const tasks = new Map();
const publishTasks = () => publish('tasks', 'application/vnd.flotilla.tasks+json', [...tasks.values()]);
const TASK_KINDS = { local_agent: 'subagent', remote_agent: 'subagent', local_bash: 'shell', monitor: 'monitor' };
const ENDED = { completed: 'completed', failed: 'failed', killed: 'cancelled', stopped: 'cancelled' };
function taskMessage(m) {
  if (m.subtype === 'task_started') {
    if (!TASK_KINDS[m.task_type]) say(`\n[task type ${m.task_type}]\n`);
    tasks.set(m.task_id, { id: m.task_id, kind: TASK_KINDS[m.task_type] ?? 'other', title: m.description, status: 'running',
      startedAt: Date.now(), ...(m.tool_use_id ? { toolCallId: m.tool_use_id } : {}), awaited: !m.is_backgrounded,
      ...(m.tool_use_id && TASK_KINDS[m.task_type] === 'subagent' ? { childThreadId: childId(m.tool_use_id) } : {}) });
  } else {
    const task = tasks.get(m.task_id);
    const ended = ENDED[m.subtype === 'task_updated' ? m.patch?.status : m.status];
    if (!task || !ended || task.endedAt) return;
    // The file for a watcher on this machine; the route for one elsewhere.
    const output = { path: m.output_file, local: true, url: `/threads/${encodeURIComponent(threadId)}/tasks/${encodeURIComponent(m.task_id)}/output`,
      ...(task.kind === 'shell' ? { mediaType: 'text/x-ansi' } : {}) };
    Object.assign(task, { status: ended, endedAt: Date.now() }, m.output_file ? { output } : {});
    const child = task.toolCallId && children.get(task.toolCallId);
    if (child) { enter(child); finishRun(ended === 'cancelled' ? { type: 'cancelled' } : undefined); leave(); }
  }
  publishTasks();
}

// ---- commands: the harness's list, less what only a terminal can run (#694 C3).
let terminalOnly = new Set();
const publishCommands = (commands) => publish('commands', 'application/vnd.flotilla.commands+json', commands
  .filter((c) => !terminalOnly.has(c.name))
  .map((c) => ({ name: c.name, description: c.description, ...(c.argumentHint ? { hint: c.argumentHint } : {}),
    ...(c.aliases?.length ? { aliases: c.aliases } : {}), insert: `/${c.name} ` })));

// ---- the live stream. A turn is cut into AG-UI runs where it waits on an
// Interrupt, as for Codex.
let turnOpen = false;
let runId = null;
let runOpen = false;
let stopping = false;
const startRun = (input = {}) => {
  runId = randomUUID();
  runOpen = true;
  emit('RunStarted', { runId, timestamp: Date.now(), ...(Object.keys(input).length ? { input } : {}),
    ...(inChild ? { parent: { threadId, toolCallId: inChild.c.parentCall } } : {}) });
  // Claude starts turns of its own too, as when a background task ends.
  if (!inChild && !turnOpen) { turnOpen = true; setStatus('running'); }
};
// The API error a turn met, held until its result says whether that ended it.
let refusal = null;
const failRun = (message, code, resetsAt) => {
  emit('RunError', { message, ...(code ? { code } : {}), ...(resetsAt ? { resetsAt } : {}) });
  runOpen = false;
};
const finishRun = (outcome) => { if (runOpen) emit('RunFinished', { runId, ...(outcome ? { outcome } : {}) }); runOpen = false; };

// One API message is spread over stream events; blocks are keyed by index.
// The main thread's stream state lives in these; a subagent's is swapped in
// for the length of one of its messages (enter, leave).
let messageId = null;
let blocks = new Map();
let blockIds = new Map();
function blockId(suffix) {
  const key = `${messageId}\0${suffix}`;
  const n = blockIds.get(key) ?? 0;
  blockIds.set(key, n + 1);
  const id = suffix ? `${messageId}.${suffix}` : messageId;
  return n ? `${id}.${n}` : id;
}
let calls = new Map();
let streamedIds = new Set();

// A subagent is a child thread named for the call that started it, which
// its messages carry as parent_tool_use_id.
const childId = (toolCallId) => `agent-${toolCallId}`;
const children = new Map();
let inChild = null;
function child(toolCallId) {
  let c = children.get(toolCallId);
  if (c) return c;
  const id = childId(toolCallId);
  c = { id, parentCall: toolCallId, messageId: null, blocks: new Map(), blockIds: new Map(), calls: new Map(), streamedIds: new Set(), runId: null, runOpen: false };
  children.set(toolCallId, c);
  write({ type: 'Hello', contract: 2, threadId: id, cwd, capabilities: { input: false, roots: [{ path: cwd, local: true }] },
    parent: { threadId, toolCallId } });
  return c;
}
function enter(c) {
  const main = { messageId, blocks, blockIds, calls, streamedIds, runId, runOpen };
  ({ messageId, blocks, blockIds, calls, streamedIds, runId, runOpen } = c);
  inChild = { c, main };
  emitting = c.id;
}
function leave() {
  const { c, main } = inChild;
  Object.assign(c, { messageId, blocks, blockIds, calls, streamedIds, runId, runOpen });
  ({ messageId, blocks, blockIds, calls, streamedIds, runId, runOpen } = main);
  inChild = null;
  emitting = threadId;
}

// A local command's output (/context, /cost) comes whole, as an assistant
// message the model never wrote, so no stream event carries it.
function unstreamed(message) {
  if (streamedIds.has(message.id)) return;
  messageId = message.id;
  for (const b of message.content ?? []) {
    if (b.type !== 'text' || !b.text) continue;
    if (!runOpen) startRun();
    const id = blockId('');
    emit('TextMessageStart', { messageId: id, role: 'assistant' });
    emit('TextMessageContent', { messageId: id, delta: b.text });
    emit('TextMessageEnd', { messageId: id });
  }
}

function streamEvent(e) {
  switch (e.type) {
    case 'message_start': messageId = e.message.id; blocks = new Map(); streamedIds.add(messageId); break;
    case 'content_block_start': {
      const b = e.content_block;
      if (!runOpen) startRun();
      if (b.type === 'text') blocks.set(e.index, { type: 'text', id: blockId(''), open: false });
      else if (b.type === 'thinking') blocks.set(e.index, { type: 'thinking', id: blockId('reasoning'), open: false });
      else if (b.type === 'tool_use') {
        blocks.set(e.index, { type: 'tool_use', id: b.id, name: b.name, json: '' });
        emit('ToolCallStart', { toolCallId: b.id, toolCallName: b.name, kind: kindOf(b.name), parentMessageId: messageId, timestamp: Date.now() });
      }
      break;
    }
    case 'content_block_delta': {
      const b = blocks.get(e.index);
      const d = e.delta;
      if (!b) break;
      if (d.type === 'text_delta' && d.text) {
        if (!b.open) { b.open = true; emit('TextMessageStart', { messageId: b.id, role: 'assistant' }); }
        emit('TextMessageContent', { messageId: b.id, delta: d.text }); if (!inChild) say(d.text);
      } else if (d.type === 'thinking_delta' && d.thinking) {
        // Thinking shows only when the model returns its summary; omitted
        // thinking streams no text, and an empty Block would show as a gap.
        if (!b.open) { b.open = true; emit('ReasoningMessageStart', { messageId: b.id }); }
        emit('ReasoningMessageContent', { messageId: b.id, delta: d.thinking });
      } else if (d.type === 'input_json_delta' && d.partial_json) {
        b.json += d.partial_json;
        emit('ToolCallArgs', { toolCallId: b.id, delta: d.partial_json });
      }
      break;
    }
    case 'content_block_stop': {
      const b = blocks.get(e.index);
      if (b?.type === 'text' && b.open) emit('TextMessageEnd', { messageId: b.id });
      else if (b?.type === 'thinking' && b.open) emit('ReasoningMessageEnd', { messageId: b.id });
      else if (b?.type === 'tool_use') {
        let input = {};
        try { input = JSON.parse(b.json || '{}'); } catch {}
        calls.set(b.id, { name: b.name, input });
        // The title waits for the whole input, so it arrives on the call's end.
        emit('ToolCallEnd', { toolCallId: b.id, title: titleOf(b.name, input) });
        if (b.name === 'TodoWrite' && !inChild) checklistCall(b.name, input);
        if (b.name === 'Bash' && !inChild) say(`\n$ ${input.command}\n`);
      }
      break;
    }
  }
}

function toolResult(block, structured) {
  const call = calls.get(block.tool_use_id);
  if (!call) return;
  calls.delete(block.tool_use_id);
  const side = structured && typeof structured === 'object' ? structured : {};
  let content = resultText(block.content);
  // A call refused because the turn was stopped ends as cancelled, not failed.
  const status = side.interrupted === true || (block.is_error && stopping) ? 'cancelled' : block.is_error ? 'failed' : 'ok';
  let fields = { mediaType: call.name === 'Bash' ? 'text/x-ansi' : 'text/plain' };
  if (Array.isArray(side.structuredPatch)) {
    content = unifiedDiff(side.filePath ?? '', side.structuredPatch);
    fields = { mediaType: 'text/x-diff', structured: { filePath: side.filePath ?? '', hunks: side.structuredPatch } };
  }
  emit('ToolCallResult', { toolCallId: block.tool_use_id, messageId: `${block.tool_use_id}-result`, status, ...fields, content });
  if (!inChild) checklistCall(call.name, call.input, side);
}

// What ended a turn: Claude Code's own words, its name for the error, and when
// a usage limit resets, which the SDK gives in seconds.
function failure(result) {
  const said = result.result || result.errors?.join('\n') || resultText(refusal?.message.content);
  const named = [result.api_error, refusal?.error, result.api_error_type, result.subtype].find((name) => name && !['unknown', 'success'].includes(name));
  const resetsAt = refusal?.api_error_params?.rate_limit_info?.resetsAt;
  return [said || `the turn ended: ${named ?? 'no reason given'}`, named, resetsAt && resetsAt * 1000];
}

// Every SDK message as received, to see what the harness sends.
const trace = opt('--trace');

function onMessage(m) {
  if (trace) appendFileSync(trace, JSON.stringify(m) + '\n');
  if (m.parent_tool_use_id) {
    if (!['stream_event', 'assistant', 'user'].includes(m.type)) return;
    const c = child(m.parent_tool_use_id);
    enter(c);
    try { onSubagentMessage(m); } finally { leave(); }
    return;
  }
  switch (m.type) {
    case 'stream_event': streamEvent(m.event); break;
    // Claude Code says an API error as a message of its own; its turn's end says it.
    case 'assistant': if (m.is_api_error_message) refusal = m; else unstreamed(m.message); break;
    case 'rate_limit_event': if (m.rate_limit_info?.unifiedWindows) publish('rate-limits', 'application/json', m.rate_limit_info); break;
    case 'user':
      if (Array.isArray(m.message?.content)) for (const b of m.message.content) if (b.type === 'tool_result') toolResult(b, m.tool_use_result);
      break;
    case 'result': {
      // What still waits when the turn ends will never be answered.
      if (waits.size) answer([...waits.keys()].map((interruptId) => ({ interruptId, status: 'cancelled' })), false);
      if (!runOpen) startRun();
      // A turn an API error ended is still a `success` with `is_error`.
      const failed = m.is_error || m.subtype !== 'success';
      if (stopping) finishRun({ type: 'cancelled' });
      else if (failed) failRun(...failure(m));
      else {
        if (refusal) unstreamed(refusal.message);
        finishRun();
      }
      if (failed) say(`\n[turn ended: ${m.terminal_reason ?? m.subtype}]\n`);
      turnOpen = false; stopping = false; refusal = null;
      say('\n[turn done]\n');
      startQueued();
      break;
    }
    case 'system':
      if (m.subtype === 'init') terminalOnly = new Set(m.terminal_slash_commands ?? []);
      else if (m.subtype === 'commands_changed') publishCommands(m.commands);
      else if (m.subtype === 'compact_boundary') emit('Custom', { name: 'compaction', value: {} });
      else if (m.subtype?.startsWith('task_')) taskMessage(m);
      break;
  }
}

function onSubagentMessage(m) {
  if (m.type === 'stream_event') return streamEvent(m.event);
  if (m.type === 'assistant') return unstreamed(m.message);
  const content = m.message?.content;
  if (typeof content === 'string' || content?.some((b) => b.type === 'text')) {
    // The brief the subagent was started with.
    if (!runOpen) startRun();
    const id = m.uuid ?? randomUUID();
    emit('TextMessageStart', { messageId: id, role: 'user' });
    emit('TextMessageContent', { messageId: id, delta: typeof content === 'string' ? content : resultText(content) });
    emit('TextMessageEnd', { messageId: id });
  }
  if (Array.isArray(content)) for (const b of content) if (b.type === 'tool_result') toolResult(b, m.tool_use_result);
}

// ---- approvals and questions: canUseTool holds the turn until answered.
const waits = new Map();
const answers = new Map();

function interrupt() {
  if (!runOpen) startRun();
  emit('RunFinished', { runId, outcome: { type: 'interrupt', interrupts: [...waits.values()].map((w) => w.interrupt) } });
  runOpen = false;
  setStatus('requires_action');
}

// AskUserQuestion's questions, keyed by position: their text is the answer's key.
function questionInterrupt(id, input) {
  const properties = {};
  input.questions.forEach((q, i) => {
    const choices = [...(q.options ?? []).map((o) => ({ const: o.label, title: o.label, description: o.description })),
      { type: 'string', title: 'Other' }];
    properties[`q${i}`] = { title: q.header, description: q.question,
      ...(q.multiSelect ? { type: 'array', items: { anyOf: choices } } : { anyOf: choices }) };
  });
  return { id, reason: 'question', responseSchema: { type: 'object', required: Object.keys(properties), properties } };
}

function approvalInterrupt(id, toolName, options) {
  const decisions = [['allow', 'Approve'], ...(options.suggestions?.length ? [['allowSession', 'Approve for this session']] : []), ['deny', 'Deny']];
  const message = options.title ?? options.description ?? options.decisionReason;
  return { id, reason: 'approval', ...(typeof message === 'string' ? { message } : {}),
    ...(calls.has(options.toolUseID) ? { toolCallId: options.toolUseID } : {}),
    responseSchema: { type: 'object', required: ['decision'], properties: {
      decision: { title: 'Decision', oneOf: decisions.map(([value, title]) => ({ const: value, title })) } } } };
}

function canUseTool(toolName, input, options) {
  if (stopping) return Promise.resolve({ behavior: 'deny', message: 'The user stopped the turn.', interrupt: true });
  const id = options.toolUseID ?? randomUUID();
  return new Promise((resolve) => {
    const question = toolName === 'AskUserQuestion' && Array.isArray(input.questions);
    waits.set(id, { resolve, toolName, input, suggestions: options.suggestions,
      interrupt: question ? questionInterrupt(id, input) : approvalInterrupt(id, toolName, options) });
    say(`\n[${question ? 'question' : 'approval'} ${id}: ${toolName}]\n`);
    interrupt();
  });
}

// Claude's answer to what it waits on, from a resume entry; null if the entry
// names no choice it offered.
function permission(waiting, entry) {
  const payload = entry.payload ?? {};
  if (waiting.interrupt.reason === 'question') {
    if (entry.status === 'cancelled') return { behavior: 'deny', message: 'The user dismissed the question.' };
    // Free text is a choice, so an answer need only have the schema's shape.
    const shaped = (q, v) => typeof v === 'string' || (q.multiSelect && Array.isArray(v) && v.every((s) => typeof s === 'string'));
    if (!waiting.input.questions.every((q, i) => shaped(q, payload[`q${i}`]))) return null;
    const given = {};
    waiting.input.questions.forEach((q, i) => {
      const v = payload[`q${i}`];
      given[q.question] = Array.isArray(v) ? v.join(', ') : v;
    });
    return { behavior: 'allow', updatedInput: { ...waiting.input, answers: given } };
  }
  const decision = entry.status === 'cancelled' ? 'deny' : payload.decision;
  if (decision === 'allow') return { behavior: 'allow', updatedInput: waiting.input };
  if (decision === 'allowSession' && waiting.suggestions?.length) {
    return { behavior: 'allow', updatedInput: waiting.input, updatedPermissions: waiting.suggestions };
  }
  if (decision === 'deny') return { behavior: 'deny', message: entry.status === 'cancelled' ? 'The user stopped the turn.' : 'The user denied this.' };
  return null;
}

function answer(entries, reopen = true) {
  for (const entry of entries) {
    const waiting = waits.get(entry.interruptId);
    waits.delete(entry.interruptId);
    answers.set(entry.interruptId, entry);
    waiting.resolve(permission(waiting, entry));
  }
  startRun({ resume: entries });
  if (waits.size && reopen) interrupt();
  else setStatus(turnOpen ? 'running' : 'idle');
}

// ---- input: one long-lived query fed by this queue of user messages.
const inbox = [];
let wake = null;
async function* prompts() {
  for (;;) {
    while (inbox.length) yield inbox.shift();
    await new Promise((resolve) => { wake = resolve; });
  }
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const queued = [];
function startQueued() {
  const next = queued.shift();
  if (!next) return setStatus('idle');
  send(next.text, next.clientId);
}

// The SDK never sees a queued prompt before it starts, so withdrawing one
// only takes it out of the queue; one already started is past withdrawing.
function withdraw(messageId) {
  const at = messageId == null ? -1 : queued.findIndex((q) => q.clientId === messageId);
  if (at >= 0) queued.splice(at, 1);
  return at >= 0;
}

// A prompt sent while a turn runs joins it (steer); `queue` holds it for the
// turn's end, which the SDK leaves to its host.
function send(text, clientId = randomUUID(), mode) {
  if (turnOpen && mode === 'queue') return queued.push({ text, clientId });
  if (!turnOpen) startRun();
  setStatus('running');
  emit('TextMessageStart', { messageId: clientId, role: 'user' });
  emit('TextMessageContent', { messageId: clientId, delta: text });
  emit('TextMessageEnd', { messageId: clientId });
  // A UUID id is kept as the log record's, so a replay names the prompt as its sender did.
  inbox.push({ type: 'user', message: { role: 'user', content: text }, parent_tool_use_id: null, session_id: threadId,
    origin: { kind: 'human' }, ...(UUID.test(clientId) ? { uuid: clientId } : {}) });
  wake?.();
}

async function stop() {
  queued.length = 0;
  if (!turnOpen) return false;
  stopping = true;
  if (waits.size) answer([...waits.keys()].map((interruptId) => ({ interruptId, status: 'cancelled' })), false);
  await session.interrupt();
  return true;
}

function run(input) {
  const resume = input.resume ?? [];
  const message = (input.messages ?? []).filter((m) => m.role === 'user').at(-1);
  const text = typeof message?.content === 'string' ? message.content
    : (message?.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
  if (message ? !text : !resume.length) return [400, { error: 'no user message' }];
  if (new Set(resume.map((e) => e.interruptId)).size !== resume.length) return [400, { error: 'an interrupt answered twice' }];
  for (const entry of resume) {
    if (answers.has(entry.interruptId)) return [409, { error: 'answered', by: answers.get(entry.interruptId) }];
    const waiting = waits.get(entry.interruptId);
    if (!waiting) return [404, { error: `no interrupt ${entry.interruptId}` }];
    if (!permission(waiting, entry)) return [400, { error: `no such choice for ${entry.interruptId}` }];
  }
  if (resume.length) answer(resume);
  if (message) send(text, message.id, input.mode);
  return [202, { accepted: true }];
}

// ---- controls from the server, each answered by a reply with its id.
const KINDS_OF = { 400: 'refused', 404: 'not_found', 409: 'conflict' };
const refused = (kind, reason) => ({ error: { kind, reason } });
// A task's output file is sent in parts of at most this many bytes, cut
// only between characters.
const PART = 256 * 1024;
function parts(bytes) {
  const cut = [];
  let at = 0;
  do {
    let end = Math.min(at + PART, bytes.length);
    while (end < bytes.length && end > at + 1 && (bytes[end] & 0xc0) === 0x80) end--;
    cut.push(bytes.subarray(at, end).toString('utf-8'));
    at = end;
  } while (at < bytes.length);
  return cut;
}

async function control(c) {
  if (c.threadId !== threadId) return [refused('not_found', `no thread ${c.threadId}`)];
  switch (c.control) {
    case 'run': {
      const [code, body] = run(c.input ?? {});
      return [code === 202 ? { result: body } : refused(KINDS_OF[code] ?? 'internal', body.error)];
    }
    case 'stop': return [{ result: { stopped: await stop() } }];
    case 'withdraw': return [{ result: { withdrawn: withdraw(c.messageId) } }];
    case 'stop-task':
      if (!tasks.has(c.taskId)) return [refused('not_found', `no task ${c.taskId}`)];
      await session.stopTask(c.taskId);
      return [{ result: { stopped: true } }];
    case 'read-output': {
      const output = tasks.get(c.taskId)?.output;
      let body;
      try { body = output && readFileSync(output.path); } catch {}
      if (body === undefined) return [refused('not_found', `no output for task ${c.taskId}`)];
      const cut = parts(body);
      return cut.map((data, i) => ({ result: { data, ...(i ? {} : { mediaType: output.mediaType ?? 'text/plain' }) },
        ...(i < cut.length - 1 ? { more: true } : {}) }));
    }
    default: return [refused('not_found', `no control ${c.control}`)];
  }
}

function controls() {
  createInterface({ input: process.stdin }).on('line', async (line) => {
    let c;
    try { c = JSON.parse(line); } catch { return say(`\n[not a control] ${line}\n`); }
    let replies;
    try { replies = await control(c); } catch (err) { replies = [refused('internal', err.message)]; }
    for (const reply of replies) write({ id: c.id, ...reply });
  });
}

const say = (s) => process.stderr.write(s);

if (resumed) cwd = opt('--cwd') ?? (await getSessionInfo(threadId))?.cwd ?? cwd;
let turns = 0;
try {
  if (resumed) turns = history();
} catch (err) {
  say(`\n[history] ${err.message}\n`);
  process.exit(1);
}
// Only now may the thread be given a prompt: the server knows a repeat by the history.
declare();
setStatus('idle');

// The harness runs on the account's OAuth credentials (`claude login`, or
// CLAUDE_CODE_OAUTH_TOKEN from `claude setup-token`), never on an API key
// that happens to be in the environment.
const { ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN, ...env } = process.env;

const session = query({ prompt: prompts(), options: {
  // The SDK's types require its acknowledgement of a mode that asks for nothing.
  ...(permissionMode === 'bypassPermissions' ? { allowDangerouslySkipPermissions: true } : {}),
  cwd, permissionMode, canUseTool, includePartialMessages: true, env,
  systemPrompt: { type: 'preset', preset: 'claude_code' },
  // Left out, the SDK loads every source, as Claude Code does.
  ...(sources === undefined ? {} : { settingSources: sources.split(',').filter(Boolean) }),
  ...(opt('--settings-file') ? { settings: opt('--settings-file') } : {}),
  ...(mcpServers ? { mcpServers } : {}),
  ...(claude ? { pathToClaudeCodeExecutable: claude } : {}),
  ...(resumed ? { resume: threadId } : { sessionId: threadId }),
  ...(opt('--model') ? { model: opt('--model') } : {}),
  stderr: (data) => process.stderr.write(data),
} });
session.supportedCommands().then(publishCommands, (err) => say(`\n[commands] ${err.message}\n`));
listSessions({ dir: cwd, limit: 50 }).then((listed) => {
  const own = listed.find((s) => s.sessionId === threadId);
  if (own?.customTitle ?? own?.summary) declare(own.customTitle ?? own.summary);
}, () => {});

say(`session ${threadId}: ${turns} turns of history\n`);
controls();

try {
  for await (const m of session) onMessage(m);
} catch (err) {
  say(`\n[session ended] ${err.message}\n`);
  process.exit(1);
}
say('\n[session closed]\n');
process.exit(0);
