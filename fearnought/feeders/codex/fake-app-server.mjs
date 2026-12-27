#!/usr/bin/env node
// A scripted stand-in for Codex's app-server, with synthetic content only:
// imported by the feeder's test, or run on its own for the server's
// compatibility test, where it prints its URL and plays a short script.
import { createHash } from 'node:crypto';
import { realpathSync } from 'node:fs';
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';

// A WebSocket server just big enough for one client's unfragmented text frames.
export function fakeAppServer(handlers, onResponse = () => {}) {
  const requests = [];
  let client = null;
  let nextId = 1000;
  const send = (message) => {
    const data = Buffer.from(JSON.stringify(message));
    const head = data.length < 126 ? Buffer.from([0x81, data.length])
      : data.length < 65536 ? Buffer.from([0x81, 126, data.length >> 8, data.length & 255])
      : Buffer.concat([Buffer.from([0x81, 127]), (() => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(data.length)); return b; })()]);
    client.write(Buffer.concat([head, data]));
  };
  const onMessage = (msg) => {
    if (msg.method == null) return onResponse(msg);
    requests.push(msg);
    if (msg.id == null) return;
    const handler = handlers[msg.method];
    send({ id: msg.id, result: handler ? handler(msg.params) : {} });
  };
  const server = createServer();
  server.on('upgrade', (req, sock) => {
    const accept = createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
    sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    client = sock;
    let pending = Buffer.alloc(0);
    sock.on('data', (chunk) => {
      pending = Buffer.concat([pending, chunk]);
      for (;;) {
        if (pending.length < 2) return;
        const opcode = pending[0] & 15;
        let length = pending[1] & 127, at = 2;
        if (length === 126) { length = pending.readUInt16BE(2); at = 4; }
        else if (length === 127) { length = Number(pending.readBigUInt64BE(2)); at = 10; }
        if (pending.length < at + 4 + length) return;
        const mask = pending.subarray(at, at + 4);
        const payload = Buffer.from(pending.subarray(at + 4, at + 4 + length).map((b, i) => b ^ mask[i % 4]));
        pending = pending.subarray(at + 4 + length);
        if (opcode === 1) onMessage(JSON.parse(payload.toString()));
        else if (opcode === 8) sock.end();
      }
    });
    sock.on('error', () => {});
  });
  return {
    requests,
    notify: (method, params) => send({ method, params }),
    // A request from the app-server, as an approval is; its answer goes to onResponse.
    ask: (method, params) => { const id = nextId++; send({ id, method, params }); return id; },
    listen: (port = 0) => new Promise((resolve) => server.listen(port, '127.0.0.1', () => resolve(server.address().port))),
    close: () => { client?.destroy(); server.close(); },
  };
}

// The compatibility script: a new thread `th-main` whose prompts are echoed,
// except `ask`, which waits on a command approval, and `task`, which leaves
// a terminal running in the background; and `brief`, whose turn is told of only
// after the next prompt is answered, and that prompt's only as files are
// searched for `go`. The echoed turns are its history, for a feeder that
// resumes it.
export function script(port) {
  const MAIN = 'th-main';
  let turns = 0;
  const history = [];
  const approvals = new Map();
  let brief = null;
  let behind = null;
  const app = fakeAppServer({
    'thread/start': () => ({ thread: { id: MAIN } }),
    'thread/turns/list': () => ({ data: history.toReversed(), nextCursor: null }),
    'thread/list': () => ({ data: [{ id: MAIN, name: 'Main', cwd: '/w' }], nextCursor: null }),
    'skills/list': () => ({ data: [] }),
    'thread/backgroundTerminals/terminate': () => ({ terminated: true }),
    fuzzyFileSearch: (p) => {
      if (p.query === 'go') { behind?.(); behind = null; }
      return ({ files: [{ root: '/w', path: `src/${p.query}.rs`, match_type: 'file', file_name: `${p.query}.rs`, score: 9, indices: null }] });
    },
    'turn/start': (p) => {
      const turn = `t${++turns}`;
      const text = p.input[0].text;
      const play = () => {
        app.notify('turn/started', { threadId: MAIN, turn: { id: turn, items: [], status: 'inProgress' } });
        const said = { type: 'userMessage', id: `${turn}-u`, clientId: p.clientUserMessageId, content: [{ type: 'text', text }] };
        app.notify('item/completed', { threadId: MAIN, turnId: turn, item: said });
        if (text === 'ask') {
          const id = app.ask('item/commandExecution/requestApproval', { threadId: MAIN, turnId: turn, itemId: `${turn}-cmd`, reason: 'Run the tests?' });
          approvals.set(id, turn);
          return;
        }
        if (text === 'task') {
          app.notify('item/started', { threadId: MAIN, turnId: turn, startedAtMs: 1000, item: { type: 'commandExecution', id: 'k1',
            command: 'make serve', cwd: '/w', processId: '77', status: 'inProgress', commandActions: [] } });
          app.notify('item/commandExecution/outputDelta', { threadId: MAIN, turnId: turn, itemId: 'k1', delta: 'serving\n' });
        } else {
          const echo = { type: 'agentMessage', id: `${turn}-a`, text: `echo: ${text}` };
          app.notify('item/completed', { threadId: MAIN, turnId: turn, item: echo });
          history.push({ id: turn, items: [said, echo], status: 'completed' });
        }
        app.notify('turn/completed', { threadId: MAIN, turn: { id: turn, items: [], status: 'completed' } });
      };
      if (text === 'brief') brief = play;
      else if (brief) { setTimeout(brief, 10); brief = null; behind = play; }
      else setTimeout(play, 10);
      return { turn: { id: turn, items: [], status: 'inProgress' } };
    },
  }, (response) => {
    const turn = approvals.get(response.id);
    if (!turn) return;
    approvals.delete(response.id);
    app.notify('item/completed', { threadId: MAIN, turnId: turn, item: { type: 'agentMessage', id: `${turn}-a`, text: `answered: ${response.result?.decision}` } });
    app.notify('turn/completed', { threadId: MAIN, turn: { id: turn, items: [], status: 'completed' } });
  });
  app.listen(port).then((bound) => process.stdout.write(`ws://127.0.0.1:${bound}\n`));
}

// Node resolves symlinks in import.meta.url but not in argv[1]; Buck's test
// runs this through a symlink.
if (realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) script();
