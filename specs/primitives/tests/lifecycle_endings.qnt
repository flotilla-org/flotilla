module lifecycle_endings {
  import lifecycle(IDS = Set()) as L from "../machines/lifecycle"

  // A completed teardown and an observed disappearance retain distinct terminal evidence.
  run releaseRetainsItsEndingTest = assert(
    L::step(L::Realised("backing"), L::Release({ teardownComplete: true })) == L::Moved(L::Gone(L::Released)))

  // Both disappearance causes survive the transition, including an arbitrary failure reason.
  run vanishRetainsItsCauseTest = assert(Set(L::Lost, L::Failed("provider stopped"), L::Failed("")).forall(c =>
    L::step(L::Realised("backing"), L::Vanish({ absent: true, cause: c })) == L::Moved(L::Gone(L::Vanished({ cause: c })))))

  // Failure before readiness retains its last attempt's cause and cannot be mistaken for a release.
  run provisioningFailureRetainsItsCauseTest = assert(Set("provider refused", "").forall(c => {
    val failure = L::AttemptFailed({ retryable: false, cause: c })
    L::step(L::Requested([failure]), L::GiveUp({ cause: c })) == L::Moved(L::GaveUp(c))
  }))

  // Neither terminal ending can be revived; missing absence evidence cannot end a live backing.
  run terminalEndingsRefuseTest = assert(Set(L::Released, L::Vanished({ cause: L::Lost }), L::Vanished({ cause: L::Failed("failure") })).forall(e =>
    L::terminalRefuses(L::Gone(e))))
  run missingAbsenceRefusesTest = assert(Set(L::Lost, L::Failed("failure")).forall(c =>
    L::step(L::Realised("backing"), L::Vanish({ absent: false, cause: c })) == L::Refused(L::MissingEvidence)))

  // Teardown is decided only on the holder's explicit end with nothing blocking it, and keeps
  // what the thing was realised under.
  run beginReleaseNeedsBothFactsTest = assert(Set(true, false).forall(h => Set(true, false).forall(u =>
    L::step(L::Realised("backing"), L::BeginRelease({ holderEnded: h, unblocked: u })) ==
      (if (h and u) L::Moved(L::Releasing(L::RealisedAs("backing"))) else L::Refused(L::MissingEvidence)))))
  run beginReleaseBeforeRealisedTest = assert(
    L::step(L::Requested([]), L::BeginRelease({ holderEnded: true, unblocked: true })) == L::Moved(L::Releasing(L::NotRealised)))

  // A releasing thing is still live but takes no new attempt or realisation, and is not released twice.
  run releasingRefusesNewWorkTest = assert(Set(
      L::Realise({ present: true, matches: true, identity: "model" }),
      L::Attempted(L::Succeeded), L::FailedEarly({ retryable: true, cause: "failure" }), L::GiveUp({ cause: "failure" }),
      L::BeginRelease({ holderEnded: true, unblocked: true })).forall(e =>
    L::step(L::Releasing(L::RealisedAs("backing")), e) == L::Refused(L::WrongState)))
  run releasingIsLiveNotAcceptingTest = assert(
    L::live(L::Present(L::Releasing(L::NotRealised))) and not(L::accepting(L::Present(L::Releasing(L::NotRealised)))))

  // It ends by a completed teardown or by vanishing, keeping which.
  run releasingEndsTest = assert(all {
    L::step(L::Releasing(L::RealisedAs("backing")), L::Release({ teardownComplete: true })) == L::Moved(L::Gone(L::Released)),
    L::step(L::Releasing(L::RealisedAs("backing")), L::Release({ teardownComplete: false })) == L::Refused(L::MissingEvidence),
    L::step(L::Releasing(L::NotRealised), L::Vanish({ absent: true, cause: L::Lost })) == L::Moved(L::Gone(L::Vanished({ cause: L::Lost }))),
  })
}
