//! A service consumes an inbox through its own record (#3108): the checkout inspector is
//! registered as a Service, takes a request bound to its inbox with a receipt on its record, and
//! a request to an inspector whose inbox stays unbound fails.

use std::sync::Arc;

use flotilla_engine_messages::{
    roles::{checkout_inspector, CHECKOUT_INSPECTOR},
    sweep::OpenMessages,
    MessagePrimitives, RequestAnswer,
};
use flotilla_inbox::InboxBackend;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, InputMeta, Project, ProjectSpec, FLEET_DESIGNATION_NAME};
use flotilla_schema::{Frozen, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::{
    machines::{
        consumer::ConsumerKind,
        message::{Deliver, DropReason, MessageBody, MessageSpec, Relation, RequestBody},
        service::ServiceState,
    },
    Transport,
};

#[path = "common/served.rs"]
mod served;

use served::Served;

const NAMESPACE: &str = "flotilla";
const HOME: &str = "home-a";

async fn primitives(dir: &tempfile::TempDir) -> Served<MessagePrimitives> {
    primitives_on(dir, Arc::new(flotilla_store_testkit::PausedClock::start())).await
}

async fn primitives_on(dir: &tempfile::TempDir, clock: Arc<dyn flotilla_resources::Clock>) -> Served<MessagePrimitives> {
    let home = EngineReads::open(HOME);
    let resources = home.reads.clone();
    resources
        .keyed::<Project>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name("fleet".to_string()).build(),
            ProjectSpec::builder().display_name("Fleet".to_string()).default_workflow_ref("w".to_string()).repositories(Vec::new()).build(),
        )
        .await
        .expect("fleet project");
    resources
        .keyed::<FleetDesignation>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name(FLEET_DESIGNATION_NAME.to_string()).build(),
            FleetDesignationSpec { fleet: Some("lab".into()), project: "fleet".into(), image_cache: None },
        )
        .await
        .expect("designation");
    let service = Arc::new(
        Service::open(&dir.path().join("decided.sqlite"), HOME, flotilla_engine_store::registry().expect("registry")).expect("store"),
    );
    Served::holding(
        MessagePrimitives::open(HOME, service, flotilla_engine_messages_testkit::message_kinds(&resources), clock).expect("primitives"),
        home,
    )
}

/// A request for an inspection, from the teardown role to `host`'s inspector.
async fn inspection(primitives: &MessagePrimitives, host: &str) -> MessageSpec {
    let roles = primitives.roles(NAMESPACE).await.expect("roles");
    MessageSpec::new(
        roles.address("teardown").expect("declared"),
        checkout_inspector(host).expect("inspector inbox"),
        Relation::System,
        Frozen::new(MessageBody::Request(RequestBody::CheckoutInspection { remote: true })).expect("body"),
    )
}

fn now() -> Timestamp {
    Timestamp::from_datetime(&flotilla_resources::clock::now())
}

// Behaviour: registering keeps one Running record per service, and a request bound to its
// inbox is answered once its receipt is on that record.
#[tokio::test(start_paused = true)]
async fn a_bound_service_answers_a_request_with_its_receipt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let primitives = primitives(&dir).await;
    let inspector = primitives.register_service(CHECKOUT_INSPECTOR, now()).await.expect("registered");
    assert_eq!(inspector.kind, ConsumerKind::Service);
    assert_eq!(inspector.host, HOME);
    assert_eq!(primitives.register_service(CHECKOUT_INSPECTOR, now()).await.expect("again"), inspector);
    let record = primitives.services().get(CHECKOUT_INSPECTOR).expect("record");
    assert_eq!(*record.state(), ServiceState::Running);

    let request = inspection(&primitives, HOME).await;
    let inbox = primitives.inbox();
    inbox.bind(request.inbox.clone(), inspector.clone()).await.expect("bind");
    let message = inbox.enqueue(request).await.expect("enqueued");
    assert_eq!(primitives.request_answer(&message).await.expect("answer"), RequestAnswer::Waiting);

    inbox.receive(&inspector, &message, Transport::Turn).await.expect("receipt");
    inbox.deliver(&message, Deliver { receiver: inspector.clone(), transport: Transport::Turn }).await.expect("deliver");
    assert_eq!(primitives.request_answer(&message).await.expect("answer"), RequestAnswer::Answered { receiver: inspector });
}

// Behaviour: a request to an inspector whose inbox stays unbound is dropped as undeliverable by
// the sweep, and its gate reads that as a failure.
#[tokio::test(start_paused = true)]
async fn a_request_to_an_unbound_inspector_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let primitives = primitives(&dir).await;
    let message = primitives.inbox().enqueue(inspection(&primitives, "home-b").await).await.expect("enqueued");
    let mut open = OpenMessages::default();
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let later = now();
    let report = primitives.sweep(NAMESPACE, later, &mut open).await.expect("sweep");
    assert_eq!(report.undeliverable, 1);
    assert!(matches!(primitives.request_answer(&message).await.expect("answer"), RequestAnswer::Dropped { .. }));
    assert!(matches!(primitives.request_answer("absent").await.expect("answer"), RequestAnswer::Dropped { .. }));
}

// Behaviour (#4478, #4503): a bound service that cannot do what a request asked drops it as Failed
// with its own reason, and the request's gate reads it as failed with that reason, not as a
// request that was never answered. A sweep after the failure is published does not take it as
// undeliverable first.
#[tokio::test(start_paused = true)]
async fn a_failed_request_carries_the_services_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let primitives = primitives(&dir).await;
    let inspector = primitives.register_service(CHECKOUT_INSPECTOR, now()).await.expect("registered");
    let request = inspection(&primitives, HOME).await;
    let inbox = primitives.inbox();
    inbox.bind(request.inbox.clone(), inspector).await.expect("bind");
    let message = inbox.enqueue(request).await.expect("enqueued");

    primitives.world().update(|world| world.delivery_failure.put(&flotilla_state_machines::Ref::new(message.as_str()), ()));
    let report = primitives.sweep(NAMESPACE, Timestamp(now().0 + 1_000_000), &mut OpenMessages::default()).await.expect("sweep");
    assert_eq!(report.undeliverable, 0, "a bound service's failed request is no undeliverable one");
    primitives.fail_request(&message, "git ls-remote: could not read from remote").await.expect("failed");

    let dropped = inbox.get_async(&message).await.expect("read").expect("kept");
    assert_eq!(dropped.state().drop_reason(), Some(&DropReason::Failed { detail: "git ls-remote: could not read from remote".into() }));
    assert_eq!(
        primitives.request_answer(&message).await.expect("answer"),
        RequestAnswer::Failed { reason: "git ls-remote: could not read from remote".into() }
    );
}

// Behaviour (#3108): a sweep names when it next has work no change wakes: just past an open
// message's unbound threshold, and nothing once the message is dropped.
#[tokio::test(start_paused = true)]
async fn a_sweep_names_when_an_unbound_request_falls_due() {
    let dir = tempfile::tempdir().expect("tempdir");
    let clock = Arc::new(flotilla_store_testkit::VirtualClock::new(flotilla_resources::clock::now()));
    let primitives = primitives_on(&dir, Arc::clone(&clock) as Arc<dyn flotilla_resources::Clock>).await;
    let threshold = 60_000_000;
    let request = MessageSpec { unbound_after: threshold, ..inspection(&primitives, "home-b").await };
    let start = Timestamp::from_datetime(&flotilla_resources::Clock::now(&*clock));
    primitives.inbox().enqueue(request).await.expect("enqueued");
    let mut open = OpenMessages::default();
    let early = primitives.sweep(NAMESPACE, start, &mut open).await.expect("sweep");
    assert_eq!(early.undeliverable, 0);
    let due = early.next_due.expect("the unbound threshold is due later");
    assert_eq!(due.0, start.0 + threshold + 1, "just past the threshold");
    clock.set(due.to_datetime().expect("a time"));
    let late = primitives.sweep(NAMESPACE, due, &mut open).await.expect("sweep at the due time");
    assert_eq!(late.undeliverable, 1, "dropped at the time the sweep named");
    assert_eq!(late.next_due, None);
}
