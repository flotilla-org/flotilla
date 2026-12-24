module adapter {
  // Adapter acceptance, not an extra machine edge: one message ID per session.
  pure def turn(pending: bool, bound: bool, live: bool, alive: bool, alreadyTurned: bool): bool =
    pending and bound and live and alive and not(alreadyTurned)
  pure def bind(unbound: bool, live: bool, receiptsDrained: bool): bool = unbound and live and receiptsDrained
  // A crew's session is given what an earlier one at another host was: once it is seen to have ended
  // with no receipt.
  pure def handedOver(ended: bool, received: bool): bool = ended and not(received)
  // A session may end once what it took up is received.
  pure def settled(takenUp: bool, received: bool): bool = takenUp implies received
}
