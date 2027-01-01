//! The fleet hub shared by every dummy provider a daemon installs.

use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};

use flotilla_agent::account_access::AccountProvisioners;
use flotilla_config::dummy_fleet::{DummyAgentConfig, DummyFleetConfig};
use flotilla_environment::{
    environment::dummy::{
        DummyEnvironmentBehaviour, DummyEnvironmentCleanup, DummyEnvironmentCounts, DummyFileChange, DummyVendorChange, DummyVendorJournal,
        LaunchAnswer, DUMMY_CLOUD_ENVIRONMENT_INSTANCE, DUMMY_ENVIRONMENT_INSTANCE,
    },
    factories::dummy::DummyEnvironmentFactory,
};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{CommandRunner, HttpClient, ReqwestHttpClient};
use serde::{Deserialize, Serialize};

use crate::{
    catalog::CrewMix,
    forge::DummyForge,
    link::CrewLink,
    shared_forge::SharedForge,
    state::{self, Event, Journal},
    terminal::DummySessions,
    vcs::DummyCheckouts,
};

/// One daemon's dummy fleet: its settings, the forge its crews open change
/// requests on, the sessions its terminal pool hosts and its counters.
pub struct DummyFleet {
    pub(crate) config: DummyFleetConfig,
    pub(crate) forge: DummyForge,
    /// Where coders open change requests instead of `forge`, when configured.
    pub(crate) shared_forge: Option<Arc<SharedForge>>,
    pub(crate) sessions: DummySessions,
    pub(crate) vendor: DummyVendor,
    pub(crate) checkouts: DummyCheckouts,
    /// The state file this fleet appends its changes to, once restored from it.
    journal: Journal,
    counters: Counters,
    vessel_names: BTreeSet<String>,
    command_error_samples: Mutex<Vec<String>>,
    /// Submissions the pools were asked for, numbering each attempt's refusal draw.
    pub(crate) submissions: AtomicU64,
    /// Moves with each change the fleet records.
    changes: tokio::sync::watch::Sender<u64>,
    /// The environments its pools found it running in that no vendor made: this host's own.
    pub(crate) hosts: Mutex<BTreeSet<String>>,
}

/// The account access `config` has the dummy harness declare, as the provisioner that supplies it
/// names it; none when none does.
pub(crate) fn account_access(config: &DummyAgentConfig) -> Option<&'static str> {
    let access = flotilla_resources::account_access::AccessName(config.account_access.clone()?.into());
    AccountProvisioners::seeded().for_access(&access).map(|provisioner| provisioner.access())
}

impl DummyFleet {
    /// A fleet whose shared forge, if configured, is reached over HTTPS. Nothing it holds
    /// outlives it.
    pub fn new(config: DummyFleetConfig) -> Arc<Self> {
        let http = config.shared_forge.is_some().then(|| Arc::new(ReqwestHttpClient::new()) as Arc<dyn HttpClient>);
        Self::build(config, http)
    }

    /// The fleet whose state file is in `state_dir`: it holds what the fleet there held when
    /// its process ended, and records its changes there. Its crews resume once it is attached.
    pub fn open(config: DummyFleetConfig, state_dir: &Path) -> Result<Arc<Self>, String> {
        if let Some(access) = config.agent.account_access.as_ref().filter(|_| account_access(&config.agent).is_none()) {
            return Err(format!("[dummy_fleet.agent] account_access: no provisioner supplies `{access}`"));
        }
        let fleet = Self::new(config);
        std::fs::create_dir_all(state_dir).map_err(|error| format!("create {}: {error}", state_dir.display()))?;
        let path = state_dir.join(state::STATE_FILE);
        for event in state::load(&path)? {
            fleet.restore(event);
        }
        fleet.journal.open(&path, &fleet.events())?;
        Ok(fleet)
    }

    /// A fleet whose shared forge, if configured, is reached through `http`.
    pub fn with_http(config: DummyFleetConfig, http: Arc<dyn HttpClient>) -> Arc<Self> {
        Self::build(config, Some(http))
    }

    fn build(config: DummyFleetConfig, http: Option<Arc<dyn HttpClient>>) -> Arc<Self> {
        let shared_forge = config.shared_forge.clone().zip(http).map(|(shared, http)| Arc::new(SharedForge::new(shared, http)));
        // Allocation names each vessel after a role it holds.
        let vessel_names =
            CrewMix::ALL.into_iter().flat_map(|mix| mix.workflow(config.agent.long_runner_turns).roles).map(|crew| crew.role).collect();
        Arc::new_cyclic(|fleet: &Weak<Self>| {
            let behaviour = DummyEnvironmentBehaviour {
                seed: config.seed,
                realise_delay: Duration::from_millis(config.environment.realise_delay_ms),
                failure_rate: config.environment.failure_rate,
                devices: config.environment.devices.clone(),
            };
            // A backing's destruction ends the sessions and checkouts inside it.
            let cleanup: DummyEnvironmentCleanup = {
                let fleet = Weak::clone(fleet);
                Arc::new(move |id| {
                    if let Some(fleet) = fleet.upgrade() {
                        fleet.sessions.destroy_environment(&fleet, id);
                        fleet.checkouts.destroy_environment(&fleet, id);
                    }
                })
            };
            let journal = |instance: &'static str| -> DummyVendorJournal {
                let fleet = Weak::clone(fleet);
                Arc::new(move |change| {
                    if let Some(fleet) = fleet.upgrade() {
                        fleet.record(&Event::Vendor { instance: instance.into(), change });
                    }
                })
            };
            let factories = [
                DummyEnvironmentFactory::new(behaviour.clone(), Arc::clone(&cleanup), journal(DUMMY_ENVIRONMENT_INSTANCE)),
                DummyEnvironmentFactory::cloud(behaviour, cleanup, journal(DUMMY_CLOUD_ENVIRONMENT_INSTANCE)),
            ];
            Self {
                vessel_names,
                forge: DummyForge::new(&config),
                shared_forge,
                sessions: DummySessions::default(),
                vendor: DummyVendor { factories, holding_launches: Default::default() },
                checkouts: DummyCheckouts::default(),
                journal: Journal::default(),
                config,
                counters: Counters::default(),
                command_error_samples: Mutex::default(),
                submissions: AtomicU64::new(0),
                changes: tokio::sync::watch::Sender::new(0),
                hosts: Mutex::default(),
            }
        })
    }

    /// Open and observe change requests on `other`'s dummy forge from now on, as crews on several
    /// hosts working in one repository do. Called before this fleet's crews open any.
    pub fn share_forge_of(&self, other: &Self) {
        self.forge.share(&other.forge);
    }

    pub fn config(&self) -> &DummyFleetConfig {
        &self.config
    }

    /// Resume the crews a previous process's fleet hosted. They reach their daemon as they
    /// always do, through their vessels' forwards, waiting while it does not answer. The
    /// composition root calls this once, after constructing the daemon whose discovery
    /// installed this fleet.
    pub fn resume(self: &Arc<Self>) {
        self.sessions.resume(self);
    }

    /// End this fleet as its process's end does: its crews stop where they are, and nothing
    /// more is recorded. The fleet [opened](Self::open) from its state file next takes over.
    pub fn stop(&self) {
        drop(self.sessions.stop_all());
        self.journal.close();
    }

    /// [Stop](Self::stop), returning once every crew has stopped and every change the fleet
    /// recorded is in its state file: the end of a graceful process stop.
    pub async fn shutdown(&self) {
        for crew in self.sessions.stop_all() {
            // An aborted crew ends cancelled; one that had already finished ends as it did.
            let _ = crew.await;
        }
        self.journal.close();
    }

    /// Whether `environment` is this host's own, as its pool found it.
    pub(crate) fn on_host(&self, environment: &str) -> bool {
        self.hosts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(environment)
    }

    pub(crate) fn record(&self, event: &Event) {
        self.journal.record(event);
        self.changes.send_modify(|changes| *changes += 1);
    }

    /// Changes as the fleet records them: each one its vendors, forge, crews or counters make.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Apply an event a previous process's fleet recorded.
    fn restore(&self, event: Event) {
        match event {
            Event::Vendor { instance, change } => match self.vendor.factories.iter().find(|vendor| vendor.instance() == instance) {
                Some(vendor) => vendor.restore(change),
                None => tracing::warn!(%instance, "dummy fleet state names an unknown vendor"),
            },
            Event::ChangeRequest { repository, number, branch, title, opened_at, head_sha } => {
                self.forge.restore(repository, number, branch, title, opened_at, head_sha)
            }
            Event::Checkout { environment, path, branch } => {
                self.checkouts.lock().insert((environment, path), branch);
            }
            Event::CheckoutRemoved { environment, path } => {
                self.checkouts.lock().remove(&(environment, path));
            }
            Event::CheckoutsDestroyed { environment } => self.checkouts.lock().retain(|(owner, _), _| *owner != environment),
            Event::Launched { session, environment, command, cwd, crew } => {
                self.sessions.restore(session, environment, command, cwd, crew.map(|crew| *crew))
            }
            Event::Killed { session } => {
                self.sessions.lock().remove(&session);
            }
            Event::Lost { session } => self.sessions.restore_lost(session),
            Event::SessionsDestroyed { environment } => self.sessions.restore_destroyed(environment),
            Event::Turn { session, text, key, at_unix_ms, dropped, queued_at } => match self.sessions.get(&session) {
                Some(session) => session.restore_turn(crate::terminal::DeliveredTurn { text, key, at_unix_ms, dropped, queued_at }),
                None => tracing::warn!(%session, "dummy fleet state delivers a turn to an unknown session"),
            },
            Event::Acted { session, outcome } => {
                if let Some(session) = self.sessions.get(&session) {
                    session.record().outcomes.push(outcome);
                }
            }
            Event::Counted { counter } => {
                self.counters.get(counter).fetch_add(1, Ordering::Relaxed);
            }
            Event::Counts { counts } => {
                for (counter, count) in counts {
                    self.counters.get(counter).fetch_add(count, Ordering::Relaxed);
                }
            }
        }
    }

    /// The fewest events that restore what this fleet holds now.
    fn events(&self) -> Vec<Event> {
        let counts = Counter::ALL.into_iter().map(|counter| (counter, self.counters.get(counter).load(Ordering::Relaxed))).collect();
        let mut events = vec![Event::Counts { counts }];
        for vendor in &self.vendor.factories {
            events.extend(vendor.snapshot().into_iter().map(|change| Event::Vendor { instance: vendor.instance().into(), change }));
        }
        events.extend(self.forge.snapshot());
        let checkouts = self
            .checkouts
            .lock()
            .iter()
            .map(|((environment, path), branch)| (environment.clone(), path.clone(), branch.clone()))
            .collect::<BTreeSet<(String, PathBuf, String)>>();
        events.extend(checkouts.into_iter().map(|(environment, path, branch)| Event::Checkout { environment, path, branch }));
        events.extend(self.sessions.snapshot());
        events
    }

    /// Send a crew's command over its link, counting a refusal.
    pub(crate) async fn execute(&self, link: &CrewLink<'_>, action: CommandAction) -> Result<CommandValue, String> {
        // Keep only a static command kind across the ownership boundary. Format
        // diagnostics only for retained failures; successful commands allocate no diagnostic strings.
        let command = match &action {
            CommandAction::CrewPromise { .. } => "CrewPromise",
            CommandAction::CrewHandoff { .. } => "CrewHandoff",
            CommandAction::CrewStall { .. } => "CrewStall",
            CommandAction::ConvoyResolveStall { .. } => "ConvoyResolveStall",
            CommandAction::QueryExplainConvoy { .. } => "QueryExplainConvoy",
            _ => "dummy crew command",
        };
        self.counted(command, link.execute(action).await)
    }

    /// Publish a crew's decision ledger over its link, counting a refusal.
    pub(crate) async fn publish_ledger(&self, link: &CrewLink<'_>, body: &str) -> Result<CommandValue, String> {
        self.counted("ArtifactPut", link.put_ledger(body).await.map(|_| CommandValue::Ok))
    }

    /// Put a crew's Markdown report and submit it to its `report` promise, as a task's crew does
    /// (#4968), counting a refusal.
    pub(crate) async fn publish_report(&self, link: &CrewLink<'_>, body: &str) -> Result<CommandValue, String> {
        let address = match link.put_markdown("report", &link.identity.convoy, body).await {
            Ok(address) => address,
            Err(error) => return self.counted("ArtifactPut", Err(error)),
        };
        let submit = flotilla_protocol::commands::CrewPromiseOperation::Submit {
            promise: None,
            kind: "report".into(),
            reference: address,
            metadata: Default::default(),
        };
        self.execute(link, CommandAction::CrewPromise { context: link.identity.context(), operation: submit }).await
    }

    /// Deliver a crew's Claude Code hook over its link, counting a failure. A hook is not a crew
    /// command: Claude Code goes on when one fails, and so does the crew.
    pub(crate) async fn hook(&self, link: &CrewLink<'_>, event: &str) -> Result<(), String> {
        self.hook_with(link, event, serde_json::Map::new()).await
    }

    /// [`Self::hook`], with the event's own `fields`.
    pub(crate) async fn hook_with(
        &self,
        link: &CrewLink<'_>,
        event: &str,
        fields: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        let result = link.hook_with(event, fields).await;
        if result.is_err() {
            self.count(Counter::HookFailures);
        }
        result
    }

    fn counted(&self, command: &'static str, result: Result<CommandValue, String>) -> Result<CommandValue, String> {
        match &result {
            Ok(CommandValue::Error { .. }) | Err(_) => {
                self.count(Counter::CommandErrors);
                let mut samples = self.command_error_samples.lock().expect("command errors");
                if samples.len() < 5 {
                    samples.push(format!("{command}: {result:?}"));
                }
            }
            Ok(_) => {}
        }
        match result {
            Ok(CommandValue::Error { message }) => Err(message),
            result => result,
        }
    }

    pub(crate) fn count(&self, counter: Counter) {
        self.counters.get(counter).fetch_add(1, Ordering::Relaxed);
        self.record(&Event::Counted { counter });
    }

    /// Provider-side artifacts survive resource deletion if teardown is broken.
    pub fn remaining_for(&self, convoy: &str) -> Vec<String> {
        let mut remaining = self.sessions.remaining_for(convoy);
        // The catalogue defines complete environment identities. Prefix matching
        // cannot separate a convoy from another whose name extends it with '-'.
        let environments = self.vessel_names.iter().map(|vessel| format!("env-{convoy}-{vessel}")).collect::<HashSet<_>>();
        remaining.extend(self.checkouts.remaining_for(convoy, &environments));
        remaining
    }

    /// Bounded diagnostic evidence for command errors, retained for load reports.
    pub fn command_error_samples(&self) -> Vec<String> {
        self.command_error_samples.lock().expect("command errors").clone()
    }

    /// The environment vendors, as a test acts as them.
    /// End the process of `role`'s crew in convoy `convoy`, as a harness that exits or crashes
    /// does: its session is gone from the pool. False when no such crew runs.
    pub fn end_crew(&self, convoy: &str, role: &str) -> bool {
        let Some(name) = self.sessions.end_crew(self, convoy, role) else { return false };
        self.record(&Event::Killed { session: name });
        true
    }

    /// Lose the session of `role`'s crew in convoy `convoy` from its pool, as a cleat daemon that
    /// no longer has it does: the pool reports it absent. False when no such crew runs.
    pub fn lose_crew(&self, convoy: &str, role: &str) -> bool {
        let Some(name) = self.sessions.lose_crew(convoy, role) else { return false };
        self.record(&Event::Lost { session: name });
        true
    }

    pub fn vendor(&self) -> &DummyVendor {
        &self.vendor
    }

    /// Re-run the checks of the change request `role`'s crew in convoy `convoy` opened, as a
    /// person does on the forge. False when it opened none here.
    pub fn rerun_checks(&self, convoy: &str, role: &str) -> bool {
        self.forge.rerun_checks(&format!("dummy/{convoy}/{role}"))
    }

    pub fn snapshot(&self) -> DummyFleetSnapshot {
        let read = |counter| self.counters.get(counter).load(Ordering::Relaxed);
        let environments = self.vendor.counts();
        DummyFleetSnapshot {
            environments_provisioned: environments.provisioned,
            devices_given: environments.devices_given,
            environments_destroyed: environments.destroyed,
            environments_vanished: environments.vanished,
            environments_observed: environments.observed,
            live_environments: environments.live,
            sessions_launched: read(Counter::SessionsLaunched),
            turns_received: read(Counter::TurnsReceived),
            crews_completed: read(Counter::CrewsCompleted),
            crews_failed: read(Counter::CrewsFailed),
            crews_stalled: read(Counter::CrewsStalled),
            change_requests_opened: read(Counter::ChangeRequestsOpened),
            command_errors: read(Counter::CommandErrors),
            submissions_refused: read(Counter::SubmissionsRefused),
            hook_failures: read(Counter::HookFailures),
            checkouts_saved: read(Counter::CheckoutsSaved),
            live_sessions: self.sessions.len() as u64,
            screens_changed: self.sessions.screens_changed.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Counter {
    SessionsLaunched,
    TurnsReceived,
    CrewsCompleted,
    CrewsFailed,
    CrewsStalled,
    ChangeRequestsOpened,
    CommandErrors,
    SubmissionsRefused,
    HookFailures,
    // The state file keeps the name older builds wrote and read, so a newer build opens their file
    // and an older one, after a rollback, opens the newer build's.
    #[serde(rename = "checkouts_archived")]
    CheckoutsSaved,
}

impl Counter {
    const ALL: [Self; 10] = [
        Self::SessionsLaunched,
        Self::TurnsReceived,
        Self::CrewsCompleted,
        Self::CrewsFailed,
        Self::CrewsStalled,
        Self::ChangeRequestsOpened,
        Self::CommandErrors,
        Self::SubmissionsRefused,
        Self::HookFailures,
        Self::CheckoutsSaved,
    ];
}

#[derive(Default)]
struct Counters([AtomicU64; 10]);

impl Counters {
    fn get(&self, counter: Counter) -> &AtomicU64 {
        &self.0[counter as usize]
    }
}

/// Monotonic counters since the fleet started, plus live sessions now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DummyFleetSnapshot {
    pub sessions_launched: u64,
    pub turns_received: u64,
    pub crews_completed: u64,
    pub crews_failed: u64,
    pub crews_stalled: u64,
    pub change_requests_opened: u64,
    pub command_errors: u64,
    /// Submissions the pools refused before writing, as cleat refuses one.
    pub submissions_refused: u64,
    /// Claude Code hook events that did not reach the daemon.
    pub hook_failures: u64,
    /// Checkouts whose work was saved before their removal.
    pub checkouts_saved: u64,
    pub live_sessions: u64,
    /// Changes the tools that print made to their screens.
    pub screens_changed: u64,
    /// Backings the environment vendors realised.
    pub environments_provisioned: u64,
    /// Devices of the host given to environments.
    pub devices_given: u64,
    /// Backings destroyed on the daemon's request.
    pub environments_destroyed: u64,
    /// Backings a vendor deleted of its own accord.
    pub environments_vanished: u64,
    /// Times a vendor was asked what became of a backing.
    pub environments_observed: u64,
    /// Backings the vendors hold now.
    pub live_environments: u64,
}

/// The container and cloud-sandbox environment vendors. Every install of the
/// fleet installs them, and the state file carries their backings to the next
/// process's fleet, as a vendor's backings outlive a daemon. Acting as the
/// vendor changes only what its provider reports.
pub struct DummyVendor {
    pub(crate) factories: [DummyEnvironmentFactory; 2],
    holding_launches: tokio::sync::watch::Sender<bool>,
}

impl DummyVendor {
    fn each(&self) -> impl Iterator<Item = &DummyEnvironmentFactory> {
        self.factories.iter()
    }

    /// Delete `environment`'s backing, by Environment name or backing ID; its
    /// crews' processes end with it. False when no vendor holds it.
    pub fn vanish(&self, environment: &str) -> bool {
        self.each().any(|vendor| vendor.vanish(environment))
    }

    /// Each vendor's machine holds at most `backings` at once: see
    /// [`DummyEnvironmentFactory::limit_room`].
    pub fn limit_room(&self, backings: Option<u64>) {
        self.each().for_each(|vendor| vendor.limit_room(backings));
    }

    /// The cloud vendor makes a backing labelled `label` for another of its clients: this daemon is
    /// told nothing of it.
    pub fn make_untold(&self, label: &str) {
        let [_, cloud] = &self.factories;
        cloud.restore(DummyVendorChange::Provisioned {
            id: label.to_owned(),
            image: String::new(),
            mounts: Default::default(),
            environment: Default::default(),
        });
    }

    /// The devices `environment`'s backing was given.
    pub fn devices(&self, environment: &str) -> Vec<String> {
        self.each().flat_map(|vendor| vendor.devices(environment)).collect()
    }

    /// Stop `environment`'s backing. False when no vendor holds it running.
    pub fn stop(&self, environment: &str) -> bool {
        self.each().any(|vendor| vendor.stop(environment))
    }

    /// Start `environment`'s stopped backing again. False when no vendor holds it stopped.
    pub fn start(&self, environment: &str) -> bool {
        self.each().any(|vendor| vendor.start(environment))
    }

    /// Kill `environment`'s processes for memory, as its engine's kernel does, so its backing
    /// stops. False when no vendor holds it running.
    pub fn kill_for_memory(&self, environment: &str) -> bool {
        self.each().any(|vendor| vendor.kill_for_memory(environment))
    }

    /// Fail the daemon's next `times` commands in `environment` that contain `naming`, as an engine
    /// that cannot start them does, while its crews carry on: 0 answers them again. False when no
    /// vendor holds it.
    pub fn fail_commands(&self, environment: &str, naming: &str, times: u64) -> bool {
        self.each().any(|vendor| vendor.fail_commands(environment, naming, times))
    }

    /// Hang the daemon's commands in `environment` that contain `naming`, as a wrapper script that
    /// never ends does, while its crews carry on; [`fail_commands`](Self::fail_commands) with 0
    /// answers them again. False when no vendor holds it.
    pub fn hang_commands(&self, environment: &str, naming: &str) -> bool {
        self.each().any(|vendor| vendor.hang_commands(environment, naming))
    }

    /// While `silent`, `environment`'s agent answers no hello, as a frozen container's does not.
    /// False when no vendor holds it.
    pub fn silence_agent(&self, environment: &str, silent: bool) -> bool {
        self.each().any(|vendor| vendor.silence_agent(environment, silent))
    }

    /// The daemon's process ends, and with it the sockets it forwarded from the vessels.
    #[cfg(unix)]
    pub fn end_forwards(&self) {
        self.each().for_each(|vendor| vendor.end_forwards());
    }

    /// [`DummyEnvironmentProvider::drop_link`], of whichever vendor holds the backing.
    pub fn drop_link(&self, environment: &str, dropped: bool) -> bool {
        self.each().any(|vendor| vendor.drop_link(environment, dropped))
    }

    /// See [`DummyEnvironmentFactory::lose_launch_answer`].
    pub fn lose_launch_answer(&self, answer: LaunchAnswer) {
        self.each().for_each(|vendor| vendor.lose_launch_answer(answer));
    }

    /// See [`DummyEnvironmentFactory::feeders_started`].
    pub fn feeders_started(&self, environment: &str) -> Option<u64> {
        self.each().find_map(|vendor| vendor.feeders_started(environment))
    }

    /// See [`DummyEnvironmentFactory::loses`].
    pub(crate) fn loses(&self, environment: &str, answer: LaunchAnswer) -> bool {
        self.each().any(|vendor| vendor.loses(environment, answer))
    }

    /// See [`DummyEnvironmentFactory::hold_directories`].
    pub fn hold_directories(&self, hold: bool) {
        self.each().for_each(|vendor| vendor.hold_directories(hold));
    }

    /// While set, no session a pool is asked for starts, in any environment: its launch waits for the
    /// hold's end. A daemon that stops meanwhile leaves its launch unstarted.
    pub fn hold_launches(&self, hold: bool) {
        self.holding_launches.send_replace(hold);
    }

    pub(crate) async fn launches_released(&self) {
        // Its sender is this vendor's own, so the wait ends only with the hold.
        let _ = self.holding_launches.subscribe().wait_for(|held| !held).await;
    }

    /// See [`DummyEnvironmentFactory::exit_agents`].
    pub fn exit_agents(&self, saying: Option<&str>) {
        self.each().for_each(|vendor| vendor.exit_agents(saying));
    }

    /// While set, refuse every new backing.
    pub fn refuse_provisioning(&self, refuse: bool) {
        self.each().for_each(|vendor| vendor.refuse_provisioning(refuse));
    }

    /// While set, every vendor gives no answer and the links to its backings are down, as while the
    /// Docker daemon is; the backings and what runs in them carry on.
    pub fn cut_off(&self, unreachable: bool) {
        self.each().for_each(|vendor| vendor.cut_off(unreachable));
    }

    /// The controller socket `environment`'s agent forwards its daemon endpoint to, once the
    /// daemon has asked for the forward.
    pub fn forward_target(&self, environment: &str) -> Option<PathBuf> {
        self.each().find_map(|vendor| vendor.forward_target(environment))
    }

    /// A process inside `environment`'s backing appends `content` to the file at `path`. False
    /// when no vendor holds it.
    pub fn append(&self, environment: &str, path: &Path, content: &str) -> bool {
        self.each().any(|vendor| vendor.append(environment, path, content))
    }

    /// The file called `name` in some backing: the backing's environment and the file's path.
    pub fn find(&self, name: &str) -> Option<(String, PathBuf)> {
        self.each().flat_map(DummyEnvironmentFactory::snapshot).find_map(|change| match change {
            DummyVendorChange::Files { id, change: DummyFileChange::Wrote { path, .. } } => path.ends_with(name).then_some((id, path)),
            _ => None,
        })
    }

    /// The commands and files inside `environment`'s backing.
    pub fn runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.each().find_map(|vendor| vendor.runner(environment))
    }

    /// [`DummyEnvironmentProvider::daemon_runner`], of whichever vendor holds the backing.
    pub(crate) fn daemon_runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.each().find_map(|vendor| vendor.daemon_runner(environment))
    }

    fn counts(&self) -> DummyEnvironmentCounts {
        self.each().map(DummyEnvironmentFactory::counts).fold(DummyEnvironmentCounts::default(), |sum, counts| DummyEnvironmentCounts {
            provisioned: sum.provisioned + counts.provisioned,
            destroyed: sum.destroyed + counts.destroyed,
            vanished: sum.vanished + counts.vanished,
            live: sum.live + counts.live,
            observed: sum.observed + counts.observed,
            devices_given: sum.devices_given + counts.devices_given,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5140): an account access no provisioner supplies refuses the fleet, whose crews
    // could never be given an account.
    #[test]
    fn an_account_access_nothing_supplies_refuses_the_fleet() {
        let opens = |access: Option<&str>| {
            let agent = DummyAgentConfig { account_access: access.map(str::to_owned), ..Default::default() };
            let state = tempfile::tempdir().expect("state");
            DummyFleet::open(DummyFleetConfig { agent, ..Default::default() }, state.path()).is_ok()
        };
        assert!(opens(None));
        assert!(opens(Some("claude:subscription")));
        assert!(!opens(Some("claude:subscripton")));
    }
}
