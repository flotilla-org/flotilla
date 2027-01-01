# The picker

What `+` opens: a workspace whose one view chooses what to start in it. The
sketches beside this page show its layout and behaviour; open them in a
browser and click. The names, machines and percentages in them are made up.
The same view is a part of [Home](../home.md): beside other views it stays after a
start, and what it starts opens in a workspace of its own once flotilla
publishes it.

| Sketch | Shows |
|---|---|
| `start-and-chrome.html` | The first screen, and what each workspace shows around it |
| `value-sources.html` | Where each value comes from, and a start that would be refused |
| `clashing-choices.html` | Choices that do not go together |
| `picked-or-default.html` | A pick set apart from a default, the harness that follows the model, and menus over the page. Its defaults that change as you type, and its table of machines and prices, are not built |

To draw every state of the built page over canned answers, light and dark, at
a narrow and a wide pane:

```bash
./build/wheelhouse --picker_page_diagnostics --picker_page_screenshots:DIR
```

## Who knows what

Flotilla knows what can be started and what a start would use. The picker
asks it with `flotilla convoy preview --json` and the person's choices as the
flags a start takes, and shows the answer: the workflows as tiles, with their
names, help and prompts; each value with its source and its odds; the options
of each, with why one is refused or clashes; and what a start would be refused
for. Wheelhouse knows none of this itself. A workflow given a `start` block
is a tile the next time a picker asks.

Terminal and Empty workspace are Wheelhouse's own, and need no answer.

| Part | Where |
|---|---|
| What is chosen, asked, remembered and shown | `wheelhouse-core`, `picker.rs` and `picker/` |
| Running `flotilla`, and the C ABI | `wheelhouse-ffi`, `picker.rs` |
| The page, and the workspace it is in | `native/src/uishell/uishell_picker.c`, on the [page parts](../page-parts.md) |

## Values

- Only the person's choices are sent, so only those restrict the others; a
  value flotilla picks moves by itself. The person's are heavier, in the text's
  colour, here and under the message box. Its row says "your pick", or "from
  last time", and has its Undo. All others are in the secondary grey, and say why they are what they are.
- Under the message box are the project and the model of each agent, whatever
  is chosen, the model right after the project. A model that is not set says so
  there.
- A model picked with no harness brings the harness that goes with it, which
  flotilla names in the model's option. It is sent with the model, so the start
  uses the one shown. It is no pick: it has no Undo, changes with the model, and
  the models it does not run are not said to clash. It is not remembered:
  the next picker has it from the model again.
- A draw shows as "Usually codex", or "Either main or second" when none is
  likelier, until the start settles it.
- One preview runs at a time. While an answer is due, each value stays as it
  was, dimmed. When flotilla cannot be reached, a value the person did not
  choose shows as "…", but for the project, which no answer changes.
- A menu lies over the page. What a choice changed, and what a start would be
  refused for, are said under the options, so nothing moves for them.
- For an open row the person chose, the picker also asks for a preview without
  that choice, which is what Undo says it goes back to; and likewise for a
  refused choice, which is what its fix offers.
- Choosing an option that clashes drops the choices it clashes with. The line
  that says so has the Undo that restores them.
- An option flotilla refuses whatever else is chosen, such as a machine with
  no room, stays listed with its reason and cannot be chosen. One remembered
  from last time can still be held, and is then what the start is refused for.
- An option no draw settles on, such as a model the fleet's weights give
  nothing, says so and can be chosen.
- A refusal is flotilla's one line. What stands behind it, such as each
  machine's own reason, shows under it once "Why?" is pressed.

## Starting

Start is ready when there is a message and flotilla would take the start.
`flotilla convoy start` runs with the same flags and the message as its
instruction. The workspace `+` opened becomes what was started: from Start on it
is that convoy's, with the same identity and place, and takes its title. The
choices are remembered for that project and workflow, all but the title. A start
flotilla refuses gives the picker back with the reason.

- **While it starts**, the page shows the message and, under it, what is
  happening and on which machine. Both come from the convoy's own row (its
  phase, readiness and host), read afresh each time: Wheelhouse keeps no state of
  a start.
- **Once an agent is up**, when flotilla lists a live session of the convoy, the
  workspace shows what any workspace of a convoy does.
- **If it fails**, the page and the row say so, with flotilla's reason, until the
  person acts. It is never among the ended, nor closed by itself. A failure that
  was not watched, such as one before Wheelhouse last started, is read by the
  convoy's address. Where flotilla answers and has no word of it, the
  page says that it has ended and that flotilla didn't say how. Where flotilla
  couldn't be asked, as when the connection drops, that is no answer: it is
  still starting, and is asked about again once its fleet is back.
- **Try again** makes the same start, under a new name, in the same workspace.
  **Change something first** gives the picker back with the message and choices
  as they were. The attempt before is flotilla's to remember; the inbox has its
  message.

The message and choices are in the workspace's record (`started`) from Start
until an agent is up, so that both work after a restart, and are then deleted.

A picker left without starting anything closes. What was typed in its message
box waits for the window's next picker.
