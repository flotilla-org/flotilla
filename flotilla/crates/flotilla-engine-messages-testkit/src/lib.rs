//! The engine Message path for tests (#3108): a home's [`MessagePrimitives`] over a temporary
//! decided store, its Message records served through a read surface the way the composition root
//! serves them, and the designated fleet whose roles its delivery reads.

use std::sync::{Arc, RwLock};

use flotilla_engine_messages::{
    keyed_reads::{MessageKinds, RecordPorts},
    records::MessageRecords,
    roles::FleetRoles,
    sweep::{OpenMessages, SweepReport},
    MessagePrimitives, Taker,
};
use flotilla_inbox::InboxBackend;
use flotilla_messaging::{EngineMessages, Intent};
pub use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    attentions::Attentions, lifecycle_reads::LifecycleReads, Clock, FleetDesignation, FleetDesignationSpec, Message as OldMessage,
    MessageRelation, Project, ProjectSpec, ReadResourceObject, ResourceError, FLEET_DESIGNATION_NAME,
};
use flotilla_schema::{Address, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::{
    machines::message::{Deliver, Message},
    Resource, Transport,
};
use flotilla_store::kind_ports::ApplyMeta;
use flotilla_test_support::TestDir;

/// One home's engine Message path; the decided store lives as long as this value.
pub struct EngineMessagesHome {
    primitives: Arc<MessagePrimitives>,
    service: Arc<Service>,
    namespace: String,
    reads: ResourceReads,
    /// The engine reads its lifecycle records come through, when it opened its own.
    _engine: Option<Box<dyn std::any::Any + Send + Sync>>,
    _dir: Option<TestDir>,
}

/// One message sweep of `primitives` as of now, as the daemon's delivery pass runs it.
pub async fn sweep(primitives: &MessagePrimitives, namespace: &str, open: &mut OpenMessages) -> Result<SweepReport, String> {
    primitives.sweep(namespace, Timestamp::from_datetime(&flotilla_resources::clock::now()), open).await
}

/// The messages pending in the person roles' inboxes.
pub async fn person_messages(primitives: &MessagePrimitives, namespace: &str) -> Vec<Resource<Message>> {
    let mut pending = Vec::new();
    for inbox in primitives.person_inboxes(namespace).await.expect("person inboxes") {
        pending.extend(primitives.pending_in(&inbox).expect("pending").into_iter().map(|(_, message)| message));
    }
    pending
}

/// The person acknowledges `message`.
pub async fn acknowledge(primitives: &MessagePrimitives, namespace: &str, message: &Resource<Message>) {
    let address: Address = message.name().parse().expect("message address");
    primitives.acknowledge_as(namespace, &address, &Taker::Person).await.expect("acknowledge");
}

impl EngineMessagesHome {
    /// Opens `home`'s Message path on the runtime's time (virtual under paused time), reading the
    /// kinds `reads` serves and serving Message through it under `namespace`.
    pub fn open(home: &str, namespace: &str, reads: &ResourceReads) -> Self {
        Self::open_with_clock(home, namespace, reads, Arc::new(flotilla_store_testkit::PausedClock::start()))
    }

    /// [`Self::open`] on `clock`, reading the engine's lifecycle records over its own store.
    pub fn open_with_clock(home: &str, namespace: &str, reads: &ResourceReads, clock: Arc<dyn Clock>) -> Self {
        let mut opened = Self::open_unread(home, namespace, reads, clock);
        let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&opened.service);
        opened.primitives.install_lifecycle_reads(engine.reads()).expect("lifecycle reads");
        opened._engine = Some(Box::new(engine));
        opened
    }

    /// [`Self::open`] reading the lifecycle records `reads` serves: another home's engine whose
    /// convoys it receives, say.
    pub fn open_reading(home: &str, namespace: &str, reads: &ResourceReads, lifecycle: Arc<dyn LifecycleReads>) -> Self {
        let opened = Self::open_unread(home, namespace, reads, Arc::new(flotilla_store_testkit::PausedClock::start()));
        opened.primitives.install_lifecycle_reads(lifecycle).expect("lifecycle reads");
        opened
    }

    /// [`Self::open_with_clock`] with no lifecycle reads installed, for a caller that installs the
    /// ones it composes (its convoys', say).
    pub fn open_unread(home: &str, namespace: &str, reads: &ResourceReads, clock: Arc<dyn Clock>) -> Self {
        let dir = TestDir::new().expect("decided store directory");
        let registry = flotilla_provisioning::stored::decided_registry().expect("decided kind registry");
        let service = Arc::new(Service::open(&dir.path().join("decided.sqlite"), home, registry).expect("decided store"));
        let mut opened = Self::over_with_clock(service, namespace, reads, clock);
        opened._dir = Some(dir);
        opened
    }

    /// The Message path over `service`, a decided store the test holds (one with the kinds of
    /// other engine readers beside it, say), served through `reads` as [`Self::open`] serves it.
    pub fn over(service: Arc<Service>, namespace: &str, reads: &ResourceReads) -> Self {
        Self::over_with_clock(service, namespace, reads, Arc::new(flotilla_store_testkit::PausedClock::start()))
    }

    /// [`Self::over`], its messages stamped by `clock`.
    pub fn over_with_clock(service: Arc<Service>, namespace: &str, reads: &ResourceReads, clock: Arc<dyn Clock>) -> Self {
        let primitives = Arc::new(
            MessagePrimitives::open(service.home(), Arc::clone(&service), message_kinds(reads), Arc::clone(&clock))
                .expect("engine Message path"),
        );
        primitives.install_record_ports(record_ports(&service, clock)).expect("record ports");
        flotilla_provisioning_testkit::serve(
            reads,
            Arc::new(MessageRecords::new(Arc::clone(&primitives), Arc::new(RwLock::new(namespace.to_owned())))),
        );
        Self { primitives, service, namespace: namespace.to_owned(), reads: reads.clone(), _engine: None, _dir: None }
    }

    /// The path's attentions.
    pub fn attentions(&self) -> Arc<dyn Attentions> {
        Arc::clone(&self.primitives) as Arc<dyn Attentions>
    }

    pub fn primitives(&self) -> &Arc<MessagePrimitives> {
        &self.primitives
    }

    /// The decided store the path writes.
    pub fn service(&self) -> &Arc<Service> {
        &self.service
    }

    /// Records the message `record` sent to `receiver` (an old address) as a turn crew `session`
    /// confirmed, the way the daemon's delivery records one: the session registered and bound to
    /// the message's inbox, then its receipt, then its deliver.
    pub async fn deliver_turn(&self, receiver: &str, record: &str, session: &str) {
        deliver_turn(&self.primitives, &self.namespace, receiver, record, session, flotilla_resources::clock::now()).await;
    }

    /// Every message this home holds, in the old shape the crew reads: listed by the generic
    /// resource verb, each then read in the inbox it names.
    pub async fn views(&self) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
        views(&self.primitives, &self.reads, &self.namespace).await
    }

    /// One sweep of this home's open messages, now, on from what `open` followed.
    pub async fn sweep(&self, open: &mut OpenMessages) -> Result<SweepReport, String> {
        sweep(&self.primitives, &self.namespace, open).await
    }

    /// The path as the crew's Message port.
    pub fn messages(&self) -> Arc<dyn EngineMessages> {
        Arc::clone(&self.primitives) as Arc<dyn EngineMessages>
    }
}

/// The kinds a Message path reads, as `reads` serves them.
pub fn message_kinds(reads: &ResourceReads) -> MessageKinds {
    MessageKinds {
        convoys: reads.keyed(),
        projects: reads.keyed(),
        project_declarations: reads.listed(),
        designations: reads.keyed(),
        ensures: reads.keyed(),
        ensure_declarations: reads.listed(),
    }
}

/// The engine's record ports over `service`, as the decided store's composition opens them.
pub fn record_ports(service: &Arc<Service>, clock: Arc<dyn Clock>) -> RecordPorts {
    use flotilla_provisioning::engine::{
        artifacts::EngineArtifacts, definitions::EngineDefinitions, observations::EngineObservations, projects::EngineProjects,
        repositories::EngineRepositories,
    };
    let clock = || Arc::clone(&clock);
    RecordPorts {
        forges: Arc::new(EngineDefinitions::open(Arc::clone(service), clock()).expect("forge records")),
        repositories: Arc::new(EngineRepositories::open(Arc::clone(service), clock()).expect("repository records")),
        artifacts: Arc::new(EngineArtifacts::open(Arc::clone(service), clock()).expect("artifact records")),
        projects: Arc::new(EngineProjects::open(Arc::clone(service), clock()).expect("project records")),
        observations: Arc::new(EngineObservations::open(Arc::clone(service), clock()).expect("observation records")),
    }
}

/// [`EngineMessagesHome::views`] on any home's Message path in `namespace`, such as a daemon's,
/// listed through `reads`.
pub async fn views(
    primitives: &MessagePrimitives,
    reads: &ResourceReads,
    namespace: &str,
) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
    let listed = reads.of::<OldMessage>()?.local(namespace).await?;
    let mut views = Vec::with_capacity(listed.len());
    for stored in listed {
        let inbox: Address = stored.spec.receiver.parse().map_err(|error| ResourceError::invalid(format!("{error}")))?;
        views.extend(primitives.read_view(namespace, &stored.metadata.name, inbox).await?);
    }
    Ok(views)
}

/// [`EngineMessagesHome::deliver_turn`] on any home's Message path in `namespace`, such as a
/// daemon's, the session registered `at`. `receiver` is an old address, or the inbox's engine
/// address as the generic verbs show it.
pub async fn deliver_turn(
    primitives: &MessagePrimitives,
    namespace: &str,
    receiver: &str,
    record: &str,
    session: &str,
    at: chrono::DateTime<chrono::Utc>,
) {
    let address = match receiver.parse::<Address>() {
        Ok(inbox) => inbox,
        Err(_) => primitives.inbox_for(namespace, receiver).await.expect("the receiver's inbox"),
    };
    let (id, _) = primitives.locate_in(&address, record).expect("locate").unwrap_or_else(|| panic!("no message `{record}`"));
    let consumer =
        primitives.register(session, agent_session_request(), Timestamp::from_datetime(&at)).await.expect("register the session");
    let inbox = primitives.inbox();
    inbox.bind(address, consumer.clone()).await.expect("bind the session");
    inbox.receive(&consumer, &id, Transport::Turn).await.expect("receipt");
    inbox.deliver(&id, Deliver { receiver: consumer, transport: Transport::Turn }).await.expect("deliver");
}

/// The inbox `party` names in fleet `lab`, which [`designate_fleet`] designates: a crew seat
/// (`P/C/V/R` or `P/R`) or a `system:` producer as [`FleetRoles::inbox`] reads it, else an engine
/// address as written. A person is written as the role address they hold. A seat's project
/// segment holds no `:`, though a standing launch's convoy segment does.
pub fn party(party: &str) -> Address {
    let project = party.split('/').next().unwrap_or_default();
    if party.starts_with("system:") || !project.contains(':') {
        return FleetRoles::declared("lab").and_then(|roles| roles.inbox(party)).unwrap_or_else(|error| panic!("{party}: {error}"));
    }
    party.parse().unwrap_or_else(|error| panic!("{party}: {error}"))
}

/// A message `body` from `sender` to `receiver`, each read by [`party`], as `relation`,
/// expecting nothing.
pub fn intent(sender: &str, receiver: &str, relation: MessageRelation, body: impl Into<String>) -> Intent {
    Intent::new(party(sender), party(receiver), relation, body)
}

/// Declares Project `fleet` in `namespace` and designates it, so the fleet roles the system
/// sends as resolve.
pub async fn designate_fleet(reads: &ResourceReads, namespace: &str) {
    reads
        .keyed::<Project>()
        .apply(
            namespace,
            ApplyMeta::named("fleet"),
            ProjectSpec::builder().display_name("Fleet".into()).default_workflow_ref("work".into()).repositories(Vec::new()).build(),
        )
        .await
        .expect("fleet project");
    reads
        .keyed::<FleetDesignation>()
        .apply(
            namespace,
            ApplyMeta::named(FLEET_DESIGNATION_NAME),
            FleetDesignationSpec {
                fleet: Some("lab".into()),
                project: "fleet".into(),
                image_cache: None,
                homes: vec!["0".repeat(64)],
                people: Vec::new(),
            },
        )
        .await
        .expect("fleet designation");
}
