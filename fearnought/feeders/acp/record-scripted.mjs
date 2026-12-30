#!/usr/bin/env node
// Records what a paid model can't be made to do on cue: real OpenCode, over `opencode acp`, on a
// scripted model on loopback. No key, and nothing leaves the machine but OpenCode's own model list.
//
//   node record-scripted.mjs --opencode PATH --out recordings/opencode-VERSION-scripted
//
// The recordings are as record.py's.
import { spawn } from 'node:child_process';
import { createWriteStream, mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';

const opt = (name) => process.argv[process.argv.indexOf(name) + 1];
const [opencode, out] = [opt('--opencode'), opt('--out')];
const MODEL = 'scripted/m';

// What the model says to a request, by its last message: text, waits in milliseconds, tool calls.
function script(role, text) {
  if (role === 'tool') return [{ text: text.includes('background') ? 'Started.' : `It said: ${text}` }];
  if (text.includes('<background-result')) return [{ text: 'The subagent' }, { wait: 3000 }, { text: ' is done.' }];
  if (text.includes('WORK')) return [{ text: 'Working.' }, { wait: text.includes('LONG') ? 30_000 : 800 }, { text: ' Done.' }];
  if (text.startsWith('delegate')) return [{ tool: 'subagent', args: { agent: 'general', description: 'child job', prompt: text.includes('long') ? 'LONG WORK' : 'WORK' } }];
  if (text.startsWith('ask')) return [{ tool: 'question', args: { questions: [{ question: 'Which one?', header: 'Pick', options: [{ label: 'A', description: 'first' }, { label: 'B', description: 'second' }] }] } }];
  return [{ text: `echo: ${text}` }];
}
const model = createServer(async (req, res) => {
  let body = '';
  for await (const part of req) body += part;
  const last = JSON.parse(body).messages.at(-1);
  const text = typeof last.content === 'string' ? last.content : (last.content ?? []).map((c) => c.text ?? '').join('');
  res.writeHead(200, { 'content-type': 'text/event-stream' });
  const say = (fields) => res.write(`data: ${JSON.stringify({ id: 'x', object: 'chat.completion.chunk', created: 1, model: 'm', ...fields })}\n\n`);
  const delta = (d, finish_reason = null) => say({ choices: [{ index: 0, delta: d, finish_reason }] });
  const parts = script(last.role, text);
  for (const part of parts) {
    if (part.wait) await sleep(part.wait);
    else if (part.text) delta({ role: 'assistant', content: part.text });
    else delta({ role: 'assistant', tool_calls: [{ index: 0, id: `call_${Date.now()}`, type: 'function', function: { name: part.tool, arguments: JSON.stringify(part.args) } }] });
  }
  delta({}, parts.some((p) => p.tool) ? 'tool_calls' : 'stop');
  say({ choices: [], usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } });
  res.end('data: [DONE]\n\n');
});

class Session {
  constructor(name) {
    this.root = realpathSync(mkdtempSync(join(tmpdir(), `acp-${name}-`)));
    this.cwd = join(this.root, 'work');
    this.home = join(this.root, 'home');
    mkdirSync(this.cwd); mkdirSync(this.home);
    this.log = createWriteStream(join(out, `${name}.jsonl`));
    this.t0 = Date.now();
    this.n = 0;
    this.pending = new Map();
    this.told = [];
    const provider = { scripted: { npm: '@ai-sdk/openai-compatible', name: 'Scripted', models: { m: { name: 'M', limit: { context: 100000, output: 4000 } } },
      options: { baseURL: `http://127.0.0.1:${model.address().port}/v1`, apiKey: 'none' } } };
    this.p = spawn(opencode, ['acp'], { cwd: this.cwd, stdio: ['pipe', 'pipe', 'ignore'],
      env: { PATH: process.env.PATH, HOME: this.home, TERM: 'dumb', OPENCODE_CONFIG_CONTENT: JSON.stringify({ provider }) } });
    createInterface({ input: this.p.stdout }).on('line', (line) => {
      this.record('out', line);
      const m = JSON.parse(line);
      if (!m.method) return this.pending.get(m.id)?.(m);
      this.told.push(m);
      if (m.method === 'elicitation/create') this.write({ id: m.id, result: { action: 'accept', content: { q0: 'B' } } });
    });
  }
  record(way, line) {
    const masked = line.replaceAll(this.cwd, '{cwd}').replaceAll(this.home, '{home}');
    this.log.write(JSON.stringify({ t: (Date.now() - this.t0) / 1000, way, line: masked }) + '\n');
  }
  write(message) {
    const line = JSON.stringify({ jsonrpc: '2.0', ...message });
    this.record('in', line);
    this.p.stdin.write(line + '\n');
  }
  call(method, params) {
    const id = ++this.n;
    this.write({ id, method, params });
    return new Promise((resolve) => this.pending.set(id, resolve));
  }
  async open() {
    await this.call('initialize', { protocolVersion: 1, clientInfo: { name: 'fearnought', version: '0' }, clientCapabilities: { fs: { readTextFile: false, writeTextFile: false },
      terminal: false, elicitation: { form: {} }, session: { compaction: {} }, _meta: { 'opencode/child-session-updates': true } } });
    this.id = (await this.call('session/new', { cwd: this.cwd, mcpServers: [] })).result.sessionId;
    await this.call('session/set_config_option', { sessionId: this.id, configId: 'model', value: MODEL });
  }
  prompt(text) { return this.call('session/prompt', { sessionId: this.id, prompt: [{ type: 'text', text }] }); }
  // A steer with content OpenCode can't take: refused while a turn runs, `promptRequired` while none does.
  probe() { return this.call('_session/steering', { sessionId: this.id, prompt: [{ type: 'image', mimeType: 'image/png', data: '' }] }); }
  async until(text, n = 1) {
    while (this.told.filter((m) => m.method === 'session/update' && m.params.update.content?.text === text).length < n) await sleep(20);
  }
  async reopen() {
    await this.call('session/close', { sessionId: this.id });
    await this.call('session/resume', { sessionId: this.id, cwd: this.cwd, mcpServers: [] });
  }
  async end() {
    const exited = new Promise((resolve) => this.p.once('exit', (code, signal) => resolve(code ?? signal)));
    this.p.stdin.end();
    setTimeout(() => this.p.kill('SIGKILL'), 5000).unref();
    this.record('exit', String(await exited));
    this.log.end();
    rmSync(this.root, { recursive: true, force: true });
  }
}

const SCENARIOS = {
  // The parent's reply to a background subagent: what the probe answers before, during and after it.
  async unprompted(s) {
    await s.prompt('delegate');
    await s.probe();
    await s.until('The subagent');
    await s.probe();
    await s.until(' is done.');
    await sleep(500);
    await s.probe();
  },
  // The same reply stopped: a cancel changes nothing, and closing the session ends it.
  async 'unprompted-stop'(s) {
    await s.prompt('delegate');
    await s.until('The subagent');
    s.write({ method: 'session/cancel', params: { sessionId: s.id } });
    await sleep(500);
    await s.probe();
    await s.reopen();
    await s.probe();
    await s.prompt('after');
    await sleep(3500);
  },
  // A subagent still running, stopped by closing its session, and its parent's session with it.
  async 'subagent-stop'(s) {
    await s.prompt('delegate a long job');
    await sleep(500);
    await s.call('session/close', { sessionId: s.told.findLast((m) => m.params.childSessionId).params.childSessionId });
    await s.reopen();
    await sleep(1500);
    await s.probe();
  },
  async question(s) { await s.prompt('ask'); },
};

mkdirSync(out, { recursive: true });
await new Promise((resolve) => model.listen(0, '127.0.0.1', resolve));
await Promise.all(Object.entries(SCENARIOS).map(async ([name, scenario]) => {
  const s = new Session(name);
  await s.open();
  await scenario(s);
  await s.end();
}));
process.exit(0);
