#!/usr/bin/env node
// Plays a recording's harness over stdio, for the feeder's tests:
//   replay.mjs RECORDING [--process N] [--skip ID,...] [--gap MS]
//
// What the recorded harness wrote is written when the client has sent what the recording's client
// had sent by then: requests and notices match by method, answers by the request they answer.
// A recording holds several processes when its client restarted the harness: --process picks one,
// from 0. --skip leaves out requests by their recorded ids (`cancel` for the cancels), with their
// answers. Waits longer than --gap are cut to it.
//
// The turn probe (harnesses/opencode.json) is answered as OpenCode does, whether or not the
// recording's client sent one: a turn runs while the recording has more output to come before the
// client's next message, or until that message where the recording's own probe found one running.
// What the client sent is written to $REPLAY_LOG, a line each.
//
// A recording of OpenCode's log scenario also has what it gave a plugin. The plugins of the
// configuration in the environment are run over that, as OpenCode runs them.
//
//   replay.mjs RECORDING --serve [--empty]
//
// answers as the recorded `opencode serve --stdio` did, or as one whose home is empty would.
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const [file, ...args] = process.argv.slice(2);
const opt = (name, otherwise) => (args.includes(name) ? args[args.indexOf(name) + 1] : otherwise);
const gap = Number(opt('--gap', '15'));
const skip = new Set(opt('--skip', '').split(',').filter(Boolean));

const isProbe = (m) => m.method === '_session/steering' && m.params.prompt[0].type === 'image';
const processes = [[]];
const saved = new Map();
for (const line of readFileSync(file, 'utf8').split('\n').filter(Boolean)) {
  const { t, way, line: raw } = JSON.parse(line);
  if (way === 'exit') processes.push([]);
  else if (way === 'saved') { const { path, body } = JSON.parse(raw.replaceAll('{cwd}', process.cwd())); saved.set(path, body); }
  else processes.at(-1).push({ t, way, m: JSON.parse(raw.replaceAll('{cwd}', process.cwd())) });
}
const all = processes[Number(opt('--process', '0'))];
const left = new Set(all.filter(({ way, m }) => way === 'in' && m.method && (isProbe(m) || skip.has(String(m.id)) || (skip.has('cancel') && m.method === 'session/cancel'))));
const ids = new Set([...left].map(({ m }) => m.id).filter((id) => id != null));
const entries = all.filter((e) => !left.has(e) && !(e.way === 'out' && !e.m.method && ids.has(e.m.id)));
// The client's messages before which the recording's own probe found a turn running.
const during = new Set();
for (const probe of [...left].filter(({ m }) => isProbe(m))) {
  const answered = all.findIndex(({ way, m }) => way === 'out' && !m.method && m.id === probe.m.id);
  const next = all.slice(answered).find((e) => entries.includes(e));
  if (all[answered]?.m.error && next?.way === 'in') during.add(next);
}

const log = (m) => process.env.REPLAY_LOG && appendFileSync(process.env.REPLAY_LOG, JSON.stringify(m) + '\n');
const write = (m) => process.stdout.write(JSON.stringify(m) + '\n');
log({ pid: process.pid, env: Object.fromEntries(Object.entries(process.env).filter(([k]) => /^(OPENCODE|XDG)_/.test(k))) });

if (args.includes('--serve')) await serve();
async function serve() {
  const server = createServer(async (request, response) => {
    let body = '';
    for await (const chunk of request) body += chunk;
    if (body) log({ path: request.url, body: JSON.parse(body) });
    if (request.method === 'DELETE') log({ path: request.url, method: 'DELETE' });
    const found = body || request.method === 'DELETE' ? {} : !args.includes('--empty') && saved.get(request.url);
    response.writeHead(found ? 200 : 404).end(JSON.stringify(found || {}));
  }).listen(0, '127.0.0.1', () => process.stdout.write(JSON.stringify({ url: `http://127.0.0.1:${server.address().port}` }) + '\n'));
  process.stdin.resume().on('end', () => process.exit(0));
  await new Promise(() => {});
}

// ---- the plugin API, as far as the recording has it.
const sessions = new Map();
const hooks = new Map();
const events = [];
let happened = () => {};
const ctx = {
  session: {
    get: async ({ sessionID }) => sessions.get(sessionID).session,
    context: async ({ sessionID }) => sessions.get(sessionID).context,
    hook: (name, run) => hooks.set(name, run),
    interrupt: async () => {},
    wait: async () => {},
  },
  event: {
    async *subscribe() {
      for (;;) {
        while (events.length) yield events.shift();
        await new Promise((resolve) => { happened = resolve; });
      }
    },
  },
};
for (const { package: directory, options } of JSON.parse(process.env.OPENCODE_CONFIG_CONTENT || '{}').plugins ?? []) {
  if (existsSync(join(directory, 'index.js'))) (await import(join(directory, 'index.js'))).default.setup({ ...ctx, options });
}
async function given({ event, hook, sessionID, session, context }) {
  if (session) sessions.set(sessionID, { session, context });
  if (hook) return hooks.get(hook)?.({ sessionID });
  events.push(event);
  happened();
}

// A turn's own output, by which a recording shows that one runs.
const TURN = ['agent_message_chunk', 'agent_thought_chunk', 'tool_call', 'tool_call_update'];
let at = 0;
const running = () => {
  for (const e of entries.slice(at)) {
    const { way, m } = e;
    if (way === 'in') return during.has(e);
    if (m.result?.stopReason || TURN.includes(m.params?.update?.sessionUpdate) && m.method === 'session/update') return speaking;
  }
  return false;
};
// Set while a turn's output is being told.
let speaking = false;

const inbox = [];
let arrived = () => {};
createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line);
  log(m);
  if (isProbe(m)) {
    return write({ jsonrpc: '2.0', id: m.id, ...(running() ? { error: { code: -32602, message: 'Invalid params: image content has no data or uri', data: { field: 'prompt' } } }
      : { result: { outcome: 'promptRequired', reason: 'noRunningTurn' } }) });
  }
  inbox.push(m);
  arrived();
}).on('close', () => process.exit(0));

const matches = (wanted, m) => (wanted.method ? m.method === wanted.method : !m.method && m.id === wanted.id);
async function received(wanted) {
  for (;;) {
    const found = inbox.findIndex((m) => matches(wanted, m));
    if (found >= 0) return inbox.splice(found, 1)[0];
    await new Promise((resolve) => { arrived = resolve; });
  }
}

const mapped = new Map();
let before = 0;
for (; at < entries.length; at++) {
  const { t, way, m } = entries[at];
  if (way === 'in') {
    const got = await received(m);
    if (m.id != null && m.method) mapped.set(m.id, got.id);
  } else if (way === 'plugin') {
    await sleep(Math.min(gap, (t - before) * 1000));
    await given(m);
  } else {
    await sleep(Math.min(gap, (t - before) * 1000));
    if (m.method === 'session/update' && TURN.includes(m.params.update.sessionUpdate)) speaking = true;
    if (m.result?.stopReason) speaking = false;
    write(m.method ? m : { ...m, id: mapped.get(m.id) });
  }
  before = t;
}
