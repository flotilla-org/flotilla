#!/usr/bin/env node
// Records what the Agent SDK sends for a turn that Claude Code could not
// finish, and for one it could, without a login or a request off this machine.
//
//   node feeders/claude-sdk/record-turns.mjs CLAUDE OUT_DIR
//
// Serves a stand-in Messages API on loopback and runs one turn of CLAUDE
// through the SDK against each of its answers:
//
// - `ok`: an answer, its headers stating the usage of the plan's two windows;
// - `weekly`, `today` and `five-hour`: a usage limit (`429`,
//   `anthropic-ratelimit-unified-status: rejected`) that resets in two days,
//   within the day, or within the day on the five-hour window;
// - `auth`: a login refused (`401`); `no-login`: no login at all;
// - `bad-request`, `server-error`: a `400` and a `500`.
//
// Claude Code, the SDK and the headers it reads are real; the API's answers
// are the stand-in's. CLAUDE gets an empty environment, a home of its own and
// a placeholder token. Each message is written as the SDK sent it, with only
// the run's own paths masked: its home as /home/crew/.claude, its working
// directory as /work.
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { query } from '@anthropic-ai/claude-agent-sdk';

const [claude, out] = process.argv.slice(2);
if (!claude || !out) {
  console.error('usage: record-turns.mjs CLAUDE OUT_DIR');
  process.exit(2);
}
mkdirSync(out, { recursive: true });

const now = Math.floor(Date.now() / 1000);
const DAY = 86400;
const later = (Math.floor(now / DAY) + 2) * DAY + 18 * 3600;
const today = Math.ceil((now + 3600) / 1800) * 1800;
if (Math.floor(today / DAY) !== Math.floor(now / DAY)) {
  console.error('record before 22:00 UTC, so that the `today` reset falls within the day');
  process.exit(2);
}

const refusal = (type, message) => ({ type: 'error', error: { type, message } });
const limited = (reset, claim) => [429, refusal('rate_limit_error', "This request would exceed your account's rate limit. Please try again later."), {
  'anthropic-ratelimit-unified-status': 'rejected', 'anthropic-ratelimit-unified-reset': reset,
  'anthropic-ratelimit-unified-representative-claim': claim }];
const ANSWERS = {
  ok: null,
  weekly: limited(later, 'seven_day'),
  today: limited(today, 'seven_day'),
  'five-hour': limited(today, 'five_hour'),
  auth: [401, refusal('authentication_error', 'OAuth token has expired. Please obtain a new token or refresh your existing token.')],
  'no-login': [401, refusal('authentication_error', 'no token was sent')],
  'bad-request': [400, refusal('invalid_request_error', 'synthetic: the request is refused')],
  'server-error': [500, refusal('api_error', 'Internal server error')],
};

const answered = (model) => [
  { type: 'message_start', message: { id: 'msg_synthetic', type: 'message', role: 'assistant', model, content: [], stop_reason: null, stop_sequence: null,
    usage: { input_tokens: 10, output_tokens: 1 } } },
  { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
  { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'OK' } },
  { type: 'content_block_stop', index: 0 },
  { type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } },
  { type: 'message_stop' },
].map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join('');

// The stand-in, giving every request `answer`.
const standIn = (answer) => createServer(async (request, response) => {
  let body = '';
  for await (const chunk of request) body += chunk;
  if (request.method !== 'POST' || !request.url.startsWith('/v1/messages')) return response.writeHead(404).end('{}');
  if (answer) {
    const [status, refused, headers] = answer;
    return response.writeHead(status, { 'content-type': 'application/json', ...headers }).end(JSON.stringify(refused));
  }
  response.writeHead(200, { 'content-type': 'text/event-stream', 'anthropic-ratelimit-unified-status': 'allowed',
    'anthropic-ratelimit-unified-reset': later, 'anthropic-ratelimit-unified-representative-claim': 'seven_day',
    'anthropic-ratelimit-unified-5h-status': 'allowed', 'anthropic-ratelimit-unified-5h-reset': today, 'anthropic-ratelimit-unified-5h-utilization': '0.25',
    'anthropic-ratelimit-unified-7d-status': 'allowed', 'anthropic-ratelimit-unified-7d-reset': later, 'anthropic-ratelimit-unified-7d-utilization': '0.93',
  }).end(answered(JSON.parse(body).model));
});

async function record(name, answer) {
  const server = standIn(answer);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'record-turns-')));
  const [home, work] = [join(root, 'home'), join(root, 'work')];
  mkdirSync(home);
  mkdirSync(work);
  const env = { HOME: home, CLAUDE_CONFIG_DIR: home, TZ: 'UTC', PATH: `${dirname(process.execPath)}:/usr/bin:/bin`,
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${server.address().port}`, DISABLE_AUTOUPDATER: '1', CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
    CLAUDE_CODE_MAX_RETRIES: '2',
    // Nothing but the stand-in is reachable.
    HTTP_PROXY: 'http://127.0.0.1:9', HTTPS_PROXY: 'http://127.0.0.1:9', NO_PROXY: '127.0.0.1',
    ...(name === 'no-login' ? {} : { CLAUDE_CODE_OAUTH_TOKEN: 'sk-ant-oat01-placeholder' }) };
  let ended;
  const end = new Promise((resolve) => { ended = resolve; });
  async function* prompts() {
    yield { type: 'user', message: { role: 'user', content: 'Reply with just OK.' }, parent_tool_use_id: null, session_id: '' };
    await end;
  }
  const messages = [];
  const session = query({ prompt: prompts(), options: { cwd: work, model: 'opus', includePartialMessages: true, env, pathToClaudeCodeExecutable: claude,
    systemPrompt: { type: 'preset', preset: 'claude_code' } } });
  for await (const message of session) {
    messages.push(message);
    if (message.type === 'result') break;
  }
  ended();
  session.close();
  const project = (path) => path.replace(/[^A-Za-z0-9]/g, '-');
  const masked = messages.map((message) => JSON.stringify(message)).join('\n')
    .replaceAll(project(work), '-work').replaceAll(home, '/home/crew/.claude').replaceAll(work, '/work');
  writeFileSync(join(out, `${name}.jsonl`), `${masked}\n`);
  server.close();
  rmSync(root, { recursive: true, force: true });
  const init = messages.find((message) => message.subtype === 'init');
  console.log(`${name}: ${init?.claude_code_version} ${init?.model}, ${messages.at(-1).result}`);
}
await Promise.all(Object.entries(ANSWERS).map(([name, answer]) => record(name, answer)));
