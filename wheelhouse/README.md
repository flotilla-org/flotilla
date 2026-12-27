# Wheelhouse

Wheelhouse is a native application for composing workspaces from tabbed panels and embedded views, derived from the RAD Debugger UI stack. The product target is `wheelhouse`; the original debugger repository remains the reference/oracle at `/Users/robert/dev/raddebugger`.

The [roadmap](docs/roadmap.md) records the current feature order, cross-repo
dependencies, and open reliability work. [Map issue #17](https://github.com/flotilla-org/wheelhouse/issues/17)
holds the broader destination.

The core (`crates/wheelhouse-core` and its C ABI), formerly the separate Andamento
repository, lives in this repo (#440, #454). The
[platform direction](docs/design/platform-direction.md) puts web and TUI frontends
over it beside this native app.

## Features by platform

The native app builds and runs on macOS, Linux and Windows. These features are
limited on some platforms, or covered by CI on only some:

| Feature | macOS | Linux | Windows |
| --- | --- | --- | --- |
| [Web views](#web-views) | yes | no page: Luchs renders on macOS only | no page: Luchs renders on macOS only |
| [Rich Text View](#rich-text-view) | yes | yes | yes |
| [Table View](#table-view) | yes | yes | yes |
| [Overview](#overview) | yes | yes | yes |
| [Subject workspaces and the tool strip](#subject-workspaces-and-the-tool-strip) | yes | yes | yes |
| [Remote crew terminals](#remote-crew-terminals) | yes | yes, not covered by CI | through Tender only, not covered by CI: Cleat's command transport is Unix only |
| [Shared terminal attachments](#remote-crew-terminals) | yes | yes, not covered by CI | yes, not covered by CI |
| [Automation Endpoint](#automation-endpoint) | yes | yes | yes, on a named pipe; its route tests run on macOS and Linux only |
| [Jackstay views](#jackstay-views) | yes | yes | yes |

"Not covered by CI": the code has no platform guard, but the checks run on
macOS only, because the Linux job builds Cleat without a VT engine. Which
diagnostics run on which OS is set in `ci/ui-diagnostics.toml`; check this table
against it when it changes.

## Build

The C application lives in `native/` (`native/src` and its build scripts); the Rust
crates (the sidebar core, its C ABI and the ingress) are the root Cargo workspace in
`crates/`. Builds write to `build/` at the repo root, whichever directory you run them from.

On macOS/Linux:

```sh
bash native/build.sh wheelhouse
```

The default is an unoptimized debug build. For normal use and performance
measurements, build with optimizations enabled in both C and the Rust dependencies:

```sh
bash native/build.sh wheelhouse release
```

[Wheelhouse.app](docs/mac-app.md), for a Mac without a checkout, is built, signed
and zipped by `native/package-mac.sh`.

On Windows:

```bat
native\build wheelhouse
native\run_tests
```

`native/build.bat` builds the tree's Cargo workspace, including `cleat\` and
`jackstay\` (the default `..\cleat` and `..\jackstay` are the tree's own; override with `WHEELHOUSE_CLEAT_DIR` /
`WHEELHOUSE_JACKSTAY_DIR`) and copies their DLLs, including
`ghostty-vt.dll`, next to the executable. Cleat's default `ghostty-vt` feature needs
`tools\prepare-ghostty-vt.ps1` run in the Cleat checkout first. `native\run_tests` runs the
sidebar, scroll-region, preview, tooltip, panel and terminal-glyph diagnostics, each with
throwaway `--user`/`--project` files. Colour emoji come from Segoe UI Emoji; the
terminal-glyph diagnostic fails, naming the missing family, on a host without it.
After `native\build wheelhouse meta`, `python tools/check-generated.py` fails if committed
metagen output is stale.

Windows CI runs `buck2 test //wheelhouse:`: the checks against the built app
(`native_checks.bzl`) and the Python unit tests (`checks.bzl`) are Buck tests; run the same
locally (see `ci/README.md`).

Terminal panes on Windows need Cleat's bundled ConPTY: the inbox ConPTY drops Kitty
graphics. `native/build.bat` runs the Cleat checkout's `tools\prepare-conpty.ps1`, which fetches
and verifies the package pinned in Cleat's `tools\conpty.toml` on first use. It then copies
`conpty.dll`, `OpenConsole.exe` and `conpty-LICENSE.txt` next to `wheelhouse.exe`. Cleat
uses them only from the executable's directory, and only when both binaries are there.
`tools\check-windows-conpty.ps1` opens an in-process pane and checks that it runs under
that `OpenConsole.exe`. Pass `-Expect inbox` to run it with `CLEAT_CONPTY=inbox`, which
forces the inbox fallback. Daemon-backed panes use the files beside `cleat.exe`, and
`cleat inspect` reports the ConPTY each session uses.

The executable is `build/wheelhouse` (`build/wheelhouse.exe` on Windows). Build and diagnostic overrides use the `WHEELHOUSE_` environment-variable prefix.

Internal source names and existing configuration storage still use `uishell`.

The native-build CI workflow builds against the tree's own `cleat/` and `jackstay/`. It builds on macOS and Windows with Ghostty and on Linux with Cleat’s no-VT variant, runs the UI diagnostics and the Jackstay session acceptance on all three, and on Windows checks that committed metagen output is current and that an in-process pane runs under the bundled ConPTY. The Core workflow runs `cargo test` for wheelhouse's packages (and those affected by a change) on Linux, macOS and Windows. On Windows, the tests with known Windows failures are ignored, and each ignore names its issue. Ghostty on Linux is not covered by these jobs. Local builds use the tree's `cleat/` and `jackstay/`, which are the same commit as `wheelhouse/`, so a Cleat change and its Wheelhouse change land in one PR; Cleat builds only while its provider ABI matches the one `native/src/uishell/uishell_terminal_provider.h` requires. A new UI diagnostic goes in `ci/ui-diagnostics.toml`.

## Terminal hyperlinks

Hover explicit OSC 8 links to inspect their destinations. Cmd-click on macOS or
Ctrl-click on Linux/Windows opens HTTP(S) links; Shift-drag retains local text
selection. See [terminal hyperlinks](docs/terminal-hyperlinks.md) for the URI
policy, Cleat requirements, and interactive validation steps.

## Jackstay views

**Open Jackstay Source** opens a video panel with optional keyboard and pointer
input, on Windows, macOS and Linux. Sources are named by Local Endpoint (ADR 0011):
a named pipe on Windows, a Unix socket elsewhere. The consumer session is Jackstay's,
built into the core library behind Wheelhouse's `wh_js_*` facade; builds read
Jackstay's C headers from the tree's `jackstay/` (`../jackstay`;
`WHEELHOUSE_JACKSTAY_DIR` overrides it). See [Jackstay views](docs/design/jackstay-view.md)
for endpoint configuration, focus behaviour and acceptance checks.

## Web views

**Web** in a panel's "+" menu opens a web page tab on a start page; **Open URL**
opens one at an address, and a workspace Slot showing an http(s) URL opens as
one too. Wheelhouse runs [Luchs](https://github.com/flotilla-org/luchs) for each
(`luchs` on `PATH`, or `WHEELHOUSE_LUCHS`), shows what it publishes, and keeps
the page each tab reached. Luchs renders pages on macOS only; elsewhere a tab
says why it couldn't show the page, with Open in browser. See
[Web views](docs/design/web-views.md).

## Rich Text View

A markdown file opens in the Rich Text View (#561): styled, read-only, virtualized,
with selection, Copy (plain text and HTML), find, and tables as embedded Table
Views. **Toggle Markdown Source** switches between it and the file's text. On
Linux a selection is also the PRIMARY selection. CRLF and lone CR line endings
read as LF (#653). A conversation's contract file (`*.events.jsonl`) opens in the
same View, presented as chat through Container Styles (#616); following a growing
one is #617. It works on macOS, Linux and Windows. The design and remaining work
are on the
[Rich Text map #537](https://github.com/flotilla-org/wheelhouse/issues/537).

## Table View

**Open Table** opens a Table View over a canned table (`records`, `huge` or
`live`), and `--table:<name>` opens one at startup. `--table:<link>` opens a
binnacle described table by its link
(`http://host:port/tables/<table>?namespace=<ns>`), live as rows change (#529).
It sorts, selects, finds and scrolls with either scroll bar style (#506, #551,
#585). CI runs `--table_diagnostics` on all three platforms (#650). Viewing Flotilla's tables is
[#577](https://github.com/flotilla-org/wheelhouse/issues/577).

## Overview

The overview shows every open workspace as one scene, in rows or a grid
(`overview_view_mode`), and every switch of workspace is a camera flight through
it (#450). Rows and the grid drag and glide; a grid zooms by pinch on macOS, or
Cmd+scroll (Ctrl+scroll on Linux and Windows). Flights follow the system's
reduce-motion setting on all three platforms. See
[the overview scene](docs/design/overview-scene.md).

Choose **Presentations** in the overview to group workspaces by project,
role, attention or activity. Open the name menu to switch presentations or
return to ordinary workspace rows or grid. **Adjust** changes the nesting
order and layouts. With Adjust open, pick a group heading to edit that
group alone. Save a copy to keep the original.

These controls use Binnacle in the standard native build. The optional
[Prism renderer](crates/prism-overview/README.md) adds spatial layouts.
Without it a spatial presentation keeps its groups in a flat view.

## Subject workspaces and the tool strip

A subject's workspace (a vessel, convoy or project) always opens, without an
opening recipe. Its Slots are drawn through a Slot Host, which shows a placeholder
for each kind of content until it resolves, and arranged by a Workspace Layout
(#416). The Tool Strip, at the Workspace Region's left edge, shows the subject, its
layouts, its views, related workspaces and linked items (#122; **Toggle Tool
Strip** hides it). Nothing here is platform-specific; subjects come from a
provider such as Flotilla. See [subject workspaces](docs/design/subject-workspaces.md).

## Remote crew terminals

A crew session on another host opens as an ordinary Terminal View on its Cleat
session, with no nested `flotilla attach` terminal (#104): through its Tender
Binding where the crew's Cleat is published (#792), a Unix socket or, on Windows,
a named pipe; otherwise over ssh (`cleat proxy`). Turn off **Direct Cleat
Attach** to use the attach command instead. Views of one session share one Cleat
attachment, and sessions on one daemon share one connection (#417). The ssh route
needs Cleat's command transport, which is Unix only: on Windows it shows its
unsupported error. CI runs these checks on macOS only. See [remote terminals](docs/design/remote-terminals.md).

## Automation Endpoint

Every instance listens at its own Automation Endpoint, a Unix socket under the
runtime directory or a named pipe on Windows, and gives its terminals the address
as `WHEELHOUSE_SOCKET` (#565). It serves the Semantic Tree, Caller Context and an
event stream, read-only (#569). Invoking commands is
[#643](https://github.com/flotilla-org/wheelhouse/issues/643) and the Placement
Tree is [#564](https://github.com/flotilla-org/wheelhouse/issues/564). See the
[protocol](docs/protocol/automation-endpoint.md).

`tools/attach-audit.py` checks that every Realised terminal the fleet publishes
attaches (#917). It reads the `terminal_session` rows of each flotillad this
machine follows, starts a throwaway Wheelhouse with a profile of its own (never
the daily driver), opens each terminal's subject through this endpoint and prints
one line per terminal: `ATTACHED` with its size, `STATED` when it didn't attach
for a reason the fleet itself gives, or `FAILED` with the placeholder's wait
state and words. It exits 1 on any `FAILED` or any home it can't read. `--list`
prints only what the fleet publishes and needs no display or build.

## Workspace previews

Overview bounds background terminal starts, snapshot fetches and surface redraws,
retaining completed previews while newer work waits. Small text previews refresh
less frequently and use textures sized to their displayed demand. Selected and
expanding workspaces remain immediate; preview scaling preserves terminal dimensions.
A Jackstay preview takes the latest frame once its surface has drawn the last
one, so it shares the same render admission, preserving the producer's logical
viewport.

These policies are enabled by default. For diagnostics and comparisons, disable
them individually with `--no_preview_render_budget`, `--no_preview_surface_budget`
or `--no_preview_refresh_budget`. See the [preview performance guide](docs/validation/overview-performance.md)
for measurements, reproduction commands and limits.

## Sidebar

The core's tree is the workspace sidebar. Without a producer, it lists local
workspaces under Workspaces, which opens with a New workspace row; live catalog
entries appear when the Dashboard subscribes to Flotilla. Hovering a row shows detach or
close in the margin beside it; hold it for the row's menu. Workspace previews
are available on hover, with the full overview and Reveal in the toolbar.
**Window → Workspace Settings** edits the current workspace's properties,
including its name.
Old saved `sidebar_mode` values no longer select a different sidebar.

Hover cards appear after 300 ms, then swap immediately as you scan rows or
chips. Move into a card to reveal actions and related navigation; click it to
keep it open and give it keyboard focus. Escape dismisses a click-focused card,
while a peek leaves Escape with the focused View. Related items navigate inside
the card with Back; Cmd-click or Ctrl-click opens a second
card. Near is the default placement. User Settings includes **Hover Cards
Outside Sidebar** for the alternate placement. Both states retain live workspace previews. See the
[acceptance notes](docs/hover-card-acceptance.md).

Run `./build/wheelhouse --sidebar_fixture` with temporary user/project files to
show the daily driver's sidebar with the embedded fixture
(`data/sidebar/fixture.jsonl`, a synthetic fleet as flotillad's tables give it,
generated by `crates/wheelhouse-tables/tests/fixture.rs`). Convoy **Example
workspace** opens a primary terminal on the left and Shell/Tools tabs on the
right, split 60/40; session **coder** uses a single terminal; convoy
**Readiness chips** has a change request of every readiness. Each entry creates
or focuses its own workspace. Close it with the toolbar control to make the
example available again. The facts and status in this fixture are examples,
not live git or Flotilla information.

The sidebar core (`crates/wheelhouse-core`), its C ABI (`crates/wheelhouse-ffi`, C ABI 20) and the ingress (`crates/wheelhouse-ingress`) are members of this repo's Cargo workspace, with the lockfile at the root. Their Cargo output goes to `target/` unless `CARGO_TARGET_DIR` (or `WHEELHOUSE_ANDAMENTO_TARGET_DIR`) says otherwise. The build explicitly selects the native Rust target rather than the core's WASM default. The browser binding (`crates/wheelhouse-wasm`) is a member too; the page that uses it is in `web/` (`pnpm install`, then `pnpm dev` to run it or `pnpm test` for its browser test). The multi-terminal resource list lives in `data/sidebar/resources.json`, with the primary first. This is host-side fixture data; dynamic terminal resource discovery and updates are not implemented yet. Fixture inputs live in `data/sidebar/`; the build embeds them into the executable.

On macOS (or Linux with a display), run the native workspace bridge checks with:

```sh
bash tools/run-sidebar-diagnostics.sh
```

These use temporary configuration files and exercise materialisation, focus, closure, failed focus, retry, and restoration. These fixture diagnostics do not exercise pane observations. Live HTTP/UDS ingress has separate producer tests below.

## Scroll region fixture

Run `./build/wheelhouse --scroll_region_fixture` to open a two-axis grid. Its
buttons switch between classic and overlay bars and between large and fitting
content. Drag either thumb, use Shift-wheel for horizontal scrolling, and resize
the view to exercise automatic gutters. Use temporary `--user:<path>` and
`--project:<path>` files to keep fixture tabs out of your usual workspace.

`bash tools/run-scroll-region-diagnostics.sh` builds and checks viewport geometry,
corner clearance, dragging outside the region, and wheel routing with synthetic
UI events. These checks require a graphical session (Xvfb works on Linux).

## Scope

The shell keeps the platform, windowing, renderer, font, UI, config, panel, tab, text, file-stream, and content-cache layers needed for an empty RAD-style window and file-backed text/binary views.

Debugger app targets and local RAD utility/tool build targets have been removed from this tree. Do not reintroduce them as regression gates; use the original RAD Debugger checkout for debugger behavior comparisons.

### Dashboards

One Wheelhouse process opens one Dashboard: its workspaces (with their views
and how they are arranged), sidebar sections (and where they are docked, and
which are closed), groups, pins and order. `--dashboard:<name|path>` names it; without it, the
Dashboard opened last on this device opens, else a new one named `default`. A name
is a directory under `dashboards/` in the platform's config folder
(`${XDG_CONFIG_HOME:-~/.config}/wheelhouse`, `~/Library/Application Support/Wheelhouse`,
`%APPDATA%\Wheelhouse`). Its windows, focus, labels and terminal sessions
within its workspaces, and the sidebar's sizes and collapsed sections, are this
device's own, kept under `presentation/` in
`${XDG_STATE_HOME:-~/.local/state}/wheelhouse`, the same macOS folder, or
`%LOCALAPPDATA%\Wheelhouse`. The user file keeps this device's
fonts, keybindings and theme. An explicit `--user` keeps all of these beside it.
Windows saved in a user file before Dashboards are not imported; they stay in it,
unread, for an older build. See `native/src/uishell/uishell_dashboard.c` for the layout.

### Daily driver (macOS/Linux)

```sh
scripts/run-daily-driver.sh
```

This builds Wheelhouse and the native git watcher, launches its live
sidebar, discovers git worktrees from configured roots and terminal directories, and
subscribes its Dashboard to the local Flotilla daemon (see "Dashboard subscriptions"
below), whose described tables Wheelhouse reads. It uses Wheelhouse's native
`data/sidebar/daily-driver.kdl` template. Projects contain their convoys, and each
convoy shows the change requests and issues it links. A convoy's agent sessions are
in its workspace's agents and strip, not rows; the Sessions section lists the running
ones, and Git has its own section. The project tree is the only sidebar, including when an
older saved `sidebar_mode` value exists.

Use the disclosure arrow to expand a branch. Clicking an entry runs its supplied
recipe in a native terminal workspace, or focuses its existing workspace, including
when it was opened from Attention or an alias such as a one-vessel convoy. The
current workspace has a highlighted row. Tooltips explain each entry's action;
entries without a recipe show information inside the sidebar when clicked. Sections
are docked Views. Single-section sidebar panels show a header with a count and
compact display toggles; merged panels show compact tabs. Drag the header's hover
handle to reorder or merge sections within their owning Controlled Split level.
Fleet sections stay available while child workspaces switch; they cannot be docked
into those workspaces. Sections retain independent scrolling, and their panel boundaries
resize their allocation. Reveal expands a collapsed section to show its workspace.
Closed sections stay closed on restart; restoring them is tracked in #183.
Sections added by a later template are not automatically inserted into an existing
saved arrangement; placement hints and migration remain #162's work.
Display-variable toggles follow the template's persistence
declarations. The native template gives worktrees workspace presence, so the git
producer's shell recipe opens a terminal in its root. It does not use the legacy
grouping tree in Andamento's Zellij template, which native snapshots deliberately
omit.

The launcher asks Wheelhouse for one Flotilla subscription
(`--flotilla_subscription[:<publication>]`), which Wheelhouse adds to the Dashboard
unless it has one:

| Flag | Else | Effect |
|---|---|---|
| `--publication` | `WHEELHOUSE_PUBLICATION` | Subscribes to another host's flotillad, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`. Required on Windows. |
| neither, nor a daemon | | Subscribes to Flotilla's own daemon on this machine. |
| `--daemon` | `FLOTILLA_DAEMON` | Only what the UI's processes inherit. With no publication, the launcher says a daemon over ssh no longer subscribes the Dashboard, and adds no subscription. |

It starts no Flotilla, and doesn't rebuild one; a subject's Attach runs `flotilla`
from its terminal's `PATH`.

```sh
# Git facts only; adds no Flotilla subscription (ones the Dashboard has still connect).
scripts/run-daily-driver.sh --git-only
# Watch several checkouts using existing Wheelhouse and watcher builds.
scripts/run-daily-driver.sh --no-build --repo ~/dev/wheelhouse --repo ~/dev/flotilla
```

Settings persist in `${XDG_CONFIG_HOME:-~/.config}/wheelhouse/daily-driver`, and
the launcher opens the Dashboard `dashboards/daily` there; `--dashboard NAME|DIR` (or
`WHEELHOUSE_DASHBOARD`) opens another. Set `WHEELHOUSE_DAILY_DIR` to use a different profile. Only one launcher may use a
profile at a time. Each launch gets a fresh private socket under `/tmp`, printed as
`WHEELHOUSE_SOCKET` for additional producers and inherited by the app and its terminals.
Closing Wheelhouse or pressing Ctrl-C stops the launcher-owned producers and removes
that runtime directory. The Flotilla daemon follows its normal lifecycle. A producer
exiting unexpectedly stops the daily driver and reports its log path. Logs for active
components in the profile's `logs/` directory are replaced on the next launch; saved
layouts are retained.

`WHEELHOUSE_BIN` selects an existing binary and skips the build. `WHEELHOUSE_SIDEBAR_CONFIG` overrides the KDL
template. `WHEELHOUSE_GIT_WATCHER_BIN` selects an existing watcher and skips its build;
otherwise the launcher builds the native target of the workspace's `wheelhouse-git-watcher`
crate. `--no-build` reuses both binaries, and `--no-git` omits the watcher entirely. The
launcher defaults to debug builds; for release `--no-build` use `WHEELHOUSE_BIN` and
`WHEELHOUSE_GIT_WATCHER_BIN` to select the release binaries. Normal `WHEELHOUSE_CLEAT_*`
build overrides also apply.

`python3 tools/test-native-sidebar.py /path/to/libwheelhouse_ffi.dylib` (or `.so`) checks
the hierarchy, opening capability, and shared Open/Focus identity through the real C
ABI, with the shipped template and the fixture's facts (`data/sidebar/fixture.jsonl`). `crates/wheelhouse-tables` checks the shipped
template with flotillad's tables.

`python3 tools/test-daily-driver.py` checks producer delivery, profile locking, startup
failure, producer failure, restart, the subscription it asks Wheelhouse for, and
process cleanup with controlled UI and watcher processes. Real HTTP/UDS delivery is
covered by `tools/test-ingress.py`, and subscriptions end to end, against binnacle's
fake tables standing in for flotillad, by the behaviour harness
(`tools/test-state-behaviour.py`).

### Daily driver (Windows)

Use CPython 3 (other Python interpreters are unsupported). flotillad doesn't run on
Windows, so the Dashboard subscribes to another host's flotillad through Tender: the
publication of its HTTP front door, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`, as
`tender bindings` lists it. Wheelhouse reads it at its Binding's named pipe; Tender
must run on this machine, paired with that host.

```powershell
# From a Developer PowerShell with the native build dependencies configured:
scripts/run-daily-driver.ps1 --publication tender/<fingerprint>:flotilla/http/<fleet>/<home> --daemon ssh://udder
# Reuse an existing Wheelhouse build:
$env:WHEELHOUSE_BIN = 'C:\dev\wheelhouse\build\wheelhouse.exe'
scripts/run-daily-driver.ps1 --no-build --publication tender/<fingerprint>:flotilla/http/<fleet>/<home>
```

`--publication` overrides `WHEELHOUSE_PUBLICATION`; without either, the Windows
launcher fails before starting Wheelhouse. `--daemon` overrides `FLOTILLA_DAEMON`,
which the UI and its terminals inherit for `flotilla` commands. The default binaries have an `.exe` suffix. Without
`WHEELHOUSE_BIN` or `--no-build`, the launcher runs `native/build.bat wheelhouse`.
The PowerShell entrypoint uses `py -3` to select an interpreter, then runs that
Python executable directly. It falls back to `python` when `py` is absent; set
`WHEELHOUSE_PYTHON_BIN` to select a particular Python executable. Running
`python tools/daily-driver.py` directly supports the same options.

Settings and layouts persist in `%LOCALAPPDATA%\Wheelhouse\daily-driver`;
`WHEELHOUSE_DAILY_DIR` selects a separate profile. A byte-range lock prevents
concurrent launchers from using the same profile. Custom profile directories
retain their existing Windows ACLs. Each launch creates a fresh
`\\.\pipe\wheelhouse-daily-<unique-name>` endpoint. Readiness uses HTTP health
over the pipe with same-user server verification, matching ADR 0011. The app
and its terminals inherit `WHEELHOUSE_SOCKET` for additional producers.

Logs live in the profile's `logs` directory. Closing Wheelhouse or pressing Ctrl-C
stops the launcher-owned process trees. Windows Job Objects also clean up children
if the Python launcher is abruptly terminated. Helper processes do not create visible
console windows. Saved profiles are retained across launches; remote daemons remain
running.

Local git discovery is disabled by default, and `--repo` / `--git-only` are refused
until [#467](https://github.com/flotilla-org/wheelhouse/issues/467) provides the
watcher's named-pipe sink.

`python tools/test-daily-driver-windows.py` checks native pipe readiness, profile
locking, endpoint inheritance and subscription, settings retention, UI closure,
Ctrl-C, abrupt termination and descendant cleanup. These contracts use controlled
processes and a health-only named-pipe server, independently of a fleet or native
Wheelhouse build. Real metadata ingress is covered by `tools/test-ingress.py`.

### Live core facts (Unix)

Launch a separate Wheelhouse instance with a socket in a private directory and a
sidebar KDL template. The listener broadcasts facts to its windows; selection and
collapse remain local to each window. The tree starts without example facts and shows
local workspaces until a producer publishes entries.

```sh
runtime_dir=$(mktemp -d /tmp/wheelhouse.XXXXXX)
./build/wheelhouse --user:"$runtime_dir/user" --project:"$runtime_dir/project" \
  --andamento_socket:"$runtime_dir/facts.sock" \
  --andamento_config:data/sidebar/daily-driver.kdl
```

From another terminal, publish real git facts without Flotilla:

```sh
wheelhouse-git-watcher --transport wheelhouse --socket /path/to/facts.sock --roots /path/to/checkout
```

The transport contract is in [docs/protocol/pm-connect.md](docs/protocol/pm-connect.md).
Clicking an entry runs its supplied recipe in an ordinary Terminal View. A new window
receives a producer's facts on its next periodic reassertion; a subscription gives a
new window what it has given the others.

#### Dashboard subscriptions

A Dashboard lists the providers it subscribes to in `subscriptions.wheelhouse` in its
directory: each has a subscription ID (a UUIDv7, made when it is added), a kind
(`flotilla`) and its daemon endpoint. Every fact a subscription publishes belongs to
it, so two subscriptions reporting the same project show two projects. The
`--andamento_socket` endpoint, which the git watcher and one-off scripts use, is the
host's own `wheelhouse` provider (`local` is the core's, for the sections, groups and
pins it keeps).

With `--andamento_socket`, or in Wheelhouse.app, a subscription to Flotilla's own daemon (`default`) reads
its described tables, which hold the whole fleet, over one connection to its socket
(`FLOTILLA_DAEMON_SOCKET`, else `run/flotilla.sock` in Flotilla's config directory;
`crates/wheelhouse-tables-http/src/route.rs`). A subscription to another host's
flotillad names its Tender publication, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`, and is
read at its Binding's Local Endpoint, a socket in Tender's runtime directory or a
named pipe on Windows; Wheelhouse speaks no ssh. It follows Tender's change feed
(`/v1/events`), and while the Binding isn't following the sidebar's footer says how
it stands: waiting (no Binding yet, no route to its host, its flotillad not answering
Tender, or Tender not answering here) or failed (the publication withdrawn, or no
longer admitting this machine). A subscription an older Dashboard saved with a daemon
reached over ssh starts nothing, and says to subscribe to the host's publication
instead.

What a person does to a row happens in the row's own fleet and needs no default. Start,
rename and attach run `flotilla` with the `--daemon` or `--socket` its subscription reads.
Dismissing a failed convoy needs no `flotilla` here: it asks that fleet for
`convoy.abandon` over the connection the subscription reads its tables on, and the
sidebar's footer says so if the fleet refuses or the convoy is still failed. A picker opened in no project uses the only subscription with projects;
with several it leaves the choice to `flotilla` (`flotilla fleet use`).

Every row of a table the listing
marks as a subject table is an entity named by its subject address: its kind is the
table's, or, where the table names none, its address's last segment's. Rows with
the same subject are one entity, under every row their `parent` keys name, labelled
by the first's `caption` field, with all their `badge` fields on its card and the
first's `state` in `subject.state`. Its Facets, and those of the rows that are its
Facets (an agent's terminal), are its opens: its first command (`flotilla attach`)
is its primary, and each other is a Slot of its workspace; a terminal opens its Cleat
session through its Tender publication (`cleat-binding`). Until the listing and every
table's watch are up, and while their connection is down, the subscription is stale:
its rows stay, marked. When a watch comes back after losing its connection the
listing is read again.

A table flotillad refuses (a 4xx) leaves the subscription stale, and the footer
names it. It is opened again when the listing changes (read again each minute while
a table is refused, and when watches come back), when the Binding follows again, and
by the palette's **Retry Subscriptions**, without removing the subscription or
restarting Wheelhouse.

The command palette's **Add Flotilla Subscription** takes a Tender publication
(`default` for Flotilla's own; an ssh endpoint is refused) and starts reading it;
**Remove Subscription** takes a subscription ID, publication or daemon endpoint, stops
reading it and retracts its facts. Workspaces open on them stay, retained.
`--flotilla_subscription[:<publication>]` adds one at launch unless the Dashboard has
it.

To capture lifecycle bugs, add `--ingress_record` to Wheelhouse or run the daily
driver with `scripts/run-daily-driver.sh --ingress-record`. Recording is off by
default. It writes `logs/ingress.jsonl` beside `ui_thread.uishell_log` in the app
data folder (beside an explicit `--user` file, or in daily-driver settings).
Rotation retains four files of up to 4 MiB each, 16 MiB total. Override with
`--ingress_record_bytes:<bytes>` / `--ingress_record_files:<count>`; launcher
options are `--ingress-record-bytes <bytes>` / `--ingress-record-files <count>`.
Write failures, a full 64-entry writer queue, or a serialized entry larger than
one file permanently disable recording for that listener run, with one warning
while requests continue. Restart the listener to begin a fresh capture.
Reduced retention limits delete existing captures outside the new size/count
bounds on startup; copy any captures you want to keep before reducing limits.
Unix capture files use mode 0600, including retained archives.

`python3 tools/replay-ingress.py <logs/ingress.jsonl...> --library <core shared library>`
replays patches through the shipped sidebar template and reports per-patch
role/convoy fields. Before sharing, run
`python3 tools/replay-ingress.py <logs/ingress.jsonl...> --redact > ingress-redacted.jsonl`
to hash paths, hosts and labels while retaining identities and ingress order.
See the [recording contract](docs/protocol/pm-connect.md#opt-in-ingress-recording-and-replay)
for replay limits and redaction details.

Producers discover terminal directories with `GET /v1/observed/workdirs` on that same
Unix socket. A successful response is `200 application/json` with `Cache-Control:
no-store`:

```json
{"workdirs":[{"workspace_id":42,"view_id":81,"view":"workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/u:1","entity_kind":"worktree","entity_id":"example","cwd":"/saved/root","live_cwd":null}]}
```

Each UI drain takes a fresh snapshot for queued reads (reusing it until an intervening
patch), including unselected views. `cwd` is the saved launch directory; `live_cwd` is
reserved for a provider-reported current directory. Both are nullable, and views with
neither are omitted. Prefer a nonempty `live_cwd`, falling back to `cwd`. The current
Cleat provider API does not report live directories, so Wheelhouse currently returns
null for `live_cwd`. `view` is the View's Automation ID
([docs/protocol/automation-endpoint.md](docs/protocol/automation-endpoint.md)). The numeric
host IDs remain stable only while the workspace/view exists in this process; `view_id` is
deprecated for `view`. Directory matching and focus stay local
to each window; discovery polls union all windows so producers can discover every
repository. The nullable `entity_kind` and `entity_id` carry the persisted producer
identity when the workspace has one. Empty inventory is `{"workdirs":[]}`; multiple
views may have the same directory. There is no cursor or subscription. Poll periodically
(the watcher defaults to five seconds); a full queue, missing observer, invalid UTF-8 in
a host record, or UI response timeout returns 503, which is not an empty inventory.
While Wheelhouse starts, a read waits for its first window.
Invalid paths are never rewritten with replacement characters. The existing `POST
/v1/metadata/patch` behavior is unchanged.

The Rust watcher from [Andamento
#107](https://github.com/flotilla-org/andamento/issues/107) replaces
`tools/andamento-publish.py`. Migration: replace the old Python invocation with
`wheelhouse-git-watcher --transport wheelhouse --socket PATH --roots DIR` (`--roots`
replaces `--repo`). Its repo/worktree facts populate the Git section using `git.repo`
relationships, `git.root`, branch and dirty state. The native `layout="fields"`
presentation measures template fields and removes optional, then low-priority fields as
width shrinks; required branch/dirty fields remain, with normal text elision at very
small widths. Producer medium/short labels come from the shared abbreviation tiers. Live
daily-driver validation with the paired watcher remains pending; automated diagnostics
are isolated.

The build now also produces `wheelhouse_ingress`, a Wheelhouse-owned Rust HTTP adapter
with a small C boundary. The core remains transport-independent. The live sidebar
is opt-in (`--andamento_socket`); on Windows its endpoint is a named pipe (ADR 0011).
Clean application shutdown removes its socket. After a crash, remove the stale socket
before restarting with the same path.

### Moving a live terminal session

The hosting pill in each terminal view shows `in_process` or `daemon:<name@generation>`.
Click **Hand to daemon** or **Adopt**, or run **Hand Terminal to Daemon** / **Adopt Terminal**
from the command palette. The view, selection, session handle, and wake callback stay in place.
Handing off uses the view's `daemon_name` setting, or `default`; start that daemon first.
Failures appear as non-modal notices and leave the prior hosting usable. Windows reports
that transfer is unsupported.

A handed-off session survives Wheelhouse closing. An adopted session leaves its recording
with the daemon, which marks it hosted elsewhere until Wheelhouse releases it or exits;
then `cleat attach` can recreate it from that recording.

### Terminal selection

Shift-drag selects linear terminal text, even when the child application captures
mouse input. Shift-Option-drag on macOS selects a rectangle; on Linux and Windows,
use Shift-Alt-drag. The mode is fixed when the left button goes down and lasts
through release, even if you release the modifiers first. Copy with Cmd-C on macOS
or Ctrl-Shift-C elsewhere; releasing the drag also updates the middle-click
selection buffer.

Rectangles include both endpoint cells and preserve blank cells and trailing
spaces, with one slice per physical screen row, including wrapped lines. A wide
character is copied once when both its cells are inside the rectangle; a clipped
half is copied as a space. Ordinary linear selection still trims trailing spaces.

### Native terminal overrides

Shift-wheel scrolls the Terminal View's **outer displayed document** through
Cleat's viewport API, even when the child captures mouse input. Trackpad pixels
accumulate into rows using the current cell height. A Shift wheel reported on
AppKit's horizontal axis still navigates this outer document vertically. With no outer history or at
a bound, this is a consumed local no-op. In a nested Flotilla attachment, outer
repaint history is not the inner Cleat session's complete history. Plain wheel
keeps Cleat's ordinary application/history routing.

Shift-PageUp/Down also navigates that outer viewport and consumes the matching
key release. Keyboards without page keys can use **Scroll Terminal View Up** /
**Scroll Terminal View Down** (`terminal_scroll_page_up` /
`terminal_scroll_page_down`) in the command palette or configurable bindings;
a Super/Cmd binding with Up/Down remains available while Terminal View is focused.
Use non-text keys for these bindings; ordinary typing remains application input.
The existing page-selection semantic commands also request local navigation.
Plain PageUp/Down continues to reach the child.

Shift-middle-click pastes the selection buffer locally under mouse capture.
Plain middle-click pastes it when the application does not capture the mouse,
and otherwise goes to the application. Press ownership lasts through release,
even outside the canvas or after modifiers/capture change; focus loss cancels
it. Empty selection is a consumed local no-op. Paste remains structured input,
so Cleat applies bracketed-paste mode. Selection and standard clipboard remain
separate: macOS uses its named selection pasteboard; Linux and Windows currently
use Wheelhouse's process-local selection buffer. Linux does not read external
X11 PRIMARY selections, and Windows has no system PRIMARY capability; neither
silently substitutes the standard clipboard. External X11 PRIMARY integration is
tracked in [#150](https://github.com/flotilla-org/wheelhouse/issues/150). This is a forced local Shift
override, with no claim of XTSHIFTESCAPE negotiation.

The headless `--terminal_selection_diagnostics` runner includes capture/ownership
and signed/precise scroll traces. `--scroll_region_diagnostics` checks real UI
event claiming; on macOS it also exercises AppKit wheel events and a real Cleat
PTY's bracketed-paste bytes. Physical native acceptance is recorded separately
using [the acceptance checklist](docs/shift-override-acceptance.md).

`tools/run-sidebar-diagnostics.sh` is a Linux-only release-build runner requiring
a C compiler; use the platform CI diagnostics on macOS and Windows.

## License

Wheelhouse is derived from the [RAD Debugger](https://github.com/EpicGamesExt/raddebugger), Copyright (c) Epic Games Tools, under the MIT license. Much of the RAD-side code it started from was itself Robert Wittams' work, done in his fork before Wheelhouse: the macOS port and fixes, none of which is in Epic's tree.

Each native source file's header says who holds its copyright and under which licence:
- **Robert Wittams only:** dual-licensed under the MIT license ([LICENSE-MIT](LICENSE-MIT)) or the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option.
- **Epic Games Tools, with or without Robert Wittams:** the MIT license.

The Rust crates under `crates/` are Robert Wittams' and dual-licensed in the same way.

Third-party code and assets keep their own licenses:
- `native/src/third_party/stb` is public domain;
- `native/src/third_party/xxHash` is under the BSD 2-Clause License, in its `LICENSE`;
- the bundled fonts are listed in [data/FONTS.md](data/FONTS.md), with the SIL Open Font License in `data/OFL.txt`.
