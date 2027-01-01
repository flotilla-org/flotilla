// What OpenCode gives a plugin, for record-scripted.mjs: its session events and the two hooks the
// conversation log's plugin uses, each with the session as the plugin API then tells of it, where that has changed.
import { connect } from 'node:net';

export default {
  id: 'fearnought-recorder',
  setup(ctx) {
    const socket = connect(ctx.options.socket);
    const last = new Map();
    const told = async (line, sessionID) => {
      const session = await ctx.session.get({ sessionID }).catch(() => null);
      const context = session && await ctx.session.context({ sessionID });
      const now = JSON.stringify({ session, context });
      const changed = last.get(sessionID) !== now;
      last.set(sessionID, now);
      socket.write(JSON.stringify({ ...line, sessionID, ...(changed ? { session, context } : {}) }) + '\n');
    };
    (async () => {
      for await (const event of ctx.event.subscribe()) {
        if (event.type.startsWith('session.') && !event.type.endsWith('.delta')) await told({ event }, event.data.sessionID);
      }
    })().catch(() => {});
    for (const hook of ['compaction', 'experimental.model.resolve']) ctx.session.hook(hook, ({ sessionID }) => told({ hook }, sessionID));
  },
};
