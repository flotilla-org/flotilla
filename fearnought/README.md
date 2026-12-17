# fearnought

Fearnought was the heavy woollen cloth sailors' coats were made from: the gear that let a crew work in any weather. This repo equips agent harnesses (Claude Code, the Claude Agent SDK, Codex and others) so that any surface can watch and talk to them: Wheelhouse, Flotilla, a script.

It holds:

- **The Agent View protocol:** the conversation event contract (`conversation-events`) and its client (`fearnought-client`).
- **The server** (`fearnought`): one server per account or vessel. It holds many conversations from many feeders, keyed by thread id, and serves them on a Local Endpoint. Redirecting history it no longer keeps to wherever that history was offloaded comes later.
- **Feeders:** one process per harness, in whatever language its SDK needs. A feeder writes contract events as JSON lines on stdout and reads input and controls on stdin; [docs/feeders.md](docs/feeders.md) is the interface. Translators, which turn a harness's native session log into contract events, are watch-only feeders.

No harness is reached in only one way. Several routes (SDK, TUI, app-server, followed logs) can serve the same conversation, together or one after another.

Decisions so far: [placement](https://github.com/flotilla-org/wheelhouse/issues/733) and [transport across machines (Tender)](https://github.com/flotilla-org/flotilla/issues/3995#issuecomment-6953784738).

## The server

`fearnought serve --socket PATH` starts nothing on its own. Feeders are added with `--feeder 'COMMAND LINE'` or `POST /feeders`, which takes `argv` or `command`, an optional `cwd`, and an optional `env`: variables added to the server's environment for that feeder only, so one server can serve feeders with their own credentials, and an optional `until` (`"declared"`: reply once the feeder has declared a thread, or has exited). `GET /feeders` lists each feeder's state and the threads it has declared. `DELETE /feeders/{id}` stops one, leaving its threads served read-only. See [docs/feeders.md](docs/feeders.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
