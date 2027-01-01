//! A service consumes an inbox through its own record (#3108): the checkout inspector is
//! registered as a Service, takes a request bound to its inbox with a receipt on its record, and
//! a request to an inspector whose inbox stays unbound fails.

use std::sync::Arc;

use flotilla_engine_messages::{
    ports::{Delivery, Undelivered},
    roles::{checkout_inspector, forge_observer, CHECKOUT_INSPECTOR, FORGE_OBSERVER},
    sweep::OpenMessages,
    MessagePrimitives, RequestAnswer, Unanswered,
};
use flotilla_engine_store::stream::Service;
use flotilla_inbox::InboxBackend;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, InputMeta, Project, ProjectSpec, FLEET_DESIGNATION_NAME};
use flotilla_schema::{Frozen, Timestamp};
use flotilla_state_machines::{
    machines::{
        consumer::ConsumerKind,
        message::{Deliver, DropReason, MessageBody, MessageSpec, Relation, RequestBody},
        service::ServiceState,
    },
    Transport,
};

use flotilla_provisioning_testkit::Served;

const NAMESPACE: &str = "flotilla";
const HOME: &str = "home-a";

async fn primitives(dir: &tempfile::TempDir) -> Served<MessagePrimitives> {
    primitives_on(dir, Arc::new(flotilla_store_testkit::PausedClock::start())).await
}

async fn primitives_on(dir: &tempfile::TempDir, clock: Arc<dyn flotilla_resources::Clock>) -> Served<MessagePrimitives> {
    let (primitives, engine) = primitives_at(dir, HOME, clock).await;
    Served::holding(primitives, engine)
}

/// The primitives of home `at`, with the engine whose kinds they read.
async fn primitives_at(dir: &tempfile::TempDir, at: &str, clock: Arc<dyn flotilla_resources::Clock>) -> (MessagePrimitives, EngineReads) {
    let home = EngineReads::open(at);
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
            FleetDesignationSpec {
                fleet: Some("lab".into()),
                project: "fleet".into(),
                image_cache: None,
                homes: vec!["0".repeat(64)],
                people: Vec::new(),
                ..Default::default()
            },
        )
        .await
        .expect("designation");
    let service = Arc::new(
        Service::open(&dir.path().join(format!("{at}.sqlite")), at, flotilla_engine_store::registry().expect("registry")).expect("store"),
    );
    (MessagePrimitives::open(at, service, flotilla_engine_messages_testkit::message_kinds(&resources), clock).expect("primitives"), home)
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
    let record = primitives.services().get(CHECKOUT_INSPECTOR).expect("the log reads").expect("record");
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

/// Delivery to `owner` as its front door admits there: the document's intent admitted at its
/// receiver's home.
struct AdmitAt(Arc<MessagePrimitives>);

#[async_trait::async_trait]
impl Delivery for AdmitAt {
    async fn admit(&self, home: &str, _: &str, document: serde_json::Value) -> Result<flotilla_messaging::Admitted, Undelivered> {
        assert_eq!(home, self.0.home(), "delivered to the owner's home");
        let name = document.pointer("/metadata/name").and_then(serde_json::Value::as_str).expect("named").to_owned();
        let intent = serde_json::from_value(document["spec"].clone()).expect("an intent");
        self.0.admit(&name, &intent).await.map_err(|error| Undelivered::Refused(error.to_string()))
    }
}

/// No home is reachable.
struct Unreachable;

#[async_trait::async_trait]
impl Delivery for Unreachable {
    async fn admit(&self, home: &str, _: &str, _: serde_json::Value) -> Result<flotilla_messaging::Admitted, Undelivered> {
        Err(Undelivered::Unreachable(format!("{home}'s front door: no route reaches it")))
    }
}

fn repository() -> flotilla_address::Address {
    flotilla_address::Address::repository(&flotilla_address::Forge::github(), "org/shared").expect("repository address")
}

/// A home's primitives, shared, with the engine whose kinds they read.
async fn shared_at(dir: &tempfile::TempDir, at: &str) -> (Arc<MessagePrimitives>, EngineReads) {
    let (primitives, engine) = primitives_at(dir, at, Arc::new(flotilla_store_testkit::PausedClock::start())).await;
    (Arc::new(primitives), engine)
}

// Behaviour (#4472, #4800): a branch lookup is admitted at the home that observes the repository,
// in its forge observer's inbox, and answered there. Until it is, asking says what it waits on:
// the request, its home and how that home's record of it stands; asking again once that home's
// log brings the answer reads it, the same request asked again.
#[tokio::test(start_paused = true)]
async fn a_branch_lookup_waits_on_its_owner_naming_the_request_until_answered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (asker, _asker_engine) = shared_at(&dir, "home-a").await;
    let (owner, _owner_engine) = shared_at(&dir, "home-b").await;
    asker.install_delivery(Arc::new(AdmitAt(Arc::clone(&owner)))).expect("delivery");
    let observer = owner.register_service(FORGE_OBSERVER, now()).await.expect("registered");
    let inbox = forge_observer("home-b").expect("the owner's forge observer");
    owner.inbox().bind(inbox.clone(), observer.clone()).await.expect("bind");
    let repository = repository();
    let unanswered = asker.observe_branch(NAMESPACE, "home-b", &repository, "topic", "launch#0").await.expect_err("not answered yet");
    let Unanswered::Waiting(waiting) = unanswered else { panic!("waits on its owner: {unanswered:?}") };
    let pending = owner.pending_in(&inbox).expect("pending");
    assert_eq!(pending.len(), 1, "one request, admitted at its owner");
    assert_eq!((waiting.message.as_str(), waiting.home.as_str()), (pending[0].1.name(), "home-b"));
    let named = [waiting.message.as_str(), "home-b", &inbox.to_string()].into_iter().all(|part| waiting.reason.contains(part));
    assert!(named, "names the request, its home and its inbox: {}", waiting.reason);

    owner.inbox().receive(&observer, &waiting.message, Transport::Turn).await.expect("receipt");
    owner.inbox().deliver(&waiting.message, Deliver { receiver: observer.clone(), transport: Transport::Turn }).await.expect("deliver");
    flotilla_provisioning_testkit::replicate_home(owner.service(), "home-b", asker.service());
    asker.observe_branch(NAMESPACE, "home-b", &repository, "topic", "launch#0").await.expect("answered at its owner");
    assert_eq!(owner.pending_in(&inbox).expect("pending").len(), 0, "asked again, the same request");
    assert!(asker.pending_in(&forge_observer("home-a").expect("inbox")).expect("pending").is_empty(), "nothing was asked here");
}

// Behaviour (#4800): a lookup in the inbox of a forge observer that stopped is refused at its
// home with the observer's reason, rather than left waiting for nobody.
#[tokio::test(start_paused = true)]
async fn a_lookup_to_a_stopped_forge_observer_is_refused_with_its_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (asker, _asker_engine) = shared_at(&dir, "home-a").await;
    let (owner, _owner_engine) = shared_at(&dir, "home-b").await;
    asker.install_delivery(Arc::new(AdmitAt(Arc::clone(&owner)))).expect("delivery");
    let inbox = forge_observer("home-b").expect("the owner's forge observer");
    owner.role_serving(&inbox);
    owner.role_ended(&inbox, "the watch of its inbox kept failing");
    let unanswered = asker.observe_branch(NAMESPACE, "home-b", &repository(), "topic", "launch#0").await.expect_err("refused");
    assert!(
        matches!(&unanswered, Unanswered::Failed(reason) if reason.contains("stopped") && reason.contains("the watch of its inbox kept failing")),
        "{unanswered:?}"
    );
    assert!(owner.pending_in(&inbox).expect("pending").is_empty(), "nothing admitted for nobody to answer");
}

// Behaviour (#4472): a lookup whose owner cannot be reached admits nothing and says which home it
// waits for, so its asker can try again once that home is heard.
#[tokio::test(start_paused = true)]
async fn a_lookup_whose_owner_is_unreachable_names_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (asker, _engine) = shared_at(&dir, "home-a").await;
    asker.install_delivery(Arc::new(Unreachable)).expect("delivery");
    let unanswered = asker.observe_branch(NAMESPACE, "home-b", &repository(), "topic", "launch#0").await.expect_err("unreached");
    assert!(
        matches!(&unanswered, Unanswered::Unreached { home, reason } if home == "home-b" && reason.contains("home-b's front door: no route reaches it")),
        "{unanswered:?}"
    );
}
