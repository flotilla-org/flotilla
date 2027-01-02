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
├── MacOS/flotilla-table,       `flotilla` runs these for `flotilla table`, `tui`, `mcp` and
│   flotilla-tui, flotilla-mcp,   `people`, and looks for them beside itself
│   flotilla-people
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
3. **Opens the connecting page** when the Dashboard has no subscription, or Tender
   needs the person. It is also **File > Connect to Your Fleet**.

## Joining a fleet

**File > Connect to Your Fleet** opens Fleets (`uishell_connect.c`): a list of the fleets
and of the joins still waiting, with **Join a fleet** and **Let someone in** under it. Each
step after that is the whole page, with a way back to the list that stops nothing. With
nothing joined it opens on pasting an invite. The joining is Tender's
([its README](../../rigging/crates/tender/README.md#joining-by-an-invite)), and
`crates/wheelhouse-tables-http/src/joining.rs` drives it.

```text
grace, joining                             ada, in the fleet
                                           makes an invite and sends it
pastes it: Join lab?
Join: a reply and a check code
sends the reply back                 →     pastes it: Let grace into lab?
compares the code on a call         ↔      compares the code on a call
It matches: this computer trusts ada's     It matches: ada's trusts grace's
You're in lab, once the fleet's front door opens to this computer
```

- **Both people say whether the code matches**, and nothing on the page says it does
  until they have. Before that neither computer trusts the other. "It doesn't match"
  asks Tender for nothing, so nothing has to be undone.
- **Waiting outlives the page and Wheelhouse.** The joins are in `joining.json`, in this
  device's own folder beside `last_dashboard`. A join that is done adds an ordinary
  Dashboard subscription, whether or not the page is open. It stays in the file until the
  fleet is removed, or joined again: it says who this person and this computer are in the
  fleet, and that the fleet let it in.
- **"In" means a front door is open to this computer**: one with the invite's fleet name,
  on the computer that invited or reached through it. A door of the same name elsewhere
  isn't taken for it.
- **Text a sender wrote** (the fleet, the names) can't pass for the code. The code is
  alone in a card of its own, a name that isn't a plain word is in quotes, and one with
  more than 12 digits is refused.

What Wheelhouse puts in the messages' `parts`:

| Part | In | Holds |
|---|---|---|
| `fleet` | invite | the fleet's name. Without it the page refuses the invite |
| `inviter` | invite | the inviting person's short name. Without it their computer's name is shown |
| `person` | invite, reply | the invited person's short name, and in the reply the one they chose |
| `invited` | invite | the day it was made, `2026-12-31` |

Two steps are not on a page yet (flotilla-org/flotilla#5371):

- **An invite is made in a terminal**, on a home of the fleet:

  ```sh
  tender invite home.example --part fleet=lab --part inviter=ada --part person=grace --part invited=$(date +%F)
  ```

- **The new computer is added to the fleet's people.** Approving lets it reach the home
  and no more. A charter with a `people` list takes the fingerprint both computers show. A
  fleet with a `roster` takes [`flotilla people`](../../flotilla/docs/configuration.md#people-in-muster):
  `begin` and `offer` on the new computer, then `add` on one already in the fleet. Someone
  who already has a device uses `device offer` and `device add` instead.

The same from a terminal is `tender join '<invite>' --name "Grace's Studio" --part person=grace`
and `tender approve '<reply>'`.

### How a fleet stands

Each fleet is listed by its name, and with the home it is read from where two have the
same one. A fleet's publication, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`, can
be pasted in place of an invite. **Remove** stops following a fleet here. It doesn't take
this computer out of it.

- **Can't reach it**: this computer hasn't joined, or the other can't be reached.
- **No longer has permission**: the fleet took this computer out. Its host stopped offering
  what it had offered, or refuses a computer the fleet is known to have let in. The
  sidebar's notice says it too, and not "Not following the fleet".
- **Isn't open to this computer**: it is reached and refuses, and nothing says whether this
  computer was ever let in. The owner adds the identity the page shows.
- **Wrong publication**: it is reached, and offers this computer another one, which the page names.

`flotilla` finds the fleet through this machine's Tender, in Wheelhouse's terminals
and in any other. Among several, `--fleet` chooses one and `flotilla fleet use` sets
the default. Wheelhouse sets none of `flotilla`'s variables.

**File > Install Command-Line Tools** links `flotilla`, `cleat` and `tender` into
`~/.local/bin` for other terminals. It moves its own links and never replaces
another file or link. macOS doesn't have `~/.local/bin` on `PATH`:

```sh
export PATH="$HOME/.local/bin:$PATH"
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
