//! Promise against `conformance/promise.qnt`.
//!
//! The harness's record is `{id, promise}`. Promise 1 has the conditions "the reviewer accepts" and
//! "merged", promise 2 the first alone. `NotAsked` is no resource, so `Ask` creates it. A step never
//! changes `id`, which the subject keeps beside its home.
//!
//! Work `{pr, commit}` is change request `pr` at revision `<commit>`; `pr` 0 is an issue, which has
//! no commit that can move. A try's `answer` is its latest answer, `Waiting` when it has none. Try
//! `n` is the one at position `n - 1`.
//!
//! `Keep(prs)` is the keep edge in a world made from what was last seen of the pull requests: each
//! one's head, and whether each condition's filter holds for the latest try. An unopened pull
//! request has not been seen, so its head is absent and "merged" unanswered. The filter on answers
//! holds for any yes to the try: that the yes still counts is the machine's to say.

use flotilla_schema::{Address, Position, Text};
use flotilla_state_machines::{
    machines::{
        convoy::ConvoyId,
        promise::{
            self, Accept, Ask, Decide, Drop, Keep, MemoryPromiseWorld, Promise, PromiseRefusal, PromiseSpec, PromiseState, SendBack,
            Submit, Try, Verdict, Wanted,
        },
    },
    Home, WriteError,
};
use serde_json::{json, Value};

use crate::{
    graph::{self, bare, refusal, tick, Conformance, Report, Step},
    itf::{address_of, int, list, number, payload, tag, variant},
};

const NAME: &str = "p";
const MERGED: &str = "merged";

fn reviewer() -> Address {
    address_of("reviewer")
}

fn work_address(pr: i64) -> Address {
    let work = if pr == 0 { "issue:1".to_owned() } else { format!("cr:{pr}") };
    format!("forge:github/repo:o%2Fr/{work}").parse().expect("a harness work")
}

fn pr_of(address: &Address) -> i64 {
    (0..=2).find(|pr| work_address(*pr) == *address).expect("a harness work")
}

fn ask(id: i64) -> Ask {
    let yes =
        Wanted { name: "accepted".into(), waits_on: Some(reviewer()), table: "answers".into(), r#where: "answer == \"Accepted\"".into() };
    let merged = Wanted { name: MERGED.into(), waits_on: None, table: "change_request".into(), r#where: "state == \"Merged\"".into() };
    Ask {
        convoy: ConvoyId::new("demo#1", "home"),
        label: "pr".into(),
        owner: address_of("coder"),
        asked_by: address_of("lead"),
        conditions: if id == 1 { vec![yes, merged] } else { vec![yes] },
    }
}

fn answer_of(handed_in: &Try) -> &'static str {
    match handed_in.answers.last().map(|row| &row.record.answer) {
        None => "Waiting",
        Some(Verdict::Accepted { .. }) => "Accepted",
        Some(Verdict::SentBack { .. }) => "SentBack",
    }
}

/// What was last seen of the pull requests, as the world answers for `spec`'s latest try.
fn seen(prs: &Value, spec: &PromiseSpec) -> MemoryPromiseWorld {
    let mut world = MemoryPromiseWorld::default();
    // TLC writes a map from 1..n as a list.
    let pr = |n: i64| list(prs).get(usize::try_from(n - 1).expect("a pull request")).filter(|pr| tag(&pr["state"]) != "Unopened");
    for n in [1, 2] {
        if let Some(pr) = pr(n) {
            world.heads.put(&promise::head(&work_address(n)), Text::from(number(&pr["head"]).to_string()));
        }
    }
    if let Some(latest) = spec.latest().map(|row| &row.record) {
        for condition in &spec.conditions {
            let answer = if condition.name == MERGED {
                Some(pr_of(&latest.address)).filter(|n| *n != 0).and_then(pr).map(|pr| tag(&pr["state"]) == "Merged")
            } else {
                Some(latest.answers.iter().any(|row| matches!(row.record.answer, Verdict::Accepted { .. })))
            };
            if let Some(answer) = answer {
                world.holds.put(&promise::holds(condition, latest), answer);
            }
        }
    }
    world
}

fn outcome<T>(result: Result<T, WriteError<Promise>>) -> Step {
    refusal(match result {
        Ok(_) => return Step::Accepted,
        Err(WriteError::Exists(_)) => "AlreadyAsked",
        Err(WriteError::Unknown(_)) => "NotAsked",
        Err(WriteError::Refused(PromiseRefusal::ConvoyClosed)) => "ConvoyClosed",
        Err(WriteError::Refused(PromiseRefusal::Settled)) => "Settled",
        Err(WriteError::Refused(PromiseRefusal::NotSubmitted)) => "NotSubmitted",
        Err(WriteError::Refused(PromiseRefusal::NotLatest)) => "NotLatest",
        Err(WriteError::Refused(PromiseRefusal::Left(_))) => "Left",
        Err(other) => return refusal(&format!("{other:?}")),
    })
}

struct Subject {
    id: i64,
    home: Home<Promise>,
}

struct PromiseConformance;

impl Conformance for PromiseConformance {
    const MACHINE: &'static str = "promise";
    type Subject = Subject;

    fn create(record: &Value) -> Subject {
        Subject { id: number(&record["id"]), home: Home::new("home").expect("valid declaration") }
    }

    fn apply(Subject { id, home }: &mut Subject, event: &Value) -> Step {
        let quiet = MemoryPromiseWorld::default();
        let by = reviewer();
        match tag(event) {
            "Ask" => {
                let ask = ask(*id);
                let mut world = MemoryPromiseWorld::default();
                world.open.put(&promise::open(&ask.convoy), tag(payload(event)) == "Open");
                outcome(home.create(NAME, ask, &world, tick(1)))
            }
            "Submit" => {
                let work = payload(event);
                let submit = Submit {
                    address: work_address(number(&work["pr"])),
                    revision: number(&work["commit"]).to_string().into(),
                    by: address_of("coder"),
                };
                outcome(home.apply(NAME, submit, &quiet, tick(1)))
            }
            "Answered" => {
                let answer = payload(event);
                let at = Position(u32::try_from(number(&answer["try"]) - 1).expect("a try"));
                match tag(&answer["says"]) {
                    "Accepted" => outcome(home.apply(NAME, Accept { at, by, note: None }, &quiet, tick(1))),
                    "SentBack" => outcome(home.apply(NAME, SendBack { at, by, reason: "breaks on 1/0".into() }, &quiet, tick(1))),
                    other => panic!("promise answer {other}"),
                }
            }
            "Drop" => outcome(home.apply(NAME, Drop { by, reason: "not needed".into() }, &quiet, tick(1))),
            "Decide" => outcome(home.apply(NAME, Decide { by, reason: "good enough".into() }, &quiet, tick(1))),
            "Keep" => {
                let held = home.get(NAME).expect("the log reads");
                let world = held.map_or(quiet, |held| seen(payload(event), held.spec()));
                outcome(home.apply(NAME, Keep, &world, tick(1)))
            }
            other => panic!("promise event {other}"),
        }
    }

    fn encode(Subject { id, home }: &Subject) -> Value {
        let promise = match home.get(NAME).expect("the log reads") {
            None => json!({ "progress": bare("NotAsked"), "decided": false, "tries": [] }),
            Some(held) => {
                let tries = held.spec().tries.iter().map(|row| {
                    let commit = row.record.revision.parse().expect("a commit");
                    json!({
                        "work": { "pr": int(pr_of(&row.record.address)), "commit": int(commit) },
                        "answer": bare(answer_of(&row.record)),
                    })
                });
                let progress = bare(match held.state() {
                    PromiseState::Pending => "Pending",
                    PromiseState::Submitted => "Submitted",
                    PromiseState::Kept => "Kept",
                    PromiseState::Dropped => "Dropped",
                });
                json!({ "progress": progress, "decided": promise::decided(&held), "tries": tries.collect::<Vec<_>>() })
            }
        };
        json!({ "id": int(*id), "promise": promise })
    }

    fn version(Subject { home, .. }: &Subject) -> u64 {
        home.get(NAME).expect("the log reads").map_or(0, |held| held.version().0)
    }
}

/// A node of the graph over records: a move's target carries the record's id.
fn record_node(mut node: Value) -> Value {
    match tag(&node["probe"]) {
        "Started" => node["state"] = node["record"].clone(),
        "Stepped" => {
            let probe = &mut node["probe"]["value"];
            if tag(&probe["result"]) == "Moved" {
                probe["result"] = variant("Moved", json!({ "id": probe["from"]["id"], "promise": payload(&probe["result"]) }));
            }
        }
        other => panic!("promise probe {other}"),
    }
    node
}

// Every promise the spec can reach is reached in Rust by the same events, and every event does the
// same from there: the same move, or the same refusal with nothing written.
#[test]
#[ignore = "export graphs with specs/primitives/check.sh"]
fn a_promise_follows_the_full_graph() {
    let mut report = Report::new("promise");
    let mut deepest = 0;
    let graph = graph::load_as(PromiseConformance::MACHINE, |node| {
        deepest = deepest.max(list(&node["record"]["promise"]["tries"]).len());
        Some(record_node(node))
    });
    assert_eq!(deepest, 2, "the graph reaches a second try");
    graph::check::<PromiseConformance>(&graph, &mut report);
    report.finish();
}
