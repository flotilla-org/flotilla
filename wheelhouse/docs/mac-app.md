# Wheelhouse.app

Wheelhouse as one download for a Mac with no checkout, no flotillad and no
developer tools (flotilla-org/flotilla#4989). It connects to a fleet whose
flotillad runs on another machine, through [Tender](../../rigging/apps/macos/Tender/README.md).
It has no updates of its own yet: installing a newer one replaces it.

## What is in it

```text
Wheelhouse.app/Contents/
├── Info.plist                  work.flotilla.wheelhouse; the oldest Tender it works with
├── MacOS/wheelhouse            the app: Cleat, Jackstay and the Rust crates linked in
├── MacOS/flotilla              what its terminals and the + entry run
├── MacOS/flotilla-table,       `flotilla` runs these for `flotilla table`, `tui` and `mcp`,
│   flotilla-tui, flotilla-mcp    and looks for them beside itself
├── MacOS/cleat                 what `flotilla attach` views a terminal with
└── Resources/Tender.app.zip    the Tender it installs
```

`//wheelhouse:Wheelhouse.app` (`targets.bzl`) defines all of it but Tender, which
`native/package-mac.sh` adds. The sidebar's configuration, the fonts and the
shaders are inside the executable, so there are no data files. A Tender.app inside
Wheelhouse.app would be a second copy of its agent for launchd to find, which
Apple says to avoid (developer.apple.com/forums/thread/862994); hence an archive.

A Wheelhouse without the archive beside it, such as a build run from the
checkout, sets nothing up and takes the launcher's flags as before.

## What it does when it opens

`crates/wheelhouse-suite` does the work, `crates/wheelhouse-ffi/src/suite.rs` is
its C ABI and `native/src/uishell/uishell_suite.c` the host's side.

1. **Fills in what Finder leaves out.** `PATH` gets the bundle's programs and Tender's first, the
   working directory is the home directory rather than `/`, and `LANG` is UTF-8
   if no locale is set. The sidebar is live without `--andamento_socket`, with the
   configuration built in and the default endpoint. No git watcher runs: `git` on
   a Mac without developer tools is a prompt to install them.
2. **Installs Tender** into `~/Applications` when there is none, or one older than
   `WheelhouseTenderMinimumVersion`, and registers it with `tenderctl`. A newer one
   is left alone. Where fleet-install already runs Tender, it installs nothing.
   When macOS wants the person's approval, the app says where to give it and goes
   on once it has it.
3. **Opens the connecting screen** when the Dashboard has no subscription, or Tender
   needs the person. It is also **File > Connect to Your Fleet**.

## Connecting

The screen (`uishell_connect.c`) adds an ordinary Dashboard subscription, so it is
remembered with the Dashboard and everything that reads one works the same. The
person needs the fleet's publication, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`,
which `tender publications` lists on the fleet's host.

- **No route yet**: the two Tenders aren't paired, or the other can't be reached.
  `tender trust pair <ssh destination> --expect-fingerprint <fingerprint>`, from a
  terminal in Wheelhouse, pairs them.
- **No permission yet**: they are, and the publication isn't offered to this
  machine, or flotillad refused it. The owner admits the identity the screen shows.

`flotilla` in Wheelhouse's terminals reaches the fleet subscribed to, when there is
exactly one; with several it reaches none, rather than one nobody chose. It is
given `FLOTILLA_DAEMON_SOCKET`, a link beside the Dashboard that Wheelhouse points
at that fleet's Binding. Setting that variable, or `FLOTILLA_DAEMON`, before opening
Wheelhouse overrides it.

**File > Install Command-Line Tools** links `flotilla`, `cleat` and `tender` into
`~/.local/bin` for other terminals. It moves its own links and never replaces
another file or link. macOS doesn't have `~/.local/bin` on `PATH`, and outside
Wheelhouse `flotilla` has to be told where the fleet is:

```sh
export PATH="$HOME/.local/bin:$PATH"
export FLOTILLA_DAEMON_SOCKET="$(tender path tender/<fingerprint> flotilla/http/<fleet>/<home>)"
```

## Build, sign and notarize

On a Mac with Xcode, from the tree's root (`buck2/fetch-tools.sh` once):

```sh
wheelhouse/native/package-mac.sh --out build --identity "Developer ID Application: …"
```

This builds the release bundle and Tender.app, signs inside out with hardened
runtime and timestamps, and writes `build/Wheelhouse.app` and `build/Wheelhouse.zip`.
Nothing in it needs an entitlement. It stops if a program links outside the
system or needs a newer macOS than the bundle says. With no `--identity` the
bundle is unsigned; `--adhoc` is for CI. `--tender-version N` sets the version of
the Tender it carries: raise it with each Tender released.

Notarizing is by hand, with a notarytool profile in the login keychain. The
service reads the archives inside the one it is sent, so Tender is covered too:

```sh
xcrun notarytool submit build/Wheelhouse.zip --keychain-profile <profile> --wait
xcrun stapler staple build/Wheelhouse.app
spctl --assess --type execute --verbose=4 build/Wheelhouse.app
ditto -c -k --keepParent build/Wheelhouse.app build/Wheelhouse.zip   # the one to hand out
```

`buck2 test //wheelhouse:mac-app` packages it ad hoc and opens it from its archive
in another directory with a bare environment. A stand-in for `tenderctl` keeps the
test from registering an agent for whoever runs it.
