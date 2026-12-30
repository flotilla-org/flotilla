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
// client's next message. What the client sent is written to $REPLAY_LOG, a line each.
import { appendFileSync, readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const [file, ...args] = process.argv.slice(2);
const opt = (name, otherwise) => (args.includes(name) ? args[args.indexOf(name) + 1] : otherwise);
const gap = Number(opt('--gap', '15'));
const skip = new Set(opt('--skip', '').split(',').filter(Boolean));

const isProbe = (m) => m.method === '_session/steering' && m.params.prompt[0].type === 'image';
const processes = [[]];
for (const line of readFileSync(file, 'utf8').split('\n').filter(Boolean)) {
  const { t, way, line: raw } = JSON.parse(line);
  if (way === 'exit') processes.push([]);
  else processes.at(-1).push({ t, way, m: JSON.parse(raw.replaceAll('{cwd}', process.cwd())) });
}
const all = processes[Number(opt('--process', '0'))];
const left = new Set(all.filter(({ way, m }) => way === 'in' && m.method && (isProbe(m) || skip.has(String(m.id)) || (skip.has('cancel') && m.method === 'session/cancel'))));
const ids = new Set([...left].map(({ m }) => m.id).filter((id) => id != null));
const entries = all.filter((e) => !left.has(e) && !(e.way === 'out' && !e.m.method && ids.has(e.m.id)));

const log = (m) => process.env.REPLAY_LOG && appendFileSync(process.env.REPLAY_LOG, JSON.stringify(m) + '\n');
const write = (m) => process.stdout.write(JSON.stringify(m) + '\n');
log({ env: Object.fromEntries(Object.entries(process.env).filter(([k]) => /^(OPENCODE|XDG)_/.test(k))) });

// A turn's own output, by which a recording shows that one runs.
const TURN = ['agent_message_chunk', 'agent_thought_chunk', 'tool_call', 'tool_call_update'];
let at = 0;
const running = () => {
  for (const { way, m } of entries.slice(at)) {
    if (way === 'in') return false;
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
  } else {
    await sleep(Math.min(gap, (t - before) * 1000));
    if (m.method === 'session/update' && TURN.includes(m.params.update.sessionUpdate)) speaking = true;
    if (m.result?.stopReason) speaking = false;
    write(m.method ? m : { ...m, id: mapped.get(m.id) });
  }
  before = t;
}
