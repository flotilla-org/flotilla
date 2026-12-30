// A scripted stand-in for @anthropic-ai/claude-agent-sdk, with synthetic
// content only, which the feeder loads in its place when
// FEARNOUGHT_CLAUDE_SDK names this file. What the feeder asks of it is
// appended to FAKE_SDK_RECORD as JSON lines.
//
// A prompt is echoed back, except `ask`, which asks to run a command;
// `subagent`, which runs one to its end, its messages tagged with the call
// that started it; `task`, `task big` and `task empty`, which each run a background task to
// its end, with an output of that size; `hang`, which waits to be
// interrupted; `recorded NAME`, which sends what the SDK sent for that turn of
// Claude Code (recordings/); and `hold`, which waits up to five seconds for
// FAKE_SDK_RECORD's `.release` file, and removes it.
import { appendFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const note = (what) => { if (process.env.FAKE_SDK_RECORD) appendFileSync(process.env.FAKE_SDK_RECORD, JSON.stringify(what) + '\n'); };
let current = null;

export async function getSessionInfo() {
  return { cwd: '/w' };
}

export async function listSessions({ dir }) {
  return [{ sessionId: current, summary: 'Synthetic session', cwd: dir }, { sessionId: 'another', summary: 'Another', cwd: dir }];
}

// An async queue of messages the session yields.
function channel() {
  const items = [];
  let wake = null;
  return {
    push(item) { items.push(item); wake?.(); },
    // Until the feeder has taken everything pushed, as the SDK delivers a
    // call's stream before asking to run it.
    async drained() { while (items.length) await new Promise((resolve) => setTimeout(resolve, 1)); },
    async *[Symbol.asyncIterator]() {
      for (;;) {
        while (items.length) yield items.shift();
        await new Promise((resolve) => { wake = resolve; });
      }
    },
  };
}

export function query({ prompt, options }) {
  current = options.sessionId ?? options.resume;
  note({ call: 'query', cwd: options.cwd, sessionId: options.sessionId, resume: options.resume, permissionMode: options.permissionMode,
    skipPermissions: options.allowDangerouslySkipPermissions,
    systemPrompt: options.systemPrompt, settingSources: options.settingSources, settings: options.settings, mcpServers: options.mcpServers, claude: options.pathToClaudeCodeExecutable,
    apiKey: 'ANTHROPIC_API_KEY' in (options.env ?? process.env) });
  const out = channel();
  let interrupted = null;
  let turns = 0;
  const stream = (event) => out.push({ type: 'stream_event', event });
  const text = (id, body) => {
    stream({ type: 'message_start', message: { id } });
    stream({ type: 'content_block_start', index: 0, content_block: { type: 'text' } });
    stream({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: body } });
    stream({ type: 'content_block_stop', index: 0 });
    out.push({ type: 'assistant', message: { id, content: [{ type: 'text', text: body }] } });
  };
  async function turn(said) {
    const n = ++turns;
    if (said === 'ask') {
      const call = `toolu_${n}`;
      stream({ type: 'message_start', message: { id: `msg_${n}` } });
      stream({ type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: call, name: 'Bash' } });
      stream({ type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{"command":"make test"}' } });
      stream({ type: 'content_block_stop', index: 0 });
      await out.drained();
      const decision = await options.canUseTool('Bash', { command: 'make test' },
        { toolUseID: call, title: 'Run make test?', suggestions: [{ type: 'addRules', rules: [{ toolName: 'Bash' }] }] });
      note({ call: 'canUseTool', decision });
      const allowed = decision.behavior === 'allow';
      out.push({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: call, content: allowed ? 'tests pass' : decision.message,
        is_error: !allowed }] }, tool_use_result: {} });
    } else if (said.startsWith('task')) {
      const [id, body] = { task: ['k1', 'serving\n'], 'task big': ['k2', 'é'.repeat(300000)], 'task empty': ['k3', ''] }[said];
      const output = join(mkdtempSync(join(tmpdir(), 'fake-sdk-')), `${id}.output`);
      writeFileSync(output, body);
      out.push({ type: 'system', subtype: 'task_started', task_id: id, task_type: 'local_bash', description: 'make serve', tool_use_id: `toolu_${n}`,
        is_backgrounded: true });
      out.push({ type: 'system', subtype: 'task_notification', task_id: id, status: 'completed', output_file: output });
    } else if (said === 'subagent') {
      const call = 'toolu_agent';
      stream({ type: 'message_start', message: { id: `msg_${n}` } });
      stream({ type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: call, name: 'Agent' } });
      stream({ type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{"description":"Look around"}' } });
      stream({ type: 'content_block_stop', index: 0 });
      out.push({ type: 'system', subtype: 'task_started', task_id: 'a1', task_type: 'local_agent', description: 'Look around', tool_use_id: call });
      const inner = (event) => out.push({ type: 'stream_event', event, parent_tool_use_id: call });
      out.push({ type: 'user', message: { role: 'user', content: 'Find the entry point' }, parent_tool_use_id: call });
      inner({ type: 'message_start', message: { id: 'sub_1' } });
      inner({ type: 'content_block_start', index: 0, content_block: { type: 'text' } });
      inner({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'main.rs it is' } });
      inner({ type: 'content_block_stop', index: 0 });
      out.push({ type: 'assistant', message: { id: 'sub_1', content: [{ type: 'text', text: 'main.rs it is' }] }, parent_tool_use_id: call });
      out.push({ type: 'system', subtype: 'task_notification', task_id: 'a1', status: 'completed' });
      out.push({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: call, content: 'main.rs it is' }] }, tool_use_result: {} });
    } else if (said === 'hang') {
      await new Promise((resolve) => { interrupted = resolve; });
      out.push({ type: 'result', subtype: 'error_during_execution' });
      return;
    } else if (said.startsWith('recorded ')) {
      const recording = new URL(`./recordings/claude-code-2.1.354/${said.slice('recorded '.length)}.jsonl`, import.meta.url);
      for (const line of readFileSync(recording, 'utf-8').split('\n').filter(Boolean)) out.push(JSON.parse(line));
      return;
    } else if (said === 'hold') {
      const release = `${process.env.FAKE_SDK_RECORD}.release`;
      const deadline = Date.now() + 5000;
      while (!existsSync(release) && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 5));
      const released = existsSync(release);
      rmSync(release, { force: true });
      text(`msg_${n}`, released ? 'released' : 'never released');
    } else {
      text(`msg_${n}`, `echo: ${said}`);
    }
    out.push({ type: 'result', subtype: 'success' });
  }
  (async () => {
    out.push({ type: 'system', subtype: 'init', terminal_slash_commands: ['login'] });
    for await (const message of prompt) {
      note({ call: 'prompt', message });
      await turn(message.message.content);
    }
  })();
  return {
    [Symbol.asyncIterator]: () => out[Symbol.asyncIterator](),
    interrupt: async () => { note({ call: 'interrupt' }); interrupted?.(); },
    supportedCommands: async () => [{ name: 'compact', description: 'Compact the conversation', argumentHint: '[instructions]' },
      { name: 'login', description: 'Sign in' }],
    stopTask: async (id) => note({ call: 'stopTask', id }),
  };
}
