// The pull request promise tried three times, beside one that is only asked for and dropped.
module promise_tries {
  import promises(TRIES = Map(1 -> 3, 2 -> 0)) as P from "../machines/promises"
  action init = P::init
  action step = P::step
  val safety = P::safety
  val view = (P::forge, P::approved, P::reading, P::seen, P::promises, P::convoy)
}
