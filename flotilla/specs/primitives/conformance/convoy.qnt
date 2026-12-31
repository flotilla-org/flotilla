// Full-graph conformance harness for the Convoy machine: TLC enumerates every
// reachable state, each recording one admission or step probe (the convoy
// before, the event, and its outcome) for the Rust conformance test.
//
// Event domain. Promises 0 and 1; promise 1 is never admitted, so it stays
// unknown until declared. Seats "a" (root) and "b" (under "a") are admitted,
// and "z" never is. Features are spread across requests rather than
// multiplied, which keeps the graph small: a request
// admits promise 0 (template or dispatch) alone or beside a duty (lifetime or
// while open), or only a lifetime duty, which the crew's Declare of promise 0
// then joins. The deciding seat matters only to the Owner authority, so the
// other classes decide as "s", and an empty reason is probed for the operator
// only. A crew promise takes two submissions, which reaches resubmission and
// stale evidence, and others one; Submit leaves the domain at that bound. The
// seat edges that move are probed in convoys admitted for them, marked by an extra seat: "y" for
// AddSeat ("c", then "d", which fills the cap of four), Resupervise and the
// subject edges, and "f" for FailSeat, both with no Declare; "g" for
// RetireSeat and ReplaceSeat (one per seat), where the promise settles by
// verdict or retraction. Their refusals are
// probed in every convoy, once each; once "b" is retired, Declare to it and
// AddSeat under it. Relaunch moves in "r", with no Declare: "r" fails, and
// "r", "b" and "r" beside "a" relaunch, each seat up to twice, which bounds
// its replacements; a roll relaunches "a", retires "b" and creates "c" and,
// under it, "d", which fills the cap of four live seats. Its refusals are
// probed in "r" against the configuration (seats past the cap, a parent
// retiring, a child before its parent, a name twice) and in every convoy
// against the seats (unknown, named twice, retiring) and the configuration
// (retiring an unknown seat, a new seat under an unknown one or already
// used). A convoy admitted without a crew starts with "a", "b" and the
// lifetime duty, which is the convoy a request with that duty admits; its
// refusals (no lifetime duty, a child before its parent, an owner that is no
// seat) are probed there, and Start's own in every convoy. Subject "cr" is linked from each source, unlinked and linked again
// in "y", which bounds its link rows at two, and its refusals
// are probed in every convoy. A link from another source than Claim, or a
// second row, is probed only for unlinking. An Abandon's cause is not
// checked, and each cause is its own ended state, so the work-failed cause is
// probed in "f" only. Retire is probed in every state with its holds unread,
// read empty and read naming one dependent.
module convoy_conformance {
  import convoy(SEAT_LIMIT = 4, REPLACEMENT_LIMIT = 1) as C from "../machines/convoy"
  // The one convoy each run admits.
  pure val id = 0
  // The convoy's parts as one value: the state a probe starts from, and what
  // the Rust state value encodes to.
  type Convoy = { phase: C::Phase, project: str, priority: int, duties: C::DutyId -> C::Duty, retired: Set[C::DutyId],
    promises: C::PromiseId -> C::PromiseRecord, seats: C::Seat -> C::SeatRecord, subjects: List[C::LinkRow] }
  def current: Convoy = { phase: C::phase.get(id), project: C::project.get(id), priority: C::priority.get(id), duties: C::duties.get(id),
    retired: C::retired.get(id), promises: C::promises.get(id), seats: C::seats.get(id), subjects: C::subjects.get(id) }
  type Probe = Unadmitted
    | Admitted({ request: C::ConvoyRequest, outcome: C::Outcome })
    | Stepped({ from: Convoy, event: C::Event, outcome: C::Outcome })
  var probe: Probe
  pure val definition = { kind: "opaque", target: "target" }
  pure def admitted(source: C::Source): C::PromiseId -> C::AdmittedPromise = Map(0 -> { promise: definition, source: source, owner: "a" })
  pure val lifetime = Map(0 -> { owner: "a", scope: C::Lifetime, terms: "terms" })
  pure val whileOpen = Map(0 -> { owner: "a", scope: C::WhileOpen(Set(0)), terms: "terms" })
  pure def root(by: str): C::SeatRequest = { parent: C::Root, supervisedBy: by }
  pure def under(seat: C::Seat, by: str): C::SeatRequest = { parent: C::Under(seat), supervisedBy: by }
  pure val seats = Map("a" -> root("op"), "b" -> under("a", "a"))
  pure def request(promises: C::PromiseId -> C::AdmittedPromise, duties: C::DutyId -> C::Duty, known: bool): C::ConvoyRequest =
    { project: "project", projectKnown: known, promises: promises, duties: duties, seats: seats, priority: 1 }
  pure val requests = Set(
    { ...request(Map(), Map(), true), seats: Map() }, { ...request(Map(), Map(), false), seats: Map() },
    request(Map(), Map(), true), request(Map(), whileOpen, true), request(Map(), lifetime, true), request(Map(), lifetime, false),
    request(admitted(C::Template), Map(), true), request(admitted(C::Template), Map(), false), request(admitted(C::Dispatch), Map(), true),
    request(admitted(C::Template), lifetime, true), request(admitted(C::Template), whileOpen, true),
    { ...request(admitted(C::Template), Map(), true), seats: Map("b" -> root("op")) },
    { ...request(admitted(C::Template), Map(), true), seats: Map("a" -> under("b", "op"), "b" -> under("a", "op")) },
    { ...request(admitted(C::Template), Map(), true), seats: Map("a" -> under("a", "op")) },
    { ...request(Map(), lifetime, true), seats: seats.put("y", root("op")) },
    { ...request(Map(), lifetime, true), seats: seats.put("f", root("op")) },
    { ...request(admitted(C::Template), Map(), true), seats: Set("c", "d", "e").fold(seats, (m, s) => m.put(s, under("a", "a"))) },
    { ...request(admitted(C::Template), lifetime, true), seats: seats.put("g", root("op")) },
    { ...request(Map(), lifetime, true), seats: seats.put("r", root("op")) })
  def seatProbe: bool = C::known(id, "y")
  def growthProbe: bool = C::known(id, "g")
  def failProbe: bool = C::known(id, "f")
  def relaunchProbe: bool = C::known(id, "r")
  pure def relaunch(seats: List[C::Seat], c: C::Reconfiguration): C::Event = C::Relaunch({ seats: seats, configuration: c })
  pure def configure(seats: List[C::NewSeat], retire: List[C::Seat]): C::Reconfiguration = C::Configured({ seats: seats, retire: retire })
  pure def newSeat(seat: C::Seat, parent: C::Parent): C::NewSeat = { seat: seat, parent: parent, supervisedBy: "a" }
  pure val crew = [{ ...newSeat("a", C::Root), supervisedBy: "op" }, newSeat("b", C::Under("a"))]
  pure def start(seats: List[C::NewSeat], duties: C::DutyId -> C::Duty): C::Event = C::Start({ seats: seats, duties: duties })
  // Each relaunched seat is below two replacements.
  def relaunchable(seats: List[C::Seat]): bool = seats.foldl(true, (ok, s) => ok and C::seatRecord(id, s).replacements < 2)
  pure val authorities = Set(C::Operator, C::ConvoySupervisor, C::Dispatcher, C::Owner, C::OwnerSupervisor)
  pure def deciders(a: C::Authority): Set[C::Seat] = if (a == C::Owner) Set("a", "b") else Set("s")
  pure def reasons(a: C::Authority): Set[str] = if (a == C::Operator) Set("", "decision") else Set("decision")
  pure val ids = Set(0, 1)
  // Holds unread, read empty, and read naming one dependent.
  pure val holdings = Set(C::Unread, C::Read(Set()), C::Read(Set("message:m")))
  pure def bound(r: C::PromiseRecord): int = if (r.source == C::Crew) 2 else 1
  def submittable(p: int): bool = not(C::promises.get(id).keys().contains(p))
    or C::promiseRecord(id, p).submissions.length() < bound(C::promiseRecord(id, p))
  // "cr" is linked from each source first, then from Claim.
  def linkSources: Set[C::LinkSource] =
    if (C::subjects.get(id).length() == 0) Set(C::Claim, C::ByOperator, C::Relay, C::Branch) else Set(C::Claim)
  // A row's source and a second row change no rule, so a convoy holding either
  // is probed only for unlinking; the rest of the domain is explored with one
  // row from Claim.
  def linkOnly: bool = C::subjects.get(id).length() > 1 or C::subjects.get(id).select(l => l.source != C::Claim).length() > 0
  def events: Set[C::Event] =
    (if (seatProbe or growthProbe or failProbe or relaunchProbe) Set()
      else Set("a", "z").map(o => C::Declare({ promise: 0, definition: definition, owner: o })))
    .union(ids.filter(p => submittable(p) and not(growthProbe)).map(p => Set("a", "b").map(by => Set(true, false).map(d =>
      C::Submit({ promise: p, by: by, reference: "ref", durable: d }))).flatten()).flatten())
    .union(ids.map(p => C::Reject({ promise: p })))
    .union(Set(0, 1, 2).map(n => C::Keep(C::Observed({ promise: 0, submission: n }))))
    .union(Set(C::Keep(C::Observed({ promise: 1, submission: 1 }))))
    .union(ids.map(p => authorities.map(a => reasons(a).map(r =>
      C::Keep(C::Verdict({ promise: p, by: "s", authority: a, reason: r })))).flatten()).flatten())
    .union(ids.map(p => authorities.map(a => deciders(a).map(by => reasons(a).map(r =>
      C::Retract({ promise: p, by: by, authority: a, reason: r })))).flatten().flatten()).flatten())
    .union(ids.map(p => authorities.map(a => deciders(a).map(by =>
      C::Reassign({ promise: p, to: "b", by: by, authority: a }))).flatten()).flatten())
    .union(ids.map(p => C::Reassign({ promise: p, to: "z", by: "s", authority: C::Operator })))
    .union(Set(0, 1).map(d => Set(true, false).map(a => C::RetireDuty({ duty: d, authorised: a }))).flatten())
    .union(Set(C::AddSeat({ seat: "c", parent: "a", supervisedBy: "a", authorised: false }),
      C::AddSeat({ seat: "a", parent: "a", supervisedBy: "a", authorised: true }),
      C::AddSeat({ seat: "c", parent: "z", supervisedBy: "a", authorised: true }),
      C::Resupervise({ seat: "b", supervisedBy: "s", authorised: false }),
      C::Resupervise({ seat: "z", supervisedBy: "s", authorised: true })))
    .union(if (seatProbe) Set(C::AddSeat({ seat: "c", parent: "a", supervisedBy: "a", authorised: true }),
      C::AddSeat({ seat: "d", parent: "a", supervisedBy: "a", authorised: true }),
      C::Resupervise({ seat: "b", supervisedBy: "s", authorised: true })) else Set())
    .union(Set(C::RetireSeat({ seat: "b", authorised: false }), C::RetireSeat({ seat: "z", authorised: true }),
      C::FailSeat({ seat: "b", reason: "failed", authorised: false }), C::FailSeat({ seat: "z", reason: "failed", authorised: true }),
      C::ReplaceSeat("z")))
    .union(if (growthProbe) Set(C::RetireSeat({ seat: "a", authorised: true }), C::RetireSeat({ seat: "b", authorised: true }),
      C::ReplaceSeat("a"), C::ReplaceSeat("b")) else Set())
    .union(if (C::seatRetired(id, "b")) Set(C::Declare({ promise: 1, definition: definition, owner: "b" }),
      C::AddSeat({ seat: "c", parent: "b", supervisedBy: "a", authorised: true })) else Set())
    .union(Set(relaunch(["z"], C::Unconfigured), relaunch(["a", "a"], C::Unconfigured), relaunch(["b"], configure([], ["b"])),
      relaunch([], configure([], ["z"])), relaunch([], configure([newSeat("c", C::Under("z"))], [])),
      relaunch([], configure([newSeat("a", C::Root)], []))))
    .union(if (relaunchProbe) Set(["r"], ["b"], ["r", "a"]).filter(ss => relaunchable(ss)).map(ss => relaunch(ss, C::Unconfigured))
      .union(Set(C::FailSeat({ seat: "r", reason: "failed", authorised: true }),
        relaunch(["a"], configure([newSeat("c", C::Under("a")), newSeat("d", C::Under("c"))], ["b"])),
        relaunch([], configure([newSeat("c", C::Root), newSeat("d", C::Root), newSeat("e", C::Root)], [])),
        relaunch([], configure([newSeat("c", C::Under("b"))], ["b"])),
        relaunch([], configure([newSeat("d", C::Under("c")), newSeat("c", C::Under("a"))], ["b"])),
        relaunch([], configure([newSeat("c", C::Root), newSeat("c", C::Root)], ["b"])))) else Set())
    .union(Set(start(crew, lifetime)))
    .union(if (C::started(id)) Set() else Set(start(crew, whileOpen), start([newSeat("b", C::Under("a")), newSeat("a", C::Root)], lifetime),
      start([newSeat("b", C::Root)], lifetime)))
    .union(Set(C::Link({ subject: "cr", source: C::Claim, authorised: false }), C::Unlink({ subject: "other", authorised: true })))
    .union(if (seatProbe) linkSources.map(src => C::Link({ subject: "cr", source: src, authorised: true }))
      .union(Set(C::Unlink({ subject: "cr", authorised: true }), C::Unlink({ subject: "cr", authorised: false }))) else Set())
    .union(if (failProbe) Set(C::FailSeat({ seat: "b", reason: "", authorised: true }),
      C::FailSeat({ seat: "b", reason: "failed", authorised: true })) else Set())
    .union(holdings.map(h => C::Landing(h)).union(Set(C::ByHand)).map(e => C::Deliver({ disposition: "merged", uncovered: e })))
    .union(Set(true, false).map(a => Set("", "decision").map(r => C::Abandon({ authorised: a, cause: C::OperatorDecision, reason: r }))).flatten())
    .union(if (failProbe) Set(C::Abandon({ authorised: true, cause: C::WorkFailed, reason: "decision" })) else Set())
    .union(holdings.map(h => C::Retire(h)))
  action init = all { C::init, probe' = Unadmitted }
  // Admission until a request is admitted, then one event per step: an
  // accepted event moves the convoy, a refused one leaves it as it was.
  action step = if (not(C::phase.keys().contains(id))) {
    nondet r = requests.oneOf()
    val o = C::admission(r)
    all { if (o == C::Accepted) C::admitRequest(id, r) else C::unchanged, probe' = Admitted({ request: r, outcome: o }) }
  } else {
    nondet e = (if (linkOnly) Set(C::Unlink({ subject: "cr", authorised: true })) else events).oneOf()
    val o = C::outcome(id, e)
    all { if (o == C::Accepted) C::fire(id, e) else C::unchanged, probe' = Stepped({ from: current, event: e, outcome: o }) }
  }
}
