#!/usr/bin/env node
// The ACP feeder: with OpenCode's entry against its recordings, and with an entry that names a
// command and nothing else against a small harness of the tests' own.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { after, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const path = (name) => fileURLToPath(new URL(name, import.meta.url));
const [FEEDER, REPLAY, SCRIPTED, KEPT] = ['./acp-feeder.mjs', './replay.mjs', './scripted-harness.mjs', './kept-sessions.mjs'].map(path);
const OPENCODE = JSON.parse(readFileSync(path('./harnesses/opencode.json'), 'utf8'));
const GO = 'opencode-go/deepseek-v4.1-flash';
const root = realpathSync(mkdtempSync(join(tmpdir(), 'acp-feeder-')));
const started = [];
after(() => { for (const f of started) f.child.kill('SIGKILL'); rmSync(root, { recursive: true, force: true }); });

const until = async (predicate, what, within = 15_000) => {
  const deadline = Date.now() + within;
  for (;;) {
    const found = predicate();
    if (found) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${typeof what === 'function' ? what() : what}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
};

let count = 0;
// The feeder as the server runs it: lines out, of events and replies; controls in.
function start(entry, args, env = {}) {
  const dir = join(root, String(count++));
  writeFileSync(`${dir}.json`, JSON.stringify(entry));
  const { OPENCODE_API_KEY: _, ...own } = process.env;
  const child = spawn(process.execPath, [FEEDER, '--harness', `${dir}.json`, '--cwd', root, ...args], { env: { ...own, REPLAY_LOG: `${dir}.log`, ...env } });
  const f = { child, lines: [], replies: new Map(), stderr: '', next: 1, code: null };
  started.push(f);
  child.on('close', (code) => { f.code = code; });
  createInterface({ input: child.stdout }).on('line', (line) => {
    const parsed = JSON.parse(line);
    if (parsed.type) f.lines.push(parsed); else f.replies.get(parsed.id)?.(parsed);
  });
  child.stderr.on('data', (chunk) => { f.stderr += chunk; });
  f.ask = (control) => new Promise((resolve) => {
    const id = String(f.next++);
    f.replies.set(id, resolve);
    child.stdin.write(JSON.stringify({ id, threadId: f.main, ...control }) + '\n');
  });
  f.prompt = (text, more = {}) => f.ask({ control: 'run', input: { messages: [{ id: `m-${text}`, role: 'user', content: text }], ...more } });
  f.answer = (interrupt, payload, status = 'resolved') => f.ask({ control: 'run', input: { resume: [{ interruptId: interrupt.id, status, payload }] } });
  f.thread = (id = f.main) => f.lines.filter((e) => e.threadId === id);
  f.documents = (key, id) => f.thread(id).filter((e) => e.type === 'StateSnapshot' && e.key === key).map((e) => e.snapshot);
  f.status = () => f.documents('status').at(-1);
  f.texts = (id) => messages(f.thread(id));
  f.said = (text) => until(() => f.texts().find((m) => m.text.includes(text)), () => `"${text}" in ${JSON.stringify(f.texts())}\n${f.stderr}`);
  f.idle = () => until(() => f.status() === 'idle', 'idle');
  // Whole lines only: the last may be half written.
  f.sent = () => (existsSync(`${dir}.log`) ? readFileSync(`${dir}.log`, 'utf8').split('\n').slice(0, -1).map((l) => JSON.parse(l)) : []);
  f.asked = (method) => f.sent().filter((m) => m.method === method);
  // Lets the small harness go on, where a prompt has it wait.
  f.go = () => writeFileSync(`${dir}.log.go`, '');
  f.interrupt = async () => (await until(() => { const e = f.thread().findLast((e) => e.type.startsWith('Run')); return e?.outcome?.type === 'interrupt' && e; }, 'an interrupt')).outcome.interrupts[0];
  f.exited = () => until(() => f.code !== null, 'the feeder to exit');
  f.open = async () => {
    // A thread is open once it is idle; nothing orders stderr's word of it with stdout's events.
    const idle = () => f.lines.find((e) => e.key === 'status' && e.snapshot === 'idle');
    await until(() => idle() || f.code !== null, () => `the thread\n${f.stderr}`);
    f.main = idle()?.threadId;
    return f;
  };
  return f;
}
function messages(events) {
  const found = [];
  for (const e of events) {
    if (e.type === 'TextMessageStart') found.push({ id: e.messageId, role: e.role, text: '' });
    if (e.type === 'TextMessageContent') found.findLast((m) => m.id === e.messageId).text += e.delta;
  }
  return found;
}
// Runs open and close in turn, and everything between has a run around it.
function checkRuns(events) {
  let open = null;
  for (const e of events) {
    if (e.type === 'RunStarted') { assert.equal(open, null, 'a run in a run'); open = e.runId; }
    else if (e.type === 'RunFinished' || e.type === 'RunError') { assert.ok(open, `${e.type} with no run`); open = null; }
    else if (/^(Text|Reasoning|ToolCall)/.test(e.type)) assert.ok(open, `${e.type} outside a run`);
  }
  assert.equal(open, null, 'a run left open');
}
const ends = (f, id) => f.thread(id).filter((e) => ['RunFinished', 'RunError'].includes(e.type)).map((e) => e.outcome?.type ?? (e.type === 'RunError' ? e.message : 'done'));
const results = (f, id) => f.thread(id).filter((e) => e.type === 'ToolCallResult');

const replaying = (recording, args = [], entry = {}) => ({ ...OPENCODE, command: ['node', REPLAY, path(`./recordings/${recording}.jsonl`), ...args], ...entry });
const KEY = { OPENCODE_API_KEY: 'sk-test' };
const recorded = (name, replay = [], args = ['--new', '--model', GO], env = KEY) => start(replaying(`opencode-2.7.0/${name}`, replay), args, env).open();
const scripted = (name, replay) => start(replaying(`opencode-2.7.0-scripted/${name}`, replay), ['--new', '--model', 'scripted/m'], KEY).open();

describe('the ACP feeder', { concurrency: 2 }, () => {
describe('OpenCode, from its recordings', { concurrency: 8 }, () => {
  test('a new thread is declared with what OpenCode advertises, and the model in force', async () => {
    const f = await recorded('tools-resume-load');
    assert.deepEqual(f.lines[0], { type: 'Hello', contract: 2, capabilities: { input: true } });
    const hello = f.lines[1];
    assert.match(hello.threadId, /^ses_/);
    assert.deepEqual([hello.cwd, hello.capabilities.modes, hello.capabilities.withdraw], [root, ['steer', 'queue'], true]);
    assert.deepEqual(f.documents('model'), [GO]);
    assert.equal(f.status(), 'idle');
    // The commands come first, then the declaration that there are some.
    await until(() => f.thread().findLast((e) => e.type === 'Hello').capabilities.commands, 'the commands declared');
    assert.ok(f.documents('commands').at(-1).some((c) => c.name === 'review' && c.insert === '/review '));
    assert.equal(f.asked('initialize')[0].params.clientCapabilities._meta['opencode/child-session-updates'], true);
    assert.equal(f.asked('session/set_config_option')[0].params.value, GO);
  });

  test('left without a model, the one OpenCode picks is reported', async () => {
    const f = await recorded('subagent', ['--skip', '3'], ['--new']);
    assert.equal(f.asked('session/set_config_option').length, 0);
    assert.equal(f.documents('model').length, 1);
    assert.ok(f.documents('model')[0].includes('/'));
  });

  test('a turn: its prompt, an edit as a diff, a shell command\'s output, and the answer', async () => {
    const f = await recorded('tools-resume-load');
    assert.deepEqual((await f.prompt('write it')).result, { accepted: true });
    await f.said('marmalade');
    await f.idle();
    checkRuns(f.thread());
    assert.deepEqual(f.texts()[0], { id: 'm-write it', role: 'user', text: 'write it' });
    const [edit, shell] = results(f);
    assert.deepEqual([edit.kind, edit.status, edit.mediaType], ['edit', 'ok', 'text/x-diff']);
    assert.equal(edit.content, '--- a/hello.txt\n+++ b/hello.txt\n@@ -0,0 +1,1 @@\n+marmalade');
    assert.deepEqual([shell.kind, shell.status, shell.title, shell.mediaType], ['shell', 'ok', 'cat hello.txt; echo; wc -c hello.txt', 'text/x-ansi']);
    assert.match(shell.content, /^marmalade\n/);
    const input = f.thread().filter((e) => e.type === 'ToolCallArgs').map((e) => JSON.parse(e.delta));
    assert.equal(input[1].command, 'cat hello.txt; echo; wc -c hello.txt');
    assert.deepEqual(ends(f), ['done']);
  });

  test('a loaded thread tells its history before it is declared, and takes no other model than it has', async () => {
    const sid = JSON.parse(readFileSync(path('./recordings/opencode-2.7.0/tools-resume-load.jsonl'), 'utf8').match(/ses_\w+/)[0].replace(/.*/, '"$&"'));
    const f = await recorded('tools-resume-load', ['--process', '2'], ['--thread', sid, '--model', GO]);
    const events = f.thread(sid);
    const declared = events.findIndex((e) => e.type === 'Hello');
    checkRuns(events.slice(0, declared));
    assert.equal(events.slice(declared).filter((e) => /^(Run|Text|ToolCall)/.test(e.type)).length, 0, 'told before the declaration');
    assert.deepEqual(f.texts(sid).filter((m) => m.role === 'user').length, 2);
    assert.deepEqual(results(f, sid).map((r) => r.kind), ['edit', 'shell']);
    assert.equal(f.asked('session/load').length, 1);
    assert.equal(f.asked('session/set_config_option').length, 0);
  });

  test('a permission is asked and its answer reaches OpenCode; rejected, the turn is cancelled', async () => {
    const f = await recorded('permission');
    await f.prompt('first');
    const asked = await f.interrupt();
    // The question comes first, then the state.
    await until(() => f.status() === 'requires_action', 'requires_action');
    assert.equal(asked.reason, 'approval');
    const { decision } = asked.responseSchema.properties;
    assert.deepEqual(decision.oneOf.map((o) => o.const), ['once', 'always', 'reject']);
    assert.equal((await f.answer(asked, { decision: 'nonsense' })).error.kind, 'refused');
    assert.equal((await f.answer({ id: 'other' }, { decision: 'once' })).error.kind, 'not_found');
    assert.deepEqual((await f.answer(asked, { decision: 'once' })).result, { accepted: true });
    await f.idle();
    assert.deepEqual(f.sent().findLast((m) => m.result).result, { outcome: { outcome: 'selected', optionId: 'once' } });
    assert.equal(f.thread().find((e) => e.input?.resume).input.resume[0].payload.decision, 'once');
    await f.prompt('second');
    const again = await f.interrupt();
    await f.answer(again, { decision: 'reject' });
    await f.idle();
    assert.equal(ends(f).at(-1), 'cancelled');
    checkRuns(f.thread());
  });

  test('a crew nobody watches is asked nothing: the permission is given', async () => {
    const f = await recorded('permission', [], ['--new', '--model', GO, '--approval', 'never']);
    await f.prompt('first');
    await until(() => f.thread().some((e) => e.type === 'RunFinished'), 'the end');
    assert.deepEqual(ends(f), ['done']);
    assert.deepEqual(f.sent().find((m) => m.result).result, { outcome: { outcome: 'selected', optionId: 'once' } });
    assert.equal(f.sent()[0].env.OPENCODE_CONFIG_CONTENT, undefined);
    const watched = await recorded('permission');
    assert.equal(JSON.parse(watched.sent()[0].env.OPENCODE_CONFIG_CONTENT).permission.bash, 'ask');
  });

  test('stop cancels the turn, and the next one runs', async () => {
    const f = await recorded('cancel');
    await f.prompt('sleep');
    await until(() => f.thread().some((e) => e.type === 'ToolCallEnd'), 'the command');
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: true });
    await f.idle();
    assert.deepEqual(ends(f), ['cancelled']);
    assert.equal(f.asked('session/close').length, 0);
    await f.prompt('more');
    await f.said('still here');
    await f.idle();
    checkRuns(f.thread());
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: false });
  });

  test('a prompt during a turn steers it, and one to queue waits for its end', async () => {
    const f = await recorded('steer', ['--skip', '5,7']);
    await f.prompt('sleep');
    await until(() => f.thread().some((e) => e.type === 'ToolCallEnd'), 'the command');
    // The turn goes on until it is steered, so it can't end while `later` is queued.
    await f.prompt('later', { mode: 'queue' });
    assert.deepEqual((await f.ask({ control: 'withdraw', messageId: 'm-later' })).result, { withdrawn: true });
    await f.prompt('turnip');
    await until(() => f.texts().some((m) => m.id === 'm-turnip'), 'the steer');
    assert.equal(f.asked('_session/steering')[0].params.prompt[0].text, 'turnip');
    await f.said('TURNIP');
    await f.idle();
    checkRuns(f.thread());
    assert.equal(f.asked('session/prompt').length, 1);
  });

  test('a subagent is a thread and a task, and the thread is not idle until its report is answered', async () => {
    const f = await recorded('subagent', ['--gap', '400']);
    await f.prompt('delegate');
    await until(() => ends(f).length === 2, 'the unprompted run');
    await f.idle();
    checkRuns(f.thread());
    const child = f.documents('tasks').at(-1)[0].childThreadId;
    checkRuns(f.thread(child));
    const hello = f.thread(child)[0];
    assert.deepEqual([hello.type, hello.parent.threadId, hello.capabilities.input], ['Hello', f.main, false]);
    assert.equal(hello.parent.toolCallId, results(f)[0].toolCallId);
    assert.equal(results(f)[0].kind, 'agent');
    assert.deepEqual([results(f, child)[0].title, results(f, child)[0].content], ['echo turnip', 'turnip\n']);
    assert.deepEqual(f.documents('tasks').map((t) => t[0].status), ['running', 'completed']);
    assert.deepEqual(f.documents('status'), ['idle', 'running', 'idle'], 'never idle between the turn and the report');
    assert.equal(f.texts().filter((m) => m.role === 'assistant').length >= 2, true);
    assert.equal((await f.ask({ control: 'run', threadId: child, input: { messages: [{ id: 'x', role: 'user', content: 'x' }] } })).error.kind, 'conflict');
  });

  test('an unprompted reply is one run, however long the model is quiet in it', async () => {
    const f = await scripted('unprompted', ['--gap', '100000']);
    await f.prompt('delegate');
    await f.said('is done.');
    await f.idle();
    assert.deepEqual(ends(f), ['done', 'done']);
    assert.deepEqual(f.documents('status'), ['idle', 'running', 'idle']);
    checkRuns(f.thread());
  });

  test('stop ends an unprompted reply by closing the session, and the next prompt runs', async () => {
    const f = await scripted('unprompted-stop', ['--gap', '1000', '--skip', 'cancel']);
    await f.prompt('delegate');
    await f.said('The subagent');
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: true });
    await f.idle();
    assert.deepEqual(ends(f), ['done', 'cancelled']);
    assert.deepEqual([f.asked('session/close').length, f.asked('session/resume').length], [1, 1]);
    await f.prompt('after');
    await f.said('echo: after');
    await f.idle();
    checkRuns(f.thread());
  });

  test('stop ends a subagent still running, so nothing starts again', async () => {
    const f = await scripted('subagent-stop');
    await f.prompt('delegate a long job');
    await until(() => ends(f).length === 1, 'the turn');
    assert.equal(f.status(), 'running');
    const child = f.documents('tasks').at(-1)[0].id;
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: true });
    await f.idle();
    assert.deepEqual(f.asked('session/close').map((m) => m.params.sessionId), [child, f.main]);
    assert.equal(f.documents('tasks').at(-1)[0].status, 'cancelled');
    checkRuns(f.thread(child));
    assert.deepEqual((await f.ask({ control: 'stop-task', taskId: child })).result, { stopped: false });
    assert.equal((await f.ask({ control: 'stop-task', taskId: 'other' })).error.kind, 'not_found');
  });

  test('a question is asked with its choices, and its answer reaches OpenCode', async () => {
    const f = await scripted('question');
    await f.prompt('ask');
    const asked = await f.interrupt();
    assert.deepEqual([asked.reason, asked.responseSchema.properties.q0.description], ['question', 'Which one?']);
    await f.answer(asked, { q0: 'B' });
    await f.said('It said');
    await f.idle();
    assert.deepEqual(f.sent().findLast((m) => m.result).result, { action: 'accept', content: { q0: 'B' } });
    checkRuns(f.thread());
  });

  test('a refused key ends the turn with an error that names it', async () => {
    const f = await recorded('refused-key');
    await f.prompt('hi');
    const error = await until(() => f.thread().find((e) => e.type === 'RunError'), 'the error');
    assert.match(error.message, /^OpenCode refused the key it was given: /);
    assert.equal(error.code, 'auth_required');
    await f.idle();
  });

  test('a model the key doesn\'t reach ends the feeder before a thread is declared', async () => {
    const f = await recorded('no-key');
    await f.exited();
    assert.equal(f.code, 1);
    assert.match(f.stderr, new RegExp(`OpenCode did not take the model ${GO}: .*It offers only the models its key reaches`));
    assert.ok(f.lines.every((e) => !e.threadId));
  });

  test('the key comes from the file it is delivered in, and a missing or empty one is said', async () => {
    const [file, empty, home] = [join(root, 'key'), join(root, 'empty'), join(root, 'home')];
    writeFileSync(file, 'sk-file\n');
    writeFileSync(empty, '\n');
    const args = ['--new', '--model', GO, '--home', home, '--key-file'];
    const f = await recorded('cancel', [], [...args, file], KEY);
    const { env } = f.sent()[0];
    assert.equal(env.OPENCODE_API_KEY, 'sk-file', 'not the one in the environment');
    assert.deepEqual([env.OPENCODE_CONFIG_DIR, env.XDG_DATA_HOME, env.XDG_STATE_HOME], [home, `${home}/data`, `${home}/state`]);
    for (const [key, env, why] of [[empty, KEY, /has no key: .*empty is empty/], [`${file}-gone`, KEY, /key can't be read/]]) {
      const refused = start(replaying('opencode-2.7.0/cancel'), [...args, key], env);
      await refused.exited();
      assert.match(refused.stderr, why);
      assert.equal(refused.sent().length, 0, 'OpenCode is not started');
    }
    const none = start(replaying('opencode-2.7.0/cancel'), ['--new'], {});
    await none.exited();
    assert.match(none.stderr, /OpenCode has no key: OPENCODE_API_KEY is not set/);
  });
});

describe('the conversation\'s log, from a recording of what OpenCode tells its plugin', { concurrency: 4 }, () => {
  const recordingOf = (name) => {
    const file = path(`./recordings/opencode-2.7.0-scripted/${name}.jsonl`);
    const entries = readFileSync(file, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))
      .map(({ way, line }) => ({ way, line: way === 'exit' ? line : JSON.parse(line.replaceAll('{cwd}', root)) }));
    return { name, file, entries, main: entries.find(({ line }) => line.result?.sessionId).line.result.sessionId };
  };
  const LOG = recordingOf('log');
  const WAITING = recordingOf('log-waiting');
  const { main } = LOG;
  // What OpenCode's own server said it had saved when it was ended in the middle of a turn.
  const saved = (id) => LOG.entries.filter(({ way, line }) => way === 'saved' && line.path.startsWith(`/api/session/${id}/message`)).flatMap(({ line }) => line.body.data);
  const child = LOG.entries.find(({ line }) => line.session?.parentID === main).line.sessionID;
  const logged = (home, id = main) => readFileSync(join(home, 'conversations', `${id}.jsonl`), 'utf8').trim().split('\n').map((l) => JSON.parse(l));
  const messagesOf = (home, id) => logged(home).filter((l) => l.of === id && l.message).map((l) => l.message);
  // A completed compaction's own text of what it kept, which only the plugin API fills in.
  const plain = (found) => found.map((m) => (m.type === 'compaction' ? { ...m, metadata: { ...m.metadata, recent: null } } : m));
  const launch = (home, { of = LOG, process = 0, args = [], serve = ['node', REPLAY, of.file, '--serve'], env = KEY, quiet } = {}) =>
    start(replaying(`opencode-2.7.0-scripted/${of.name}`, ['--process', String(process)], { log: { as: 'opencode', command: serve, quiet } }),
      ['--home', home, '--model', 'scripted/m', ...args, ...(process ? ['--thread', of.main] : ['--new'])], env).open();
  const cutOff = async (home, env) => {
    const f = await launch(home, { env });
    for (const text of ['one', 'run echo ran', 'delegate']) {
      await f.prompt(text);
      await f.idle();
    }
    await f.prompt('/compact');
    await f.prompt('wait', { mode: 'queue' });
    await f.said('Waiting.');
    return f;
  };
  const kill = async (f) => { f.child.kill('SIGKILL'); await until(() => f.child.signalCode, 'the feeder killed'); };

  test('a feeder killed mid-turn and started again loses and repeats nothing, and says what was cut off', async () => {
    const home = join(root, 'log-killed');
    await kill(await cutOff(home));
    const before = messagesOf(home, main).length;
    assert.equal(before, saved(main).length - 1, 'all but the reply under way');
    const f = await launch(home, { process: 1 });
    const late = logged(home).filter((l) => l.cutOff);
    assert.deepEqual([late.length, late[0].message.id, late[0].message.error.type], [1, saved(main).at(-1).id, 'aborted']);
    assert.match(late[0].message.content[0].text, /^Waiting\.|^$/);
    await f.prompt('two');
    await f.idle();
    f.child.stdin.end();
    await f.exited();
    const now = messagesOf(home, main);
    assert.deepEqual(plain(now).slice(0, before), plain(saved(main)).slice(0, before));
    assert.deepEqual(now.slice(before + 1).map((m) => m.text ?? m.content?.[0].text ?? m.outcome), ['two', now.at(-2).content[0].text, 'succeeded']);
    assert.equal(new Set(now.map((m) => m.id)).size, now.length);
  });

  test('a turn ended before the model said anything is marked, once', async () => {
    const home = join(root, 'log-waiting');
    const f = await launch(home, { of: WAITING });
    await f.prompt('one');
    await f.idle();
    await f.prompt('think');
    await until(() => logged(home, WAITING.main).some((l) => l.message?.text === 'think'), 'the prompt in the log');
    await kill(f);
    for (let i = 0; i < 2; i++) await kill(await launch(home, { of: WAITING, process: 1 }));
    assert.deepEqual(logged(home, WAITING.main).filter((l) => l.missing).map((l) => l.missing), ['OpenCode ended before this turn was finished.']);
  });

  test('OpenCode ending by itself, what it saved is in the log before the feeder ends', async () => {
    const home = join(root, 'log-died');
    const f = await cutOff(home);
    process.kill(f.sent().find((m) => m.pid).pid, 'SIGKILL');
    await f.exited();
    assert.equal(f.code, 1);
    assert.deepEqual(messagesOf(home, main).map((m) => m.id), saved(main).map((m) => m.id));
  });

  test('a home behind the file, as where the crew has run elsewhere since, takes the session from it', async () => {
    const home = join(root, 'log-behind');
    await kill(await cutOff(home));
    const elsewhere = await launch(home, { process: 1 });
    await elsewhere.prompt('two');
    await elsewhere.idle();
    await kill(elsewhere);
    const held = [main, child].map((id) => messagesOf(home, id));
    assert.ok(held[0].length > saved(main).length);
    const f = await launch(home, { process: 1 });
    const asked = f.sent().filter((m) => m.path);
    assert.deepEqual(asked.map((m) => m.method ?? m.body.info.id), ['DELETE', 'DELETE', main, child]);
    assert.deepEqual(asked.slice(2).map((m) => m.body.messages), held);
    assert.deepEqual(messagesOf(home, main), held[0]);
  });

  // A home whose file goes on past the sessions it has, which a start is to load from the file: its
  // log as it is, a start with what the server is told, and whether all of the log is in the sessions.
  const behind = async (name) => {
    const home = join(root, name);
    await kill(await cutOff(home));
    await kill(await launch(home, { process: 1 }));
    const kept = join(home, 'kept.json');
    const whole = [main, child].map((id) => ({ info: logged(home).findLast((l) => l.session?.id === id).session, messages: messagesOf(home, id) }));
    writeFileSync(kept, JSON.stringify(whole.map((s) => ({ ...s, messages: s.messages.slice(0, -1) }))));
    return {
      kept,
      before: logged(home),
      now: () => logged(home),
      again: (args = [], more = {}) => launch(home, { process: 1, serve: ['node', KEPT, kept, ...args], ...more }),
      loaded: () => assert.deepEqual(JSON.parse(readFileSync(kept, 'utf8')), whole),
    };
  };

  test('a load cut off at any step is finished from the file by the next start', async () => {
    const steps = ['the session deleted', 'its subagent\'s deleted', 'the session loaded', 'its subagent\'s loaded'];
    await Promise.all(steps.map(async (step, at) => {
      const { before, now, again, loaded } = await behind(`log-cut-off-${at}`);
      again(['--stop-at', String(at)]).catch(() => {});
      const feeder = started.at(-1);
      await until(() => feeder.sent().some((m) => m.stopped === at), `the load stopped before ${step}`);
      await kill(feeder);
      const f = await again();
      assert.equal(f.status(), 'idle', `${step}: ${f.stderr}`);
      loaded();
      assert.deepEqual(now(), before, step);
      await kill(f);
      const next = await again();
      assert.deepEqual(next.sent().filter((m) => m.path), [], `${step}: nothing is left to load`);
    }));
  });

  test('a load that is refused, or stands still, ends the feeder, and the next start loads it', async () => {
    const script = join(root, 'opencode.sh');
    // One that starts OpenCode, and does not end it as it is killed.
    writeFileSync(script, '#!/bin/sh\n"$@"\nexit\n', { mode: 0o755 });
    const ways = [
      [['--refuse', '500'], /did not take the session back from .*: 500/],
      [['--refuse', '404'], /did not take the session back from .*: it found nothing to import/],
      [['--stop-at', '2'], /did not take the session back from .*: it did nothing for 1 s/],
      [['--stop-at', '2'], /did not take the session back from .*: it did nothing for 1 s/, [script]],
    ];
    for (const [at, [args, why, by = []]] of ways.entries()) {
      const { before, now, again, loaded, kept } = await behind(`log-not-loaded-${at}`);
      const f = await again([], { quiet: 1000, serve: [...by, 'node', KEPT, kept, ...args] });
      assert.deepEqual([f.code, f.main], [1, undefined], f.stderr);
      assert.match(f.stderr, why);
      assert.equal((await again()).status(), 'idle');
      loaded();
      assert.deepEqual(now(), before);
    }
  });

  test('a load is waited for while OpenCode works on it', async () => {
    const { again, loaded } = await behind('log-slow');
    const f = await again(['--busy', '3000'], { quiet: 1000 });
    assert.equal(f.status(), 'idle', f.stderr);
    loaded();
  });

  test('another OpenCode that the crew starts in its shell is not listened to', async () => {
    const home = join(root, 'log-other');
    const f = await launch(home);
    const { plugins } = JSON.parse(f.sent().find((m) => m.env).env.OPENCODE_CONFIG_CONTENT);
    const other = connect(plugins[0].options.socket);
    let told = '';
    other.on('data', (chunk) => { told += chunk; });
    other.write('{"pid":1}\n');
    await new Promise((resolve) => { other.once('close', resolve); });
    assert.equal(told, '');
  });

  test('a subagent\'s messages are in its parent\'s file, each naming the parent', async () => {
    const home = join(root, 'log-child');
    await kill(await cutOff(home));
    assert.deepEqual(messagesOf(home, child), saved(child));
    assert.ok(logged(home).every((l) => l.session || l.parent === (l.of === child ? main : undefined)));
  });

  test('a home without the session has it imported from the file', async () => {
    const home = join(root, 'log-import');
    await kill(await cutOff(home));
    const held = [main, child].map((id) => messagesOf(home, id));
    const serve = ['node', REPLAY, LOG.file, '--serve', '--empty'];
    const f = await launch(home, { process: 1, serve });
    const imports = f.sent().filter((m) => m.path === '/api/experimental/session/import').map((m) => m.body);
    assert.deepEqual(imports.map((i) => [i.info.id, i.location.directory]), [[main, root], [child, root]]);
    assert.deepEqual(imports.map((i) => i.messages), held);
  });

  test('saved messages that can\'t be read are marked as missing, and the thread goes on', async () => {
    const home = join(root, 'log-missing');
    await kill(await cutOff(home));
    const f = await launch(home, { process: 1, serve: ['node', '-e', ''] });
    assert.equal(f.status(), 'idle');
    assert.match(logged(home).at(-1).missing, /could not be read/);
    await until(() => /OpenCode did not start/.test(f.stderr), 'why on stderr');
  });

  test('the account\'s key is masked wherever it appears', async () => {
    const home = join(root, 'log-key');
    await kill(await cutOff(home, { OPENCODE_API_KEY: 'echo ran' }));
    const text = readFileSync(join(home, 'conversations', `${main}.jsonl`), 'utf8');
    assert.ok(!text.includes('echo ran'));
    assert.ok(text.includes('run [key]'));
  });

  test('the plugin is added in the environment, beside the user\'s own', async () => {
    const home = join(root, 'log-plugin');
    mkdirSync(home);
    const f = await launch(home, { args: ['--approval', 'never'], env: { ...KEY, OPENCODE_CONFIG_CONTENT: '{"plugins":["theirs"],"share":"disabled"}' } });
    const config = JSON.parse(f.sent().find((m) => m.env).env.OPENCODE_CONFIG_CONTENT);
    assert.equal(config.share, 'disabled');
    assert.deepEqual(config.plugins.map((p) => p.package ?? p), ['theirs', path('./logs/opencode-plugin')]);
  });
});

describe('a harness whose entry is a name and a command', { concurrency: 8 }, () => {
  const plain = (flags = [], args = ['--new'], more = {}) => start({ name: 'Plain', command: ['node', SCRIPTED, ...flags], ...more }, args).open();

  test('it declares only what the harness advertises, and runs its prompts in turn', async () => {
    const f = await plain();
    const hello = f.thread().findLast((e) => e.type === 'Hello');
    assert.deepEqual([hello.capabilities.modes, hello.capabilities.commands], [['queue'], false]);
    assert.deepEqual(f.documents('model'), []);
    await f.prompt('held one');
    await f.prompt('two');
    f.go();
    await f.said('echo: two');
    await f.idle();
    assert.deepEqual(f.texts().map((m) => m.text), ['held one', 'echo: held one', 'two', 'echo: two']);
    assert.deepEqual(f.documents('status'), ['idle', 'running', 'idle']);
    checkRuns(f.thread());
    assert.equal((await f.ask({ control: 'search', q: 'x' })).error.kind, 'not_found');
    assert.equal((await f.ask({ control: 'run', input: {} })).error.reason, 'no user message');
  });

  test('a permission, a stop and an unprompted turn need nothing more', async () => {
    const f = await plain([], ['--new'], { quiet: 1500 });
    await f.prompt('ask');
    await f.answer(await f.interrupt(), { decision: 'no' });
    await f.said('answered: no');
    await f.idle();
    await f.prompt('ask');
    await f.interrupt();
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: true });
    await f.said('answered: cancelled');
    await f.idle();
    await f.prompt('hang');
    await f.said('hanging');
    assert.deepEqual((await f.ask({ control: 'stop' })).result, { stopped: true });
    assert.equal(ends(f).at(-1), 'cancelled');
    await f.prompt('later');
    await f.idle();
    f.go();
    await f.said('by myself');
    // With nothing to ask it by, it is over once it has been quiet for a while.
    await f.idle();
    assert.deepEqual(f.documents('status').slice(-4), ['running', 'idle', 'running', 'idle']);
    checkRuns(f.thread());
  });

  test('a steer that finds its turn over is a prompt', async () => {
    const f = await plain(['--steer', '--late']);
    await f.prompt('held one');
    await f.prompt('two');
    f.go();
    await f.said('echo: two');
    await f.idle();
    assert.equal(f.texts().filter((m) => m.id === 'm-two').length, 1);
  });

  test('a loaded thread names its prompts by the ids they were given under', async () => {
    const [state, home] = [join(root, 'state'), join(root, 'plain-home')];
    const f = await plain(['--load', state], ['--new', '--home', home]);
    for (const text of ['one', 'two']) { await f.prompt(text); await f.said(`echo: ${text}`); await f.idle(); }
    f.child.stdin.end();
    await f.exited();
    assert.equal(f.code, 0);
    const again = await plain(['--load', state], ['--thread', 'ses_plain', '--home', home]);
    assert.deepEqual(again.texts('ses_plain').map((m) => [m.id, m.text]), [['m-one', 'one'], ['msg_a0', 'echo: one'], ['m-two', 'two'], ['msg_a1', 'echo: two']]);
    await again.prompt('three');
    await again.said('echo: three');
  });

  test('a usage limit is an error that says when it resets', async () => {
    const f = await plain([], ['--new'], { usageLimit: -32003 });
    const before = Date.now();
    await f.prompt('limit');
    const error = await until(() => f.thread().find((e) => e.type === 'RunError'), 'the error');
    assert.deepEqual([error.message, error.code], ['Usage limit reached', 'provider.quota']);
    assert.ok(error.resetsAt >= before + 60_000);
  });

  test('what it can\'t do is said, and a harness that dies takes the feeder with it', async () => {
    await Promise.all([[['--thread', 'ses_plain'], /Plain can't resume a session/], [['--new', '--model', 'm'], /takes no model/],
      [['--new', '--program', '/no/such'], /didn't start/], [[], /give one of them/]].map(async ([args, why]) => {
      const f = start({ name: 'Plain', command: ['node', SCRIPTED] }, args);
      await f.exited();
      assert.match(f.stderr, why);
    }));
    const dead = start({ name: 'Plain', command: ['node', '-e', 'process.exit(3)'] }, ['--new']);
    await dead.exited();
    assert.match(dead.stderr, /Plain exited \(3\)/);
  });
});
});
