//! The machine-independent half of full-graph conformance.
//!
//! A graph is every reachable state of a conformance harness, each with the
//! one probe that produced it: `Started` (an initial state), `Admitted` (a
//! convoy admission) or `Stepped({from, event, result})`. The accepted steps
//! form the spec's transition relation; a breadth-first search over it gives
//! the shortest event path to every reachable state. A [`Conformance`]
//! adaptor rebuilds the Rust resource at a state by replaying that path
//! through the real engine, then applies a probe's event and encodes the Rust
//! state value in the spec's ITF shape, which must equal the spec's state.

use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet, HashMap, VecDeque},
    env, fs,
    io::BufReader,
    path::PathBuf,
    rc::Rc,
};

use flotilla_schema::Timestamp;
use serde_json::Value;

use crate::itf::{self, normalise, payload, show, tag};

/// Microseconds per model time unit: the harnesses' `1` and `2` become
/// minutes, so every model time is far from zero and from overflow.
pub const UNIT: i64 = 60_000_000;

/// Model time `ticks` in engine microseconds.
pub fn tick(ticks: i64) -> Timestamp {
    Timestamp::from_micros(ticks * UNIT)
}

/// What the Rust side did with one probed event.
pub enum Step {
    Accepted,
    /// The refusal in the spec's ITF shape: `{tag, value}`, with a unit
    /// payload except where the spec's refusal carries one.
    Refused(Value),
    /// The spec quantifies over evidence no Rust world can present; the
    /// reason names why. Counted and reported, never compared.
    Unrealisable(&'static str),
}

/// One machine's mapping between spec values and the Rust engine.
pub trait Conformance {
    /// The graph's file stem: `<MACHINE>.graph.json`.
    const MACHINE: &'static str;
    /// The Rust resource (or composite) under test.
    type Subject;

    /// The resource created in the spec's initial state `state`.
    fn create(state: &Value) -> Self::Subject;

    /// Evidence the event's world keeps on the resource itself (such as an
    /// attempt a give-up judges). It is set up before the version is taken,
    /// so the refusal check sees only what the edge itself wrote.
    fn prepare(_subject: &mut Self::Subject, _event: &Value) {}

    /// Applies the event's Rust operation, with a fresh world built so the
    /// gate reads exactly the event's evidence.
    fn apply(subject: &mut Self::Subject, event: &Value) -> Step;

    /// The Rust state value in the spec's ITF shape: read from
    /// `Resource::state()`, and the immutable spec where the spec's state
    /// carries request data. Edge events only where the spec's state keeps
    /// the log itself.
    fn encode(subject: &Self::Subject) -> Value;

    /// Rises on every accepted write, so an unchanged version means a refusal recorded nothing.
    fn version(subject: &Self::Subject) -> u64;

    /// Refusal variants the Rust machine keeps for parity with the spec's
    /// `Refusal` sum but never produces; producing one is a disagreement.
    const NEVER_REFUSED: &'static [&'static str] = &[];

    /// Every reason this machine's probes may be unrealisable, with its exact
    /// count over the exported graph. A skip for another reason, or another
    /// count, is a disagreement, so adaptor drift cannot quietly turn probes
    /// into skips.
    const UNREALISABLE: &'static [(&'static str, usize)] = &[];
}

/// An exported graph: its initial states, admissions and distinct probes. Few of a graph's values
/// are distinct (the ManifestRoot graph's 167,040 probes are over 2,880 states and 58 events), so
/// equal ones are held once.
#[derive(Default)]
pub struct Graph {
    initials: Vec<State>,
    /// Every `Admitted({request, result})` probe's payload.
    pub admissions: Vec<Value>,
    probes: Vec<Probe>,
}

/// A spec value and its number: values equal in canonical form have one number.
#[derive(Clone)]
struct State {
    id: usize,
    value: Rc<Value>,
}

/// The values of a graph being read, each held once.
#[derive(Default)]
struct Values {
    /// By a value's text as exported.
    held: HashMap<String, State>,
    /// By its canonical text ([`normalise`]).
    ids: HashMap<String, usize>,
}

impl Values {
    fn hold(&mut self, value: &Value) -> State {
        let text = value.to_string();
        if let Some(held) = self.held.get(&text) {
            return held.clone();
        }
        let next = self.ids.len();
        let id = *self.ids.entry(normalise(value).to_string()).or_insert(next);
        let state = State { id, value: Rc::new(value.clone()) };
        self.held.insert(text, state.clone());
        state
    }
}

/// The exported graph of `machine`, from `$QUINT_GRAPH_DIR`.
pub fn load(machine: &str) -> Graph {
    load_as(machine, Some)
}

/// [`load`], with each node first put in the shape [`check`] reads, `{state, probe}`, by `shape`;
/// a node it answers `None` for is no probe.
pub fn load_as(machine: &str, mut shape: impl FnMut(Value) -> Option<Value>) -> Graph {
    let dir = env::var_os("QUINT_GRAPH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set QUINT_GRAPH_DIR to a directory written by specs/primitives/conformance/export.sh"));
    let path = dir.join(format!("{machine}.graph.json"));
    let file = fs::File::open(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    let nodes = serde_json::Deserializer::from_reader(BufReader::new(file)).into_iter::<Value>();
    let (mut graph, mut values, mut seen) = (Graph::default(), Values::default(), BTreeSet::new());
    let mut read = 0;
    for node in nodes {
        read += 1;
        let Some(node) = shape(node.unwrap_or_else(|e| panic!("decoding {}: {e}", path.display()))) else { continue };
        let probe = &node["probe"];
        match tag(probe) {
            "Started" => graph.initials.push(values.hold(&node["state"])),
            // Admissions are checked by the convoy module; accepted ones start paths.
            "Admitted" => {
                let admission = payload(probe);
                if tag(&admission["result"]) == "Moved" {
                    graph.initials.push(values.hold(payload(&admission["result"])));
                }
                graph.admissions.push(admission.clone());
            }
            "Stepped" => {
                let p = payload(probe);
                let [from, event, result] = ["from", "event", "result"].map(|part| values.hold(&p[part]));
                if seen.insert((from.id, event.id, result.id)) {
                    let moved = (tag(&result.value) == "Moved").then(|| values.hold(payload(&result.value)));
                    graph.probes.push(Probe { from, event: event.value, result: result.value, moved });
                }
            }
            other => panic!("unknown probe {other}"),
        }
    }
    assert!(read > 0, "{} has no states", path.display());
    graph
}

/// One accepted spec step on a path.
#[derive(Clone)]
struct Edge {
    from: Rc<Value>,
    event: Rc<Value>,
    to: Rc<Value>,
}

/// The shortest event path from an initial state to one spec state.
#[derive(Clone)]
struct Path {
    initial: Rc<Value>,
    steps: Vec<Edge>,
}

/// One probe: a spec state, an event and the spec's result.
struct Probe {
    from: State,
    event: Rc<Value>,
    result: Rc<Value>,
    /// The state an accepted step reaches.
    moved: Option<State>,
}

/// What a check found, printed and asserted by [`Report::finish`].
pub struct Report {
    pub machine: &'static str,
    pub pairs: usize,
    pub states: usize,
    pub unrealisable: BTreeMap<&'static str, usize>,
    pub disagreements: Vec<String>,
}

impl Report {
    pub fn new(machine: &'static str) -> Self {
        Report { machine, pairs: 0, states: 0, unrealisable: BTreeMap::new(), disagreements: Vec::new() }
    }

    /// Prints the counts and fails with every disagreement found.
    pub fn finish(self) {
        println!("{}: checked {} (state, event) pairs over {} states", self.machine, self.pairs, self.states);
        for (reason, count) in &self.unrealisable {
            println!("{}: skipped {count} probes: {reason}", self.machine);
        }
        const SHOWN: usize = 100;
        if !self.disagreements.is_empty() {
            let mut message = format!("{}: {} disagreements with the spec\n", self.machine, self.disagreements.len());
            for line in self.disagreements.iter().take(SHOWN) {
                message.push_str(&format!("  - {line}\n"));
            }
            if self.disagreements.len() > SHOWN {
                message.push_str(&format!("  ... and {} more\n", self.disagreements.len() - SHOWN));
            }
            panic!("{message}");
        }
    }
}

fn describe(step: &Step) -> String {
    match step {
        Step::Accepted => "accepted".into(),
        Step::Refused(refusal) => format!("Refused({})", show(refusal)),
        Step::Unrealisable(reason) => format!("unrealisable: {reason}"),
    }
}

/// How much of a replayed path [`build`] compares with the spec.
#[derive(Clone, Copy, PartialEq)]
enum Replay {
    /// The initial state and the state after every step: the reachable-state pass.
    EveryState,
    /// Every step's acceptance and the final state only. A probe's path is one the
    /// reachable-state pass already checked state by state: breadth-first paths form a
    /// tree, so each prefix is the checked path of an ancestor state.
    FinalState,
}

/// Replays `path` through the real engine, checking each step.
fn build<M: Conformance>(path: &Path, replay: Replay) -> Result<M::Subject, String> {
    let mut subject = M::create(&path.initial);
    if replay == Replay::EveryState || path.steps.is_empty() {
        let rust = normalise(&M::encode(&subject));
        if rust != normalise(&path.initial) {
            return Err(format!("initial {}: rust created {}", show(&path.initial), show(&rust)));
        }
    }
    for (index, edge) in path.steps.iter().enumerate() {
        let context = || format!("path step {index} from {} by {}", show(&edge.from), show(&edge.event));
        M::prepare(&mut subject, &edge.event);
        match M::apply(&mut subject, &edge.event) {
            Step::Accepted => {}
            other => return Err(format!("{}: spec moved to {}, rust {}", context(), show(&edge.to), describe(&other))),
        }
        if replay == Replay::EveryState || index + 1 == path.steps.len() {
            let rust = normalise(&M::encode(&subject));
            if rust != normalise(&edge.to) {
                return Err(format!("{}: spec moved to {}, rust reached {}", context(), show(&edge.to), show(&rust)));
            }
        }
    }
    Ok(subject)
}

/// Checks every reachable state and every probe of `graph` against the Rust machine.
pub fn check<M: Conformance>(graph: &Graph, report: &mut Report) {
    // The spec's transition relation, and the shortest path to each state.
    let mut moves: BTreeMap<usize, Vec<(&Rc<Value>, &State)>> = BTreeMap::new();
    for probe in &graph.probes {
        if let Some(to) = &probe.moved {
            moves.entry(probe.from.id).or_default().push((&probe.event, to));
        }
    }
    let mut paths: BTreeMap<usize, Path> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for initial in &graph.initials {
        if let Entry::Vacant(slot) = paths.entry(initial.id) {
            slot.insert(Path { initial: Rc::clone(&initial.value), steps: Vec::new() });
            queue.push_back(initial);
        }
    }
    while let Some(state) = queue.pop_front() {
        let path = paths[&state.id].clone();
        for &(event, to) in moves.get(&state.id).into_iter().flatten() {
            if let Entry::Vacant(slot) = paths.entry(to.id) {
                let mut next = path.clone();
                next.steps.push(Edge { from: Rc::clone(&state.value), event: Rc::clone(event), to: Rc::clone(&to.value) });
                slot.insert(next);
                queue.push_back(to);
            }
        }
    }
    report.states += paths.len();

    // Every reachable state is constructible by its path, step by step.
    for path in paths.values() {
        if let Err(problem) = build::<M>(path, Replay::EveryState) {
            report.disagreements.push(problem);
        }
    }

    // Every probe: the same acceptance, the same target or refusal, and no write on refusal.
    for probe in &graph.probes {
        let Some(path) = paths.get(&probe.from.id) else {
            report.disagreements.push(format!("probe from {} which no path reaches", show(&probe.from.value)));
            continue;
        };
        // A path that fails to build was reported above.
        let Ok(mut subject) = build::<M>(path, Replay::FinalState) else { continue };
        M::prepare(&mut subject, &probe.event);
        let before = M::version(&subject);
        let step = M::apply(&mut subject, &probe.event);
        if let Step::Unrealisable(reason) = step {
            *report.unrealisable.entry(reason).or_default() += 1;
            continue;
        }
        report.pairs += 1;
        let disagree =
            |rust: String| format!("from {} by {}: spec {}, rust {rust}", show(&probe.from.value), show(&probe.event), show(&probe.result));
        match (tag(&probe.result), step) {
            ("Moved", Step::Accepted) => {
                let rust = normalise(&M::encode(&subject));
                if rust != normalise(payload(&probe.result)) {
                    report.disagreements.push(disagree(format!("moved to {}", show(&rust))));
                }
            }
            (_, Step::Refused(refusal)) if M::NEVER_REFUSED.contains(&tag(&refusal)) => {
                report.disagreements.push(disagree(format!("Refused({}), a variant documented as never produced", show(&refusal))));
            }
            ("Refused", Step::Refused(refusal)) => {
                if normalise(&refusal) != normalise(payload(&probe.result)) {
                    report.disagreements.push(disagree(format!("Refused({})", show(&refusal))));
                } else if M::version(&subject) != before {
                    report.disagreements.push(disagree("refused but recorded a write".into()));
                }
            }
            (_, step) => report.disagreements.push(disagree(describe(&step))),
        }
    }
    let expected: BTreeMap<&'static str, usize> = M::UNREALISABLE.iter().copied().collect();
    if report.unrealisable != expected {
        report.disagreements.push(format!("unrealisable probes {:?}, expected {:?}", report.unrealisable, expected));
    }
}

/// A refusal with no payload, in the spec's shape.
pub fn refusal(name: &str) -> Step {
    Step::Refused(itf::variant(name, itf::unit()))
}

/// A sum value with no payload.
pub fn bare(name: &str) -> Value {
    itf::variant(name, itf::unit())
}
