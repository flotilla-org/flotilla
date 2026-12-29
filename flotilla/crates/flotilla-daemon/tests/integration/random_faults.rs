//! Convoys on three hosts of one fleet, through sequences of faults drawn at random (#5382): hosts
//! killed partway through whatever they were doing, stopped and started again, and links cut and
//! healed. Once the faults stop, every convoy finishes, all hosts hold the same records, and
//! nothing is left held or running for a convoy that is over.
//!
//! CI runs a few sequences, the same each time. To run more, or others, by hand:
//!
//! ```sh
//! HEGEL_TEST_CASES=200 HEGEL_SEED=none buck2 run //flotilla:flotilla-daemon-test-integration -- random_faults
//! ```
//!
//! A sequence that fails is printed as the list of [`Fault`]s that [`run`] takes. Added to
//! [`FOUND`], it runs again as it was, and stays as the test of what it found.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{StoppedDaemon, TestDaemon};
use flotilla_protocol::{table::Row, CommandValue};
use flotilla_schema::{Token, Tokens};
use hegel::generators as gs;

use crate::{
    daemon_crashes::worked_once,
    host_faults::{agree, start, three_hosts},
};

/// One step of a sequence. A host is named by its place among the three, the first the one that
/// observes the repository's change requests while it is up; a link by its place in [`LINKS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// Start a convoy at a host.
    Convoy(usize),
    /// Start a convoy at a host, and kill the host once its log is so many entries longer.
    ConvoyKilled(usize, u64),
    /// Kill a host, which stays down until it is [`Up`](Fault::Up) again.
    Kill(usize),
    /// Stop a host gracefully, which stays down as a killed one does.
    Stop(usize),
    /// Start a host that is down.
    Up(usize),
    Cut(usize),
    Heal(usize),
    /// Let so many seconds pass.
    Wait(u64),
}
use Fault::{Convoy, ConvoyKilled, Cut, Heal, Kill, Stop, Up, Wait};

/// The links between the hosts, each with the two it joins.
const LINKS: [(usize, usize); 3] = [(0, 1), (0, 2), (1, 2)];

/// Sequences run every time: one that has every fault in it, and any that have failed.
const FOUND: &[&[Fault]] = &[
    &[ConvoyKilled(1, 12), Cut(1), Convoy(2), Wait(20), Up(1), Convoy(0), Kill(0), Wait(200), Stop(2), Up(0), Up(2), Heal(1), Convoy(1)],
    &[Kill(1), Convoy(0), Kill(0), Convoy(2), Up(0), Kill(0)],
];

/// A sequence of four to twelve steps, each one that can happen where the steps before it leave the
/// hosts and links: the hosts at a link's two ends must be up for it to break or heal, since a
/// Tender says what it reaches only of the front doors that are served.
fn drawn(tc: &hegel::TestCase) -> Vec<Fault> {
    let (mut up, mut whole) = ([true; 3], [true; 3]);
    let mut faults = Vec::new();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(4).max_value(12)) {
        let mut can = Vec::new();
        for (host, up) in up.iter().enumerate() {
            if *up {
                // A convoy as often as either way down.
                can.extend([Convoy(host), Convoy(host), ConvoyKilled(host, 0), Kill(host), Stop(host)]);
            } else {
                can.extend([Up(host); 3]);
            }
        }
        for (link, (one, other)) in LINKS.into_iter().enumerate() {
            if up[one] && up[other] {
                can.push(if whole[link] { Cut(link) } else { Heal(link) });
            }
        }
        can.extend([Wait(0); 2]);
        let mut fault = can[tc.draw(gs::integers::<usize>().min_value(0).max_value(can.len() - 1))];
        match &mut fault {
            Convoy(_) => {}
            // As far as its crew at work.
            ConvoyKilled(host, entries) => {
                *entries = tc.draw(gs::integers::<u64>().min_value(1).max_value(80));
                up[*host] = false;
            }
            Kill(host) | Stop(host) => up[*host] = false,
            Up(host) => up[*host] = true,
            Cut(link) => whole[*link] = false,
            Heal(link) => whole[*link] = true,
            // Past the 180 s after which a silent host is no longer the observer.
            Wait(seconds) => *seconds = tc.draw(gs::integers::<u64>().min_value(1).max_value(240)),
        }
        faults.push(fault);
    }
    faults
}

enum Machine {
    Up(TestDaemon),
    Down(StoppedDaemon),
}

/// A convoy the operator asked for, and whether they were told that it had started.
struct Asked {
    host: usize,
    role: String,
    answered: bool,
}

struct Fleet {
    /// None only while a host goes up or down.
    hosts: Vec<Option<Machine>>,
    whole: [bool; 3],
    asked: Vec<Asked>,
}

impl Fleet {
    fn host(&self, host: usize) -> &TestDaemon {
        match &self.hosts[host] {
            Some(Machine::Up(daemon)) => daemon,
            _ => panic!("host {host} is down"),
        }
    }

    async fn down(&mut self, host: usize, killed: bool) {
        let Some(Machine::Up(daemon)) = self.hosts[host].take() else { panic!("host {host} is down") };
        self.hosts[host] = Some(Machine::Down(if killed { daemon.crash().await } else { daemon.stop().await }));
    }

    async fn up(&mut self, host: usize) {
        let Some(Machine::Down(daemon)) = self.hosts[host].take() else { panic!("host {host} is up") };
        self.hosts[host] = Some(Machine::Up(daemon.start().await));
    }

    async fn heal(&mut self, link: usize) {
        let (one, other) = LINKS[link];
        TestDaemon::heal(self.host(one), self.host(other)).await;
        self.whole[link] = true;
    }

    async fn step(&mut self, fault: Fault) {
        let role = format!("drawn-{}", self.asked.len());
        match fault {
            Convoy(host) => {
                let started = self.host(host).execute(start(self.host(host), &role)).await;
                assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{role}: {started:?}");
                self.asked.push(Asked { host, role, answered: true });
            }
            ConvoyKilled(host, entries) => {
                let daemon = self.host(host);
                let home = daemon.home();
                let reach: Tokens = daemon
                    .written()
                    .iter()
                    .filter(|token| token.home == home)
                    .map(|token| Token::new(token.home, token.position + entries))
                    .collect();
                let answered = tokio::select! {
                    biased;
                    () = daemon.at_least(&reach) => false,
                    started = daemon.execute(start(daemon, &role)) => {
                        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{role}: {started:?}");
                        true
                    }
                };
                if answered {
                    // A host cut off may have nothing left to write before it is that far.
                    let _ = tokio::time::timeout(Duration::from_secs(120), daemon.at_least(&reach)).await;
                }
                self.asked.push(Asked { host, role, answered });
                self.down(host, true).await;
            }
            Kill(host) => self.down(host, true).await,
            Stop(host) => self.down(host, false).await,
            Up(host) => self.up(host).await,
            Cut(link) => {
                let (one, other) = LINKS[link];
                TestDaemon::cut(self.host(one), self.host(other)).await;
                self.whole[link] = false;
            }
            Heal(link) => self.heal(link).await,
            Wait(seconds) => tokio::time::sleep(Duration::from_secs(seconds)).await,
        }
    }

    /// Ends every fault, and checks what must then become true.
    async fn settle(mut self) {
        for host in 0..3 {
            if matches!(self.hosts[host], Some(Machine::Down(_))) {
                self.up(host).await;
            }
        }
        for link in 0..3 {
            if !self.whole[link] {
                self.heal(link).await;
            }
        }
        let mut convoys = [0; 3];
        for Asked { host, role, answered } in &self.asked {
            let daemon = self.host(*host);
            let Some(convoy) = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == *role) else {
                assert!(!answered, "{role} was answered as started, and is gone");
                continue;
            };
            worked_once(daemon, &convoy.launch.name).await;
            convoys[*host] += 1;
        }
        let hosts: Vec<_> = (0..3).map(|host| self.host(host)).collect();
        agree(&hosts).await;
        for (host, convoys) in hosts.into_iter().zip(convoys) {
            let counts = host.counts();
            assert_eq!(
                (counts.sessions_launched, counts.change_requests_opened, counts.live_sessions, counts.live_environments),
                (convoys, convoys, 0, 0),
                "{} did each convoy's work once, and none runs on: {counts:?}",
                host.host_name()
            );
            for kind in ["vessel", "checkout", "environment", "terminal_session"] {
                // The host itself is an environment, which nothing holds.
                let held: Vec<Row> = host
                    .rows(kind, "")
                    .await
                    .into_iter()
                    .filter(|row| row["ending"].is_null() && !(kind == "environment" && row["holder"].is_null()))
                    .collect();
                assert!(held.is_empty(), "{kind} records still held at {}: {held:?}", host.host_name());
            }
        }
    }
}

/// Runs `faults` over a fleet of its own.
fn run(faults: &[Fault]) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("a paused runtime");
    // Boxed: the hosts' start and end together are a large future.
    runtime.block_on(Box::pin(async {
        let hosts = three_hosts().await.into_iter().map(|host| Some(Machine::Up(host))).collect();
        let mut fleet = Fleet { hosts, whole: [true; 3], asked: Vec::new() };
        for fault in faults {
            fleet.step(*fault).await;
        }
        fleet.settle().await;
    }));
}

#[test]
fn a_fleet_recovers_from_the_sequences_kept() {
    for faults in FOUND {
        run(faults);
    }
}

#[test]
fn a_fleet_recovers_from_faults_drawn_at_random() {
    // A case runs the fleet, which its health check takes for slow drawing.
    let mut settings = hegel::Settings::new().suppress_health_check([hegel::HealthCheck::TooSlow]);
    if std::env::var_os("HEGEL_TEST_CASES").is_none() {
        // A case is three hosts and minutes of their time: a few here, any number by hand. One
        // that fails is reported as it was drawn, without the many runs that shrinking takes.
        settings = settings.test_cases(3).phases(vec![hegel::Phase::Reuse, hegel::Phase::Generate]);
    }
    hegel::Hegel::new(|tc: hegel::TestCase| {
        let faults = drawn(&tc);
        // Printed before it runs, so a run that is stopped still says what it was doing.
        eprintln!("faults: {faults:?}");
        run(&faults);
    })
    .settings(settings)
    .run();
}
