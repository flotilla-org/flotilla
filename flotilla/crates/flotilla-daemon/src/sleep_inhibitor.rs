use std::{
    collections::{BTreeMap, BTreeSet},
    process::{Output, Stdio},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_protocol::SleepInhibitionHealth;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead, ConvoyReads},
    convoy_records::Over,
    crew_changes::{self, CrewChange},
    lifecycle_reads::LifecycleReads,
    Host, HostStatusPatch, ResourceError,
};
use flotilla_store::{apply_status_patch, kind_ports::KindKeyed};
use futures::StreamExt;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};
use tracing::{debug, error, info, warn};

/// How long until health this host's record could not take is reported again.
const UNREPORTED_RETRY_INTERVAL: Duration = Duration::from_secs(30);
const ACQUISITION_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const FAILED_RETRY_INTERVAL: Duration = Duration::from_secs(300);
const ACQUISITION_CONFIRMATION: Duration = Duration::from_millis(250);
const KDE_INHIBITION_ENFORCEMENT_DELAY: Duration = Duration::from_millis(5_250);
const KDE_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "linux")]
const CAPABILITY_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const FAILURE_THRESHOLD: u32 = 3;
const INHIBITOR_REASON: &str = "Flotilla vessel crew is active";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SleepCapability {
    Available,
    // macOS hosts are always sleep-capable, so the lib target never
    // constructs this variant there.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unavailable,
}

fn effective_inhibition_required(workload_requires_inhibition: bool, sleep_capability: SleepCapability) -> bool {
    workload_requires_inhibition && sleep_capability == SleepCapability::Available
}

#[async_trait]
trait SleepCapabilityProbe: Send {
    async fn detect(&mut self) -> Result<SleepCapability, String>;
}

struct SystemSleepCapabilityProbe;

#[async_trait]
trait SleepInhibitor: Send {
    async fn maintain(&mut self, required: bool) -> Result<SleepInhibitionHealth, String>;
    /// Returns once what is held is lost; never while nothing is held.
    async fn lost(&mut self);
}

/// What the inhibitor follows: every active convoy and this home's vessels, whose crews hold the
/// host awake, and the Host record it reports its health on.
pub(super) struct SleepInhibitorReads {
    pub lifecycles: Arc<dyn LifecycleReads>,
    pub hosts: Arc<dyn KindKeyed<Host>>,
    pub namespace: String,
}

pub(super) async fn run(reads: SleepInhibitorReads, host_id: String) -> Result<(), ResourceError> {
    run_with_inhibitor(reads, host_id, SystemSleepInhibitor::default(), SystemSleepCapabilityProbe).await
}

async fn run_with_inhibitor<I: SleepInhibitor, P: SleepCapabilityProbe>(
    reads: SleepInhibitorReads,
    host_id: String,
    mut inhibitor: I,
    mut capability_probe: P,
) -> Result<(), ResourceError> {
    let SleepInhibitorReads { lifecycles, hosts, namespace } = reads;
    let canonical_host_id = flotilla_protocol::CanonicalHostId::resolved(&host_id);
    let host = HostHealthRecord { hosts, namespace: namespace.clone(), host_id };
    let mut health = InhibitionHealthTracker::default();
    let sleep_capability = match capability_probe.detect().await {
        Ok(capability) => capability,
        Err(error) => {
            warn!(%error, "could not determine host sleep capability; conservatively enabling sleep inhibition");
            SleepCapability::Available
        }
    };
    info!(?sleep_capability, "determined host sleep capability");
    // Hold while the federated view is being established. Sleeping during an
    // unknown replica state is more expensive than briefly holding needlessly.
    maintain_and_publish(&mut inhibitor, effective_inhibition_required(true, sleep_capability), &mut health, &host).await?;

    // The changes are followed before the first read, so none between the two is missed.
    let mut changes = crew_changes::recorded_changes(Arc::clone(&lifecycles)).ready_chunks(64);
    let mut active_convoys = ActiveConvoys::listed(lifecycles.as_ref(), &canonical_host_id).map_err(ResourceError::other)?;
    let mut vessels_held = convoy_reads::holds_vessel(lifecycles.as_ref()).map_err(ResourceError::other)?;
    maintain_and_publish(
        &mut inhibitor,
        effective_inhibition_required(active_convoys.required() || vessels_held, sleep_capability),
        &mut health,
        &host,
    )
    .await?;

    let mut retry = health.retry_at();

    loop {
        tokio::select! {
            changed = changes.next() => {
                let held = match changed {
                    // A lost vessel is held until its convoy is over, so either's change reads both.
                    Some(changed) => active_convoys
                        .apply(&changed, lifecycles.as_ref(), &canonical_host_id)
                        .and_then(|()| convoy_reads::holds_vessel(lifecycles.as_ref())),
                    None => Err("the changes the sleep inhibitor follows ended".to_owned()),
                };
                match held {
                    Ok(held) => {
                        vessels_held = held;
                        maintain_and_publish(
                            &mut inhibitor,
                            effective_inhibition_required(active_convoys.required() || vessels_held, sleep_capability),
                            &mut health,
                            &host,
                        ).await?;
                        retry = health.retry_at();
                    }
                    Err(error) => {
                        maintain_and_publish(&mut inhibitor, effective_inhibition_required(true, sleep_capability), &mut health, &host).await?;
                        return Err(ResourceError::other(error));
                    }
                }
            }
            () = lost_or_due(&mut inhibitor, retry) => {
                maintain_and_publish(
                    &mut inhibitor,
                    effective_inhibition_required(active_convoys.required() || vessels_held, sleep_capability),
                    &mut health,
                    &host,
                ).await?;
                retry = health.retry_at();
            }
        }
    }
}

/// Returns at `retry` where a try failed, and otherwise once `inhibitor` loses what it holds.
async fn lost_or_due(inhibitor: &mut impl SleepInhibitor, retry: Option<tokio::time::Instant>) {
    match retry {
        Some(at) => tokio::time::sleep_until(at).await,
        None => inhibitor.lost().await,
    }
}

/// The Host record the inhibitor reports its health on.
struct HostHealthRecord {
    hosts: Arc<dyn KindKeyed<Host>>,
    namespace: String,
    host_id: String,
}

async fn maintain_and_publish(
    inhibitor: &mut impl SleepInhibitor,
    required: bool,
    tracker: &mut InhibitionHealthTracker,
    host: &HostHealthRecord,
) -> Result<(), ResourceError> {
    let result = inhibitor.maintain(required).await;
    let observation = tracker.observe(result);
    match observation.log {
        FailureLog::None => {}
        FailureLog::First => {
            warn!(error = observation.error.as_deref().unwrap_or_default(), required, "system sleep inhibition failed; retrying")
        }
        FailureLog::Degraded => error!(
            error = observation.error.as_deref().unwrap_or_default(),
            consecutive_failures = FAILURE_THRESHOLD,
            "system sleep inhibition is degraded"
        ),
    }
    if let Some(health) = observation.changed {
        let patch = HostStatusPatch::SleepInhibition { health, observed_at: flotilla_resources::clock::now() };
        if let Err(error) = apply_status_patch(&*host.hosts, &host.namespace, &host.host_id, &patch).await {
            // A Host record that does not read costs the report, never the inhibition: it is
            // reported again until it can be.
            if !host.hosts.unreadable().await?.iter().any(|record| record.name == host.host_id) {
                return Err(error);
            }
            debug!(%error, "sleep inhibition health is not reported while this host's record does not read");
            tracker.published = None;
        }
    }
    Ok(())
}

#[derive(Default)]
struct InhibitionHealthTracker {
    consecutive_failures: u32,
    last_error: Option<String>,
    published: Option<SleepInhibitionHealth>,
}

impl InhibitionHealthTracker {
    fn observe(&mut self, result: Result<SleepInhibitionHealth, String>) -> HealthObservation {
        let (health, log, error) = match result {
            Ok(health) => {
                self.consecutive_failures = 0;
                self.last_error = None;
                (health, FailureLog::None, None)
            }
            Err(error) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1).min(FAILURE_THRESHOLD);
                let error_changed = self.last_error.as_ref() != Some(&error);
                self.last_error = Some(error.clone());
                let health = if self.consecutive_failures >= FAILURE_THRESHOLD {
                    SleepInhibitionHealth::Failed { consecutive_failures: self.consecutive_failures, message: error.clone() }
                } else {
                    SleepInhibitionHealth::Acquiring { consecutive_failures: self.consecutive_failures, message: error.clone() }
                };
                let log = if self.consecutive_failures == FAILURE_THRESHOLD
                    && (!matches!(self.published, Some(SleepInhibitionHealth::Failed { .. })) || error_changed)
                {
                    FailureLog::Degraded
                } else if self.consecutive_failures == 1 || error_changed {
                    FailureLog::First
                } else {
                    FailureLog::None
                };
                (health, log, Some(error))
            }
        };
        let changed = (self.published.as_ref() != Some(&health)).then(|| {
            self.published = Some(health.clone());
            health
        });
        HealthObservation { changed, log, error }
    }

    /// How long until the next try, where the last one failed or could not be reported.
    fn retry_interval(&self) -> Option<Duration> {
        match self.published.as_ref() {
            Some(SleepInhibitionHealth::Acquiring { .. }) => Some(ACQUISITION_RETRY_INTERVAL),
            Some(SleepInhibitionHealth::Failed { .. }) => Some(FAILED_RETRY_INTERVAL),
            None => Some(UNREPORTED_RETRY_INTERVAL),
            Some(_) => None,
        }
    }

    fn retry_at(&self) -> Option<tokio::time::Instant> {
        self.retry_interval().map(|after| tokio::time::Instant::now() + after)
    }
}

struct HealthObservation {
    changed: Option<SleepInhibitionHealth>,
    log: FailureLog,
    error: Option<String>,
}

enum FailureLog {
    None,
    First,
    Degraded,
}

/// The convoys that hold this host awake, by name, each with whether it stays placed as it is until
/// it ends. A standing role's may not: it opens before it is placed, and a roll places it again.
struct ActiveConvoys(BTreeMap<String, bool>);

impl ActiveConvoys {
    fn listed(reads: &dyn LifecycleReads, host_id: &flotilla_protocol::CanonicalHostId) -> Result<Self, String> {
        let ConvoyReads { convoys, unreadable } = convoy_reads::live(reads)?;
        let active = convoys.into_iter().filter(|convoy| requires_inhibitor(convoy, host_id));
        let active = active.map(|convoy| (convoy.name().to_owned(), !convoy.launch.standing()));
        // Nothing says a launch that cannot be read is over, or placed elsewhere.
        Ok(Self(active.chain(unreadable.into_iter().map(|launch| (launch.name, false))).collect()))
    }

    /// Reads again the convoys `changes` names.
    fn apply(
        &mut self,
        changes: &[CrewChange],
        reads: &dyn LifecycleReads,
        host_id: &flotilla_protocol::CanonicalHostId,
    ) -> Result<(), String> {
        if changes.contains(&CrewChange::Every) {
            *self = Self::listed(reads, host_id)?;
            return Ok(());
        }
        for name in changes.iter().filter_map(CrewChange::convoy).collect::<BTreeSet<_>>() {
            // One that stays placed is read whole only where it newly holds this host, or its works
            // decide whether it is over.
            let copies = reads.convoys()?.copies(name)?;
            if copies.iter().all(|copy| copy.read.as_ref().is_some_and(|record| !record.open)) {
                self.0.remove(name);
                continue;
            }
            if copies.len() == 1 && self.0.get(name) == Some(&true) && matches!(reads.convoys()?.over(name)?, Some((_, Over::Open))) {
                continue;
            }
            let ConvoyReads { convoys, unreadable } = convoy_reads::named(reads, name, None)?;
            if !unreadable.is_empty() || convoys.iter().any(|convoy| requires_inhibitor(convoy, host_id)) {
                let stays = unreadable.is_empty() && convoys.iter().all(|convoy| !convoy.launch.standing());
                self.0.insert(name.to_owned(), stays);
            } else {
                self.0.remove(name);
            }
        }
        Ok(())
    }

    fn required(&self) -> bool {
        !self.0.is_empty()
    }
}

fn requires_inhibitor(convoy: &ConvoyRead, host_id: &flotilla_protocol::CanonicalHostId) -> bool {
    let placement = convoy.launch.placement();
    !convoy.is_over() && placement.is_none_or(|decision| &decision.target_host.reference == host_id)
}

#[derive(Default)]
struct SystemSleepInhibitor {
    child: Option<Child>,
}

#[async_trait]
impl SleepInhibitor for SystemSleepInhibitor {
    async fn maintain(&mut self, required: bool) -> Result<SleepInhibitionHealth, String> {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait().map_err(|error| format!("check sleep inhibitor process: {error}"))? {
                Some(status) => {
                    warn!(%status, "system sleep inhibitor process exited; reacquiring if still required");
                    self.child = None;
                }
                None if required => return Ok(SleepInhibitionHealth::Held),
                None => {}
            }
        }

        if required {
            self.acquire().await?;
            Ok(SleepInhibitionHealth::Held)
        } else {
            self.release().await?;
            Ok(SleepInhibitionHealth::NotRequired)
        }
    }

    async fn lost(&mut self) {
        match self.child.as_mut() {
            // Its exit is read, and said, by the next `maintain`.
            Some(child) => drop(child.wait().await),
            None => std::future::pending().await,
        }
    }
}

impl SystemSleepInhibitor {
    async fn acquire(&mut self) -> Result<(), String> {
        let mut failures = Vec::new();
        for command_spec in platform_inhibitor_commands(std::process::id())? {
            let program = command_spec.program.clone();
            match self.acquire_command(command_spec).await {
                Ok(()) => return Ok(()),
                Err(error) => failures.push(format!("{program}: {error}")),
            }
        }
        Err(format!("all system sleep inhibitor strategies failed: {}", failures.join("; ")))
    }

    async fn acquire_command(&mut self, command_spec: InhibitorCommand) -> Result<(), String> {
        let mut command = Command::new(&command_spec.program);
        command.args(&command_spec.args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| format!("start {}: {error}", command_spec.program))?;
        tokio::time::sleep(ACQUISITION_CONFIRMATION).await;
        if let Some(status) = child.try_wait().map_err(|error| format!("confirm sleep inhibitor process: {error}"))? {
            let mut stderr = String::new();
            if let Some(mut stream) = child.stderr.take() {
                stream.read_to_string(&mut stderr).await.map_err(|error| format!("read sleep inhibitor error output: {error}"))?;
            }
            let detail = stderr.trim();
            return Err(if detail.is_empty() {
                format!("{} exited during acquisition confirmation with {status}", command_spec.program)
            } else {
                format!("{} exited during acquisition confirmation with {status}: {detail}", command_spec.program)
            });
        }
        if command_spec.verification == InhibitorVerification::KdePowerManagement {
            tokio::time::sleep(KDE_INHIBITION_ENFORCEMENT_DELAY).await;
            if let Err(error) = verify_kde_power_inhibition().await {
                child
                    .kill()
                    .await
                    .map_err(|kill_error| format!("{error}; stop unverified {} process: {kill_error}", command_spec.program))?;
                return Err(error);
            }
        }
        if let Some(mut stderr) = child.stderr.take() {
            tokio::spawn(async move {
                if let Err(error) = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await {
                    warn!(%error, "failed to drain sleep inhibitor error output");
                }
            });
        }
        self.child = Some(child);
        info!(program = %command_spec.program, reason = INHIBITOR_REASON, "acquired system sleep inhibitor");
        Ok(())
    }

    async fn release(&mut self) -> Result<(), String> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        child.kill().await.map_err(|error| format!("stop sleep inhibitor process: {error}"))?;
        info!("released system sleep inhibitor");
        Ok(())
    }
}

struct InhibitorCommand {
    program: String,
    args: Vec<String>,
    verification: InhibitorVerification,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InhibitorVerification {
    ProcessAlive,
    KdePowerManagement,
}

async fn verify_kde_power_inhibition() -> Result<(), String> {
    let mut command = Command::new("qdbus6");
    command.args([
        "org.freedesktop.PowerManagement.Inhibit",
        "/org/freedesktop/PowerManagement/Inhibit",
        "org.freedesktop.PowerManagement.Inhibit.HasInhibit",
    ]);
    let output = command_output_with_timeout(command, KDE_VERIFICATION_TIMEOUT, "verify KDE power inhibition with qdbus6").await?;
    if !output.status.success() {
        return Err(format!("verify KDE power inhibition with qdbus6: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    if String::from_utf8_lossy(&output.stdout).trim() != "true" {
        return Err("KDE power inhibition was not active after its enforcement delay".to_string());
    }
    Ok(())
}

async fn command_output_with_timeout(mut command: Command, timeout: Duration, description: &str) -> Result<Output, String> {
    command.kill_on_drop(true);
    tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("{description}: timed out after {}s", timeout.as_secs_f64()))?
        .map_err(|error| format!("{description}: {error}"))
}

#[async_trait]
impl SleepCapabilityProbe for SystemSleepCapabilityProbe {
    async fn detect(&mut self) -> Result<SleepCapability, String> {
        platform_sleep_capability().await
    }
}

#[cfg(target_os = "linux")]
async fn platform_sleep_capability() -> Result<SleepCapability, String> {
    let mut virtualization = Command::new("systemd-detect-virt");
    virtualization.args(["--container", "--quiet"]);
    match command_output_with_timeout(virtualization, CAPABILITY_PROBE_TIMEOUT, "detect container virtualization").await {
        Ok(output) if output.status.success() => return Ok(classify_linux_sleep_capability(true, None)),
        Ok(_) => {}
        Err(error) => warn!(%error, "container virtualization probe unavailable; checking kernel sleep states"),
    }
    // Containers without systemd tooling still see the host kernel's sleep
    // states; their runtime's marker file says the host's sleep is not ours.
    if container_marker_present(|path| std::path::Path::new(path).exists()) {
        return Ok(classify_linux_sleep_capability(true, None));
    }

    match tokio::fs::read_to_string("/sys/power/state").await {
        Ok(states) => Ok(classify_linux_sleep_capability(false, Some(&states))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(classify_linux_sleep_capability(false, None)),
        Err(error) => Err(format!("read /sys/power/state: {error}")),
    }
}

/// Files container runtimes place at a container's root: Docker's
/// `/.dockerenv` and Podman's `/run/.containerenv`.
#[cfg(target_os = "linux")]
const CONTAINER_MARKERS: [&str; 2] = ["/.dockerenv", "/run/.containerenv"];

#[cfg(target_os = "linux")]
fn container_marker_present(exists: impl Fn(&str) -> bool) -> bool {
    CONTAINER_MARKERS.iter().any(|marker| exists(marker))
}

#[cfg(target_os = "linux")]
fn classify_linux_sleep_capability(container_detected: bool, kernel_sleep_states: Option<&str>) -> SleepCapability {
    if container_detected || kernel_sleep_states.is_none_or(|states| states.split_whitespace().next().is_none()) {
        SleepCapability::Unavailable
    } else {
        SleepCapability::Available
    }
}

#[cfg(target_os = "macos")]
async fn platform_sleep_capability() -> Result<SleepCapability, String> {
    Ok(SleepCapability::Available)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn platform_sleep_capability() -> Result<SleepCapability, String> {
    Ok(SleepCapability::Unavailable)
}

#[cfg(target_os = "linux")]
fn platform_inhibitor_commands(daemon_pid: u32) -> Result<Vec<InhibitorCommand>, String> {
    let payload = || vec!["tail".to_string(), format!("--pid={daemon_pid}"), "-f".to_string(), "/dev/null".to_string()];
    let systemd = |what: &str| {
        let mut args =
            vec![format!("--what={what}"), "--who=flotillad".to_string(), format!("--why={INHIBITOR_REASON}"), "--mode=block".to_string()];
        args.extend(payload());
        InhibitorCommand { program: "systemd-inhibit".to_string(), args, verification: InhibitorVerification::ProcessAlive }
    };
    // kde-inhibit waits for its payload, so make the payload watch both the
    // daemon and kde-inhibit itself. This prevents an orphan if verification
    // fails and we have to kill the wrapper.
    let kde_args = vec![
        "--power".to_string(),
        "sh".to_string(),
        "-c".to_string(),
        "wrapper=$PPID; while kill -0 \"$1\" 2>/dev/null && kill -0 \"$wrapper\" 2>/dev/null; do sleep 1; done".to_string(),
        "flotilla-sleep-inhibitor".to_string(),
        daemon_pid.to_string(),
    ];
    Ok(vec![
        systemd("sleep"),
        InhibitorCommand { program: "kde-inhibit".to_string(), args: kde_args, verification: InhibitorVerification::KdePowerManagement },
        systemd("idle"),
    ])
}

#[cfg(target_os = "macos")]
fn platform_inhibitor_commands(daemon_pid: u32) -> Result<Vec<InhibitorCommand>, String> {
    Ok(vec![InhibitorCommand {
        program: "caffeinate".to_string(),
        args: vec!["-i".to_string(), "-w".to_string(), daemon_pid.to_string()],
        verification: InhibitorVerification::ProcessAlive,
    }])
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_inhibitor_commands(_daemon_pid: u32) -> Result<Vec<InhibitorCommand>, String> {
    Err("system sleep inhibition is unsupported on this platform".to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use flotilla_engine_convoys_testkit::{convoy, land, open_role, single_agent, EngineHome};
    use flotilla_protocol::{CanonicalHostId, PlacementDecision, PlacementTargetHost};
    use flotilla_resources::{vessel_records::VesselStep, ConvoyPhase, ConvoySpec, HostSpec, InputMeta, StandingAdmission};
    use tokio::sync::mpsc;

    use super::*;

    const NAMESPACE: &str = "flotilla";

    struct RecordingInhibitor {
        states: mpsc::UnboundedSender<bool>,
    }

    struct ScriptedInhibitor {
        results: VecDeque<Result<SleepInhibitionHealth, String>>,
    }

    struct FailingRecordingInhibitor {
        states: mpsc::UnboundedSender<bool>,
    }

    struct FixedSleepCapabilityProbe(Result<SleepCapability, String>);

    impl FixedSleepCapabilityProbe {
        fn available() -> Self {
            Self(Ok(SleepCapability::Available))
        }

        fn unavailable() -> Self {
            Self(Ok(SleepCapability::Unavailable))
        }

        fn failing() -> Self {
            Self(Err("sleep capability probe failed".to_string()))
        }
    }

    #[async_trait]
    impl SleepCapabilityProbe for FixedSleepCapabilityProbe {
        async fn detect(&mut self) -> Result<SleepCapability, String> {
            self.0.clone()
        }
    }

    #[async_trait]
    impl SleepInhibitor for RecordingInhibitor {
        async fn maintain(&mut self, required: bool) -> Result<SleepInhibitionHealth, String> {
            self.states.send(required).map_err(|_| "test receiver closed".to_string())?;
            Ok(if required { SleepInhibitionHealth::Held } else { SleepInhibitionHealth::NotRequired })
        }

        async fn lost(&mut self) {
            std::future::pending().await
        }
    }

    #[async_trait]
    impl SleepInhibitor for ScriptedInhibitor {
        async fn maintain(&mut self, _required: bool) -> Result<SleepInhibitionHealth, String> {
            self.results.pop_front().expect("scripted inhibitor result")
        }

        async fn lost(&mut self) {
            std::future::pending().await
        }
    }

    #[async_trait]
    impl SleepInhibitor for FailingRecordingInhibitor {
        async fn maintain(&mut self, required: bool) -> Result<SleepInhibitionHealth, String> {
            self.states.send(required).map_err(|_| "test receiver closed".to_string())?;
            Err("polkit denied".to_string())
        }

        async fn lost(&mut self) {
            std::future::pending().await
        }
    }

    fn convoy_spec() -> ConvoySpec {
        ConvoySpec {
            title: None,
            continuation: None,
            subjects: Vec::new(),
            role: String::new(),
            generation: 1,
            workflow_ref: "single-agent".to_string(),
            inputs: BTreeMap::new(),
            placement_policy: None,
            repositories: vec![],
            r#ref: None,
            project_ref: "flotilla".to_string(),
            adopted_checkout_refs: BTreeMap::new(),
            instruction: None,
            promises: Vec::new(),
            features: Default::default(),
        }
    }

    /// The placement admission decides for a convoy placed on `host`.
    fn placed_on(host: &str) -> PlacementDecision {
        PlacementDecision {
            provider_instance: None,
            provider_workspace_root: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: "test-policy".to_string(),
            target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.to_string() },
            refused_candidates: vec![],
            viable_not_selected: vec![],
            allocation: None,
        }
    }

    /// Admits convoy `name` at `home`, placed on `target_host` when one is named, and lands it when
    /// `phase` is Landed; returns the launch.
    async fn create_convoy(home: &EngineHome, name: &str, phase: ConvoyPhase, target_host: Option<&str>) -> String {
        let mut draft = convoy(name, convoy_spec(), single_agent("coder"));
        draft.admission_mut().expect("started").placement_decision = target_host.map(placed_on);
        let launch = home.launch(draft).await;
        if phase == ConvoyPhase::Landed {
            land_convoy(home, &launch).await;
        }
        launch
    }

    /// Lands `launch` at `home`: its work kept and the launch delivered.
    async fn land_convoy(home: &EngineHome, launch: &str) {
        land(&home.convoys.path(), &home.convoy(launch).launch).await;
    }

    async fn create_host(hosts: &dyn KindKeyed<Host>) {
        hosts
            .create(NAMESPACE, &InputMeta::builder().name("test-host".to_string()).build(), HostSpec::default())
            .await
            .expect("create host");
    }

    /// What the inhibitor follows at `home`, as the daemon hands it.
    fn reads(home: &EngineHome) -> SleepInhibitorReads {
        SleepInhibitorReads { lifecycles: Arc::clone(home.convoys.reads()), hosts: home.reads().keyed(), namespace: NAMESPACE.to_string() }
    }

    fn host_record(home: &EngineHome) -> HostHealthRecord {
        HostHealthRecord { hosts: home.reads().keyed(), namespace: NAMESPACE.to_string(), host_id: "test-host".to_string() }
    }

    /// Waits for the inhibitor to release, every state before the release a hold. The work that
    /// releases it reaches the inhibitor as several watch events, in no fixed order: a landing is
    /// two writes, its work kept and then its launch delivered, and a feed pass between them shows
    /// the convoy kept but not yet terminal; a vessel's release changes both its own view and its
    /// convoy's, which is composed with its vessels. The inhibitor holds until the last of them.
    async fn held_until_released(states: &mut mpsc::UnboundedReceiver<bool>) {
        while next_state(states).await {}
    }

    async fn next_state(states: &mut mpsc::UnboundedReceiver<bool>) -> bool {
        tokio::time::timeout(Duration::from_secs(1), states.recv())
            .await
            .expect("timed out waiting for inhibitor state")
            .expect("inhibitor state channel closed")
    }

    #[tokio::test]
    #[ignore = "the engine Host does not carry sleep_inhibition yet; the carry (#3108) un-ignores it"]
    async fn startup_reacquires_for_an_existing_active_convoy() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&backend, "active", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await, "uncertain startup must hold");
        assert!(next_state(&mut rx).await);
        assert_eq!(
            hosts.get(NAMESPACE, "test-host").await.expect("get host").status.expect("host status").sleep_inhibition,
            SleepInhibitionHealth::Held
        );
        task.abort();
    }

    #[tokio::test]
    async fn releases_only_after_the_last_convoy_becomes_terminal() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        let first = create_convoy(&backend, "first", ConvoyPhase::Active, Some("test-host")).await;
        let second = create_convoy(&backend, "second", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));
        assert!(next_state(&mut rx).await);
        assert!(next_state(&mut rx).await);

        land_convoy(&backend, &first).await;
        assert!(next_state(&mut rx).await);

        land_convoy(&backend, &second).await;
        held_until_released(&mut rx).await;
        task.abort();
    }

    #[tokio::test]
    async fn remotely_dispatched_convoy_placed_here_holds_inhibition() {
        let local = EngineHome::open("test-host");
        let remote = EngineHome::open("dispatch-host");
        let hosts = local.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&remote, "remote", ConvoyPhase::Active, Some("test-host")).await;
        remote.replicate_to(&local);
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&local),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await);
        assert!(next_state(&mut rx).await);
        task.abort();
    }

    #[tokio::test]
    async fn locally_dispatched_convoy_placed_elsewhere_does_not_hold_inhibition() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&backend, "remote-work", ConvoyPhase::Active, Some("other-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await);
        assert!(!next_state(&mut rx).await);
        task.abort();
    }

    // Behaviour (#5633): a standing role's convoy opens before its crew is placed, and may hold any
    // host until then. One that starts elsewhere lets this host sleep.
    #[tokio::test]
    async fn a_standing_convoy_that_starts_elsewhere_releases_this_host() {
        let backend = EngineHome::open("test-host");
        create_host(&*backend.reads().keyed::<Host>()).await;
        let path = backend.convoys.path();
        let opened = open_role(&path, "flotilla", "governor").await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));
        assert!(next_state(&mut rx).await, "uncertain startup must hold");
        assert!(next_state(&mut rx).await, "its crew may start here");

        let mut configured = convoy(&opened, convoy_spec(), single_agent("governor"));
        let admission = configured.admission_mut().expect("started");
        admission.standing = Some(StandingAdmission::builder().project_ref("flotilla".into()).role("governor".into()).build());
        admission.placement_decision = Some(placed_on("other-host"));
        path.start(&backend.convoy(&opened).launch, &configured, &[]).await.expect("start its crew");
        held_until_released(&mut rx).await;
        task.abort();
    }

    #[tokio::test]
    async fn unknown_placement_holds_until_the_convoy_lands() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        let unplaced = create_convoy(&backend, "unplaced", ConvoyPhase::Active, None).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await);
        assert!(next_state(&mut rx).await);
        land_convoy(&backend, &unplaced).await;
        held_until_released(&mut rx).await;
        task.abort();
    }

    #[tokio::test]
    async fn local_vessel_holds_after_its_convoy_no_longer_requires_inhibition() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        let launch = create_convoy(&backend, "winding-down", ConvoyPhase::Landed, Some("test-host")).await;
        let engine_vessels = &backend.engine.engine.vessels;
        let followed = engine_vessels.vessels.follow(std::sync::Arc::clone(backend.service())).expect("follow the vessels");
        let vessel = engine_vessels.request(&launch, "work", "test-host");
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await);
        assert!(next_state(&mut rx).await);
        engine_vessels.step(&vessel, VesselStep::Released);
        held_until_released(&mut rx).await;
        task.abort();
        followed.abort();
    }

    #[test]
    fn three_consecutive_failures_escalate_sleep_inhibition_health() {
        let mut tracker = InhibitionHealthTracker::default();

        let first = tracker.observe(Err("polkit denied".to_string())).changed.expect("first failure should publish");
        assert!(matches!(first, SleepInhibitionHealth::Acquiring { consecutive_failures: 1, .. }));

        let second = tracker.observe(Err("polkit denied".to_string())).changed.expect("second failure should publish");
        assert!(matches!(second, SleepInhibitionHealth::Acquiring { consecutive_failures: 2, .. }));

        let third = tracker.observe(Err("polkit denied".to_string())).changed.expect("third failure should publish");
        assert_eq!(third, SleepInhibitionHealth::Failed { consecutive_failures: FAILURE_THRESHOLD, message: "polkit denied".to_string() });

        assert!(tracker.observe(Err("polkit denied".to_string())).changed.is_none(), "identical failures should stay deduplicated");
        assert_eq!(tracker.retry_interval(), Some(FAILED_RETRY_INTERVAL));
    }

    #[tokio::test]
    async fn active_work_does_not_require_inhibition_when_the_host_cannot_sleep() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&backend, "active", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::unavailable(),
        ));

        assert!(!next_state(&mut rx).await, "incapable host must not inhibit during startup");
        assert!(!next_state(&mut rx).await, "active work must not inhibit an incapable host");
        let status = hosts.get(NAMESPACE, "test-host").await.expect("get host").status.expect("host status");
        assert_eq!(status.sleep_inhibition, SleepInhibitionHealth::NotRequired);
        assert!(status.conditions.iter().all(|condition| condition.condition_type != "SleepInhibition"));
        task.abort();
    }

    #[tokio::test]
    #[ignore = "the engine Host does not carry sleep_inhibition yet; the carry (#3108) un-ignores it"]
    async fn capability_probe_failure_conservatively_requires_inhibition() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&backend, "active", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            RecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::failing(),
        ));

        assert!(next_state(&mut rx).await, "uncertain startup must inhibit when capability detection fails");
        assert!(next_state(&mut rx).await, "active work must inhibit when capability detection fails");
        assert_eq!(
            hosts.get(NAMESPACE, "test-host").await.expect("get host").status.expect("host status").sleep_inhibition,
            SleepInhibitionHealth::Held
        );
        task.abort();
    }

    struct LosableInhibitor {
        states: mpsc::UnboundedSender<bool>,
        losses: mpsc::UnboundedReceiver<()>,
    }

    #[async_trait]
    impl SleepInhibitor for LosableInhibitor {
        async fn maintain(&mut self, required: bool) -> Result<SleepInhibitionHealth, String> {
            self.states.send(required).map_err(|_| "test receiver closed".to_string())?;
            Ok(SleepInhibitionHealth::Held)
        }

        async fn lost(&mut self) {
            self.losses.recv().await.expect("the test's end of the losses");
        }
    }

    // A held inhibitor is taken again as it is lost, and not looked at while it is held.
    #[tokio::test(start_paused = true)]
    async fn an_inhibitor_is_taken_again_only_as_it_is_lost() {
        let backend = EngineHome::open("test-host");
        create_host(&*backend.reads().keyed::<Host>()).await;
        create_convoy(&backend, "active", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (lose, losses) = mpsc::unbounded_channel();
        let inhibitor = LosableInhibitor { states: tx, losses };
        let task =
            tokio::spawn(run_with_inhibitor(reads(&backend), "test-host".to_string(), inhibitor, FixedSleepCapabilityProbe::available()));
        assert!(next_state(&mut rx).await && next_state(&mut rx).await, "held at the start");
        // The convoy's own start is a change it looks at.
        tokio::time::sleep(Duration::from_secs(1)).await;
        while rx.try_recv().is_ok() {}

        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert!(rx.try_recv().is_err(), "looked at while held");
        let before = tokio::time::Instant::now();
        lose.send(()).expect("the inhibitor");
        assert!(next_state(&mut rx).await);
        assert_eq!(before.elapsed(), Duration::ZERO, "it waited before taking it again");
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "the engine Host does not carry sleep_inhibition yet; the carry (#3108) un-ignores it"]
    async fn sleep_capable_host_with_failing_inhibitor_becomes_degraded() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        create_convoy(&backend, "active", ConvoyPhase::Active, Some("test-host")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();

        let task = tokio::spawn(run_with_inhibitor(
            reads(&backend),
            "test-host".to_string(),
            FailingRecordingInhibitor { states: tx },
            FixedSleepCapabilityProbe::available(),
        ));

        assert!(next_state(&mut rx).await);
        assert!(next_state(&mut rx).await);
        tokio::time::advance(ACQUISITION_RETRY_INTERVAL).await;
        assert!(next_state(&mut rx).await);
        tokio::task::yield_now().await;

        let status = hosts.get(NAMESPACE, "test-host").await.expect("get host").status.expect("host status");
        assert_eq!(
            status.sleep_inhibition,
            SleepInhibitionHealth::Failed { consecutive_failures: FAILURE_THRESHOLD, message: "polkit denied".to_string() }
        );
        assert!(status.conditions.iter().any(|condition| condition.condition_type == "SleepInhibition"));
        task.abort();
    }

    #[tokio::test]
    #[ignore = "the engine Host does not carry sleep_inhibition yet; the carry (#3108) un-ignores it"]
    async fn persistent_failure_publishes_a_host_condition_that_recovery_clears() {
        let backend = EngineHome::open("test-host");
        let hosts = backend.reads().keyed::<Host>();
        create_host(&*hosts).await;
        let mut inhibitor = ScriptedInhibitor {
            results: VecDeque::from([
                Err("polkit denied".to_string()),
                Err("polkit denied".to_string()),
                Err("polkit denied".to_string()),
                Ok(SleepInhibitionHealth::Held),
            ]),
        };
        let mut tracker = InhibitionHealthTracker::default();

        for _ in 0..FAILURE_THRESHOLD {
            maintain_and_publish(&mut inhibitor, true, &mut tracker, &host_record(&backend))
                .await
                .expect("publish sleep inhibition health");
        }

        let failed = hosts.get(NAMESPACE, "test-host").await.expect("get failed host").status.expect("failed host status");
        assert_eq!(
            failed.sleep_inhibition,
            SleepInhibitionHealth::Failed { consecutive_failures: FAILURE_THRESHOLD, message: "polkit denied".to_string() }
        );
        assert_eq!(failed.conditions.len(), 1);
        assert_eq!(failed.conditions[0].condition_type, "SleepInhibition");
        assert_eq!(failed.conditions[0].reason, "InhibitorNotHeld");
        assert!(failed.conditions[0].message.contains("sleep inhibition required but not held"));
        assert!(failed.conditions[0].message.contains("polkit denied"));

        maintain_and_publish(&mut inhibitor, true, &mut tracker, &host_record(&backend)).await.expect("publish sleep inhibition recovery");

        let recovered = hosts.get(NAMESPACE, "test-host").await.expect("get recovered host").status.expect("recovered host status");
        assert_eq!(recovered.sleep_inhibition, SleepInhibitionHealth::Held);
        assert!(recovered.conditions.iter().all(|condition| condition.condition_type != "SleepInhibition"));
    }

    #[tokio::test]
    async fn immediate_child_exit_is_an_acquisition_failure_with_stderr() {
        let mut inhibitor = SystemSleepInhibitor::default();

        let error = inhibitor
            .acquire_command(InhibitorCommand {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "echo 'polkit denied' >&2; exit 1".to_string()],
                verification: InhibitorVerification::ProcessAlive,
            })
            .await
            .expect_err("immediate exit should fail acquisition");

        assert!(error.contains("exited during acquisition confirmation with exit status: 1"), "{error}");
        assert!(error.contains("polkit denied"), "{error}");
        assert!(inhibitor.child.is_none());
    }

    #[tokio::test]
    async fn external_verification_command_is_bounded_by_a_timeout() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);

        let error = command_output_with_timeout(command, Duration::from_millis(10), "test verification")
            .await
            .expect_err("slow verification should time out");

        assert!(error.contains("test verification: timed out"), "{error}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_falls_back_from_logind_sleep_to_desktop_and_idle_inhibition() {
        let commands = platform_inhibitor_commands(42).expect("Linux inhibitor commands");
        assert_eq!(commands.len(), 3);

        assert_eq!(commands[0].program, "systemd-inhibit");
        assert!(commands[0].args.iter().any(|arg| arg == "--what=sleep"));
        assert!(commands[0].args.iter().any(|arg| arg == "--mode=block"));

        assert_eq!(commands[1].program, "kde-inhibit");
        assert!(commands[1].args.iter().any(|arg| arg == "--power"));
        assert!(commands[1].args.iter().any(|arg| arg == "42"));
        assert_eq!(commands[1].verification, InhibitorVerification::KdePowerManagement);

        assert_eq!(commands[2].program, "systemd-inhibit");
        assert!(commands[2].args.iter().any(|arg| arg == "--what=idle"));

        for command in [&commands[0], &commands[2]] {
            assert!(command.args.iter().any(|arg| arg == "--pid=42"));
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_sleep_capability_classifies_containers_and_kernel_states() {
        assert_eq!(classify_linux_sleep_capability(true, Some("freeze mem disk")), SleepCapability::Unavailable);
        assert_eq!(classify_linux_sleep_capability(false, None), SleepCapability::Unavailable);
        assert_eq!(classify_linux_sleep_capability(false, Some("  \n")), SleepCapability::Unavailable);
        assert_eq!(classify_linux_sleep_capability(false, Some("freeze mem disk")), SleepCapability::Available);
        // #3206: a container without systemd-detect-virt is still recognised.
        assert!(container_marker_present(|path| path == "/.dockerenv"));
        assert!(container_marker_present(|path| path == "/run/.containerenv"));
        assert!(!container_marker_present(|_| false));
    }
}
