// Runs inside OpenCode, as the plugin opencode.mjs names in the configuration it gives it, and
// tells that feeder of each message as it is finished. OpenCode's events say when to look; the
// messages themselves come from its own reading, in the shape its import takes.
import { connect } from 'node:net';

const FINISHES = /^session\.(created|inbox\.delivered|synthetic|step\.(ended|failed)|shell\.ended|compaction\.(ended|failed)|execution\.(succeeded|failed|interrupted))$/;
const TURN_ENDS = /^session\.execution\.(succeeded|failed|interrupted)$/;
const unfinished = (m) => (m.type === 'assistant' ? m.time.completed === undefined : ['shell', 'compaction'].includes(m.type) && m.status === 'running');

export default {
  id: 'fearnought-conversation-log',
  setup(ctx) {
    const socket = connect(ctx.options.socket);
    const tell = (line) => socket.writable && socket.write(JSON.stringify(line) + '\n');
    const running = new Set();
    const seen = new Map();
    let sent;
    let greeted;
    const greeting = new Promise((resolve) => { greeted = resolve; });
    let last = greeting;

    // One reading at a time, so what is told keeps the conversation's order.
    const read = (sessionID, all = false) => (last = last.then(async () => {
      if (!sent) return;
      const info = await ctx.session.get({ sessionID });
      if (all || !seen.has(sessionID) || seen.get(sessionID) !== info.title) {
        seen.set(sessionID, info.title);
        tell({ session: info });
      }
      for (const message of await ctx.session.context({ sessionID })) {
        if (sent.has(message.id)) continue;
        // What follows it waits for it, to be told in order.
        if (unfinished(message)) break;
        sent.add(message.id);
        tell({ of: sessionID, message });
      }
    }).catch((err) => tell({ problem: `${sessionID}: ${err?.message ?? err}` })));

    async function finish() {
      await Promise.all([...running].map(async (sessionID) => {
        await ctx.session.interrupt({ sessionID, resume: false }).catch(() => {});
        await ctx.session.wait({ sessionID }).catch(() => {});
      }));
      for (const sessionID of seen.keys()) read(sessionID, true);
      await last;
      tell({ done: true });
    }

    tell({ pid: process.pid });
    let rest = '';
    socket.setEncoding('utf8').on('data', (chunk) => {
      const lines = (rest + chunk).split('\n');
      rest = lines.pop();
      for (const line of lines) {
        const said = JSON.parse(line);
        if (said.written) { sent = new Set(said.written); greeted(); }
        if (said.finish) finish();
      }
    });
    socket.on('error', () => {});
    // Its feeder gone, nothing in OpenCode waits for it.
    socket.on('close', () => { sent = undefined; greeted(); });

    (async () => {
      for await (const event of ctx.event.subscribe()) {
        const sessionID = event.data?.sessionID;
        if (event.type === 'session.execution.started') running.add(sessionID);
        if (TURN_ENDS.test(event.type)) running.delete(sessionID);
        if (FINISHES.test(event.type)) read(sessionID, TURN_ENDS.test(event.type));
      }
    })().catch((err) => tell({ problem: `its events ended: ${err?.message ?? err}` }));
    // A compaction hides what came before it from `context`. OpenCode waits for these two, one or
    // the other of which comes before any compaction begins.
    ctx.session.hook('compaction', ({ sessionID }) => read(sessionID));
    ctx.session.hook('experimental.model.resolve', ({ sessionID }) => read(sessionID));

    return async () => {
      for (const sessionID of seen.keys()) read(sessionID, true);
      await last;
      await new Promise((resolve) => { socket.end(resolve); socket.once('close', resolve); });
    };
  },
};
