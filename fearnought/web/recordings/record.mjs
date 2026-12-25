// Records the demo's conversations: what the Claude SDK feeder writes for the
// session scripted-sdk.mjs plays, numbered as the server numbers events.
//
//   node recordings/record.mjs
import { spawn } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const file = (path) => fileURLToPath(new URL(path, import.meta.url));

const TURNS = [
  { name: 'streaming', prompt: 'How is the parser laid out?', answers: [] },
  { name: 'question', prompt: 'Suggest the nearest command when one is unknown.', answers: [
    { q0: 'Two letters', q1: ['Commands'] },
    { decision: 'allow' },
  ] },
];

async function record({ name, prompt, answers }) {
  const dir = mkdtempSync(join(tmpdir(), 'record-'));
  const claude = join(dir, 'claude');
  mkdirSync(join(dir, 'config'));
  writeFileSync(claude, '');
  chmodSync(claude, 0o755);
  const feeder = spawn(process.execPath, [file('../../feeders/claude-sdk/claude-sdk-feeder.mjs'), '--new', '--cwd', '/home/user/demo'], {
    stdio: ['pipe', 'pipe', 'ignore'],
    env: { PATH: `${dir}:/usr/bin:/bin`, HOME: dir, CLAUDE_CONFIG_DIR: join(dir, 'config'), FEARNOUGHT_CLAUDE_SDK: file('scripted-sdk.mjs') },
  });
  const run = (threadId, input) => feeder.stdin.write(`${JSON.stringify({ id: String(Math.random()), control: 'run', threadId, input })}\n`);
  const lines = [];
  let thread;
  const waiting = [...answers];
  for await (const line of createInterface({ input: feeder.stdout })) {
    const event = JSON.parse(line);
    if (!event.type) {
      if (event.error) throw new Error(line);
      continue;
    }
    if (event.type === 'Hello' && event.threadId && !thread) {
      thread = event.threadId;
      run(thread, { messages: [{ id: 'u1', role: 'user', content: prompt }] });
    }
    if (event.type !== 'Hello') event.seq = lines.length + 1;
    lines.push(event);
    if (event.type === 'StateSnapshot' && event.key === 'status' && event.snapshot === 'idle' && lines.some((l) => l.type === 'RunFinished')) break;
    if (event.outcome?.type === 'interrupt') {
      const [{ id }] = event.outcome.interrupts;
      run(thread, { resume: [{ interruptId: id, status: 'resolved', payload: waiting.shift() }] });
    }
  }
  feeder.kill();
  rmSync(dir, { recursive: true, force: true });
  writeFileSync(file(`${name}.events.jsonl`), lines.map((l) => `${JSON.stringify(l)}\n`).join(''));
}

for (const turn of TURNS) await record(turn);
