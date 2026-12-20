# TCC prototype for the Wheelhouse suite

The experiment flotilla-org/flotilla#4989 asks for before Wheelhouse.app carries
`flotilla`, `tender`, `cleat` and `flotillad`: when a LaunchAgent that the app
registers with `SMAppService` touches a protected location, whose grant does
macOS consult, the agent's own signature or the app's? The answer decides
whether an agent that needs a wider grant than Wheelhouse (flotillad with Full
Disk Access, say) can live inside Wheelhouse.app or needs a bundle of its own.

`TCCProbe.app` is a throwaway stand-in for the suite. It is not shipped.

## What is in the bundle

| Path in `TCCProbe.app` | Signing identifier | Stands in for |
| --- | --- | --- |
| `Contents/MacOS/TCCProbe` (the app) | `work.flotilla.tccprobe` | Wheelhouse |
| `Contents/MacOS/probe-agent` | `work.flotilla.tccprobe.agent` | Tender or flotillad as a bare agent binary in the app |
| `Contents/MacOS/probe-child` | `work.flotilla.tccprobe.child` | `cleat` or a tool flotillad spawns |
| `Contents/Helpers/TCCProbeAgent.app` | `work.flotilla.tccprobe.helper` | an agent with a small bundle of its own |

Three LaunchAgents sit in `Contents/Library/LaunchAgents`, each with
`BundleProgram` and `AssociatedBundleIdentifiers` = `work.flotilla.tccprobe`:

- **A**: `probe-agent` in the app's `MacOS` directory.
- **B**: `probe-agent` inside the nested helper bundle.
- **D**: as A, and each run also forks `probe-child`, a separately signed binary.

Each run (at load, then every 60 seconds) lists `~/Documents`, `~/Desktop`,
`~/Downloads` (Files and Folders), `~/Library/Mail` and opens
`~/Library/Safari/Bookmarks.plist` (Full Disk Access), and `$TCCPROBE_VOLUME` if
set. It appends to `~/Library/Logs/tccprobe/<variant>.log` the result of each,
its own path, its parent, and its **responsible process** (the process TCC
attributes the access to), read through libsystem's
`responsibility_get_pid_responsible_for_pid`.

`probe-agent --stdout` runs one pass in the foreground; from a terminal it is
variant **C** (a command-line tool symlinked from `~/.local/bin`).

## Build and sign (comte)

```sh
./build.sh --identity "Developer ID Application: <name> (973L4GV58R)" \
           --notary-profile <notarytool keychain profile>
```

It builds with `swiftc` and `clang`, signs inside out with hardened runtime and
a timestamp, prints each designated requirement, and with `--notary-profile`
notarizes, staples and checks the result with `spctl`. It refuses ad-hoc
signing. The identity is a keychain name; the key stays in comte's keychain.

## Protocol

Use a fresh macOS user account (the acceptance criterion's "clean Mac
account"), on macOS 14 or later; note the exact version. Between steps, restart
an agent with `launchctl kickstart -k gui/$(id -u)/work.flotilla.tccprobe.agent-<x>`
and read its log.

1. **Gatekeeper.** Download `TCCProbe.zip` through a browser (so it is
   quarantined), unzip, move to `/Applications`, open it. Record any dialog.
2. **Register.** `/Applications/TCCProbe.app/Contents/MacOS/TCCProbe register A B D`.
   Record the Login Items notification and how System Settings → General →
   Login Items → Allow in the Background lists the three agents (one entry
   "TCCProbe" or several; which name and icon).
3. **No grants.** Read the first log pass of each agent. Record every prompt
   that appeared and the name it gave ("TCCProbe", "probe-agent",
   "TCCProbe Agent"). Answer **Don't Allow** to all, so nothing is granted yet.
4. **Files and Folders prompts.** `tccutil reset SystemPolicyDocumentsFolder work.flotilla.tccprobe`
   (and `.agent`, `.helper`, `.child`), restart A alone, and **Allow** its
   Documents prompt. Restart B and D: do they reach `~/Documents` without a
   prompt? Then the grant is the app's, shared by every agent it registers.
5. **Full Disk Access to the app only.** Add `/Applications/TCCProbe.app` in
   Privacy & Security → Full Disk Access. Restart A, B, D. Record which reach
   `~/Library/Mail`.
6. **Full Disk Access to an agent only.** Remove the app; add
   `Contents/MacOS/probe-agent` (⌘⇧G into the bundle), restart A, B, D.
   Repeat with `Contents/Helpers/TCCProbeAgent.app`. Record which reach
   `~/Library/Mail`, and whether System Settings accepts the inner path at all.
7. **Command-line tool.** `ln -s /Applications/TCCProbe.app/Contents/MacOS/probe-agent ~/.local/bin/probe`,
   then `TCCPROBE_VARIANT=C probe --stdout` in Terminal. Record the responsible
   process and the prompt name.
8. **Update in place.** Rebuild with the same identity (new cdhash, same
   identifiers), replace `/Applications/TCCProbe.app` whole while the agents
   are registered, restart them. Record whether the grants and the Login Items
   approval survive, and whether the agents need re-registering.
9. **Unregister.** `TCCProbe unregister A B D`; confirm the Login Items entries go.

Collect `~/Library/Logs/tccprobe/*.log` and, from a terminal with Full Disk
Access:

```sh
sqlite3 ~/Library/Application\ Support/com.apple.TCC/TCC.db \
  "select service, client, client_type, auth_value from access where client like 'work.flotilla.%'"
sudo sqlite3 /Library/Application\ Support/com.apple.TCC/TCC.db \
  "select service, client, client_type, auth_value from access where client like 'work.flotilla.%'"
```

## Record sheet

| Step | A (agent in app) | B (helper bundle) | C (CLI in Terminal) | D child |
| --- | --- | --- | --- | --- |
| responsible process | | | | |
| prompt name (3) | | | | |
| Documents after app-level Allow (4) | | | | |
| Mail with FDA on app (5) | | | | |
| Mail with FDA on agent (6) | | | | |
| grants after update (8) | | | | |

Login Items listing (2): Gatekeeper (1): macOS version:
