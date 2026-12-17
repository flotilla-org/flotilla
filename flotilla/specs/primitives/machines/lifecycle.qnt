// Pure typed rules, followed by this resource kind's store and named operations.
module lifecycle {
  // Policy bound in the model; backoff timing is outside this machine.
  pure val MAX_FAILURES = 2
  type AttemptOutcome = Succeeded | AttemptFailed({ retryable: bool, cause: str })
  // Requested carries its attempts. A lifecycle has no Resume, so its one
  // window is the whole history.
  type VanishCause = Lost | Failed(str)
  type Ending = Released | Vanished({ cause: VanishCause })
  // What a releasing thing was realised under, if it was.
  type Held = NotRealised | RealisedAs(str)
  // Releasing: the decision to tear it down is taken, at the writer, on its holder's explicit end
  // and no live release blocker; nothing new may come to depend on it, and it stays live until
  // its teardown completes or it vanishes.
  type State = Requested(List[AttemptOutcome]) | Realised(str) | Releasing(Held) | Gone(Ending) | GaveUp(str)
  type Event = Realise({ present: bool, matches: bool, identity: str })
    | BeginRelease({ holderEnded: bool, unblocked: bool })
    | Release({ teardownComplete: bool }) | Vanish({ absent: bool, cause: VanishCause })
    | Attempted(AttemptOutcome) | FailedEarly({ retryable: bool, cause: str }) | GiveUp({ cause: str })
  type Refusal = Ended | WrongState | MissingEvidence
  type Next = Moved(State) | Refused(Refusal)
  pure def failed(o: AttemptOutcome): bool = match o { | AttemptFailed(_) => true | Succeeded => false }
  // Ensure's exhaustion rule: only the failures after the latest success
  // count, and a failure that is not retryable exhausts at once.
  pure def failureCount(h: List[AttemptOutcome]): int = h.indices().filter(i =>
    failed(h[i]) and not(h.indices().exists(j => j > i and not(failed(h[j]))))).size()
  pure def exhausted(h: List[AttemptOutcome]): bool = failureCount(h) >= MAX_FAILURES or
    (h.length() > 0 and (match h[h.length() - 1] { | AttemptFailed(f) => not(f.retryable) | _ => false }))
  // The cause of the last attempt, when it failed.
  pure def lastCauseIs(h: List[AttemptOutcome], cause: str): bool =
    h.length() > 0 and (match h[h.length() - 1] { | AttemptFailed(f) => f.cause == cause | _ => false })
  // A retry is pending: the last attempt failed, and the failures are not spent.
  // A try made before it was due (timing is the caller's) fails without counting.
  pure def pending(h: List[AttemptOutcome]): bool = h.length() > 0 and failed(h[h.length() - 1]) and not(exhausted(h))
  // The last attempt failed. A try that says nothing of the resource (the caller's judgement),
  // with no failure since the last success, counts none: its cause is recorded outside the
  // attempts, which are unchanged.
  pure def failedLast(h: List[AttemptOutcome]): bool = h.length() > 0 and failed(h[h.length() - 1])
  pure def step(s: State, e: Event): Next = match s {
    | Gone(_) => Refused(Ended)
    | GaveUp(_) => Refused(Ended)
    | _ => match e {
      | Realise(o) => match s {
          | Requested(_) => if (o.present and o.matches) Moved(Realised(o.identity)) else Refused(MissingEvidence)
          | _ => Refused(WrongState)
        }
      | BeginRelease(o) => match s {
          | Requested(_) => if (o.holderEnded and o.unblocked) Moved(Releasing(NotRealised)) else Refused(MissingEvidence)
          | Realised(i) => if (o.holderEnded and o.unblocked) Moved(Releasing(RealisedAs(i))) else Refused(MissingEvidence)
          | _ => Refused(WrongState)
        }
      | Release(o) => if (o.teardownComplete) Moved(Gone(Released)) else Refused(MissingEvidence)
      | Vanish(o) => match s {
          | Realised(_) => if (o.absent) Moved(Gone(Vanished({ cause: o.cause }))) else Refused(MissingEvidence)
          | Releasing(_) => if (o.absent) Moved(Gone(Vanished({ cause: o.cause }))) else Refused(MissingEvidence)
          | _ => Refused(WrongState)
        }
      | Attempted(o) => match s {
          | Requested(h) => Moved(Requested(h.append(o)))
          | _ => Refused(WrongState)
        }
      | FailedEarly(o) => match s {
          | Requested(h) =>
              if (pending(h)) Moved(Requested(h.replaceAt(h.length() - 1, AttemptFailed(o))))
              else if (not(failedLast(h))) Moved(Requested(h))
              else Refused(MissingEvidence)
          | _ => Refused(WrongState)
        }
      | GiveUp(o) => match s {
          | Requested(h) => if (exhausted(h) and lastCauseIs(h, o.cause)) Moved(GaveUp(o.cause)) else Refused(MissingEvidence)
          | _ => Refused(WrongState)
        }
    }
  }
  pure def live(s: Slot): bool = match s {
    | Present(a) => match a { | Requested(_) => true | Realised(_) => true | Releasing(_) => true | _ => false } | _ => false
  }
  // Live and not releasing: a new dependent may still take it.
  pure def accepting(s: Slot): bool = match s {
    | Present(a) => match a { | Requested(_) => true | Realised(_) => true | _ => false } | _ => false
  }
  pure def releasing(s: Slot): bool = match s { | Present(a) => match a { | Releasing(_) => true | _ => false } | _ => false }
  pure def gone(s: Slot): bool = match s { | Present(a) => match a { | Gone(_) => true | _ => false } | _ => false }
  pure def realised(s: Slot): bool = match s { | Present(a) => match a { | Realised(_) => true | _ => false } | _ => false }

  pure def terminalRefuses(s: State): bool = {
    val probes = Set(
      Realise({ present: true, matches: true, identity: "model" }),
      BeginRelease({ holderEnded: true, unblocked: true }),
      Release({ teardownComplete: true }), Vanish({ absent: true, cause: Lost }),
      Attempted(AttemptFailed({ retryable: false, cause: "failure" })), FailedEarly({ retryable: true, cause: "failure" }),
      GiveUp({ cause: "failure" }))
    match s {
      | Gone(_) => probes.forall(e => not(moved(step(s, e))))
      | GaveUp(_) => probes.forall(e => not(moved(step(s, e))))
      | _ => true
    }
  }
  // Resource-kind store. Refused rules disable actions and append nothing.
  type Slot = Absent | Present(State)
  const IDS: Set[int]
  var resources: int -> Slot
  pure def moved(n: Next): bool = match n { | Moved(_) => true | Refused(_) => false }
  pure def target(n: Next, old: Slot): Slot = match n { | Moved(s) => Present(s) | Refused(_) => old }
  action init = resources' = IDS.mapBy(_ => Absent)
  action unchanged = resources' = resources
  action request(id: int): bool = all {
    resources.get(id) == Absent,
    resources' = resources.set(id, Present(Requested([]))),
  }
  action fire(id: int, e: Event): bool = match resources.get(id) {
    | Absent => all { false, resources' = resources }
    | Present(s) => val n = step(s, e)
        all { moved(n), resources' = resources.set(id, target(n, resources.get(id))) }
  }
  action realise(id: int, present: bool, matches: bool): bool = fire(id, Realise({ present: present, matches: matches, identity: "model" }))
  action beginRelease(id: int, holderEnded: bool, unblocked: bool): bool =
    fire(id, BeginRelease({ holderEnded: holderEnded, unblocked: unblocked }))
  action release(id: int, complete: bool): bool = fire(id, Release({ teardownComplete: complete }))
  action vanish(id: int, absent: bool, cause: VanishCause): bool = fire(id, Vanish({ absent: absent, cause: cause }))
  action attempt(id: int, outcome: AttemptOutcome): bool = fire(id, Attempted(outcome))
  action failEarly(id: int, early: { retryable: bool, cause: str }): bool = fire(id, FailedEarly(early))
  action giveUp(id: int, cause: str): bool = fire(id, GiveUp({ cause: cause }))
  // The attempts a Requested resource has made; none in any other state.
  pure def attempts(s: Slot): List[AttemptOutcome] = match s {
    | Present(a) => match a { | Requested(h) => h | _ => [] } | _ => []
  }

  action releaseAll(ids: Set[int], complete: bool): bool = {
    val updated = ids.fold(resources, (store, i) => match store.get(i) {
      | Present(s) => store.set(i, target(step(s, Release({ teardownComplete: complete })), store.get(i)))
      | Absent => store
    })
    all { complete, resources' = updated }
  }
}
