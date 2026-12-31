// Promises as records of their own, beside a convoy that is only open or closed.
//
// Promise 1 is met when the reviewer accepts and the pull request is merged. Promise 2 needs only
// the reviewer; it may be asked for at any moment, the convoy's closing included. Either can also be
// kept by a person's decision, which rests on no condition and is told apart from the other way.
//
// What really happens (`forge`, `approved`) is kept apart from what flotilla has recorded, and
// the rules read only what is recorded. The checks compare the two.
module promises {
  type PrState = Unopened | OpenPr | Merged | ClosedPr
  type Pr = { head: int, state: PrState }
  type Answer = Waiting | Accepted | SentBack
  // What was handed in: a pull request at a commit. Promise 2's pull request is 0, for none.
  type Work = { pr: int, commit: int }
  type Try = { work: Work, answer: Answer }
  type Progress = NotAsked | Pending | Submitted | Kept | Dropped
  // `decided` is whether a person's decision kept it, not its conditions.
  type Promise = { progress: Progress, decided: bool, tries: List[Try] }
  type Convoy = Open | Closed
  type Condition = ReviewerAccepts | IsMerged

  pure val PRS = Set(1, 2)
  pure val HEADS = 2
  // How many times each promise may be tried, so that the number of situations is finite.
  const TRIES: int -> int
  pure val conditions = Map(1 -> Set(ReviewerAccepts, IsMerged), 2 -> Set(ReviewerAccepts))

  // The world.
  var forge: int -> Pr
  // The work the reviewer thinks good, promise by promise, by what they read and not by what was recorded.
  var approved: int -> Set[Work]
  // The try the reviewer last opened, by its place in the list; 0 for none.
  var reading: int -> int
  // flotilla's records.
  var seen: int -> Pr
  var promises: int -> Promise
  var convoy: Convoy

  pure def settled(p: Promise): bool = p.progress == Kept or p.progress == Dropped
  pure def owed(p: Promise): bool = p.progress == Pending or p.progress == Submitted
  pure def latest(p: Promise): Try = p.tries[p.tries.length() - 1]

  // A yes counts only while the pull request is still at the commit that was accepted.
  pure def met(c: Condition, t: Try, prs: int -> Pr): bool = match c {
    // An if, not `or`: TLC tries both sides of an `or` inside an action.
    | ReviewerAccepts => t.answer == Accepted and (if (t.work.pr == 0) true else prs.get(t.work.pr).head == t.work.commit)
    | IsMerged => if (t.work.pr == 0) false else prs.get(t.work.pr).state == Merged
  }
  pure def allMet(id: int, p: Promise, prs: int -> Pr): bool =
    p.tries.length() > 0 and conditions.get(id).forall(c => met(c, latest(p), prs))

  // The rules: whether each command is taken, from the records alone.
  pure def mayAsk(c: Convoy, p: Promise): bool = c == Open and p.progress == NotAsked
  pure def maySubmit(p: Promise): bool = owed(p)
  // An answer names the try it is about, and only the latest try can be answered.
  pure def mayAnswer(p: Promise, try: int): bool = p.progress == Submitted and try == p.tries.length()
  pure def mayKeep(id: int, p: Promise, prs: int -> Pr): bool = p.progress == Submitted and allMet(id, p, prs)
  // Whatever was handed in and whichever conditions hold. It needs a reason, as sending back and dropping do.
  pure def mayDecide(p: Promise): bool = owed(p)
  pure def mayDrop(p: Promise): bool = owed(p)
  // Read in the same step as the close, so nothing can be asked for in between.
  pure def mayClose(c: Convoy, ps: int -> Promise): bool = c == Open and Set(1, 2).forall(i => not(owed(ps.get(i))))

  action keepForge = all { forge' = forge, seen' = seen }
  action keepReviewer = all { approved' = approved, reading' = reading }
  action write(id: int, p: Promise): bool = all { promises' = promises.set(id, p), convoy' = convoy }
  action keepRecords = all { promises' = promises, convoy' = convoy }

  action init = all {
    forge' = Map(1 -> { head: 1, state: OpenPr }, 2 -> { head: 0, state: Unopened }),
    seen' = PRS.mapBy(_ => { head: 0, state: Unopened }),
    approved' = Set(1, 2).mapBy(_ => Set()), reading' = Set(1, 2).mapBy(_ => 0),
    promises' = Map(1 -> { progress: Pending, decided: false, tries: [] }, 2 -> { progress: NotAsked, decided: false, tries: [] }),
    convoy' = Open,
  }

  // The world moves by itself.
  action push(pr: int): bool = all {
    forge.get(pr).state == OpenPr, forge.get(pr).head < HEADS,
    forge' = forge.set(pr, { ...forge.get(pr), head: forge.get(pr).head + 1 }), seen' = seen, keepReviewer, keepRecords,
  }
  action finishPr(pr: int, end: PrState): bool = all {
    forge.get(pr).state == OpenPr, forge' = forge.set(pr, { ...forge.get(pr), state: end }), seen' = seen, keepReviewer, keepRecords,
  }
  // A second pull request, once the first was closed or merged.
  action openAnother = all {
    forge.get(1).state != OpenPr, forge.get(2).state == Unopened,
    forge' = forge.set(2, { head: 1, state: OpenPr }), seen' = seen, keepReviewer, keepRecords,
  }
  // flotilla hears later, and may miss what came between. One look gives the commit and the state together.
  action observe(pr: int): bool = all {
    seen.get(pr) != forge.get(pr), seen' = seen.set(pr, forge.get(pr)), forge' = forge, keepReviewer, keepRecords,
  }

  // Members' commands.
  action ask(id: int): bool = all {
    mayAsk(convoy, promises.get(id)), write(id, { progress: Pending, decided: false, tries: [] }), keepForge, keepReviewer,
  }
  action submit(id: int, work: Work): bool = all {
    maySubmit(promises.get(id)), promises.get(id).tries.length() < TRIES.get(id),
    write(id, { ...promises.get(id), progress: Submitted, tries: promises.get(id).tries.append({ work: work, answer: Waiting }) }), keepForge, keepReviewer,
  }
  // The reviewer opens the latest try. More may be handed in before they answer.
  action read(id: int): bool = all {
    promises.get(id).tries.length() > 0, reading.get(id) != promises.get(id).tries.length(),
    reading' = reading.set(id, promises.get(id).tries.length()), approved' = approved, keepForge, keepRecords,
  }
  action answer(id: int, says: Answer): bool = {
    val p = promises.get(id)
    val try = reading.get(id)
    all {
      try > 0, mayAnswer(p, try),
      val work = p.tries[try - 1].work
      approved' = approved.set(id, if (says == Accepted) approved.get(id).union(Set(work)) else approved.get(id).exclude(Set(work))),
      reading' = reading,
      write(id, { ...p, progress: if (says == SentBack) Pending else Submitted, tries: p.tries.replaceAt(p.tries.length() - 1, { ...latest(p), answer: says }) }),
      keepForge,
    }
  }
  action drop(id: int): bool = all {
    mayDrop(promises.get(id)), write(id, { ...promises.get(id), progress: Dropped }), keepForge, keepReviewer,
  }

  // By a person allowed to, giving a reason.
  action decide(id: int): bool = all {
    mayDecide(promises.get(id)), write(id, { ...promises.get(id), progress: Kept, decided: true }), keepForge, keepReviewer,
  }

  // flotilla's own step, taken from what it has recorded.
  action keep(id: int): bool = all {
    mayKeep(id, promises.get(id), seen), write(id, { ...promises.get(id), progress: Kept }), keepForge, keepReviewer,
  }
  action close = all { mayClose(convoy, promises), convoy' = Closed, promises' = promises, keepForge, keepReviewer }
  // Stopping early, by a person or an agent allowed to: what is still owed is dropped in the same step.
  action abandon = all {
    convoy == Open, convoy' = Closed,
    promises' = promises.keys().mapBy(i => if (owed(promises.get(i))) { ...promises.get(i), progress: Dropped } else promises.get(i)),
    keepForge, keepReviewer,
  }

  // Each command chooses only what it uses, so no situation is worked out twice.
  action step = any {
    { nondet pr = PRS.oneOf() any { push(pr), finishPr(pr, Merged), finishPr(pr, ClosedPr), observe(pr) } },
    openAnother,
    { nondet pr = PRS.oneOf() nondet commit = 1.to(HEADS).oneOf() all { commit <= forge.get(pr).head, submit(1, { pr: pr, commit: commit }) } },
    submit(2, { pr: 0, commit: 1 }),
    { nondet id = Set(1, 2).oneOf() any { ask(id), read(id), answer(id, Accepted), answer(id, SentBack), drop(id), decide(id), keep(id) } },
    close, abandon,
  }

  // Code that counts as done is code that really merged and that the reviewer really approved, or a
  // person decided it is and the promise says so.
  // Ifs, as in `met`: with nothing handed in there is no latest try to ask about.
  val keptIsReviewedAndMerged = (promises.get(1).progress == Kept and not(promises.get(1).decided)) implies
    (if (promises.get(1).tries.length() == 0) false else {
      val work = latest(promises.get(1)).work
      forge.get(work.pr).state == Merged and approved.get(1).contains({ pr: work.pr, commit: forge.get(work.pr).head })
    })
  val keptIsReviewed = (promises.get(2).progress == Kept and not(promises.get(2).decided)) implies
    (if (promises.get(2).tries.length() == 0) false else approved.get(2).contains(latest(promises.get(2)).work))
  val settledIsFinal = promises.keys().forall(i => settled(promises.get(i)) implies not(or {
    maySubmit(promises.get(i)), mayAnswer(promises.get(i), promises.get(i).tries.length()),
    mayKeep(i, promises.get(i), seen), mayDecide(promises.get(i)), mayDrop(promises.get(i)), mayAsk(convoy, promises.get(i)),
  }))
  val closedOwesNothing = convoy == Closed implies promises.keys().forall(i => not(owed(promises.get(i))))
  // Sent back always leaves it with the coder; submitted always has a try nobody has sent back.
  val progressMatchesTries = promises.keys().forall(i => {
    val p = promises.get(i)
    and {
      p.progress == Submitted implies (p.tries.length() > 0 and latest(p).answer != SentBack),
      p.progress == Pending implies (p.tries.length() == 0 or latest(p).answer == SentBack),
    }
  })
  val decidedIsKept = promises.keys().forall(i => promises.get(i).decided implies promises.get(i).progress == Kept)
  val safety = and { keptIsReviewedAndMerged, keptIsReviewed, decidedIsKept, settledIsFinal, closedOwesNothing, progressMatchesTries }

  // Situations that must be possible. Each is checked by claiming it never happens.
  val never_kept = not(promises.get(1).progress == Kept and not(promises.get(1).decided))
  val never_decided = not(promises.get(1).decided and promises.get(1).tries.length() == 0)
  val never_keptAfterSentBack = not(promises.get(1).progress == Kept and not(promises.get(1).decided) and promises.get(1).tries.select(t => t.answer == SentBack).length() > 0)
  val never_keptOnSecondPr = not(promises.get(1).progress == Kept and not(promises.get(1).decided) and latest(promises.get(1)).work.pr == 2)
  // Merged before anyone accepted it, then accepted: the late yes still finishes it.
  val never_unreviewedMergeHolds = not(promises.get(1).progress == Submitted and seen.get(1).state == Merged and latest(promises.get(1)).answer == Accepted
    and seen.get(1).head != latest(promises.get(1)).work.commit)
  val never_closedNormally = not(convoy == Closed and Set(1, 2).forall(i => promises.get(i).progress == Kept and not(promises.get(i).decided)))
  // The latest try's pull request was closed without merging, and nobody has been told anything.
  val never_waitsOnClosedPr = not(promises.get(1).progress == Submitted and seen.get(latest(promises.get(1)).work.pr).state == ClosedPr)
}
