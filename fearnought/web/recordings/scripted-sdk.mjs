// A scripted stand-in for the Claude Agent SDK, for record.mjs: a synthetic
// session with Markdown, reasoning, tools and questions, streamed as the SDK
// streams them.
const LAYOUT = `The parser is in **two stages**, and each has its own tests.

## How a line is read

1. The *tokeniser* cuts the line into words. It keeps quotes and escapes.
2. The builder turns the words into a tree, and reports the first error with its place:
   - an unknown command, with the nearest name
   - a missing argument
   - anything left over at the end

> [!NOTE]
> The tokeniser never fails: an unclosed quote runs to the end of the line, and the builder reports it.

The builder's entry point is short:

\`\`\`rust
/// Reads one line, or says where it went wrong.
pub fn parse(line: &str) -> Result<Command, ParseError> {
    let words = tokenise(line);
    let mut builder = Builder::new(&words);
    let command = builder.command()?;
    builder.end()?;
    Ok(command)
}
\`\`\`

| Stage | File | Tests | Time per line |
|:--|:--|--:|--:|
| Tokeniser | \`src/tokenise.rs\` | 41 | 0.4 µs |
| Builder | \`src/builder.rs\` | 28 | 1.1 µs |
| Errors | \`src/error.rs\` | 12 | – |

What is left to do:

- [x] Report the column of an error
- [ ] Suggest the nearest command, see [the edit distance](https://example.com/edit-distance)
- [ ] Read a script from [src/script.rs](src/script.rs)
`;

const DIFF = {
  file: '/home/user/demo/src/error.rs',
  old: '    write!(f, "unknown command {name}")',
  new: '    write!(f, "unknown command {name}")?;\n    if let Some(near) = nearest(name) {\n        write!(f, ", did you mean {near}?")?;\n    }\n    Ok(())',
};

/** \`text\` cut as a model streams it: a word or two at a time. */
const pieces = (text) => text.match(/\s*\S+\s*\S{0,6}/g) ?? [];

export async function getSessionInfo() {
  return { cwd: '/home/user/demo' };
}

export async function listSessions({ dir }) {
  return [{ sessionId: 'synthetic', summary: 'The parser', cwd: dir }];
}

export function query({ prompt, options }) {
  const items = [];
  let wake = null;
  const push = (item) => { items.push(item); wake?.(); };
  const drained = async () => { while (items.length) await new Promise((resolve) => setTimeout(resolve, 1)); };
  const stream = (event) => push({ type: 'stream_event', event });
  let message = 0;
  let call = 0;
  const say = (blocks) => {
    const id = `msg_${++message}`;
    stream({ type: 'message_start', message: { id } });
    blocks.forEach(({ thinking, text }, index) => {
      stream({ type: 'content_block_start', index, content_block: { type: thinking ? 'thinking' : 'text' } });
      for (const piece of pieces(thinking ?? text)) {
        stream({ type: 'content_block_delta', index, delta: thinking ? { type: 'thinking_delta', thinking: piece } : { type: 'text_delta', text: piece } });
      }
      stream({ type: 'content_block_stop', index });
    });
    push({ type: 'assistant', message: { id, content: blocks.map((b) => (b.thinking ? { type: 'thinking', thinking: b.thinking } : { type: 'text', text: b.text })) } });
  };
  const start = (name, input) => {
    const id = `toolu_${++call}`;
    stream({ type: 'message_start', message: { id: `msg_${++message}` } });
    stream({ type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id, name } });
    stream({ type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify(input) } });
    stream({ type: 'content_block_stop', index: 0 });
    return id;
  };
  const result = (id, content, more = {}, is_error = false) =>
    push({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: id, content, is_error }] }, tool_use_result: more });

  const turns = {
    async layout() {
      say([
        { thinking: 'They want an overview. Read the two stages first, then describe how a line goes through them.' },
        { text: 'I\'ll read both stages first.' },
      ]);
      result(start('Read', { file_path: '/home/user/demo/src/tokenise.rs' }), '1\tpub fn tokenise(line: &str) -> Vec<Word> {\n2\t    Words::new(line).collect()\n3\t}\n');
      result(start('Read', { file_path: '/home/user/demo/src/builder.rs' }), '1\tpub struct Builder<\'a> {\n2\t    words: &\'a [Word],\n3\t}\n');
      result(start('Bash', { command: 'cargo test --quiet', description: 'Run the tests' }),
        '\u001b[32mtest result: ok\u001b[0m. 81 passed; 0 failed\n\u001b[33mwarning\u001b[0m: unused import: `std::fmt`\n');
      say([{ text: LAYOUT }]);
    },
    async question() {
      say([{ text: 'Two things are yours to decide before I add the suggestion.' }]);
      const input = { questions: [
        { header: 'Distance', question: 'How far may a suggestion be from what was typed?', multiSelect: false, options: [
          { label: 'One letter', description: 'Only slips such as `biuld`' },
          { label: 'Two letters', description: 'Catches more, and is wrong more often' },
        ] },
        { header: 'Where', question: 'Where should suggestions show?', multiSelect: true, options: [
          { label: 'Commands', description: 'After an unknown command' },
          { label: 'Flags', description: 'After an unknown flag' },
        ] },
      ] };
      const asked = start('AskUserQuestion', input);
      await drained();
      const given = await options.canUseTool('AskUserQuestion', input, { toolUseID: asked });
      result(asked, given.behavior === 'allow' ? 'The user answered.' : given.message, {}, given.behavior !== 'allow');
      result(start('Edit', { file_path: DIFF.file, old_string: DIFF.old, new_string: DIFF.new }), 'The file has been updated.', {
        filePath: DIFF.file, structuredPatch: [{ oldStart: 12, oldLines: 3, newStart: 12, newLines: 7, lines: [
          ' impl Display for ParseError {', `-${DIFF.old}`, ...DIFF.new.split('\n').map((l) => `+${l}`), ' }'] }] });
      const test = start('Bash', { command: 'cargo test error', description: 'Test the errors' });
      await drained();
      const allowed = await options.canUseTool('Bash', { command: 'cargo test error' }, { toolUseID: test, title: 'Run cargo test error?' });
      if (allowed.behavior === 'allow') result(test, 'test result: ok. 14 passed; 0 failed\n');
      else result(test, allowed.message, {}, true);
      say([{ text: 'Done: `biuld` now answers **unknown command biuld, did you mean build?**' }]);
    },
  };

  (async () => {
    push({ type: 'system', subtype: 'init', terminal_slash_commands: [] });
    for await (const said of prompt) {
      await turns[said.message.content.startsWith('How') ? 'layout' : 'question']();
      push({ type: 'result', subtype: 'success' });
    }
  })();
  return {
    async *[Symbol.asyncIterator]() {
      for (;;) {
        while (items.length) yield items.shift();
        await new Promise((resolve) => { wake = resolve; });
      }
    },
    interrupt: async () => {},
    supportedCommands: async () => [],
    stopTask: async () => {},
  };
}
