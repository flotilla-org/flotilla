// OpenCode's conversation log: `conversations/THREAD.jsonl` in its home, which this feeder alone
// writes. OpenCode keeps its sessions in a database, so what flotilla ships, reads back and
// restores from is this file. A line is one of
//
//   {"session": INFO}                    a session's own record, the last of each in force
//   {"of": ID, "message": MESSAGE}       a finished message, once
//   {"of": ID, "missing": WHY}           something that could not be kept
//
// INFO and MESSAGE are as OpenCode's import takes them. A subagent's are among its parent's, and
// name it as `parent`. `turn` marks a message that opens a turn and `cutOff` one that was never
// finished; one found late names the message it came `after`, null for none.
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const PLUGIN = fileURLToPath(new URL('opencode-plugin', import.meta.url));
// fearnought kills a feeder a second after it asks it to end.
const LAST_WORDS = 800;
// What OpenCode may write between turns without opening one.
const BETWEEN_TURNS = ['agent-switched', 'model-switched', 'location-switched', 'system'];
const CUT_OFF = 'OpenCode ended before this was finished. What it was still writing may be missing.';

export async function open({ home, env, command, cwd, thread, secret, say }) {
  const log = new Log(home, secret, say);
  const catchUp = () => recover(log, { env, command, cwd, thread: log.thread });
  if (thread) {
    log.follow(thread);
    await catchUp();
    log.messages = null;
    log.turning.clear();
  }
  const following = new Following(log, env, catchUp);
  await following.listening;
  return following;
}

class Log {
  constructor(home, secret, say) {
    Object.assign(this, { directory: join(home, 'conversations'), secret: secret && JSON.stringify(secret).slice(1, -1), say });
    this.sessions = new Map();
    // Each session's message ids, in the conversation's order.
    this.ids = new Map();
    this.written = new Set();
    // The sessions with a turn open.
    this.turning = new Set();
    this.early = [];
  }

  /// Names the conversation, and takes up its file where there is one.
  follow(thread) {
    mkdirSync(this.directory, { recursive: true });
    this.thread = thread;
    this.file = join(this.directory, `${thread}.jsonl`);
    let text = '';
    try { text = readFileSync(this.file, 'utf8'); } catch (err) { if (err.code !== 'ENOENT') throw err; }
    // Its writer was killed in the middle of a line, which readers pass over.
    if (text && !text.endsWith('\n')) appendFileSync(this.file, '\n');
    this.messages = new Map();
    for (const raw of text.split('\n')) {
      let line;
      try { line = JSON.parse(raw); } catch { continue; }
      if (line.message) this.messages?.set(line.message.id, line.message);
      this.note(line);
    }
    for (const line of this.early.splice(0)) this.take(line);
  }

  note({ session, of, message, after }) {
    if (session) this.sessions.set(session.id, session);
    if (!message) return;
    this.written.add(message.id);
    if (message.type === 'idle') this.turning.delete(of);
    else if (!BETWEEN_TURNS.includes(message.type)) this.turning.add(of);
    const ids = this.ids.get(of) ?? [];
    this.ids.set(of, ids);
    ids.splice(after === undefined ? ids.length : ids.indexOf(after) + 1, 0, message.id);
  }

  /// Writes a line, unless it is another conversation's or has been written.
  take(line) {
    if (!this.thread) return void this.early.push(line);
    const { session, of, message } = line;
    if (session ? session.id !== this.thread && !this.sessions.has(session.parentID) : !this.sessions.has(of)) return;
    if (message && this.written.has(message.id)) return;
    if (session && JSON.stringify(session) === JSON.stringify(this.sessions.get(session.id))) return;
    const parent = of && this.sessions.get(of).parentID;
    const opens = message && line.after === undefined && !this.turning.has(of) && ![...BETWEEN_TURNS, 'idle'].includes(message.type);
    let text = JSON.stringify({ ...(of ? { of } : {}), ...(parent ? { parent } : {}), ...(opens ? { turn: true } : {}), ...line });
    if (this.secret) text = text.replaceAll(this.secret, '[key]');
    try {
      appendFileSync(this.file, text + '\n');
    } catch (err) { return this.say(`[conversation log] ${err.message}\n`); }
    this.note(line);
  }
}

// ---- on a resume: what the file lacks of the saved sessions, or the sessions from the file where
// the home has none. Read once, from a server of OpenCode's own that ends with the reading.
async function recover(log, { env, command, cwd, thread }) {
  const password = randomBytes(24).toString('hex');
  const server = spawn(command[0], command.slice(1), { cwd, env: { ...env, OPENCODE_PASSWORD: password }, stdio: ['pipe', 'pipe', 'inherit'] });
  const ended = new Promise((resolve) => { server.once('close', resolve); server.once('error', resolve); });
  const end = () => server.kill();
  process.on('exit', end);
  server.stdin.on('error', () => {});
  try {
    const url = await Promise.race([
      new Promise((resolve, reject) => createInterface({ input: server.stdout }).once('line', (line) => { try { resolve(JSON.parse(line).url); } catch (err) { reject(err); } })),
      ended.then(() => { throw new Error('OpenCode did not start'); })]);
    const headers = { authorization: `Basic ${Buffer.from(`opencode:${password}`).toString('base64')}`, 'content-type': 'application/json' };
    const ask = async (path, body) => {
      const reply = await fetch(url + path, { headers, ...(body ? { method: 'POST', body: JSON.stringify(body) } : {}) });
      if (reply.status === 404) return null;
      if (!reply.ok) throw new Error(`${path.split('?')[0]}: ${reply.status} ${await reply.text()}`);
      return reply.json();
    };
    const saved = (await ask(`/api/session/${thread}`))?.data;
    if (saved) await append(log, ask, saved);
    else if (log.sessions.has(thread)) await restore(log, ask, cwd).catch((err) => log.say(`[conversation log] OpenCode would not take the session back from ${log.file}: ${err.message}\n`));
  } catch (err) {
    log.say(`[conversation log] the saved session could not be read: ${err.message}\n`);
    if (log.sessions.has(thread)) log.take({ of: thread, missing: 'OpenCode was started again, and what it had saved could not be read. Messages from before this may be missing.' });
  } finally {
    server.stdin.end();
    await ended;
    process.off('exit', end);
  }
}

async function pages(ask, path) {
  const all = [];
  for (let cursor; ;) {
    const page = await ask(`${path}limit=200&${cursor ? `cursor=${encodeURIComponent(cursor)}` : 'order=asc'}`);
    all.push(...page.data);
    cursor = page.cursor.next;
    if (!cursor || !page.data.length) return all;
  }
}

async function append(log, ask, session) {
  log.take({ session });
  const messages = await pages(ask, `/api/session/${session.id}/message?`);
  const known = log.ids.get(session.id) ?? [];
  const last = messages.findLastIndex((m) => known.includes(m.id));
  messages.forEach((message, i) => {
    const late = i < last ? { after: messages[i - 1]?.id ?? null } : {};
    const whole = settled(message);
    log.take({ of: session.id, ...late, ...(whole === message ? {} : { cutOff: true }), message: whole });
  });
  for (const child of await pages(ask, `/api/session?parentID=${session.id}&`)) await append(log, ask, child);
}

async function restore(log, ask, cwd) {
  // A parent's line comes before its subagents'.
  for (const info of log.sessions.values()) {
    const messages = (log.ids.get(info.id) ?? []).map((id) => log.messages.get(id));
    await ask('/api/experimental/session/import', { info, messages, location: { directory: cwd } });
  }
}

// A message OpenCode ended in the middle of, closed as it closes one itself once it goes on.
function settled(message) {
  const error = { type: 'aborted', message: CUT_OFF };
  if (message.type === 'compaction' && message.status === 'running') {
    const { summary, ...rest } = message;
    return { ...rest, status: 'failed', error };
  }
  if (message.type === 'shell' && message.status === 'running') return { ...message, status: 'killed', time: { ...message.time, completed: message.time.created } };
  if (message.type !== 'assistant' || message.time.completed !== undefined) return message;
  const { retry, ...rest } = message;
  const content = message.content.map((part) => {
    if (part.type !== 'tool' || !['streaming', 'running'].includes(part.state.status)) return part;
    const { input, metadata } = part.state;
    return { ...part, time: { ...part.time, completed: part.time.ran ?? part.time.created }, state: { status: 'error', input: typeof input === 'string' ? {} : input, error: { type: 'aborted', message: 'Tool execution interrupted' }, ...(metadata ? { metadata } : {}) } };
  });
  const { created, firstToken, streamed } = message.time;
  return { ...rest, content, time: { ...message.time, completed: streamed ?? firstToken ?? created }, finish: message.finish ?? 'error', error: message.error ?? error };
}

// ---- while OpenCode runs: what its plugin tells.
class Following {
  constructor(log, env, catchUp) {
    this.log = log;
    this.catchUp = catchUp;
    this.plugins = new Set();
    // A socket's path has room for some hundred bytes.
    const base = tmpdir().length < 60 ? tmpdir() : '/tmp';
    this.directory = process.platform === 'win32' ? null : mkdtempSync(join(base, 'acp-log-'));
    this.path = this.directory ? join(this.directory, 's') : `\\\\.\\pipe\\acp-log-${randomBytes(16).toString('hex')}`;
    if (this.directory) process.on('exit', () => rmSync(this.directory, { recursive: true, force: true }));
    this.server = createServer((socket) => this.hear(socket));
    this.listening = new Promise((resolve, reject) => { this.server.once('error', reject).listen(this.path, resolve); });
    const config = JSON.parse(env.OPENCODE_CONFIG_CONTENT || '{}');
    config.plugins = [...(config.plugins ?? []), { package: PLUGIN, options: { socket: this.path } }];
    this.env = { ...env, OPENCODE_CONFIG_CONTENT: JSON.stringify(config) };
  }

  hear(socket) {
    const plugin = { socket };
    const lines = createInterface({ input: socket });
    plugin.closed = new Promise((resolve) => { lines.once('close', resolve); });
    plugin.done = new Promise((resolve) => {
      lines.on('line', (raw) => {
        const line = JSON.parse(raw);
        if (line.done) resolve();
        else if (line.problem) this.log.say(`[conversation log] ${line.problem}\n`);
        else this.log.take(line);
      });
      lines.once('close', resolve);
    });
    socket.on('error', () => {});
    socket.write(JSON.stringify({ written: [...this.log.written] }) + '\n');
    this.plugins.add(plugin);
  }

  follow(thread) { if (!this.log.thread) this.log.follow(thread); }

  /// Ends the turns under way and has the last of every session in the file, as far as it can be
  /// had before this feeder is killed.
  async finish() {
    const told = Promise.all([...this.plugins].map((plugin) => {
      plugin.socket.write('{"finish":true}\n');
      return plugin.done;
    }));
    await Promise.race([told, new Promise((resolve) => { setTimeout(resolve, LAST_WORDS).unref(); })]);
  }

  /// Once OpenCode has ended: all it told is in the file, and of one that `died` all it saved.
  async ended(died) {
    await Promise.all([...this.plugins].map((plugin) => plugin.closed));
    this.server.close();
    if (died && this.log.thread) await this.catchUp();
  }
}
