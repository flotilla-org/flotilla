//! What a person is told of the messages crew sessions could not confirm.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_engine_messages::{
    inbox_view::{waiting_on, InboxView},
    unconfirmed::{Typed as TypedInto, Unconfirmable},
    MessagePrimitives, PEOPLE,
};
use flotilla_engine_messages_testkit::{acknowledge, designate_fleet, intent, message_kinds, person_messages, record_ports, sweep};
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact},
    ConvoySpec, MessageRelation, Project, ProjectSpec, RoleDefinition,
};
use flotilla_schema::{Ref, Timestamp};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSessionRequest, EndReason},
        message::{DropReason, Message, MessageBody, MessageState},
    },
    Resource,
};
use flotilla_store::kind_ports::ApplyMeta;
use hegel::{generators as gs, TestCase};

const NAMESPACE: &str = "flotilla";
const OPERATOR: &str = "fleet:lab/role:operator";
const OWNER: &str = "project:flotilla/role:owner";
const PEER: &str = "flotilla/other/work/reviewer";
const NUDGE: &str = "system:nudge";
const SESSIONS: [&str; 2] = ["coder#1", "coder#2"];

/// The crew `coder` of a convoy the operator dispatched, in a project whose owner is another person.
struct Crew {
    home: EngineHome,
    primitives: Arc<MessagePrimitives>,
    convoy: String,
    receiver: String,
    sent: usize,
}

impl Crew {
    async fn of(dispatcher: &str) -> Self {
        let home = EngineHome::open_in("home-a", NAMESPACE);
        designate_fleet(home.reads(), NAMESPACE).await;
        let mut project =
            ProjectSpec::builder().display_name("flotilla".into()).default_workflow_ref("w".into()).repositories(Vec::new()).build();
        project.role_definitions.insert("owner".into(), RoleDefinition { principal: Some("principal:alice".into()), ..Default::default() });
        home.keyed::<Project>().apply(NAMESPACE, ApplyMeta::named(NAMESPACE), project).await.expect("project");
        let spec = ConvoySpec::builder().workflow_ref("w".into()).project_ref(NAMESPACE.into()).build();
        let admitted = home.admit("demo", spec, single_agent("coder"));
        let convoy = flotilla_schema::by::asking(flotilla_schema::By::person(dispatcher), admitted).await;
        let primitives = Arc::clone(home.messages.primitives());
        for session in SESSIONS {
            let request = AgentSessionRequest { convoy: Ref::new(convoy.as_str(), "home-a"), role: "coder".into(), vessel: None };
            primitives.sessions().ensure(session, request, Timestamp(0)).expect("session");
        }
        let receiver = flotilla_resources::crew_role_address(NAMESPACE, &convoy, "work", "coder");
        Self { home, primitives, convoy, receiver, sent: 0 }
    }

    /// Another daemon opens over the same store.
    fn restart(&mut self) {
        self.open();
        self.primitives.install_lifecycle_reads(Arc::clone(self.home.convoys.reads())).expect("lifecycle reads");
    }

    /// One opens that can't read what its convoys are called.
    fn open(&mut self) {
        let clock: Arc<dyn flotilla_resources::Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
        let service = self.home.service();
        let kinds = message_kinds(self.home.reads());
        let primitives = MessagePrimitives::open("home-a", Arc::clone(service), kinds, Arc::clone(&clock)).expect("primitives");
        primitives.install_record_ports(record_ports(service, clock)).expect("record ports");
        self.primitives = Arc::new(primitives);
    }

    /// `sender` sends the crew a message: its record's name, which it says too.
    async fn send(&mut self, sender: &str) -> String {
        self.sent += 1;
        let record = format!("message-{}", self.sent);
        let intent = intent(sender, &self.receiver, MessageRelation::Supervisor, record.as_str());
        self.primitives.admit(&record, &intent).await.expect("admitted");
        record
    }

    async fn id(&self, record: &str) -> String {
        let inbox = self.primitives.inbox_for(NAMESPACE, &self.receiver).await.expect("inbox");
        self.primitives.locate_in(&inbox, record).expect("locate").expect("admitted").0
    }

    async fn message(&self, record: &str) -> Resource<Message> {
        self.primitives.message(&self.id(record).await).await.expect("read").expect("stored")
    }

    /// Closes messages `records` as typed into `session`; a daemon that stops at the `stops`th wait
    /// for the store leaves it there. Whether it finished.
    async fn close(&self, session: &str, records: &[String], stops: Option<usize>) -> bool {
        let mut ids = Vec::new();
        for record in records {
            ids.push(self.id(record).await);
        }
        let crew = Unconfirmable { session: session.into(), why: "it runs harness 9.9".into(), typed: TypedInto::Known };
        let closed = stopping(self.primitives.close_unconfirmed(NAMESPACE, &crew, &ids), stops).await;
        let finished = closed.map(|closed| closed.expect("closed")).is_some();
        // A store write already begun runs to its end.
        tokio::time::sleep(Duration::from_millis(1)).await;
        finished
    }

    /// The notices waiting for a person, and those they acknowledged.
    async fn notices(&self) -> (Vec<Notice>, Vec<Notice>) {
        let (mut open, mut acknowledged) = (Vec::new(), Vec::new());
        for inbox in self.primitives.person_inboxes(NAMESPACE).await.expect("person inboxes") {
            open.extend(self.primitives.pending_in(&inbox).expect("pending").iter().map(|(_, message)| Notice::of(message)));
            let settled = self.primitives.settled_since(&inbox, Timestamp(0)).expect("settled");
            acknowledged.extend(settled.iter().map(|(_, message)| Notice::of(message)));
        }
        (open, acknowledged)
    }
}

/// What `work` comes to; a daemon that stops at the `stops`th wait for the store leaves it there.
async fn stopping<T>(work: impl Future<Output = T>, stops: Option<usize>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut waits = 0;
    std::future::poll_fn(|context| match work.as_mut().poll(context) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending => {
            waits += 1;
            if stops.is_some_and(|stops| waits > stops) {
                return Poll::Ready(None);
            }
            Poll::Pending
        }
    })
    .await
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Notice {
    id: String,
    person: String,
    session: String,
    /// The records of the messages it names.
    names: Vec<String>,
    text: String,
}

impl Notice {
    fn of(message: &Resource<Message>) -> Self {
        let spec = message.spec();
        let MessageBody::Text(text) = spec.body.value() else { panic!("a notice is text") };
        let names = spec.references.iter().filter(|reference| !reference.subject);
        Self {
            id: message.name().to_owned(),
            person: spec.inbox.to_string(),
            session: spec.subject().expect("what it is about").address.name().to_owned(),
            names: names.map(|reference| reference.address.name().to_owned()).collect(),
            text: text.clone(),
        }
    }
}

/// More than the waits for the store of a close of three messages.
const STOPS: usize = 20;

struct Typed {
    record: String,
    session: &'static str,
    /// Who is to be told of it.
    told: Option<&'static str>,
    closed: bool,
}

/// Which messages failed, against `typed`, and that a person was told of each before it did.
async fn check(crew: &Crew, typed: &[Typed]) -> Vec<Notice> {
    let (open, acknowledged) = crew.notices().await;
    let one_each: BTreeSet<_> = open.iter().map(|notice| (&notice.person, &notice.session)).collect();
    assert_eq!(one_each.len(), open.len(), "a person has one notice of a session: {open:?}");
    let mut told = BTreeMap::new();
    for notice in open.iter().chain(&acknowledged) {
        assert!(!notice.names.is_empty(), "{notice:?}");
        assert!(notice.text.contains("9.9"), "it says why: {notice:?}");
        for record in &notice.names {
            assert!(notice.text.lines().any(|line| line.ends_with(&format!(": {record}"))), "{record} is listed: {notice:?}");
            assert_eq!(told.insert(record.clone(), notice.clone()), None, "{record} is told once");
        }
    }
    for Typed { record, session, told: person, closed } in typed {
        let notice = told.get(record);
        if let Some(notice) = notice {
            assert_eq!((Some(notice.person.as_str()), notice.session.as_str()), (*person, *session), "{record}");
        }
        let message = crew.message(record).await;
        match message.state() {
            MessageState::Dropped { reason: DropReason::Failed { detail }, .. } => {
                assert!(detail.contains(session) && detail.contains("9.9"), "{record} says why it failed: {detail}");
                assert_eq!(notice.is_some(), person.is_some(), "{record} failed, and a person is told unless flotilla sent it");
            }
            state => assert!(!closed, "{record} is closed: {state:?}"),
        }
    }
    open
}

// Behaviour: however messages from the operator, another person, a peer and flotilla itself reach two
// sessions of a crew and are closed, a person has one notice of a session, naming each of its
// messages that is theirs to send again: their own, or for the convoy's dispatcher, a crew's.
// flotilla's own are in none. None is told twice, across a restart or once a notice is acknowledged.
//
// Space: 1 to 12 steps over 2 sessions, 4 senders, then a close of each session; a close is of every open message of its session,
// none among them. A daemon that stops while closing is the next test's.
#[hegel::test]
fn a_person_has_one_notice_of_each_session_with_every_message_it_lost(tc: TestCase) {
    enum Step {
        Send(usize),
        Close,
        Restart,
        /// The session takes up a message after all.
        Withdraw,
        Acknowledge,
    }
    let index = |max: usize| gs::integers::<usize>().min_value(0).max_value(max);
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    let steps: Vec<(usize, Step)> = (0..count)
        .map(|_| {
            let step = match tc.draw(index(9)) {
                0..=4 => Step::Send(tc.draw(index(3))),
                5 | 6 => Step::Close,
                7 => Step::Restart,
                8 => Step::Withdraw,
                _ => Step::Acknowledge,
            };
            (tc.draw(index(1)), step)
        })
        .chain([(0, Step::Close), (1, Step::Close)])
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let mut crew = Crew::of("operator").await;
        let mut typed: Vec<Typed> = Vec::new();
        for (session, step) in steps {
            let session = SESSIONS[session];
            match step {
                Step::Send(sender) => {
                    let (sender, told) = [(OPERATOR, Some(OPERATOR)), (OWNER, Some(OWNER)), (PEER, Some(OPERATOR)), (NUDGE, None)][sender];
                    typed.push(Typed { record: crew.send(sender).await, session, told, closed: false });
                }
                Step::Close => {
                    let closing: Vec<_> = typed.iter_mut().filter(|message| message.session == session && !message.closed).collect();
                    let records: Vec<_> = closing.iter().map(|message| message.record.clone()).collect();
                    let before = crew.notices().await.0;
                    assert!(crew.close(session, &records, None).await);
                    closing.into_iter().for_each(|message| message.closed = true);
                    for notice in crew.notices().await.0.iter().filter(|notice| !before.contains(notice)) {
                        for record in &notice.names {
                            let state = crew.message(record).await.state().clone();
                            assert!(matches!(state.drop_reason(), Some(DropReason::Failed { .. })), "{record}: {state:?}");
                        }
                    }
                }
                Step::Restart => crew.restart(),
                Step::Withdraw => {
                    if let Some(at) = typed.iter().position(|message| message.session == session && !message.closed) {
                        let record = typed.remove(at).record;
                        crew.primitives.withdraw(NAMESPACE, &crew.receiver, &record, &crew.convoy).await.expect("withdrawn");
                    }
                }
                Step::Acknowledge => {
                    for notice in person_messages(&crew.primitives, NAMESPACE).await {
                        acknowledge(&crew.primitives, NAMESPACE, &notice).await;
                    }
                }
            }
            check(&crew, &typed).await;
        }
    });
}

// Behaviour: wherever a daemon stops while it closes a session's messages, each that it closed has
// been told of. After the restart the rest join its notice, with those that close later: but none
// that the notice's reader acknowledged by then, and none withdrawn by then.
#[tokio::test(start_paused = true)]
async fn a_daemon_that_stops_while_closing_loses_no_notice() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Meanwhile {
        Nothing,
        Acknowledged,
        Withdrawn,
    }
    let cases = [Meanwhile::Nothing, Meanwhile::Acknowledged, Meanwhile::Withdrawn];
    for (meanwhile, stops) in cases.into_iter().flat_map(|meanwhile| (0..STOPS).map(move |stops| (meanwhile, stops))) {
        let case = format!("stopped at wait {stops}, {meanwhile:?}");
        let mut crew = Crew::of("operator").await;
        let mut typed = Vec::new();
        for (sender, told) in [(OPERATOR, Some(OPERATOR)), (PEER, Some(OPERATOR)), (NUDGE, None), (OPERATOR, Some(OPERATOR))] {
            typed.push(Typed { record: crew.send(sender).await, session: SESSIONS[0], told, closed: false });
        }
        let records: Vec<_> = typed.iter().map(|message| message.record.clone()).collect();
        crew.close(SESSIONS[0], &records[..1], None).await;
        typed[0].closed = true;
        let finished = crew.close(SESSIONS[0], &records[1..], Some(stops)).await;
        assert!(finished || stops < STOPS - 1, "{case}: every wait is tried");
        let mut expected = vec![records[0].clone(), records[1].clone(), records[3].clone()];
        crew.restart();
        sweep(&crew.primitives, NAMESPACE, &mut Default::default()).await.expect("sweep");
        let told = check(&crew, &typed).await;
        match meanwhile {
            Meanwhile::Nothing => {}
            Meanwhile::Acknowledged => {
                for notice in person_messages(&crew.primitives, NAMESPACE).await {
                    acknowledge(&crew.primitives, NAMESPACE, &notice).await;
                }
                expected.retain(|record| !told.iter().any(|notice| notice.names.contains(record)));
            }
            Meanwhile::Withdrawn => {
                if *crew.message(&records[1]).await.state() == MessageState::Pending {
                    crew.primitives.withdraw(NAMESPACE, &crew.receiver, &records[1], &crew.convoy).await.expect("withdrawn");
                    typed.remove(1);
                    expected.remove(1);
                }
            }
        }
        let later = crew.send(OPERATOR).await;
        typed.push(Typed { record: later.clone(), session: SESSIONS[0], told: Some(OPERATOR), closed: false });
        expected.push(later);
        let rest: Vec<_> = typed.iter().filter(|message| !message.closed).map(|message| message.record.clone()).collect();
        for closing in rest.chunks(rest.len() - 1) {
            crew.close(SESSIONS[0], closing, None).await;
        }
        typed.iter_mut().for_each(|message| message.closed = true);
        let notices = check(&crew, &typed).await;
        let [notice] = notices.as_slice() else { panic!("{case}: one notice: {notices:?}") };
        assert_eq!(notice.names, expected, "{case}");
    }
}

// Behaviour: the person told of a crew's messages is who dispatched its convoy. The notice
// reads as a fault, stands apart from the crew's held delivery, from the same sender about the same
// crew, and is withdrawn as the convoy ends.
#[tokio::test(start_paused = true)]
async fn a_notice_is_the_dispatchers_until_its_convoy_ends() {
    let mut crew = Crew::of("alice").await;
    let lost = crew.send(PEER).await;
    let held = Fact::DeliveryHeld { session: SESSIONS[0].into(), convoy: crew.convoy.clone(), role: "coder".into() };
    let (sender, subject) = (held.sender(), held.subject());
    crew.primitives.raise(NAMESPACE, &Attention::new(held, "held", flotilla_resources::clock::now())).await.expect("raise");
    crew.close(SESSIONS[0], std::slice::from_ref(&lost), None).await;
    let open = crew.primitives.open(NAMESPACE, Some(sender), None).await.expect("open");
    assert_eq!(open.iter().map(|open| &open.subject).collect::<Vec<_>>(), [&subject], "delivery is still held, and nothing else is");
    crew.primitives.clear(NAMESPACE, sender, &subject).await.expect("clear");

    let (open, _) = crew.notices().await;
    let told: Vec<_> = open.iter().map(|notice| (notice.person.as_str(), notice.names.as_slice())).collect();
    assert_eq!(told, [(OWNER, [lost].as_slice())]);
    let table = InboxView::new(Arc::clone(&crew.primitives), NAMESPACE.to_owned(), Vec::new());
    let rows = waiting_on(table.as_ref(), PEOPLE).await.expect("rows");
    assert_eq!(rows.iter().map(|row| row["kind"].as_str()).collect::<Vec<_>>(), [Some("fault")]);

    let mut messages = Default::default();
    sweep(&crew.primitives, NAMESPACE, &mut messages).await.expect("sweep");
    assert_eq!(crew.notices().await.0, open, "it waits while the convoy runs");
    let convoy = crew.home.convoy(&crew.convoy).launch;
    crew.home.convoys.path().abandon(&convoy, "abandoned").await.expect("abandon");
    sweep(&crew.primitives, NAMESPACE, &mut messages).await.expect("sweep");
    assert_eq!(crew.notices().await.0, []);
}

// Behaviour: a convoy's end withdraws a message to its crew though what the crew is called can't be read,
// and, where a daemon stopped at any wait of that, though the next one reads it: its sender is told once.
#[tokio::test(start_paused = true)]
async fn an_ended_convoys_message_is_withdrawn_whatever_its_crew_is_called() {
    let mut stops = 0;
    loop {
        let mut crew = Crew::of("operator").await;
        let record = crew.send(OWNER).await;
        crew.home.convoys.path().abandon(&crew.home.convoy(&crew.convoy).launch, "abandoned").await.expect("abandon");
        for session in SESSIONS {
            crew.primitives.sessions().end(session, EndReason::Lost, Timestamp(2)).expect("ended");
        }
        crew.open();
        let mut messages = Default::default();
        let swept = stopping(sweep(&crew.primitives, NAMESPACE, &mut messages), Some(stops)).await;
        // A store write already begun runs to its end.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let finished = swept.map(|swept| swept.expect("sweep")).is_some();
        if !finished {
            crew.restart();
            sweep(&crew.primitives, NAMESPACE, &mut Default::default()).await.expect("sweep");
        }
        let state = crew.message(&record).await.state().clone();
        assert!(matches!(state, MessageState::Dropped { reason: DropReason::Withdrawn { .. }, .. }), "stopped at wait {stops}: {state:?}");
        let told = person_messages(&crew.primitives, NAMESPACE).await;
        assert_eq!(told.len(), 1, "stopped at wait {stops}: {told:?}");
        if finished {
            break;
        }
        stops += 1;
    }
    assert!(stops > 0, "it is stopped at a wait");
}
