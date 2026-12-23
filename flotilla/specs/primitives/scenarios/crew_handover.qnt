// A crew moves from the host that stores its message to another. Session 1 runs beside the message,
// session 2 at the other host: each home's log reaches the other as a stream. The other host may
// launch session 2 before it has heard that session 1 ended, and either daemon may stop at any
// point; the agents run on, and each transcript keeps what its agent was typed and took up.
module crew_handover {
  import message(IDS = Set(1)) as M from "../machines/message"
  import agent_session(IDS = Set(1, 2)) as A from "../machines/agent_session"
  import stream as S from "../world/stream"
  import adapter as D from "../world/adapter"
  var up: Set[int]
  var running: Set[int]
  var moved: bool
  var typed: Set[int]
  var takenUp: Set[int]
  var received: Set[int]
  // The message's home's log, as the other host follows it; and the other host's.
  var home: S::Stream
  var away: S::Stream
  val ids = Set(1, 2)
  val message = match M::messages.get(1) { | Present(s) => s | Absent => M::Pending({ expectation: M::Nothing, hasDeadline: false, deadline: 0, hasCondition: false }) }
  action keepLogs = all { home' = home, away' = away }
  action keepAgents = all { running' = running, moved' = moved, typed' = typed, takenUp' = takenUp }
  action keepWorld = all { up' = up, keepAgents, received' = received, keepLogs }
  action keepMachines = all { M::unchanged, A::unchanged }
  action init = all {
    M::initWith(1, { expectation: M::Nothing, hasDeadline: false, deadline: 0, hasCondition: false }), A::initLive, up' = ids, running' = Set(1), moved' = false, typed' = Set(), takenUp' = Set(),
    received' = Set(), home' = S::initial, away' = S::initial,
  }
  action publish(who: int, kind: str): bool = all {
    home' = if (who == 1) S::publish(home, { at: 0, kind: kind, session: who }) else home,
    away' = if (who == 2) S::publish(away, { at: 0, kind: kind, session: who }) else away,
  }
  // Session 1 is ended by the move: its host has stopped it, or is down and has not yet.
  action move = all {
    not(moved), moved' = true, running' = running.union(Set(2)), up' = up, typed' = typed, takenUp' = takenUp,
    received' = received, keepLogs, keepMachines,
  }
  action stopAgent = all {
    moved, up.contains(1), running.contains(1), running' = running.exclude(Set(1)), up' = up, moved' = moved, typed' = typed,
    takenUp' = takenUp, received' = received, keepLogs, keepMachines,
  }
  // Session 1's host knows its own records; session 2's has what it has applied of them.
  val due = Map(
    1 -> not(moved),
    2 -> D::handedOver(S::seen(home, "end", 1), S::seen(home, "receipt", 1)))
  action typeInto(who: int): bool = all {
    due.get(who),
    // The other host's replica may still show pending what is delivered.
    D::turn(who == 2 or M::pending(M::messages.get(1)), true, running.contains(who), up.contains(who), typed.contains(who)),
    typed' = typed.union(Set(who)), up' = up, running' = running, moved' = moved, takenUp' = takenUp, received' = received,
    keepLogs, keepMachines,
  }
  action takeUp(who: int): bool = all {
    running.contains(who), typed.contains(who), not(takenUp.contains(who)), takenUp' = takenUp.union(Set(who)),
    up' = up, running' = running, moved' = moved, typed' = typed, received' = received, keepLogs, keepMachines,
  }
  action receive(who: int): bool = all {
    up.contains(who), takenUp.contains(who), not(received.contains(who)), A::receive(who, 1, "turn"), M::unchanged,
    received' = received.union(Set(who)), publish(who, "receipt"), up' = up, keepAgents,
  }
  // The end is the last a session's home writes of it: what its transcript shows is received first.
  action end = all {
    up.contains(1), not(running.contains(1)), D::settled(takenUp.contains(1), received.contains(1)),
    A::end(1, A::Completed, true), M::unchanged, publish(1, "end"), up' = up, keepAgents, received' = received,
  }
  action deliver(who: int): bool = all {
    up.contains(1),
    M::deliver(1, { observed: if (who == 1) received.contains(1) else S::seen(away, "receipt", 2), receiverMatches: true,
      transportMatches: true, receiver: { consumer: who, host: "consumer" } }),
    A::unchanged, keepWorld,
  }
  action world(who: int): bool = all {
    keepMachines, keepAgents, received' = received,
    any {
      all { up' = up.exclude(Set(who)), keepLogs },
      all { up' = up.union(Set(who)), keepLogs },
      all { up.contains(2), home' = S::apply(home), away' = away, up' = up },
      all { up.contains(1), away' = S::apply(away), home' = home, up' = up },
    },
  }
  action step = {
    nondet who = ids.oneOf()
    any { move, stopAgent, typeInto(who), takeUp(who), receive(who), end, deliver(who), world(who) }
  }
  val takenUpOnce = takenUp.size() <= 1
  val receiverTookItUp = M::receiver(message) == 0 or takenUp.contains(M::receiver(message))
  val safety = takenUpOnce and receiverTookItUp and received.subseteq(takenUp)
  val view = (M::messages, A::sessions, up, running, moved, typed, takenUp, received, home, away)
}
