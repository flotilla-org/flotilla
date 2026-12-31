//! The engine's Promise (`Resource<Promise>`, declared by `PromiseSpec`, kind code `pm`):
//! generators, and the worlds that let each edge pass its gate.

use flotilla_schema::{Address, Edge, Position, State, Text};
use flotilla_state_machines::{
    machines::{
        convoy::ConvoyId,
        promise::{
            self, Accept, Answer, Condition, Decide, Drop, Give, Keep, Look, MemoryPromiseWorld, Promise, PromiseSpec, PromiseState,
            PromiseWorld, SendBack, Submit, Try, Verdict,
        },
    },
    Resource,
};
use hegel::{generators as gs, TestCase};

use super::{
    address,
    engine::{self, resource, Candidate},
    list, name, records, stamp, stamp_flat, text, timestamp, Fixture, Pick,
};

/// Covering indexes: the label is digit 0 (base 4); the conditions, tries and answers cycle through
/// none, one and two, and what is optional is absent for shapes 4 to 7.
pub const COVERING: usize = 12;

fn state_value(tc: &TestCase, pick: Pick) -> PromiseState {
    match pick.digit(tc, 4, 1) {
        0 => PromiseState::Pending,
        1 => PromiseState::Submitted,
        2 => PromiseState::Kept,
        _ => PromiseState::Dropped,
    }
}

fn some(tc: &TestCase, pick: Pick) -> bool {
    pick.digit(tc, 2, 4) == 0
}

/// The spec, drawn or covered. One reviewer gives every answer, and is who the conditions that wait
/// on somebody wait on, so an accepted try can be kept.
fn spec(tc: &TestCase, pick: Pick) -> PromiseSpec {
    let reviewer = address(tc);
    PromiseSpec {
        convoy: ConvoyId::new(name(tc), name(tc)),
        label: name(tc).into(),
        owner: address(tc),
        asked_by: address(tc),
        conditions: list(tc, pick, 2, |pick| Condition {
            name: name(tc).into(),
            waits_on: some(tc, pick).then(|| reviewer.clone()),
            table: name(tc).into(),
            r#where: text(tc).into(),
            met_since: some(tc, pick.nth(1)).then(|| timestamp(tc)),
        }),
        tries: records(tc, pick, 2, |pick| Try {
            address: address(tc),
            revision: text(tc).into(),
            by: address(tc),
            answers: records(tc, pick, 2, |pick| Answer {
                by: reviewer.clone(),
                answer: match pick.variant(tc, 2, |index| index % 2) {
                    0 => Verdict::Accepted { note: some(tc, pick).then(|| text(tc)).map(Text::from) },
                    _ => Verdict::SentBack { note: text(tc).into() },
                },
            }),
        }),
    }
}

/// A world where every condition's filter holds, or none does, for the latest try, and its change
/// request is still at its commit.
fn world(spec: &PromiseSpec, hold: bool) -> Box<dyn PromiseWorld> {
    let mut world = MemoryPromiseWorld::default();
    if let Some(latest) = spec.latest().map(|row| &row.record) {
        for condition in &spec.conditions {
            world.holds.put(&promise::holds(condition, latest), hold);
        }
        world.heads.put(&promise::head(&latest.address), latest.revision.clone());
    }
    Box::new(world)
}

/// Every edge a promise may take, each with the evidence its gate reads.
pub fn candidates(tc: &TestCase, record: &Resource<Promise>) -> Vec<Candidate<Promise>> {
    let spec = record.spec();
    let now = timestamp(tc);
    let quiet = || world(spec, false);
    // Somebody who isn't the owner already.
    let to = ["project:demo/role:tests", "project:demo/role:docs"].map(|role| role.parse().expect("role"));
    let to: Address = to.into_iter().find(|to| *to != spec.owner).expect("one of the two");
    let (by, words) = (address(tc), Text::from(text(tc)));
    let mut candidates: Vec<Candidate<Promise>> = vec![
        (Submit { address: by.clone(), revision: words.clone(), by: by.clone() }.into(), quiet(), now),
        (Keep.into(), world(spec, true), now),
        (Look.into(), world(spec, true), now),
        (Look.into(), quiet(), now),
        (Decide { by: by.clone(), reason: "good enough".into() }.into(), quiet(), now),
        (Give { to, by: by.clone() }.into(), quiet(), now),
        (Drop { by: by.clone(), reason: "not needed".into() }.into(), quiet(), now),
    ];
    if let Some(latest) = spec.latest() {
        let at: Position = latest.position;
        let note = tc.draw(gs::booleans()).then_some(words);
        candidates.push((Accept { at, by: by.clone(), note }.into(), quiet(), now));
        candidates.push((SendBack { at, by, reason: "breaks on 1/0".into() }.into(), quiet(), now));
    }
    candidates
}

impl Fixture for Resource<Promise> {
    const COVERING: usize = COVERING;

    fn generate(tc: &TestCase, pick: Pick) -> Resource<Promise> {
        resource(spec(tc, pick), State::new(state_value(tc, pick), timestamp(tc)))
    }

    /// The promise drawn afresh; the state and tries kept.
    fn evolve(&self, tc: &TestCase, pick: Pick) -> Resource<Promise> {
        self.clone().with_spec(PromiseSpec { tries: self.spec().tries.clone(), ..spec(tc, pick) })
    }

    fn edge(&self, tc: &TestCase, pick: Pick) -> Option<(Edge<Resource<Promise>>, Resource<Promise>)> {
        engine::drive(tc, pick, self, candidates(tc, self))
    }

    fn stamped(&self, before: Option<&Resource<Promise>>, version: u64) -> Resource<Promise> {
        let tries = stamp(&self.spec().tries, before.map(|before| &before.spec().tries), version, |handed_in, before| Try {
            answers: stamp_flat(&handed_in.answers, before.map(|before| &before.answers), version),
            ..handed_in.clone()
        });
        self.clone().with_spec(PromiseSpec { tries, ..self.spec().clone() })
    }
}
