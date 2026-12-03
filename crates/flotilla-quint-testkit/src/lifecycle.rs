//! The model groups disappearance causes; stored endings are flat.
use crate::itf::{boolean, payload, tag, text, unit, variant};
use flotilla_state_machines::{
    machines::lifecycle::{BeginRelease, Ending, MemoryLifecycleWorld, VanishCause},
    Ref,
};
use serde_json::{json, Value};

pub fn ending_value(ending: &Ending) -> Value {
    match ending {
        Ending::Released => variant("Released", unit()),
        Ending::Lost => variant("Vanished", json!({"cause": variant("Lost", unit())})),
        Ending::Failed { reason } => variant("Vanished", json!({"cause": variant("Failed", json!(reason))})),
    }
}

pub fn vanish_cause(value: &Value) -> VanishCause {
    match tag(value) {
        "Lost" => VanishCause::lost(),
        "Failed" => VanishCause::Failed { reason: text(payload(value)).into() },
        other => panic!("vanish cause {other}"),
    }
}

/// The spec's `Held` of a releasing thing: what it was realised under, if it was.
pub fn releasing_value(identity: Option<&str>) -> Value {
    match identity {
        Some(identity) => variant("RealisedAs", json!(identity)),
        None => variant("NotRealised", unit()),
    }
}

/// The spec's `BeginRelease({holderEnded, unblocked})` on the thing named `name`: the edge, and a
/// world whose holders have ended as `holderEnded` says and whose blockers are none when
/// `unblocked`.
pub fn begin_release(name: &str, event: &Value) -> (BeginRelease, MemoryLifecycleWorld) {
    let mut world = MemoryLifecycleWorld::default();
    world.holders.put(&Ref::new(name), boolean(&event["holderEnded"]));
    world.blockers.put(&Ref::new(name), if boolean(&event["unblocked"]) { 0 } else { 1 });
    (BeginRelease { holders: Ref::new(name), blockers: Ref::new(name) }, world)
}
