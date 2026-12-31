//! A crew's submission of a pull request that is already followed is judged on what GitHub holds
//! once it is made. GitHub and the event relay are stand-ins, and the crew submits with its own
//! verb, through its vessel.
use std::time::Duration;

use flotilla_dummy_fleet::{catalog::CrewMix, CrewScript, SCRIPT_LINE_PREFIX};
use flotilla_protocol::CommandValue;
use flotilla_resources::{convoy_reads::ConvoyRead, promises::PromiseState, single_agent_workflow_spec, CrewSource, WorkflowTemplate};
use futures::{SinkExt, StreamExt};
use rigging_relay_protocol::{Delivery, StreamFrame};
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    crew_away_from_home::{convoy_address, crew_on, Crew},
    github_readers::{HostGh, Projects, Relay, HOSTED},
};

const CHECKS_RULE: &str = "checks-settled";
/// Well short of the 90 seconds between two regular reads.
const SECONDS: Duration = Duration::from_secs(15);

/// Nothing listens here.
const NO_RELAY: &str = "http://127.0.0.1:1";

/// An event relay that delivers what it is told to.
struct EventRelay {
    endpoint: String,
    deliveries: mpsc::UnboundedSender<Delivery>,
    acknowledged: mpsc::UnboundedReceiver<()>,
}

impl EventRelay {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the relay");
        let endpoint = format!("http://{}", listener.local_addr().expect("the relay's address"));
        let (deliveries, mut told) = mpsc::unbounded_channel::<Delivery>();
        let (acknowledge, acknowledged) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.expect("a consumer");
                let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { continue };
                loop {
                    tokio::select! {
                        delivery = told.recv() => {
                            let Some(delivery) = delivery else { return };
                            let frame = serde_json::to_string(&StreamFrame::Delivery(delivery)).expect("a frame");
                            socket.send(Message::Text(frame.into())).await.expect("delivered");
                        }
                        message = socket.next() => match message {
                            Some(Ok(Message::Text(_))) => acknowledge.send(()).expect("the test runs"),
                            Some(Ok(_)) => {}
                            _ => break,
                        }
                    }
                }
            }
        });
        Self { endpoint, deliveries, acknowledged }
    }

    /// Delivers an event about the checks of pull request 7 and returns once the daemon has it.
    async fn deliver(&mut self) {
        let delivery = Delivery {
            cursor: 1,
            source: "github".into(),
            event: "check_run".into(),
            delivery_id: "one".into(),
            received_at: "2026-12-01T00:00:00Z".into(),
            subjects: vec![format!("cr/github.com/{HOSTED}/7")],
            fields: Default::default(),
            body: None,
        };
        self.deliveries.send(delivery).expect("the relay runs");
        self.acknowledged.recv().await.expect("the event taken");
    }
}

/// A convoy whose crew works on pull request 7, followed and last read with its checks failed.
struct Shepherding {
    projects: Projects,
    convoy: String,
    crew: Crew,
}

impl Shepherding {
    async fn start(relay: &str) -> Self {
        let projects = Projects::start_with_events_from(relay, true, Relay::Mints, HostGh::Answers).await;
        projects.world.end_checks(true);
        projects.default_branch(HOSTED).await;
        let mut workflow = CrewMix::Coder.workflow(1);
        // The coder only waits: the test acts as it.
        let CrewSource::Agent { prompt, .. } = &mut workflow.roles[0].source else { panic!("a dummy agent") };
        *prompt = Some(format!("Dummy crew `coder`.\n{SCRIPT_LINE_PREFIX} {}", CrewScript::Supervisor.render()));
        let mut rule = single_agent_workflow_spec().turn_delivery.shift_remove(CHECKS_RULE).expect("the stock rule");
        rule.to.vessel = "coder".into();
        workflow.turn_delivery.insert(CHECKS_RULE.into(), rule);
        projects.daemon.apply::<WorkflowTemplate>("waiting-coder", workflow).await;
        let started = projects.convoy_of("waiting-coder", "shepherd", "hosted", Some("7")).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = projects.daemon.wait_convoy("its red checks judged", |convoy| judged(convoy, "@fail")).await.launch.name;
        let crew = crew_on(&projects.daemon, &convoy, "coder").await;
        Self { projects, convoy, crew }
    }

    async fn submit(&self) {
        let reference = format!("https://github.com/{HOSTED}/pull/7");
        self.crew.done("convoy.submit", &convoy_address(&self.convoy), json!({ "kind": "pr", "reference": reference })).await;
    }

    fn read(&self) -> ConvoyRead {
        self.projects.daemon.convoy(&self.convoy).expect("the convoy")
    }

    /// The checks pass and nothing says so; `unnoticed` later the crew submits, and its promise is
    /// judged on them.
    async fn judged_on_what_it_submitted(&self, unnoticed: Duration) {
        // Past the reads made as the convoy started.
        tokio::time::sleep(Duration::from_secs(20)).await;
        self.projects.world.end_checks(false);
        tokio::time::sleep(unnoticed).await;
        assert!(!judged(&self.read(), "@pass"), "a regular read had noticed them");
        self.submit().await;
        let submitted = |convoy: &ConvoyRead| convoy.promises().any(|promise| promise.state == PromiseState::Submitted);
        assert!(submitted(&self.read()));
        tokio::time::sleep(SECONDS).await;
        assert!(judged(&self.read(), "@pass"), "judged on checks read before it: {:?}", self.read().notes.turn_deliveries);
    }
}

/// Whether the stock checks rule judged `convoy`'s pull request with its checks as `settled`.
fn judged(convoy: &ConvoyRead, settled: &str) -> bool {
    let judged = convoy.notes.turn_deliveries.get(CHECKS_RULE);
    judged.is_some_and(|judged| judged.episodes.iter().any(|episode| episode.subject_revision.contains(settled)))
}

// Behaviour: with no relay, a followed pull request whose checks turned green since it was last
// read is judged on the green checks within seconds of its submission.
#[tokio::test(start_paused = true)]
async fn a_submitted_pull_request_is_judged_on_its_checks_as_they_are() {
    Shepherding::start(NO_RELAY).await.judged_on_what_it_submitted(Duration::ZERO).await;
}

// Behaviour: the same where the repository's events arrive, so it is read every 15 minutes, and the
// event of the green checks was lost.
#[tokio::test(start_paused = true)]
async fn a_submitted_pull_request_whose_event_was_lost_is_judged_on_its_checks_as_they_are() {
    let mut relay = EventRelay::start().await;
    let shepherding = Shepherding::start(&relay.endpoint).await;
    relay.deliver().await;
    // The regular check that was due before the event is still made; the next is 15 minutes later.
    tokio::time::sleep(Duration::from_secs(100)).await;
    shepherding.judged_on_what_it_submitted(Duration::from_secs(180)).await;
}
