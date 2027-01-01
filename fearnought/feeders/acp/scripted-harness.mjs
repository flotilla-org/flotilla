#!/usr/bin/env node
// A small ACP harness for the feeder's tests, with nothing of its own beyond the protocol.
//   scripted-harness.mjs [--steer] [--load STATE] [--late]
// Every prompt is echoed: `echo: TEXT`. `held TEXT` ends once the test makes the file $REPLAY_LOG.go,
// `hang` runs until it is cancelled, `ask` asks a permission, `later` starts a turn of the harness's
// own once that file is there, and `limit` ends at the usage limit. --steer has the steering
// extension; with --late a steer finds its turn over. --load keeps the session's prompts in the file
// STATE and tells them again on a load.
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const args = process.argv.slice(2);
const has = (flag) => args.includes(flag);
const state = has('--load') ? args[args.indexOf('--load') + 1] : null;
const SID = 'ses_plain';
const write = (m) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
const update = (u) => write({ method: 'session/update', params: { sessionId: SID, update: u } });
const say = (text, more) => update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text }, ...more });
let turn = null;
let asked = null;
let n = 0;

// Until the test says so, by making this file.
const go = async () => { while (!existsSync(`${process.env.REPLAY_LOG}.go`)) await sleep(10); };

async function prompt(id, text) {
  const mine = turn = { cancelled: false };
  if (state) appendFileSync(state, JSON.stringify(text) + '\n');
  if (text === 'limit') { turn = null; return write({ id, error: { code: -32003, message: 'Usage limit reached', data: { errorName: 'provider.quota', retryAfterMs: 60000 } } }); }
  if (text === 'ask') {
    update({ sessionUpdate: 'tool_call', toolCallId: 'c1', title: 'make', kind: 'execute', status: 'pending', rawInput: { command: 'make' } });
    const outcome = await new Promise((resolve) => {
      asked = resolve;
      write({ id: `ask-${++n}`, method: 'session/request_permission', params: { sessionId: SID, toolCall: { toolCallId: 'c1', title: 'make' },
        options: [{ optionId: 'yes', kind: 'allow_once', name: 'Yes' }, { optionId: 'no', kind: 'reject_once', name: 'No' }] } });
    });
    update({ sessionUpdate: 'tool_call_update', toolCallId: 'c1', status: 'completed', content: [{ type: 'content', content: { type: 'text', text: 'made' } }] });
    say(`answered: ${outcome.optionId ?? outcome.outcome}`);
  }
  if (text === 'hang') { say('hanging'); while (!mine.cancelled) await sleep(10); }
  if (text.startsWith('held')) await go();
  if (!mine.cancelled) say(`echo: ${text}`);
  turn = null;
  write({ id, result: { stopReason: mine.cancelled ? 'cancelled' : 'end_turn' } });
  if (text === 'later') { await go(); say('by myself'); }
}

createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line);
  const reply = (result) => write({ id: m.id, result });
  switch (m.method) {
    case 'initialize': return reply({ protocolVersion: 1, agentCapabilities: { loadSession: !!state }, ...(has('--steer') ? { _meta: { steering: { supported: true } } } : {}) });
    case 'session/new': return reply({ sessionId: SID });
    case 'session/load': {
      const prompts = existsSync(state) ? readFileSync(state, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)) : [];
      prompts.forEach((text, i) => {
        update({ sessionUpdate: 'user_message_chunk', messageId: `msg_${i}`, content: { type: 'text', text } });
        say(`echo: ${text}`, { messageId: `msg_a${i}` });
      });
      return reply({});
    }
    case 'session/prompt':
      if (turn) return write({ id: m.id, error: { code: -32603, message: 'a turn is running' } });
      return void prompt(m.id, m.params.prompt[0].text);
    case '_session/steering':
      if (!turn || has('--late')) return reply({ outcome: 'promptRequired' });
      reply({ outcome: 'injected' });
      return say(`steered: ${m.params.prompt[0].text}`);
    case 'session/cancel': if (turn) turn.cancelled = true; return;
    case undefined: return asked?.(m.result.outcome);
    default: if (m.id != null) write({ id: m.id, error: { code: -32601, message: 'no such method' } });
  }
}).on('close', () => process.exit(0));
