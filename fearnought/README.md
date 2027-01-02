# fearnought

Fearnought was the heavy woollen cloth sailors' coats were made from: the gear that let a crew work in any weather. This repo equips agent harnesses (Claude Code, the Claude Agent SDK, Codex and others) so that any surface can watch and talk to them: Wheelhouse, Flotilla, a script.

It holds:

- **The Agent View protocol:** the conversation event contract (`conversation-events`) and its client (`fearnought-client`).
- **Rich Text** (`rich-text`): conversations and Markdown as one tree of Blocks with changes, folding, find, selection and a scrolled window, for any frontend to draw; and `surface`, the A2UI forms its questions are answered through.
- **The web package** ([web/](web/README.md)): a conversation as page elements for any web page, over `fearnought-wasm`, Rich Text's binding for browsers.
- **The terminal client** (`fearnought-tui`): a conversation as a ratatui component, and the program round it that `fearnought open` runs.
- **The server** (`fearnought`): one server per account or vessel. It holds many conversations from many feeders, keyed by thread id, and serves them on a Local Endpoint. Redirecting history it no longer keeps to wherever that history was offloaded comes later.
- **Feeders:** one process per harness, in whatever language its SDK needs. A feeder writes contract events as JSON lines on stdout and reads input and controls on stdin; [docs/feeders.md](docs/feeders.md) is the interface. Translators, which turn a harness's native session log into contract events, are watch-only feeders.

No harness is reached in only one way. Several routes (SDK, TUI, app-server, followed logs) can serve the same conversation, together or one after another.

Decisions so far: [placement](https://github.com/flotilla-org/wheelhouse/issues/733) and [transport across machines (Tender)](https://github.com/flotilla-org/flotilla/issues/3995#issuecomment-6953784738).

## The server

`fearnought serve --socket PATH` serves conversations on PATH and starts nothing on its own. Its feeders are those given with `--feeder 'COMMAND LINE'`, and those added later over the control socket that `--control-socket PATH` names.

Each socket is its owner's alone. The one for conversations is what is shared, as Flotilla does through Tender, so that others can read and join them; it answers 404 to everything below. The control socket is for the program that runs the server and is never published. Without one, nothing can add, list or stop a feeder.

On the control socket, `POST /feeders` takes `argv` or `command`, an optional `cwd`, and an optional `env`: variables added to the server's environment for that feeder only, so one server can serve feeders with their own credentials, and an optional `until` (`"declared"`: reply once the feeder has declared a thread, or has exited). `GET /feeders` lists each feeder's state and the threads it has declared. `DELETE /feeders/{id}` stops one, leaving its threads served read-only. See [docs/feeders.md](docs/feeders.md).

## Reading and driving a conversation

The other commands work on a conversation from a terminal, for a person or for an agent that supervises another:

| Command | What it does |
|---|---|
| `list [TARGET]` | each conversation's status, crew and its convoy's name, title and what it waits on |
| `read TARGET` | the newest 20 items, long tool output cut in the middle; the last line names the command for the page before |
| `open [TARGET]` | the conversation on a full screen, to read and drive; without a target, picks from what `list` shows |
| `follow TARGET` | the same, then what comes, live; `--until MOMENT` ends it |
| `wait TARGET` | nothing until it is idle, needs input or has failed; `--for MOMENT` picks |
| `send TARGET MESSAGE` | a message (`-` reads it from stdin), `--queue` or `--steer`; `--wait` then waits for what comes of it |
| `stop TARGET` | stops the turn |
| `answer TARGET ANSWER...` | answers the required fields of the approval or question it waits on, in order, and any optional ones after them; `--dismiss`es it |

A target is a crew's address (`flotilla/convoy-12#345/work/coder`, or a part of it that names one crew), its convoy as `flotilla convoy` takes it (`NAME@PROJECT`, or `NAME` where that is one crew's), or the path of a server's socket, with `--thread` where a server has several conversations. By address, the commands ask the host's `flotillad` which Tender publication serves the crew, so they need a shell on a host of the fleet: a vessel may not list the fleet.

`open`, `read`, `follow` and `wait` also take a crew that has finished, a terminal's or a feeder's, where none of that name runs: flotillad has its conversation ([Conversations](../flotilla/docs/conversations.md)). `follow` and `wait` then return at its end, and nothing can be sent. Once its convoy is over too, name it by the convoy's record or the session's address. `list` names the running ones.

`wait`, `follow --until` and `send --wait` exit with 0 when the conversation is idle, 3 when it needs input, 4 when it failed and 5 when `--timeout` passed. While its server is gone they go on waiting, and say so on stderr, so give an unattended one a `--timeout`. In every command, 1 means it couldn't be done and 2 that the command line is wrong. `--json` prints the contract's own events as JSON Lines, uncut.

```sh
fearnought send "$crew" 'Run the tests and fix what fails' --wait --timeout 1800
case $? in
  0) fearnought read "$crew" --items 1 ;;
  3) echo 'it asks for a decision, above; whoever makes it runs the "answer:" line' >&2; exit 3 ;;
  *) exit 1 ;;
esac
```

### On a full screen

`fearnought open` offers only what the conversation's harness does: a key for something it lacks says so.

| Key | Does |
|---|---|
| Enter | sends; steers a running turn where that is offered |
| Alt+Enter | queues behind the running turn |
| Shift+Enter, Ctrl+J | a new line; Shift+Enter needs a terminal with the Kitty keyboard protocol |
| Up, Down in an empty composer | earlier prompts |
| Ctrl+R | takes back the newest queued prompt |
| Tab, Shift+Tab | move between the composer, an open question and the conversation |
| PgUp, PgDn, wheel | scroll; in the conversation, arrows move by block, Home and End go to its ends and Enter folds |
| Ctrl+F | finds; Enter and Up go to earlier matches, Down to later ones |
| Ctrl+T | the checklist, tasks and subagents; Enter opens a subagent, Backspace returns |
| Esc | closes what is open, else goes back to the composer, else stops the turn |
| Ctrl+C, Ctrl+D | clear the composer; when it is empty, leave, which never stops the agent |

A prompt sent while a question is open waits behind it, and typing never answers one: go to it with Tab, move with the arrows, and choose with Enter. The screen reports what the conversation is doing to the terminal it runs in with OSC 7501, which Cleat and Wheelhouse show.

### Waiting and answering

When a conversation needs input, `wait`, `follow` and `send --wait` print what it asks, in full, and an `answer:` line that names the request by its id. Read what is asked before answering, and answer with that `--id`: it is refused once someone else has answered, where an `answer` without it goes to whatever is open by then.

`answer` takes one argument for each thing asked, in the order shown. Only required fields must be answered: fields marked `(optional)` may be left out, and a field left out is left out of what is sent, not sent empty. If nothing in the question is required, give at least one answer; more answers than there are fields is refused.

`wait` answers for where the conversation stands now. Run just after a separate `send`, it can still find the turn before: Codex, for one, takes a message before it starts the turn, and until then the conversation reads as idle. Use `send --wait`, which waits for the message itself.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
