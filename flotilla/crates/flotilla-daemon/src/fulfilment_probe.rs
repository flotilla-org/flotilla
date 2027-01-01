//! Independent availability observations. Account/model entitlement is unknown:
//! only actual crew work uses the selected credential and may spend model turns.
use std::{collections::BTreeMap, future::Future, path::Path, sync::Mutex, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_agent::adapter::Harness;
use flotilla_environment::environment::{EnvironmentProvider, VesselError};
use flotilla_provider_runtime::{execution_context::ObservationContext, ChannelLabel, CommandOutput, CommandRunner, EnvVars};
use flotilla_resources::{
    capabilities::{CapabilityDeclarations, SoughtCapability},
    CapabilityFinding, ConditionValue, FulfilmentFacts, FulfilmentGrant, FulfilmentKindSpec, FulfilmentRealisation, HarnessFacts,
    ModelProbeState, PlacedImageIdentity, Platform,
};

const TOOLCHAINS: &[&str] = &["rustc", "cargo", "node", "python3"];

pub(crate) struct DetectionTarget<'a> {
    pub(crate) image: Option<&'a str>,
    pub(crate) provider: &'a dyn EnvironmentProvider,
    /// The host's local image store, when it has one. Observation never pulls.
    pub(crate) images: Option<&'a dyn flotilla_environment::environment::LocalImageCache>,
    /// The target's prepared base layer: what its crews run with, minus
    /// their account material.
    pub(crate) context: &'a ObservationContext,
    /// The harnesses to look for: the built-in ones and those registered adapters contribute.
    pub(crate) harnesses: &'a [Harness],
    /// Adapter → version of the pinned harnesses this target's crews are given (#4093): an
    /// SSH host's crews run the delivered pin, never what the host has installed.
    pub(crate) pinned_harnesses: &'a BTreeMap<String, String>,
    /// The capabilities to look for, each by the probe it declares.
    pub(crate) capabilities: &'a CapabilityDeclarations,
    /// Gathers why each command asked there gave no answer: what it looks for is then unknown.
    pub(crate) unanswered: &'a Mutex<Vec<String>>,
}

/// `answer`, or that `binary` gave none in the time an observation has.
pub(crate) async fn in_time<T>(binary: &str, answer: impl Future<Output = Result<T, VesselError>>) -> Result<T, VesselError> {
    let late = |_| Err(VesselError::Unanswered(format!("timed out observing {binary}")));
    tokio::time::timeout(Duration::from_secs(15), answer).await.unwrap_or_else(late)
}

async fn run_in_realisation(
    target: &DetectionTarget<'_>,
    devices: &[String],
    binary: &str,
    args: &[&str],
    scratch: &Path,
) -> Result<CommandOutput, VesselError> {
    let refused = || VesselError::Refused("environment provider has no tool detection capability".into());
    let detection = target.provider.detection().ok_or_else(refused)?;
    let answer = in_time(binary, detection.detect(target.image, devices, target.context, binary, args, scratch)).await;
    if let Err(VesselError::Unanswered(error)) = &answer {
        target.unanswered.lock().expect("unanswered probes").push(error.clone());
    }
    answer
}

/// What earlier looks at the same image, or the same host, found.
#[derive(Clone, Copy)]
pub(crate) struct Known<'a>(pub(crate) Option<&'a FulfilmentFacts>);

impl<'a> Known<'a> {
    /// What `previous` still says where `image` is what is looked at now. What an image holds does
    /// not change; facts of another image, or of one that was not there, say nothing of it.
    pub(crate) fn of(previous: Option<&'a FulfilmentFacts>, image: Option<&str>) -> Self {
        Self(
            previous
                .filter(|facts| facts.image.as_ref().map(|image| image.image_ref.as_str()) == image && facts.image_present != Some(false)),
        )
    }

    /// The same, now that the image is known to be `found`: a tag may name another than it did.
    fn still(self, found: &PlacedImageIdentity) -> Self {
        let held = |facts: &FulfilmentFacts| facts.image.as_ref().and_then(|image| image.local_image_id.clone());
        Self(self.0.filter(|facts| held(facts).as_ref() == Some(&found.local_image_id)))
    }

    /// The version of `item` it knows, none of one it knows is not there; nothing where it does
    /// not know.
    fn version(self, item: &str) -> Option<Option<String>> {
        let facts = self.0.filter(|facts| facts.unknown(item).is_none())?;
        let harness = item.strip_prefix("harness:").and_then(|name| facts.harnesses.get(name)).map(|harness| harness.version.clone());
        Some(harness.or_else(|| item.strip_prefix("toolchain:").and_then(|name| facts.toolchains.get(name).cloned())))
    }

    pub(crate) fn finding(self, capability: &str) -> Option<CapabilityFinding> {
        self.0?.capabilities.get(capability).filter(|finding| finding.value != ConditionValue::Unknown).cloned()
    }

    fn gui_session(self) -> Option<bool> {
        self.0.filter(|facts| facts.unknown(&FulfilmentGrant::gui_session().0).is_none()).map(|facts| facts.gui_session_logged_in)
    }

    /// Whether these looks are left to finish, so only what they did not learn is looked for.
    fn unfinished(self) -> bool {
        self.0.is_some_and(|facts| {
            facts.observed_at == UNFINISHED && facts.capabilities.values().any(|finding| finding.reason == CapabilityFinding::UNANSWERED)
        })
    }
}

/// When facts were observed that a look is still to complete: never recent, so the next pass looks.
pub(crate) const UNFINISHED: DateTime<Utc> = DateTime::UNIX_EPOCH;

fn harness_version(stdout: &str) -> String {
    stdout
        .split_whitespace()
        .map(|token| token.strip_prefix('v').unwrap_or(token))
        .find(|token| token.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or_default()
        .to_string()
}

/// The version the harness at `binary` reports where `runner` runs it.
pub(crate) async fn reported_harness_version(runner: &dyn CommandRunner, binary: &str) -> Result<String, String> {
    let asked = runner.run_output(binary, &["--version"], Path::new("/"), &ChannelLabel::Default);
    let output = tokio::time::timeout(Duration::from_secs(15), asked).await.map_err(|_| format!("timed out running {binary}"))??;
    let version = harness_version(&output.stdout);
    if !output.success() || version.is_empty() {
        return Err(format!("{binary} --version named none: {}{}", output.stdout.trim(), output.stderr.trim()));
    }
    Ok(version)
}

/// How a tool's version is read from what its `--version` printed.
type ReadVersion = fn(&CommandOutput) -> String;

/// What a look for a tool found: its version, or none where it is not there; or why that is unknown.
type Look = Result<Option<String>, CapabilityFinding>;

/// What is found of each of `tools` (its item, its binary, and how its `--version` is read) in the
/// target, by item. One whose look got no answer is as it was known to be before, or unknown.
async fn tools_found(
    target: &DetectionTarget<'_>,
    tools: Vec<(String, &str, ReadVersion)>,
    known: Known<'_>,
    scratch: &Path,
) -> Vec<(String, Look)> {
    futures::future::join_all(tools.into_iter().map(|(item, binary, version)| async move {
        if let Some(found) = known.version(&item).filter(|_| known.unfinished()) {
            return (item, Ok(found));
        }
        let look = match run_in_realisation(target, &[], binary, &["--version"], scratch).await {
            Ok(output) => Ok(Some(version(&output)).filter(|version| output.success() && !version.is_empty())),
            Err(error) => known.version(&item).ok_or_else(|| unmade(&error)),
        };
        (item, look)
    }))
    .await
}

/// Source: the pin of a harness the target's crews are given, else the target
/// provider's isolated --version output of each harness and toolchain. No login or model request
/// participates; a harness that answers without a version is not there.
async fn tool_facts(target: &DetectionTarget<'_>, known: Known<'_>, scratch: &Path, facts: &mut FulfilmentFacts) {
    // A pin's models stay unknown, as a probed harness's do: availability never asks for models.
    let of_version = |version: String| HarnessFacts { version, models: BTreeMap::new() };
    facts.harnesses = target.pinned_harnesses.iter().map(|(adapter, version)| (adapter.clone(), of_version(version.clone()))).collect();
    let harnesses = target.harnesses.iter().filter(|harness| !target.pinned_harnesses.contains_key(harness.adapter));
    let harnesses = harnesses.map(|harness| {
        let version: ReadVersion = |output| harness_version(&output.stdout);
        (format!("harness:{}", harness.adapter), harness.binary, version)
    });
    let toolchains = TOOLCHAINS.iter().map(|tool| {
        let version: ReadVersion =
            |output| output.stdout.lines().next().or_else(|| output.stderr.lines().next()).unwrap_or_default().trim().to_owned();
        (format!("toolchain:{tool}"), *tool, version)
    });
    for (item, look) in tools_found(target, harnesses.chain(toolchains).collect(), known, scratch).await {
        let (version, name) = match look {
            Ok(None) => continue,
            Ok(Some(version)) => (version, item.split_once(':').map_or("", |(_, name)| name).to_owned()),
            Err(unknown) => {
                facts.capabilities.insert(item, unknown);
                continue;
            }
        };
        if item.starts_with("harness:") {
            facts.harnesses.insert(name, of_version(version));
        } else {
            facts.toolchains.insert(name, version);
        }
    }
}

/// What the local image store says of the target's image.
enum ImageLook {
    /// There is no store, or no image, to ask about.
    Unasked,
    Found(PlacedImageIdentity),
    Absent,
    /// The store answered, but not with what it holds.
    Failed,
    /// The store gave no answer, so its engine runs nothing either.
    Silent,
}

/// Source: the host's local image inventory; observation never pulls.
async fn image_fact(target: &DetectionTarget<'_>) -> ImageLook {
    let Some((cache, image)) = target.images.zip(target.image) else { return ImageLook::Unasked };
    match tokio::time::timeout(Duration::from_secs(15), cache.inspect_reference(image)).await {
        Ok(Ok(Some(identity))) => ImageLook::Found(identity),
        Ok(Ok(None)) => ImageLook::Absent,
        Ok(Err(_)) => ImageLook::Failed,
        Err(_) => ImageLook::Silent,
    }
}

/// Source: display environment, or the target host's launchd GUI domain.
async fn gui_fact(spec: &FulfilmentKindSpec, target: &DetectionTarget<'_>, env: &dyn EnvVars, scratch: &Path) -> Result<bool, VesselError> {
    if !matches!(spec.realisation, FulfilmentRealisation::HostDirect) {
        return Ok(false);
    }
    if env.get("DISPLAY").is_some() || env.get("WAYLAND_DISPLAY").is_some() {
        return Ok(true);
    }
    if spec.grants.contains(&FulfilmentGrant::platform(Platform::Macos.to_string())) {
        let output = run_in_realisation(target, &[], "id", &["-u"], scratch).await?;
        let uid = output.stdout.trim();
        if output.success() && uid.parse::<u32>().is_ok() {
            let session = run_in_realisation(target, &[], "launchctl", &["print", &format!("gui/{uid}")], scratch).await?;
            return Ok(session.success());
        }
    }
    Ok(false)
}

/// A finding's text in one line a refusal can quote: it takes no backticks, which mark a refusal's
/// needs, and no more than a person reads there.
fn told(text: &str) -> String {
    const LONGEST: usize = 200;
    text.trim().replace('`', "'").chars().take(LONGEST).collect()
}

pub(crate) fn not_observed(reason: &str, message: &str) -> CapabilityFinding {
    CapabilityFinding { value: ConditionValue::Unknown, reason: reason.into(), message: told(message) }
}

/// The finding of a look that was not made, for `error`.
pub(crate) fn unmade(error: &VesselError) -> CapabilityFinding {
    match error {
        VesselError::Unanswered(error) => not_observed(CapabilityFinding::UNANSWERED, error),
        VesselError::Refused(error) => not_observed("NotObserved", error),
    }
}

/// Everything a look at the target would find out of `spec`'s kind, unknown for `error`.
pub(crate) fn nothing_known<'a>(
    spec: &FulfilmentKindSpec,
    harnesses: impl IntoIterator<Item = &'a Harness>,
    capabilities: &CapabilityDeclarations,
    error: &VesselError,
) -> BTreeMap<String, CapabilityFinding> {
    let harnesses = harnesses.into_iter().map(|harness| format!("harness:{}", harness.adapter));
    let toolchains = TOOLCHAINS.iter().map(|tool| format!("toolchain:{tool}"));
    let gui = matches!(spec.realisation, FulfilmentRealisation::HostDirect).then(|| FulfilmentGrant::gui_session().0);
    let sought = capabilities.probed().map(|sought| sought.name.to_owned());
    let unknown = harnesses.chain(toolchains).chain(gui).chain(sought).map(|item| (item, unmade(error))).collect();
    capabilities.with_units(unknown)
}

/// What a declared command that ran and failed says is not there: its last line.
fn not_found(program: &str, output: &CommandOutput) -> CapabilityFinding {
    let said = [&output.stderr, &output.stdout].into_iter().find_map(|text| text.trim().lines().last());
    let said = said.map_or_else(|| format!("{program} failed and said nothing"), str::to_owned);
    CapabilityFinding { value: ConditionValue::False, reason: "NotFound".into(), message: told(&said) }
}

/// Source: the capability's declared look, run on the host itself. Where it fails, nothing is
/// there for the probe to find, and its image is not worth building.
pub(crate) async fn look(sought: &SoughtCapability<'_>, runner: &dyn CommandRunner, scratch: &Path) -> Result<(), CapabilityFinding> {
    let Some((program, args)) = sought.look.split_first() else { return Ok(()) };
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match tokio::time::timeout(Duration::from_secs(15), runner.run_output(program, &args, scratch, &ChannelLabel::Default)).await {
        Ok(Ok(output)) if output.success() => Ok(()),
        Ok(Ok(output)) => Err(not_found(program, &output)),
        Ok(Err(error)) => Err(unmade(&VesselError::Unanswered(error))),
        Err(_) => Err(unmade(&VesselError::Unanswered(format!("timed out running {program}")))),
    }
}

/// Source: the capability's declared probe, run where the target's crews would be. It prints what
/// it found, or fails with its last line saying why; one that could not run finds nothing out.
pub(crate) async fn capability_finding(target: &DetectionTarget<'_>, sought: &SoughtCapability<'_>, scratch: &Path) -> CapabilityFinding {
    let args = sought.arguments.iter().map(String::as_str).collect::<Vec<_>>();
    finding_of(sought.program, run_in_realisation(target, sought.devices, sought.program, &args, scratch).await)
}

/// What the answer of a declared probe's `program` says.
pub(crate) fn finding_of(program: &str, answer: Result<CommandOutput, VesselError>) -> CapabilityFinding {
    match answer {
        Ok(output) if output.success() => CapabilityFinding {
            value: ConditionValue::True,
            reason: "Found".into(),
            message: told(output.stdout.trim().lines().next().unwrap_or_default()),
        },
        Ok(output) => not_found(program, &output),
        Err(error) => unmade(&error),
    }
}

/// What is found of each capability with a probe, in the target's environment.
async fn capability_findings(
    target: &DetectionTarget<'_>,
    known: Known<'_>,
    runner: &dyn CommandRunner,
    scratch: &Path,
) -> BTreeMap<String, CapabilityFinding> {
    let looked = target.capabilities.probed().map(|sought| async move {
        if let Some(found) = known.finding(sought.name).filter(|_| known.unfinished()) {
            return (sought.name.to_owned(), found);
        }
        let finding = match look(&sought, runner, scratch).await {
            Ok(()) => capability_finding(target, &sought, scratch).await,
            Err(unmet) => unmet,
        };
        let finding = if finding.is_awaited() { known.finding(sought.name).unwrap_or(finding) } else { finding };
        (sought.name.to_owned(), finding)
    });
    target.capabilities.with_units(futures::future::join_all(looked).await.into_iter().collect())
}

/// What is observed of `spec`'s kind in `target`. A look that got no answer leaves what `known`
/// says, or a finding that says it is unknown, and a word in the target's `unanswered`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn probe_kind(
    spec: &FulfilmentKindSpec,
    target: DetectionTarget<'_>,
    known: Known<'_>,
    pool_available: bool,
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
    scratch: &Path,
    model_probes: &mut ModelProbeState,
) -> Result<FulfilmentFacts, String> {
    // Retired request evidence remains decodable but is never fresh evidence.
    *model_probes = ModelProbeState::default();
    let mut facts = FulfilmentFacts {
        image: target.image.map(|image| image.to_string().into()),
        observed_at: flotilla_resources::clock::now(),
        crew_pool_missing: Some(!pool_available),
        ..Default::default()
    };
    let mut known = known;
    if matches!(spec.realisation, FulfilmentRealisation::DockerPerVessel { .. }) {
        match image_fact(&target).await {
            ImageLook::Found(identity) => {
                known = known.still(&identity);
                facts.image_present = Some(true);
                if let Some(image) = facts.image.as_mut() {
                    image.local_image_id = Some(identity.local_image_id);
                    image.registry_digest = identity.registry_digest;
                }
            }
            ImageLook::Absent => {
                facts.image_present = Some(false);
                return Ok(facts);
            }
            ImageLook::Silent => {
                let error = format!("timed out looking for image {}", target.image.unwrap_or_default());
                target.unanswered.lock().expect("unanswered probes").push(error.clone());
                return Ok(match known.0 {
                    Some(known) => FulfilmentFacts { crew_pool_missing: facts.crew_pool_missing, ..known.clone() },
                    None => {
                        let error = VesselError::Unanswered(error);
                        FulfilmentFacts { capabilities: nothing_known(spec, target.harnesses, target.capabilities, &error), ..facts }
                    }
                });
            }
            // What is known stays that of the image it was found in.
            ImageLook::Failed => {
                if let Some(known) = known.0 {
                    (facts.image, facts.image_present) = (known.image.clone(), known.image_present);
                }
            }
            ImageLook::Unasked => {}
        }
    }
    let mut tools = FulfilmentFacts::default();
    let ((), gui, capabilities) = tokio::join!(
        tool_facts(&target, known, scratch, &mut tools),
        gui_fact(spec, &target, env, scratch),
        capability_findings(&target, known, runner, scratch)
    );
    facts.capabilities = capabilities;
    facts.capabilities.extend(tools.capabilities);
    facts.harnesses = tools.harnesses;
    facts.toolchains = tools.toolchains;
    facts.gui_session_logged_in = gui.or_else(|error| known.gui_session().ok_or(error)).unwrap_or_else(|error| {
        facts.capabilities.insert(FulfilmentGrant::gui_session().0, unmade(&error));
        false
    });
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_agent::adapter::built_in_harnesses;
    use flotilla_discovery_testkit::{DiscoveryMockRunner, TestEnvVars};
    use flotilla_environment::environment::{command_provider, EnvironmentInput, EnvironmentProvisionError};
    use std::sync::{Arc, Mutex};

    /// The command the isolation shell runs: after its root, the counted
    /// base-layer words and the counted account homes.
    fn observed_command<'a>(args: &'a [&'a str]) -> Option<&'a [&'a str]> {
        let mut index = args.iter().position(|arg| *arg == "flotilla-observation")? + 2;
        for _ in 0..2 {
            index += args[index].parse::<usize>().expect("word count") + 1;
        }
        Some(&args[index..])
    }

    // Subprocess seam: unwrap only the provider's isolated observation shell.
    // Any model-turn command or ambient token/profile read fails immediately.
    #[derive(Default)]
    struct NoInference {
        calls: Mutex<Vec<String>>,
        slow_tool: bool,
        missing_image: bool,
        inference_requests: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl CommandRunner for NoInference {
        async fn run(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            panic!("unexpected request or credential read")
        }
        async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            let harness_args = observed_command(args).unwrap_or(args);
            if harness_args.iter().any(|arg| ["--model", "--print", "-p", "/messages", "/completions"].contains(arg)) {
                self.inference_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err("automatic inference forbidden".into());
            }
            if cmd == "rm" {
                return Ok(CommandOutput { stdout: String::new(), stderr: String::new(), exit_code: Some(0) });
            }
            if cmd == "docker" && args.contains(&"{{json .Config.Env}}") {
                return Ok(CommandOutput { stdout: r#"["PATH=/usr/bin:/bin"]"#.into(), stderr: String::new(), exit_code: Some(0) });
            }
            if cmd == "docker" && args.first() == Some(&"image") {
                return if self.missing_image {
                    Ok(CommandOutput { stdout: String::new(), stderr: "Error: No such image: crew:test".into(), exit_code: Some(1) })
                } else {
                    Err("inventory unknown".into())
                };
            }
            if cmd == "docker" && args.first() == Some(&"rm") {
                return Ok(CommandOutput { stdout: String::new(), stderr: String::new(), exit_code: Some(0) });
            }
            assert!(cmd == "env" || cmd == "docker");
            let observed = observed_command(args).expect("isolated shell");
            let binary = observed[0];
            assert_eq!(&observed[1..], &["--version"], "no model request may be used for availability");
            self.calls.lock().expect("calls").push(binary.into());
            if binary == "rustc" && self.slow_tool {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            let stdout = match binary {
                "claude" => "2.1.300 (Claude Code)",
                "codex" => "codex-cli 0.160.0",
                "contributed-crew" => "contributed-crew 3.1.0",
                "node" => "v24.0.0",
                _ => return Err("unavailable".into()),
            };
            Ok(CommandOutput { stdout: stdout.into(), stderr: String::new(), exit_code: Some(0) })
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            panic!("no credential discovery")
        }
    }

    // Unknown entitlement never causes inference; unrelated availability and
    // capacity facts survive errors, missing tools, and a timed-out tool.
    #[tokio::test(start_paused = true)]
    async fn independent_facts_never_request_models_or_inspect_login() {
        let runner = Arc::new(NoInference { slow_tool: true, ..Default::default() });
        let provider = command_provider(EnvironmentInput::HostDirect, runner.clone());
        let spec = FulfilmentKindSpec::builder()
            .host_ref("ssh-host".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let mut state = ModelProbeState { total_requests: 8, ..Default::default() };
        let facts = probe_kind(
            &spec,
            DetectionTarget {
                image: None,
                provider: provider.as_ref(),
                images: None,
                context: &Default::default(),
                harnesses: &built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &BTreeMap::new(),
                capabilities: &Default::default(),
                unanswered: &Default::default(),
            },
            Known(None),
            false,
            runner.as_ref(),
            &TestEnvVars::new([("HOME", "/fake-operator"), ("ANTHROPIC_API_KEY", "fake-unrelated-account")]),
            Path::new("/tmp/probe"),
            &mut state,
        )
        .await
        .expect("facts");
        assert_eq!(facts.harnesses["claude-code"].version, "2.1.300");
        assert_eq!(facts.harnesses["codex"].version, "0.160.0");
        assert!(facts.harnesses.values().all(|harness| harness.models.is_empty()), "entitlement stays unknown");
        assert_eq!(facts.toolchains["node"], "v24.0.0");
        assert_eq!(facts.crew_pool_missing, Some(true));
        assert_eq!(state, ModelProbeState::default());
        assert_eq!(runner.calls.lock().expect("calls").len(), TOOLCHAINS.len() + built_in_harnesses(&TestEnvVars::default()).count());
        assert_eq!(runner.inference_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        let rustc = facts.unknown("toolchain:rustc").expect("a look that timed out is unknown");
        assert_eq!((rustc.reason.as_str(), rustc.message.as_str()), (CapabilityFinding::UNANSWERED, "observation exceeded its deadline"));
    }

    // #6152: once an unfinished look at a target is taken up again, only what it did not learn is
    // looked for; a look that fails takes nothing from what a finished one learnt.
    #[tokio::test(start_paused = true)]
    async fn an_unfinished_look_is_finished_and_a_failed_one_takes_nothing() {
        let spec = FulfilmentKindSpec::builder()
            .host_ref("host".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let harnesses = built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>();
        let look = async |slow_tool, known: Option<&FulfilmentFacts>| {
            let runner = Arc::new(NoInference { slow_tool, ..Default::default() });
            let provider = command_provider(EnvironmentInput::HostDirect, runner.clone());
            let unanswered = Mutex::default();
            let target = DetectionTarget {
                image: None,
                provider: provider.as_ref(),
                images: None,
                context: &Default::default(),
                harnesses: &harnesses,
                pinned_harnesses: &BTreeMap::new(),
                capabilities: &Default::default(),
                unanswered: &unanswered,
            };
            let (env, scratch) = (TestEnvVars::default(), Path::new("/tmp/probe"));
            let known = Known::of(known, None);
            let facts =
                probe_kind(&spec, target, known, true, runner.as_ref(), &env, scratch, &mut Default::default()).await.expect("facts");
            let mut asked = runner.calls.lock().expect("calls").clone();
            asked.sort();
            (facts, asked, unanswered.into_inner().expect("unanswered").len())
        };
        let (mut facts, ..) = look(true, None).await;
        facts.observed_at = UNFINISHED;
        let (_, asked, _) = look(false, Some(&facts)).await;
        // These gave no answer; `claude`, `codex` and `node` did.
        assert_eq!(asked, ["cargo", "opencode", "python3", "rustc"]);

        facts.observed_at = flotilla_resources::clock::now();
        facts.capabilities.clear();
        facts.toolchains.insert("rustc".into(), "rustc 1.90.0".into());
        let (held, _, unanswered) = look(true, Some(&facts)).await;
        assert!(unanswered > 0, "the look at rustc gave no answer");
        assert_eq!((held.harnesses, held.toolchains, held.capabilities), (facts.harnesses, facts.toolchains, facts.capabilities));
    }

    // What a look knew holds only of the same image: a tag may come to name another.
    #[test]
    fn what_was_known_is_of_one_image() {
        let identity = |id: &str| PlacedImageIdentity { local_image_id: id.into(), registry_digest: None };
        let mut facts = FulfilmentFacts { image: Some("crew:test".to_string().into()), image_present: Some(true), ..Default::default() };
        facts.image.as_mut().expect("image").local_image_id = Some("sha256:a".into());
        let known = Known::of(Some(&facts), Some("crew:test"));
        assert!(known.still(&identity("sha256:a")).0.is_some());
        assert!(known.still(&identity("sha256:b")).0.is_none());
        let unnamed = FulfilmentFacts { image: Some("crew:test".to_string().into()), ..facts.clone() };
        assert!(Known::of(Some(&unnamed), Some("crew:test")).still(&identity("sha256:b")).0.is_none());
        assert!(Known::of(Some(&facts), Some("crew:other")).0.is_none());
        let absent = FulfilmentFacts { image_present: Some(false), ..facts };
        assert!(Known::of(Some(&absent), Some("crew:test")).0.is_none());
    }

    // #4093: a target whose crews are given pinned harnesses reports the pins, and never
    // runs the host's own binaries for them, even where it has a newer one installed.
    #[tokio::test]
    async fn pinned_harnesses_are_reported_at_their_pin_and_not_probed() {
        let runner = Arc::new(NoInference::default());
        let provider = command_provider(EnvironmentInput::HostDirect, runner.clone());
        let spec = FulfilmentKindSpec::builder()
            .host_ref("ssh-host".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let pinned = BTreeMap::from([("claude-code".to_string(), "2.1.287".to_string())]);
        let facts = probe_kind(
            &spec,
            DetectionTarget {
                image: None,
                provider: provider.as_ref(),
                images: None,
                context: &Default::default(),
                harnesses: &built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &pinned,
                capabilities: &Default::default(),
                unanswered: &Default::default(),
            },
            Known(None),
            true,
            runner.as_ref(),
            &TestEnvVars::default(),
            Path::new("/tmp/probe"),
            &mut Default::default(),
        )
        .await
        .expect("facts");
        assert_eq!(facts.harnesses["claude-code"].version, "2.1.287", "the pin, not the installed 2.1.300");
        assert_eq!(facts.harnesses["codex"].version, "0.160.0", "an unpinned harness is still probed");
        let calls = runner.calls.lock().expect("calls").clone();
        assert!(!calls.contains(&"claude".to_string()), "{calls:?}");
        assert!(calls.contains(&"codex".to_string()), "{calls:?}");
    }

    // A harness a registered adapter contributes is looked for beside the built-in ones,
    // under its adapter's id; one no adapter contributes is never asked for.
    #[tokio::test]
    async fn contributed_harnesses_are_probed_under_their_adapter() {
        let runner = Arc::new(NoInference::default());
        let provider = command_provider(EnvironmentInput::HostDirect, runner.clone());
        let spec = FulfilmentKindSpec::builder()
            .host_ref("host".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let contributed = Harness { adapter: "contributed", binary: "contributed-crew", account_access: None };
        for harnesses in [
            built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
            built_in_harnesses(&TestEnvVars::default()).chain([contributed]).collect(),
        ] {
            let facts = probe_kind(
                &spec,
                DetectionTarget {
                    image: None,
                    provider: provider.as_ref(),
                    images: None,
                    context: &Default::default(),
                    harnesses: &harnesses,
                    pinned_harnesses: &BTreeMap::new(),
                    capabilities: &Default::default(),
                    unanswered: &Default::default(),
                },
                Known(None),
                true,
                runner.as_ref(),
                &TestEnvVars::new([("HOME", "/fake-operator")]),
                Path::new("/tmp/probe"),
                &mut ModelProbeState::default(),
            )
            .await
            .expect("facts");
            assert_eq!(
                facts.harnesses.get("contributed").map(|harness| harness.version.as_str()),
                harnesses.contains(&contributed).then_some("3.1.0")
            );
            assert_eq!(facts.harnesses["claude-code"].version, "2.1.300");
        }
    }

    // A failed image inventory cannot suppress independent detection. A
    // confirmed missing image stays absent and is never pulled for observation.
    #[tokio::test]
    async fn image_inventory_unknown_and_absent_have_distinct_effects() {
        for missing_image in [false, true] {
            let runner = Arc::new(NoInference { missing_image, ..Default::default() });
            let provider = command_provider(EnvironmentInput::Docker, runner.clone());
            let images = flotilla_environment::environment::command_image_cache(runner.clone());
            let spec = FulfilmentKindSpec::builder()
                .host_ref("host".into())
                .pool("cleat".into())
                .realisation(FulfilmentRealisation::DockerPerVessel { image: Some("crew:test".into()) })
                .build();
            let facts = probe_kind(
                &spec,
                DetectionTarget {
                    image: Some("crew:test"),
                    provider: provider.as_ref(),
                    images: Some(images.as_ref()),
                    context: &Default::default(),
                    harnesses: &built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                    pinned_harnesses: &BTreeMap::new(),
                    capabilities: &Default::default(),
                    unanswered: &Default::default(),
                },
                Known(None),
                true,
                runner.as_ref(),
                &TestEnvVars::default(),
                Path::new("/tmp/probe"),
                &mut ModelProbeState::default(),
            )
            .await
            .expect("facts");
            assert_eq!(facts.image_present, missing_image.then_some(false));
            assert_eq!(facts.harnesses.is_empty(), missing_image);
            assert_eq!(facts.toolchains.is_empty(), missing_image);
            assert_eq!(facts.crew_pool_missing, Some(false));
            assert_eq!(runner.inference_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
    }

    // Version parsing covers harness banners, optional v, and absent versions.
    #[test]
    fn harness_versions() {
        for (banner, version) in
            [("2.1.283 (Claude Code)", "2.1.283"), ("codex-cli 0.160.0", "0.160.0"), ("tool v2.1.300", "2.1.300"), ("no version", "")]
        {
            assert_eq!(harness_version(banner), version);
        }
    }
    // A provider can lack detection while retaining its real host lifecycle.
    // The wrapper withholds only that optional capability.
    struct WithoutDetection(Arc<dyn EnvironmentProvider>);
    #[async_trait::async_trait]
    impl EnvironmentProvider for WithoutDetection {
        flotilla_discovery_testkit::injected_environment_provider!();
        async fn prepare(
            &self,
            spec: &flotilla_resources::EnvironmentSpec,
            opts: &flotilla_environment::environment::PrepareOpts,
        ) -> Result<flotilla_environment::environment::PreparedEnvironment, flotilla_environment::environment::EnvironmentProvisionError>
        {
            self.0.prepare(spec, opts).await
        }
        async fn provision(
            &self,
            id: flotilla_protocol::EnvironmentId,
            prepared: &flotilla_environment::environment::PreparedEnvironment,
            opts: flotilla_environment::environment::ProvisionOpts,
        ) -> Result<flotilla_environment::environment::EnvironmentHandle, EnvironmentProvisionError> {
            self.0.provision(id, prepared, opts).await
        }
        async fn list(&self) -> Result<Vec<flotilla_environment::environment::EnvironmentHandle>, String> {
            self.0.list().await
        }
        async fn destroy(&self, backing_id: &str) -> Result<(), String> {
            self.0.destroy(backing_id).await
        }
    }

    // ADR 0058: absent optional detection cannot attest tool/harness facts and
    // must not turn a successful host observation into an operational failure.
    #[tokio::test]
    async fn absent_detection_leaves_fulfilment_facts_unknown() {
        let scratch = Path::new("/tmp/flotilla-probe-test");
        let runner = Arc::new(DiscoveryMockRunner::builder().build());
        let provider = WithoutDetection(Arc::new(flotilla_environment::environment::host_direct::HostDirectEnvironmentProvider::new(
            runner.clone(),
            Default::default(),
        )));
        let mut spec = FulfilmentKindSpec::builder()
            .host_ref("host".into())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        spec.realisation = FulfilmentRealisation::HostDirect;
        let mut models = ModelProbeState::default();
        let facts = super::probe_kind(
            &spec,
            DetectionTarget {
                image: None,
                provider: &provider,
                images: None,
                context: &Default::default(),
                harnesses: &built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &BTreeMap::new(),
                capabilities: &Default::default(),
                unanswered: &Default::default(),
            },
            Known(None),
            true,
            runner.as_ref(),
            &TestEnvVars::default(),
            scratch,
            &mut models,
        )
        .await
        .expect("observation succeeds without detection");
        assert!(facts.toolchains.is_empty());
        assert!(facts.harnesses.is_empty());
        assert!(facts.image_present.is_none());
        assert_eq!(facts.crew_pool_missing, Some(false));
        assert!(models.entries.is_empty());
    }
}
