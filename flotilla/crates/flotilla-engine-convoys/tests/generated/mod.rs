//! A store as a busy fleet leaves it, the same at every run: two homes that ran convoys, and one that
//! holds both and ran none. A thousand convoys have not retired (seven in ten open), with the vessels,
//! environments, checkouts, sessions, messages, deliveries and bindings that name them.

use std::collections::BTreeMap;

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_provisioning::stored::{
    account::{AccountBinding, BindingSpec, BindingState},
    checkout::{Checkout, CheckoutRequest, Source},
    definition::ConvoyEnsureDefinition,
    environment::{Environment, EnvironmentRequest, Recipe},
    Holder,
};
use flotilla_resources::{
    access_delivery::access_key,
    account_access::{requester_address, AccessName, CredentialName, Selection},
    convoy::{admission::AdmissionDocument, engine::seat_address},
    single_agent_workflow_spec, AccessDeliverySpec, ConvoyEnsureSpec, ConvoySpec as Asked, WorkflowSnapshot, ENSURED_FROM_ANNOTATION,
};
use flotilla_schema::{Address, Frozen, NewChange, Records, Ref, State, Timestamp};
use flotilla_schema_sqlite_testkit::{convoy, engine::resource, message};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionSpec, AgentSessionState, Channel, EndReason},
        convoy::{
            AdmissionBytes, Convoy, ConvoyId, ConvoySpec, ConvoyState, Priority, Progress, Promise, PromiseId, PromiseSource, Seat,
            SeatName, Submission, VesselClass,
        },
        lifecycle::{Ending, LifecycleState},
        message::{DropReason, Expectation, MessageBody, MessageSpec, MessageState, Relation},
        vessel::{Vessel, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Cause, CauseCategory, Resource,
};

pub const CONVOYS: usize = 3_000;
const HOMES: [&str; 2] = ["busy", "other"];

/// What convoy `n` is: one in three has not retired.
fn unretired(n: usize) -> bool {
    n.is_multiple_of(3)
}

fn open(n: usize) -> bool {
    unretired(n) && n / 3 % 10 < 7
}

fn home(n: usize) -> &'static str {
    if n < CONVOYS {
        HOMES[n / 3 % 2]
    } else {
        "done"
    }
}

fn works(n: usize) -> usize {
    1 + n / 3 % 6
}

/// The role it stands for: none for one started for its own work.
fn role(n: usize) -> String {
    if standing(n) {
        format!("role-{n}")
    } else {
        String::new()
    }
}

fn standing(n: usize) -> bool {
    (n / 3).is_multiple_of(40)
}

fn project_name(n: usize) -> String {
    format!("project-{}", n % 10)
}

pub fn launch(n: usize) -> String {
    format!("convoy-{n:032x}#{}", n + 1)
}

fn work(at: usize) -> String {
    format!("work-{at}")
}

fn admission(n: usize) -> Vec<u8> {
    let workflow = single_agent_workflow_spec();
    let vessel = workflow.vessels[0].clone();
    let mut snapshot = WorkflowSnapshot {
        cascade: None,
        exit: workflow.exit,
        turn_delivery: workflow.turn_delivery,
        vessels: Vec::new(),
        stall_nudges: workflow.stall_nudges,
        supervision: workflow.supervision,
    };
    for at in 0..works(n) {
        let mut vessel = vessel.clone();
        vessel.name = work(at);
        vessel.crew[0].role = "coder".into();
        let mut reviewer = vessel.crew[0].clone();
        reviewer.role = "reviewer".into();
        vessel.crew.push(reviewer);
        snapshot.vessels.push(vessel);
    }
    let asked = Asked::builder().workflow_ref("workflow".into()).project_ref(project_name(n)).role(role(n)).build();
    let mut document = AdmissionDocument::of(&launch(n), &asked, snapshot);
    // As long as a workflow's prompts make one.
    document.instruction = Some(format!("Convoy {n}. {}", "Read the brief, then do the work it asks for. ".repeat(400)));
    if standing(n) {
        document.ensure_admission = Some(ensure(n));
        document.provenance = BTreeMap::from([(ENSURED_FROM_ANNOTATION.to_owned(), format!("ensure-{n}"))]);
    }
    document.encode().expect("a document")
}

fn ensure(n: usize) -> ConvoyEnsureSpec {
    ConvoyEnsureSpec::builder().project_ref(project_name(n)).role(role(n)).repositories(Default::default()).build()
}

fn a_convoy(n: usize) -> Resource<Convoy> {
    let owner = || SeatName::new("coder", work(0));
    let mut seats = Records::new();
    for at in 0..works(n) {
        for role in ["coder", "reviewer"] {
            let failed = (n / 3 % 50 == 7 && at == 0 && role == "coder").then(|| "gave the wrong answer".into());
            let seat = Seat {
                failed,
                retired: false,
                replacements: 0,
                role: role.into(),
                seat: work(at).into(),
                parent: None,
                supervised_by: "project:p".parse().expect("address"),
            };
            seats.append(0, seat).expect("room");
        }
    }
    let mut promises = Records::new();
    for (at, kind) in ["decision-ledger", "pr"].into_iter().enumerate() {
        let submitted = kind == "pr" && n / 3 % 5 == 1;
        let mut submissions = Records::new();
        if submitted {
            let address = format!("forge:github/repo:o%2Fr/cr:{n}").parse().expect("address");
            submissions.append(0, Submission { address, revision: "abc".into(), by: owner() }).expect("room");
        }
        let promise = Promise {
            id: PromiseId(at as u32),
            label: format!("template/coder/{kind}").into(),
            kind: kind.into(),
            target: "forge:github/repo:o%2Fr".parse().expect("address"),
            source: PromiseSource::Template,
            owner: owner(),
            progress: State::new(if submitted { Progress::Submitted } else { Progress::Pending }, Timestamp(n as i64)),
            submissions,
        };
        promises.append(0, promise).expect("room");
    }
    let state = match (open(n), unretired(n)) {
        (true, _) => ConvoyState::Open { retired_duties: Default::default() },
        (_, true) => ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() },
        _ => ConvoyState::Retired { cause: None },
    };
    let spec = ConvoySpec {
        launch_of: format!("convoy-{n:032x}").into(),
        launch: n as u64 + 1,
        admission: Some(Frozen::new(AdmissionBytes::new(admission(n))).expect("freeze")),
        // As admission stores it: one asked for with no role is known by its name.
        role: Some(if standing(n) { role(n) } else { launch(n) }.into()),
        project: Address::project(&project_name(n)).expect("project"),
        title: Some(format!("Convoy number {n}").into()),
        seats,
        promises,
        ..convoy::sample().spec().clone()
    };
    resource(spec, State::new(state, Timestamp(n as i64)))
}

fn vessel_state(n: usize, at: usize) -> LifecycleState {
    match n / 3 % 25 {
        _ if !unretired(n) => LifecycleState::Gone { ending: Ending::Released },
        3 if at == 0 => LifecycleState::Gone { ending: Ending::Lost },
        4 if at == 0 => LifecycleState::GaveUp { cause: Cause::new(CauseCategory::Refused, "no such image") },
        _ if open(n) => LifecycleState::Realised { identity: "identity".into() },
        _ => LifecycleState::Gone { ending: Ending::Released },
    }
}

fn seed(engine: &EngineHome, home_name: &str) {
    // The last home's convoys have all retired.
    let ns: Vec<usize> = (0..CONVOYS + 900).filter(|n| home(*n) == home_name && (*n < CONVOYS || !unretired(*n))).collect();
    for chunk in ns.chunks(100) {
        let written = engine.service().with_store(|store| {
            let mut write = store.write()?;
            for n in chunk.iter().copied() {
                let at = NewChange::new("generated", Timestamp(n as i64 + 1));
                let (name, project) = (launch(n), project_name(n));
                write.insert(&name, &a_convoy(n), &at)?;
                if standing(n) {
                    write.insert(&format!("ensure-{n}"), &ConvoyEnsureDefinition::new(&ensure(n)), &at)?;
                }
                for w in 0..works(n) {
                    let request = Request {
                        convoy: ConvoyId::new(name.as_str(), home_name),
                        class: VesselClass::new("crew"),
                        shape: BTreeMap::new(),
                        priority: Priority(1),
                    };
                    let of = format!("convoy-{n:032x}-{}", work(w));
                    let number = (n * 10 + w) as u64;
                    let spec = VesselSpec { launch: number, ..VesselSpec::of(of.clone(), Lease { request, host: Host::new(home_name) }) };
                    let vessel = format!("{of}#{number}");
                    let state = vessel_state(n, w);
                    write.insert(&vessel, &resource::<Vessel>(spec, State::new(state.clone(), Timestamp(n as i64))), &at)?;
                    let environment = EnvironmentRequest {
                        provider: format!("host:{home_name}/provider:docker").parse().expect("address"),
                        image_build: None,
                        recipe: Frozen::new(serde_json::from_str::<Recipe>("{}").expect("a recipe")).expect("freeze"),
                        holder: Some(Holder::vessel(&vessel)),
                    };
                    let environment_state = if state.live() { state.clone() } else { LifecycleState::Gone { ending: Ending::Released } };
                    write.insert(
                        &format!("env-{n}-{w}"),
                        &resource::<Environment>(environment, State::new(environment_state, Timestamp(1))),
                        &at,
                    )?;
                    for role in ["coder", "reviewer"] {
                        let requester = requester_address(Some(&project), &name, role).expect("address");
                        let binding = BindingSpec {
                            requester,
                            item: "claude-code".into(),
                            requirement: AccessName("subscription".into()),
                            credential: CredentialName(format!("credential-{}", n % 20).into()),
                            account: None,
                            grants: BTreeMap::new(),
                            selection: Selection::Pin { pinned_by: "test".into() },
                            epochs: Records::new(),
                            limits: Records::new(),
                            opened_at: Timestamp(1),
                        };
                        let binding_state = match open(n) {
                            true => BindingState::Open,
                            false => BindingState::Closed { reason: "done".into(), delivered_until: None },
                        };
                        write.insert(
                            &format!("binding-{n}-{w}-{role}"),
                            &resource::<AccountBinding>(binding, State::new(binding_state, Timestamp(1))),
                            &at,
                        )?;
                        if state.live() {
                            let delivery = AccessDeliverySpec {
                                access: access_key(&project, &name, &work(w), role).into(),
                                place: format!("env-{n}-{w}").into(),
                                harness: "claude-code".into(),
                                home: "/home/crew".into(),
                                needs: BTreeMap::new(),
                                retry: None,
                            };
                            write.insert(&format!("access-{n}-{w}-{role}"), &delivery, &at)?;
                        }
                    }
                }
                for c in 0..2u64 {
                    let checkout = CheckoutRequest {
                        launch_of: format!("checkout-{n}-{c}").into(),
                        launch: c + 1,
                        repository: "flotilla-org/flotilla".into(),
                        environment: Ref::new(format!("env-{n}-0"), home_name),
                        branch: "feature".into(),
                        base: None,
                        path: "/work".into(),
                        source: Source::Worktree,
                        clone: Some(Ref::new("clone", home_name)),
                        holder: Some(Holder::convoy(&name)),
                    };
                    let state = match open(n) {
                        true => LifecycleState::Realised { identity: "path".into() },
                        false => LifecycleState::Gone { ending: Ending::Released },
                    };
                    write.insert(
                        &format!("checkout-{n}-{c}#{}", c + 1),
                        &resource::<Checkout>(checkout, State::new(state, Timestamp(1))),
                        &at,
                    )?;
                }
                for role in ["coder", "reviewer"] {
                    let spec = AgentSessionSpec {
                        convoy: Some(ConvoyId::new(name.as_str(), home_name)),
                        role: Some(role.into()),
                        ..AgentSessionSpec::default()
                    };
                    let (harness, thread_id) = (Some("claude-code".into()), Some(format!("thread-{n}-{role}").into()));
                    let state = match open(n) {
                        true => AgentSessionState::Live {
                            channel: Channel::Attached,
                            activity: None,
                            activity_since: None,
                            activity_cause: None,
                            stop_notice: None,
                            stop_resets_at: None,
                            harness,
                            thread_id,
                        },
                        false => AgentSessionState::Retired {
                            reason: EndReason::Completed,
                            activity: None,
                            activity_since: None,
                            activity_cause: None,
                            stop_notice: None,
                            stop_resets_at: None,
                            harness,
                            thread_id,
                        },
                    };
                    let session = resource::<AgentSession>(spec, State::new(state, Timestamp(n as i64)));
                    write.insert(&format!("session-{n}-{role}#1"), &session, &at)?;
                }
                for m in 0..5usize {
                    let project = Address::project(&project).expect("project");
                    let inbox = seat_address(&project, &name, if m % 2 == 0 { "coder" } else { "reviewer" }).expect("seat");
                    let body = MessageBody::text(format!("Message {m} of convoy {n}.")).expect("body");
                    let spec = MessageSpec { expectation: Expectation::Reply, ..MessageSpec::new(project, inbox, Relation::System, body) };
                    let state = match open(n) && m == 0 && n % 4 == 0 {
                        true => MessageState::Pending,
                        false => MessageState::Dropped { reason: DropReason::Expired, delivered_at: None, receiver: None, watermark: None },
                    };
                    let message = message::sample().with_spec(spec).with_state(State::new(state, Timestamp(n as i64)));
                    write.insert(&format!("message-{n}-{m}"), &message, &at)?;
                }
            }
            write.commit()?;
            Ok(())
        });
        written.expect("seeded");
    }
}

/// Every home's engine: `busy`, `other`, one whose convoys have all retired and one that ran none.
/// All but `other` hold the first two's records.
pub async fn homes() -> [EngineHome; 4] {
    let [busy, other] = HOMES.map(EngineHome::open);
    seed(&busy, HOMES[0]);
    seed(&other, HOMES[1]);
    let [done, idle] = ["done", "idle"].map(EngineHome::open);
    seed(&done, "done");
    other.replicate_to(&busy);
    for home in [&busy, &other] {
        home.replicate_to(&done);
        home.replicate_to(&idle);
    }
    for home in [&busy, &done, &idle] {
        home.views_caught_up().await;
    }
    [busy, other, done, idle]
}

/// The home convoy `n` is admitted at.
pub fn home_of(n: usize) -> &'static str {
    home(n)
}

/// The convoys not yet retired.
pub fn every_unretired() -> impl Iterator<Item = usize> {
    (0..CONVOYS).filter(|n| unretired(*n))
}

/// The inbox of convoy `n`'s seat `role`.
pub fn inbox(n: usize, role: &str) -> Address {
    let project = Address::project(&project_name(n)).expect("project");
    seat_address(&project, &launch(n), role).expect("seat")
}
