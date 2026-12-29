# Muster: design for the look-over

Status: proposal for flotilla-org/rigging#115. Nothing here is built.

Muster answers one question: **which person, agent or service does this key belong to?** It keeps
signed records that any home can hold, copy and check. It says who exists, not what they may do.

**The decisions, in short**

- A person is a small signed log. It starts on their first device, and the first entry's hash is
  their permanent id. No server is involved.
- A fleet is a second signed log: who is in it, under which short name, and its agents and services.
  A person's log never mentions a fleet, so one fleet doesn't learn of another.
- Signatures are **Ed25519** in a **DSSE** envelope, over CBOR.
- Changes made at the same time merge by fixed rules. Removing beats adding, and the recovery code
  beats every device.
- In two cases the records can't show what came first. A home then keeps what it had, and a person
  settles it.

The [questions for Robert](#questions-for-robert) are at the end.

## Names

Addresses come from `rigging-address`. Muster declares four kinds and uses no qualifier.

| Thing | Address |
|---|---|
| Person | `person:a0e68b65…` (64 hex digits) |
| Device | `person:a0e68b65…/device:0d9cb1aa…` (SHA-256 of its key, as Tender names instances) |
| Agent | `agent:b44698d9…` |
| Service | `service:6bd6f19a…` |

What a service stores is the id. People type and see the short name, `robert`, which is looked up
in the fleet at hand. A short name is at most 32 characters, so it can't be mistaken for an id.
flotilla already has `person:`, and would add the other three kinds to its own grammar.

## Records

Ids and keys below are shortened. The examples come from a throwaway program that built and
signed these types. They are shown as JSON; what is stored is CBOR.

### Common parts

```rust
struct Key(String);       // "ed25519:<64 hex>"; the key fixes the algorithm
struct EntryId(String);   // 64 hex: SHA-256 of the exact bytes that were signed
struct PersonId(EntryId); // the entry that began the person's log
struct FleetId(EntryId);  // the entry that began the fleet's log
struct ShortName(String); // 1–32 of a-z 0-9 -, starting with a letter

struct Signed {           // a DSSE envelope
    payload_type: String, // "application/vnd.muster.person-entry.v1+cbor", or fleet-entry, or offer
    payload: Bytes,       // kept and copied exactly as signed, never re-encoded
    signatures: Vec<Signature>,
}
struct Signature { key: Key, sig: Bytes }

struct Offer<T> {         // "I agree to be added to this log", signed by whoever is being added
    to: EntryId,          // the person's or fleet's log; no other log accepts it
    nonce: String,        // each offer is used once
    offer: T,
}
```

### Person and device

```rust
struct Person {           // worked out from the log, not stored
    id: PersonId,
    devices: Vec<Device>,
}
struct Device {
    label: String,        // every fleet the person joins can see it
    key: Key,             // signs changes
    seen_as: Vec<Key>,    // other keys it connects with, such as its Tender instance's
}
```

```json
{"id": "a0e68b65…", "devices": [
  {"label": "kiwi",  "key": "ed25519:73dd2f5a…", "seen_as": ["ed25519:f7e68260…"]},
  {"label": "phone", "key": "ed25519:2c906696…"}]}
```

Every key in `seen_as` also signs the device's first entry or offer. So nobody can list a machine
that isn't theirs.

### Membership, agent and service

Agents and services have one shape, a *worker*. `kind` decides its address, `agent:` or `service:`,
and so what people are told they are dealing with.

```rust
struct Membership { person: PersonId, name: ShortName }

struct Worker { kind: WorkerKind, label: String, works_for: Address, keys: Vec<Key> }
enum WorkerKind { Agent, Service }
```

```json
{"person": "a0e68b65…", "name": "rob"}
{"kind": "agent",   "label": "Claude on kiwi", "works_for": "person:a0e68b65…", "keys": ["ed25519:3e77e508…"]}
{"kind": "service", "label": "issue relay",    "works_for": "project:flotilla", "keys": ["ed25519:f5a1e8dd…"]}
```

`works_for` is a `person:` or `project:` address, and Muster doesn't look inside a project's.
A worker's id is the id of the entry that added it. Working for someone else means a
new entry and a new id. `keys` may be empty for an agent with no key of its own yet; such a worker
can be named but not looked up by key.

### Changes to a person

```rust
struct PersonEntry {
    log: Option<PersonId>,    // none only in the first entry
    after: BTreeSet<EntryId>, // the newest entries its author had seen
    by: Key,                  // who made it: a device's key or the recovery code's
    at: String,               // the author's clock; shown, never used to decide anything
    change: PersonChange,
}
enum PersonChange {
    Begin        { device: Device, code: Key },      // `code`: the recovery code's public key
    AddDevice    { offer: Signed },                  // an Offer<Device>
    RemoveDevice { device: Key },
    Recover      { devices: Vec<Signed>, code: Key } // replaces the whole device list and the code
}
```

One whole entry, then the `change` of the others:

```json
{"log": null, "after": [], "by": "ed25519:73dd2f5a…", "at": "2027-01-04T10:01:00Z",
 "change": {"type": "begin", "code": "ed25519:3b11147c…",
            "device": {"label": "kiwi", "key": "ed25519:73dd2f5a…", "seen_as": ["ed25519:f7e68260…"]}}}

{"type": "add-device", "offer": <signed by 2c906696…:
    {"to": "a0e68b65…", "nonce": "45569da5…", "offer": {"label": "phone", "key": "ed25519:2c906696…"}}>}
{"type": "remove-device", "device": "ed25519:73dd2f5a…"}
{"type": "recover", "devices": [<offer signed by the new laptop>], "code": "ed25519:<new code>…"}
```

### Changes to a fleet

```rust
struct FleetEntry { log: Option<FleetId>, after: BTreeSet<EntryId>, by: Author, at: String, change: FleetChange }
struct Author     { person: PersonId, device: Key }

enum FleetChange {
    Begin         { label: String, nonce: String, first: Membership },
    AddPerson     { offer: Signed },                 // Offer<Membership>, signed by their device
    RenamePerson  { person: PersonId, name: ShortName },
    RemovePerson  { person: PersonId },
    AddWorker     { offer: Signed },                 // Offer<Worker>, signed by each of its keys
    RemoveWorker  { worker: EntryId },
    Settle        { person: PersonId, heads: BTreeSet<EntryId> }, // "we take their log as of here"
}
```

```json
{"log": null, "after": [], "at": "2027-01-04T10:13:00Z",
 "by": {"person": "a0e68b65…", "device": "ed25519:73dd2f5a…"},
 "change": {"type": "begin", "label": "lab", "nonce": "a51146d3…",
            "first": {"person": "a0e68b65…", "name": "robert"}}}

{"type": "add-person", "offer": <signed by 2c906696…:
    {"to": "90d26174…", "nonce": "58393216…", "offer": {"person": "a0e68b65…", "name": "rob"}}>}
{"type": "rename-person", "person": "a0e68b65…", "name": "robert"}
{"type": "remove-person", "person": "a0e68b65…"}
{"type": "add-worker", "offer": <signed by 3e77e508…: the agent above, to the fleet>}
{"type": "add-worker", "offer": <signed by f5a1e8dd…: the service above, to the fleet>}
{"type": "remove-worker", "worker": "b44698d9…"}
{"type": "settle", "person": "a0e68b65…", "heads": ["6530ee8f…"]}
```

**Who may sign these today:** any device of any person in the fleet, as flotilla-org/flotilla#5370
asks. The one exception is that an agent or service working *for a person* is added only by that
person's own device. Agents and services sign their own offers and nothing else.

### The answer

```rust
enum Who {
    Person  { person: PersonId, device: Key, name: Option<ShortName> }, // no name: not in this fleet
    Worker  { worker: EntryId, kind: WorkerKind, works_for: Address },
    NotKnown,
    Contested, // two holders list this key
}
fn who(&self, fleet: &FleetId, key: &Fingerprint) -> Who // SHA-256 of the key, as Tender has it
```

`NotKnown` and `Contested`
are answers in their own right, and no caller may turn them into a person. An agent whose person
has left the fleet is `NotKnown`.

## The signing scheme

**Ed25519** ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032)) makes the signatures, and
**DSSE 1.0** ([protocol](https://github.com/secure-systems-lab/dsse/blob/master/protocol.md)) says
what bytes are signed.

- **It signs the bytes as sent.** A home checks the signature before parsing, and no two programs
  need to agree on how to re-encode a record. DSSE gives
  [this as its reason to exist](https://github.com/secure-systems-lab/dsse/blob/master/background.md).
- **The type is signed too.** A signed offer can't be passed off as an entry, or as another
  program's message.
- **Several keys can sign one payload.** A device and its Tender key do that here, and two-person
  approval could later.
- **It is small.** The signed string is one line of text before the payload. The tree already has
  `ed25519-dalek`, and Tender's instance keys are Ed25519.

Two rules on top:

- **One strictness.** RFC 8032 leaves edge cases on which
  [libraries disagree](https://hdevalence.ca/blog/2020-10-04-its-25519am/), and two homes must not.
  Muster always uses `ed25519-dalek`'s
  [`verify_strict`](https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html).
  Any other implementation has to match its test vectors.
- **The key names the algorithm,** and an unknown one is refused. A second algorithm can be added
  without a message ever choosing how it is checked.

The CBOR is `flotilla-cbor`, a rigging crate despite its name.

**The recovery code** is 12 words from the [BIP 39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki)
list: 128 random bits and a checksum that catches most mistyped words. An Ed25519 key is made from
those bits with HKDF-SHA256 ([RFC 5869](https://www.rfc-editor.org/rfc/rfc5869)). Only its public
half is recorded.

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
| [Keybase](https://book.keybase.io/docs/server) | A signed log per person, devices vouching for devices, a paper key | Its server puts all changes in one order |
| [did:plc](https://web.plc.directory/spec/v0.1/did-plc) (Bluesky) | The id is the hash of the first entry; a stronger key can undo a weaker one's changes | Its server's clock decides, with a 72-hour window |
| [KERI](https://trustoverip.github.io/kswg-keri-specification/) | "First seen wins", for the two cases below | Needs witnesses to agree across machines, and is far larger |
| [Keyhive](https://github.com/inkandswitch/keyhive) | Entries form a graph and merge without a server | Pre-alpha and unaudited; leaves identity and recovery out |
| [p2panda-auth](https://p2panda.org/2025/07/28/access-control.html) | Its "strong removal" rules, nearly as they stand | Has no recovery code, and brings access levels we aren't deciding yet |

## Flows

### First device

1. The device makes its key and the recovery code, and shows the 12 words and the person's id to
   write down. Neither the words nor the code's private key are kept.
2. It writes `Begin`. **Signed by the device's key, and by its Tender key if it lists one.**

The person now exists, with no network and no fleet.

### Approving a new device

1. The new device learns the person's id, by scanning or pasting it from an existing device.
2. It makes its key and an offer to that person's log. **Signed by the new device, and by its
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
   the log that names it, from a home or through anyone in one of their fleets.
2. The device makes its own key and an offer, then a new code, and shows its 12 words.
3. It writes `Recover`, listing only itself. **The entry is signed by the old code; the offer
   inside is signed by the new device.**
4. It writes `Settle` in each fleet. **Signed by the new device.**

The id, memberships and names are unchanged, and every earlier device is off the list. The old
words are spent and should be destroyed. This needs one surviving copy of the person's log, which
every home of every fleet they are in holds.

Replacing the words with devices still in hand is the same entry, listing those devices, each with
a fresh offer.

### Joining a second fleet

1. One of the person's devices makes an offer holding a `Membership`, with the name they'd like.
   **Signed by that device.** It travels with the person's whole log.
2. Anyone in the second fleet writes `AddPerson` holding the offer. **Signed by the approver's
   device.** If the name is taken, it is refused and the person offers another.

The same id and device list now serve both fleets. A device added later is written once, in the
person's log. Their devices bring each fleet the new entry when they next connect.

## Two homes, different orders

**Homes swap entries, never conclusions.** Each keeps every valid entry and works out the answer
from the set. Two homes with the same set give the same answer whatever order it arrived in, apart
from the two cases below. An entry that follows one the home hasn't got waits until that arrives.

An entry's `after` shows what its author had seen. Two entries are *concurrent* when neither
follows the other.

| Concurrent changes | Result |
|---|---|
| Two additions | Both count |
| A removal, and an addition made by the device or person removed | The removal counts; the addition doesn't |
| A removal and a second approval of the same device or person | Removed; they can be added again afterwards |
| Two devices or people remove each other | Both are out |
| `Recover`, and anything any device did | `Recover` counts. Device changes that don't follow it don't |
| Two people given one short name | Both are in. The name finds nobody until one is renamed; they show as `sam (3f9c…)` and `sam (b600…)` |
| Two renames of one person | The entry with the lower id wins |

"Both are out" is the safe reading: a stolen device can always claim it hadn't heard of its own
removal. If a person has no device left, their code puts them back.

**Where entries can't show the order.** Two cases need to know what really came first:

- **A fleet change by a device since removed from its person's list.** Was it made before the
  removal, or made later and dated back?
- **Two `Recover` entries from one code.** One may come from someone who found the old paper.

In both, a home **keeps what it already counted, holds the newcomer aside without counting it, and
says so**. A home that has neither `Recover` first counts neither. Homes can therefore differ here
for a while. A `Settle` ends that: every home then counts only what the settled entries include. A
current member signs it, and for a disputed recovery it must be someone else. If two `Settle`s
disagree, only what both include counts, until a later one follows both.

**A disputed recovery is settled fleet by fleet.** It is the one time a person's device list can
differ between two fleets: each might settle on a different `Recover`. The person's own log can't
decide it, because whoever holds the old words can sign anything the person can. Each fleet instead
asks someone who knows them. A home that serves both fleets reports the difference, and a new
`Settle` in one of them ends it. Everything else in the person's log reads the same everywhere
(question 3).

**A replayed, moved or old record:**

| What arrives | What happens |
|---|---|
| An entry the home has | Nothing: same bytes, same id |
| An entry for another log, or an offer passed off as an entry | Refused: the log and the type are signed |
| An offer already used | Refused, so a removed device can't return on its old approval |
| An entry altered, or signed by anyone but its author | Refused: the signature or the key doesn't match |
| A new entry from a removed device or person, dated back or not | Not counted, unless it is a removal: then both are out, as above |
| An old copy of a whole log | Adds nothing. Sets only grow, so nothing is undone |
| A kind of change this build doesn't know | Kept and passed on, not counted, and reported |

**What this can't do.** A home that has not heard of a removal can't act on it. It shows how old
its copy is, and asks the other homes when it connects. Entries are never deleted, so labels and
names once written stay in the log.

## Where permissions attach later

Not designed here, only given room:

- **One function decides whether an author may make a change.** Today it says "any member". Rules
  about who may add or remove go there.
- **Rights would be new kinds of `FleetChange`,** about a person, agent or service by id. They
  belong to the fleet, never the person's log. A change that older builds must not skip takes a new
  payload type.
- **An agent's rights can be limited by `works_for`,** which is always recorded and never guessed.

## Questions for Robert

Most far-reaching first.

1. **Do stored records name a person by id, not short name?** So `person:a0e68b65…` is stored and
   `robert` is shown. *Recommend yes.* Renames then break nothing. flotilla's existing
   `person:robert` rows stay as they are (flotilla-org/flotilla#5696).
2. **Does a device get its own key, separate from its Tender key?** *Recommend yes.* Muster then
   works with no Tender, and Tender doesn't sign other programs' records. Tender would need one
   small addition: signing the device's first entry or offer.
3. **If one recovery code is used twice, may each fleet settle it for itself?** *Recommend yes,* with
   one other member's word enough. Two fleets could then list different devices for one person until
   both settle the same way, an exception to "one device list". The alternative gives one answer
   everywhere: the id ends, and the person starts again as a new one. But then anyone who finds an
   old, used paper can end someone's id for good.
4. **May anyone in a fleet remove anyone, even everyone?** *Recommend yes for now,* as you said for
   flotilla-org/flotilla#5370. If a fleet is ever emptied, by mistake or malice, whoever runs its
   homes starts a new fleet log and points them at it.
5. **May only the recovery code replace the recovery code?** *Recommend yes.* A stolen device then
   can't lock its owner out. The cost: someone who loses the paper, and later every device, starts
   again as a new person.
6. **Does using the code remove every old device?** *Recommend yes.* A device still in hand is
   approved again in a minute.
7. **Is every crew session an agent here?** *Recommend no.* Muster holds lasting agents, such as
   "Claude on kiwi". A session stays flotilla's record and can name the agent it runs as.
8. **Does an agent belong to one fleet?** *Recommend yes.* It is added again in a second fleet, with
   a new id. That keeps agents out of the person's log, which every fleet sees.
9. **May flotillad add agents by itself?** *Recommend not yet.* Only people's devices sign now, so
   every record traces to a person. This is a permission, to decide with the others.
10. **How does a home know which fleet log is its own?** *Recommend one line in the charter: the
    fleet's id.* People still leave the charter entirely. Without it, anyone could start a log
    called "lab".
11. **Are 12 words right for the code?** *Recommend yes.* They can be read aloud and typed on a
    phone. The other choice is 28 letters and digits.
12. **Is Ed25519 alone enough to start?** *Recommend yes.* Phone keys then sit in the system's
    keychain, not its security chip, until P-256 is added.
