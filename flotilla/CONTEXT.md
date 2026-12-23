# Flotilla

Flotilla manages a fleet of development resources — agents, checkouts, PRs, issues,
terminals, environments — across many repositories and many hosts. It is both an
**observer** (it reports what exists across the fleet) and an **orchestrator** (it
causes desired work to come into being via a control plane).

Flotilla is one member of a product family that communicates over HTTP-over-UDS
(with cross-host federation). See _External Collaborators_ below.

## Language

**Message**:
A durable communication addressed to a role and homed on its receiver. It names
its sender, relationship, references and expectation. Its delivery receipt
records what the **Transport** that delivered it proves: `sent` (the transport
accepted the input) or `received` (the harness echoed it back). Activity after
delivery is a separate derived observation. Whether the input was acted on is
judged only by the expectation: satisfaction means a reply or outcome has met
it (ADR 0055, amended by ADR 0059).
Under ADR 0064 a Message lives in its role's **Inbox** and has four states:
Pending; Awaiting, which means delivered and waiting for a reply or outcome;
Settled; and Dropped. A message enters Dropped through the `drop` edge, whose
reason (undeliverable, expired, superseded or withdrawn) is recorded on the edge
event. A Demand is a Message that expects an outcome.
_Avoid_: Delivered (as a claim that the agent acted), prompt.

**Message Subject**:
The typed reference and revision a Message is regarding. Messages from the same
sender to the same receiver regarding the same subject revision share a
supersession relationship.

**Role Address**:
The name of a communication recipient or sender, independent of which
**AgentSession** currently fills it. Until the #3108 cut-over (see the ADR 0064
note below, which supersedes these forms), the role forms are `project/role` (a
Project role, such as `andamento/governor`) and `project/convoy/vessel/role`
(one crew role in one vessel). The other address forms are `principal:<name>`,
`system:<subsystem>` and `topic:<project>/<name>` (ADR 0055). The fleet is an
ordinary Project, so a fleet role is `<fleet project>/role`. A convoy-relative
address is qualified when the Message is created; the AgentSession named by the
role's current **Role Binding** is resolved when the Message can be delivered.
A Project role served by a **Standing Convoy** is also that convoy's stable
identity: what operators attach to, what ensures maintain, and what surfaces
display. It resolves to the live **Convoy generation**; in project context a
bare role suffices, and in bare context resolution needs fleet-wide uniqueness
or the qualified form (ADR 0032). The `convoy` and `attach` commands accept the
same address spelled `role@project` (e.g. `governor@andamento`); written docs
use `project/role`. Convoy record names are generated machine identifiers and
are never a human surface. *(Reconciled 2026-10-08, #2913: this entry and a
second "Role address" entry for the standing-convoy identity were merged.)*
_Avoid_: Holder (retired), convoy name (for the human-facing identity),
triple-barrelled generated names.
*(ADR 0064, effective at the #3108 cut-over: an address is a typed list of
segments over a closed kind enum, project, convoy and role to start, shown as
`project:flotilla/role:gui-approver` or
`project:flotilla/convoy:stack-3152/role:coder`. There is no vessel segment, so
replacing a vessel never changes an address, and new kinds never change
existing addresses. Every role is declared with a one-line purpose; a Message
to an undeclared role is refused at send time with the reason. A role is a
declared destination that can be bound to any handler. A person's own
inbox is a declared role, replacing `principal:<name>`. Role names may be
dynamic, such as `coder-pr45`, with the role type as an attribute of the
**Inbox**. A Message's sender is a declared role too: a person sends as their
declared role, and each `system:<subsystem>` producer becomes a declared fleet
role; there is no `system` address kind (#3424).)*
*(ADR 0066 amendment, 2026-11-06: a role may also sit under a host,
`host:<h>/role:<r>`, as one of that host's daemon's own inboxes, such as
`host:kiwi/role:checkout-inspector`; messages sit under it as under any
inbox, but a host's role has no artifact slots. A checkout is addressed
under its host by name, `host:<h>/checkout:<name>`, which is valid nowhere
else.)*
*(ADR 0066 amendment, 2026-11-10: a convoy may also sit under its home host,
`host:<h>/convoy:<launch>`, naming one launch of it, with the launch's `#`
percent-encoded, as in `host:kiwi/convoy:coder%235`. A checkout's holder is
written this way (#3108).)*
*(ADR 0066 amendment, 2026-12-12: a terminal session is addressed under its
home host by its record name, `host:<h>/terminal:<name>`, valid nowhere else.
It is the facet `flotilla attach` opens for a terminal no agent session
holds; an agent's terminal is reached through its session address (#4166).)*

**Resource**:
A thing with its own identity that others refer to, which someone wants to
exist or watches. Each resource has exactly one **home** host, and only that
home writes it. Other hosts act on it by sending a Message to the home, or by
publishing a record of their own that the home observes (ADR 0064).
_Avoid_: object (for records), CRD.

**Record**:
Data belonging to exactly one Resource, identified by its owner and its
position. It has no identity, watch or lifecycle of its own, and it is stored,
replicated and archived with its owner. Examples are deliverables, relations
(owned by the side that asserts them), observations (written by their
observer), attempts and **Receipts** (ADR 0064).
_Avoid_: sub-resource, annotation (as storage).

**Judgement**:
Something computed from resources, records and time, and never stored: ready,
stalled, landing, kept, retry count, next attempt, stale, drift. A judgement is
a declared function with declared inputs. It returns a value and the moment it
could next change. The same function gates edges and renders listings (ADR
0064).
_Avoid_: condition (as a stored field), status flag.

**Gate**:
The declared check on a state-machine edge, enforced on the home's write path.
The edge is refused unless the gate holds. The edge event records what the gate
read, as references and versions. Gates read only local, versioned inputs (ADR
0064).

**Inbox**:
The Resource a role instance owns, where Messages to that role queue. It is
homed with the role's owner: the convoy for convoy roles, and the project's
declarations for standing roles, which are declared in the **Charter** and own
their inboxes whether or not anything fills them. An Ensure is optional,
layered on a role. Its first message is the role's **Brief**. Messages in it
outlive any fulfiller: unsettled messages pass to a replacement consumer. The
**Convoy Admission Queue** is the inbox of `project:fleet/role:admission`
(ADR 0064, amended 2026-10-14).
_Avoid_: mailbox, queue (bare).

**Receipt**:
A `Receive` edge on a consumer's own resource saying it received a given
Message, with when and through which transport; its master is the Message. Every
consumer kind writes one the same way: an **AgentSession**, or a **Service**'s
own resource. A person's receipt is their acknowledgement or response, through
any **Surface**, by them or an agent acting for them; a surface loading the
Message is not a receipt, and on a shared Inbox the first acknowledgement claims
it. The person consumer kind comes with the principals model. The consumer's
host writes it. The Inbox's home
records the Message's `deliver` edge once it observes the receipt through
replication, naming the receiver as a consumer identity: its kind, its
resource's id and its host (ADR 0064, #3424).

**Service**:
The consumer record of daemon code that takes Messages from an **Inbox**, beside
the **AgentSession** and the person consumer: the stored kind `Service` (code
`sv`), where that code writes its **Receipts**. Daemon code that consumes no
Inbox never has one. There is one record per such service per host, homed on
that host, and only that host writes its receipts. It fills roles through
ordinary **Role Bindings**; other hosts address the role, never the record. It
lasts across daemon restarts, and is retired only when that service is removed
from the host or the host is retired (#4351). The services are each host's
checkout inspector, which answers inspection requests, and the forge observer.

**Delivery Mode**:
A consumer's choice of how a matching Message reaches it: `turn` (pushed),
`notify` (listed for the agent to read, receipt on read) or `mute` (receipt
recorded immediately). Filtering chooses how a message is delivered, never
whether (ADR 0064).

**Fleet**:
The whole set of development resources Flotilla coordinates across hosts. The
boats are the dev resources; the islands are the repositories/projects. One
Project is designated as the fleet root and stewards the fleet itself; the
Flotilla product Project is an ordinary member of that fleet.

**Island**:
The guiding metaphor for a repository/project as a stewarded place where work
happens. Realised concretely as the **Project** resource.
_Avoid_: using "Island" as a code/identifier name — it is the metaphor, not the type.

**Project**:
The definition resource that structurally groups work (convoys and issues)
belonging to one codebase, which may span one or more **Repositories** or
repository slices, held as **Membership Claims**. Tracking a Repository
materialises an ordinary whole-repository Project as the human-intent-backed
default; that Project remains user-editable. The concrete form of the **Island**
metaphor. Not a monorepo manifest — closer to a set of source roots modified
together (see ADR 0020).
_Avoid_: Repo (a Project may span more than the bare git remote), Workspace.

**Parent**:
The Project that supervises a Project and supplies inherited defaults. An
undeclared parent is the fleet Project; the fleet has no parent. Intermediate
parents group Projects under a shared roadmap. Parent relationships form a tree;
code dependencies form a separate graph.

**Charter**:
A Project's declared contents, defaults and prose, supplied inline or by a
delegated repository source. Charter prose is delivered to the AgentSessions
bound to its roles through briefs and superseding Messages.

**Repository**:
The machine-independent identity of one source repository, shared by every
checkout, clone, and Project reference to it. A Repository persists even when
no checkout currently exists.
_Avoid_: Project (the stewarded work context), Checkout (one materialisation),
Repo (too easily conflates all three).

**Checkout**:
The resource for one materialised working copy of a **Repository** at a path:
a `worktree` of a shared clone, a `fresh_clone`, or an `observed` checkout the
**Fleet Observer** discovered. A convoy's managed checkouts are created by its
Vessel but owned by the Convoy, so they survive vessel replacement. Status
carries the path, commit and integration observations (pushed, landed, change
request). Observed checkouts are **Convergent Facts**.
_Avoid_: Worktree (one kind), clone, repo, Workspace Set (the list a convoy's
vessels get).

**Lend**:
A relation a resource's owner asserts to let another role, or a person, borrow
it: a **Checkout**, a process with an open port, a jackstay stream. Its terms
name who, the mode (read-only or shared-write) and until when (a time or an
event). The owner's `release` waits while an unexpired lend exists, unless the
borrower returned it or an authorised override records a reason (ADR 0064).
_Avoid_: share, loan.

**Membership Claim**:
How a **Project** includes a **Repository**: a `(Repository, optional subpath)`
pair carrying a **role** — **member** (the Project changes it: checkouts,
dispatch, shipped config, issue binding) or **reference** (read-only context,
never a dispatch target). Exactly one member claim per Repository may be
**primary**, which governs only ownership of the Repository resource and the
home for unclaimed ambient entities — never exclusive dispatch.
_Avoid_: membership list, ownership, vendoring (fork-ness lives on Repository).

**Association**:
The relationship by which an entity appears under a **Project**, always
evaluated as a query. An issue's association is *derived* (labels, filters,
triage); a convoy's is *inherited* — stamped from the context it was dispatched
from. Reverse indexes over associations are views, never stored.
_Avoid_: ownership, membership (that is repositories), tagging.

**Workspace Set**:
The list of **Membership Claims** a convoy's vessels get on disk — mutable
convoy data, defaulting to the admitted Project's member claims. A single-entry
set roots the vessel at the repository checkout itself; a multi-entry set
produces a parent directory of sibling checkouts.
_Avoid_: workspace (the multiplexer sense), checkout set.

**Provenance Edge**:
A recorded link from a resource to the resource it came from — used for
repository extraction, the provisional→canonical identity upgrade, and
(prospectively) project rename. The alternative to surrogate identity: names
stay identity, and history is explicit rather than carried invisibly.
_Avoid_: UID, alias, redirect.

**Contract-ready**:
An issue whose body is a settled work contract, signalled by the `ready` judgment
label. Contract-readiness alone does not establish dispatchability.

**Dispatchable Issue**:
An open, contract-ready work issue with no open native dependency, active soft
hold, live serving convoy or open serving change request. Grills, maps, missions and
brainstorms belong to ideation rather than this set.

**Soft Hold**:
An authored land-after relationship with a reason, separate from a native
blocked-by dependency. It expires when its target lands or, for a
deploy-dependent relationship, reaches the specified installation.

**Deployment Receipt**:
Positive evidence that one installation contains an issue's change at a stated
revision and time. A merged change alone is not a deployment receipt.

**Work Queue**:
A Project's contract-ready work issues, which governors may batch into convoy
requests as they become dispatchable.

**Mission**:
A group of work pursuing one outcome, identified by a tracking issue or a charter
lane. Its Priority establishes urgency and its Weight establishes relative share.

**Priority**:
A strict urgency tier: Urgent, High, Medium or Low. Ready work in a higher tier
precedes all lower tiers. A ticket can carry a Priority overriding its mission.

**Weight**:
A mission's nonnegative relative share of live crews within its Priority tier.
Idle missions lend their share to ready work; zero means fallback work when no
positive-weight mission in that tier is ready.

**Ideation Queue**:
Fleet-wide grills, maps and brainstorms organised for operator selection.

**Convoy Admission Queue**:
Briefed convoy requests with resolved workflows awaiting whole-convoy admission,
ordered globally across the fleet.
*(ADR 0064: the queue is the admission role's **Inbox**, and admission grants a
**Capacity Budget**.)*

**Capacity Budget**:
The capacity admission grants a **Convoy**. The **WorkflowTemplate** proposes
it, and admission may grant less. Within it the convoy asks placement for
vessels directly, and each **Capacity Pool**'s authoritative daemon decides.
Going beyond it is a new request to admission. A subagent inside a vessel uses
none (ADR 0064).
_Avoid_: quota, allocation (the ledger's word).

**Placement Queue**:
A **Capacity Pool**'s resource users awaiting **Vessel Leases**, inheriting the
priority of their waiting convoy or highest-priority consumer.

**Capacity Pool**:
What a placement ledger is keyed by: a host's compute and disk, or a provider
account's quota. Each has one authoritative daemon, which grants leases from it.
A vessel may draw on several; its environment's capability declaration names
them. A pool is separate from the controller that happens to use it.
_Avoid_: host (when meaning capacity), reservation ledger.

**Vessel Lease**:
Capacity a **Capacity Pool** holds for one vessel, from placement until the
vessel is Gone. Admission grants a **Capacity Budget**; only leases hold
capacity.
_Avoid_: reservation.

**Provider Address**:
The qualified address an **Environment** stores for its provider: a place
(`host:` or `account:`) plus the provider instance, for example
`host:b1/provider:host-direct`. It is copied from the vessel's lease; the
controlling daemon is resolved from the place's record, never stored (ADR 0058,
environment providers, 2026-10-20).

**WorkflowTemplate**:
The **Definition** resource declaring a workflow: its roles (each a
**CrewSpec**), handoffs, allocation, **Exit Table**, turn delivery rules, stall
nudges and supervision. `vessels` remains an older grouping hint that the
builtins still use. **Code-seeded Builtins** such as `scratch` and
`single-agent` exist at every root; projects define others in their ops
repository. Admission freezes the chosen template into a prepared
`workflow-snapshot-<hash>` WorkflowTemplate that the **Convoy** references.
_Avoid_: Workflow file, pipeline, recipe.

**Convoy**:
A named instance of a workflow — the primary unit of *launched* work. What a
convoy *declares* is a DAG of **VesselRequirements** — vessels with crew
rosters, gated by `depends_on` — that cooperate to accomplish something; the
fine-grained crew workflow is conversational (handoffs, briefs), not declared,
and **Legs** stay implicit until they materialise *(corrected 2026-07-11, #680
grill; this entry previously said "a DAG of Legs")*. Replaces the older
"attachable set" / "new branch" framing.
_Avoid_: Job, pipeline, attachable set.

**Leg**:
The *control side* of a **Convoy** — a broad (often implicit) phase of the
workflow: the script, not the cast. A Leg carries the prompts and information
routing given to promptable **Crew**, and is materialised by **zero or more
Vessels** (e.g. one test Leg fanning across four platforms). Completed
explicitly, not by process exit. Legs may stay out of the UX until workflow
patterns settle; ad-hoc communication outside the script is not prohibited.
_Avoid_: Task (retired — it conflated stage with placement; the task-era code
types were renamed in #680: `TaskWorkspace`→`Vessel`, `TaskState`→`WorkState`,
`SnapshotTask`/`TaskDefinition`→`VesselRequirement`; "leg" appears nowhere in
code — reserved until Legs materialise, likely as phases of crew activity),
Step, pod.

**VesselRequirement**:
A declaration that a **Vessel** matching some abstract requirements (platform,
**Capability Needs**, affinity) must exist — the runtime primitive
placement resolution works on. **One requirement ↔ one Vessel (at a time) is
an invariant**: the requirement is *not* the fan-out unit; fan-out is
*authored* — an orchestrating agent or embedded script emits several concrete
requirements with unique names — never a field on the requirement *(amended
2026-07-11, #680 grill; previously described as "the fan-out unit")*. Authored
by any orchestrator: a workflow template, an **orchestrating agent** (tool
call), or a human (CLI pins / the picker). Templates carry abstract
requirements only; launch-time **pins** (host=X, reuse hull Y, adopt this
checkout) and the **Fulfilment Kinds** that can realise them merge at resolution
(pins > requirements > kinds; unsatisfiable = loud failure, no silent
fallback). Since ADR 0046, admission's allocation stage authors requirements
from role **Capability Needs**.
_Avoid_: placement (the act, not the declaration), recipe, target.

**Vessel**:
The placement unit work executes aboard — an (environment + checkout) unit
on some host, hosting a **Crew**; materialised to satisfy a
**VesselRequirement**. Its lifecycle is independent of Legs: it may be
provisioned (Managed), **adopted** (an existing worktree, per **Lifecycle
Authority**), kept *warm* between Legs, or revisited by later Legs in loopy
workflows (e.g. a main dev vessel that fans out to platform-test vessels and
collates results across iterations). A Vessel may also be **free-floating** —
attached to no Convoy at all — e.g. housing a **PersistentAgent**. The Crew
aboard the Vessels are the dramatis personae; the Legs are the script.
On the engine (#3108) each Vessel is a **launch**, `<launch_of>#<n>`, where
`launch_of` is `<convoy launch_of>-<work>`: every generation of a standing
convoy launches its work under one `launch_of`, told apart by the convoy launch
it serves. Its home is its single writer. The engine controller realises it
with a finite failure limit, and a work's next launch replaces one that ended.
What a Vessel holds (its environment, terminal sessions) names the launch as
its holder (`vessel:<launch>`); its convoy's checkouts are held for the convoy
launch. Readers see a launch's state joined with what it holds. A Released
launch leaves listings, but is still read by name.
_Avoid_: Task, TaskWorkspace, workspace, container.

**Vessel Delivery**:
The one environment-neutral pipeline that makes what occupants need efficiently
available aboard a **Vessel**, after its provider reports the backing exists and
its vessel agent is ready (#3956). It has two layers. The **vessel layer** runs
once per vessel: tools, sockets, checkouts and the base prepared context. The
**access layer** runs per access relation (#2914), on join and on leave: the
harness home, skills, account material and the bound prepared context. Each layer
plans its needs by **Lowering** and runs the plan through the vessel agent alone.
Delivery never reads a convoy: an access is keyed by an opaque identity, the crew
role address until the #3108 cut-over.
_Avoid_: staging (for the whole pipeline), provisioning (for work after "agent ready").

**Lowering**:
Choosing, per need, the cheapest delivery mechanism that meets its requirements,
from the mechanisms the selected provider instance declares. A need is a typed
item with content identity: a tree by digest, a durable writable home, a socket,
or environment through the prepared context. A mechanism is a host path, a
provider volume, agent fetch (by URL or digest) or agent push. Agent fetch and
agent push are mandatory for every vessel agent, so a plan always exists; the
others are optimisations. Costs live in a policy table, and the chosen mechanism
per need is recorded in the layer's status and shown by `convoy explain`.

**Hull**:
An allocated but **uncrewed** Vessel-precursor: an **Environment** plus its
established checkouts, before any crew launches. **Vessel = Hull + Crew**
(ADR 0010's Hull/Crew boundary). A way of talking, not a resource kind: no code
models it. (Portfolio-defined term; see the project-map glossary.)
*(Reconciled 2026-10-08, #2913: a second entry defined Hull as a durable,
hull-named workspace directory whose tenants are convoys. That meaning is
retired: checkout paths are convoy-named, and the tenancy design never
landed.)*
_Avoid_: empty vessel, workspace, berth.

**Clyde**:
(Future extraction; portfolio-defined.) A per-host service owning the full
lifecycle of **Hulls**: given Vessel requirements it allocates, maintains, and
tears down the backing Hull. Flotilla's vessel reconciliation trends toward
"tell Clyde the desired state." Boundary edges (token install, agent config,
network setup) deliberately unpinned.
_Avoid_: Astillero (renamed 2026-07-06), sandbox aggregator.

**Crew**:
The **AgentSessions** working in or for a **Vessel**, including a session whose
agent loop runs elsewhere but works for that vessel. Non-agent **Processes**
(tools, services, the cleat daemon) are never crew: they are vessel-declared
processes. An operator-style session that does not work for a vessel is not
crew. The **Hull** carries what any crew would find aboard; the crew launch
carries who is aboard and why they are here (identity, model, **Brief**),
operating under the Vessel's shared **Stance** (ADR 0010, amended by ADR 0059).
_Avoid_: Attachable set, session group, crew member (for a tool or service).

**AgentAdapter**:
The single per-harness definition (claude, codex, pi) of everything Flotilla
knows about that harness: config templates, skill mirror paths, credential
file formats, the terminal side of a launch (its harness's connector plans the
command, new or resumed: #4742), re-prompt mechanics. Consumed in two
phases — hull-prep (at rest) and crew-launch (runtime). Verbs: prepare,
launch, deliver_brief, re_prompt, stance. It also declares which
**Transports** the harness supports, by harness version (ADR 0059).
_Avoid_: Provider (that is the Fleet Observer's word), driver, plugin.

**Crew defaults**:
Standing, role-specific choices shared across a fleet. A project's choices and
a dispatcher's explicit choices can add to them or explicitly remove them.

**Skill selection**:
The exact set of skills a crew is given, resolved from its declared choices when
work is admitted. Its provenance includes additions, removals, and warnings.
_Avoid_: skill requirement (selection is an import, not a capability need)

**CrewSpec**:
The normalised, harness-agnostic declaration of one crew member — role, agent
selector, model tier, brief ref, skills, credential names — that a Leg's
script writes and an **AgentAdapter** realises. Selector fields are
requirements (ADR 0007 pattern): tier lookup now, capability-label matching
later, possibly agentic resolution eventually.
_Avoid_: Launch config, agent args.

**Stance**:
A **Vessel**'s effective confinement, shared by all crew aboard. Since ADR
0046 it is no longer declared by workflows: it is the **Grant Set** of the
vessel's **Fulfilment Kind**, recorded on status. It is realised
**walls-first** (the environment sandbox; a wrapper sandbox on host-direct),
with harness flags derived from the grant set as a fallback.
Under-realisation fails loudly.
_Avoid_: Permission mode, sandbox flag (those are harness spellings),
trusted/contained as workflow words.

**Capability Need**:
A namespaced capability a role's or leg's work requires, such as
`platform:linux`, `display:x11`, `harness:codex>=0.160.0` or `toolchain:rust`
(ADRs 0046 and 0062). Needs compose by union across sources that only add:
template role and leg, project, issue, derived, dispatch. The result is frozen
at admission. A need an **Image Layer** provides adds that layer to the
vessel's **Image Composition**; an unresolvable need refuses admission by name.
_Avoid_: Stance, trust level (provenance proves little; the principle is
least privilege).

**Fulfilment Kind**:
A declared way of realising a **Vessel**, for example `docker-per-vessel`
on feta with image X, `tart-vm` on comte, or `host-direct` on beaufort. It
declares a **Grant Set**, which hosts complete with live facts (harness
versions, models, toolchains, GUI session, capacity). Placement picks the
*minimal* covering fulfilment kinds (least privilege, a partial order on
grant sets), and cost and availability break ties. Choosing a non-minimal
one is a recorded escalation (ADR 0046). A kind holds its host, pool, cost
class, **Grant Set** and realisation (the provider kind and image); how a
realisation checks out, pulls and sizes memory is fixed in code, not per kind.
A drydock kind names no host: it names its drydockd, by publication, and that
drydockd's provider instance, with its image by digest and its size.
_Avoid_: Placement policy (the retired form), backend.

**Grant Set**:
The capabilities a **Fulfilment Kind** grants its crew: platform, GUI
session, GPU, network scope, host-account reach, container runtime, and so
on. Privilege compares by subset, not by a score.
_Avoid_: Permissions (that word belongs to minted credentials, ADR 0044).

**Brief**:
The per-crew-member statement of why they are here — a durable file in the
vessel workspace (also delivered agent-natively). A brief starts a **new**
conversation for a role: the first start, or the fresh-agent rung of the
**Delivery Ladder**. Reviving an **AgentSession** does not re-brief it; material
changes made while it was parked arrive as superseding `system:` Messages
(ADR 0059). Accumulated briefs on a revisited vessel are the script as
executed, per character. A brief is the question: it may declare the
valid **Dispositions** as its answers (ADR 0027).
_Avoid_: Prompt (the delivery mechanism), task description.

**Process**:
Anything executing aboard a **Vessel**: an **AgentSession**'s harness process,
tools, services (a Codex app-server, an MCP server), the cleat daemon for its
environment, and one-shot jobs. A terminal is something some processes have,
not what makes them processes. Tools that workflows declare as crew today
(`CrewSource::Tool`) are vessel-declared processes (ADR 0059). An agent's
Process records the **Shape** that launched it; the **AgentSession** never
does. A **Feeder** is a Process; terminal-backed processes are still modelled
as **TerminalSessions**, which fold into Process (#2914). The cleat daemon and
other services have no record yet.
_Avoid_: Pane, terminal (presentation concerns), crew member (for a non-agent
process), session.

**Feeder**:
A **Process** under a vessel's Fearnought server that serves one agent
conversation as contract events and, when it takes input, accepts runs. It
either runs the harness itself (the Claude Agent SDK, a Codex app-server) or
translates the session log of a harness running elsewhere, such as a CLI in
cleat, and then takes no input. A Feeder is a **Facet** of its AgentSession,
keyed by the harness's thread id (#2914).
_Avoid_: Producer (Wheelhouse's word for whatever serves a conversation),
bridge, adapter (a harness's definition).

**Shape**:
One way a harness runs a session, declared by its connector: `tui` (a CLI in
cleat), `sdk` (the Claude Agent SDK under a **Feeder**) or `app-server` (Codex
under a Feeder). It is chosen as a segment of the agent selector, as in
`claude-code:opus:sdk`; each segment is recognised by its value and an omitted
one takes the default. One AgentSession may run in different Shapes over its
life, and in more than one at once (#2914).
_Avoid_: Mode, launch type, adapter (a Shape is not a separate harness).

**Session Log**:
A harness thread's log, as its connector declares it for each recorded harness
version: the files under the harness home that hold it (its transcript, and
sidecars such as a sub-agent's transcript), how the harness writes them (a
resume or a compaction appends, a fork copies or references its parent's
history, a replacement starts another transcript) and the restore set a resume
needs. The connector's launcher, not the log, plans the resume. It ships as one stream per thread,
keyed `sessions/<harness>/<thread>/<generation>/<seq>`, so a later
AgentSession on the same thread appends to the same stream (#3796). Each launch
writes its part in a generation of its own, starting where the last one ended
if the file still holds it; a replaced or rewritten transcript starts a
generation at the file's start, and a launch that ends writes a close marker.
A launch in a home that does not have the thread rebuilds its restore set from
the stream, and starts a new thread where the stream is not whole (#4960).
_Avoid_: Transcript (one file of it), rollout (Codex's name for its transcript),
history.

**Conversation Memory**:
The files a harness writes in its home to remember across sessions, as its
connector declares them for each version. They belong to the conversation (the
convoy and the role), not to a project or a thread, and are not shared between
harnesses. Each change ships as a whole-file version, and a launch restores the
newest of each (#4960).
_Avoid_: Session Log (one thread's record), context, notes.

**TerminalSession**:
The **Home-bound Runtime** resource for one terminal-backed **Process** in a
Vessel, run under cleat. Its spec names the environment, role and source (an
agent selector or a tool command). Its status carries the phase (`Starting`,
`Running`, `Lost`, `Stopped`, `Failed`) and the cleat session and endpoint.
Today it also stands in for the agent's conversation; ADR 0059 gives that its
own **AgentSession**, leaving the TerminalSession as where a session's harness
runs right now.
_Avoid_: Session (bare), AgentSession (the conversation, which outlives it),
attachable, pane.

**AgentSession**:
One durable agent conversation: harness and model, the harness's thread or
conversation id, its transcript and agent home, its grants, and its **Park
Depth** (`live`, `parked`, `archived`). It outlives any single **Process**;
reviving it resumes the same conversation on a new process. It fills roles
through **Role Bindings** (ADR 0059). Today each launch of a crew is an
AgentSession of its own, named as the launch; a relaunch continues the harness
thread of its crew's newest earlier launch, and its own AgentSession is
identified with that thread (#4742). An agent flotilla did not start has one too, made by its first
call through `flotilla mcp` and found again by its harness's conversation id. It fills no role, so
its address is directly under its host, and it may name the person it works for (#5323).
_Avoid_: Holder (retired), session (bare: cloud agents, cleat and zellij all
claim it), TerminalSession, agent (the abstract notion).

**Facet**:
One way to open a subject: a recipe naming an endpoint (`cleat-session`, a
command, …). It is described in the table its facts already live in, never
stored on its own: an agent's terminal launch and its **Feeder** are facets of
the AgentSession they declare. Opening a facet never starts anything (#4438).
_Avoid_: form, view, pane.

**Role Binding**:
The record that an **AgentSession** fills a **Role Address**, from when until
when, kept with history. A role resolves to the AgentSession its current
binding names. With no current binding the role is *unbound*, and Messages to
it wait. More than one current binding for a role is refused. Starting a new
conversation for a role means a new AgentSession and a new binding (ADR 0059).
Under ADR 0064 a Role Binding is the **consumer** relation on the role's
**Inbox**. A consumer may be an AgentSession, a person, or a deterministic
controller. Convoy membership is a binding the convoy asserts.
A consumer may consume several inboxes, and an inbox may have several
consumers, so a role's current bindings are a set and "more than one current
binding is refused" no longer holds (ADR 0059 §3, amended by #3424). A Message
is pending for each bound consumer without a receipt for it; the first
`deliver` the Inbox's home accepts claims it, and the role is unbound only when
nobody is bound. A binding is not the receiver a receipt names: a binding
changes, a receipt does not.
_Avoid_: Holder, assignment.

**AgentChannel**:
One live way input reaches an **AgentSession**: a **Transport** at a concrete
endpoint on the session's current **Process**. A session can have several at
once, derived from its live **Facets**: a running terminal is a `keystroke`
channel, and a running **Feeder** that takes input is a `fearnought` one. A router
picks one per delivery by policy and configuration: never two where that can be
avoided, and at least one must deliver. The delivery receipt names the
transport used and records what it proves (ADR 0059).
_Avoid_: Channel (bare: it collides with Claude Code's Channels), holder
transport, connection.

**Transport**:
A way of putting input into a harness: `keystroke` (typing into its terminal
through cleat), `codex-app-server` (JSON-RPC turns), `claude-channels`
(Claude Code's Channels) or `fearnought` (a run posted to its **Feeder**). The harness connector declares which transports a
harness supports, by operation and harness version; a session's
**AgentChannels** record which are live (ADR 0059). Distinct from the
**Federation** transport (ssh) and the daemon's framed socket sessions; say
"agent transport" where context leaves it unclear.
_Avoid_: Channel (bare), delivery method, holder transport.

**CloudAgent**:
A coding agent whose harness loop runs remotely / under management (Claude Code,
Codex, Cursor as a managed session), as opposed to an agent running locally in a
terminal. A **resource** with a lifecycle, typically **service-provided**
(claude.ai, cursor) and reached via the service's API rather than the **Tender**.
Used interchangeably with **ManagedAgent**; CloudAgent is the canonical name and
the precise distinction (if any) is not yet pinned.
_Avoid_: Agent (ambiguous — reserve for the abstract notion), bot, session.

**Reference Data**:
Service-scoped external records that Flotilla links to but does not own the
lifecycle of — **ChangeRequest** (PR), **Issue**. Not resources: they live in a
cache layer, fetched per external-service+repo (not per host), and the
**Aggregator** links them to resources for views.
_Avoid_: Resource (they are not), entity.

**Forge**:
The external service and repository scope hosting a **Repository**'s source
collaboration — change requests and, by default, issues. It is a portable
external identity, not a local provider implementation or credential choice.
_Avoid_: Tracker binding, provider, remote (a Git transport spelling).

**Forge Observer**:
The one live Host eligible to observe a forge source for every Project sharing it;
other Hosts consume those observations. Eligibility depends on liveness and faults
affecting forge reads, independently of admission readiness or Project work queue
ownership.

**Issue Source**:
An external service and scope supplying issues, bound to a **Project** as a
`(source, filter)` pair. Each **Membership Claim** derives one from its
Repository's Forge; the Project may additionally declare sources deriving from no
claim, exclude derived ones, or attach filters. Qualified in commands by a
per-binding **alias** (default: the repository name).
_Avoid_: Tracker binding, issue cache, provider.

**Demand-backed Query**:
An **Aggregator** query family materialized only while subscribed, fetched
from an external system of record (issues, change requests), staleness-stamped
(`as_of`), windowed with fetch-more, discarded on unsubscribe. Contrast
**store-backed** queries (convoys, independents, checkouts): incrementally
maintained over the resource store, always warm and complete. Same wire
contract for both.
_Avoid_: Cache sync, mirror, replication (nothing persists).

**Completion**:
The admission-time stage of a create verb that fills what the caller's
*intent* left blank (branch + convoy names, workflow default) before the spec
persists — the store never holds a half-spec. Meta-agents are upstream
completers proposing fuller specs; admission remains the backstop.
_Avoid_: Defaulting webhook, enrichment, the governor's job, the crew's
turn-ending report (that is a **Settlement Claim**, ADR 0017).

**Decision Ledger**:
The claims-plane disclosure a crew reports at **Settlement Claim** time:
every decision made where the **Brief** was silent, ranked least-confident
first — what was chosen, the alternative, and what the crew would have
asked if asking were free. Review material pre-merge (wrong decisions get
revised); triaged by the governor at settlement, each entry dispositioned
*fine* / *revised* / *graduated* into an ADR, a glossary entry, an issue,
or a brief-template fix. Lives on the change request, never as files in
the repo. (ADR 0034.)
_Avoid_: Audit (that is the future independent completeness check),
decision log (too close to ADR), changelog.

**Terminal Pool**:
The provider of persistent terminals that survive viewer disconnection. Cleat
is the only pool; a host without it has no terminal pool.

**Independent**:
A terminal session with no **Convoy** association — sailing alone, per the
convoy-era term. Adopted terminals, persistent agents, loose work sessions.
Appears in the `independents` query and nowhere else; joining a Convoy removes
it there (convoy-bound sessions surface on vessel rows instead), so nothing is
ever double-listed.
_Avoid_: Session (maximally overloaded — cloud agents, cleat, zellij all
claim it), free-floating session, loose session. Do not use for ensure-declared
services — that is a **Standing Convoy**.

**Standing Convoy**:
A **Convoy** declared by an `ensure` ops entry whose workflow omits `exit`:
the ensure loop maintains its presence — starting it, force-restarting it on
failure with backoff — until the entry is removed and the project refreshed
(ADR 0027, ADR 0030). Its crew serves operator turns; the first instance is
the andamento **Governor**.
_Avoid_: Independent (reserved for convoy-less terminal sessions), service,
daemon-agent.

**External Result**:
An artifact a **Convoy** produces in an external service — a PR, a CMS article, a
YouTube video. Producing one is an action with an external result that Flotilla
*references*, not a resource it models.
_Avoid_: Output resource, artifact resource.

**Control Plane**:
The desired-state engine: typed resources, reconcilers/controllers, and a
backing store. Causes work to exist by reconciling observed state toward
declared resources.
_Avoid_: Tiller (Helm 2 collision), scheduler, orchestrator-as-a-noun.

**Fleet Observer**:
The descriptive half of Flotilla: it gathers facts from external tools and
reports what already exists across the fleet. Distinct from the **Control
Plane**, which causes things to exist.
_Avoid_: Monitor, dashboard (those are presentation surfaces over the observer).

**Provider**:
An adapter that gathers facts from one external tool (git, GitHub, a coding
agent, a multiplexer) and/or surfaces actions on it. Belongs to the **Fleet
Observer**.
_Avoid_: Plugin, integration (reserve "integration" for the user-facing list).

**Correlation**:
The act of piecing observed fragments from many **Providers** into one logical
unit of work. Exists only because Flotilla did not create the work; for
Flotilla-launched (**Convoy**) work, linkage is known by construction (owner
references / labels), not inferred. Demoted from a baked-in core service
(union-find) to an on-demand **Aggregator** utility used only for purely-observed
state.
_Avoid_: Grouping, merging, dedup.

**Lifecycle Authority**:
Per-resource property stating how far Flotilla's control extends over a resource:
**Observed** (report only), **Adopted** (act on it for requested purposes, do not
own its lifecycle — e.g. the user's hand-managed local clone), or **Managed**
(Flotilla provisioned it and may destroy it). Adoption is promotion along this
axis, never a kind change.
_Avoid_: Owned/unowned (too coarse), internal/external.

**Federation**:
The model by which independent local daemons (Flotilla, cleat, porthole, the
uishell control surface) reach each other's HTTP-over-UDS endpoints across a
group of machines, over a pluggable transport (ssh today; wireguard/https
possible). Includes arbitrary listener forwarding. Multi-host coordination is
"watch a remote resource store over a forwarded socket," not snapshot-merge.
_Avoid_: Peering (the legacy merge implementation being retired), clustering,
mesh-as-a-noun.

**Tender**:
The slim, standalone daemon that realises **Federation**: it owns host
inventory, identity, the pluggable transport, and arbitrary UDS-listener
forwarding, exposed via its own HTTP-over-UDS control API. Each **Tender
instance** acts as one OS account on one machine, so it can open exactly the
sockets that account can; a machine with several users runs several (#3995).
Carries no Flotilla domain semantics; the whole product family uses it, with
or without Flotilla. Named for a tender boat — it ferries and services
connections between ship and shore.
_Avoid_: Bridge, peer, gateway, proxy, router, tug; per-host daemon.

**Trusted Group**:
The **Tender** instances that act for one person, held as a list of instance
public keys. A **Publication**'s audience defaults to its publisher's Trusted
Group, and publishers cannot widen it. A transport such as ssh carries the
trust; it is not the trust.
_Avoid_: Mesh, peers, ssh account (as the identity).

**Publication**:
An endpoint made reachable through **Tender**. Its identity is a **scope** (a
vessel, or the publishing Tender instance for a host endpoint) plus a **name**
chosen by whoever asked for it, opaque to Tender; it also carries a protocol
**label** (`cleat`, `agent-view`, `http`, …), which the application's own
handshake checks, display text and an audience. Its current route is not part
of its identity, so a vessel that moves keeps its Publications. One service
holding many sessions is one Publication (a cleat daemon, not each session).
Facts name Publications, never routes.
_Avoid_: Service record; Exposure (drydock's socket on its own machine,
reaching into or out of a vessel, which the host's instance publishes).

**Binding**:
A standing association, on one machine, between a **Publication** and a
Local Endpoint there (a Unix socket or named pipe). The machine's **Tender**
instance keeps one for every Publication that admits the machine, at a path a
client computes from the Publication's identity, without asking. A Binding is
available, unavailable or revoked, and connecting to its Local Endpoint opens a
stream over the current route. Bindings are shared on the machine, and binding
never starts anything. Tender owns the listener and nothing behind it.
_Avoid_: Local exposure, tunnel, forward.

**Convergent Facts**:
The cross-root resource class whose records are natural-keyed and true
everywhere at once — **Repository**, Host status, observed **Checkouts**.
Duplication across roots is harmless and union is the entire merge; no
conflicts are possible. (ADR 0016.)
_Avoid_: Reference data (that is external, per ADR 0006), observed data
(broader).

**Definition (resource class)**:
The cross-root resource class of human-named, human-authored records —
**Project**, **WorkflowTemplate**, Host spec. Replicated everywhere,
editable from any root including offline; merged field-by-field: a write
made having seen the current value supersedes silently, concurrent
same-field writes surface as conflicts and are never auto-resolved; deletes
are permanent tombstones. (ADR 0016.)
_Avoid_: Config, global resource, CRDT-as-a-noun.

**Home-bound Runtime**:
The cross-root resource class reconciled only at its home, which is fixed at
birth where the work runs — **Convoy** records at their coordinating root,
**Vessels** at their placement host, **TerminalSessions** with their PTYs.
Elsewhere it is a read-only, staleness-stamped replica. A convoy spans logs
by construction; its record and its vessels never share a fate. Death of the
home yields readable memory and a truthful inventory, never resurrection.
(ADR 0016.)
_Avoid_: Local resource, host-pinned.

**Homing seam**:
One of exactly two places where a new record's home departs from its
parent's: admission placement (a **Convoy** is born at its primary
placement host) and per-child actuation locality (a convoy's vessels,
environments, and terminal sessions are born where each is actuated).
Everywhere else, a controller authors a child record only at the home of
its parent — the creation cascade. (ADR 0033; seams ruled in ADR 0032.)
_Avoid_: Re-home (reserved against by **Succession**), handoff, migration.

**Code-seeded Builtin**:
The micro-class of records seeded identically by code at every root's
startup — builtin **WorkflowTemplates** such as `scratch`. Same-name
multi-root authorship is legal for exactly this class; content is
determined by the running generation, so divergence is expected only
mid-roll and surfaces as a condition if it persists on a settled fleet.
A human edit makes the record a **Definition** shadowing a seed. (ADR 0033.)
_Avoid_: Builtin definition (conflates the classes), seeded default.

**Succession**:
How a **Convoy** record changes home: a new home authors a successor record
(`succeeded_from` ref) and each vessel's host repoints its convoy ref —
cooperatively for a live handoff, unilaterally after `host declare-lost`.
Succession moves coordination only; work itself changes hosts exclusively by
re-provisioning from durable inputs (pushed branch + Brief). (ADR 0016.)
_Avoid_: Migration, re-home, failover.

**Aggregator**:
A view-time component that pieces observed resources together (across hosts or
providers) on demand, for a particular reason — an event, a view. Where any
**Correlation** lives now that it is no longer a core always-on service. Treats
observed views as rebuildable, not as a continuous log.
_Avoid_: Merger, the correlation engine (that is the retired baked-in form).

**Generation**:
A lifespan of the ephemeral observed-resource store. A daemon restart discards
observed state and starts a new generation (repopulated by a full provider
refresh). Watch-from-version is valid only within a generation; a consumer or
federated replica that sees the generation change must re-list. The durable
**Managed** log has no generations — its version is continuous across restarts.
Distinct senses: see **Convoy generation** and **Fleet generation**.
_Avoid_: Epoch, session, restart-id.

**Convoy generation**:
One incarnation of a standing **Convoy**: a single Convoy record holding that
life's crew turns, archive pointers, and terminal reason (ADR 0032). Records
are never reused across restarts — an ensure rebuilds by admitting the next
generation; terminal generations are retained as history. At most one live
generation exists per **Role Address**. Distinct from the store-lifespan
sense of **Generation**, and from **Fleet generation** in the deployment
pipeline.
_Avoid_: Incarnation (in code), husk (except informally for a terminal
generation blocking nothing).

**Fleet component**:
An independently pinned unit of installed fleet software or skills (ADR 0037).
Its artifact is the installable archive, distinct from caches used to build it.
A component measures what it provides and declares what it requires from the
other components installed alongside it. Project-distributed tools and skills
can be promoted to fleet components.
_Avoid_: Build cache, whole generation, project (a component need not be a project).

**Fleet generation**:
A signed selection of **Fleet component** identities and artifact digests for
the fleet's supported platforms, with platform-independent components shared.
Composition checks that the selected components meet each other's requirements;
rollback selects a previous generation. Distinct from **Generation** of the
observed store and **Convoy generation** of a standing convoy.
_Avoid_: Monolithic build, rebuild, convoy incarnation.

**Provisioning**:
Bringing an execution context into being — a checkout, an **Environment**
(container/host-direct), the sockets and forwarding a **Vessel** needs to run.
Interacts closely with **Federation**.
_Avoid_: Setup, bootstrap.

**Environment**:
A provisioned execution context in which a **Vessel**'s **Processes** run —
host-direct, a nested container/sandbox (docker, sandbox-exec, firecracker), or
service-provided (runpod, modal, aws). Most resources live *in* an Environment.
A nested Environment owns its crews' session baseline, including credentials
declared for that Environment. Crew declarations override the baseline;
ambient settings of the containing Host are not declarations for the nested
Environment.
A **Host** is/has a direct environment and may contain nested ones; the precise
host/environment relationship is still being pinned down.
_Avoid_: Sandbox (reserve for the future restricted-execution feature), VM.

**Lost**:
An **Environment** or **Vessel** whose previously provisioned execution backing
has disappeared. Its work is recoverable, distinct from failed provisioning;
reviving it requires rehydration, which is not available yet (#2872).
_Avoid_: Failed, reprovisioning.

**Terminal convoy outcome**:
A **Convoy** settled as Landed, Failed or Abandoned. Further work belongs to an
explicit continuation or a new generation; resume and turn delivery preserve
the terminal outcome.
_Avoid_: Parked, idle.

**Presentation**:
How running work is surfaced to a person — which panes/surfaces show which
**Processes**, across multiplexers and external windows. Dual to placement.
Presentation managers read flotillad's tables, directly or through a Tender
**Binding** (#4659); the in-daemon **PresentationManager providers** are retired
(ADR 0059).
_Avoid_: Layout, UI, workspace template (the latter is one mechanism).

**Demand**:
A work-side call on a **Principal**'s attention: the work cannot progress
without a person — a permission prompt, a workflow human-gate, a review/demo
approval. Queue-natured (raised, routed, satisfied/acknowledged) and addressed
through the principal's **Regards** for surfacing. Derived from attention
observations and explicit gates; never itself a phase.
*(ADR 0064: the Demand kind retires. A Demand is a Message that expects an
outcome, sent to the role that must act; escalation is a chain of roles.)*
_Avoid_: Notification, alert (those are renderings of a routed Demand).

**Regard**:
A **Principal**'s intention to be looking at a thing (a vessel today; convoys
and other kinds later) — *expressed* (attach, focus, opening a latent) or
*implicit* (policy-emitted, e.g. at convoy creation; expected to narrow as
trust grows). Regards decay when the thing leaves actual focus across the
principal's surfaces; a **pin** is a regard that never expires. The live
regard set is the principal's **searchlight**; any "working set" is derived
from it, never curated as a separate list. Ambient surfaces (kiosk grids,
fleet visualisations) neither emit nor refresh regards — only focal
interaction does.
_Avoid_: Subscription, watch (mechanisms), working set (a derivation, not a
thing).

**Principal**:
A person whose attention the system routes and economises. Principals hold
**Regards**, receive **Demands**, and act with human authority (overrides,
approvals). Agents are never principals.
*(ADR 0064: Principal retires into roles. A person acts by consuming a declared
role; a person's own inbox is a role with one holder. This entry stays as a
pointer for one generation.)*
_Avoid_: User (ambiguous with OS users), operator.

**Latent**:
An awareness-band presentation entry rendered with presence but no
attachment to real processes — a ready issue in a sidebar, a dormant repo, a
running-but-unregarded convoy. Opening a latent *is* expressing a **Regard**.
_Avoid_: Placeholder, stub, collapsed tab (renderings of a latent).

**Salience**:
The centrally-computed urgency hint on a projection node or entry
(none/info/attention/urgent). The mesh decides what *is* urgent (the
demand-join, computed once); each **Surface** decides what urgent *looks*
like. Badges are renderings of salience, never data.
_Avoid_: Priority (work-scheduling word), severity (error word), badge (a
rendering).

**Surface**:
A presentation client of Flotilla — the ratatui **TUI**, a future web UI, or
**uishell** — that consumes the resource store + **Aggregator** + a shared
**View Model** over HTTP-over-UDS and renders it in its own idiom. Surfaces own
rendering; they do not own truth.
_Avoid_: Frontend, client (too generic). (A Surface *renders* **Views**; it is
not one.)

**View**:
An addressable instance of a **ViewKind** with typed parameters — convoys in a
namespace, one vessel, one repo dashboard, a welcome screen. The unit a
**Surface** opens, deep-links to, and renders (via the **View Model**).
Identity *is* kind + parameters: opening an already-open View's address focuses
it, never duplicates it. Surface-agnostic: the TUI shows an open View as a tab,
a Presentation Manager as a scoped pane, a web surface as a page. Its **label**
is a display projection (short by default, disambiguated on collision,
user-overridable) — never part of its identity.
_Avoid_: Tab (the TUI-local container for an open View), page, screen, widget.

**View Model**:
A surface-agnostic description of what to show and what can be done — sections,
columns, rows bound to resources, and the **Intents** (actions) available on
them — with no rendering or styling baked in. Each **Surface** renders it
natively. Partly latent in the TUI today (`SectionTable`/`ColumnDef`).
_Avoid_: Widget, layout, table (those are renderings of a View Model).

**Intent**:
A surface-agnostic action available on a resource/row (e.g. open PR, check out,
attach), with its own availability rules, resolving to a control-plane command.
The reusable action model shared by all **Surfaces**.
_Avoid_: Command (the resolved wire form), keybinding, button.

**PersistentAgent**:
The resource kind for a long-lived agent that operates the fleet rather than
writing code. One kind for all roles (role is a label); its spec carries a
charter, a scope (its island's namespace), a **VesselRequirement** for its
residency, and a **memory ref**. A reconciler keeps it materialised — today a
**free-floating Vessel** running a harness; later possibly a direct agent loop
(a different materialisation, not a different concept).
_Avoid_: Meta-agent-as-a-kind (Meta-agent is the concept, this is the resource),
Officer, bot, daemon.

**Governor**:
The **PersistentAgent** role stewarding an **Island**: reads its repos but does
not edit source or raise its own PRs; maintains issues and docs; watches
upstreams; launches convoys for its own project only. Frontier-class Governors
may orchestrate simple convoys directly, spinning up a **Bosun** for complex
ones. The aspiration is instilled stewardship — improving quality, looking out
for updates.
_Avoid_: Repo bot, maintainer-agent.

**Navigator**:
The fleet role that organises the ideation queue for the operator to select and
mix. It does not make global dispatch decisions.

**Bosun**:
The **PersistentAgent** role scoped to a single **Convoy**: the orchestrating
agent (ADR 0008) that chivvies it along — continuation, unsticking, rewind —
issuing **VesselRequirements** and routing information between crews.
_Avoid_: Orchestrator (generic), pipeline runner.

**Agent Memory**:
A **PersistentAgent**'s durable state: a *directory that survives
re-materialisation*, referenced from its spec and materialised into whatever
the agent inhabits. Backing is deliberately pluggable — local filesystem (the
solo-machine starter), a git repo (e.g. the lab hub), object storage (the
enterprise destination). Never the island repo itself.
_Avoid_: Scratch space (it is durable), transcript (that is the harness's).

**Meta-agent**:
The concept of a persistent agent that operates the fleet rather than writing
code — stewardship (Governor), convoy-driving (Bosun), ideation (Navigator),
accounting (Purser), presentation (Yeoman). Dispatch and allocation are
deterministic substrate decisions; the Quartermaster dispatch-agent idea is
retired (ADR 0058).
_Avoid_: Bot, assistant.

**Settlement Claim**:
The crew's turn-ending report (ADR 0017): the crew *claims* its brief is
fulfilled. Claims are never world-facts and never evidence of safety;
integration conditions and observations judge the world. Since ADR 0061 it
carries no deliverable reference. Crews no longer file one: a crew member's
part ends when its **Promises** are kept or retracted, and the only claim left
is an operator's forced `crew complete --force`.
_Avoid_: Completion (that is the admission-time stage), outcome, result.

**Disposition**:
The one-word answer a **Settlement Claim** gives, chosen from the list its
**Brief** declared (e.g. `merged | changes-pushed | blocked`). Recorded
beside the free-text message so drivers branch on the word instead of
parsing prose.
_Avoid_: Outcome, result kind (the overturned objectified forms — ADR 0027).

**Observation**:
A projection of an external system's state (PR state, checks, a container),
carrying `observed-at` and permitted to be Unknown. Unknown triggers nothing
and closes nothing. Exit conditions of workflows should be observations, not
claims.
_Avoid_: Fact (histories are evidence — ADR 0023), event.

**Condition Leaf**:
One serializable, three-valued comparison against one stored record of
the machine, a **Settlement Claim**, or an **Observation**:
`(record address, field path, operator, bound literal)` evaluating to
True, False, or Unknown. Unknown is structural (absent record, Unknown
observation, or staler than the demanded freshness) and triggers nothing.
Cross-record references (a claim's timestamp for postdating, a prior head
SHA) are **bound at subscription time** and frozen into the row as
literals — evaluation stays single-record and pure. The admitted path
vocabulary is closed: an unknown path is a loud admission error, never
Unknown-forever. No connectives; `wait` ORs leaves; all other composition
(AND, loops, budgets) lives in the caller's own language. Named
definitions are layered data, not new objects. (Ruled in the #1322 grill,
2026-08-03.)
_Avoid_: Rule (that is a leaf bound to a wake or crew turn), expression
language.

**World Terminal**:
An **Observation** about a workflow's artifact that makes the work genuinely
over (`cr.merged`, `cr.closed`) — the only legal right-hand side of an
**Exit Table** (ADR 0028). Facts about the convoy's own effort (budget,
staleness) are never world terminals: budget is a delivery policy, staleness
an attention flag, give-up an explicit reap.
_Avoid_: Completion (the admission-time stage), done.

**Exit Table**:
A workflow definition's declared exit: named **Dispositions** each bound to
one **World Terminal** leaf; the first to fire writes `Landed` and records
its name (ADR 0028). `exit: claim` is the declarable degenerate case for
artifact-less work.
_Avoid_: Success criteria, completion condition.

**Landed**:
The **Convoy** phase meaning the work is over in the world: a row of its
**Exit Table** fired on a **World Terminal** (for example the change request
merged), and the convoy records that disposition's name (ADR 0028). It is
terminal, like `Failed` and `Abandoned`: nothing re-opens it. More work is an
explicit continuation, either a new generation or a new convoy with
`--continue-pr` (ADR 0059).
_Avoid_: Done (a crew work phase), merged (one possible world terminal),
complete.

**Promise**:
Something one crew member undertakes to produce that someone else can check
(ADR 0061). It is owned by a vessel/role, sourced from the workflow template,
the dispatch, or the crew, and has a kind (`pr`, `ref`, `decision-ledger`,
`demo-video`, …) whose rule says when it is kept. States: `open`,
`submitted`, `kept`, `retracted`. A crew retracts only its own promises; a
template or dispatch promise it cannot keep is a `retraction-proposed`
**Stall**. Stored in Convoy status per crew member.
*(ADR 0064, effective at the #3108 cut-over: promise kinds are declared, not
built in, including the kinds named above. Each kind declares its submission
shape, what it observes and where, and what keeps it; kind names never appear in
a machine, a gate or the storage schema. A `decision` promise, for example, is
kept when an existing issue is closed with a resolution, or when a submitted
issue of a declared shape, created during the convoy, is observed with that
shape.)*
_Avoid_: Deliverable (collides with Turn Delivery), task, todo, obligation.

**Submission**:
One attempt to keep a **Promise** — the PR, ref, upload or ledger submitted,
with traceable metadata (commit, digest) and its verdict (ADR 0061). A
rejection returns the promise to `open`, keeping the submission in its
history. Submitting without a matching promise creates one.
_Avoid_: Delivery, fulfilment (both already mean something else).

**Durability Fence**:
The obligation a **Settlement Claim** carries: everything the convoy will
ever need again is durable at claim time — commits pushed, session log
flushed (ADR 0028). Enforcement flags rather than rejects; delivery restores
durable records only, and work not durable at the fence is legitimately
lost.
_Avoid_: Checkpoint, sync.

**Delivery Ladder**:
The degradation ladder ensure-flavored turn delivery walks to restore agent
context (ADR 0028, amended by ADR 0059): revive the role's bound
**AgentSession**, either already live or parked and resumed on a new process
with its **AgentChannels** re-registered; otherwise start a new AgentSession
for the role with a reconstructed **Brief**, the never-fails floor. Only the
floor starts a new conversation. Every delivery records its rung; rung selection is
an experiment, not an edict.
_Avoid_: Retry, failover.

**Leaf Engine**:
The single daemon-side event-delivery mechanism evaluating **Condition
Leaves** for all watcher kinds — hanging `wait` callers and parked convoys
(the `Landing` reconciler) alike (ADR 0028; built by #1322). Its
leaf enumeration is the shared legal vocabulary for **Exit Tables**, wakeups,
and waits. Since ADR 0045, every holding phase arms rows, each row declares
its **Maker**, and the engine judges **Stalls** over them.
_Avoid_: Event bus (there is no second one — ADR 0027), scheduler.

**Maker**:
What can turn an armed **Condition Leaf** True, declared on every leaf row
(ADR 0045). There are three kinds:
- *observed*: a refresher maintains the fact, and an external system acts;
- *actor*: a named crew member, governor or operator acts through a verb;
- *controller*: the owning reconciler retries, with a declared retry
  disposition.

A maker is *able* when it will act without prompting: a fresh refresher, a
Working actor, or a retryable controller under its ceiling.
_Avoid_: Owner (ownership is the owner-ref GC relation), producer.

**Stall**:
A non-terminal holding state with no armed row whose **Maker** is able
(ADR 0045). It is judged by the **Leaf Engine** on the resource's authority
host and recorded as a `Stalled` condition. It is structural, never an idle
timer: an idle actor owing an unmet row is stalled at once, after a
debounce sized to how good the idle evidence is. Standing roles that owe
nothing are *available*, not stalled.
_Avoid_: Hang, timeout, idle (idleness is evidence about a maker, not the
stall itself).

**Supervision Ladder**:
The declared escalation path a **Stall** climbs (ADR 0045):
1. a bounded mechanical nudge phrased from the leaf;
2. the convoy's Bosun, otherwise the island's Governor;
3. the operator.

Workflows may override it. Supervisors act only through verbs and never
transition phases. A crew member's `crew stall` enters the ladder directly.
_Avoid_: Escalation policy, on-call.

**Convoy Subject**:
A convoy's typed link to a source-scoped external thing: a change request, an issue, or later others. The subject is the link (the relationship plus its discovery sources); the thing is its own entity (`ChangeRequest`, `Issue`) with its own observed state (ADR 0049, ADR 0051). It is identified by `(kind, service, scope, id)`, forge-relative, and carries a typed relationship: works_on, produces, adopts, supersedes or references (ADR 0049). Declared subjects are in convoy spec; discovered ones are in status, with their sources. There are three reference forms:
- **internal canonical**: the leaf address, for storage;
- **external canonical**: the forge URL, for copying and hand-off;
- **short**: `repo#n` for an issue, `repo!n` for a change request.
_Avoid_: The convoy's PR (there may be several, across repositories).

**Carry**:
Something that moves with a cross-vessel handoff (ADR 0050): repository state (always, by default), named artifacts, context, or an agent-added path. The workflow declares what carries, the agent may add more, and the system chooses the transport:
- the installation's configured handoff store (any daemon-reachable git remote) for repository state;
- the artifact store for files;
- point-to-point on the same host.

A carry is staged and verified before the receiving crew's turn; a missing carry is a stall. Within one vessel, carrying is a no-op.
_Avoid_: Sync, transfer (mechanisms), ambient state.

**ManifestRoot**:
The resource that owns reconciliation of one declared manifest root, such as project-map on kiwi (ADR 0048). Its **spec** holds operator intent: per-document suspend, and sync/adopt requests as tokens. Its **status** holds the controller's judgement per document: applied, refused, drifted or suspended, with the reason and hashes. Its home is the host whose checkout it reads, and it replicates read-only. Managed objects carry only provenance annotations (source, path, revision, baseline hash).
_Avoid_: Manifest annotations as state; refusal flag.

**Park Depth**:
How deeply something is parked. A vessel sits on the vessel-is-a-cache
spectrum: warm process → suspended vessel → no vessel, logs archived
(ADR 0028). An **AgentSession** is `live` (a process runs its harness),
`parked` (no process; the conversation can resume from its transcript and
agent home) or `archived` (transcript and agent home kept in durable storage
away from any vessel) (ADR 0059). Depth changes delivery latency and
re-provisioning work, never what `Landing` means.
_Avoid_: Hibernation tier, vessel state (the vessel has its own lifecycle).

**Image Layer**:
One versioned definition in a crew image: a Dockerfile fragment with pinned
downloads, the capabilities it provides and requires, a probe and its declared
files. Its tier fixes its place: base, shared, project or agent runtime
(ADR 0062).
_Avoid_: stage, spine, capability layer, utilities layer.

**Image Stdlib**:
The **Image Layer** definitions shipped as data with each flotilla release.
Installation and project definitions of the same name shadow them.
_Avoid_: baseline, curated image.

**Image Selection**:
The base and shared layers a **Project** names in its `image:` block, or the
installation default (the cascaded `CrewDefaults` `image:`) when it names
none. **Fulfilment Kinds** never select layers: a kind omits `image` to run the
composed image, or names a literal image.
_Avoid_: composition selection.

**Image Composition**:
The ordered **Image Layer** list one vessel's image is built from: base, shared
layers, project layer, agent runtime. It is derived from the **Image
Selection**, the vessel's **Capability Needs** and its crews' harnesses, and
never declared whole.
_Avoid_: recipe.

**Image Identity**:
The hash of an **Image Composition**'s ordered definitions. Equal identities
are the same image, built once per architecture (and, without a registry, per
builder host) by one `ImageBuild` and recorded with its digest in the status of each vessel that runs it.
_Avoid_: recipe key, execution key.

**Build Service**:
Flotilla's port that turns an **Image Composition** and an architecture into
an image digest, such as BuildKit on an owned host or a managed builder.
_Avoid_: CI image pipeline, image builder runner.

**Environment Provider**:
Makes one **Environment** spec kind real through preparation, provisioning,
inspection and destruction. A **Provider Instance** identifies one host-local
runtime endpoint or namespace. Host-direct is an adoption provider; cloud-agent
vessels follow a separate creation route.

**SSH Host**:
A **Host** with no flotillad of its own, declared `ssh_host = true` in its
owning daemon's `hosts.toml`. The owning daemon reaches it over SSH, runs each
vessel there through drydock's vessel agent, and is the only daemon that places
on it. It has no front door (#3792, #3956).

**Local Image Cache**:
The image inventory owned by one **Provider Instance** on one **Host**.
A digest held in one cache does not imply it is available in another cache on
that Host.

## Retired terms

These words name models that are retired. Code may still contain them until
removal lands; new docs and code use the replacement.

**Recipe Key**:
The identity of an image layer's resolved build inputs and parent chain.
Retired with per-stage builds: say **Image Identity** (ADR 0062).
_Avoid_: recipe key.

**AttachableSet**:
The per-host, checkout-keyed terminal registry (`attachables/registry.json`)
behind the prepare-terminal and personal-checkout workspace commands.
Retired: terminals are **TerminalSessions**, later **Processes** (ADR 0059).
_Avoid_: attachable set (as a model of terminals).

**PresentationManager provider**:
An in-daemon provider (cmux, zellij) that laid out multiplexer workspaces,
driven by the presentation reconciler. Retired with that reconciler:
presentation managers read flotillad's tables from outside flotilla's core
(ADR 0059, #2916, #4659).

**Personal-checkout workspace**:
A multiplexer workspace prepared for a hand-managed checkout through an
AttachableSet. Retired with it (ADR 0059).

**Holder**:
The undefined "live session filling a role" in ADR 0055's first wording.
Retired: say the **AgentSession** named by the role's current **Role
Binding**, or *unbound* when there is none (ADR 0059).

## External Collaborators

These are sibling products in separate repositories, reached over
HTTP-over-UDS (and, for cleat, a C ABI for native embedding):

- **cleat** — terminal/PTY/VT engine.
- **porthole** — window-system helper for composing external side-by-side
  surfaces.
- **uishell** — native UI shell (RAD-derived) that composes Panels/Views and
  embeds cleat; the intended premier interface to Flotilla.
