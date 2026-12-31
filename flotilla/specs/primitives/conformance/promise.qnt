// Full-graph conformance harness for the Promise machine. Promise 1 needs the reviewer and a merged
// pull request; promise 2 only the reviewer. Each may be tried twice. An answer names a try that is
// the latest, older, or not handed in yet. A keep reads what was last seen of both pull requests,
// every way it can be. `promises` writes inside its actions, so `moved` says those writes again;
// whether an event is taken is `promises`' own rule.
module promise_conformance {
  import promises(TRIES = Map(1 -> 2, 2 -> 2)) as P from "../machines/promises"
  type Event = Ask(P::Convoy) | Submit(P::Work) | Answered({ try: int, says: P::Answer }) | Drop | Decide | Keep(int -> P::Pr)
  type Refusal = AlreadyAsked | ConvoyClosed | NotAsked | Settled | NotSubmitted | NotLatest | Left
  type Next = Moved(P::Promise) | Refused(Refusal)
  type Record = { id: int, promise: P::Promise }
  type Probe = Started | Stepped({ from: Record, event: Event, result: Next })
  var record: Record
  var probe: Probe

  pure val unseen = { head: 0, state: P::Unopened }
  pure val seen = Set(1, 2).map(h => Set(P::OpenPr, P::Merged, P::ClosedPr).map(s => { head: h, state: s })).flatten().union(Set(unseen))
  pure def works(id: int): Set[P::Work] =
    if (id == 1) Set(1, 2).map(p => Set(1, 2).map(c => { pr: p, commit: c })).flatten() else Set({ pr: 0, commit: 1 })
  pure def events(id: int): Set[Event] =
    Set(P::Open, P::Closed).map(c => Ask(c))
      .union(works(id).map(w => Submit(w)))
      .union(1.to(3).map(t => Set(P::Accepted, P::SentBack).map(a => Answered({ try: t, says: a }))).flatten())
      .union(Set(Drop, Decide))
      .union(seen.map(a => seen.map(b => Keep(Map(1 -> a, 2 -> b)))).flatten())

  pure def taken(id: int, p: P::Promise, e: Event): bool = match e {
    | Ask(c) => P::mayAsk(c, p)
    | Submit(_) => P::maySubmit(p)
    | Answered(a) => P::mayAnswer(p, a.try)
    | Drop => P::mayDrop(p)
    | Decide => P::mayDecide(p)
    | Keep(prs) => P::mayKeep(id, p, prs)
  }
  pure def moved(p: P::Promise, e: Event): P::Promise = match e {
    | Ask(_) => { progress: P::Pending, decided: false, tries: [] }
    | Submit(w) => { ...p, progress: P::Submitted, tries: p.tries.append({ work: w, answer: P::Waiting }) }
    | Answered(a) => {
        ...p,
        progress: if (a.says == P::SentBack) P::Pending else P::Submitted,
        tries: p.tries.replaceAt(p.tries.length() - 1, { ...P::latest(p), answer: a.says }),
      }
    | Drop => { ...p, progress: P::Dropped }
    | Decide => { ...p, progress: P::Kept, decided: true }
    | Keep(_) => { ...p, progress: P::Kept }
  }

  // Why an event isn't taken: for the engine to give the same reason, not a rule of its own.
  pure def why(p: P::Promise, e: Event): Refusal = match e {
    | Ask(_) => if (p.progress != P::NotAsked) AlreadyAsked else ConvoyClosed
    | _ =>
      if (p.progress == P::NotAsked) NotAsked
      else if (P::settled(p)) Settled
      else if (p.progress != P::Submitted) NotSubmitted
      else match e { | Answered(_) => NotLatest | _ => Left }
  }

  action init = {
    nondet id = Set(1, 2).oneOf()
    all { record' = { id: id, promise: { progress: P::NotAsked, decided: false, tries: [] } }, probe' = Started }
  }
  action step = {
    nondet e = events(record.id).oneOf()
    val n = if (taken(record.id, record.promise, e)) Moved(moved(record.promise, e)) else Refused(why(record.promise, e))
    all {
      // How many tries there may be is the graph's bound, not a rule.
      match e { | Submit(_) => record.promise.tries.length() < P::TRIES.get(record.id) or not(P::maySubmit(record.promise)) | _ => true },
      record' = match n { | Moved(p) => { ...record, promise: p } | Refused(_) => record },
      probe' = Stepped({ from: record, event: e, result: n }),
    }
  }
}
