#!/usr/bin/env node
// Stands in for `opencode serve --stdio` over sessions that outlive it, for the feeder's tests:
//   kept-sessions.mjs FILE [--stop-at STEP] [--refuse STATUS] [--busy MS]
//
// FILE has the sessions, as `[{ info, messages }]`. They change as OpenCode 2.7.0 changes them, each
// step there at once or not at all: an import, which is refused for a session it has, and a delete,
// of the session and then of its subagents'. What was asked is written to $REPLAY_LOG, a line each.
// --stop-at does nothing more from that step on, counted from 0; --refuse answers each import with that; --busy
// works that long on each before it takes it.
import { appendFileSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';

const [file, ...args] = process.argv.slice(2);
const opt = (name) => (args.includes(name) ? Number(args[args.indexOf(name) + 1]) : undefined);
const log = (m) => appendFileSync(process.env.REPLAY_LOG, JSON.stringify(m) + '\n');
let sessions = JSON.parse(readFileSync(file, 'utf8'));
let step = 0;
async function change(to) {
  if (step === opt('--stop-at')) {
    log({ stopped: step });
    await new Promise(() => {});
  }
  step++;
  sessions = to;
  // At once, as a transaction is.
  writeFileSync(`${file}.new`, JSON.stringify(sessions));
  renameSync(`${file}.new`, file);
}
const has = (id) => sessions.find(({ info }) => info.id === id);
const under = (id) => sessions.filter(({ info }) => info.parentID === id);

async function remove(id) {
  const subagents = under(id);
  await change(sessions.filter(({ info }) => info.id !== id));
  for (const { info } of subagents) await remove(info.id);
}

async function answer(method, { pathname, searchParams }, body) {
  const [, id, messages] = pathname.match(/^\/api\/session(?:\/([^/]+))?(\/message)?$/) ?? [];
  if (method === 'POST') {
    for (const until = Date.now() + (opt('--busy') ?? 0); Date.now() < until;);
    if (opt('--refuse')) return [opt('--refuse'), { message: 'no' }];
    if (has(body.info.id)) return [409, { message: `Session already exists: ${body.info.id}` }];
    if (body.info.parentID && !has(body.info.parentID)) return [404];
    await change([...sessions, { info: body.info, messages: body.messages }]);
    return [200, { data: body.info }];
  }
  if (!id) return [200, { data: under(searchParams.get('parentID')).map(({ info }) => info), cursor: {} }];
  if (!has(id)) return [404];
  if (method === 'DELETE') return remove(id).then(() => [204]);
  return [200, messages ? { data: has(id).messages, cursor: {} } : { data: has(id).info }];
}

const server = createServer(async (request, response) => {
  let body = '';
  for await (const chunk of request) body += chunk;
  if (request.method !== 'GET') log({ path: request.url, method: request.method });
  const [status, told] = await answer(request.method, new URL(request.url, 'http://opencode'), body && JSON.parse(body));
  response.writeHead(status).end(told && JSON.stringify(told));
}).listen(0, '127.0.0.1', () => process.stdout.write(JSON.stringify({ url: `http://127.0.0.1:${server.address().port}` }) + '\n'));
process.stdin.resume().on('end', () => process.exit(0));
