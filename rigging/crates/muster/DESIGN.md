# Muster: design

This is the design of the `muster` crate, with Robert's [decisions](#decisions) of 29 December 2026
worked in. The crate has the records, the signing and the rules. It has no network, clock or
database. `muster-sqlite` keeps the changes in a file, and flotilla's homes and people's machines
are what use it so far (flotilla-org/flotilla#5370).

Muster answers one question: **which person, agent or service does this key belong to?** It says
who exists, not what they may do.

It keeps two kinds of record, both made of signed changes:

- **A person's device list** is the devices that are theirs, and each change to that list. It holds
  nothing about what the person did, and names no fleet they are in.
- **A fleet's roster** is the people, agents and services in the fleet, and each change to that. It
  holds nothing about what any of them did, and none of the fleet's work or settings.

**A keeper** is any machine holding a copy of these records. A fleet's flotillad machines are its
keepers to begin with. Every keeper can check a record for itself, so it doesn't matter who copied
it there.

**In short**

- A device list starts on the person's first device. The hash of its first change is the person's
  permanent id. No server is involved.
- Signatures are **Ed25519** in a **DSSE** envelope, over CBOR.
- Changes made at the same time merge by fixed rules. Removing beats adding, and the recovery code
  beats every device.
- In two cases the records can't show what came first. A keeper then stays with what it had, and a
  person settles it.

## Names

Addresses come from `rigging-address`. Muster declares four kinds and uses no qualifier.

| Thing | Address |
|---|---|
| Person | `person:ea60e659…` (64 hex digits) |
| Device | `person:ea60e659…/device:0d9cb1aa…` (SHA-256 of its key, as Tender names instances) |
| Agent | `agent:af157f96…` |
| Service | `service:9ae4e014…` |

Other programs store the id. People type and see the short name, `robert`, which is looked up
in the fleet at hand. A short name is at most 32 characters, so it can't be mistaken for an id.
flotilla already has `person:`, and would add the other three kinds to its own grammar.

## Records

Their exact shapes, with what each field means, are in [`src/records.rs`](src/records.rs); the keys
and ids are in [`src/ids.rs`](src/ids.rs). Ids and keys below are shortened. The examples are shown
as JSON; what is signed is CBOR. The [test vectors](tests/vectors.json) hold one of every record,
byte for byte.

### Common parts

- A **key** is `ed25519:<64 hex>`. The key fixes the algorithm.
- An **id** is 64 hex digits: the SHA-256 of the exact bytes that were signed. A person's id is that
  of the first change in their device list, a fleet's of the first in its roster, and an agent's or
  service's of the change that added it.
- A **short name** is 1 to 32 of `a-z 0-9 -`, starting with a letter.
- **`Signed`** is a DSSE envelope. Its payload is kept and copied exactly as signed, never encoded
  again. Its type is `application/vnd.muster.device-change.v1+cbor`, or `roster-change`, or `offer`.
- **`Offer`** says "I agree to be added here" and is signed by whoever is being added. It names the
  person or fleet it is for, which no other accepts, and each is used once.

### Person and device

A person is worked out from the changes, and never signed itself. A device's `key` signs changes;
`seen_as` lists other keys it connects with, such as its Tender instance's. Every fleet the person
joins can see its label.

```json
{"id": "ea60e659…", "devices": [
  {"label": "kiwi",  "key": "ed25519:73dd2f5a…", "seen_as": ["ed25519:f7e68260…"]},
  {"label": "phone", "key": "ed25519:2c906696…"}]}
```

Every key in `seen_as` also signs the device's first change or offer. So nobody can list a machine
that isn't theirs.

### Membership, agent and service

Agents and services have one shape, a *worker*. `kind` decides its address, `agent:` or `service:`,
and so what people are told they are dealing with.

```json
{"person": "ea60e659…", "name": "rob"}
{"kind": "agent",   "label": "Claude on kiwi", "works_for": "person:ea60e659…", "keys": ["ed25519:3e77e508…"]}
{"kind": "service", "label": "issue relay",    "works_for": "project:flotilla", "keys": ["ed25519:f5a1e8dd…"]}
```

`works_for` is a `person:` or `project:` address, and Muster doesn't look inside a project's.
A worker's id is the id of the change that added it. Working for someone else means
being added again, with a new id. Every worker has at least one key.

### Changes to a device list

`list` is missing only in the first change. `after` holds the newest changes the author had seen, `by`
is a device's key or the recovery code's, and `at` is the author's clock, shown but never used to
decide anything. `recover` replaces the whole device list and the code.

One whole change, then the `action` of the others:

```json
{"list": null, "after": [], "by": "ed25519:73dd2f5a…", "at": "2027-01-04T10:01:00Z",
 "action": {"type": "begin", "code": "ed25519:3b11147c…",
            "device": {"label": "kiwi", "key": "ed25519:73dd2f5a…", "seen_as": ["ed25519:f7e68260…"]}}}

{"type": "add-device", "offer": <signed by 2c906696…:
    {"to": "ea60e659…", "nonce": "45569da5…", "offer": {"label": "phone", "key": "ed25519:2c906696…"}}>}
{"type": "remove-device", "device": "ed25519:73dd2f5a…"}
{"type": "recover", "devices": [<offer signed by the new laptop>], "code": "ed25519:<new code>…"}
```

### Changes to a roster

The same, made by one of a person's devices. A `settle` means "we take their device list as of here".

```json
{"roster": null, "after": [], "at": "2027-01-04T10:13:00Z",
 "by": {"person": "ea60e659…", "device": "ed25519:73dd2f5a…"},
 "action": {"type": "begin", "label": "lab", "nonce": "a51146d3…",
            "first": {"person": "ea60e659…", "name": "robert"}}}

{"type": "add-person", "offer": <signed by 2c906696…:
    {"to": "e0adca99…", "nonce": "58393216…", "offer": {"person": "ea60e659…", "name": "rob"}}>}
{"type": "rename-person", "person": "ea60e659…", "name": "robert"}
{"type": "remove-person", "person": "ea60e659…"}
{"type": "add-worker", "offer": <signed by 3e77e508…: the agent above, to the fleet>}
{"type": "add-worker", "offer": <signed by f5a1e8dd…: the service above, to the fleet>}
{"type": "remove-worker", "worker": "af157f96…"}
{"type": "settle", "person": "ea60e659…", "heads": ["4c9fe9ae…"]}
```

**Who may sign these today:** any device of any person in the fleet, as flotilla-org/flotilla#5370
asks. The one exception is that an agent or service working *for a person* is added only by that
person's own device. Agents and services sign their own offers and nothing else. This
rule is one function in one place, so it can be replaced without touching the records.

### The answer

`who(fleet, key)` takes the SHA-256 of a key, as Tender has it, and answers with one of:

- a **person**, their device, and their short name, which is missing if they aren't in this fleet;
- a **worker**, its kind and whom it works for;
- **`NotKnown`**;
- **`Contested`**: two people or workers list this key.

`NotKnown` and `Contested` are answers in their own right, and no caller may turn them into a
person. An agent whose person has left the fleet is `NotKnown`.

## The signing scheme

**Ed25519** ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032)) makes the signatures, and
**DSSE 1.0** ([protocol](https://github.com/secure-systems-lab/dsse/blob/master/protocol.md)) says
what bytes are signed.

- **It signs the bytes as sent.** A keeper checks the signature before parsing, and no two programs
  need to agree on how to re-encode a record. DSSE gives
  [this as its reason to exist](https://github.com/secure-systems-lab/dsse/blob/master/background.md).
- **The type is signed too.** A signed offer can't be passed off as a change, or as another
  program's message.
- **Several keys can sign one payload.** A device and its Tender key do that here, and two-person
  approval could later.
- **It is small.** The signed string is one line of text before the payload. The tree already has
  `ed25519-dalek`, and Tender's instance keys are Ed25519.

Two rules on top:

- **One strictness.** RFC 8032 leaves edge cases on which
  [libraries disagree](https://hdevalence.ca/blog/2020-10-04-its-25519am/), and two keepers must not.
  Muster always uses `ed25519-dalek`'s
  [`verify_strict`](https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html).
  It also refuses a key that is weak or spelled a second way. An envelope carries exactly the
  signatures it needs: one missing, one extra or one twice is refused. Any other implementation has
  to match the test vectors.
- **The key names the algorithm,** and an unknown one is refused. A second algorithm can be added
  without a message ever choosing how it is checked.

The CBOR is `flotilla-cbor`, a rigging crate despite its name. Each content has one encoding, the
[deterministic](https://www.rfc-editor.org/rfc/rfc8949#section-4.2.1) one with every field as in the
vectors, and any other is refused. So no two programs can read the same bytes differently. Only a kind
of change this build doesn't know goes unchecked for that, as it can't write one to compare.

**The recovery code** is 12 words from the [BIP 39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki)
list: 128 random bits and a checksum that catches most mistyped words. An Ed25519 key is made from
those bits with HKDF-SHA256 ([RFC 5869](https://www.rfc-editor.org/rfc/rfc5869)), no salt, and
`muster recovery code v1` as its info. Only the key's public half is recorded.

### Turned down

| Scheme | Why not |
|---|---|
| [COSE](https://www.rfc-editor.org/rfc/rfc9052) (signed CBOR) | The closest runner-up. Its headers are maps with integer keys, which `flotilla-cbor` refuses, so it needs a second CBOR reader. Its other options are ones we'd forbid. |
| [JWS](https://www.rfc-editor.org/rfc/rfc7515) (signed JSON) | The message says how to check itself, and [RFC 8725](https://www.rfc-editor.org/rfc/rfc8725#section-2.1) lists the attacks that led to. |
| [SSH signatures](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.sshsig) | Sound, and `ssh-keygen` can check them. But it brings SSH's key formats and invites reuse of login keys. |
| P-256 as the first key type | Needed only for keys held in Apple's Secure Enclave, which [takes nothing else](https://developer.apple.com/documentation/security/protecting-keys-with-the-secure-enclave). It can be added later as a second type. |

Whole identity systems, whose ideas are used but not their code:

| System | Taken | Why not all of it |
|---|---|---|
| [Keybase](https://book.keybase.io/docs/server) | Signed changes per person, devices vouching for devices, a paper key | Its server puts all changes in one order |
| [did:plc](https://web.plc.directory/spec/v0.1/did-plc) (Bluesky) | The id is the hash of the first change; a stronger key can undo a weaker one's changes | Its server's clock decides, with a 72-hour window |
| [KERI](https://trustoverip.github.io/kswg-keri-specification/) | "First seen wins", for the two cases below | Needs witnesses to agree across machines, and is far larger |
| [Keyhive](https://github.com/inkandswitch/keyhive) | Changes form a graph and merge without a server | Pre-alpha and unaudited; leaves identity and recovery out |
| [p2panda-auth](https://p2panda.org/2025/07/28/access-control.html) | Its "strong removal" rules, nearly as they stand | Has no recovery code, and brings access levels we aren't deciding yet |

### Limits

These decide what is valid, so changing one changes the format.

| Field | Rule |
|---|---|
| A payload | At most 64 KiB, 16 levels deep and 1,024 items in one list or map |
| `label` | 1 to 64 characters, not all spaces, none invisible or reordering |
| `nonce` | 32 lowercase hex digits |
| `at` | 1 to 40 printable ASCII characters |
| A new recovery code | Not a key that device list has had before |

## Flows

### First device

1. The device makes its key and the recovery code, and shows the 12 words and the person's id to
   write down. Neither the words nor the code's private key are kept.
2. It writes `Begin`. **Signed by the device's key, and by its Tender key if it lists one.**

The person now exists, with no network and no fleet.

### Approving a new device

1. The new device learns the person's id, by scanning or pasting it from an existing device.
2. It makes its key and an offer to that person. **Signed by the new device, and by its
   Tender key if listed.**
3. The offer goes back by any route. Both screens show the same 24-digit check number, made from
   the offer. The person compares them, which catches an offer swapped on the way.
4. The existing device writes `AddDevice` holding the offer. **Signed by the existing device.**

One message goes each way, so it fits the invite and reply of flotilla-org/flotilla#5369.

### Removing a device

1. Any remaining device writes `RemoveDevice`. **Signed by that device.** From then on the removed
   device's keys are `NotKnown`.
2. The same device writes `Settle` in each of the person's fleets. **Signed by that device.** It
   fixes which of the removed device's earlier fleet changes stand, such as people it approved.

### Every device is lost

1. On a new device the person types the 12 words. The device works out the code's key and gets
   the device list that names it, from a keeper or through anyone in one of their fleets.
2. The device makes its own key and an offer, then a new code, and shows its 12 words.
3. It writes `Recover`, listing only itself. **The change is signed by the old code; the offer
   inside is signed by the new device.**
4. It writes `Settle` in each fleet. **Signed by the new device.** A device that has only just got
   the records can't tell what the lost ones did before they were lost, so it shows the person
   those changes and they say which to keep.

The id, memberships and names are unchanged, and every earlier device is off the list. The old
words are spent and should be destroyed. This needs one surviving copy of the device list, which
every keeper in every fleet they are in holds.

Replacing the words with devices still in hand is the same change, listing those devices, each with
a fresh offer.

### Starting a fleet

1. The first person's device writes the roster's `Begin`, naming them. **Signed by that device.**
2. The fleet's id goes in the fleet's settings. That is how a keeper knows which roster is its own,
   and that another one called "lab" isn't.

### Joining a second fleet

1. One of the person's devices makes an offer holding a `Membership`, with the name they'd like.
   **Signed by that device.** It travels with the person's whole device list.
2. Anyone in the second fleet writes `AddPerson` holding the offer. **Signed by the approver's
   device.** If the name is taken, it is refused and the person offers another.

The same id and device list now serve both fleets. A device added later is written once, in the
device list. The person's devices bring each fleet the new change when they next connect.

### An agent gets a lasting identity

This is for longer-lived agents, such as governors. An ordinary crew session gets no identity here;
flotilla's own record of the session is its name.

1. **The agent asks.** Finding it has none, it makes a key and an offer to the fleet's roster, with
   its label, who it works for and the key. **Signed by the agent's key.** The offer travels as an
   ordinary question to a person; Muster doesn't carry it.
2. **The person sees** what is being asked, and that the agent wrote it:

   ```text
   An agent asks for a lasting identity in lab
     It calls itself   flotilla governor
     It works for      project flotilla
     Check number      4821 0937 5516 2204 7713 0968   (the agent shows the same one)
   Approve · Refuse
   ```

   The program showing this adds what it knows itself, such as the machine and session that asked.
3. **The person approves.** Their device writes `AddWorker` holding the offer. **Signed by the
   person's device.** If the agent is to work for a person, only that person can approve it. For a
   project, anyone in the fleet can.
4. **Or refuses.** Nothing is written, and the agent carries on without an identity.

The agent belongs to that fleet alone and is listed in its roster, never in its owner's device list.
In a second fleet it asks again and gets another id. It does the same if it loses its key. Anyone in
the fleet can end it with `RemoveWorker`. A service is added the same way, by whoever sets it up.

## Two keepers, different orders

**Keepers swap changes, never conclusions.** Each keeps every valid change and works out the answer
from the set. Two keepers with the same set give the same answer whatever order it arrived in, apart
from the two cases below. A change that follows one the keeper hasn't got, or whose author's device
it hasn't heard of, waits until that arrives.

**Whether a change is refused depends only on the changes it follows,** so no keeper keeps one that
another refuses. Everything else about a valid change is whether it *counts*.

A change's `after` shows what its author had seen. Two changes are *concurrent* when neither
follows the other.

| Concurrent changes | Result |
|---|---|
| Two additions | Both count |
| A removal, and an addition made by the device or person removed | The removal counts; the addition doesn't |
| A removal and a second approval of the same device or person | Removed; they can be added again afterwards |
| Two devices or people remove each other | Both are out |
| `Recover`, and anything any device did | `Recover` counts. Device changes that don't follow it don't |
| Two people given one short name | Both are in. The name finds nobody until one is renamed; they show as `sam (ea60…)` and `sam (8a1b…)` |
| Two renames of one person | The change with the lower id wins |
| One agent's offer approved twice | One agent, with the lower id. Removing either ends both |

"Both are out" is the safe reading: a stolen device can always claim it hadn't heard of its own
removal. If a person has no device left, their code puts them back.

**Where changes can't show the order.** Two cases need to know what really came first:

- **A roster change signed by a device since removed from its person's list,** whether as its author
  or, inside, as agreeing to a membership. Was it made before the removal, or made later and dated
  back? For a membership the person's own `Settle` after it is an answer too: they agree to be there.
- **Two `Recover`s from one code.** One may come from someone who found the old paper.

In both, a keeper **stays with what it already counted, sets the newcomer aside without counting it,
and says so**. A keeper that has neither `Recover` first counts neither. Keepers can therefore differ
here for a while. A `Settle` ends that, but for the exceptions below: every keeper then counts only
what the settled changes include. A current member signs it, and for a disputed recovery it must be someone else. If two
`Settle`s disagree, only what both include counts, until a later one follows both.

**A `Settle` vouches for what it follows** and ends the rest of what the gone devices signed. What one
left out stays out: a later `Settle` that merely follows it, through honest changes made after it,
doesn't bring it back. Only one that names it in its own `after` does, and so must each one after
that. One that shows a device listed all along, neither gone nor back, leaves out nothing that device
signed. What a `Settle` says rests only on what it follows and names, so it says the same to every
keeper.

The library drafts a `Settle` only if it does what was asked. The first to leave a change out can't
follow it at all, so if something to be kept can't stand without that change, the draft is refused,
naming both, and whoever signs keeps both or ends both. Nothing the person said that counts ends
unasked either: the draft is refused, naming what would end. They can also end changes that count so
far, such as what a stolen phone did before anyone knew. An adding by one person's lost device, agreed
to by another's, needs a `Settle` about each.

**What is unsettled is whatever rests on what came first.** A keeper works its answer out twice, once
without going by what came first, and reports what differs. So keepers that have the same changes and
report nothing agree on the fleet: who is in it, their names and devices, and what counts. (A disputed
list of someone no longer in the fleet isn't reported, so which of their keys `who` still knows can
differ.) Five things follow:

- A `Settle` closes a question only if a newcomer could believe whoever made it. If the lost device is
  what added James, his `Settle` about it counts where he was already in, but stays reported until
  Robert, or someone else whose place doesn't rest on that device, settles too.
- If one code is used twice, and a member settles on each `Recover` and puts the other's member out,
  nothing in the record shows which is right. Each keeper goes by its side and keeps reporting it.
  People have to agree which it is, or start a new roster.
- Nobody can settle a dispute if that would show they had been removed themselves, such as by someone
  whom the disputed person vouched for. Nor does a `Settle` bring round a keeper that goes by the
  other side and heard that side remove its author no later than the `Settle` itself. Another member
  has to settle, and if there is none, the fleet starts a new roster.
- Everyone's place goes back to the first person's. If they are removed and one of their devices is
  gone, a newcomer can't tell whether they or that device added the others. It believes the first
  person over those others, and once they settle, it reports nothing. Keepers that were there stay
  with the removal and keep reporting it. A fleet that has removed its first person should start a
  new roster before it takes in new keepers.
- If a lost device of the first person's removes them, and someone it added settles that this
  stands, those two can't close it between them, even once they agree. It is reported throughout,
  but once the first person has settled, a newcomer shows neither in the fleet. Whoever closes it
  has to be someone whose place, from before the loss, rests on devices still listed. If there is
  nobody, the fleet starts a new roster. It is best closed by ending the adding too, then adding
  them again from a device that stays. Replacing the device that the closer's place rests on opens
  the question again either way. If the adding was ended, the first person's own `Settle` closes it.
  If it was kept, theirs doesn't, and a newcomer then shows nobody: it again takes someone else
  whose place holds from before the loss.

**A device approved again**, after a time off its person's list, speaks in a fleet once a `Settle` there
shows it back, and only for what it does after that. The device can write that `Settle` itself: it
covers the new approval, so nobody could have written it before. What the device signed until then is
settled as for any gone device: what a keeper hadn't counted ends, unless whoever settles keeps it.

**Whoever is removed can't settle that away.** A removed member could settle the list of whoever
removed them as if the removal had come from a lost device. So a keeper first works out which removals
stand on nothing said by anyone removed at the same time, and then doesn't count those people's
`Settle`s.

**A newcomer has no "first".** A keeper that gets everything at once needs the `Settle` for either
case. One knot remains, in a dispute: if the lost devices are also what added the person settling it,
their standing and the `Settle` each rest on the other. A newcomer then believes the `Settle`, but
never one by someone whom only a disputed `Recover` could have added, or whom anyone else removed at
the same time, even with a lost device whose removal wouldn't count. It can't tell that from a real
removal. So whoever has a lost device, once its person's code has been used twice, can keep newcomers
from the answer by removing everyone that device added, and the fleet then starts a new roster.

A newcomer that can't tell which to believe shows no devices for that person, or the ones it can
believe, and reports the dispute. A thief who has both the old words and a lost device can still
mislead a newcomer until an honest `Settle` reaches it. Where the lost device was only removed, and
no code used twice, a newcomer believes nobody whom it added until someone else settles.

**A replayed, moved or old record:**

| What arrives | What happens |
|---|---|
| A change the keeper has | Nothing: same bytes, same id |
| A change meant for another person or fleet, or an offer passed off as a change | Refused: whose it is and its type are signed |
| An offer already used | Refused, so a removed device can't return on its old approval |
| A change altered, or signed by anyone but its author | Refused: the signature or the key doesn't match |
| A new change from a removed device or person, dated back or not | Not counted, unless it is a removal: then both are out, as above |
| A change that follows both `Recover`s from one code | Refused: a list goes on from one of them |
| An old copy of a whole device list or roster | Adds nothing. Sets only grow, so nothing is undone |
| A kind of change this build doesn't know | Kept and passed on, not counted, and reported |

**What this can't do.** A keeper that has not heard of a removal can't act on it. It shows how old
its copy is, and asks other keepers when it connects. Changes are never deleted, so labels and names
once written stay. Muster doesn't limit how many valid changes someone who was once listed can add, or how
many wait, so whatever carries them between keepers should. A flood can't stop anyone removing whoever
made it, or recovering: a new change names at most 256 it follows, those it needs first. If those are
too many, it is refused, and not drafted to mean something else. A member who makes hundreds of
`Settle`s about someone at once can hold up settling that person's list until they are removed. A
`Settle` can bring back at most 256 changes; more than that have to be made again.

## What a keeper needs from storage

Three things, which whatever program uses the library provides (`Store`):

- **Add a change** to one device list or roster.
- **Read all the changes** of one.
- **List** the device lists and rosters.

Each change is stored exactly as signed, with its id and an **arrival number**: which delivery to
this keeper it came in. That is the one thing that can't be worked out again, and what "first" means
in the two cases above. Changes delivered together have the same number, so none of them was first.

A keeper reads everything when it opens, checks every signature again, and works out the answers in
memory. `MemoryStore` is the implementation here, and `contract::check` tests any other.

To bring a peer up to date, each side names its newest changes and the other sends what it has beyond
them. What is asked for is always one fleet's roster and the device lists of the people it names, so
one fleet doesn't learn of another.

## Where permissions attach later

Not designed here, only given room:

- **One function decides whether an author may make a change:** `may_change` in `src/rules.rs`. Today it says "any member". Robert
  expects who may remove whom to change eventually, and it changes here.
- **Rights would be new kinds of `RosterAction`,** about a person, agent or service by id. They
  belong in the fleet's roster, never the person's device list. A change that older builds must not
  skip takes a new payload type. Older builds have kept a new kind without checking what it says, so
  a build that knows it must also keep one that breaks its rules, uncounted, and not refuse it.
- **Approving agents could be delegated.** Only people's devices sign today. Later a person may be
  able to let an agent or a rule approve for them.
- **An agent's rights can be limited by `works_for`,** which is always recorded and never guessed.

## Decisions

Robert, 29 December 2026:

1. Other programs store a person's id. The short name is only shown.
2. A device has its own key, separate from its Tender key. Tender gains one small addition: signing
   the device's first change or offer.
3. If one recovery code is used twice, each fleet settles it, on one other member's word.
4. Anyone in a fleet may remove anyone, for now: "eventually this may be a bit different". An
   emptied fleet starts a new roster, and its settings are pointed at it.
5. Only the recovery code replaces the recovery code. Someone who loses the paper and then every
   device starts again as a new person.
6. Using the code removes every earlier device.
7. Longer-lived agents get an identity by asking for one, and a person approves it. Ordinary crew
   sessions get none.
8. An agent belongs to one fleet and is listed in that fleet's roster, not its owner's device list.
9. Only people's devices sign for now. Delegating that to an agent or a rule may come later.
10. The fleet's id goes in its settings.
11. The recovery code is 12 words.
12. Ed25519 alone to start; P-256 can follow for keys in a phone's security chip.
