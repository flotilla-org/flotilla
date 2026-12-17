//! The shared lifecycle against `specs/primitives/machines/lifecycle.qnt`.

use flotilla_schema::{Code, CodeEnum, Timestamp};
use flotilla_state_machines::{
    changed,
    machines::lifecycle::{
        Absence, Attempted, FailedEarly, GiveUp, Lifecycle, LifecycleEdgeKind, LifecycleKind, LifecycleLabel, LifecycleRefusal,
        LifecycleState, MemoryLifecycleWorld, Observed, Realise, Release, Teardown, Vanish,
    },
    AttemptPolicy, Cause, CauseCategory, Coded, Diagram, Failure, Home, InputRead, Machine, Outcome, Ref, StateValue, Version, WriteError,
};

/// A kind for tests with an opaque request: one failure exhausts, as in the
/// conformance mapping.
struct Probe;
impl LifecycleKind for Probe {
    const NAME: &'static str = "Probe";
    type Request = String;
    fn policy() -> AttemptPolicy {
        AttemptPolicy::immediate(1)
    }
}

/// A second kind on the default policy, to show kinds share one declaration.
struct Other;
impl LifecycleKind for Other {
    const NAME: &'static str = "Other";
    type Request = (u32, u32);
}

type P = Lifecycle<Probe>;

fn at(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

fn cause(detail: &str) -> Cause {
    Cause::new(CauseCategory::Transient, detail)
}

fn home() -> Home<P> {
    let home = Home::<P>::new("kiwi").expect("valid declaration");
    home.create("r", "opaque request".to_string(), &MemoryLifecycleWorld::default(), Timestamp(0)).expect("created");
    home
}

fn state(h: &Home<P>) -> LifecycleState {
    h.get("r").expect("the log reads").expect("exists").state().clone()
}

fn realise(identity: &str) -> Realise {
    Realise { identity: identity.into(), observed: Ref::new("r") }
}

fn release() -> Release {
    Release { teardown: Ref::new("r") }
}

fn vanish() -> Vanish {
    Vanish { cause: flotilla_state_machines::machines::lifecycle::VanishCause::lost(), observed: Ref::new("r") }
}

fn observed(identity: &str) -> MemoryLifecycleWorld {
    let mut world = MemoryLifecycleWorld::default();
    world.realisations.put(&Ref::new("r"), Observed { identity: identity.into() });
    world
}

fn refused(refusal: LifecycleRefusal) -> Option<WriteError<P>> {
    Some(WriteError::Refused(refusal))
}

fn failed(detail: &str) -> Attempted {
    Attempted { outcome: Outcome::Failed { cause: cause(detail), retryable: true } }
}

fn succeeded() -> Attempted {
    Attempted { outcome: Outcome::Succeeded }
}

// Every kind shares one declaration, and it follows the engine's rules; the
// machine takes its name from the kind.
#[test]
fn every_kind_validates() {
    assert_eq!(Lifecycle::<Probe>::definition().validate(), Ok(()));
    assert_eq!(Lifecycle::<Other>::definition().validate(), Ok(()));
    assert_eq!((Lifecycle::<Probe>::NAME, Lifecycle::<Other>::NAME), ("Probe", "Other"));
}

// Codes are stable identities: a rename must never change them. Each label
// carries the spec's data, and Requested the attempt tally the spec abstracts.
#[test]
fn codes_and_names_are_pinned() {
    let labels: Vec<_> = LifecycleLabel::ALL.iter().map(|s| (s.name(), s.code(), LifecycleState::fields(*s))).collect();
    let expected: [(&str, Code, &[&str]); 5] = [
        ("Requested", Code::new("rq"), &["failures", "last_failure"]),
        ("Realised", Code::new("rl"), &["identity"]),
        ("Releasing", Code::new("rg"), &["identity"]),
        ("Gone", Code::new("go"), &["ending"]),
        ("GaveUp", Code::new("gu"), &["cause"]),
    ];
    assert_eq!(labels, expected);
    let edges: Vec<_> = LifecycleEdgeKind::ALL.iter().map(|k| (k.name(), k.code())).collect();
    let codes = [
        ("realise", "rl"),
        ("begin_release", "br"),
        ("release", "rs"),
        ("vanish", "va"),
        ("give_up", "gu"),
        ("attempted", "at"),
        ("failed_early", "fe"),
    ];
    assert_eq!(edges, codes.map(|(name, code)| (name, Code::new(code))));
}

// The diagram shows the ADR's table: realise, the release decision from Requested and Realised,
// release from every live state, vanish from Realised and Releasing, give up from Requested, the
// data each changes, and both ends. The labels view leaves out attempts, which keep Requested.
#[test]
fn the_diagram_is_pinned() {
    let labels = "---
title: Probe
---
stateDiagram-v2
  direction LR
  [*] --> Requested
  Requested --> Realised: realise [identity]
  Requested --> Releasing: begin_release [identity]
  Realised --> Releasing: begin_release [identity]
  Requested --> Gone: release [ending]
  Realised --> Gone: release [ending]
  Releasing --> Gone: release [ending]
  Realised --> Gone: vanish [ending]
  Releasing --> Gone: vanish [ending]
  Requested --> GaveUp: give_up [cause]
  Gone --> [*]
  note right of Gone: the thing is gone
  GaveUp --> [*]
  note right of GaveUp: the request gave up
";
    let full = labels.replace(
        "  Requested --> GaveUp: give_up [cause]\n",
        "  Requested --> Requested: attempted [failures, last_failure]\n  Requested --> Requested: failed_early [last_failure]\n  Requested --> GaveUp: give_up [cause]\n",
    );
    assert_eq!(P::definition().mermaid(Diagram::Full), full);
    assert_eq!(P::definition().mermaid(Diagram::Labels), labels);
}

// Admission keeps the opaque request as the spec and starts Requested.
#[test]
fn admission_starts_requested() {
    let h = home();
    let r = h.get("r").expect("the log reads").expect("exists");
    assert_eq!((r.spec().as_str(), r.state()), ("opaque request", &LifecycleState::requested()));
    assert!(r.state().live() && !r.state().realised() && !r.state().gone());
}

// Realise needs the home's observation under the edge's identity, and the
// state then carries that identity.
#[test]
fn realise_needs_a_matching_observation() {
    let h = home();
    assert_eq!(h.apply("r", realise("a"), &MemoryLifecycleWorld::default(), at(1)).err(), refused(LifecycleRefusal::MissingEvidence));
    assert_eq!(h.apply("r", realise("a"), &observed("b"), at(1)).err(), refused(LifecycleRefusal::MissingEvidence));
    let event = h.apply("r", realise("a"), &observed("a"), at(2)).expect("realised");
    assert_eq!(event.arguments.reads, [InputRead { kind: "realisation".into(), name: "r".into(), version: Some(Version(1)) }]);
    assert_eq!(state(&h), LifecycleState::Realised { identity: "a".into() });
    assert_eq!(state(&h).identity(), Some("a"));
    assert!(state(&h).live() && state(&h).realised() && !state(&h).gone());
    // Realise leaves only Requested.
    assert_eq!(h.apply("r", realise("b"), &observed("b"), at(3)).err(), refused(LifecycleRefusal::WrongState));
}

// Release from Requested or Realised needs a completed teardown.
#[test]
fn release_needs_a_complete_teardown() {
    for realise_first in [false, true] {
        let h = home();
        if realise_first {
            h.apply("r", realise("a"), &observed("a"), at(1)).expect("realised");
        }
        let mut world = MemoryLifecycleWorld::default();
        assert_eq!(h.apply("r", release(), &world, at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
        world.teardowns.put(&Ref::<Teardown>::new("r"), false);
        assert_eq!(h.apply("r", release(), &world, at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
        world.teardowns.put(&Ref::<Teardown>::new("r"), true);
        h.apply("r", release(), &world, at(3)).expect("released");
        assert_eq!(state(&h), LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Released });
        assert!(state(&h).gone() && !state(&h).live());
    }
}

// Release leaves identity behind and records its ending as state data.
#[test]
fn going_records_the_ending_and_leaves_identity_behind() {
    let realised = LifecycleState::Realised { identity: "a".into() };
    assert_eq!(
        changed(&realised, &LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Released })
            .into_iter()
            .collect::<Vec<_>>(),
        ["ending"]
    );
    assert_eq!(changed(&LifecycleState::requested(), &realised).into_iter().collect::<Vec<_>>(), ["identity"]);
    let declared = P::definition();
    let release = declared.find(LifecycleEdgeKind::Release).expect("declared");
    assert_eq!(release.changes.as_slice(), ["ending"]);
}

// Vanish leaves only Realised, and needs the thing observed absent.
#[test]
fn vanish_needs_an_observed_absence_from_realised() {
    let h = home();
    let mut world = MemoryLifecycleWorld::default();
    world.absences.put(&Ref::<Absence>::new("r"), true);
    assert_eq!(h.apply("r", vanish(), &world, at(1)).err(), refused(LifecycleRefusal::WrongState));
    h.apply("r", realise("a"), &observed("a"), at(1)).expect("realised");
    let mut present = MemoryLifecycleWorld::default();
    present.absences.put(&Ref::<Absence>::new("r"), false);
    assert_eq!(h.apply("r", vanish(), &present, at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
    assert_eq!(h.apply("r", vanish(), &MemoryLifecycleWorld::default(), at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
    h.apply("r", vanish(), &world, at(3)).expect("vanished");
    assert_eq!(state(&h), LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Lost });
}

// Give up needs the retry judgement exhausted with the edge's cause as the
// last failure, and the state then carries that cause.
#[test]
fn give_up_needs_exhausted_attempts_with_that_cause() {
    let world = MemoryLifecycleWorld::default();
    let h = home();
    let give_up = GiveUp { cause: cause("boom") };
    assert_eq!(h.apply("r", give_up.clone(), &world, at(1)).err(), refused(LifecycleRefusal::MissingEvidence));
    h.apply("r", failed("other"), &world, at(1)).expect("attempted");
    assert_eq!(h.apply("r", give_up.clone(), &world, at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
    h.apply("r", succeeded(), &world, at(2)).expect("attempted");
    assert_eq!(state(&h), LifecycleState::requested(), "a success clears the tally");
    assert_eq!(h.apply("r", give_up.clone(), &world, at(3)).err(), refused(LifecycleRefusal::MissingEvidence));
    h.apply("r", failed("boom"), &world, at(3)).expect("attempted");
    let failure = Failure { at: at(3), cause: cause("boom"), retryable: true };
    assert_eq!(state(&h), LifecycleState::Requested { failures: 1, last_failure: Some(failure) });
    h.apply("r", give_up, &world, at(4)).expect("gave up");
    assert_eq!(state(&h), LifecycleState::GaveUp { cause: cause("boom") });
    assert_eq!(state(&h).cause(), Some(&cause("boom")));
    // Give up leaves only Requested.
    let h = home();
    h.apply("r", realise("a"), &observed("a"), at(1)).expect("realised");
    assert_eq!(h.apply("r", GiveUp { cause: cause("boom") }, &world, at(2)).err(), refused(LifecycleRefusal::WrongState));
}

// The default policy allows three consecutive failures: two leave give-up
// refused, the third exhausts it.
#[test]
fn the_default_policy_gives_up_after_three_failures() {
    let world = MemoryLifecycleWorld::default();
    let h: Home<Lifecycle<Other>> = Home::new("kiwi").expect("valid declaration");
    h.create("r", (1, 2), &world, Timestamp(0)).expect("created");
    for n in 1..=3 {
        let refusal = h.apply("r", GiveUp { cause: cause("boom") }, &world, at(n)).err();
        assert_eq!(refusal, Some(WriteError::Refused(LifecycleRefusal::MissingEvidence)), "after {} failures", n - 1);
        h.apply("r", Attempted { outcome: Outcome::Failed { cause: cause("boom"), retryable: true } }, &world, at(n)).expect("attempted");
    }
    h.apply("r", GiveUp { cause: cause("boom") }, &world, at(4)).expect("gave up");
}

// Gone and GaveUp are ends: every edge and every attempt is refused with the end's reason.
#[test]
fn ends_refuse_everything() {
    let mut world = observed("a");
    world.teardowns.put(&Ref::<Teardown>::new("r"), true);
    world.absences.put(&Ref::<Absence>::new("r"), true);
    let gone_home = home();
    gone_home.apply("r", release(), &world, at(1)).expect("released");
    let gave_up = home();
    gave_up.apply("r", failed("boom"), &world, at(1)).expect("attempted");
    gave_up.apply("r", GiveUp { cause: cause("boom") }, &world, at(1)).expect("gave up");
    for (h, reason) in [(gone_home, "the thing is gone"), (gave_up, "the request gave up")] {
        let ended = refused(LifecycleRefusal::Ended(reason));
        assert_eq!(h.apply("r", realise("a"), &world, at(2)).err(), ended);
        assert_eq!(h.apply("r", release(), &world, at(2)).err(), ended);
        assert_eq!(h.apply("r", vanish(), &world, at(2)).err(), ended);
        assert_eq!(h.apply("r", GiveUp { cause: cause("boom") }, &world, at(2)).err(), ended);
        assert_eq!(h.apply("r", succeeded(), &world, at(2)).err(), ended);
        assert_eq!(h.apply("r", early("boom", true), &world, at(2)).err(), ended);
    }
}

fn early(detail: &str, retryable: bool) -> FailedEarly {
    FailedEarly { cause: cause(detail), retryable }
}

// A try before its retry was due fails without counting: with a pending retry (a counted,
// retryable failure with the attempts not spent) it replaces that failure's cause and keeps its
// time, so the retry stays when it was. A non-retryable early failure exhausts the attempts.
#[test]
fn an_early_failure_replaces_the_pending_one_without_counting() {
    let world = MemoryLifecycleWorld::default();
    let h: Home<Lifecycle<Other>> = Home::new("kiwi").expect("valid declaration");
    h.create("r", (1, 2), &world, Timestamp(0)).expect("created");
    let state = |h: &Home<Lifecycle<Other>>| h.get("r").expect("the log reads").expect("exists").state().clone();
    let pending = |failures, detail, retryable| LifecycleState::Requested {
        failures,
        last_failure: Some(Failure { at: at(1), cause: cause(detail), retryable }),
    };
    h.apply("r", Attempted { outcome: Outcome::Failed { cause: cause("boom"), retryable: true } }, &world, at(1)).expect("attempted");
    for n in 2..=101 {
        h.apply("r", early(if n % 2 == 0 { "other" } else { "boom" }, true), &world, at(n)).expect("failed early");
    }
    assert_eq!(state(&h), pending(1, "boom", true), "a hundred early failures count none and keep the first's time");
    h.apply("r", early("broken", false), &world, at(102)).expect("failed early");
    assert_eq!(state(&h), pending(1, "broken", false));
    assert_eq!(h.apply("r", early("boom", true), &world, at(103)).err(), Some(WriteError::Refused(LifecycleRefusal::MissingEvidence)));
    h.apply("r", GiveUp { cause: cause("broken") }, &world, at(104)).expect("a final early failure gives up");

    // Spent attempts leave nothing pending.
    let h = home();
    h.apply("r", failed("boom"), &world, at(1)).expect("attempted");
    assert_eq!(h.apply("r", early("boom", true), &world, at(2)).err(), refused(LifecycleRefusal::MissingEvidence));
    // Only Requested.
    let h = home();
    h.apply("r", realise("a"), &observed("a"), at(1)).expect("realised");
    assert_eq!(h.apply("r", early("boom", true), &world, at(2)).err(), refused(LifecycleRefusal::WrongState));
}

// A try that says nothing of the resource, with no failure since the last success, records its
// cause and counts none; a later counted failure counts from none.
#[test]
fn a_try_that_is_not_counted_records_its_cause_with_the_tally_none() {
    let world = MemoryLifecycleWorld::default();
    let h = home();
    h.apply("r", early("unreached", true), &world, at(1)).expect("recorded");
    let recorded =
        LifecycleState::Requested { failures: 0, last_failure: Some(Failure { at: at(1), cause: cause("unreached"), retryable: true }) };
    assert_eq!(h.get("r").expect("the log reads").expect("exists").state(), &recorded);
    h.apply("r", early("still unreached", true), &world, at(2)).expect("recorded again");
    h.apply("r", failed("boom"), &world, at(3)).expect("attempted");
    assert!(matches!(h.get("r").expect("the log reads").expect("exists").state(), LifecycleState::Requested { failures: 1, .. }));
}

// Attempts are edges that leave only Requested.
#[test]
fn attempts_only_while_requested() {
    let h = home();
    h.apply("r", realise("a"), &observed("a"), at(1)).expect("realised");
    assert_eq!(h.apply("r", succeeded(), &MemoryLifecycleWorld::default(), at(2)).err(), refused(LifecycleRefusal::WrongState));
}

// Behaviour (ADR 0047 N→N+1): a lost thing's reason travels in its Vanish edge's arguments, and the
// bare `Lost` the previous generation logged still decodes, with no reason.
#[test]
fn vanish_causes_decode_with_and_without_a_lost_reason() {
    use flotilla_state_machines::machines::lifecycle::VanishCause;
    #[derive(serde::Serialize)]
    enum PreviousVanishCause {
        Lost,
    }
    let limits = flotilla_schema::INLINE_LIMITS;
    let bare = flotilla_cbor::to_vec(&PreviousVanishCause::Lost, &limits).expect("encode bare");
    assert_eq!(flotilla_cbor::from_slice::<VanishCause>(&bare, &limits).expect("decode bare"), VanishCause::lost());
    for cause in [
        VanishCause::Lost { reason: Some("cgroup_oom".into()) },
        VanishCause::lost(),
        VanishCause::Failed { reason: "image pull refused".into() },
    ] {
        let bytes = flotilla_cbor::to_vec(&cause, &limits).expect("encode");
        assert_eq!(flotilla_cbor::from_slice::<VanishCause>(&bytes, &limits).expect("decode"), cause);
    }
}
