//! What a host publishes for its crews, their Cleat daemons and Fearnought servers, reaches its
//! fleet's members alone, as its front door does (#5546), and follows a change to them without
//! closing the terminals and conversations of those who stay.

use std::{
    collections::BTreeSet,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

use flotilla_daemon_testkit::{daemon::TestDaemon, daemon::NAMESPACE, tender::TestTender};
use flotilla_dummy_fleet::catalog::{self, CrewMix};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{FleetDesignation, FleetDesignationSpec, FleetPerson, FLEET_DESIGNATION_NAME};
use tender_types::{api::Instance, Availability, BindingState, PublicationId};
use tokio::io::{copy, split};

use crate::{host_direct_kind, text};

/// A host of fleet `fleet` that runs crews itself, in terminals and as conversations. The Cleat
/// daemon its terminals name is a stand-in that echoes.
struct Home {
    daemon: TestDaemon,
    fleet: &'static str,
    instance: Instance,
}

impl Home {
    async fn start(dir: &Path, fleet: &'static str) -> Self {
        let root = dir.join(fleet);
        std::fs::create_dir_all(root.join("default")).expect("cleat's directory");
        // Stands in for the Cleat process at its socket.
        let cleat = tokio::net::UnixListener::bind(root.join("default/socket")).expect("cleat's socket");
        tokio::spawn(async move {
            while let Ok((stream, _)) = cleat.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = split(stream);
                    let _ = copy(&mut read, &mut write).await;
                });
            }
        });
        let daemon = TestDaemon::builder()
            .settings(&format!("host_name = \"{fleet}-host\"\nfleet = \"{fleet}\"\n"))
            .terminal(&format!("runtime_root = \"{}\"", root.display()))
            .host_direct(true)
            .fearnought(true)
            .tender(true)
            .start()
            .await;
        let instance = daemon.account_tender().identity().await;
        Self { daemon, fleet, instance }
    }

    fn tender(&self) -> &TestTender {
        self.daemon.account_tender()
    }

    /// Lists `people` in the fleet's designation, beside this home.
    async fn list(&self, people: &[(&str, &Instance)]) {
        let designation = FleetDesignationSpec {
            fleet: Some(self.fleet.into()),
            project: catalog::FLEET_PROJECT.into(),
            image_cache: None,
            homes: vec![self.instance.fingerprint.0.clone()],
            people: people
                .iter()
                .map(|(name, instance)| FleetPerson { name: (*name).to_owned(), instances: vec![instance.fingerprint.0.clone()] })
                .collect(),
            ..Default::default()
        };
        self.daemon.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
    }

    /// Starts a convoy whose coder is chosen as `choice`; the publication
    /// that opens it, as the row of its terminal or conversation names it.
    async fn crew(&self, name: &str, choice: &str) -> PublicationId {
        let kind = host_direct_kind(&self.daemon).await;
        let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), &kind);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.agent_overrides = vec![choice.parse().expect("the dummy harness declares it")];
        let started = self.daemon.execute(start).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "refused: {started:?}");
        let convoy = self.daemon.convoy_of(name).launch.name;
        let scope = format!("vessel/{}-", convoy.split('#').next().expect("a name"));
        let table = if choice.ends_with("feeder") { "process" } else { "terminal_session" };
        let row = self
            .daemon
            .wait_row("the coder running", table, "", |row| text(row, "scope").starts_with(&scope) && text(row, "state") == "Realised")
            .await;
        PublicationId::new(text(&row, "scope"), text(&row, "name"))
    }

    /// This home's Cleat and Agent View publications that are live.
    async fn published(&self) -> BTreeSet<PublicationId> {
        let listed = self.daemon.publications().await.into_iter().map(|entry| entry.publication);
        listed
            .filter(|publication| ["cleat", "agent-view"].contains(&publication.label.0.as_str()))
            .filter(|publication| publication.availability != Availability::Withdrawn)
            .map(|publication| publication.id)
            .collect()
    }
}

fn available(state: Option<&BindingState>) -> bool {
    matches!(state, Some(BindingState::Available { .. }))
}

fn gone(state: Option<&BindingState>) -> bool {
    !available(state)
}

/// A connection a person holds open through their Binding, used in real time.
struct Open(Option<UnixStream>);

impl Open {
    async fn at(binding: &Path) -> Self {
        let stream = UnixStream::connect(binding).expect("connect through the Binding");
        stream.set_read_timeout(Some(Duration::from_secs(20))).expect("a bound");
        Self(Some(stream))
    }

    async fn using<T: Send + 'static>(&mut self, work: impl FnOnce(&mut UnixStream) -> T + Send + 'static) -> T {
        let mut stream = self.0.take().expect("open");
        let (stream, done) = tokio::task::spawn_blocking(move || {
            let done = work(&mut stream);
            (stream, done)
        })
        .await
        .expect("used");
        self.0 = Some(stream);
        done
    }

    /// The terminal answers what is typed.
    async fn types(&mut self) {
        let echoed = self.using(|stream| {
            stream.write_all(b"ls\n")?;
            let mut echo = [0; 3];
            stream.read_exact(&mut echo).map(|()| echo)
        });
        assert_eq!(&echoed.await.expect("the terminal is open"), b"ls\n");
    }

    /// The conversation server answers a request on this same connection.
    async fn reads(&mut self) {
        let head = self.using(|stream| {
            stream.write_all(b"GET /threads HTTP/1.1\r\nHost: fearnought\r\n\r\n")?;
            let (mut head, mut byte) = (Vec::new(), [0]);
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte)?;
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).expect("a length").parse().expect("a number");
            stream.read_exact(&mut vec![0; length]).map(|()| head)
        });
        let head = head.await.expect("the conversation is open");
        assert!(head.starts_with("http/1.1 200"), "{head}");
    }

    /// The far end has closed it, or does.
    async fn closes(&mut self) {
        let read = self.using(|stream| stream.read(&mut [0])).await;
        assert!(
            matches!(&read, Ok(0)) || read.as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset),
            "{read:?}"
        );
    }
}

struct Instances {
    people: Vec<TestTender>,
    _dir: tempfile::TempDir,
    dir: PathBuf,
}

/// `count` people's instances, each with a Tender of its own.
fn people(count: usize) -> Instances {
    let dir = tempfile::tempdir_in("/tmp").expect("instances' directory");
    let people = (0..count).map(|person| TestTender::start(&dir.path().join(format!("p{person}")))).collect();
    Instances { people, dir: dir.path().to_owned(), _dir: dir }
}

/// Each Tender trusts every other: only the audience of a publication keeps anybody out.
async fn trust_all(tenders: &[&TestTender]) {
    for (one, at) in tenders.iter().enumerate() {
        for (other, to) in tenders.iter().enumerate().filter(|(other, _)| *other != one) {
            at.trust(&to.identity().await, &format!("t{other}")).await;
        }
    }
}

// Two fleets of one home and one person each, whose Tenders all trust each other. Each person
// lists and opens their own fleet's crew terminals and conversations. The other fleet's person and
// home are listed neither, and are refused both by name at the publishing Tender.
#[tokio::test(start_paused = true)]
async fn each_fleets_terminals_and_conversations_reach_its_own_members_alone() {
    let Instances { people, _dir, dir } = people(2);
    let (a, b) = (Home::start(&dir, "a").await, Home::start(&dir, "b").await);
    trust_all(&[a.tender(), b.tender(), &people[0], &people[1]]).await;
    let mut fleets = Vec::new();
    for (home, person) in [(&a, &people[0]), (&b, &people[1])] {
        home.list(&[("person", &person.identity().await)]).await;
        let terminals = home.crew("typed", "coding=dummy").await;
        let conversations = home.crew("fed", "coding=dummy:feeder").await;
        Open::at(&person.until_bound(&terminals, available).await).await.types().await;
        Open::at(&person.until_bound(&conversations, available).await).await.reads().await;
        fleets.push([terminals, conversations]);
    }
    for (home, own, others) in [(&a, 0, [&people[1], b.tender()]), (&b, 1, [&people[0], a.tender()])] {
        let own_list = people[own].listed_by(&home.instance).await;
        for id in &fleets[own] {
            assert!(own_list.contains(id), "{id} is listed to its fleet's person: {own_list:?}");
            for other in others {
                assert!(!other.listed_by(&home.instance).await.contains(id), "{id} is listed outside its fleet");
                assert_eq!(other.open_at(&home.instance, id).await, Err(tender::Error::Denied), "{id}");
                assert!(!other.bindings().await.iter().any(|binding| binding.publication == *id), "{id} is bound outside its fleet");
            }
        }
    }
}

// A person's open terminal and conversation stay open while another person is added, and is let
// in without a restart; while that one is taken out, whose own close at once and who is then
// refused; and while flotillad restarts under a Tender that stays up. While the fleet lists
// nobody, neither is published.
#[tokio::test(start_paused = true)]
async fn what_a_member_has_open_outlives_other_members_and_a_flotillad_restart() {
    let Instances { people, _dir, dir } = people(2);
    let [ada, ben] = &people[..] else { unreachable!("two people") };
    let mut home = Home::start(&dir, "a").await;
    trust_all(&[home.tender(), ada, ben]).await;
    let (ada_instance, ben_instance) = (ada.identity().await, ben.identity().await);
    home.list(&[("ada", &ada_instance)]).await;
    let terminals = home.crew("typed", "coding=dummy").await;
    let conversations = home.crew("fed", "coding=dummy:feeder").await;
    let mut typing = Open::at(&ada.until_bound(&terminals, available).await).await;
    let mut talking = Open::at(&ada.until_bound(&conversations, available).await).await;
    typing.types().await;
    talking.reads().await;

    assert_eq!(ben.open_at(&home.instance, &terminals).await, Err(tender::Error::Denied), "not listed yet");
    home.list(&[("ada", &ada_instance), ("ben", &ben_instance)]).await;
    let mut bens = Open::at(&ben.until_bound(&terminals, available).await).await;
    let mut bens_talk = Open::at(&ben.until_bound(&conversations, available).await).await;
    bens.types().await;
    bens_talk.reads().await;
    typing.types().await;
    talking.reads().await;

    home.list(&[("ada", &ada_instance)]).await;
    bens.closes().await;
    bens_talk.closes().await;
    for id in [&terminals, &conversations] {
        assert_eq!(ben.open_at(&home.instance, id).await, Err(tender::Error::Denied), "{id}");
        ben.until_bound(id, gone).await;
    }
    typing.types().await;
    talking.reads().await;

    home.daemon = home.daemon.restart().await;
    // A crew of the new flotillad is published by a pass over every publication here.
    let later = home.crew("later", "coding=dummy").await;
    ada.until_bound(&later, available).await;
    typing.types().await;
    talking.reads().await;
    assert_eq!(home.published().await, BTreeSet::from([terminals.clone(), conversations.clone(), later]));

    let delete = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "FleetDesignation".into(),
        name: FLEET_DESIGNATION_NAME.into(),
        replica_origin: None,
    };
    let deleted = home.daemon.execute(delete).await;
    assert!(!matches!(deleted, CommandValue::Error { .. }), "delete the designation: {deleted:?}");
    typing.closes().await;
    talking.closes().await;
    ada.until_bound(&terminals, gone).await;
    ada.until_bound(&conversations, gone).await;
}
