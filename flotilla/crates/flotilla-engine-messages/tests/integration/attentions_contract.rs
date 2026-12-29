//! The Attentions contract, run against the engine: raise is idempotent per
//! sender and subject, a changed reason replaces the open one, clear withdraws it, a person's
//! acknowledgement settles it and answers its episode, and open for a subject sees only the open
//! ones about it or under it.

use std::{collections::BTreeMap, time::Duration};

use chrono::{DateTime, Utc};

use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_engine_messages_testkit::{acknowledge, person_messages};
use flotilla_engine_store::stream::Service;
use flotilla_inbox::InboxBackend;
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact, Reclaiming, Sender, Subject},
    ConvoyEnsure, ConvoySpec,
};
use flotilla_state_machines::{
    machines::message::{Deliver, Message},
    Resource, Transport,
};
use flotilla_store::kind_ports::ApplyMeta;
use futures::{stream::BoxStream, StreamExt};
use hegel::{generators as gs, TestCase};
use serde_json::json;

const NAMESPACE: &str = "flotilla";

fn spec<R: flotilla_resources::Resource>(spec: serde_json::Value) -> R::Spec {
    serde_json::from_value(spec).expect("spec")
}

/// A home whose fleet is designated, with the standing role `gui` declared and, when `admit`, the
/// launch of `demo` every fact is about admitted, its work launched here, where a credential
/// refresh reads its vessel. Returns the home and that launch.
async fn home(name: &str, admit: bool) -> (EngineHome, Option<String>) {
    let home = EngineHome::open_in(name, NAMESPACE);
    flotilla_engine_messages_testkit::designate_fleet(home.reads(), NAMESPACE).await;
    home.keyed::<ConvoyEnsure>()
        .apply(
            NAMESPACE,
            ApplyMeta::named("standing-gui"),
            spec::<ConvoyEnsure>(json!({"project_ref": NAMESPACE, "role": "gui", "repositories": []})),
        )
        .await
        .expect("ensure");
    if !admit {
        return (home, None);
    }
    let launch = home
        .admit("demo", ConvoySpec::builder().workflow_ref("w".into()).project_ref(NAMESPACE.into()).build(), single_agent("coder"))
        .await;
    home.engine.engine.vessels.request(&launch, "work", name);
    (home, Some(launch))
}

/// The engine under the contract, the launch every fact is about, and how a person acknowledges
/// an attention there.
struct Engine {
    home: EngineHome,
    /// The launch every fact is about.
    demo: String,
}

impl Engine {
    async fn open() -> Self {
        let (home, demo) = home("home-a", true).await;
        Engine { home, demo: demo.expect("the launch") }
    }

    fn attentions(&self) -> &dyn Attentions {
        self.home.messages.primitives().as_ref()
    }

    /// The attention messages about `fact` that wait for the person.
    async fn open_about(&self, fact: &Fact) -> Vec<Resource<Message>> {
        let sender = format!("fleet:lab/role:{}", fact.sender().role());
        let suffix = subject_suffix(&fact.subject()).replace('#', "%23");
        let mut pending = person_messages(self.home.messages.primitives(), NAMESPACE).await;
        pending.retain(|message| {
            let about = &message.spec().subject().expect("subject").address;
            message.spec().sender.as_str() == sender && about.as_str().ends_with(&suffix)
        });
        pending
    }

    async fn acknowledge(&self, fact: &Fact) {
        for message in self.open_about(fact).await {
            acknowledge(self.home.messages.primitives(), NAMESPACE, &message).await;
        }
    }

    /// Clears `fact`'s attention as a person's acknowledgement of it, its receipt already taken, is
    /// written.
    async fn clear_as_acknowledged(&self, fact: &Fact) {
        let primitives = self.home.messages.primitives();
        let person = primitives.register_person(flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now())).await;
        let person = person.expect("the person");
        let open = self.open_about(fact).await;
        for message in &open {
            primitives.inbox().receive(&person, message.name(), Transport::Turn).await.expect("the person's receipt");
        }
        let acknowledged = async {
            for message in &open {
                let taken = Deliver { receiver: person.clone(), transport: Transport::Turn };
                primitives.inbox().deliver(message.name(), taken).await.expect("the acknowledgement, written first");
            }
        };
        let subject = fact.subject();
        let ((), cleared) = tokio::join!(acknowledged, self.attentions().clear(NAMESPACE, fact.sender(), &subject));
        cleared.expect("cleared, whichever ended it");
    }

    /// How many records the engine stores, open or not.
    async fn stored(&self) -> usize {
        let primitives = self.home.messages.primitives();
        let mut stored = 0;
        for inbox in primitives.person_inboxes(NAMESPACE).await.expect("person inboxes") {
            stored += primitives.inbox_messages(&inbox).expect("messages").len();
        }
        stored
    }
}

fn subject_suffix(subject: &Subject) -> String {
    match subject {
        Subject::Convoy { convoy } => format!("convoy:{convoy}"),
        Subject::StandingRole { project, role } => format!("project:{project}/role:{role}"),
        Subject::Vessel { convoy, vessel } => format!("convoy:{convoy}/vessel:{vessel}"),
        Subject::ConvoyRole { convoy, role } => format!("convoy:{convoy}/role:{role}"),
        Subject::Checkout { host, checkout } => format!("host:{host}/checkout:{checkout}"),
        Subject::Host { host } => format!("host:{host}"),
    }
}

/// Every fact one writer raises, each from its sender about its subject; two share the convoy.
fn attention(demo: &str, fact: usize, reason: &str, began_at: DateTime<Utc>) -> Attention {
    let convoy = || demo.to_owned();
    match fact {
        0 => Attention::new(Fact::Hold { ensure: "standing-gui".into(), convoy: convoy() }, reason, began_at),
        1 => Attention::new(Fact::ReclaimRefused { convoy: convoy(), what: Reclaiming::Convoy }, reason, began_at),
        2 => Attention::new(
            Fact::Drift { ensure: "standing-gui".into(), project: NAMESPACE.into(), role: "gui".into(), convoy: convoy() },
            reason,
            began_at,
        ),
        // The second reason adds a credential, so the first drops one.
        3 => {
            let credentials: &[&str] = if reason == "still held" { &["github", "gitlab"] } else { &["github"] };
            Attention::credential_refresh(
                demo,
                "work",
                credentials.iter().map(|credential| (credential.to_string(), reason.to_owned())).collect(),
                began_at,
            )
        }
        4 => Attention::new(Fact::DeliveryHeld { session: "session-1".into(), convoy: convoy(), role: "coder".into() }, reason, began_at),
        // The same seat as the held delivery, from another sender (#5046).
        6 => Attention::new(Fact::AccountLimit { convoy: convoy(), role: "coder".into() }, reason, began_at),
        7 => Attention::new(Fact::AgentUnreachable { convoy: convoy(), vessel: "work".into() }, reason, began_at),
        // About a host, and no convoy: the same sender as the silent agent's.
        8 => Attention::new(Fact::ConversationsUnsaved { host: "home-a".into() }, reason, began_at),
        // The same seat again, from the sender of the two before.
        9 => Attention::new(Fact::ConversationEndLost { convoy: convoy(), role: "coder".into() }, reason, began_at),
        // About a checkout at its host: told through the convoy, but not a record under it.
        _ => Attention::new(
            Fact::ReclaimRefused { convoy: convoy(), what: Reclaiming::Checkout { host: "home-a".into(), checkout: "demo-work".into() } },
            reason,
            began_at,
        ),
    }
}

fn key(demo: &str, fact: usize) -> (Sender, Subject) {
    let fact = attention(demo, fact, "", DateTime::UNIX_EPOCH).fact;
    (fact.sender(), fact.subject())
}

/// An episode's start, on a later microsecond than anything before it, as the stores keep time.
async fn episode_start() -> DateTime<Utc> {
    tokio::time::sleep(Duration::from_millis(1)).await;
    flotilla_resources::clock::now()
}

const FACTS: usize = 10;

#[derive(Debug, Clone, Copy)]
enum Step {
    Raise {
        fact: usize,
        reason: usize,
    },
    Clear {
        fact: usize,
    },
    Acknowledge {
        fact: usize,
    },
    /// Its writer clears it as a person acknowledges it.
    ClearAsAcknowledged {
        fact: usize,
    },
}

/// One fact's episode, as its writer knows it.
#[derive(Clone, Copy)]
struct Episode {
    began_at: DateTime<Utc>,
    ended: bool,
}

/// What a person sees, per sender and subject: the open reason, and what a person answered.
#[derive(Default, Clone)]
struct Model {
    open: BTreeMap<(Sender, Subject), String>,
    episodes: BTreeMap<(Sender, Subject), Episode>,
    /// The episode a person answered, and the reason they acknowledged.
    answered: BTreeMap<(Sender, Subject), (DateTime<Utc>, String)>,
    /// When each open attention was first seen raised; a repeated raise keeps it.
    raised_at: BTreeMap<(Sender, Subject), DateTime<Utc>>,
}

impl Model {
    /// The episode a raise belongs to: the current one, or a new one once the last ended.
    async fn episode(&mut self, key: &(Sender, Subject)) -> DateTime<Utc> {
        match self.episodes.get(key) {
            Some(episode) if !episode.ended => episode.began_at,
            _ => {
                let began_at = episode_start().await;
                self.episodes.insert(key.clone(), Episode { began_at, ended: false });
                began_at
            }
        }
    }

    fn end(&mut self, key: &(Sender, Subject)) {
        self.open.remove(key);
        self.raised_at.remove(key);
        if let Some(episode) = self.episodes.get_mut(key) {
            episode.ended = true;
        }
    }
}

async fn check(engine: &Engine, model: &mut Model, after: &[Step]) {
    let demo = engine.demo.clone();
    let attentions = engine.attentions();
    let seen = |open: Vec<flotilla_resources::attentions::OpenAttention>| {
        open.into_iter().map(|open| ((open.sender, open.subject), open.reason)).collect::<BTreeMap<_, _>>()
    };
    let open = attentions.open(NAMESPACE, None, None).await.expect("open");
    for attention in &open {
        let key = (attention.sender, attention.subject.clone());
        let first = *model.raised_at.entry(key.clone()).or_insert(attention.raised_at);
        assert_eq!(attention.raised_at, first, "{key:?} was raised again after {after:?}");
    }
    let all = seen(open);
    assert_eq!(all, model.open, "every open attention after {after:?}");
    let convoy = Subject::convoy(&demo);
    let under = seen(attentions.open(NAMESPACE, None, Some(&convoy)).await.expect("open"));
    let expected: BTreeMap<_, _> =
        model.open.iter().filter(|((_, subject), _)| subject.within(&convoy)).map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(under, expected, "open about the convoy after {after:?}");
    let vessel = Subject::Vessel { convoy: demo.clone(), vessel: "work".into() };
    let about_vessel = seen(attentions.open(NAMESPACE, None, Some(&vessel)).await.expect("open"));
    let expected: BTreeMap<_, _> =
        model.open.iter().filter(|((_, subject), _)| *subject == vessel).map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(about_vessel, expected, "open about the vessel after {after:?}");
    let standing = seen(attentions.open(NAMESPACE, Some(Sender::Standing), None).await.expect("open"));
    let expected: BTreeMap<_, _> =
        model.open.iter().filter(|((sender, _), _)| *sender == Sender::Standing).map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(standing, expected, "open from standing after {after:?}");
    // A writer asks about its live episode; an ended one is never raised again.
    for (key, episode) in model.episodes.iter().filter(|(_, episode)| !episode.ended) {
        let acknowledged = attentions.acknowledged(NAMESPACE, key.0, &key.1, episode.began_at).await.expect("acknowledged");
        let answered = model.answered.get(key).filter(|(began_at, _)| *began_at == episode.began_at).map(|(_, reason)| reason.clone());
        assert_eq!(acknowledged, answered, "{key:?} acknowledged after {after:?}");
    }
}

// Behaviour: any sequence of raises, clears and acknowledgements of every fact, and of clears that
// meet an acknowledgement on its way, leaves the engine's open attentions and answered episodes as
// the model's; a clear whose attention ends first is no error (#5298). The case count is the
// profile's.
#[hegel::test]
fn the_engine_keeps_the_attentions_contract(tc: TestCase) {
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
    let steps: Vec<Step> = (0..count)
        .map(|_| {
            let fact = tc.draw(gs::integers::<usize>().min_value(0).max_value(FACTS - 1));
            match tc.draw(gs::integers::<u8>().min_value(0).max_value(6)) {
                0..=2 => Step::Raise { fact, reason: tc.draw(gs::integers::<usize>().min_value(0).max_value(1)) },
                3 => Step::Clear { fact },
                4 => Step::ClearAsAcknowledged { fact },
                _ => Step::Acknowledge { fact },
            }
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let engine = Engine::open().await;
        let demo = engine.demo.clone();
        let mut model = Model::default();
        for (index, step) in steps.iter().enumerate() {
            match *step {
                Step::Raise { fact, reason } => {
                    let key = key(&demo, fact);
                    let began_at = model.episode(&key).await;
                    let attention = attention(&demo, fact, ["held", "still held"][reason], began_at);
                    engine.attentions().raise(NAMESPACE, &attention).await.expect("raise");
                    // An acknowledgement answers every raise of its episode.
                    if model.answered.get(&key).is_none_or(|(answered, _)| *answered != began_at)
                        && model.open.insert(key.clone(), attention.reason.clone()).is_none_or(|before| before != attention.reason)
                    {
                        model.raised_at.remove(&key);
                    }
                }
                Step::Clear { fact } => {
                    let key = key(&demo, fact);
                    engine.attentions().clear(NAMESPACE, key.0, &key.1).await.expect("clear");
                    model.end(&key);
                }
                Step::ClearAsAcknowledged { fact } => {
                    engine.clear_as_acknowledged(&attention(&demo, fact, "", DateTime::UNIX_EPOCH).fact).await;
                    model.end(&key(&demo, fact));
                }
                Step::Acknowledge { fact } => {
                    let key = key(&demo, fact);
                    engine.acknowledge(&attention(&demo, fact, "", DateTime::UNIX_EPOCH).fact).await;
                    if let Some(reason) = model.open.remove(&key) {
                        model.raised_at.remove(&key);
                        model.answered.insert(key.clone(), (model.episodes[&key].began_at, reason));
                    }
                }
            }
            check(&engine, &mut model, &steps[..=index]).await;
        }
    });
}

// Behaviour: a stall told of as its convoy ends, whatever its teller last read, is never a message:
// the person's inbox holds none, not even one withdrawn.
#[tokio::test(start_paused = true)]
async fn a_stall_of_a_convoy_that_ended_is_never_sent() {
    let engine = Engine::open().await;
    let stall = Fact::Stalled { convoy: engine.demo.clone(), role: Some("coder".into()), person: None };
    let stall = Attention::new(stall, "stopped", episode_start().await);
    let launch = engine.home.convoy(&engine.demo).launch;
    let before = engine.stored().await;
    engine.home.convoys.path().abandon(&launch, "operator", "abandoned").await.expect("abandoned");
    engine.attentions().raise(NAMESPACE, &stall).await.expect("nothing to tell is no error");
    assert_eq!(engine.stored().await, before, "no message is stored");
}

// Behaviour: an acknowledgement answers its episode's raises, a clear leaves it as it is, and the
// next episode is told again.
#[tokio::test(start_paused = true)]
async fn the_engine_answers_an_episode_once() {
    let engine = Engine::open().await;
    let demo = engine.demo.clone();
    let attentions = engine.attentions();
    let first = episode_start().await;
    let hold = attention(&demo, 0, "held", first);
    let (sender, subject) = (hold.fact.sender(), hold.fact.subject());
    let open = || async { attentions.open(NAMESPACE, Some(sender), Some(&subject)).await.expect("open") };
    attentions.raise(NAMESPACE, &hold).await.expect("raise");
    engine.acknowledge(&hold.fact).await;
    attentions.raise(NAMESPACE, &hold).await.expect("raise again");
    attentions.raise(NAMESPACE, &attention(&demo, 0, "still held", first)).await.expect("raise for another reason");
    assert!(open().await.is_empty(), "the acknowledgement answers every raise of its episode");
    assert_eq!(attentions.acknowledged(NAMESPACE, sender, &subject, first).await.expect("acknowledged").as_deref(), Some("held"));
    let stored = engine.stored().await;
    attentions.clear(NAMESPACE, sender, &subject).await.expect("clear");
    assert_eq!(engine.stored().await, stored, "clearing an acknowledged attention writes nothing");
    let second = episode_start().await;
    assert_eq!(attentions.acknowledged(NAMESPACE, sender, &subject, second).await.expect("acknowledged"), None);
    attentions.raise(NAMESPACE, &attention(&demo, 0, "held", second)).await.expect("raise a new episode");
    assert_eq!(open().await.len(), 1, "a new episode is told again");
    attentions.clear(NAMESPACE, sender, &subject).await.expect("clear");
    assert!(open().await.is_empty(), "clearing withdraws the open one");
}

/// One round of `from`'s stream applied at `to`, as a follower does.
fn follow(from: &Service, from_home: &str, to: &Service, cursor: &mut Option<u64>) {
    let mut frames = Vec::new();
    let next = from
        .serve(*cursor, flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now()), |frame| {
            frames.push(frame.to_vec());
            Ok(())
        })
        .expect("serve");
    to.with_store(|store| {
        flotilla_engine_store::stream::Follower::new(store).receive(from_home, |sink| {
            for frame in &frames {
                sink(frame)?;
            }
            Ok(())
        })
    })
    .expect("follow");
    flotilla_engine_store::views::Views::of(&to.store()).and_then(|views| views.bring_up(from_home)).expect("views");
    *cursor = Some(next);
}

/// The next tick on `signal`: the change stream reads the log on its own task after a commit.
async fn next_signal(signal: &mut BoxStream<'static, ()>, what: &str) {
    tokio::time::timeout(Duration::from_secs(10), signal.next())
        .await
        .unwrap_or_else(|_| panic!("{what}"))
        .expect("the change stream ended");
}

// Behaviour: an attention raised at one home, and its acknowledgement there, reach another home's
// readers with the replicated entries: the signal fires when Messages are applied, with no local
// write. That another kind's entries do not tick is engine-store watch.rs's
// a_pass_over_another_kinds_entries_does_not_tick, which drives the pass by hand.
#[tokio::test(start_paused = true)]
async fn another_homes_attentions_signal_their_readers_when_they_arrive() {
    let ((home_a, demo), (home_b, _)) = (home("home-a", true).await, home("home-b", false).await);
    let demo = demo.expect("the launch");
    let (a_store, a) = (home_a.service(), home_a.messages.primitives());
    let (b_store, b) = (home_b.service(), home_b.messages.primitives());
    let mut cursor = None;
    follow(a_store, "home-a", b_store, &mut cursor);
    let mut signal = b.changes().expect("the engine signals its readers");
    a.register_person(flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now())).await.expect("a person at home a");
    follow(a_store, "home-a", b_store, &mut cursor);
    let hold = attention(&demo, 0, "held", episode_start().await);
    let (sender, subject) = (hold.fact.sender(), hold.fact.subject());
    a.raise(NAMESPACE, &hold).await.expect("raise at home a");
    follow(a_store, "home-a", b_store, &mut cursor);
    next_signal(&mut signal, "applying home a's entries signals home b's readers").await;
    let seen = b.open(NAMESPACE, Some(sender), Some(&subject)).await.expect("open at home b");
    assert_eq!(seen.len(), 1, "home b reads home a's hold");

    acknowledge(a, NAMESPACE, person_messages(a, NAMESPACE).await.first().expect("the hold")).await;
    follow(a_store, "home-a", b_store, &mut cursor);
    next_signal(&mut signal, "the acknowledgement's entries signal home b's readers").await;
    assert!(b.open(NAMESPACE, Some(sender), Some(&subject)).await.expect("open at home b").is_empty());
    assert!(b.acknowledged(NAMESPACE, sender, &subject, hold.began_at).await.expect("acknowledged at home b").is_some());
}
