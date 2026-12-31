//! The engine's Convoy (`Resource<Convoy>`, declared by `ConvoySpec`, kind code `cv`):
//! generators, and the worlds that let each edge pass its gate.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_schema::{Edge, Frozen, Records, State, Text, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{
        Abandon, AbandonCause, AddSeat, AdmissionBytes, Authority, Configuration, Convoy, ConvoySpec, ConvoyState, ConvoyWorld,
        CountFailures, Declare, Deliver, Duty, DutyId, DutyScope, FailSeat, FeatureSource, HeldBranch, Keep, Link, LinkSource,
        MemoryConvoyWorld, Priority, Progress, Promise, PromiseId, PromiseKind, PromiseKinds, PromiseSource, Reassign, Reject, Relaunch,
        RelaunchCause, Rename, ReplaceSeat, Resupervise, Retire, RetireDuty, RetireSeat, Retract, Seat, SeatName, Start, SubjectLink,
        Submission, Submit, Terms, Unlink, Want,
    },
    Ref, Resource,
};
use hegel::{generators as gs, TestCase};

use super::{
    address, code_enum,
    engine::{self, resource, Candidate},
    name, records, stamp, stamp_flat, text, timestamp, version, Fixture, Pick, SHAPES,
};

/// Covering indexes: every shape of [`SHAPES`] in each round, and the label by round (base 4), so
/// every label meets every shape; four rounds give every code enum every code.
pub const COVERING: usize = SHAPES * 4;

/// Keys from a small domain when drawn, so maps collide and dedupe; distinct when covering.
fn small(tc: &TestCase, pick: Pick, n: usize) -> u32 {
    match pick {
        Pick::Draw => tc.draw(gs::integers::<u32>().min_value(0).max_value(3)),
        Pick::Cover(_) => u32::try_from(n).expect("small fixture"),
    }
}

fn map<K: Ord, V>(tc: &TestCase, pick: Pick, max: usize, mut entry: impl FnMut(Pick, usize) -> (K, V)) -> BTreeMap<K, V> {
    (0..pick.count(tc, max)).map(|n| entry(pick.nth(n), n)).collect()
}

fn seat_name(tc: &TestCase) -> SeatName {
    SeatName::new(name(tc), name(tc))
}

fn seat(tc: &TestCase, pick: Pick) -> Seat {
    let parent = pick.some(tc, SHAPES / 2).then(|| seat_name(tc));
    let failed = pick.some(tc, SHAPES / 3).then(|| text(tc));
    Seat {
        failed: failed.map(Text::from),
        retired: false,
        replacements: 0,
        role: name(tc).into(),
        seat: name(tc).into(),
        parent,
        supervised_by: address(tc),
    }
}

fn subject(tc: &TestCase, pick: Pick) -> SubjectLink {
    use LinkSource::*;
    SubjectLink {
        subject: address(tc),
        source: code_enum(tc, pick, &[Claim, Operator, Relay, Branch]),
        unlinked: pick.some(tc, SHAPES / 2),
    }
}

fn held_branch(tc: &TestCase) -> HeldBranch {
    HeldBranch { repository: name(tc).into(), branch: name(tc).into() }
}

fn submission(tc: &TestCase) -> Submission {
    Submission { address: address(tc), revision: text(tc).into(), by: seat_name(tc) }
}

fn promise(tc: &TestCase, pick: Pick, n: usize) -> Promise {
    use PromiseSource::*;
    Promise {
        id: PromiseId(small(tc, pick, n)),
        label: name(tc).into(),
        kind: name(tc).into(),
        target: address(tc),
        source: code_enum(tc, pick, &[Template, Dispatch, Crew]),
        owner: seat_name(tc),
        progress: State::new(
            code_enum(tc, pick.nth(1), &[Progress::Pending, Progress::Submitted, Progress::Kept, Progress::Retracted]),
            timestamp(tc),
        ),
        submissions: records(tc, pick.nth(2), 2, |_| submission(tc)),
    }
}

fn duty(tc: &TestCase, pick: Pick) -> Duty {
    let scope = match pick.variant(tc, 2, |index| index) {
        0 => DutyScope::Lifetime,
        _ => {
            DutyScope::WhileOpen { promises: map(tc, pick.nth(1), 2, |pick, n| (PromiseId(small(tc, pick, n)), ())).into_keys().collect() }
        }
    };
    let terms = Terms {
        reply_within: pick.some(tc, 5).then(|| tc.draw(gs::integers::<u64>())),
        heartbeat: None,
        note: pick.some(tc, 9).then(|| text(tc)),
    };
    Duty { owner: seat_name(tc), scope, terms }
}

fn document(tc: &TestCase) -> Frozen<AdmissionBytes> {
    Frozen::new(AdmissionBytes::new(name(tc).into_bytes())).expect("freeze")
}

/// The fixed fields and records, drawn or covered: subject links of every source, linked and
/// unlinked; seats with and without a parent or a Fail verdict; promises of every source and
/// progress with zero to two submissions; and duties of both scopes.
pub fn spec(tc: &TestCase, pick: Pick) -> ConvoySpec {
    let kinds = PromiseKinds { kinds: map(tc, pick.nth(3), 1, |_, _| (name(tc), PromiseKind::default())) };
    // Promise ids and labels are unique within a convoy.
    let mut promises = Records::new();
    let (mut ids, mut labels) = (BTreeSet::new(), BTreeSet::new());
    for n in 0..pick.count(tc, 2) {
        let row = promise(tc, pick.nth(n), n);
        if !ids.contains(&row.id) && labels.insert(row.label.clone()) {
            ids.insert(row.id);
            promises.append(version(tc), row).expect("room");
        }
    }
    // A crew that has not started wants a configuration.
    let started = pick.nth(2).some(tc, SHAPES / 2);
    let last_failure_at = pick.nth(3).some(tc, SHAPES / 2).then(|| timestamp(tc));
    ConvoySpec {
        launch_of: name(tc).into(),
        launch: version(tc),
        role: tc.draw(gs::booleans()).then(|| name(tc)).map(Text::from),
        workflow_ref: started.then(|| name(tc)).map(Text::from),
        admission: started.then(|| document(tc)),
        project: address(tc),
        priority: Priority(tc.draw(gs::integers::<u32>())),
        kinds: started.then(|| Frozen::new(kinds).expect("freeze")),
        wanted: (!started || pick.nth(1).some(tc, SHAPES / 2)).then(|| document(tc)),
        failures: if last_failure_at.is_some() { tc.draw(gs::integers::<u32>()) } else { 0 },
        last_failure_at,
        subjects: records(tc, pick.nth(6), 2, |pick| subject(tc, pick)),
        branches: records(tc, pick.nth(7), 2, |_| held_branch(tc)),
        duties: match started {
            true => map(tc, pick.nth(4), 2, |pick, n| (DutyId(small(tc, pick, n)), duty(tc, pick))),
            false => BTreeMap::new(),
        },
        seats: records(tc, pick.nth(5), 2, |pick| seat(tc, pick)),
        promises,
        features: map(tc, pick.nth(7), 2, |pick, n| {
            (Text::from(format!("{}{n}", name(tc))), code_enum(tc, pick, &[FeatureSource::Label, FeatureSource::Dispatcher]))
        }),
        title: pick.nth(8).some(tc, SHAPES / 2).then(|| text(tc)).map(Text::from),
        started_by: super::agent_session::started_by(tc, pick.nth(9)),
    }
}

fn retired(tc: &TestCase, pick: Pick) -> BTreeSet<DutyId> {
    map(tc, pick.nth(2), 2, |pick, n| (DutyId(small(tc, pick, n)), ())).into_keys().collect()
}

fn cause(tc: &TestCase, pick: Pick) -> AbandonCause {
    code_enum(tc, pick.nth(3), &[AbandonCause::Failed, AbandonCause::Operator, AbandonCause::NotDeclared])
}

/// A state of every label in turn when covering, its collections of every size.
pub fn state_value(tc: &TestCase, pick: Pick) -> ConvoyState {
    let retired = retired(tc, pick);
    match pick.digit(tc, 4, SHAPES) {
        0 => ConvoyState::Open { retired_duties: retired },
        1 => ConvoyState::Delivered { retired_duties: retired, disposition: text(tc).into() },
        3 => ConvoyState::Retired { cause: pick.nth(4).some(tc, SHAPES / 2).then(|| cause(tc, pick)) },
        _ => ConvoyState::Abandoned { retired_duties: retired, cause: cause(tc, pick), reason: text(tc).into() },
    }
}

pub fn generate(tc: &TestCase, pick: Pick) -> Resource<Convoy> {
    resource(spec(tc, pick), State::new(state_value(tc, pick), timestamp(tc)))
}

/// A fixed open convoy for example tests: one pending template promise owned by its one seat.
pub fn sample() -> Resource<Convoy> {
    linking([])
}

/// [`sample`], linking each of `subjects` by an operator.
pub fn linking(subjects: impl IntoIterator<Item = flotilla_schema::Address>) -> Resource<Convoy> {
    let mut links = Records::new();
    for subject in subjects {
        links.append(0, SubjectLink { subject, source: LinkSource::Operator, unlinked: false }).expect("room");
    }
    let owner = SeatName::new("coder", "");
    let mut seats = Records::new();
    seats
        .append(
            0,
            Seat {
                failed: None,
                retired: false,
                replacements: 0,
                role: "coder".into(),
                seat: Default::default(),
                parent: None,
                supervised_by: "project:p".parse().expect("address"),
            },
        )
        .expect("room");
    let mut promises = Records::new();
    let promise = Promise {
        id: PromiseId(0),
        label: "template/pr".into(),
        kind: "change".into(),
        target: "forge:github/repo:o%2Fr/cr:1".parse().expect("address"),
        source: PromiseSource::Template,
        owner,
        progress: State::new(Progress::Pending, Timestamp(0)),
        submissions: Records::new(),
    };
    promises.append(0, promise).expect("room");
    let spec = ConvoySpec {
        launch_of: "c".into(),
        launch: 1,
        role: Some("coder".into()),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: "project:p".parse().expect("address"),
        priority: Priority(1),
        kinds: Some(Frozen::new(PromiseKinds::default()).expect("freeze")),
        wanted: None,
        failures: 0,
        last_failure_at: None,
        subjects: links,
        branches: Records::new(),
        duties: BTreeMap::new(),
        seats,
        promises,
        features: BTreeMap::new(),
        title: None,
        started_by: None,
    };
    let open = ConvoyState::Open { retired_duties: BTreeSet::new() };
    resource(spec, State::new(open, Timestamp(0)))
}

/// A world in which every authority and every reference is authorised and durable, and nothing
/// holds the convoy.
fn yes(authority: &str) -> Box<dyn ConvoyWorld> {
    let mut world = MemoryConvoyWorld::default();
    world.authority.put(&Ref::new(authority), true);
    world.durable.put(&Ref::new(authority), true);
    world.holds.put(&Ref::new(authority), BTreeSet::new());
    Box::new(world)
}

/// Every edge an open convoy may take: declaring a promise, each promise edge on an open
/// promise (by its owner, or an operator's verdict), the seat edges, linking a subject and
/// unlinking a linked one, retiring a holding duty, delivering and abandoning; and the edge an
/// ended one takes, retiring.
pub fn candidates(tc: &TestCase, pick: Pick, convoy: &Resource<Convoy>) -> Vec<Candidate<Convoy>> {
    // One draw of each value, shared by the candidates: draws are what generation spends.
    let now = timestamp(tc);
    let spec = convoy.spec();
    let authority = name(tc);
    let by = seat_name(tc);
    let (word, place, prose) = (name(tc), address(tc), format!("{}.", text(tc)));
    let mut candidates: Vec<Candidate<Convoy>> = Vec::new();
    let configuration = |seats| Configuration {
        workflow_ref: word.clone(),
        admission: Frozen::new(AdmissionBytes::new(word.clone().into_bytes())).expect("freeze"),
        kinds: Frozen::new(PromiseKinds::default()).expect("freeze"),
        seats,
        retire: Vec::new(),
        branches: Vec::new(),
    };
    let seats: Vec<SeatName> = spec.seats.iter().map(|row| row.record.name()).collect();
    if let Some(owner) = seats.first() {
        let unused = (0..).map(PromiseId).find(|id| spec.promise(*id).is_none()).expect("an unused id");
        let label = (0..)
            .map(|n| format!("p{n}"))
            .find(|label| spec.promises.iter().all(|row| row.record.label != *label))
            .expect("an unused label");
        candidates.push((
            Declare { promise: unused, label, kind: word.clone(), target: place.clone(), owner: owner.clone() }.into(),
            yes(&authority),
            now,
        ));
    }
    let open: Vec<&Promise> = spec.promises.iter().map(|row| &row.record).filter(|promise| promise.open()).collect();
    if !open.is_empty() {
        let promise = open[pick.nth(3).variant(tc, open.len(), |index| index)];
        let id = promise.id;
        let durable = Ref::new(authority.as_str());
        let submit = Submit { promise: id, by: promise.owner.clone(), address: place.clone(), revision: prose.clone(), durable };
        candidates.push((submit.into(), yes(&authority), now));
        candidates.push((Reject { promise: id }.into(), yes(&authority), now));
        let current = u32::try_from(promise.submissions.len()).expect("small");
        candidates.push((Keep::Observed { promise: id, submission: current }.into(), yes(&authority), now));
        let reason = prose.clone();
        let verdict = Keep::Verdict { promise: id, by: by.clone(), authority: Authority::Operator, reason: reason.clone() };
        candidates.push((verdict.into(), yes(&authority), now));
        candidates.push((Retract { promise: id, by: by.clone(), authority: Authority::Operator, reason }.into(), yes(&authority), now));
        if let Some(to) = seats.last() {
            let reassign = Reassign { promise: id, to: to.clone(), by: by.clone(), authority: Authority::Operator };
            candidates.push((reassign.into(), yes(&authority), now));
        }
    }
    if !spec.started() {
        let owner = SeatName::new(format!("{word}-start"), word.clone());
        let seat = Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: owner.role.clone(),
            seat: owner.seat.clone(),
            parent: None,
            supervised_by: place.clone(),
        };
        let duty = Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() };
        let start = Start { configuration: configuration(vec![seat]), duties: BTreeMap::from([(DutyId(0), duty)]) };
        candidates.push((start.into(), yes(&authority), now));
    } else {
        candidates.push((CountFailures { failures: 1, last_failure_at: Some(now) }.into(), yes(&authority), now));
    }
    let wanted = Frozen::new(AdmissionBytes::new(format!("{word}-wanted").into_bytes())).expect("freeze");
    candidates.push((Want { wanted: Some(wanted) }.into(), yes(&authority), now));
    if let Some(parent) = seats.first() {
        let add = AddSeat {
            seat: SeatName::new(format!("{word}-fan"), word.clone()),
            parent: parent.clone(),
            supervised_by: place.clone(),
            by: by.clone(),
            authority: Ref::new(authority.as_str()),
        };
        candidates.push((add.into(), yes(&authority), now));
        let change =
            Resupervise { seat: parent.clone(), supervised_by: place.clone(), by: by.clone(), authority: Ref::new(authority.as_str()) };
        candidates.push((change.into(), yes(&authority), now));
        candidates.push((
            RetireSeat { seat: parent.clone(), by: by.clone(), authority: Ref::new(authority.as_str()) }.into(),
            yes(&authority),
            now,
        ));
        candidates.push((ReplaceSeat(parent.clone()).into(), yes(&authority), now));
        // A standing convoy's relaunch in place (#4957): a roll carries the configuration it applies.
        if spec.started() {
            let relaunch = Relaunch {
                seats: vec![parent.clone()],
                cause: RelaunchCause::Roll,
                reason: prose.clone(),
                configuration: Some(configuration(Vec::new())),
            };
            candidates.push((relaunch.into(), yes(&authority), now));
        }
        if spec.seat(parent).is_some_and(|(_, seat)| seat.failed.is_none()) {
            let fail = FailSeat { seat: parent.clone(), reason: prose.clone(), by: by.clone(), authority: Ref::new(authority.as_str()) };
            candidates.push((fail.into(), yes(&authority), now));
        }
    }
    if !spec.linked().contains(&place) {
        let link =
            Link { subject: place.clone(), source: LinkSource::Claim, by: Some(by.clone()), authority: Ref::new(authority.as_str()) };
        candidates.push((link.into(), yes(&authority), now));
    }
    if let Some(linked) = spec.linked().into_iter().next() {
        let unlink = Unlink { subject: linked.clone(), by: Some(by.clone()), authority: Ref::new(authority.as_str()) };
        candidates.push((unlink.into(), yes(&authority), now));
    }
    if let Some(duty) = spec.holding(convoy.state().retired()).into_iter().next() {
        candidates.push((RetireDuty { duty, by: by.clone(), authority: Ref::new(authority.as_str()) }.into(), yes(&authority), now));
    }
    // A rename always changes the title: to `word`, or away when it already holds it.
    let title = if spec.title.as_deref() == Some(word.as_str()) { String::new() } else { word.to_string() };
    candidates.push((Rename { title, by: Some(by.clone()), authority: Ref::new(authority.as_str()) }.into(), yes(&authority), now));
    if spec.started() {
        candidates.push((Deliver { disposition: word.clone(), uncovered: None }.into(), yes(&authority), now));
    }
    let abandon = Abandon { by: Some(by.clone()), cause: AbandonCause::Operator, reason: prose, authority: Ref::new(authority.as_str()) };
    candidates.push((abandon.into(), yes(&authority), now));
    candidates.push((Retire { holds: Ref::new(authority.as_str()) }.into(), yes(&authority), now));
    candidates
}

pub fn edge(tc: &TestCase, pick: Pick, convoy: &Resource<Convoy>) -> Option<(Edge<Resource<Convoy>>, Resource<Convoy>)> {
    engine::drive(tc, pick, convoy, candidates(tc, pick, convoy))
}

impl Fixture for Resource<Convoy> {
    const COVERING: usize = COVERING;

    fn generate(tc: &TestCase, pick: Pick) -> Resource<Convoy> {
        generate(tc, pick)
    }

    /// The project, priority, kinds and duties drawn afresh; the records, state and edge log kept.
    fn evolve(&self, tc: &TestCase, pick: Pick) -> Resource<Convoy> {
        let drawn = spec(tc, pick);
        let spec = ConvoySpec {
            subjects: self.spec().subjects.clone(),
            branches: self.spec().branches.clone(),
            seats: self.spec().seats.clone(),
            promises: self.spec().promises.clone(),
            ..drawn
        };
        self.clone().with_spec(spec)
    }

    fn edge(&self, tc: &TestCase, pick: Pick) -> Option<(Edge<Resource<Convoy>>, Resource<Convoy>)> {
        edge(tc, pick, self)
    }

    /// Subject links, branches, seats, promises and each promise's submissions that `before` lacks are
    /// stamped `version`.
    fn stamped(&self, before: Option<&Resource<Convoy>>, version: u64) -> Resource<Convoy> {
        let spec = self.spec();
        let before_spec = before.map(Resource::spec);
        let subjects = stamp_flat(&spec.subjects, before_spec.map(|before| &before.subjects), version);
        let branches = stamp_flat(&spec.branches, before_spec.map(|before| &before.branches), version);
        let seats = stamp_flat(&spec.seats, before_spec.map(|before| &before.seats), version);
        let promises = stamp(&spec.promises, before_spec.map(|before| &before.promises), version, |promise, before| Promise {
            submissions: stamp_flat(&promise.submissions, before.map(|before| &before.submissions), version),
            ..promise.clone()
        });
        self.clone().with_spec(ConvoySpec { subjects, branches, seats, promises, ..spec.clone() })
    }
}
