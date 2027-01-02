# Configuration

## A host's fleet

Every host names the fleet it belongs to, first in `~/.config/flotilla/daemon.toml`:

```toml
fleet = "changedirection"
```

`flotillad` refuses to start without it, and `flotillad --check-config` says the key is
missing. A fleet's name is letters, digits, `.`, `_` and `-`. `setup-fleet-host` writes it on a
Linux host ([Setting up a fleet's host](host-setup.md)); on macOS, write the line yourself before
the first install. `fleet-install` refuses a host whose `daemon.toml` names none.

The host's front door is published through Tender as `flotilla/http/<fleet>/<home>`, and the
host follows and calls only its own fleet's doors. One Tender may trust hosts of several
fleets: Tender says who may connect, and the fleet is flotilla's boundary on top. A Binding of
another fleet's door is ignored, with one `debug` line naming that fleet. Each host names its
fleet on the requests it makes of another host's door (the `flotilla-fleet` header), and a home
refuses replication and command calls from a host that names another fleet, naming both, so a
door reached another way does not federate two fleets either. `flotilla manifest apply` of a
`FleetDesignation` naming another fleet than the host's, or none, is refused, so no home holds one
for its fleet's other hosts to replicate. A charter whose
`FleetDesignation` names another fleet, or none, is refused whole before anything is applied:
its ManifestRoot names both fleets as its source failure, which the host reports among its
degraded conditions until a revision names this host's fleet. A charter whose designation names
no homes is refused in the same way.

## The daemon a client uses

`flotilla`, its TUI, `flotilla table` and `flotilla mcp` act on a fleet. The fleets a machine can use
are the ones its Tender holds front doors of, and its own flotillad's:

```console
$ flotilla fleet list
* lab: here, kiwi
  prod: feta (not reachable)
```

- **One fleet:** commands use it, with nothing set. This machine's own flotillad is used first, then
  any home of the fleet that can be reached.
- **Several:** `--fleet <name>` chooses for one command, and `flotilla fleet use <name>` sets the
  default (`fleet` in `config.toml`). With neither, a command lists the fleets and does nothing. A
  default that cannot be reached is an error; no other fleet is used in its place. Each command says
  on stderr which fleet it acted on.
- **Two fleets of one name** are listed apart, as `lab@kiwi` and `lab@feta`, by what this machine's
  Tender calls a home of each. A door joins a fleet only on the word of a home already known to be in it:
  - Where this machine runs a flotillad, that is its own: its designation lists the homes of its fleet.
    Until it holds one it is joining, and every door of its fleet's name is of its fleet.
  - Where none runs here, two homes are of one fleet when each one's designation lists the other, and a
    third joins when it and either of them list each other.
- **When a home that would say is not answering**, this machine's own flotillad included, a command
  says it can't tell whether the fleets of that name are one, and does nothing. Choose one by its full
  label (`--fleet lab@kiwi`); `lab` alone may be either.

A daemon named outright wins over all of this, and nothing is looked up. It is the first of:

1. `--daemon`, or `--socket` for a socket on this machine.
2. `FLOTILLA_DAEMON`, then `FLOTILLA_DAEMON_SOCKET`, which a crew's launch sets.
3. `--root` or `--config-dir`, for this machine's daemon of those directories.

`--daemon` and `FLOTILLA_DAEMON` take the same names:

```sh
# A home of a fleet, by the front door it publishes, through this machine's Tender.
export FLOTILLA_DAEMON="tender/<fingerprint>:flotilla/http/<fleet>/<home>"
# Or a daemon on another machine, over ssh.
export FLOTILLA_DAEMON="ssh://robert@kiwi"
```

A machine needs only Tender and `flotilla` to use a fleet: pair its Tender with the home's
(`tender trust pair`), and list its fingerprint under a person in the fleet's designation (below).
What is done then is done as that person. When the door cannot be used, the command says which it is: no Tender here,
no Binding yet, no route to the home, or this machine not listed in the fleet, with its fingerprint.

No client starts a flotillad. Where the fleet's service is installed, a client that finds none
running asks launchd or systemd to start it. Otherwise it says that none runs here. To run one, use
`flotilla daemon`.

Commands that manage this machine's daemon (`flotilla daemon …`, `flotilla daemon-bridge`,
`fleet check`, `fleet status`, `fleet post-install` and `web login`) refuse another daemon.

On a machine that uses another's daemon, paths mean different things by command:

- `artifact get` prints the artifact here, and with `--output` writes the file on this machine.
- `repo add`, `convoy … create --adopt-checkout` and other paths in a command name files on the home's machine.
- `[convoy] auto_attach`, key bindings and open views are read from this machine's configuration.

## The fleet's homes and people

The charter's `FleetDesignation` lists who reaches what the fleet's hosts publish, by Tender instance
fingerprint (`tender identity` prints an instance's):

```yaml
apiVersion: flotilla.work/v1
kind: FleetDesignation
metadata:
  name: fleet
spec:
  fleet: changedirection
  project: cd-map
  homes: [<b0's instance fingerprint>]
  people:
    - name: james
      instances: [<james's studio fingerprint>]
    - name: robert
      instances: [<kiwi's fingerprint>]
```

- A **home** is a fleet daemon that holds fleet state. Homes follow and call each other through
  their front doors as hosts.
- A **person** is a principal with a name, independent of machines. Each of their **instances** is
  a Tender identity (one OS account on one machine) acting for them.

A host publishes these through its account's Tender, each to the homes and every person's
instances the designation lists, and to no one else in the Trusted Group:

| Publication | Scope and name | What it opens |
|---|---|---|
| The front door | the host's own instance, `flotilla/http/<fleet>/<home>` | flotillad's main socket |
| Each vessel's Cleat daemon | `vessel/<vessel>`, `cleat/<daemon>` | the terminals of the vessel's crew |
| The Cleat daemon of sessions in no vessel | the host's own instance, `cleat/<home>/<daemon>` | those terminals |
| Each vessel's Fearnought server | `vessel/<vessel>`, `agent-view/fearnought` | the conversations of the vessel's crew |

All of them follow the list. Someone added is let in once this host's Tender also trusts their
instance. Someone taken out loses their Bindings, and whatever they have open closes at once. What
the others have open stays open, and so does a terminal when flotillad restarts and its Tender does
not. A Tender from before `/v1/audience` cannot change an audience in place: there each change, and
each start of flotillad, publishes them again, and everyone's open terminals and conversations
reconnect.

`hub` is the fleet's place on a hub: a small server that joins the connections of two machines that
can only dial out, such as a laptop and an iPad. It carries only test fleets so far, as it can still
read what goes through it, and every protection Tender shows says so.

```yaml
spec:
  hub: https://<the hub>/<64 hex digits>
```

1. **Upgrade every home first, then add the line.** A home from before it can't keep the line.
2. Whoever runs the hub adds the fingerprint of the fleet's first home to it.
3. On that home `tender hub address https://<the hub>` prints the line. Once the line is in the
   charter, that home connects.
4. For each other home, run `tender hub add-home <its fingerprint>` on a home that is connected.
   Until then the hub refuses it, and `tender hub status` on it says so.

Each home tells the hub whom that home accepts, which is whom its own Tender trusts
(`tender trust list`), and again at each change. It speaks for itself alone: the hub lets a device
through to a home only while that home accepts it, and closes what the device has open there as soon
as the home stops. The hub forgets this when the home's connection ends.

A home that was off when a device was taken out still accepts it until it hears of that from another
home. It is the same without a hub.

A device goes through the hub to a home with `tender trust add <home's key> --hub <address>`.

On the main socket a home is a host caller, and a person's instance is that person. Their
commands run with the full control of the fleet every listed person has, and each change they
ask for records them: tables show `person:james` as `made_by` on what they made, and as `by` in
a record's `.log` table. The connection's spans and each command's record show
`james via <instance>`, the instance as the Trusted Group names it. Any other Tender caller is
refused, naming its fingerprint. Messages to the fleet's `role:operator` wait in its person
inbox: any connected person lists them with `flotilla message inbox`, and the first to
acknowledge one takes it.

A home's own instance may be listed as a person's too. A local call at that home, from the account
flotilla runs under, is then that person's. A local call at a home listed for nobody, or from any
other account, is recorded as `not known`, and is refused nothing for it. An agent that runs the
`flotilla` command, where its harness names its session (Claude Code, Codex), is recorded as that
session, which works for the person whose account it calls from.

An instance is listed once as a home and once as a person's, and a person once; each instance is 64
lowercase hex digits. `flotilla manifest apply` refuses a designation that breaks either rule, and
one that names no fleet or no homes, as a charter's is refused.

A host whose fleet lists no homes, because it holds no designation yet or holds one without any,
serves only callers on its own machine. It publishes neither its door nor its terminals and
conversations, so `flotilla attach` finds no Binding there either. Any Tender caller is refused,
and the host is degraded (`FleetHomes`). The refusal and the condition name the charter
and say what to do. A charter that does not load, or is refused, leaves the last good designation
in place.

A host whose own Tender instance is not listed, while others are, goes on publishing to those that
are. Its own Tender gets no Binding, so its terminals and conversations are not reachable on that
host through Tender, and `flotilla attach` there waits. The host is degraded (`FleetHomes`), naming
its fingerprint, the fleet and the charter. List the fingerprint under `spec.homes`: the condition
clears, and an attach already waiting opens the terminal.

### People in Muster

A fleet can keep its people in Muster instead of the charter (#5370). Someone is then added or
removed with a command at one home, with no commit, and every home it can reach follows at once.
Each person says which devices are theirs, once for every fleet they are in.

A **person** is an id that never changes and the devices they added themselves. A fleet's
**roster** is its own list of people, each with the name the fleet calls them. Both are signed
changes: whoever holds a copy can check it, so any home, or any person's machine, can give a home
its people back.

Everything is done with `flotilla people`, which `flotilla` runs from the `flotilla-people` program
beside it:

| Command | What it does |
|---|---|
| `flotilla people` | Lists the fleet's people and their devices, and anything only a person can settle |
| `flotilla people begin` | Makes you a person, with this machine as your first device. It prints twelve words once: keep them away from your devices |
| `flotilla people me` | Says who you are on this machine, and lists your devices |
| `flotilla people start --name <name>` | Starts the roster of a fleet that has none, with you in it |
| `flotilla people offer <roster> --name <name>` | Offers yourself to a fleet; it prints an offer and a number |
| `flotilla people add <offer>` | Adds whoever made the offer, once the number matches theirs |
| `flotilla people remove <name>`, `rename <name> <new>` | Takes someone out, or changes what the fleet calls them |
| `flotilla people device offer <your id>` | On a new machine, offers it to yourself. With `--server`, a server you use |
| `flotilla people device add <offer>`, `device remove <label>` | Adds a device of yours, or removes it from every fleet you are in |
| `flotilla people settle [<name>]` | Settles what homes may see differently after a device is gone |
| `flotilla people move` | Prints the charter lines that move the fleet to its roster |
| `flotilla people sync` | Compares this machine's records with every fleet it reaches, and gives each what it lacks |

`--fleet` names the fleet when there is more than one, and `--json` prints JSON. Each offer has a
number both machines show. Compare them before you add: that is what says the offer is theirs. In a
script, `--check <number>` says it.

- A **server** you use is added with `--server`. What is done from it counts as yours. Its signing
  key is destroyed as soon as it has signed its own offer, so nobody can add anyone from it.
- Anyone in the roster may add and remove others.
- A home trusts the devices of the fleet's people itself, and stops when one is removed. Whatever that
  device has open closes at once. A member of the Trusted Group that Muster never listed is left alone.
- A home keeps this in `muster.sqlite`, beside `engine.sqlite`. A person's machine keeps a copy too,
  and its own key in `device.key`. Homes compare what they hold as they connect, and pass each change
  on as it comes; nothing polls.
- A home that has lost the file refuses every person until it has it back. Another home gives it back as
  they connect, and so does `flotilla people sync` from the machine of anyone the home's Tender trusts.
  Where there is no other home, use the machine that heard the latest: an old copy brings back who was in
  the fleet then, until someone in it syncs a newer one.
- Someone with no device left starts again with `flotilla people begin --anew`. Someone else in the fleet
  removes who they were, and adds them.
- The people and their devices are the tables `fleet_people` and `fleet_devices`.

Records then say a person by id, `person:<id>`, in `made_by`; `made_by_name` beside it, prompts and
`flotilla convoy explain` say the name. You go on typing names, in commands and in charters. A name
nobody has, or two people have, is never guessed: a command refuses it, and a charter's degrades the
host (`FleetPeople`), saying where it is written.

#### Moving a fleet

1. Upgrade every home and every person's machine. The charter still decides who gets in.
2. Everyone runs `flotilla people begin`, and adds their other devices. One person runs `start`; the
   others `offer` themselves and are added. The names are the charter's.
3. `flotilla people move` prints the new lines. It prints them only when every instance the charter
   lists is in the roster under the same name, and otherwise names those that are not. `--leave-out`
   leaves one out. A name the roster can't have, such as one with a capital, is matched with `--called Ada=ada`.
4. One commit replaces `people` in the `FleetDesignation` with those lines:

```yaml
spec:
  roster: <the roster's id>
  names_before:
    ada: <ada's id>
```

`names_before` is how records from before the move go on naming the right people. It is written once,
and never changes. A home takes the commit only once it holds that roster; until then it keeps the
charter it has and says why. To go back, revert the commit. A charter with both `people` and `roster`
is refused.

### Starting a fleet, and adding a home

1. On the first host, bind the charter (`[manifests]`, [below](#resource-manifests)) or apply its
   Project and `FleetDesignation` with `flotilla manifest apply --file`. Its `homes` list that
   host's own fingerprint.
2. To add a home, pair its Tender with the first host's, and add its fingerprint to `homes` in the
   charter. The first host's door is then published to it. A host that lists no homes follows each
   door of its fleet published to it, so it takes the designation from there, and opens its own
   door to the homes it lists. It needs no charter of its own. A host that cannot read the
   designation it holds when it starts follows nobody until it can.

Until it holds its first designation, a new host takes the fleet's definitions from any instance in
its Trusted Group that publishes a front door of its fleet. Pair a new host with its fleet's homes
first, and with people's machines once `flotilla host list` shows it no longer degraded.

## Repo tracking

Stored in `~/.config/flotilla/`:

- `observation-roots.toml` — a flat `paths = [...]` list of checkouts observed by this host
- `open-views.toml` — the ordered set of Views opened by the TUI
- `project-bootstraps.toml` — the clone of its bootstrap repository each
  Project registered here follows (see [Following one clone](#following-one-clone))

Repos are added interactively from within flotilla using the `a` key.
The observation-roots schema rejects every field except `paths`; repository
configuration belongs in replicated Repository and Project specs.

### Fork provenance

Repositories that are maintained as forks declare their upstream provenance in
the replicated Repository spec. Issue-source bindings belong to the Project
spec's `issue_source_bindings` list, not the host's observation roots:

```json
{ "upstream": { "url": "https://github.com/zellij-org/zellij", "relation": "fork" } }
```

Fork-stance provisioning clones only the repository's own URL as `origin`; it
does not add the upstream as a remote. Convoy admission requires a workflow
with an in-crew reviewer, such as `implement-review`. A deliberate per-repo
override can admit review-less workflows:

```json
{ "allow_reviewless_workflows": true }
```

## Convoy start attachment

By default, `flotilla convoy start` attaches to the new convoy.
`--attach` and `--no-attach` always override that default.

To override the default for every convoy start that omits those flags, set
`auto_attach` in `~/.config/flotilla/config.toml`:

```toml
[convoy]
auto_attach = false
```

## Docker crew memory

A host can bound its Docker crews together under one systemd slice, giving each
crew a memory ceiling in place of the host's memory share. In
`~/.config/flotilla/daemon.toml`:

```toml
[docker_vessels]
slice = "flotilla-crews.slice"   # systemd slice name; must end in .slice
memory_ceiling_gib = 20          # most one crew may use; memory = memory-swap
```

Both keys are required. A missing or unknown key, or a name that is not a
systemd slice, leaves the host without its Docker provider until it is fixed.
Without the table, crews keep the host's memory share. With it, a crew is
provisioned only when Docker uses the systemd cgroup driver and the slice is
loaded with a finite `MemoryMax`, and neither that limit nor the host's RAM is
below the ceiling. The ceiling bounds one crew and the slice bounds them all,
so crews near the ceiling together can still reach the slice limit and be
killed inside it. The table is read at provider discovery, so restart the
daemon after changing it. The unit and install steps are in
[`config/systemd/system`](../config/systemd/system/README.md).

## Dispatch-time agent selection

Workflow templates name *capabilities* (`code`, `code-review`), never
harnesses. `flotilla convoy start` can bind a capability to a specific agent
harness for that one dispatch:

```sh
flotilla convoy start --project flotilla --issue 1234 \
    --agent claude-code:opus --no-attach

flotilla convoy start --project flotilla --issue 1234 \
    --agent claude-code:sonnet --agent review=codex --no-attach
```

The flag is `--agent [capability=]adapter[:segment]...`, or
`--agent [capability=]:model` for a model alone, and is repeatable, once per
capability. Each segment after the harness is one its connector declares,
recognised by its value: a model, or a session shape. `claude-code` runs `tui`
(the default) or `sdk`, `codex` runs `tui` or `app-server`, and `opencode` runs
`acp` alone, on a model named with its provider (`opencode:opencode-go/kimi-k3`); so
`claude-code:opus:sdk` and `claude-code:sdk:opus` choose the same thing, and a
segment left out takes the connector's default at launch. A shape other than
`tui` runs the session as a conversation of the vessel's Fearnought server, and
admission refuses it on a placement whose vessels have no `fearnought`
(`tool:fearnought`). A composed crew image gets it from the stdlib `fearnought`
layer. A host's own host-direct kind is granted it while `fearnought` and both
feeders (`fearnought-claude-sdk-feeder`, `fearnought-codex-feeder`) are on the
host's PATH; `opencode` needs `fearnought-acp-feeder` there too, whose absence
fails its launch. The fleet release installs `fearnought` alone. A vessel's server starts
before its first feeder, after the image's preludes as a terminal crew's agent does, and
stops after its last, with what the preludes left running (a display, a database) unless
another live crew there may use it. The socket it serves
conversations on is published to the account's Tender as
`agent-view/fearnought` in the vessel's scope, for the
[fleet's homes and people](#the-fleets-homes-and-people) alone; its feeders'
control has a socket of its own, which is not published. A launch that would start a
server with a `fearnought` too old to have a control socket is refused. A
role in a workflow or project definition may name its `shape` beside `agent`
and `model`; an override replaces a role's whole choice. The bare form applies to the `code` capability — the one every
stock coding workflow's crew selects on — so `--agent claude-code:opus` is
shorthand for `--agent code=claude-code:opus`. Without an override, each
agent role's model and harness are drawn from the fleet's dispatch weights;
see [Weighted model and harness draw](#weighted-model-and-harness-draw).

Semantics worth knowing:

- The override is written into the convoy's workflow snapshot at admission, not
  carried alongside it. Placement validation, the vessel reconciler, and
  terminal launch all read the same effective requirement from the snapshot's
  selector; the template itself stays capability-only.
- An override narrows the draw rather than replacing it. A harness alone is
  drawn a model among the families it runs, `--agent :claude-fable` draws the
  harness among those that run that family, and `--surface` narrows the same
  draw. A harness the dispatch weights do not name keeps whatever model the
  override gives, or none.
- A harness and a model that clash refuse the start, naming both:
  "role `worker`: codex does not run claude-opus". So do a harness and a
  surface it has no shape for.
- Placement admission checks the *effective* adapter. Dispatching to a host
  that does not have it is refused, and the refusal names the adapter:
  "workflow requires agent adapter `claude-code`, which is not available in
  placement `lab-feta`".
- Overriding a capability that no agent crew in the workflow selects is
  refused, and the refusal lists the capabilities the workflow does carry.
- Adapter and model tokens are restricted to alphanumerics, `.`, `_`, and `-`.

`flotilla convoy preview` takes the same flags and prints what the start would
use, where each value comes from and what it would refuse, without starting
anything; a draw is shown as its odds. Each value lists its options: one that
does not go with a choice you made names it, and one no start here can use says
why. One the weights never draw says that too, and can still be chosen: a model
with the harness that runs it. In the JSON each model names the `harness` that
goes with it, the likeliest drawn of those that run it. Each machine, and the one picked, has the
machine's own name as `machine` and whether the work runs in a sandbox there as `sandbox`; its `label`
also tells two kinds on one machine apart. A start no machine takes is refused in one line that names what is missing,
with each machine's own reason under it; the JSON has them as `summary` and
`details` beside the start's own `reason`. Without `--project` it previews the fleet's designated project, which
`convoy start` never assumes.

Reach for it when coding work should run on a different harness than the
default — most often when one subscription's weekly budget is spent and the
work should move to another (the budget direction in
[#1394](https://github.com/flotilla-org/flotilla/issues/1394)). Harness and
model are separate axes: `--agent claude-code:opus` and
`--agent claude-code:sonnet` pick the same harness at different cost.

### Weighted model and harness draw

With no `--agent` for its capability, admission draws each agent role's model
family, harness and version (#4783, #5044) from the fleet's `DispatchWeights`
record named `fleet`, or the built-in weights when the fleet holds none. The
built-in weights choose what the retired seeded table did: `code` and `coding`
run `codex` on its default model, `review` and `code-review` run `claude-code`
on `opus`, and `governor` runs `claude-code` on `fable`. Every weight shape is
provisional.

```yaml
apiVersion: flotilla.work/v1
kind: DispatchWeights
metadata: { name: fleet }
spec:
  models:            # capability -> model family -> base weight
    code: { codex-default: 1, claude-opus: 3 }
  features:          # feature -> when it applies, and family -> multiplier (0 excludes)
    ui:
      applies_when: The task changes what a person sees in the TUI or a web page.
      multipliers: { codex-default: 0 }
  harnesses:         # harness -> its weight and its own names for each family it runs
    codex: { weight: 1, models: { codex-default: "" } }
    claude-code:
      weight: 1
      models:
        claude-opus: { opus: 9, claude-opus-5-5: 1 }   # weighted versions
        claude-fable: fable                            # one name
  surface_default: cli
  reserve_percent: 10   # optional: an account with less left in any window takes no new crews
  at_limit: ask         # ask (the default) or move: see "At a usage limit" below
```

Base rows and features name model families, never a harness's own names. Under
each harness a family is that harness's one name for it, or a weighted set of
its names, aliases or exact versions. Going back to an old version, or running a
mixture, is an edit there; it touches neither the base rows nor the features. An
empty name runs the harness's default model. A feature row is bare multipliers,
or `applies_when` (the sentence saying when a task carries the feature) beside
`multipliers`. A family with one name and a feature row with no sentence are
written in the shape older builds read.

The draw checks accounts before the model:

1. finds the accounts usable for this start: for each harness that declares
   account access (Claude Code's `claude:subscription`, OpenCode's
   `opencode:go`), the credentials a
   `CredentialGrant` grants the project and role, less any at a usage limit its
   harness reported that has not reset (on this host's records, or published by
   any host's metrics), and less any under the reserve (see [Account pace and
   reserve](#account-pace-and-reserve)). A role pinned with `--account` can use
   only that credential;
2. drops each harness no usable account can run, naming each account and why
   (with its reset), and each harness that has no shape running in the surface
   (`--surface`, or the workflow's own, or `surface_default`): `cli` is the
   terminal (`tui`), `agent-view` any shape but `tui`, and `any` either. A
   harness that declares no account access (Codex) is never dropped for want of
   an account, except for a role pinned with `--account`;
3. drops each family no harness left runs;
4. draws the family from the capability's base row times each feature's
   multiplier, normalised;
5. draws a harness, by weight, among those running that family;
6. draws the version: one of that harness's names for the family, by weight. A
   family with one name draws nothing here.

Placement then places the work, and the account is drawn among the usable ones
the chosen host holds, by pace: the one furthest behind its own. When nothing is left to draw, the start is refused with
each reason a harness or family was dropped and the earliest account reset.

A feature belongs to the dispatched task: each `--feature` a convoy is started
with, and its issues' labels at dispatch, one source of them; a convoy with no
issue draws with its `--feature`s alone. No feature or label name is known to
the code: a new convention is a new feature row. `convoy explain` lists a
convoy's features with their source. The role's agent, model family, version and
shape are recorded in the convoy's cascade at layer `sampled` with the
probability each was drawn with and the weights' version (`fleet@<revision>`, or
`builtin`), as `roles.<role>.agent`, `.model` (the family), `.version` (the
harness's name drawn) and `.shape`; `convoy explain` prints each drawn setting
with them. The working (the base row, the multipliers and each applied feature's
sentence, the usable accounts per harness, what was dropped and why, the
distributions, and the seed) is the `dispatch.draw` span. A choice the workflow
or a role definition fixes is a pin the draw keeps, and `--agent` skips the draw
for its capability. A `--account` pin is recorded as `roles.<role>.account` at
the dispatch layer. A standing convoy draws again at each re-admission. A role
with nothing left to draw is refused at admission.

### Account pace and reserve

A new crew goes to the account furthest behind its own pace (#5046). For each
usage window an account's harness reports, its pace is the share of the window
that has passed less the share of the allowance used, in points: three days into
a week with 20% used is 23 points spare. An account is judged in its own windows,
which need not line up with another's, and by its tightest. Claude Code names
its windows (`five_hour`, `seven_day`); Codex states each window's length. A
window with no reading, or whose reading's window has since reset, counts as on
pace (0). An account with no current reading at all, and no open crew given it
since its last, takes the next crew before any other, so that crew reads it: an
account whose harness never reports usage takes one crew at a time this way.
With no readings and no crews the draw is even.
Until the sources are reconciled the newest reading of a window is used, from
whichever source sent it. An account is read only while a crew runs on it, so an
idle account's last reading keeps counting until its window resets. A reading
over 24 hours old counts as on pace at most while a crew given the account since
is still open, so an account whose readings stop takes one crew at a time. The usable account with the most points to spare takes
the crew; accounts tied for the most are drawn among evenly. This keeps every
account on pace with its own window. `flotilla convoy rebind` without `--account`
chooses the same way, so it can choose the account the crew already has. Usage
does not change the odds between models.

`reserve_percent` keeps that share of every window back: an account with less
left in any window takes no new crews, so running crews are not all cut off
together, and counts as unusable for the model draw. Its reason (`under the 10%
reserve: ...`) is recorded like any other exclusion, in the draw's working and
in the launch's decision document. Absent, no reserve is kept.

The readings are this host's own crews' (`/metrics`, #5045) and, when
`daemon.toml` names a query URL, every host's as the metrics server holds them:

```toml
[admission]
usage_query_url = "https://metrics.example/api/v1/query"   # absent by default
usage_query_token_file = "~/.config/flotilla/metrics-token"   # only for a server that needs a token
```

The URL is a Prometheus-compatible instant query endpoint. At decision time the
draw asks it one query, for all candidates at once, for the last value over a week of
`flotilla_account_usage_used_percent`, `_resets_at_seconds` and
`_observed_at_seconds`, and of `flotilla_account_limit_resets_at_seconds`, the
usage limits each host publishes beside its readings. It waits at most 2 seconds
and keeps an answer (or a failure) for 30 seconds. A limit any host published
keeps every host from drawing that account. When the query cannot be answered
the start goes ahead: limits this host's records hold still exclude an account,
the rest are drawn as if they had no reading, and the working says the readings
were unavailable and why. The daemon logs that once when it starts and once when
readings come back; the next draw after the 30 seconds asks again.

`usage_query_token_file` names a file holding one bearer token, sent with the
query; without it the query carries no credential. The path resolves as
[`[[notify.ntfy]] token_file`](#pushes-to-a-person) does, and the file is read
for each query, so replacing the token needs no restart. Keep it readable only by
the daemon's account. A missing or unreadable file, or a token the server
refuses, leaves the readings unavailable as above, and never stops the daemon
from starting. The token should be able to read only these four series.

A server may hold the token to that by ignoring the query it is sent and always
answering one fixed query for the four series of every account: the draw tells
each sample apart by its own `__name__` and `credential`, and ignores other
metrics and accounts. Flotilla puts no `fleet` label on these series, so a fixed
query may ask for `fleet=""` to leave out other fleets' readings.

The working (`dispatch.draw`'s accounts, per harness) gives each account's pace
and the readings it was judged from: window, used percent, source, the host that
received it, its age and its reset.

### Decision documents

Each launch keeps one decision document (#5047) in the host's
[`[[blob_stores]]`](#blob-stores) stores, beside the session logs, at
`decisions/<launch>` (the launch's name, percent-encoded, as `convoy-1#2`
becomes `decisions/convoy-1%232`). It is written once the launch is admitted,
from the same working the `dispatch.draw` and `dispatch.account` spans log. For
each role it holds the features and where each came from, the pins and what
set each, the odds of every model family, harness and version drawn among with
each one ruled out and why, and the account draw: every candidate, each usable
one's odds and pace with the readings used (source, host, age and reset), each
excluded one's reason, and the account drawn. It carries its format version,
the weights version and the random seed. It names credentials, never an
account's email, and holds no credential value.

The replicated records stay small: the convoy's cascade keeps each pick with
its probability and the weights version, and a drawn AccountBinding
keeps the chance it was drawn with (`selection.chance_ppm`, parts per million;
`convoy explain` prints it as `drawn with chance 14.3%`). A pinned binding, and
every binding made before #5047, has none.

A failed or slow write never holds or fails a start: the write runs after the
launch is admitted, given 30 seconds, and a failure is logged at warn naming the
launch and each store that refused it; the spans still carry the working. A host
with no blob store keeps no documents. A standing convoy's re-admission is a new
launch with its own document; a roll keeps the convoy's name, so its document
replaces the earlier one.

`convoy explain` reads the document from the first store that holds it and
prints every option's odds and each exclusion's reason. When the document
cannot be read it says so, and why, and that which other options there were is
not known. Other clients read the same document through the daemon's
`QueryDecisionDocument { launch }` query.

### At a usage limit

`at_limit` says what happens to a crew whose account reaches its usage limit,
once the binding pass records the limit its harness reported. Flotilla decides;
the proxy never switches accounts. A repeated notice acts no more.

- `ask` (the default): the crew stays stopped, and the convoy's dispatching
  principal gets one message from the fleet's `capabilities` role about the
  seat: the harness's notice, when the account resets, the accounts usable now,
  and the one action that moves it, `flotilla convoy rebind <convoy> --role
  <role>`. Rebinding withdraws the message; the crew continues its conversation
  on the new account.
- `move`: Flotilla draws another usable account, by pace, rebinds the crew and
  records why on the binding it closes (`moved at its usage limit (at_limit:
  move): <notice>`). With none usable, or for a role pinned with `--account`, it
  asks as above, saying why it could not move.

Before anyone sets `move`, check the vendors' terms. Anthropic's terms bar
sharing an account and describe plan limits as assuming ordinary individual use;
OpenAI's bar circumventing rate limits. Nothing was found on one owner holding
several subscriptions. Shipping the setting is not a decision to turn it on: it
ships as `ask`, and no fleet record sets `move`.

Edit the fleet's record through the `dispatchweights` table's verbs (`fleet`
subject): `fleet.weigh` sets a base weight, a feature multiplier, a feature's
`applies_when` sentence or a harness's weight; `fleet.spell` names how a harness
runs a family, and with a `weight` adds one of its names to the family's
weighted versions; `fleet.drop` removes a cell, one version (`spelling`) or a
row; and `fleet.surface` sets the default surface. Set `reserve_percent` and
`at_limit` with `flotilla manifest apply`, which also creates the first record.

### Codex logins

A Codex crew runs on an account its project is granted, wherever it is placed. An
account's ChatGPT login is declared by a credential that names the login's file:

```yaml
apiVersion: flotilla.work/v1
kind: CredentialSpec
metadata: { name: codex-someone }
spec:
  consumer: { adapter: codex-oauth, account_email: someone@example.com }
  source: { kind: file, path: ~/.config/flotilla/credentials/codex-central/auth.json }
  lifecycle: refreshable
```

The file is the `auth.json` that `codex login` writes. Log in with a Codex home of
its own, on each host that is to hold the login, then apply the credential and a
grant of it to the projects that may use it:

```bash
CODEX_HOME=~/.config/flotilla/credentials/codex-central codex login --device-auth
flotilla manifest apply codex-someone.yaml
```

The path may be any path. An API key in a `codex` credential supplies Codex too,
with no account named.

- The daemon of each host whose file is there refreshes it, halfway through its
  access token's life, and is the only one that writes it. A crew gets a read-only
  copy without the refresh token, so it can never refresh the login itself.
- **One login file must never be on two hosts, nor be used by a Codex of your own.**
  A refresh token works once: the second to use it loses the login. To use one
  account on several hosts, log in separately on each. Each login is its own file,
  and one credential whose path is the same on every host covers them all.
- A refreshed login, or a new one written to the file, reaches the running crews
  bound to it. So does a change of the credential's path.
- A login whose access token has expired and could not be refreshed is not used: the
  host no longer holds the credential, and starts that would need it are refused.
  Log in again to the same file, and it is held again.
- With no usable login the draw leaves Codex out, and a start that names it is
  refused. A Codex login already on a host is never used.
- A placement whose provider captures its vessels' requests takes no Codex crew yet.
- Declare a `codex-oauth` credential only once every host runs a build that knows it:
  an older build cannot read the record.

### Accounts on a dummy fleet

A `[dummy_fleet]` host can run all of the above with placeholder credentials and
no vendor account (#5140). The settings are host-local, in `daemon.toml`, and
absent by default; without them a dummy crew needs no account. Set them on every
host that admits or places the fleet's convoys, and restart `flotillad`:

```toml
[dummy_fleet.agent]
# The dummy harness declares this account access, as Claude Code does. Its crews
# are then drawn, bound and delivered an account, and moved, as a real harness's.
account_access = "claude:subscription"

# By CredentialSpec name. An account not listed has nothing to report.
[dummy_fleet.agent.accounts.claude-a]
# Its crews' first turn stops on this notice, as Claude Code's does. The reset is
# read from the notice, so give a future one. `usage_limit` under
# [dummy_fleet.agent] is the notice for every account without one of its own.
usage_limit = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)"

[dummy_fleet.agent.accounts.claude-b.windows]
# What its crews' status line reports, by the vendor's name for the window.
seven_day = { used_percent = 95.0, resets_at = "2031-01-05T18:00:00Z" }
```

Each account is a `CredentialSpec` and a `CredentialGrant` like a real one's. Its
token file holds the credential's own name and nothing else (`claude-a`): a
crew reads the token it was started with, as Claude Code does, and behaves as
that name's entry says, so after a rebind it behaves as the new account. The host
needs the skill supply an installed host has (`FLOTILLA_SKILLS_DIR`, which
`fleet-install` sets). The daemon refuses to start on an `account_access` that
nothing supplies. Without `account_access`, `accounts` is not read.

## Convoy placement admission

### Drydock kinds

A drydock FulfilmentKind names no host. It names the drydockd that makes its
vessels, by the Tender publication its API is served under, and that drydockd's
provider instance, as `GET /v1/providers` lists it. Its image is pinned by digest
(or left out for each vessel's composed image), and its size is required and
passed to the provider as given:

```yaml
kind: FulfilmentKind
spec:
  host_ref: ""
  pool: cleat
  cost_class: owned_idle
  realisation: drydock
  drydock: { scope: "tender/3f1c…", name: "drydock/api" }   # `tender identity` on drydockd's host
  provider: feta-docker
  image: registry.example/crew@sha256:...
  size: { cpus: 4, memory_bytes: 8589934592 }   # docker_engine takes no disk_bytes
```

drydockd runs as its own service beside flotillad (`docs/fleet-install.md`),
reading and reloading its own `~/.config/drydock/drydock.toml`. flotillad is its
client: `daemon.toml`'s `[drydock]` table names each drydockd by its API socket
and the publication it is served under, and gives flotilla's own settings for
its instances:

```toml
[[drydock.drydockd]]
socket = "/home/fleet/.config/drydock/run/drydock.sock"
publication = { name = "drydock/api" }   # as its own [publication] says

[drydock.provider.feta-docker]
lab_reach = { hostname = "feta", port = 2222 }
capture = { purser = "lab", private = ["cache.lab.example:9092"] }   # `private` is optional
```

With `capture`, everything the instance's vessels send goes through the purser that
Tender publishes under the scope `purser`. Any public HTTPS host is reachable. A host
on a private address is refused, except:

- **The host of a credential bound to the vessel**, such as the lab's Forgejo, on that
  credential's port. It needs no entry.
- **A host in `private`**, such as a build cache that takes no flotilla credential. An
  entry is one `host:port`, as the vessel's tools reach the host: its full name, domain
  included, or its address where they use that. A name does not cover its address, nor
  an address its name. The port may be any, not only 443. Patterns, address ranges, a
  name's trailing dot and an IPv6 address not in its shortest form are refused.

Neither lets a vessel reach the addresses purser never does, such as cloud metadata
and the purser host's own loopback (`rigging/crates/purser/README.md`). `daemon.toml`
is read when flotillad starts, and a running vessel gets a changed list then.

The publication is the one drydockd makes itself, to the audience its own
`[publication]` table names (`drydock/README.md`, "Callers"). Without `scope`, in
both files, it is that of this host's own Tender instance, `tender/<fingerprint>`,
which needs no grant. Tender refuses any other `scope`, such as `drydock:lab`,
without a `[[grant]]` in its `config.toml`, and then no other home reaches the
drydockd: `setup-fleet-host --check` says so. For a publication without `scope`
flotillad asks Tender, again whenever Tender starts; until it answers, the host has
the condition `Drydockd/Publication` and no drydock kind is placed on those
instances. flotillad reaches a drydockd on
its own host through the socket, as its local caller, and sees and destroys that
caller's environments alone.

flotillad keeps a connection to each drydockd, and asks it for its instances each
time that connection is made. A start waits up to 30 seconds for the first answers,
and goes on without a drydockd that has not given one: what it lists is served
once it answers, however late, with no restart. So is an instance that a
restarted drydockd lists and its last run did not. While a drydockd does not answer, the
host has the condition `Drydockd/Unreachable/<scope>:<name>`, after its
publication, or `Drydockd/Unreachable` for one with none or whose scope is not
known yet. It names the socket and the reason. What that drydockd served stays
registered for its return, and nothing stands in for it. An instance named like a
provider already registered is not served, under `Drydockd/InstanceNames`. Neither
blocks the host's readiness. An instance a drydockd adds on reload, its
connection unbroken, is served from the next connection: restart either of the two
to have it at once. The instances already served follow drydockd's readiness as it changes.
An instance a returned drydockd no longer lists stays, and is not ready.

A drydock vessel's crew never runs as root. It runs as the user who owns the
host checkouts mounted in the vessel, where that is not root, and otherwise as
the user the vessel's image declares (`USER` in its Dockerfile, which the
composed crew images set). An image that declares none, or root, fails the
environment, and `convoy explain` names the image. So does a provider whose
drydock module does not report the declared user; `docker_engine` does.

Admission places a drydock kind on the host whose flotillad advertises its
drydockd. A kind whose drydockd or provider no host advertises is refused with
that reason and never selected, unless a host says that it does not reach that
drydockd now: a start that needs the kind then waits for it, and says so. A start
already admitted waits for its drydockd in the same way, and `convoy explain`
says so. Its record names its instance and not that instance's drydockd, so where
the instance is not registered here it waits while any drydockd this flotillad
names is away, even if its own was taken out of `daemon.toml`. It fails once they
all answer and none lists the instance; until then, abandon the convoy to end it.

When the provider declares `host_path` storage and its `storage_host` is the id of the host of a vessel's adopted worktree, the
vessel mounts that worktree and its main repository's `.git`, each at its own
path, and runs its processes as the worktree's owner; otherwise it clones in the
vessel. The id is what that host's `host-id` file holds
([where it is](#the-hosts-id)), not the host's name. The vessel's status records which, as `storage`.

Admission asks the drydockd of each drydock kind it could choose whether it has room
([Asking for room](../../drydock/README.md#asking-for-room)), through the host driving it, and waits
at most 10 seconds for the answer:

- **Yes**: the kind is ranked with the others, by image, cost class and free slots.
- **No, for now**: it is ranked last, as a capped host with no free slot is, and chosen only when
  nothing else would do or a start pins it.
- **No, for good** (the instance has less than the kind's `size`, or forbids what is asked): the kind
  is refused, pinned or not.
- **Not known** (the vendor states no limits, nothing answered, or the drydockd or its host is older
  than the question): it stays a candidate, after those of the same cost that said yes. The
  provision then decides.

A preview of a start gives drydockd's reason for each. The answer holds nothing, so the vessel can
still be refused when it is provisioned. `max_vessels` does not enter this choice for a drydock
kind, though its host still counts the vessels' leases against it.

The image ranks first: one the kind's provider instance holds, then one to pull, then one to build. A
drydock instance publishes no list of its images, so whether it holds one is not known, which ranks
as one to build. `convoy explain` gives each kind passed over with its image and the chosen kind's.

A host clones with its own sign-in. A drydock vessel, unless its provider stores on the host, clones
inside itself with only what its crew is granted, so admission refuses its kind when the crew could not
clone one of its repositories there:

- The repository's server asks a reader with no credential to sign in, and no credential the crew would
  be granted signs in to that server. The refusal names the repository. The project's home asks the
  server, with none of its own credentials, as it observes the repository and as a start needs to know;
  a preview only uses the last answer. A repository served without a sign-in is no obstacle.
- The last such clone by a vessel of the kind, with the same grants, was refused. A start with other
  grants is not held to it. Nothing records that a credential's secret was mended where it is, so
  declare it anew to have the kind offered again: `flotilla manifest delete CredentialSpec <name>`, then
  apply its manifest. This holds too for a kind whose provider stores on the host, when its vessels
  could not use the host's checkouts and cloned.

When the server gave no answer and no granted credential signs in there, the kind is still offered, and
the preview and the start say that it is not known.

A metered drydock kind may set `idle_suspend_grace_seconds`. A crew of the kind
that is between turns, waiting for a delivery with no message on its way, and
whose vessel has run nothing beyond flotilla's own vessel daemons for that long,
has its vessel suspended through drydock. Only a provider whose suspend keeps
processes and memory (`suspend_preserves_memory`) is suspended. The next
delivery to the crew resumes the vessel, waits until drydock reports it running
and its agent answers, then goes. A crew mid-turn is never suspended. The
vessel's status shows its `power`: `running` or `suspended`, and since when.

```yaml
spec:
  cost_class: metered
  idle_suspend_grace_seconds: 900
```

### Docker crews on a box behind another host's drydockd

A box that runs neither flotillad nor drydockd can still hold crews, each in a container on its own
Docker engine. The drydockd on another host, here `harbour`, makes them over SSH, and that host's
flotillad places them. Both configuration files below are `harbour`'s. `scripts/setup-fleet-host` can write
them from a description of the host ([Setting up a fleet's host](host-setup.md)).

**The instances.** In `~/.config/drydock/drydock.toml`, an `ssh_host` instance is the box, and a
`docker_engine` instance is the engine on it. The engine names the box as its `parent`, with the
path of its socket there, which for a rootless engine is under the runtime directory of the user it
runs as. Name that user in the `ssh_host` instance, since drydock opens the socket as them:

```toml
[providers.skiff]
module = "ssh_host"

[providers.skiff.settings]
address = "skiff.example"
port = 22
user = "crews"
host_key = "ssh-ed25519 AAAA..."                        # the box's public host key
identity_file = "/home/fleet/.config/drydock/skiff_ed25519"   # on harbour, mode 0600

[providers.skiff-docker]
module = "docker_engine"
parent = { instance = "skiff", endpoint = { unix = "/run/user/1001/docker.sock" } }   # 1001: crews' uid on the box
```

The settings are in drydock's [SSH host](../../drydock/docs/provider-credentials.md#ssh-host-ssh_host-rust-host)
and [Docker Engine](../../drydock/docs/provider-credentials.md#docker-engine-docker_engine-rust-host).

**The publication.** In the same file, `[publication]` names the Tender instances of the homes that may
use this drydockd ([Callers](../../drydock/README.md#callers)). `harbour`'s `daemon.toml` names the
drydockd by the same publication:

```toml
# ~/.config/drydock/drydock.toml
[publication]
audience = ["3f1c…"]     # `tender identity` on each home
name = "drydock/api"
```

```toml
# ~/.config/flotilla/daemon.toml
[[drydock.drydockd]]
socket = "/home/fleet/.config/drydock/run/drydock.sock"
publication = { name = "drydock/api" }
```

**Taking it up.** Reload drydockd after a change to `drydock.toml`
([drydock daemon](fleet-install.md#drydock-daemon)), then restart flotillad. It reads `daemon.toml`
only as it starts, and asks each drydockd for its instances only as it connects to it, so an instance
added by a reload is served from the next of either.

**The kind.** A [drydock kind](#drydock-kinds) names the engine's instance, not the box's:

```yaml
kind: FulfilmentKind
metadata:
  name: docker-on-skiff
spec:
  host_ref: ""
  pool: cleat
  cost_class: owned_idle
  realisation: drydock
  drydock: { scope: "tender/3f1c…", name: "drydock/api" }   # `tender identity` on harbour
  provider: skiff-docker
  size: { cpus: 2, memory_bytes: 6442450944 }   # 6 GiB
```

`memory_bytes` decides how many vessels fit. drydockd holds what it has granted on the box against the
box user's memory limit, or the box's own memory where that is less
([Machine memory](../../drydock/README.md#machine-memory)): with 14 GiB, two of these fit. CPUs are ceilings and are not counted.

A vessel that does not fit waits for room (#6089). It is not failed: `flotilla convoy explain` and the crew's list say
`no room on host …` with the machine, what was asked and what is held, and the convoy carries a capacity
stall. flotillad asks drydockd again when room appears, never on a timer: when a vessel it placed
through that drydockd is released, or when drydockd reports room
([`/v1/room`](../../drydock/README.md#machine-memory)), as it does when any caller's environment ends. A
drydockd from before that route reports none, so a vessel waiting on it is woken only by the daemon's
own releases. Each new connection to a drydockd asks it again, and wakes the waiting vessels, so one
updated under a running daemon is heard from then on. A size the machine could never hold fails the vessel at once, with drydockd's reason.

Waiting vessels have no order among themselves, and a waiting vessel keeps its lease, so it counts
towards `max_vessels` ([Docker vessel cap](#docker-vessel-cap)) while it waits.

**What the box needs.** Docker, and an account that accepts the SSH key, may open the engine's socket
and keeps its systemd user manager without a login (`loginctl enable-linger crews`); without
lingering, drydock does not count the box ready. A rootless engine must be able to enforce memory and
CPU limits, so systemd must delegate the `memory` and `cpu` controllers to that user; drydock makes
no container on an engine that cannot. The box needs no GitHub, registry or agent login, no
checkout and no tools of a crew's. The pull credential of the fleet's image cache is sent with each pull,
the vessel clones its repositories inside itself, its harness comes from its image, and its credentials
and flotilla's own tools are delivered into it.

### SSH hosts

An owning daemon can place a trusted, host-direct crew on an SSH host without
running `flotillad` there. Add the host to the owning daemon's
`~/.config/flotilla/hosts.toml`:

```toml
[hosts.beaufort]
hostname = "beaufort.example"
user = "gui-session-user"
ssh_host = true

[hosts.beaufort.vessel_agent]
identity_file = "~/.ssh/flotilla-beaufort"
host_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA..."
# Optional: the address when `hostname` is an SSH config alias, and the port.
# address = "beaufort.example"
# port = 22
```

The `user` is the SSH login account and the account in which the crew runs.
The remote account needs a writable `HOME`, a `XDG_RUNTIME_DIR` in its SSH
login, Git, and the selected agent adapter. SSH access must work in batch
mode. The owning daemon probes the host, publishes its stable Host identity and
a `host-direct-<host-id>` FulfilmentKind, and provisions the checkout through
its SSH connection. SSH hosts have no front door and are excluded
from contained placement. No container image is built or pulled.

Each vessel on the host runs through its own drydock vessel agent, as a Docker
vessel does (#3792). Flotilla still owns the host; the agent only carries the
vessel's commands, files, forwards and tool layers:

- The agent lives in a private directory under the login's
  `$XDG_RUNTIME_DIR/flotilla/v/`. The owning daemon copies the agent from its
  own generation through its SSH connection and starts it supervised, with
  no root. After a reboot, or once the supervisor has died, the next connect
  starts it again.
- The daemon reaches the agent through drydock's SSH transport over a local
  forward, so the host's sshd needs no configuration change. The transport
  reads no ambient SSH configuration or agent: `vessel_agent` names the
  private key file (`~` is the owning daemon's home) and pins the host's raw
  public key (an `ssh-ed25519 AAAA...` line from the host's
  `/etc/ssh/ssh_host_ed25519_key.pub`, not a fingerprint). A host without a
  `vessel_agent` table is not ready for placement, with that reason.
- The vessel's generation layer (the `flotilla` CLI and `cleat`) is pushed
  to `${XDG_STATE_HOME:-~/.local/state}/flotilla/vessels/<vessel>/`, beside
  its cleat state. These tools come from the owning daemon's generation, so
  the host must share the owning daemon's platform.
- Content-cache entries a crew needs (its pinned harness, its skill tree)
  live in one store all of the login's vessels share, durable across
  reboots: `${XDG_STATE_HOME:-~/.local/state}/flotilla/content-store/`. A
  second vessel needing an entry the store already holds sends none of its
  bytes, and the runtime directory holds only the agent, its sockets and its
  supervisor's lock. An entry that does not fit fails delivery before launch
  with `ContentStoreFull`, naming the store and its free bytes.
- The vessel's crews reach the owning daemon through `flotilla.sock` in the
  agent's directory, which the agent forwards over the daemon's own
  connection. Nothing forwards while the daemon is stopped.
- Attach goes through the agent to the vessel's cleat.
- Removing the vessel stops its agent and removes its directories; an
  unreachable host does not block teardown, and a later pass retries.
  Removal also releases the vessel's uses of the shared store and removes
  every entry no remaining vessel links, unless it was stored or fetched in
  the last ten minutes; a later removal collects those. A vessel started
  before this store existed keeps its own until its agent's supervisor
  restarts, as after a reboot.

To take a host away, remove its table from `hosts.toml` and restart the owning
daemon (#6084). As it starts, it removes the FulfilmentKind and the Host it
published for that host:

- While a convoy that has not ended is placed there, the Host stays, closed to
  crews: nothing is offered there by any kind, a start pinned there is refused
  with the reason, and the Host goes when the last such convoy ends.
- The daemon no longer reaches the host, so end its convoys first. The sessions
  and checkouts of a convoy still there stay on the host and stay recorded, and
  their removal finishes only once the host is back in `hosts.toml` and answers.
- Put back, the host is published again once it answers, and takes crews.
- A host still listed that does not answer keeps its records. So does every host
  while `hosts.toml` is missing or cannot be read: to take the last host away,
  leave the file there, empty.
- A Host or a FulfilmentKind this daemon did not publish is left as it is.

Checkouts and host probes (free space, platform, model facts) still run over
the daemon's SSH connection. Only crew sessions run on an SSH host; a
tool session, which names no vessel, is refused.

A crew on an SSH host takes the same harness path as a Docker crew
(#3655). Its session names its environment (`FLOTILLA_ENVIRONMENT_ID`), and its
harness runs from a flotilla-owned home, not from the login user's own
configuration. Homes live under the login user's durable state base,
`$XDG_STATE_HOME/flotilla` or else `~/.local/state/flotilla`, so they and the
harness's session transcripts survive a reboot. Credential material stays on
the runtime base, `$XDG_RUNTIME_DIR/flotilla` when the login has one, which a
reboot clears and the next launch fills again (#4012):

- Claude Code runs in its requester's bound home
  (`<state base>/agent-homes/requesters/<convoy>/<role>/claude`, #3907). The
  vessel agent writes the bound account's OAuth token into the requester's
  material directory
  (`<runtime base>/agent-material/requesters/<convoy>/<role>/claude`), and the
  launch reads it from there as the harness starts. Onboarding, workspace trust for the checkout and
  attribution suppression are seeded there. A Claude crew needs an account
  binding, chosen at admission from the `claude-oauth` credentials its grants
  authorize: the login user's own Claude login is not used, and a launch
  without a binding is refused with that reason.
- OpenCode runs in its requester's bound home likewise, under `opencode`, with
  the bound account's key in a file of the requester's material directory, which
  its feeder reads. The key is an `agent-service-key` credential for the service
  `opencode-go`:

  ```yaml
  consumer: { adapter: agent-service-key, service: opencode-go, account: someone@example.com }
  ```

  A launch without a binding is refused: no OpenCode login or key already on the
  host is used. Every host needs a build that knows `agent-service-key` before
  one is declared.
- Codex runs in its requester's bound home likewise, under `codex`, its
  `CODEX_HOME`. Workspace trust is seeded in that home's `config.toml`, and its
  `auth.json` is a link to the bound login's read-only copy in the requester's
  material directory. A Codex crew needs a binding as Claude's does: see
  [Codex logins](#codex-logins).
- In a captured vessel neither Claude Code's file nor OpenCode's holds the account's
  credential, only a placeholder. Purser writes the credential on the vessel's
  requests to `api.anthropic.com` for Claude Code, and to `opencode.ai` for
  OpenCode. A Codex login cannot be written so, and a Codex start on a captured
  kind is refused.
- The harness itself is the stdlib layer's pin, delivered into the home
  (`.flotilla/harness`), never a `claude` or `codex` the host has installed.
  Admission and observation read the same pin (#4093): the host offers each
  pinned harness whatever its `PATH` holds, version floors are checked against
  the pin, and `fulfilment list` and `convoy explain` show the pinned version.
- The session gets the crew image's harness environment (`DISABLE_AUTOUPDATER`,
  `DISABLE_INSTALLATION_CHECKS`, `GH_NO_UPDATE_NOTIFIER`, `LANG`), read from the
  stdlib image layers.

Flotilla never reads or writes the login user's `~/.claude`, `~/.claude.json` or
`~/.codex`.
Skills are not staged on SSH hosts yet.

#### Host supplies

Flotilla never reads the login user's shell profile on an SSH host
(#3722). Every command it runs there (probes, staging, checkout, crew
launches and attach) starts in a non-login `sh -c` with an environment flotilla
composes itself. The host's own tools are declared, not discovered from the
profile:

```toml
[hosts.b1]
hostname = "b1.example"
user = "flotilla"
ssh_host = true
supplies = [
  { name = "rust", path = ["~/.cargo/bin"], env = { RUSTUP_HOME = "~/.rustup", CARGO_HOME = "~/.cargo" } },
  { name = "gh",   path = ["~/.local/opt/gh/bin"] },
]
```

A supply holds directories (`path`) and environment variables (`env`) only,
never a script. A leading `~` means the remote user's home; path entries must
be absolute or under `~/`. A `hosts.toml` without `supplies` declares none.
Static SSH environments in `daemon.toml` take the same `supplies` list. The
format is shared with drydock's vessel agent (flotilla-org/drydock#55).

Flotilla prepares one execution context per environment, in two layers. The
**base layer** is credential-free: the composed `PATH`, the supply variables,
the locale and the harness settings flotilla gives every session. Every `~` is
resolved when it is prepared, against the home discovery found for the host;
a host whose home is unknown is not ready. The **bound layer** is a crew's
account material: credential wrapper directories, token-file variables and
harness account homes. Crew sessions run with both layers; fulfilment probes
run with the base layer only, under throwaway homes, so a probe sees the same
tools a crew does and none of its accounts.

A crew's `PATH` is composed in this order:

1. the vessel's generation layer (`flotilla` and `cleat`);
2. the credential wrappers of the bound layer (the `gh` wrapper, for example);
3. declared supplies, in declaration order;
4. the fixed system tail, `/usr/local/bin:/usr/bin:/bin`.

The vessel's agent and probes run with the same composition without the
wrappers.

Directories a login profile would have added are not on `PATH` unless
declared, so everything a crew needs from the host (Git, the agent harness,
`gh`, toolchains) must be in a supply or the system tail. Supply
variables are set as declared. A supply cannot set `PATH`, `HOME`, a `FLOTILLA_`
variable, or any variable flotilla sets for a session (such as `LANG`) or a
vessel (such as `CLEAT_RUNTIME_DIR`). Supplies describe installations only, so
a supply also cannot set a variable a harness or provider keeps its account
state in (such as `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR` or
`GH_TOKEN`). Each of these is a configuration error reported for the host, and
the host is not registered or the crew is not launched.

A crew session runs with exactly this environment: cleat starts its command
in `sh -c` with a cleared environment (`cleat launch --env-clear --env … --
/bin/sh -c …`), so no login profile runs (#4173). The harnesses' tool shells
keep it too: Codex runs with `allow_login_shell=false` and
`features.shell_snapshot=false`, and Claude Code's Bash tool runs in the bash
the session's `PATH` finds (`CLAUDE_CODE_SHELL`). A shell a person opens on the
host is still an ordinary login shell.

#### Vessel cap

An SSH host without a cap takes only convoys that pin its placement
(`--fulfilment host-direct-<host-id>`). Declare how many vessels it can hold and
it takes ordinary, unpinned placement within that cap (#3793):

```toml
[hosts.b1]
hostname = "b1.example"
user = "flotilla"
ssh_host = true
max_vessels = 1
```

The owning daemon is the only daemon that places on its SSH hosts, and it
holds the cap as it places each vessel's lease: the lease's write counts the
host's live leases, and at the cap nothing is written and the convoy waits. A
lease holds its slot until its teardown finishes, so a crash mid-teardown does
not free the slot early. A waiting convoy is placed when a lease at that daemon
ends or a host's cap changes. A host is refused at admission for a convoy that
would hold more vessels there than its cap.
Among otherwise equal hosts, placement prefers the one with the most free
slots. That figure counts every vessel an admitted convoy's workflow places on
the host, created or not, and is only a preference: a host with none is chosen
when no host has room, and its convoys wait for their leases. If a convoy's
frozen workflow snapshot record is missing, its vessels are counted from its
placement pins and convoy-wide decision instead, and the owning daemon logs a
warning naming the convoy. `convoy explain` and `fulfilment list` show each
capped host's free slots as `<free> of <cap>`. The cap counts vessels only:
memory and CPU are not considered.

The cap is read as each lease is placed. Lowering `max_vessels` holds new
leases until the host's live leases fall below it; leases already placed stay.

#### Single-tenant hosts

An SSH host's host-direct kind grants `account:host` and `network:host`,
a strict superset of a Docker crew image's `network:scoped`, so least-privilege
placement never chooses it while a Docker kind is available. A host that is a
dedicated, single-tenant machine (nothing else lives there and its user exists
only for crews) can declare so; the whole VM is then the sandbox boundary
(#4002):

```toml
[hosts.b1]
hostname = "b1.example"
user = "flotilla"
ssh_host = true
max_vessels = 2
single_tenant = true
```

Its kind's grants stay as they are, since the crew does run as the host user
on the host network. Least-privilege selection compares a single-tenant host's
grants without `account:host` and `network:host`, so for work that needs
neither its kind is a minimal alternative beside the Docker kinds, and capped
unpinned convoys spread over both. Without the declaration a host behaves as
before. `convoy explain` shows `single tenant true` for each declared
candidate.

A host-direct kind holds `display:gui-session` only while its host's probe
observes a usable GUI session (a `DISPLAY` or `WAYLAND_DISPLAY`, or a macOS
launchd GUI domain). A headless host never claims one.

#### Docker vessel cap

A daemon's own host may cap its Docker vessels with the same field, in that host's `~/.config/flotilla/daemon.toml` (#4002):

```toml
max_vessels = 6
```

The cap counts every vessel with an environment of its own, whether flotilla's
own Docker provider or a drydockd this daemon drives makes it (#5159): with six
slots, two Docker vessels and four drydock vessels fill the host. Their leases
are held to the cap as an SSH host's are, and their kinds' free slots are
counted the same way. Host-direct placements on the daemon's host are not
capped, though their vessels count in the free-slot figure. Without a cap
placement stays unbounded. The daemon reads `max_vessels` from
`daemon.toml` at startup, so a changed cap takes effect after a restart.
Placement does not rank a drydock kind by these slots: it asks
[its drydockd](#drydock-kinds) whether it has room.

#### Units of what a host has few of

Some work holds a share of something its host has few of for as long as its vessel lives. Each such
thing is a unit, named by the capability it gives, and a host lets its vessels hold **one** of each
at a time unless its settings say how many. In a daemon's own `~/.config/flotilla/daemon.toml`:

```toml
[units]
"hardware:gpu" = 2
```

and for an SSH host, in its owning daemon's `hosts.toml`:

```toml
[hosts.b1.units]
"hardware:gpu" = 2
```

The host's home counts the units its live leases hold as it places each one. Where too few are free
nothing is written, and the convoy waits until a lease there ends or the host's units change. Work
that asks for no unit is never held for one. `0` lets no vessel hold any. The daemon reads the key at
startup, and a lowered count leaves the leases already placed.

#### Work that needs a graphics card

Work that draws says so with the need `gpu:vulkan`: the issue label `needs:gpu:vulkan`, `--need
gpu:vulkan`, or a workflow role's needs. `gpu` alone asks for a card, whether or not it can draw.
Either is placed only on a host where a card that can draw was found, and holds the unit
`hardware:gpu` there.

No one declares a card. For kinds of its own Docker, each host looks for one (`/dev/nvidiactl`), and
where there is one it runs `vulkaninfo` in a crew container that has the card. A Vulkan device that isn't software is a card
that can draw. The image for that is the installation's default with the `gpu-vulkan` layer, which
the host builds by itself, once for each version of its layers. Until it is built, work that needs
the card is refused with that reason. `flotilla convoy preview --need gpu:vulkan` says why each
environment was ruled out, and `flotilla convoy <name> explain` what a waiting vessel waits for.

The card reaches a container only when its vessel's lease holds the unit. The host's Docker needs
the CDI specification of the NVIDIA container toolkit, which names the card `nvidia.com/gpu=0`: only
the first card of a host is lent.

A drydock kind's card is what its drydockd offers: a provider instance lists the devices it lends
(`drydock/README.md`, "Devices"), and a kind whose instance offers `nvidia.com/gpu=0` has the unit: that is enough for
`gpu`, and `gpu:vulkan` needs the card to have been seen to draw. flotillad finds out whether the card can draw in a short vessel of that instance, which has the
card, runs the same `vulkaninfo` and is destroyed. It looks again when the finding is five minutes
old; while a crew holds the card, what was found before stands. The kind reads its image from the
fleet image cache, as its crews do. A crew asks for the whole card. Where the instance holds
amounts to a hard limit, it asks by the card's whole memory, so that its vessel is limited too.

What gives a capability, how it is found and what it takes is declared in
`stdlib/capabilities.yaml`, shipped with the build.

#### A host that takes no crews

A fleet's home may run no crews of its own while its crews run on other machines. Say so in that
host's `~/.config/flotilla/daemon.toml`:

```toml
takes_crews = false
```

The default is `true`. The daemon reads the key at startup, so a change takes effect after a
restart. With `false`:

- The host seeds neither kind of its own, `host-direct-<host-id>` nor `docker-on-<host-id>`, and
  removes the ones it seeded before. A kind of either name that something else manages is left
  alone, and so is any other kind an operator applied for the host: delete those yourself.
- `convoy preview` and `convoy start` refuse both kinds with a reason that names the setting, at
  every home of the fleet. An unpinned request goes to another host's kind.
- Kinds on a drydockd this daemon drives place as before, wherever their machines are, and the
  host still builds images.
- Crews already on the host stay until their convoys end.

Without the key, the next start seeds both kinds again. `max_vessels = 0` is not the same: it
leaves host-direct placements open, and it counts the vessels of every drydockd this daemon
drives. An older flotillad does not know the key: rolled back to one, the host is open to crews
again.

The free-space floor below is measured on the SSH host's
`~/dev/flotilla-repos` checkout volume using its remote `df` result.

A host's daemon holds each new vessel lease on the host while the volume
containing its Flotilla state directory is below a free-space floor. The convoy
is still admitted; its lease is placed once the host's next observation finds
free space above the floor, and the refusal is logged at the host's daemon
naming the host and the remedies. The default is 20 GiB. Override it
per host in that host's `~/.config/flotilla/daemon.toml`:

```toml
[admission]
free_space_floor_gib = 50
```

The state-directory volume is the admission proxy for host capacity; checkout
paths can be configured on other volumes and are not measured by this check.
Hosts that separate those volumes should provide an equivalent capacity guard
for each checkout volume.

If Flotilla cannot identify the state-directory volume or measure its available
space, leases are held. This fail-closed behavior prevents an unavailable
measurement from silently disabling the floor.

Set the floor to `0` only when an external system provides an equivalent
capacity guard.

## Saved checkout work

A checkout's release removes it. It keeps only source edits that exist nowhere
else; a crew's outputs, such as build directories, are not kept.

- **Commits** count when they are on no remote and not in the head of a change
  request flotilla observed as merged, so a squash-merged branch whose remote
  branch was deleted is not saved. Commits made after that head are.
- **Files** count when they are a change to a tracked file, or a new file Git
  does not ignore of at most 1 MB. Generated briefs, anything under a directory
  holding a valid `CACHEDIR.TAG` (checked by its signature), and new files over
  1 MB are never read into Git.

When nothing would be lost, the checkout is removed with nothing saved. When
something would, its files become one commit on top of its HEAD, made through a
scratch index, and `refs/flotilla/abandoned/<convoy>/<checkout>` points at it in
the clone that outlives the checkout (with commits but no files, at HEAD). The
commit message names the new files over 1 MB it left out, with their sizes. A
checkout whose work cannot be saved stays. Recover the work with
`git checkout refs/flotilla/abandoned/<convoy>/<checkout>` in that clone. The
daemon log records the ref in a `CheckoutWorkSaved` warning under the
`flotilla::checkout` target.

The hourly retention sweep deletes saved-work refs older than 14 days by
default, by when the work was saved; Git's own cleanup then drops their objects.
It also deletes `.flotilla-archives/` folders that removals wrote before work
was saved as refs. Set the age in each host's `~/.config/flotilla/daemon.toml`:

```toml
checkout_archive_retention_days = 30
```

Each remote archive folder root has a five-minute sweep deadline. The remote
environment must provide GNU `timeout`; it supervises `find` and `rm` together
and kills remaining children after a five-second grace period. The client
deadline is ten seconds longer. A failed or timed-out root logs a warning and
the sweep continues with the next root. Local sweeps retain their native path.
If the environment lacks GNU `timeout`, the warning names the dependency and
asks the operator to install coreutils; no unbounded fallback sweep starts.

## Checkout removal concurrency

Checkout teardown shares a daemon-wide queue across namespaces and execution
environments. At most two removals run concurrently by default; a slot covers
saving its work and all deletions belonging to that checkout. Other removals
wait for capacity, and errors release their slot.

Set a positive limit in each host's `~/.config/flotilla/daemon.toml`, then restart
the daemon:

```toml
checkout_removal_concurrency = 2
```

The queue limits simultaneous removals, rather than deletion bandwidth. The
operator compares filesystem I/O PSI during teardown bursts after deployment
to decide whether this limit needs further tuning.

## Event relay

To receive change-request hints, configure each daemon separately in its
`~/.config/flotilla/daemon.toml`:

```toml
[relay]
endpoint = "https://relay.example.org"
install_id = "my-install"
consumer_token_file = "/home/user/.config/flotilla/relay-consumer-token"
```

The token file contains only the install's consumer token. Keep it readable
only by the daemon's account. Flotilla reads it on each connection, so rotation
takes effect on reconnect. This daemon-owned file is never staged to crews.
The daemon stores its mailbox cursor under its state directory. It tries a
WebSocket first and uses long polling if the upgrade is unavailable.

An event reads the change request or issue it names, and only what that kind of
event can have changed: a check event reads the checks alone. The read begins
after the event arrived, two seconds later, so that the events of one change are
answered together; one subject is read for events at most once every 10 seconds.

An event of a repository shows that its events arrive, and slows the regular
check of that repository's change requests to every 15 minutes; an issue's event
does the same for its issues. A connection alone, or another repository's event,
slows nothing. The ordinary check returns, and everything followed is read once,
when the connection is lost; for one repository, also when a regular check finds
a change that no event said. A retention gap reads everything followed once.

For a new pull request on a convoy's branch to be found by its event, the relay's
GitHub source must pass on the branch, as the field `head_ref`:

```json
"fields": { "action": "/action", "head_ref": "/pull_request/head/ref" }
```

Without it such a pull request is found by the regular lookup of the branch,
every 15 minutes, and the daemon warns once.

`flotilla_forge_calls_total` in `/metrics` counts the calls made to forges by the
job that made them (`caller`): `pr_event_read` and `issue_event_read` for events,
`pr_submission_read` for the pull requests crews submit against their promises,
`pr_observer_bound_batch` and `issue_observer_read` for the regular checks and
`branch probes` for the branch lookups.

### GitHub App tokens minted by flotilla.work

A GitHub App `CredentialSpec` whose source is `flotilla-work` holds no App key on
any host. The daemon mints each installation token on this host's relay install,
with the same `[relay]` endpoint, install and consumer token file:

```yaml
spec:
  consumer: {adapter: github-app, actor_login: example-crew[bot], installation_repository: example/repo}
  source: {kind: flotilla-work}
  lifecycle: refreshable
```

The relay's operator binds the install to the GitHub App installations it may use
(`relay-admin github bind`); the relay refuses any other, naming it. An
`installation_repository` is looked up among those bindings by its owner. Every
token is narrowed to the grant's repositories and permissions, as with a host-held
key. The consumer token file is read on each request, so a rotation takes effect at
once.

The source is held only on a host with `[relay]` whose consumer token file is not
empty; elsewhere delivery fails naming `[relay]`. Tokens last an hour and are
refreshed half-way, so a token already delivered outlives a relay outage of at
least 30 minutes; failed refreshes back off from 30 seconds to 5 minutes and raise
the vessel's credential attention as they do for a host-held key. A build older
than this one cannot read a `flotilla-work` declaration: author it only once every
host has rolled. The `github-app` source, with `app_id_path` and
`private_key_path`, stays for an operator who runs their own App.

### Which credential reads a project's GitHub

`flotillad` itself reads GitHub: default branches, change requests with their
checks and reviews, issues, and the check that a credential
is there before a convoy is admitted. One rule decides who makes each read:

- **A project granted a `flotilla-work` credential** is read with a token minted
  from it. The project's `CredentialGrant` is the switch; there is no other setting.
- **Every other project** is read with this host's `gh` login. A `github-app`
  credential changes how the crews work, not who reads.

A grant with a `repositories` or `repository_trust` selector covers only the
repositories it selects; the project's others stay with the host login. A grant's
`roles` do not matter here. A tracker outside the project's repositories is read
with the project's credential.

A granted project is never read with the host login instead. A refusal, a missing
permission or a flotilla.work that cannot be reached is reported naming the
credential, and says "could not be checked" when that is all that is known.
Budgets, rate limits and cached answers belong to one credential, so a limit on one
leaves the other projects reading; `flotilla host list` shows a row for each.

Two projects can name the same repository. Reads made for a known project, such as
admission's credential check, use that project's grant. Reads of the repository
itself are made once for all of them, with the credential of the earliest created
project that is granted one, and with the host login only when none is.

The tokens stay in the daemon's memory. Each is narrowed to the granted
repositories of one owner and to these permissions, all at `read`:

| Permission | What it reads |
|---|---|
| `metadata` | the repository and its default branch |
| `contents` | the commits of a change request |
| `pull_requests` | change requests, reviews, review threads and comments |
| `issues` | issues, their fields, dependencies and comments |
| `checks` | check runs |
| `statuses` | commit statuses |

The App must have all six, at `read` or `write`, and so must the declaration's own
`permissions` where it lists any. A token is not minted without them, and the error
names those that are missing. A grant's `permissions` limit its crews and not these
reads.

A read past half of a token's hour renews it. Removing the relay's binding therefore
stops the reads within 30 minutes; revoking the token, or uninstalling the App,
stops them at the next read. Removing the grant returns the project to the host
login. `flotillad` closes, merges and edits change requests only as the host login,
so those commands are refused for a granted project; its crews do them with their
own tokens. The host needs the `gh` command, but not a login, for a granted project.
`flotilla fleet check` names `gh` where it is not installed.

## Where links open

An address of the fleet's opens in a browser under its link prefix:

```toml
[web]
link_prefix = "https://pages.example/fleet"
```

Without one the prefix is `https://flotilla.work/<fleet>`, and a fleet with no
name yet has none. The root document (`GET /`) gives it as `link_prefix` and
sends a browser there, and a push to a person links under it.

## Pushes to a person

When a Message addressed to a person is admitted (a crew's question, an escalated
stall, an approval), the host publishes one ntfy notification for it on that
person's topic. Configure it in the person's home host's
`~/.config/flotilla/daemon.toml`:

```toml
[[notify.ntfy]]
person = "person:robert"
url = "https://ntfy.lab.flotilla.work"
topic = "robert-attention"
token_file = "~/.config/flotilla/ntfy-robert-token"
```

`person` names the person as `person:<name>`. Their Messages are those waiting
in a person role's inbox whose charter declares `person:<name>` (or `principal:<name>`) holds it, and
those in the fleet's `role:operator` inbox, which one person holds. The token file
holds one ntfy publishing token for the topic and is read on each publish; keep
it readable only by the daemon's account. It is never staged to crews.
`~/.config/flotilla/` paths are under the daemon's config directory, other `~/`
paths under the home directory, and relative paths under the config directory.

Each notification is titled with the conversation's title: the sender's convoy's
title, else that convoy's name, else, for a sender in no convoy, its address. One
the fleet sends about a convoy, as of a stall, takes that convoy's title. It
carries the Message's first lines, and links to `<prefix>/<message address>`,
where the prefix is the fleet's [link prefix](#where-links-open). While the fleet
has none, the push goes without a link. A Message pushes once: the host keeps
the addresses it pushed under its state directory (`notify/`) while they wait,
so a restart pushes nothing again. An answered or acknowledged Message sends
nothing more; a question that replaces it is a new Message and pushes once. A
publish ntfy refuses is not recorded, and goes out with the next change to a
person's inbox. The host pushes for every home it
follows, so configure a person's topic on one host only.

The daemon's HTTP router serves the answer page at
`/answer/<message address>`: the waiting Message and a reply box, below the last
six turns of the conversation that sent it. A Message names no conversation, so
the page finds its sender seat's newest identified AgentSession, and reads that
session's thread. It reads the live transcript through the vessel's agent while
the crew runs on this host. Otherwise it reads the shipped session log
([Session logs](#session-logs)). Posting the
reply answers the Message as `flotilla message answer` does, at the Message's
home. Only the user reaches it (the main socket, a bearer token or a browser
session from `/login`).

## Credential health

Each daemon's heartbeat probes expiry metadata for held credential material
(the ambient claude login today; declared credentials as adapters learn to
express expiry) and publishes it on the Host resource — timestamps and scope
names only, never material. Expired material refuses dependent dispatch at
admission; expired *and* near-expiry material surfaces in `flotilla host list`
and the TUI fleet health pane. Override the near-expiry warning window
(default 7 days) per host in that host's `~/.config/flotilla/daemon.toml`:

```toml
[credentials]
warning_window_days = 14
```

## Rehearsal forge execution

A rehearsal fleet can keep copied forge identities and repository URLs while
substituting the provider that serves them. Install the same host-local
`daemon.toml` binding on every rehearsal daemon:

```toml
[forge_overrides."https://github.com"]
provider = "forgejo"
endpoint_url = "https://fake-forge.rehearsal:3443/github"
token_path = "/etc/flotilla-rehearsal/tokens/github"
# Optional: extra root CAs (absolute PEM file) for this endpoint only
ca_path = "/etc/flotilla-rehearsal/rehearsal-ca.pem"
```

The key is the original canonical service URL, including an installation prefix
when present, without a trailing slash. The binding selects the Forgejo adapter,
HTTPS endpoint and absolute token file before ordinary provider/credential
selection. Builtin GitHub needs no replacement Forge record. Repository keys,
Forge definitions, Git remotes and issue sources retain their original values.
Missing override credentials refuse provider construction rather than falling
back to production credentials. `ca_path` adds the PEM certificates in that file
to the platform's trust roots for the endpoint, which a private rehearsal CA
needs where the platform verifier ignores `SSL_CERT_FILE` (macOS); an unreadable
or invalid file refuses provider construction. Removing a binding restores ordinary discovery
on subsequent provider resolution.

See the [fake forge rehearsal guide](../crates/flotilla-fake-forge/README.md)
for the installer, CA trust and dummy crew claim configuration.

## Daemon Forgejo identity

Declare each host daemon's Forgejo credential explicitly in that host's
`~/.config/flotilla/daemon.toml`. Keys are Forge IDs and values are
`CredentialSpec` names in the repository's namespace:

```toml
[credentials.forgejo]
flotilla-lab = "lab-forgejo-daemon"
```

The mapping is read whenever a repository provider bag is resolved, so new
discovery requests see the selected identity without restarting the daemon.

The named credential must have a `forgejo` consumer targeting that Forge and a
file source readable in the discovery environment. Its token file uses the
existing Forgejo provider format. Crew and governor credentials delivered by
grants are never selected implicitly, even when only one credential exists.
Without a mapping, Forgejo providers report missing authentication. A missing
or incompatible named credential reports a discovery diagnosis; startup keeps
the repository and independently discovered checkout facts observable, and
continues observing the other roots. Repository operations refuse the same
invalid declaration rather than switching identities.

Unresolved mapping keys appear as an advisory `DaemonForgejoCredentials` host
condition in fleet health. The diagnosis lists the keys and namespaces searched
for declared Forge resources, including replicated declarations. It does not
require a local checkout or block placement. Diagnosis waits for the configured
manifest source's first published pass and connected peers' Forge snapshots;
the next heartbeat clears it when a Forge declaration arrives or the mapping is
corrected or removed. Failures in the diagnostic are logged and skipped so they
do not prevent the heartbeat from publishing.

This host-local setting leaves resource schemas unchanged. Existing project-map
crew/governor declarations need no edits; enabling authenticated observation
requires a separate daemon credential declaration and this host configuration.

## Blob stores

Every daemon stores blobs by SHA-256 beneath its state directory in
`blobs/sha256/`. A blob a daemon's own tiers miss, such as the brief of a convoy
admitted at its project's home whose vessel runs here, is read from the homes it
links through their front doors and kept locally. A fleet store is optional. To
replicate local blobs to one or
more S3-compatible stores, add an entry per store to the daemon's
`~/.config/flotilla/daemon.toml`:

```toml
[[blob_stores]]
endpoint = "https://storage.example.com"
bucket = "flotilla-artifacts"
region = "us-east-1"
prefix = "installation-a"
credential_file = "/etc/flotilla/blob-store-credentials.json"
view_base_url = "https://artifacts.example.com/flotilla-artifacts/installation-a"
```

`view_base_url` is optional. It is the public viewer root through the bucket
and object prefix; the artifact digest is appended to it. Configure it only
when that URL serves blobs to readers.
Fleet sync is asynchronous, so a URL printed immediately after `artifact put`
may return 404 until the blob reaches the configured store.

Fleet endpoints require HTTPS by default. Plain HTTP is accepted for loopback
hosts (`localhost`, `127.0.0.0/8`, or `::1`) to support local development. For a
trusted non-loopback HTTP endpoint, set `allow_insecure_http = true` in that
store's entry. The daemon logs a warning naming the store for either HTTP
exception and rejects non-loopback HTTP without the opt-in at startup.

The daemon reads the credential file at startup. Its JSON object has
`access_key_id` and `secret_access_key` fields, and optionally `session_token`.
Keep the file readable only by the daemon account. It is never staged into
crew vessels. Writes complete in the local store even when S3 is unavailable;
background sync retries with backoff. `flotilla host list` and
`flotilla host status` show the pending count and last sync error. A blob outlives a failed
host only after sync reaches a fleet store. On startup, sync recovers pending
uploads from local blobs and per-store markers; later passes process new writes
and cache fills without walking the full local blob directory.

### Storage on flotilla.work

A host with [`[relay]`](#event-relay) can keep its fleet's blobs, session logs,
archive bundles and decision documents in its install's own bucket on
flotilla.work:

```toml
[[blob_stores]]
kind = "flotilla-work"
```

The endpoint, install and consumer token file are `[relay]`'s, not fields here,
and the daemon refuses to start with the entry and no `[relay]`. The endpoint
must be HTTPS, or loopback HTTP. An entry without `kind` is an S3 store, and a
host may have both. A build older than this one refuses the entry, so add it
once the host has rolled.

The daemon holds no bucket credential. It sends S3 requests to
`<endpoint>/i/<install_id>/objects`, with the consumer token in place of an S3
signature, and the relay passes them to the install's bucket. The token file is
read on each request, so a rotation needs no restart. An install whose bucket is
not set up on the relay is refused, naming the binding it lacks (the flotilla.work
README says how to add one).

Blobs over 8 MiB are uploaded in parts of 8 MiB, so a blob's size is not limited by
Cloudflare's 100 MB limit on a request. A session-log chunk is one request: a single
transcript line over 100 MB is refused and its stream stops there, with the error in
`flotilla table session_logs`.

The relay being down is what any store being down is. Each request is retried up to
10 times, for at most three minutes. Blobs wait on the host, and blob sync backs off
and tries again. A running crew's session log ships at its next flush. The log of a
vessel that ends during the outage is kept only as far as it had shipped, and a launch
decided during it has no decision document.

Artifacts have no `view_url` until the entry says where people open them:

```toml
view_base_url = "https://files.flotilla.work/<install_id>"
```

That page asks for a Cloudflare sign-in and opens only for the people the install's
Access application lists. Set it once the application exists (the flotilla.work README,
"Artifact links"): an install without one is refused there. The daemon refuses a
`view_base_url` that is not this install's path.

### Session logs

When a blob store is configured, the daemon ships each identified crew's
harness transcript to every store as it grows. A feeder's AgentSession is
identified with the thread its feeder declares; a terminal crew's with the
session id its harness's hooks report (Claude Code's and Codex's). OpenCode keeps its
sessions in a database, so its feeder writes the transcript, `conversations/<thread>.jsonl`
in the crew's home ([The ACP feeder](../../fearnought/docs/feeders.md#the-acp-feeder)). A thread the
harness moves to within the session, as a clear does, is another stream, and
the one before it is closed. A thread's log is a stream of
write-once objects under `<prefix>/sessions/<harness>/<thread>/<generation>/<seq>`.
Each object is a JSON header line followed by raw transcript bytes, cut only at
line ends. A chunk is written once `chunk_bytes` are waiting, once
`flush_interval_secs` have passed with any waiting, or when a turn ends,
whichever comes first:

```toml
[session_logs]
chunk_bytes = 262144       # default
flush_interval_secs = 30   # default
```

The daemon reads the transcript in the crew's vessel through the vessel's
agent: it looks at its length each second, and reads a part once that is due to
be written. So the write credential never enters the vessel and nothing reads the
vessel's files from the host's disk. Docker, SSH-host and cloud-sandbox vessels
have that agent. A host-direct vessel is the daemon's own host: its agent lists
and reads the transcript there, in the daemon's process, the same way.

A vessel that does not answer delays only its own crews' logs. What they wrote is
shipped once it answers again. Once the vessel is known to be gone, nothing of it
is waited for: its crews' logs end where the stores have them.

A crew whose launch stops closes its generation with a close marker. So does its
vessel's teardown: before the vessel and its agent go, it ships the
transcript's last lines and closes each of its crews' generations, waiting at
most 30 seconds. A vessel lost or killed before then leaves its generations
open.

The crew's memory files ship beside its log: once its thread is named, at each
turn's end, and when its launch stops or its vessel is torn down. They are the
files its harness keeps between sessions in its home: Claude Code's
`projects/<project>/memory/` and `agent-memory/`, and Codex's `memories/` or
`memories_v2/`. A changed file is a new object, whole, under
`<prefix>/memory/<harness>/<convoy id>/<role>/<file path>/<version>`, and older
versions are kept. The convoy id is the convoy's name and home, so memory
belongs to a role in a convoy whichever thread or vessel it runs.

A crew run as a feeder that is launched again continues its conversation. Where its harness
fails to take it up, as when its load is cut off, the launch is tried again on that
conversation, three times in all, as any launch is. Then it fails and its convoy says
why. A new conversation is started only when there is none to continue.

A crew relaunched away from the vessel it last ran in gets its harness home back
from the stores before its harness starts: the thread it resumes, checked whole
against its hash chain, and the newest version of each memory file.

While a store does not answer, the crew waits and does not start without its
conversation. Its listing says so: `starting`, with the reason "its saved
conversation cannot be read, and it waits for the store". It is tried again when
another session's log finds a store answering again, and otherwise on a backoff. The
wait has no limit and counts as no failed launch. It ends with the convoy.

A thread the store answers is missing or damaged is not resumed; the launch
starts a new one and logs why, in a warning whose fields are `launch`,
`conversation` (the convoy id and role), `harness` and `reason`. A person is told
too, where the host has a store and the harness's log is one it ships. A crew
whose last launch's log was never shipped starts a new thread in the same way; a
cloud sandbox's is not shipped, as no harness version is observed there. Lines written after the last flush of a vessel that
was lost are not in the stores, and so not in the resumed thread. A home kept in
named storage or on the host saves the write, and nothing depends on it.

A crew whose resumed thread already has its brief, as the thread's transcript
records it, is told that it was restarted instead of being given the brief again.
It is also told its capabilities now, why its last vessel was lost, and which
promises its role has kept. It is given the whole brief when it starts a new
thread, when its transcript does not show that it took up this brief, and when
that cannot be known: a brief over 64 KiB is given as the path of its file.

`flotilla table session_logs` shows each stream the host is shipping: how far
the store holds the transcript, when it last flushed, and why a stream failed.
A stream leaves the table once its shipping ends; `flotilla session-log list`
shows what the stores hold.

When a running crew has a conversation that its host is not saving, a person is
told in the inbox: one message for the host, from the fleet's `vessels` role,
with a line for each cause that names the crews it hits. For example:

```text
Conversations aren't being saved on feta:
- no harness version recorded (2 crews): work#3/coder, docs#1/writer
```

The causes are a launch that recorded no harness home or version (and whose
vessel does not say the version), a harness version whose log layout Flotilla
has not recorded, a vessel whose agent cannot follow files, a vessel that answers
and cannot give the transcript, and a store that does not open the log or refuses
a write. A store is named only when it failed. A vessel that does not answer, as
while its drydock restarts, is not a cause: its log ships on once it answers, and
the message about the vessel's agent covers one that stays away. A crew whose
vessel is lost before its log was shipped to its end is told of once, in a message
of its own that says up to when it was saved. A crew whose harness has not yet named
its thread has no conversation and is not counted. The host has one
message however many crews and causes there are: it is replaced as crews join
and causes end, and a cause that is new on the host is told afresh, also to a
person who acknowledged the earlier one. The
message is withdrawn once every such crew's log ships. A host with no
`[[blob_stores]]` ships nothing and tells no one.

`flotilla session-log list [--convoy <c>]` lists the threads the stores hold.
Each row shows the thread as `<harness>:<thread>`, the seat whose AgentSession
ran it, its generations, when its first and last chunks were shipped, and
whether its newest generation is closed. A running crew whose log the answering host
is not saving is listed after them with `not saved:` and the reason; in `--json`
it is an object with `convoy`, `role`, `harness`, `thread` and `reason`. `flotilla session-log read
<harness>:<thread> [--from <cursor>]` prints the shipped transcript about 1 MiB
at a time, checked as it was written (each generation's chunks in order, joined
by their hash chain). It names the cursor (`<generation>.<seq>`) for the next
read on stderr, and `--json` gives the page with the cursor. A crew can run both
for its own convoy only; the daemon pins a crew's read to it.

## OpenTelemetry traces

Span export is off until `[tracing]` is present in `daemon.toml`. Restart the
daemon after changing it:

```toml
[tracing]
endpoint = "http://collector:4318/v1/traces"
service_name = "flotilla-daemon" # default
sampling = 1.0                  # probability in [0, 1], default 1
```

The endpoint is the complete OTLP/HTTP protobuf traces URL. Export uses a bounded
background batch processor and flushes on graceful shutdown. Sampling uses the
trace ID so every host makes the same decision for queued work; use the same
sampling probability across the mesh. The existing logging filter also controls
which tracing spans reach the exporter.

JSON events inside spans include top-level `trace_id` and `span_id`, including
when export is disabled or a trace is not sampled. Peer command and remote-step
request envelopes carry W3C `traceparent` and `tracestate`. Message admission,
waiting, delivery attempts and receipts use a trace ID derived from the stable
message ID; retries and host changes keep that identity. Context stays in memory
and in transient envelopes, never in stored or replicated resources.

The admission root represents the logical message, with both trace and root
span IDs derived from its stable ID. Re-admission or replay exports that same
root identity again; collectors may coalesce those submissions and retain one
version of its attributes/timestamps. Root duration and export count therefore
are not admission-attempt metrics. Waiting, transport attempts and receipt spans
have fresh span IDs and remain distinct children across hosts and restarts.
This keeps a connected graph without storing parent context or introducing an
unexported synthetic parent.

The engine's qualified `/message:<id>` address normalizes to the same stable ID
used by its producer. Production unkeyed IDs hash inbox, sender, the decided
Store's home and its next admission sequence, so equal sequences on different
homes do not collide. Waiting emits on admission/state entry, not every pending
poll; the resource-backed path emits again only when phase or reason changes.

The SDK and tracing layer run even with export off, to supply JSON correlation.
Enabled spans allocate SDK state, and JSON formatting resolves context and
buffers each event; disabling export removes network/batch-export work, not
instrumentation overhead. The logging filter controls the enabled spans/events.
No routed-command latency benchmark is claimed here.

Peer ingress retains only ASCII `traceparent` and `tracestate` values of at most
512 bytes each before relaying. Empty or invalid context creates no receive
span; valid unsampled context still supplies IDs for logs.

The `otel_trace` daemon test runs the two-home router scenario with an in-memory
exporter and checks connected spans and their JSON log IDs. **Operator, after
the roll:** send one message across hosts, find its trace in the tracing
backend, and confirm its linked log lines in the log backend.

## Daemon logging

Each daemon writes structured JSON-lines to
`~/.local/state/flotilla/log/flotillad.jsonl`. The file rotates by size and
remains host-local. Configure the filter and rotation bounds in that host's
`~/.config/flotilla/daemon.toml`:

```toml
[logging]
filter = "info,flotilla_daemon::peer=debug"
max_bytes = 52428800
generations = 9
```

The defaults shown retain ten files of 50 MiB each (500 MiB maximum). At the
incident's pre-fix rate of 10 MiB per half-hour that is roughly 25 hours;
transition-only decisions should extend this substantially. Size retention
has no age guarantee: verify a 10 MiB sample spans several hours on feta after
deployment. Existing explicit rotation settings still override these defaults.

The filter uses `RUST_LOG` directive syntax. When it is omitted, the daemon
uses `RUST_LOG` and then its built-in defaults. Restart the daemon after
changing logging settings; the writer and its rotation bounds are configured
at startup.

Read local or peer logs on demand without SSH:

```bash
flotilla logs --host feta --since 2h --level warn --target flotilla_daemon::peer
```

Output remains JSONL so it can be piped directly to `jq`.

## What each operation allocates

flotillad counts every allocation, all the time, for the tracing span it was made in:

```bash
flotilla allocations              # the 40 operations that allocated most since the daemon started
flotilla allocations --top 200
flotilla allocations --json       # every operation, with the bytes it freed as well
```

An operation is a span's name, with its `task` or `kind` where it has one (`periodic image
inventory`), or the named scope whose engine reads are counted together (`replication follower`).
A command counts under its kind, never its arguments, on the host asked and on the one that runs it:
`flotilla logs` is `command query_daemon_logs`. What it reads on another thread counts for it too.
Each row counts what the operation allocated itself, less the operations inside it, so the rows
add up to the last one, the whole process. Two rows belong to no operation:

- **outside any span** is counted directly. If it is large, a span is missing.
- **in spans running now** is what is allocated and not given to an operation yet: that happens
  each time a span is entered or left.

**Most held** is the most one run of the operation held at once, of what it allocated itself and had
not freed. It is what decides how much memory the allocator keeps, and it does not add up. A run
that hands memory to another operation or thread counts it until the run ends, so this can read
high. What a run still holds at its end passes to the operation it ran in. A named scope, which may
be a loop as long as the daemon's life, starts over each time a thread enters it. Work outside any
span has no runs, and no such figure.

`/metrics` has the same figures, to rank operations over a day:

```promql
topk(20, increase(flotilla_allocated_bytes_total[1d]))
```

`flotilla_allocations_total`, `flotilla_operation_freed_bytes_total`,
`flotilla_operation_runs_total` and `flotilla_operation_most_held_bytes` have the same `operation` label.

An exported span carries `alloc.bytes` and `alloc.count`, with the spans under it, and
`alloc.self_bytes` and `alloc.self_count`, without. The logging filter decides which spans exist,
so under `warn` most allocations count for the named scope around them.

### What each part holds

The parts that keep data say what they hold now, largest first:

```bash
flotilla memory          # each part's bytes, how many things it holds, and its share
flotilla memory --json
```

The bytes are what the allocator gave each part, spare room included. What several parts share
counts once, for the one that owns it. `unclaimed` is what the process holds less what every part
claims, so the rows add up to the last one. It is below zero if the parts claim too much. A part
that cannot say what it holds has no row, and is in `unclaimed`.

`/metrics` has the same figures as `flotilla_held_bytes{part="..."}`, with `unclaimed` among the
parts, and `flotilla_held_items{part="..."}`.

Under the parts is what the allocator has from the system for them: the bytes **in use**, which are
more than the process holds, as its blocks are larger than those asked for and C libraries' are
among them, and the bytes **free**, which it keeps to give out again. They are
`flotilla_heap_in_use_bytes` and `flotilla_heap_free_bytes` in `/metrics`. On Linux flotillad has
an allocator of its own, tcmalloc; elsewhere it uses the system's, which does not say.

### Which code allocates

A recording says which lines of code allocated, and which still hold what they allocated:

```bash
flotilla allocations start               # record from now
flotilla allocations stop -o heap.pb.gz  # end it and write the profile
go tool pprof -http=: heap.pb.gz         # or open it at https://www.speedscope.app
```

`alloc_space` and `alloc_objects` are what was allocated during the recording; `inuse_space` and
`inuse_objects` are what of it was not freed by the end. A stack is taken about once in every 512 KiB
a thread allocates (`--every`), and the figures are estimates of the whole from those samples.

A recording has only what is allocated after it starts. For what the daemon has held since its
start, such as what it read from its store, start it already recording and take the profile later:

```bash
flotillad --record-allocations           # or --record-allocations=65536, for a stack every 64 KiB
flotilla allocations stop -o heap.pb.gz
```

To read a recording without another tool, list its stacks, largest first. Each is cut down to
flotilla's own functions, innermost first, and stacks that are then the same are one:

```bash
flotilla allocations show heap.pb.gz              # what was still held at the end
flotilla allocations show heap.pb.gz --allocated  # all that was allocated
```

SQLite and other C libraries allocate past Rust's allocator, so they are in no recording. The
recording's own tables, up to about 60 MB and resident as they fill, are not in it either, though
`flotilla_heap_in_use_bytes` has them.

The daemon records addresses and holds no line tables. `stop` names them on the machine it runs
on, from the daemon's own program: functions, and no lines. For lines, and for a daemon on another
machine, give it the whole program of the daemon's build, which must have the same build id. Calls in
a library are named only where this machine has the same build of it.

```bash
flotilla allocations stop -o heap.pb.gz --symbols ./flotillad
```

A Linux fleet build keeps its own for 30 days, as the artifact
`flotillad-symbols-linux-x86_64-gnu2.36` of the run that built the candidate. A Darwin build
keeps none, so its profiles name functions.

### What a store holds with nothing running

To tell what flotillad holds for its records from what running leaves, load a copy of a host's state
directory and start nothing:

```bash
flotillad store file STATE/engine.sqlite --copy-to COPY/engine.sqlite
flotillad --load-only COPY --record-allocations=4096   # prints the socket it serves
flotilla --socket SOCKET memory
flotilla --socket SOCKET allocations stop -o heap.pb.gz
```

It is composed as a running daemon is and serves the same reads, such as `flotilla table`. It runs
no command, reaches no host, reads no configuration or credentials, and writes nothing to the copy:
a command that would answers that this daemon only loads. SQLite may leave its index
(`engine.sqlite-shm`) and an empty log beside the store. A directory that a running flotillad has
open is refused, and so is an earlier build's store, which a start would move.

The store says whose it is by the one home it never heard from another host. Where that is not
clear, name the home with `--home`. Copy the directory that holds `host-id` too, and the host's own
Host record is read as its own.

## Resource manifests

The fleet charter store binds a repository, branch and path to a home host:

```toml
[manifests]
dir = "/home/alice/.local/state/flotilla/charter-stores" # private Git object cache
source = "https://github.com/example/project-map" # stable provenance identity
reconciler_root = "01J..." # stable Host resource name

[manifests.binding]
kind = "repository"
repo = "https://github.com/example/project-map"
branch = "main"
path = "flotilla"
```

Only the home host fetches and reconciles the bound branch head. It reads blobs
at the fetched commit, so an operator never needs to fast-forward a project-map
checkout. Other hosts receive authored definitions through federation. The
cache is private to the daemon and must be outside development checkouts.
`path` is relative to the repository; omit it to read the repository root.

#### The host's id

A host makes its id at its first start and keeps it in
`<state>/<machine_id>/host-id`. `<state>` is flotillad's state directory: its `--state-dir`,
or else `$FLOTILLA_ROOT/state`, `$XDG_STATE_HOME/flotilla` or `~/.local/state/flotilla`, the
first whose variable is set. `<machine_id>` is that setting of its `daemon.toml`, which
`scripts/setup-fleet-host` sets to the host's `host_name`: there the file is
`<state>/<host_name>/host-id`. Where `daemon.toml` does not set it, it is what
`/etc/machine-id` holds, or on macOS the machine's `IOPlatformUUID`.

#### A private charter on a new fleet

By default the fetch signs in with whatever this host's Git has: a credential helper,
`gh`'s login, a `.netrc`. A host with `[relay]` can sign in to a private GitHub repository
with a token minted by flotilla.work instead, and then needs no Git or `gh` login:

```toml
[manifests]
dir = "/home/alice/.local/state/flotilla/charter-stores"
source = "https://github.com/example/fleet"
reconciler_root = "01J..."
git_credential = "flotilla-work"

[manifests.binding]
kind = "repository"
repo = "https://github.com/example/fleet"
branch = "main"
```

1. Install the flotilla.work GitHub App on the charter's repository, and have the relay's
   operator bind this host's install to that installation (`relay-admin github bind`,
   [GitHub App tokens](#github-app-tokens-minted-by-flotillawork)).
2. Give the host its `[relay]`, start it once, and set `reconciler_root` to the id it made for
   itself: what its [`host-id` file](#the-hosts-id) holds.
3. Add `[manifests]` as above, and restart. `scripts/setup-fleet-host` writes both tables
   ([Setting up a fleet's host](host-setup.md)).
4. `flotilla manifest status` shows the commit that was applied, or why there is none.

It is a setting of this host because the charter is what declares credentials and grants: on
an empty store there are none. The token reads the contents of that one repository and nothing
else. It is held in memory, and handed to Git through a private file that lasts as long as the
fetch.

With the setting, no other credential is ever tried, and Git runs without this host's own
configuration, so a proxy or a certificate authority set in `~/.gitconfig` does not apply to
this fetch (`HTTPS_PROXY` in flotillad's environment does). While the charter cannot be
fetched, what was applied stays, and `flotilla manifest status` and the fleet's health say
which of these it is:

| The error says | What it means |
|---|---|
| ``the charter's `flotilla-work` credential refused: …`` | flotilla.work answered no, or GitHub stopped accepting the token; the reason follows |
| `… did not accept this host's relay token …` | flotilla.work does not know the token in the file `[relay] consumer_token_file` names, or not for the install `install_id` names. It says nothing of the App's installation |
| ``the charter's `flotilla-work` credential could not be checked: …`` | flotilla.work could not be reached or did not answer; it is tried again |
| ``<repo> refused the charter's `flotilla-work` credential: …`` | flotilla.work gave a token, and GitHub did not accept it for this repository |

flotillad does not start, and `flotillad --check-config` fails, when the setting has no
`[relay]`, no repository binding, or a `repo` that is not `https://github.com/<owner>/<name>`.
Other image layers and charters in the same repository are fetched with the same token; every
other repository is fetched with this host's Git login, setting or not.

To move a charter from a local directory to a repository, keep `dir`, `source` and
`reconciler_root` as they are and change only `[manifests.binding]` (and `git_credential`). The
resources it applied stay, and are updated in place. A changed `dir` or `source` is another
charter to flotillad.

A single laptop can bind an ordinary local directory instead:

```toml
[manifests]
dir = "/home/alice/.local/state/flotilla/charter-stores"
source = "laptop-charter"
reconciler_root = "01J..."

[manifests.binding]
kind = "local_directory"
directory = "/home/alice/flotilla-charter"
```

Local revisions are SHA-256 hashes of the ordered paths and contents actually
read. No remote or clean Git checkout is required. Source readers include
Markdown, YAML, JSON, TOML and text files; fleet manifests consume JSON/YAML
resource envelopes (`apiVersion`, `kind`, `metadata`, `spec`). Symlinked charter
inputs are refused. Local directories reject every symlink to avoid following
paths outside the source, including symlinked directories. Git ignores entries
whose names are not charter files, including gitlinks and symlinked directories;
charter-named non-regular entries are refused. Both sources require UTF-8 charter
contents, and refusal reasons identify the file.

Each source read is bounded. A read refuses a source with more than 2,000
charter files, any file over 1 MiB, or more than 16 MiB of charter files in
total; image layer directories apply the same bounds to all of their files.
Git sources are checked against tree metadata before any blob is read; local
directories are checked before a file is read. An oversized source is a source
refusal like any other: its last applied revision and records remain in place
until it shrinks.

The private cache fetches only the branch tip (`--depth=1`) and records no
refs, so advanced, rewound or force-pushed heads resolve without history. A
repository's object cache is retired once no read has fetched it for seven
days; a source still in use simply refetches its tip. Retention removes only
the cache directories Flotilla created (digest-named object stores, and the
per-source `charter-<digest>` directories of registered charters in the
sibling `<dir>.charter-cache`); other entries in the directory are untouched.

Ops members use the same reader. Declare their source in `project.yaml`, or in
`Project.spec.repositories[].charter_store`:

```yaml
name: app
members:
  - alias: app
    url: https://github.com/example/app
    roles: [code]
  - alias: ops
    url: https://github.com/example/app-ops
    roles: [ops]
    charter_store:
      host: "01J..."
      source:
        kind: repository
        repo: https://github.com/example/app-ops
        branch: main
        path: operations
```

One ops repository can hold several Projects, each declared by the
`project.yaml` in a directory of its own (for example `porthole/project.yaml`).
Register each from its directory, as in `flotilla project register
~/ops/porthole`: the repository is the checkout holding that directory, and
`flotilla project refresh` rereads the same file. A declaration in a directory
reads its ops entries from that directory: its own repository, as an ops
member, loads only the entries under it, and a `charter_store` repository
source of that member that names no `path` reads that directory. A declaration
at the repository's root reads the whole repository, as before. One
declaration backs one Project: registering a second Project from a file that
already declares one is refused, naming the Project that holds it.

#### Subpaths and issue sources

A Project lists a repository once. A member that is part of its repository
names that part as `subpath`, or names several parts as `subpaths`. It may
use one of the two fields, not both. A member with neither is the whole
repository. Crews start at the checkout root, which holds the whole
repository, and their brief names each of the Project's subpaths with its
path from the work directory they start in (`./porthole`, or
`./<checkout>/porthole` in a vessel of several checkouts).

`issue_source_bindings` is authored as the Project spec holds it. Each binding
has a `source` (`service` and `scope`), and may have `alias`, `filter`,
`exclude`, `creatable` and `create_with`. A binding for a member's own
repository refines that source, or excludes it with `exclude: true`. A binding
for any other source adds it, and must have an `alias`. A declaration that
omits `issue_source_bindings` keeps the Project's current bindings when it is
registered or refreshed.

```yaml
name: porthole
members:
  - alias: porthole
    url: https://github.com/example/tree
    roles: [code]
    subpaths: [porthole, jackstay]
issue_source_bindings:
  # The tree's own issues belong to another Project.
  - source: {service: 'https://github.com', scope: example/tree}
    exclude: true
  # This Project's issues stay where they were.
  - source: {service: 'https://github.com', scope: example/porthole}
    alias: porthole
```

#### Following one clone

A Project follows the clone it was registered from. The host records it in
`project-bootstraps.toml`, beside `observation-roots.toml`, and `flotilla
project refresh` reads the declaration and its operational entries at the
repository's default branch as that clone last fetched it, and nowhere else.
The clone's `HEAD`, its working tree and its unmerged commits never change what
a refresh reads, and neither do other clones of the same repository on the
host, before or after a restart. Refresh does not fetch: run `git fetch` in the
clone first if a merge has not reached it. A clone with no remote is read at its
own default branch. While the default branch, or the clone's fetched copy of
it, is unknown, refresh refuses, names the repository and changes nothing. The
Project's `flotilla.work/project-bootstrap-commit` annotation is the commit
read. Registering still reads the clone's `HEAD`.

Refresh runs at the Project's home. Where another host reads the ops members,
because their `charter_store` names it or because it alone holds a checkout of
them, the home has that host read them again and send the standing roles they
declare. The answer says the roles were applied, or names that host and why they
were not sent, and says `already current` only when they were applied.

When a Project's home moves to another host, a standing role's open convoy stays
at the old home, and so does each workflow only that host materialized. The new
home can change neither. A refresh then says what did not apply, which convoy
holds it and on which host, and what to run: `flotilla convoy abandon` and
another refresh for a convoy, and `flotilla manifest delete WorkflowTemplate`
and another refresh for a workflow.

The daemon writes `project-bootstraps.toml`, which rejects unknown fields:

```toml
[[projects]]
namespace = "flotilla"
name = "porthole"
repository = "22rp9ojmlvbf96uha1soamh0g7ipgrsf3351tekill6s44cp7omg"
checkout = "/home/me/ops"
```

If the followed clone is gone, or no longer holds the Project's bootstrap
repository, refresh refuses and names the missing clone; register the Project
again from the clone it should follow. Registering a Project from another
clone is that move, and the reply says so (`project registered: porthole (2
members); moved from /home/me/ops`). A Project registered before the host kept
this record follows the one clone of its repository among the host's
observation roots, preferring a unique main checkout; with several, refresh
refuses, naming them, until the Project is registered again from one.

The designated host reconciles these ops stores periodically without an ops
checkout. Use `kind: local_directory` and an absolute `directory` for local ops
inputs. A project's ops stores must share one home host so the operational
materializer can validate their combined declarations before writing.

Every authored record carries its input revision as provenance. Run
`flotilla manifest explain <kind> <name>` to inspect its source, path and commit
(or local revision). `flotilla manifest status` includes each source's last
applied revision and refusal reason; source refusals also raise fleet-health
attention. Fetch and parse failures retain the last applied revision and its
records. Pre-roll `flotillad validate --from-daemon` reads the same bound heads,
using raw inputs and the candidate binary's parser.

A document that needs another to be there first, as a `FleetDesignation` needs its Project and a
Project its `parent`, is applied after it when one revision declares both, whatever their files are
called. One that needs a record neither the revision nor the store holds is refused.

Reconciliation remains additive for fleet resource envelopes: removing a file
does not delete its object. Live drift and unmanaged objects remain subject to
the existing explicit sync/adopt controls. Repository-bound adoption refuses to
write into the private cache: commit changes to the bound branch instead.
Write-through and branch promotion remain future work; the repository/branch
binding identifies their eventual destination.

Previous-generation `[manifests]` configurations without `binding`, and ops
members without `charter_store`, remain readable under ADR 0047. An unbound
`[manifests]` root follows its `source` repository's branch itself (#4862): the
daemon fetches `source` into its private cache (`<state dir>/manifest-sources`)
at the branch the checkout at `dir` has checked out, and reads the path of
`dir` below that checkout's top level. The checkout's HEAD and working tree are
never read, so pushed manifest changes reach the store without anyone pulling
the checkout; `source` must therefore be a repository Git can fetch. A local
directory read as it stands is only an explicit `local_directory` pin. Add
explicit bindings to project-map and ops configurations when rolling this
change. Omit `[manifests]` to disable the fleet store.

## Credential grant permissions

For each credential on a vessel, matching `CredentialGrant` resources must all
list that credential in `permissions`, or all omit it. Mixing the two refuses
admission: the error names the credential and both grants and asks you to make
the unlisted grant explicit. An explicit empty map requests no permissions.
Unlisted-only grants use the credential spec's maximum; explicit grants union
their permissions and are capped by the spec.

Validate the complete manifest directory before applying grant edits, so the
check can compare grants across files:

```bash
flotillad validate /path/to/project-map/flotilla-manifests
```

Permission maps are resolved at admission and retained in the convoy snapshot;
repository scopes re-resolve during refresh. Spec edits are read during fresh
credential preparation, while periodic token refresh retains the snapshot or
prepared request's permissions.

### A task crew's access to GitHub

A convoy of the `task` workflow delivers a report, so its crew, role `worker`,
reads GitHub and cannot write to it. Admission lowers what its grants give to
`actions`, `checks`, `contents`, `issues`, `metadata`, `pull_requests` and
`statuses`, each at `read`. A `gh` login, or a Git token for github.com, cannot be
lowered and is withheld. A start that promises a pull request (`--promise pr:LABEL`)
keeps what its grants give, as every other workflow does.

A grant still has to cover the crew. One without `roles` covers `worker` already;
where a project's grants name roles, add one for it with the credential its other
crews use:

```yaml
apiVersion: flotilla.work/v1
kind: CredentialGrant
metadata:
  name: github-task-read
spec:
  selector:
    projects: [my-project]
    roles: [worker]
  credentials: [github-app]
  permissions:
    github-app:
      checks: read
      contents: read
      issues: read
      metadata: read
      pull_requests: read
      statuses: read
```

A crew no grant covers is told in its brief that it has no access to GitHub. Crews
that share one environment need the same permissions on a credential, so a task crew
and a crew that writes cannot share one with the same App credential.

## Dependencies

Flotilla auto-detects available tools. Nothing is strictly required beyond git, but more tools unlock more features.

| Tool | Purpose | Required |
|------|---------|----------|
| [git](https://git-scm.com/) | Repo detection, branches, worktrees | Yes |
| [gh](https://cli.github.com/) | GitHub PRs and issues | No |
| [claude](https://docs.anthropic.com/en/docs/claude-code) | Agent sessions, branch name generation | No |

## Checkout paths

The Repository spec can override the path template used when creating worktrees:

```json
{ "vcs": { "git": { "checkout_path": "{{ repo_path }}/../work/{{ branch | sanitize }}" } } }
```

## Review bot feedback

Set the GraphQL login of the GitHub review bot in `~/.config/flotilla/config.toml` if it differs from the default `claude`:

```toml
[change_request]
review_bot_login = "review-helper"
```

Only comments from that bot identity are treated as bot review feedback. Other bot comments do not wake a crew.

The crew App identity is separate from `review_bot_login`. Set `consumer.actor_login`
on the GitHub App `CredentialSpec` to its REST bot login, such as
`example-crew[bot]`. The credential adapter exports that value as
`PR_SHEPHERD_AS` to crews, and change-request observation uses the same
declaration to recognize their address markers. Project-map credential
manifests that author GitHub App credentials must add this field in the same
roll; old stored specs still decode without it.

A crew's commits are by the bot of the App whose credential it holds. flotillad asks
GitHub for that bot with the App's own installation token, which returns the login and
the user id its address needs (`<id>+<login>@users.noreply.github.com`), once per
installation while it runs, so there is nothing to set; a delivery whose look-up fails
is retried like any other. A crew that holds no GitHub App credential commits as
`flotilla-crew <flotilla-crew@flotilla.invalid>`, which no forge links to an account.
The identity is delivered as Git's four `GIT_AUTHOR_*` and `GIT_COMMITTER_*` variables
and in the crew's Git configuration, and a session's declared environment does not
replace it.

A crew's issue can live in a GitHub repository its code token does not reach: a
convoy dispatched with `--issue-scope flotilla-org/wheelhouse` for a project whose
code is in `flotilla-org/flotilla`. Beside the code token, such a crew then holds
an issues-only token: minted by the same App installation for those trackers
alone, with `issues` at the level the code token holds it, `write` or `read`, and
nothing else (GitHub adds `metadata: read`). It
is written as `issues-token` next to the code token, with the trackers it reaches
listed in `issues-repositories`, and refreshed and withdrawn with it. The crew's
`gh` wrapper uses it for a call that names one of those repositories (`-R`,
`--repo`, a github.com URL, a `repos/OWNER/NAME` API path, or `GH_REPO`) and the
code token for every other call; Git only ever has the code token. The tracker
comes from the convoy's issue, so a convoy with no issue, or whose issue's
repository the code token already reaches, gets nothing extra. None is minted
when the credential's permissions leave out `issues`, when the tracker
belongs to another account than the code repositories (one installation token
names only its own account's repositories), or for a vessel whose credentials an
egress proxy holds. Forgejo credentials are user tokens that flotilla does not
narrow to repositories, so a crew reaches a Forgejo tracker whenever the
credential's user can.

To observe whether review is requested from the operator, set the operator's forge login in the same section:

```toml
[change_request]
operator_login = "your-login"
```

When this is unset, `review_requested_from_owner` remains Unknown rather than assuming that the repository owner is the operator.

## Attaching to a terminal

`flotilla attach REFERENCE` selects one running terminal session from a daemon's described
tables and views it with the client its facet's recipe names (`cleat` for a `cleat-session`
facet), over this host's Tender Binding of the publication the facet's endpoint names. It works
from any host whose Tender reaches the publishing host, including one that is only dialled
into: it reads no `hosts.toml` and opens no SSH route to the session. Pair the hosts' Tender
instances as [fleet install](fleet-install.md) describes, and list the viewer's among the
[fleet's homes and people](#the-fleets-homes-and-people): a terminal is published to them alone.

The reference is an address (a session, `host:<home>/terminal:<name>`, a role, vessel, convoy,
project or host, or a lenient short form such as `convoy/<name>`); `role@project`, the
project's standing convoy of that role, as everywhere in the CLI; a terminal or agent session
name; or a convoy name, `convoy/role`, `convoy/vessel/role` or a role, a vessel named by the
work its workflow names. A reference to a whole running convoy selects its entry, its
workflow's first vessel's first crew member, until that crew has finished: while the entry's
session has yet to run it selects none, whichever of the convoy's sessions started first, so a
convoy start's attach always opens the entry. Otherwise exactly one running session must match.
When several do in one convoy, the convoy's entry is selected; otherwise they are refused and
listed. When every match has ended each is named with why. `--watch`, `--strict` and `--take`
choose the seat, which the client enforces. A dropped connection reconnects to the same session
after a backoff, which starts again once a connection has lasted. A daemon or Tender that
cannot be reached, as while it restarts, is reached again after the same backoff; an open
client keeps its seat meanwhile, so a fleet roll does not end the viewer. While this host's
Tender has no available Binding of the terminal the viewer waits, and after five seconds says what
it waits for and as much of why as that Tender tells: whether this host publishes the terminal
itself, or why its Binding is unavailable. It waits the same way while nothing answers at an
available Binding: flotillad forwards the terminals of vessels, so they go with it as it restarts,
and the viewer opens the terminal again as soon as it is forwarded. `flotilla host list` shows what the host that runs the
terminal reports. When the session
ends the viewer stops and says what ended it, or with `--follow` selects again by the reference,
waiting while nothing matches. A convoy the reference names that fails, is abandoned or ends in
any other terminal phase, or is deleted, stops the viewer, naming it, whether it was viewing or
waiting; this is how a convoy start's attach learns its work failed.

The viewer ends when it is told to, whether it is starting, waiting or connected: by `SIGTERM`,
`SIGHUP`, `SIGINT` or `SIGQUIT`, whose effect its exit then shows, or by its input closing (exit 1),
as when its terminal goes away. It ends its client first, and leaves the terminal as it found it. What
was piped in before a pipe closed is the client's: the viewer waits to open one for it, and ends as the
client reads to its end. A tool a convoy runs opens as its crew does, by its role or the session name
the convoy shows.

`--json` prints the facet selected without viewing it: `{address, recipe, endpoint}`, the
endpoint's fields as the `terminal_session` table describes them. A refusal prints its `message`
and kind (`refusal`) with the structured `matches` (each `address`, `recipe` and, for one that
has ended, `reason`), and exits 1.

With [another daemon named](#the-daemon-a-client-uses), the tables are read from it, through this
host's Tender or `ssh … flotilla daemon-bridge`, and the Binding is still this host's Tender's, so the viewer is
the same on every platform.

### Windows viewers

On Windows the viewer is the same: `flotilla attach` reads the tables from a daemon, here
usually another host's through native Windows OpenSSH, and opens `cleat` on this account's
Tender Binding, a named pipe. For example, in PowerShell:

```powershell
$env:FLOTILLA_DAEMON = "ssh://crew@kiwi"
flotilla attach coder@flotilla
```

Run Tender for the account on the Windows machine and pair it with the fleet's instances, as
[fleet install](fleet-install.md) describes; no `hosts.toml` entry is needed. Use Windows
Terminal (ConPTY), with `ssh.exe` and a Windows `cleat` client on PATH. Authenticate and accept the daemon
host's key with an interactive `ssh crew@kiwi` first: the table bridge uses batch
authentication, and the remote account must find `flotilla` in its login-shell PATH. The
viewer inherits the real console handles; Flotilla scopes raw input mode to the `cleat` child
and restores it after exit or a spawn or wait error.

`flotilla environment ENV shell` starts a login shell in a live environment, at the
environment's home, as a terminal session in no vessel (in its `cleat` pool), then waits for it to start and views it
as `flotilla attach` does. An unknown or not-live environment is refused, naming why. `--json`
prints the new session's address without viewing it.

## Message adoption gate

Before rolling a generation that retires Message adoption shims, run the candidate
on **every participating host**, against that host's old daemon:

```sh
/path/to/candidate/flotillad --socket /path/to/daemon.sock validate --from-daemon
```

The raw-inventory gate reports the store, namespace, kind, and name of remaining
legacy terminal receipts, terminal queues, convoy authority queues, and unresolved legacy
launch witnesses. Resolve each reported record using the running adoption generation
and explicit operator decisions before retrying. Do not erase uncertain launches
or treat the absence of a terminal as proof of non-submission. All hosts must pass;
keep stale authorities stopped so they cannot republish old queues. The crew's
injected tests prove the gate and storage behavior; these host checks remain the
operator's live acceptance step. Historical golden fixtures remain unchanged.

## Continuing an existing branch or PR

New convoys refuse occupied branch names by default. `convoy start` checks the
branch before it admits the convoy: a branch that a change request (in any
state), a live Checkout or a live convoy already holds is occupied. An explicit
`--branch` that is occupied is refused there, naming what holds it. A branch
admission generates from the issue or name is suffixed (`-2`, `-3`, ...) until
it is free, so a second convoy on the same issue never inherits the first's
merged branch. A forge this host cannot ask is passed over at start; the
checkout's own check still asks the home that observes it. A convoy that fails after admission stays in the whole
fleet's `convoy list` for 24 hours after it was admitted, with its reason,
after it has retired.

To deliberately continue existing work, opt in when starting its replacement
convoy:

```bash
flotilla convoy start --project flotilla --continue-pr 2866 --workflow single-agent
flotilla convoy start --project flotilla --continue-branch fix/wip --workflow single-agent
```

Continuation fetches the existing remote branch at its current tip, sets its
upstream so crew pushes update it, and binds any existing open PR as `produces`.
The crew must update that PR rather than opening a replacement; settlement
waits for the existing PR. `--continue-pr` resolves the head and base from the
forge. `--continue-branch` requires a single-repository Project and also works
when the branch has no PR. Use `--workflow` to choose implementation work;
PR-first starts otherwise select the shepherd workflow.

Both options conflict with `--branch`, `--pr`, and each other. A live convoy
holding the branch or PR refuses continuation. Terminal or deleted convoys
release the binding. Merged/closed PRs refuse continuation; reopen a closed PR
explicitly on the forge first. Continuation requires a remote branch: push WIP
before dispatch. Git refuses an occupied physical worktree or local commits
outside the remote history; preserve that work before retiring its checkout.
See [recovery](development.md#rehydrating-work-after-host-loss).

## Cleat submission guard

Crew turns use cleat's atomic paste-and-Enter transaction, guarded by a fixed
two-second controller quiet window (`--controller-idle 2s`); there is no setting
for it. A controller input refusal keeps the turn queued for retry. Screen
classification still decides readiness; a composer-empty guard will follow when
cleat supports it.

This requires the fleet-pinned cleat with `--submit` and `--controller-idle`;
unsupported flags remain visible transport errors, with no unguarded fallback.

Legacy explicit composer-clearing retries send C-c before submission. If the
following guarded send refuses, that legacy operation is held as ambiguous
because the clear has already written input; it is not automatically repeated.
