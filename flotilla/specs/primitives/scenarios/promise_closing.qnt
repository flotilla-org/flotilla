// Both promises to the end, two tries for the plain one: everything that meets at the close.
module promise_closing {
  import promises(TRIES = Map(1 -> 1, 2 -> 2)) as P from "../machines/promises"
  action init = P::init
  action step = P::step
  val safety = P::safety
  val view = (P::forge, P::approved, P::reading, P::seen, P::promises, P::convoy)
}
