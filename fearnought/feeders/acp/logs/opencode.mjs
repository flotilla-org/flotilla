// OpenCode's conversation log: `conversations/THREAD.jsonl` in its home, which this feeder alone
// writes. OpenCode keeps its sessions in a database, so what flotilla ships, reads back and
// restores from is this file. A line is one of
//
//   {"session": INFO}                    a session's own record, the last of each in force
//   {"of": ID, "message": MESSAGE}       a finished message, once
//   {"of": ID, "missing": WHY}           something that could not be kept
//
// INFO and MESSAGE are as OpenCode's import takes them. A subagent's are among its parent's, and
// name it as `parent`. `turn` marks a message that opens a turn, and `cutOff` says why one was never
// finished; one found late names the message it came `after`, null for none.
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { request } from 'node:http';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const PLUGIN = fileURLToPath(new URL('opencode-plugin', import.meta.url));
// fearnought kills a feeder two seconds after it asks it to end, and one not told all reads it after this.
const LAST_WORDS = 800;
// What OpenCode may write between turns without opening one.
const BETWEEN_TURNS = ['agent-switched', 'model-switched', 'location-switched', 'system'];
const CUT_OFF = 'OpenCode ended before this was finished. What it was still writing may be missing.';
const NO_END = 'OpenCode ended before this turn was finished.';
// How long OpenCode may answer nothing and do nothing while its sessions are read and loaded.
const QUIET = 20_000;
// The part of a core that one at work uses at least: 2.7.0 uses a thirtieth of one idle, and a tenth
// where a large load waits for the disk.
const AT_WORK = 1 / 20;

export async function open({ home, env, command, cwd, thread, secret, say, quiet = QUIET }) {
  const log = new Log(home, secret, say);
  const catchUp = () => recover(log, { env, command, cwd, thread: log.thread, quiet });
  if (thread) {
    log.follow(thread);
    await catchUp();
    log.messages = null;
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
      this.note(line);
    }
    for (const line of this.early.splice(0)) this.take(line);
  }

  note({ session, of, message, missing, cutOff, after }) {
    if (session) this.sessions.set(session.id, session);
    this.lacking = missing && { of, missing };
    if (missing) this.turning.delete(of);
    if (!message) return;
    this.written.add(message.id);
    this.messages?.set(message.id, message);
    if (after !== undefined) { /* Of a turn long over. */ }
    else if (cutOff || message.type === 'idle') this.turning.delete(of);
    else if (!BETWEEN_TURNS.includes(message.type)) this.turning.add(of);
    const ids = this.ids.get(of) ?? [];
    this.ids.set(of, ids);
    ids.splice(after === undefined ? ids.length : ids.indexOf(after) + 1, 0, message.id);
  }

  /// Writes a line, unless it is another conversation's or has been written.
  take(line) {
    if (!this.thread) return void this.early.push(line);
    const { session, of, message, missing } = line;
    // Said already, by a start that got no further.
    if (missing && this.lacking?.of === of && this.lacking.missing === missing) return;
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
// the home has none, or lacks some of them, as where the crew has run elsewhere since or an earlier
// load was cut off. Read once, from a server of OpenCode's own that ends with the reading. Throws
// where the sessions are to come from the file and do not: the next start loads them again.
async function recover(log, { env, command, cwd, thread, quiet }) {
  const password = randomBytes(24).toString('hex');
  const server = spawn(command[0], command.slice(1), { cwd, env: { ...env, OPENCODE_PASSWORD: password }, stdio: ['pipe', 'pipe', 'inherit'] });
  const ended = new Promise((resolve) => { server.once('close', resolve); server.once('error', resolve); });
  const end = () => server.kill();
  process.on('exit', end);
  // However long a large conversation takes, it is waited for while OpenCode answers or works.
  let [lively, used, stuck] = [Date.now(), 0, false];
  const watch = setInterval(() => {
    const now = processorTime(server.pid);
    if (now - used >= quiet * AT_WORK) [lively, used] = [Date.now(), now];
    if (Date.now() - lively < quiet) return;
    stuck = true;
    for (const pid of processes(server.pid).keys()) { try { process.kill(pid, 'SIGKILL'); } catch { /* Ended. */ } }
  }, quiet / 20);
  const why = (err) => (stuck ? `it did nothing for ${quiet / 1000} s` : err.message);
  server.stdin.on('error', () => {});
  let loading = false;
  try {
    const url = await Promise.race([
      new Promise((resolve, reject) => createInterface({ input: server.stdout }).once('line', (line) => { try { resolve(JSON.parse(line).url); } catch (err) { reject(err); } })),
      ended.then(() => { throw new Error('OpenCode did not start'); })]);
    const headers = { authorization: `Basic ${Buffer.from(`opencode:${password}`).toString('base64')}`, 'content-type': 'application/json' };
    const ask = async (path, body, method = body ? 'POST' : 'GET') => {
      const { status, text } = await answer(url + path, { headers, method }, body && JSON.stringify(body));
      [lively, used] = [Date.now(), processorTime(server.pid)];
      if (status === 404 || status === 204) return null;
      if (status >= 300) throw new Error(`${path.split('?')[0]}: ${status} ${text}`);
      return JSON.parse(text);
    };
    const saved = (await ask(`/api/session/${thread}`))?.data;
    const found = new Set();
    if (saved) await append(log, ask, saved, found);
    const lacks = log.messages && [...log.sessions.keys(), ...[...log.ids.values()].flat()].some((id) => !found.has(id));
    if (lacks && log.sessions.has(thread)) {
      loading = true;
      await load(log, ask, cwd);
    }
  } catch (err) {
    if (loading) throw new Error(`OpenCode did not take the session back from ${log.file}: ${why(err)}`);
    log.say(`[conversation log] the saved session could not be read: ${why(err)}\n`);
    if (log.sessions.has(thread)) log.take({ of: thread, missing: 'OpenCode was started again, and what it had saved could not be read. Messages from before this may be missing.' });
  } finally {
    server.stdin.end();
    await ended;
    clearInterval(watch);
    process.off('exit', end);
  }
}

// An answer, however long it takes: fetch gives up on one after five minutes.
function answer(url, options, body) {
  return new Promise((resolve, reject) => {
    request(url, options, (reply) => {
      let text = '';
      reply.setEncoding('utf8').on('data', (chunk) => { text += chunk; }).on('error', reject).on('end', () => resolve({ status: reply.statusCode, text }));
    }).on('error', reject).end(body);
  });
}

// Process `pid` and those it started, as `opencode` may be a script that starts it: the processor time
// each has used, in ms. 0 where that can't be told, as on Windows, where only an answer shows it at work.
function processes(pid, found = new Map([[pid, 0]])) {
  try {
    if (process.platform === 'linux') {
      const [user, system] = readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ').at(-1).split(' ').slice(11, 13);
      // In hundredths of a second, on every Linux. Not every kernel lists the children.
      found.set(pid, (Number(user) + Number(system)) * 10);
      for (const child of readFileSync(`/proc/${pid}/task/${pid}/children`, 'utf8').split(' ').filter(Boolean)) processes(Number(child), found);
    } else if (process.platform !== 'win32') {
      const all = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,time='], { encoding: 'utf8' }).trim().split('\n').map((line) => line.trim().split(/\s+/));
      const ms = (time) => time.split(/[-:]/).reduce((sum, part) => sum * 60 + Number(part), 0) * 1000;
      // Each once those before it are known: a child may be listed before its parent.
      for (let known = 0; known !== found.size;) {
        known = found.size;
        for (const [child, parent, time] of all) if (found.has(Number(child)) || found.has(Number(parent))) found.set(Number(child), ms(time));
      }
    }
  } catch { /* Ended, or not to be told. */ }
  return found;
}

const processorTime = (pid) => [...processes(pid).values()].reduce((sum, time) => sum + time, 0);

async function pages(ask, path) {
  const all = [];
  for (let cursor; ;) {
    const page = await ask(`${path}limit=200&${cursor ? `cursor=${encodeURIComponent(cursor)}` : 'order=asc'}`);
    all.push(...page.data);
    cursor = page.cursor.next;
    if (!cursor || !page.data.length) return all;
  }
}

async function append(log, ask, session, found) {
  log.take({ session });
  found.add(session.id);
  const messages = await pages(ask, `/api/session/${session.id}/message?`);
  messages.forEach((message, i) => {
    found.add(message.id);
    const before = messages[i - 1]?.id ?? null;
    const late = (log.ids.get(session.id)?.at(-1) ?? null) === before ? {} : { after: before };
    const whole = settled(message);
    log.take({ of: session.id, ...late, ...(whole === message ? {} : { cutOff: CUT_OFF }), message: whole });
  });
  // Nothing runs: a turn still open was ended where OpenCode had begun no message to cut off.
  if (log.turning.has(session.id)) log.take({ of: session.id, missing: NO_END });
  for (const child of await pages(ask, `/api/session?parentID=${session.id}&`)) await append(log, ask, child, found);
}

async function load(log, ask, cwd) {
  const sessions = [...log.sessions.values()];
  // OpenCode takes no session it has. It deletes a session before its subagents', so a delete cut off
  // leaves those without it: each is asked for by its own id.
  for (const { id } of sessions) await ask(`/api/session/${id}`, undefined, 'DELETE');
  // A parent's line comes before its subagents'.
  for (const info of sessions) {
    const messages = (log.ids.get(info.id) ?? []).map((id) => log.messages.get(id));
    const taken = await ask('/api/experimental/session/import', { info, messages, location: { directory: cwd } });
    if (!taken) throw new Error(`it found nothing to import ${info.id} with, or under`);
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

// Each whole line that comes. One cut short was being written as its writer ended.
function onLines(socket, hear) {
  let rest = '';
  socket.setEncoding('utf8').on('data', (chunk) => {
    const lines = (rest + chunk).split('\n');
    rest = lines.pop();
    for (const line of lines) hear(JSON.parse(line));
  });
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
    plugin.closed = new Promise((resolve) => { socket.once('close', resolve); });
    plugin.done = new Promise((resolve) => {
      onLines(socket, (line) => {
        if (line.pid) return this.greet(plugin, line.pid);
        if (line.done) resolve(true);
        else if (line.problem) this.log.say(`[conversation log] ${line.problem}\n`);
        else this.log.take(line);
      });
      socket.once('close', () => resolve(false));
    });
    socket.on('error', () => {});
  }

  // An `opencode` the crew runs in its shell has this configuration too. The harness starts first.
  greet(plugin, pid) {
    this.pid ??= pid;
    if (pid !== this.pid) return plugin.socket.destroy();
    this.plugins.add(plugin);
    plugin.socket.write(JSON.stringify({ written: [...this.log.written] }) + '\n');
  }

  follow(thread) {
    this.log.follow(thread);
    this.log.messages = null;
  }

  /// Ends the turns under way and has the last of every session in the file, as far as it can be
  /// had before this feeder is killed. Returns whether all of it was told.
  async finish() {
    const told = Promise.all([...this.plugins].map((plugin) => {
      plugin.socket.write('{"finish":true}\n');
      return plugin.done;
    }));
    const all = await Promise.race([told, new Promise((resolve) => { setTimeout(resolve, LAST_WORDS, []).unref(); })]);
    return all.length > 0 && all.every(Boolean);
  }

  /// Once OpenCode has ended: all it told is in the file, and all it saved where it did not tell the
  /// `whole` of it.
  async ended(whole) {
    await Promise.all([...this.plugins].map((plugin) => plugin.closed));
    this.server.close();
    if (!whole && this.log.thread) await this.catchUp();
  }
}
