# Tender.app

Tender on a Mac: a small headless bundle, one per account, that runs the
[`tender`](../../../crates/tender) daemon as an `SMAppService` LaunchAgent.
Wheelhouse.app and Porthole.app each need Tender. Whichever one finds it
missing, or older than its minimum, installs it (flotilla-org/flotilla#4989).
Tender.app follows its own channel.

```text
Tender.app/Contents/
├── Info.plist                    work.flotilla.tender, LSUIElement
├── MacOS/tenderctl               registers the agent (Sources/)
├── MacOS/tender                  the daemon, signed as work.flotilla.tender.daemon
└── Library/LaunchAgents/
    └── work.flotilla.tender.plist   BundleProgram Contents/MacOS/tender, `serve`
```

The launcher is `tenderctl`, not `Tender`: `MacOS/Tender` and `MacOS/tender`
would be one file on a case-insensitive volume, which is a Mac's default.

Login Items lists the agent under Tender. Opening Tender.app from Finder registers
the agent. Wheelhouse and Porthole run the same program with a verb:

| `Contents/MacOS/tenderctl …` | Does | Exit |
| --- | --- | --- |
| `register` (the default) | Registers the agent. If the person still has to approve it, opens Login Items. | 0 enabled, 2 waiting for approval, 3 fleet-install's agent present |
| `register --adopt` | First retires fleet-install's `~/Library/LaunchAgents/work.flotilla.tender.plist`, which holds the same label | as above |
| `register --replace` | Unregisters, waits for launchd to stop the job, then registers again. For use after the bundle was replaced. | as above |
| `unregister` | Stops the agent and removes it from Login Items | 0 |
| `status` | Prints the agent's state, and fleet-install's agent if present | 0 |
| `install-command-line-tools` | Links `~/.local/bin/tender` to `Contents/MacOS/tender`. Repoints an existing link; never replaces a file. | 0, 1 refused |

Usage errors exit 64.

## Why it is shaped this way

- **The agent's executable is in `Contents/MacOS`** and its plist in
  `Contents/Library/LaunchAgents`. A plist naming a helper in `Contents/Helpers`
  fails its code-signing check (developer.apple.com/forums/thread/768592).
- **Signing identifiers never change.** launchd checks an updated executable
  against the designated requirement it registered with, and a changed
  identifier stops the job after an update
  (developer.apple.com/forums/thread/795022).
- **`--replace` after an update.** `SMAppService.h` says to register a service
  again when its plist or executable changed, unregistering first, and that
  registering is safe once the unregister has completed.
- **fleet-install's agent is retired before registering, never beside it.**
  Moving a LaunchAgent between owners goes: the old owner unregisters, then the
  new owner registers (Quinn, developer.apple.com/forums/thread/862994). Plain
  `register` refuses while fleet-install's plist is there, so a fleet host's
  Tender is never doubled. `--adopt` is the hand-over.
- **Grants.** A Full Disk Access grant on an app covers an agent the app
  registers from its own `Contents/MacOS`. A binary inside a bundle can't be
  granted on its own. Robert tested this on comte on 2026-12-20 (#4989). Tender
  asks for no file grants.

## Build

```sh
rigging/apps/macos/Tender/build.sh [--out DIR] [--bundle-version N] [--daemon FILE] [--identity NAME | --adhoc]
```

The script builds `tender` with Cargo (`--release --locked`) and `tenderctl` with
SwiftPM (`--daemon` gives it a `tender` built already), assembles `Tender.app` (by default under the tree's `target/release/`),
and signs it inside out with hardened runtime and a timestamp. Without a signing
option the bundle is left unsigned, for central signing. `--adhoc` exists only
for CI's structural check. `CFBundleVersion` is `--bundle-version` (default 1);
Wheelhouse and Porthole compare it with their minimum.

Signing and notarizing for other people's Macs is Developer ID plus notarization
on comte (#4989). Until comte has a notarytool profile, notarize by hand on kiwi,
whose login keychain holds `raddbg-notary`:

```sh
ditto -c -k --keepParent Tender.app Tender.zip
xcrun notarytool submit Tender.zip --keychain-profile raddbg-notary --wait
xcrun stapler staple Tender.app
spctl --assess --type execute --verbose=4 Tender.app
```

No automation depends on kiwi.

## Test

```sh
swift test --package-path rigging/apps/macos/Tender
```

The tests drive the program's logic against a stand-in for SMAppService and
launchd, and run the `~/.local/bin` link step against real files in a temporary
home. rigging's macOS CI job runs them, then builds the bundle with `--adhoc`
and checks its layout and seal.

On a Mac, the end-to-end check is:

```sh
open Tender.app              # approve the Login Items prompt
Tender.app/Contents/MacOS/tenderctl install-command-line-tools
tender identity
```
