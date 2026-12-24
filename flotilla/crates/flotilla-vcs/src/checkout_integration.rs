//! Checkout integration inspection through VCS and command-runner ports.
use flotilla_resources::checkout_integration::{remote_ref_for_branch, CONVOY_ASSOCIATION_UNAVAILABLE};
use std::{collections::BTreeMap, path::Path};

use flotilla_resources::{
    ChangeRequestMergeability, ChangeRequestObservation, ChangeRequestState, ChangeRequestStatus, CheckoutIntegrationStatus, CheckoutSpec,
    ConditionValue, Convoy, CrewWorkPhase, IntegrationCondition, LandedEvidence, ObservedChangeRequestState, RemoteRefObservation,
    ResourceObject,
};

use crate::vcs::RepositoryRead;
use crate::vcs::Vcs;
use crate::vcs::VcsCheck;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandOutput;
use flotilla_provider_runtime::CommandRunner;

fn checkout_branch_from_spec(spec: &CheckoutSpec) -> &str {
    match spec {
        CheckoutSpec::Worktree(spec) => &spec.r#ref,
        CheckoutSpec::FreshClone(spec) => &spec.r#ref,
        CheckoutSpec::Observed(spec) => &spec.r#ref,
    }
}

fn checkout_base_ref_from_spec(spec: &CheckoutSpec) -> Option<&str> {
    match spec {
        CheckoutSpec::Worktree(spec) => spec.base_ref.as_deref(),
        CheckoutSpec::FreshClone(spec) => spec.base_ref.as_deref(),
        CheckoutSpec::Observed(spec) if spec.is_main => Some(&spec.r#ref),
        CheckoutSpec::Observed(_) => None,
    }
}

/// Inspect a checkout without claiming that a checkout-ref lookup covers its
/// owning convoy. An absent change request therefore cannot produce Landed.
pub async fn inspect_checkout_integration(
    runner: &dyn CommandRunner,
    vcs: &dyn Vcs,
    checkout_path: &Path,
    spec: &CheckoutSpec,
    change_request_id: Option<&str>,
) -> CheckoutIntegrationStatus {
    inspect_checkout_integration_with_association(
        IntegrationProviders { runner, vcs, vessel_clone_url: None, github: None },
        checkout_path,
        spec,
        change_request_id,
        change_request_id.is_some(),
        false,
        None,
    )
    .await
}

/// Replicated change-request facts and the checkout's latched landing metadata.
#[derive(Clone, Copy)]
pub struct ChangeRequestIntegrationInput<'a> {
    pub status: Option<&'a ChangeRequestStatus>,
    pub landed_evidence: Option<&'a LandedEvidence>,
    /// Reads the change request with a named credential; absent, the checkout's runner reads it
    /// with its environment's own `gh` login.
    pub github: Option<GithubRepositoryReader<'a>>,
}

/// A GitHub repository (`owner/name`) and this host's runner of the credential that reads it.
#[derive(Clone, Copy)]
pub struct GithubRepositoryReader<'a> {
    pub runner: &'a dyn CommandRunner,
    pub repository: &'a str,
}

/// Inspect a checkout for settlement after the caller has resolved the
/// convoy's associated change request, if any.
pub async fn inspect_convoy_checkout_integration(
    runner: &dyn CommandRunner,
    vcs: &dyn Vcs,
    checkout_path: &Path,
    spec: &CheckoutSpec,
    convoy: &ResourceObject<Convoy>,
    change_request_id: Option<&str>,
    recorded: ChangeRequestIntegrationInput<'_>,
) -> CheckoutIntegrationStatus {
    let observe_remote_ref = convoy.status.as_ref().is_some_and(|status| {
        status.crew_work.values().flat_map(BTreeMap::values).any(|work| work.phase == CrewWorkPhase::Done && work.claim_evidence.is_some())
    });
    inspect_recorded_checkout_integration(
        runner,
        vcs,
        checkout_path,
        spec,
        RecordedAssociation {
            change_request_id,
            complete: convoy.status.as_ref().is_some_and(|status| status.branch_subject_scan_at.is_some()) || change_request_id.is_some(),
            observe_remote_ref,
        },
        recorded,
    )
    .await
}

/// What a checkout's holder records of its branch's change request: the request, if one is
/// associated; whether the association is complete, so that no request means none exists; and
/// whether the branch's remote ref is observed too.
#[derive(Clone, Copy, Debug)]
pub struct RecordedAssociation<'a> {
    pub change_request_id: Option<&'a str>,
    pub complete: bool,
    pub observe_remote_ref: bool,
}

/// Inspect a checkout for settlement against the replicated observation of its associated change
/// request, as its holder records the association.
pub async fn inspect_recorded_checkout_integration(
    runner: &dyn CommandRunner,
    vcs: &dyn Vcs,
    checkout_path: &Path,
    spec: &CheckoutSpec,
    association: RecordedAssociation<'_>,
    recorded: ChangeRequestIntegrationInput<'_>,
) -> CheckoutIntegrationStatus {
    inspect_checkout_integration_with_association(
        IntegrationProviders { runner, vcs, vessel_clone_url: None, github: None },
        checkout_path,
        spec,
        association.change_request_id,
        association.complete,
        association.observe_remote_ref,
        Some(recorded),
    )
    .await
}

#[derive(Clone, Copy)]
struct IntegrationProviders<'a> {
    runner: &'a dyn CommandRunner,
    vcs: &'a dyn Vcs,
    /// The recorded URL of a host clone a vessel can write, which is never a working directory for gh.
    vessel_clone_url: Option<&'a str>,
    github: Option<GithubRepositoryReader<'a>>,
}

impl IntegrationProviders<'_> {
    /// `gh pr view` from the checkout, where gh finds the repository with host Git.
    /// In a clone a vessel can write, host Git would run what its configuration
    /// names (#4567), so gh runs from `/` and is given the repository.
    async fn pr_view(&self, checkout_path: &Path, id: &str, fields: &str) -> Result<CommandOutput, String> {
        if let Some(GithubRepositoryReader { runner, repository }) = self.github {
            let args = ["pr", "view", id, "--repo", repository, "--json", fields];
            return runner.run_output("gh", &args, Path::new("/"), &ChannelLabel::Default).await;
        }
        match self.vessel_clone_url {
            Some(url) => {
                self.runner
                    .run_output("gh", &["pr", "view", id, "--repo", url, "--json", fields], Path::new("/"), &ChannelLabel::Default)
                    .await
            }
            None => self.runner.run_output("gh", &["pr", "view", id, "--json", fields], checkout_path, &ChannelLabel::Default).await,
        }
    }
}

#[tracing::instrument(name = "checkout_landing_evidence", skip_all)]
async fn inspect_checkout_integration_with_association(
    providers: IntegrationProviders<'_>,
    checkout_path: &Path,
    spec: &CheckoutSpec,
    change_request_id: Option<&str>,
    convoy_association_complete: bool,
    observe_remote_ref: bool,
    recorded_landing: Option<ChangeRequestIntegrationInput<'_>>,
) -> CheckoutIntegrationStatus {
    let observed_at = flotilla_resources::clock::now().to_rfc3339();
    let providers = IntegrationProviders {
        vessel_clone_url: match spec {
            CheckoutSpec::FreshClone(spec) if spec.source_clone_ref.is_some() => Some(spec.url.as_str()),
            _ => None,
        },
        github: recorded_landing.and_then(|recorded| recorded.github),
        ..providers
    };
    let clean = if providers.vessel_clone_url.is_some() {
        let check = match checkout_path.to_str() {
            Some(path) => providers.vcs.local_clone_is_clean(path).await,
            None => VcsCheck::Unknown(vec![format!("local clone path {} is not UTF-8", checkout_path.display())]),
        };
        clean_condition(check, &observed_at)
    } else {
        inspect_clean(providers.vcs, &observed_at).await
    };
    let pushed = inspect_pushed(providers.vcs, recorded_landing.and_then(|recorded| recorded.status), &observed_at).await;
    let (landed, landed_evidence, change_request) = match recorded_landing {
        Some(recorded) => {
            inspect_recorded_landed(
                providers,
                checkout_path,
                checkout_base_ref_from_spec(spec),
                change_request_id,
                recorded,
                convoy_association_complete,
                &observed_at,
            )
            .await
        }
        None => {
            inspect_landed(
                providers,
                checkout_path,
                checkout_base_ref_from_spec(spec),
                change_request_id,
                convoy_association_complete,
                &observed_at,
            )
            .await
        }
    };
    let remote_refs = if observe_remote_ref {
        inspect_remote_ref(providers.vcs, checkout_branch_from_spec(spec), &observed_at).await
    } else {
        BTreeMap::new()
    };
    let head_revision = match providers.vcs.read_repository(checkout_path, RepositoryRead::HeadRevision).await {
        Ok(revision) => Some(revision.trim().to_string()).filter(|revision| !revision.is_empty()),
        Err(error) => {
            tracing::debug!(checkout = %checkout_path.display(), %error, "checkout HEAD observation unavailable");
            None
        }
    };
    CheckoutIntegrationStatus { head_revision, clean, pushed, landed, landed_evidence, change_request, remote_refs }
}

async fn inspect_remote_ref(vcs: &dyn Vcs, branch: &str, observed_at: &str) -> BTreeMap<String, RemoteRefObservation> {
    let remote_ref = remote_ref_for_branch(branch);
    match vcs.remote_ref_digest("origin", &remote_ref).await {
        Ok(Some(digest)) => {
            BTreeMap::from([(remote_ref, RemoteRefObservation::builder().digest(digest).observed_at(observed_at.to_string()).build())])
        }
        _ => BTreeMap::new(),
    }
}

async fn inspect_clean(vcs: &dyn Vcs, observed_at: &str) -> IntegrationCondition {
    clean_condition(vcs.is_clean().await, observed_at)
}

fn clean_condition(check: VcsCheck, observed_at: &str) -> IntegrationCondition {
    let (value, details) = match check {
        VcsCheck::True(details) => (ConditionValue::True, details),
        VcsCheck::False(details) => (ConditionValue::False, details),
        VcsCheck::Unknown(details) => (ConditionValue::Unknown, details),
    };
    IntegrationCondition::builder().value(value).details(details).observed_at(observed_at.to_string()).build()
}

async fn inspect_pushed(vcs: &dyn Vcs, observed_change_request: Option<&ChangeRequestStatus>, observed_at: &str) -> IntegrationCondition {
    let merged_head = observed_change_request
        .filter(|status| status.state.value == Some(ObservedChangeRequestState::Merged))
        .and_then(|status| status.head_sha.value.as_deref());
    let (value, details) = match vcs.unpushed_commits(merged_head).await {
        VcsCheck::True(details) => (ConditionValue::True, details),
        VcsCheck::False(details) => (ConditionValue::False, details),
        VcsCheck::Unknown(details) => (ConditionValue::Unknown, details),
    };
    IntegrationCondition::builder().value(value).details(details).observed_at(observed_at.to_string()).build()
}

// Convoy inspection uses the replicated observation. Only immutable metadata
// absent from that observation is fetched on the first merged inspection.
async fn inspect_recorded_landed(
    providers: IntegrationProviders<'_>,
    checkout_path: &Path,
    base_ref: Option<&str>,
    id: Option<&str>,
    recorded: ChangeRequestIntegrationInput<'_>,
    association_complete: bool,
    observed_at: &str,
) -> (IntegrationCondition, Option<LandedEvidence>, Option<ChangeRequestObservation>) {
    let condition =
        |value, detail| IntegrationCondition::builder().value(value).details(vec![detail]).observed_at(observed_at.to_string()).build();
    let Some(id) = id else {
        let comparison = compare_branch_to_base(providers.vcs, base_ref).await;
        return (landed_without_change_request(&comparison, association_complete, observed_at), None, None);
    };
    let Some(status) = recorded.status else {
        return (condition(ConditionValue::Unknown, format!("PR #{id} has no replicated observation")), None, None);
    };
    let state = match status.state.value {
        Some(ObservedChangeRequestState::Merged) => ChangeRequestState::Merged,
        Some(ObservedChangeRequestState::Closed) => ChangeRequestState::Closed,
        Some(ObservedChangeRequestState::Open | ObservedChangeRequestState::Draft) => ChangeRequestState::Open,
        None => return (condition(ConditionValue::Unknown, format!("PR #{id} state is unknown")), None, None),
    };
    let mergeability = match status.mergeable.value {
        Some(flotilla_resources::ObservedMergeability::Mergeable) => ChangeRequestMergeability::Mergeable,
        Some(flotilla_resources::ObservedMergeability::Conflicting) => ChangeRequestMergeability::Conflicting,
        _ => ChangeRequestMergeability::Unknown,
    };
    let mut observation = ChangeRequestObservation::builder()
        .id(id.to_string())
        .state(state)
        .mergeability(mergeability)
        .observed_at(observed_at.to_string())
        .build();
    if state == ChangeRequestState::Open {
        return (condition(ConditionValue::False, format!("PR #{id} OPEN, not merged")), None, Some(observation));
    }
    // A change request closed unmerged did not land its work: the checkout is kept, not removed
    // as landed, whatever the reason it was closed.
    if state == ChangeRequestState::Closed {
        return (condition(ConditionValue::False, format!("PR #{id} closed, not merged")), None, Some(observation));
    }
    let mut evidence = recorded.landed_evidence.filter(|evidence| evidence.change_request_id == id).cloned();
    if evidence.is_none() {
        let result = providers.pr_view(checkout_path, id, "mergedAt,baseRefName").await;
        if let Ok(output) = result {
            if output.success() {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&output.stdout) {
                    let value = value.as_array().and_then(|items| items.first()).unwrap_or(&value);
                    evidence = Some(
                        LandedEvidence::builder()
                            .change_request_id(id.to_string())
                            .maybe_merged_at(value["mergedAt"].as_str().filter(|value| !value.is_empty()).map(str::to_string))
                            .maybe_target_ref(value["baseRefName"].as_str().filter(|value| !value.is_empty()).map(str::to_string))
                            .checkout_head_in_merged_head(false)
                            .build(),
                    );
                }
            }
        }
    }
    let verified = match status.head_sha.value.as_deref() {
        Some(head) => providers.vcs.head_in_history_of(head).await,
        None => Err("merged PR head revision is unavailable".into()),
    };
    let (value, detail) = match verified {
        Ok(true) => (ConditionValue::True, format!("PR #{id} merged; checkout HEAD is in merged PR head")),
        Ok(false) => (ConditionValue::False, format!("PR #{id} merged, but checkout HEAD is not in merged PR head")),
        Err(error) => (ConditionValue::Unknown, format!("PR #{id} merged; checkout revision could not be verified: {error}")),
    };
    if let Some(evidence) = evidence.as_mut() {
        evidence.checkout_head_in_merged_head = value == ConditionValue::True;
        observation.target_ref = evidence.target_ref.clone();
    }
    (condition(value, detail), evidence, Some(observation))
}

async fn inspect_landed(
    providers: IntegrationProviders<'_>,
    checkout_path: &Path,
    base_ref: Option<&str>,
    change_request_id: Option<&str>,
    convoy_association_complete: bool,
    observed_at: &str,
) -> (IntegrationCondition, Option<LandedEvidence>, Option<ChangeRequestObservation>) {
    // The convoy's branch discovery records whether it searched the forge.
    // Checkout inspection probes only a request already named by its subject
    // set; it never searches the checkout branch for an identity of its own.
    let comparison = compare_branch_to_base(providers.vcs, base_ref).await;
    let Some(id) = change_request_id else {
        return (landed_without_change_request(&comparison, convoy_association_complete, observed_at), None, None);
    };
    match providers.pr_view(checkout_path, id, "number,state,mergedAt,baseRefName,mergeable,headRefOid").await {
        Ok(output) if output.success() => match serde_json::from_str::<serde_json::Value>(&output.stdout) {
            Ok(value) => {
                let item = match value {
                    serde_json::Value::Array(items) => items.into_iter().next(),
                    serde_json::Value::Object(_) => Some(value),
                    _ => None,
                };
                match item {
                    Some(item) => {
                        let number =
                            item.get("number").and_then(serde_json::Value::as_i64).map(|number| number.to_string()).unwrap_or_default();
                        let state = item.get("state").and_then(serde_json::Value::as_str).unwrap_or("unknown");
                        let merged_at = item.get("mergedAt").and_then(serde_json::Value::as_str).filter(|value| !value.is_empty());
                        let target_ref = item.get("baseRefName").and_then(serde_json::Value::as_str).filter(|value| !value.is_empty());
                        let state = if state.eq_ignore_ascii_case("MERGED") || merged_at.is_some() {
                            ChangeRequestState::Merged
                        } else if state.eq_ignore_ascii_case("CLOSED") {
                            ChangeRequestState::Closed
                        } else {
                            ChangeRequestState::Open
                        };
                        let mergeability = match item.get("mergeable").and_then(serde_json::Value::as_str) {
                            Some(value) if value.eq_ignore_ascii_case("MERGEABLE") => ChangeRequestMergeability::Mergeable,
                            Some(value) if value.eq_ignore_ascii_case("CONFLICTING") => ChangeRequestMergeability::Conflicting,
                            _ => ChangeRequestMergeability::Unknown,
                        };
                        let observation = ChangeRequestObservation::builder()
                            .id(number.clone())
                            .state(state)
                            .mergeability(mergeability)
                            .maybe_target_ref(target_ref.map(str::to_string))
                            .observed_at(observed_at.to_string())
                            .build();
                        let landing = match state {
                            ChangeRequestState::Merged => {
                                let merged_head =
                                    item.get("headRefOid").and_then(serde_json::Value::as_str).filter(|value| !value.is_empty());
                                let revision_check = match merged_head {
                                    Some(head) => providers.vcs.head_in_history_of(head).await,
                                    None => Err("merged PR head revision is unavailable".to_string()),
                                };
                                let (value, detail, head_verified) = match revision_check {
                                    Ok(true) => {
                                        (ConditionValue::True, format!("PR #{number} merged; checkout HEAD is in merged PR head"), true)
                                    }
                                    Ok(false) => (
                                        ConditionValue::False,
                                        format!("PR #{number} merged, but checkout HEAD is not in merged PR head"),
                                        false,
                                    ),
                                    Err(error) => (
                                        ConditionValue::Unknown,
                                        format!("PR #{number} merged; checkout revision could not be verified: {error}"),
                                        false,
                                    ),
                                };
                                Some((value, detail, head_verified))
                            }
                            // Closed unmerged did not land the work, whatever the reason it was closed.
                            ChangeRequestState::Closed | ChangeRequestState::Open => None,
                        };
                        if let Some((value, detail, head_verified)) = landing {
                            (
                                IntegrationCondition::builder()
                                    .value(value)
                                    .details(vec![detail])
                                    .observed_at(observed_at.to_string())
                                    .build(),
                                Some(
                                    LandedEvidence::builder()
                                        .change_request_id(number)
                                        .maybe_merged_at(merged_at.map(str::to_string))
                                        .maybe_target_ref(target_ref.map(str::to_string))
                                        .checkout_head_in_merged_head(head_verified)
                                        .build(),
                                ),
                                Some(observation),
                            )
                        } else {
                            (
                                IntegrationCondition::builder()
                                    .value(ConditionValue::False)
                                    .details(vec![if state == ChangeRequestState::Closed {
                                        format!("PR #{number} closed, not merged")
                                    } else {
                                        format!("PR #{number} OPEN, not merged")
                                    }])
                                    .observed_at(observed_at.to_string())
                                    .build(),
                                None,
                                Some(observation),
                            )
                        }
                    }
                    None => (landed_without_change_request(&comparison, convoy_association_complete, observed_at), None, None),
                }
            }
            Err(_) => (
                IntegrationCondition::builder()
                    .value(ConditionValue::Unknown)
                    .details(vec!["could not parse gh PR lookup output".to_string()])
                    .observed_at(observed_at.to_string())
                    .build(),
                None,
                None,
            ),
        },
        Ok(output) => (
            IntegrationCondition::builder()
                .value(ConditionValue::Unknown)
                .details(vec![non_empty_output_or("gh PR lookup failed", &output.stderr)])
                .observed_at(observed_at.to_string())
                .build(),
            None,
            None,
        ),
        Err(error) => (
            IntegrationCondition::builder()
                .value(ConditionValue::Unknown)
                .details(vec![format!("gh PR lookup could not run: {error}")])
                .observed_at(observed_at.to_string())
                .build(),
            None,
            None,
        ),
    }
}

enum BaseComparison {
    /// Base resolved and the commits beyond it counted.
    Counted { base_ref: String, count: usize },
    /// Base could not be resolved or compared.
    Indeterminate { detail: String },
}

async fn compare_branch_to_base(vcs: &dyn Vcs, base_ref: Option<&str>) -> BaseComparison {
    match vcs.commits_beyond_base(base_ref).await {
        Ok((base_ref, count)) => BaseComparison::Counted { base_ref, count },
        Err(detail) => BaseComparison::Indeterminate { detail },
    }
}

/// A branch with no visible change request only counts as landed when it has
/// no commits beyond its base: "work exists but no change request is visible
/// yet" is not landed — the observation may simply predate the change request
/// (absence of evidence, not evidence of absence). The nothing-beyond-base
/// case is true only after the forge lookup has also found no associated
/// change request.
fn landed_without_change_request(
    comparison: &BaseComparison,
    convoy_association_complete: bool,
    observed_at: &str,
) -> IntegrationCondition {
    if !convoy_association_complete {
        return IntegrationCondition::builder()
            .value(ConditionValue::Unknown)
            .details(vec![CONVOY_ASSOCIATION_UNAVAILABLE.to_string()])
            .observed_at(observed_at.to_string())
            .build();
    }
    match comparison {
        BaseComparison::Counted { base_ref, count: 0 } => IntegrationCondition::builder()
            .value(ConditionValue::True)
            .details(vec![format!("no change request exists; branch has no commits beyond {base_ref}")])
            .observed_at(observed_at.to_string())
            .build(),
        BaseComparison::Counted { base_ref, count } => IntegrationCondition::builder()
            .value(ConditionValue::False)
            .details(vec![format!("no change request exists; {count} commit{} beyond {base_ref}", if *count == 1 { "" } else { "s" })])
            .observed_at(observed_at.to_string())
            .build(),
        BaseComparison::Indeterminate { detail } => IntegrationCondition::builder()
            .value(ConditionValue::Unknown)
            .details(vec![format!("no change request exists and {detail}")])
            .observed_at(observed_at.to_string())
            .build(),
    }
}

fn non_empty_output_or(fallback: &str, output: &str) -> String {
    let output = output.trim();
    if output.is_empty() {
        fallback.to_string()
    } else {
        output.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use flotilla_resources::{CheckoutSpec, ObservedCheckoutSpec};

    use super::*;
    use crate::providers::git_worktree::GitWorktreeStrategy;
    use crate::vcs::FlotillaVcs;
    use crate::vcs::GitCheckoutStrategy;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_replay_testkit::testing::MockRunner;

    // MockRunner stands in for the Git and forge CLI subprocess boundary.
    fn test_vcs(runner: Arc<MockRunner>) -> FlotillaVcs {
        FlotillaVcs::new(
            ExecutionEnvironmentPath::new("/checkout"),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(".".into(), runner))),
        )
    }

    fn merged_change_request(head_sha: &str) -> ChangeRequestStatus {
        let observed_at = "2026-08-04T12:00:00Z".parse().expect("valid timestamp");
        ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: flotilla_resources::Observation::known(ObservedChangeRequestState::Merged, observed_at),
            head_sha: flotilla_resources::Observation::known(head_sha.to_string(), observed_at),
            checks: flotilla_resources::Observation::unknown(observed_at),
            review: flotilla_resources::ChangeRequestReviewObservation {
                actionable_at_head: flotilla_resources::Observation::unknown(observed_at),
            },
            mergeable: flotilla_resources::Observation::unknown(observed_at),
        }
    }

    // Subprocess boundary double: only the local Git HEAD probe is available.
    struct HeadOnlyRunner;

    #[async_trait::async_trait]
    impl CommandRunner for HeadOnlyRunner {
        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }
        async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            if cmd == "git" && args == ["rev-parse", "HEAD"] {
                Ok("new-commit\n".into())
            } else {
                Err("unavailable".into())
            }
        }
        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            self.run(cmd, args, cwd, label).await.map(|stdout| flotilla_provider_runtime::CommandOutput {
                stdout,
                stderr: String::new(),
                exit_code: Some(0),
            })
        }
    }

    // Process boundary fake: any forge access before merge is a test failure.
    struct RecordedLandingRunner {
        allow_gh: std::sync::atomic::AtomicBool,
        gh_calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl CommandRunner for RecordedLandingRunner {
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            true
        }
        async fn run(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            if cmd == "gh" {
                assert!(self.allow_gh.load(std::sync::atomic::Ordering::SeqCst), "forge call before merge");
                assert_eq!(args, ["pr", "view", "42", "--json", "mergedAt,baseRefName"]);
                self.gh_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(r#"{"mergedAt":"2026-10-21T00:00:00Z","baseRefName":"main"}"#.into())
            } else {
                Ok(String::new())
            }
        }
        async fn run_output(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            self.run(cmd, args, cwd, label).await.map(|stdout| flotilla_provider_runtime::CommandOutput {
                stdout,
                stderr: String::new(),
                exit_code: Some(0),
            })
        }
    }
    // #3710: convoy integration uses replicated state before merge, and obtains
    // only missing immutable metadata once after merge, reusing latched evidence.
    #[tokio::test]
    async fn convoy_checkout_landed_uses_replicated_change_request() {
        use std::sync::atomic::Ordering;
        let runner = Arc::new(RecordedLandingRunner { allow_gh: false.into(), gh_calls: 0.into() });
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new("/checkout"),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(".".into(), runner.clone()))),
        );
        let spec = CheckoutSpec::Observed(
            ObservedCheckoutSpec::builder()
                .r#ref("topic".into())
                .path("/checkout".into())
                .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
                .host_ref("host".into())
                .is_main(false)
                .build(),
        );
        let convoy = ResourceObject::<Convoy> {
            metadata: serde_json::from_value(serde_json::json!({"name":"convoy", "namespace":"ops", "resource_version":"1", "labels":{}, "annotations":{}, "creation_timestamp":"2026-10-01T00:00:00Z"})).expect("metadata"),
            spec: flotilla_resources::ConvoySpec::builder().workflow_ref("review".into()).project_ref("ops".into()).build(), status: None,
        };
        let mut status = merged_change_request("merged-head");
        status.state.value = Some(ObservedChangeRequestState::Open);
        status.mergeable.value = Some(flotilla_resources::ObservedMergeability::Conflicting);
        let open = inspect_convoy_checkout_integration(
            &*runner,
            &vcs,
            Path::new("/checkout"),
            &spec,
            &convoy,
            Some("42"),
            ChangeRequestIntegrationInput { status: Some(&status), landed_evidence: None, github: None },
        )
        .await;
        assert_eq!(open.landed.value, ConditionValue::False);
        assert_eq!(open.change_request.expect("request").mergeability, ChangeRequestMergeability::Conflicting);
        assert_eq!(runner.gh_calls.load(Ordering::SeqCst), 0);
        status.state.value = Some(ObservedChangeRequestState::Merged);
        runner.allow_gh.store(true, Ordering::SeqCst);
        let merged = inspect_convoy_checkout_integration(
            &*runner,
            &vcs,
            Path::new("/checkout"),
            &spec,
            &convoy,
            Some("42"),
            ChangeRequestIntegrationInput { status: Some(&status), landed_evidence: None, github: None },
        )
        .await;
        assert_eq!(merged.landed.value, ConditionValue::True);
        assert_eq!(merged.landed_evidence.as_ref().expect("evidence").target_ref.as_deref(), Some("main"));
        runner.allow_gh.store(false, Ordering::SeqCst);
        let again = inspect_convoy_checkout_integration(
            &*runner,
            &vcs,
            Path::new("/checkout"),
            &spec,
            &convoy,
            Some("42"),
            ChangeRequestIntegrationInput { status: Some(&status), landed_evidence: merged.landed_evidence.as_ref(), github: None },
        )
        .await;
        assert_eq!(again.landed.value, ConditionValue::True);
        assert_eq!(runner.gh_calls.load(Ordering::SeqCst), 1);
    }

    // Non-UTF-8 native paths must report their unsupported encoding explicitly,
    // rather than changing the target to an empty string and querying Git there.
    #[cfg(unix)]
    #[tokio::test]
    async fn local_clone_non_utf8_path_reports_encoding_as_unknown() {
        use std::os::unix::ffi::OsStringExt;
        let runner = Arc::new(HeadOnlyRunner);
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new("/checkout"),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(".".into(), runner.clone()))),
        );
        let spec = CheckoutSpec::FreshClone(
            flotilla_resources::FreshCloneCheckoutSpec::builder()
                .source_clone_ref("source".into())
                .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
                .env_ref("host".into())
                .r#ref("crew".into())
                .target_path("/checkout".into())
                .url("https://example.invalid/repo".into())
                .build(),
        );
        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(b"/checkout/invalid-\xff".to_vec()));
        let observed = inspect_checkout_integration(runner.as_ref(), &vcs, &path, &spec, None).await;
        assert_eq!(observed.clean.value, ConditionValue::Unknown);
        assert!(observed.clean.details.iter().any(|detail| detail.contains("is not UTF-8")));
    }

    #[tokio::test]
    async fn integration_observes_local_commit_even_when_other_evidence_is_unavailable() {
        let runner = Arc::new(HeadOnlyRunner);
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new("/checkout"),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(".".into(), runner.clone()))),
        );
        let spec = CheckoutSpec::Observed(
            ObservedCheckoutSpec::builder()
                .r#ref("topic".into())
                .path("/checkout".into())
                .repo_ref(flotilla_protocol::RepositoryKey("repo".into()))
                .host_ref("host".into())
                .is_main(false)
                .build(),
        );
        let observed = inspect_checkout_integration(&*runner, &vcs, Path::new("/checkout"), &spec, None).await;
        assert_eq!(observed.head_revision.as_deref(), Some("new-commit"));
    }

    #[tokio::test]
    async fn git_transport_observes_the_exact_remote_ref_digest() {
        let runner = Arc::new(MockRunner::new(vec![Ok("abc123\trefs/heads/topic\n".into())]));
        let vcs = test_vcs(runner.clone());

        let observations = inspect_remote_ref(&vcs, "topic", "2026-08-04T12:00:00Z").await;

        assert_eq!(observations["refs/heads/topic"].digest, "abc123");
        assert_eq!(observations["refs/heads/topic"].observed_at, "2026-08-04T12:00:00Z");
        assert_eq!(runner.calls()[0].1, vec!["ls-remote", "--refs", "origin", "refs/heads/topic"]);
    }

    #[tokio::test]
    async fn squash_merged_head_is_pushed_even_after_remote_branch_deletion() {
        let runner = Arc::new(MockRunner::new(vec![Ok(String::new())]));
        let vcs = test_vcs(runner.clone());
        let change_request = merged_change_request("merged-head");

        let pushed = inspect_pushed(&vcs, Some(&change_request), "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::True);
        assert_eq!(
            runner.calls(),
            vec![(
                "git".to_string(),
                vec!["merge-base".to_string(), "--is-ancestor".to_string(), "HEAD".to_string(), "merged-head".to_string(),]
            )]
        );
    }

    #[tokio::test]
    async fn commit_after_squash_merged_head_remains_unpushed() {
        let runner =
            Arc::new(MockRunner::new(vec![Err("not an ancestor".into()), Ok("feature\n".into()), Ok(String::new()), Ok("1\n".into())]));
        let vcs = test_vcs(runner.clone());
        let change_request = merged_change_request("merged-head");

        let pushed = inspect_pushed(&vcs, Some(&change_request), "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::False);
        assert_eq!(pushed.details, vec!["1 unpushed commit"]);
    }

    #[tokio::test]
    async fn detached_head_is_pushed_when_a_remote_ref_contains_it() {
        let runner = Arc::new(MockRunner::new(vec![Err("not a symbolic ref".into()), Ok("  origin/feature\n".into())]));
        let vcs = test_vcs(runner.clone());

        let pushed = inspect_pushed(&vcs, None, "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::True);
        assert_eq!(runner.calls()[1].1, vec!["branch", "--remotes", "--contains", "HEAD"]);
    }

    #[tokio::test]
    async fn detached_head_without_containing_remote_reports_unpushed_commit_count() {
        let runner = Arc::new(MockRunner::new(vec![Err("not a symbolic ref".into()), Ok(String::new()), Ok("2\n".into())]));
        let vcs = test_vcs(runner.clone());

        let pushed = inspect_pushed(&vcs, None, "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::False);
        assert_eq!(pushed.details, vec!["2 unpushed commits"]);
        assert_eq!(runner.calls()[2].1, vec!["rev-list", "--count", "HEAD", "--not", "--remotes"]);
    }

    #[tokio::test]
    async fn detached_head_pushed_between_probes_reports_pushed() {
        let runner = Arc::new(MockRunner::new(vec![Err("not a symbolic ref".into()), Ok(String::new()), Ok("0\n".into())]));
        let vcs = test_vcs(runner.clone());

        let pushed = inspect_pushed(&vcs, None, "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::True);
    }

    // A branch is pushed when its own name on origin holds HEAD, whatever upstream it tracks: a
    // branch made from origin/main is not judged against main.
    #[tokio::test]
    async fn checkout_without_change_request_compares_head_with_its_branch_on_origin() {
        let runner = Arc::new(MockRunner::new(vec![Ok("feature\n".into()), Ok(String::new()), Ok("0\n".into())]));
        let vcs = test_vcs(runner.clone());

        let pushed = inspect_pushed(&vcs, None, "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::True);
        assert_eq!(runner.calls()[0].1, vec!["symbolic-ref", "--quiet", "--short", "HEAD"]);
        assert_eq!(runner.calls()[1].1, vec!["show-ref", "--verify", "--quiet", "refs/remotes/origin/feature"]);
        assert_eq!(runner.calls()[2].1, vec!["rev-list", "--count", "origin/feature..HEAD"]);
    }

    #[tokio::test]
    async fn branch_absent_from_origin_is_not_pushed() {
        let runner = Arc::new(MockRunner::new(vec![Ok("feature\n".into()), Err("not a valid ref".into())]));
        let vcs = test_vcs(runner.clone());

        let pushed = inspect_pushed(&vcs, None, "2026-08-04T12:00:00Z").await;

        assert_eq!(pushed.value, ConditionValue::False);
        assert_eq!(pushed.details, vec!["origin/feature does not exist: the branch is not pushed"]);
        assert_eq!(runner.calls().len(), 2);
    }

    #[tokio::test]
    async fn ignored_embedded_repository_without_local_commits_keeps_checkout_clean() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok(String::new()),
            Ok("./.tools/ghostty-src/.git\n".into()),
            Ok(String::new()),
            Err("detached".into()),
            Ok("64daa599c\n".into()),
            Ok("0\n".into()),
            Ok(String::new()),
        ]));
        let vcs = test_vcs(runner.clone());

        let clean = inspect_clean(&vcs, "2026-08-04T12:00:00Z").await;

        assert_eq!(clean.value, ConditionValue::True);
        assert_eq!(runner.calls()[2].1, vec!["check-ignore", "--quiet", "--", ".tools/ghostty-src"]);
    }

    #[tokio::test]
    async fn ignored_embedded_repository_with_local_commits_makes_checkout_unclean() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok(String::new()),
            Ok("./.tools/ghostty-src/.git\n".into()),
            Ok(String::new()),
            Ok("feature/local-work\n".into()),
            Ok("2\n".into()),
            Ok(String::new()),
        ]));
        let vcs = test_vcs(runner.clone());

        let clean = inspect_clean(&vcs, "2026-08-04T12:00:00Z").await;

        assert_eq!(clean.value, ConditionValue::False);
        assert_eq!(clean.details, vec!["embedded repository .tools/ghostty-src/ (branch feature/local-work, 2 local commits)"]);
    }

    async fn landed_with_responses(responses: Vec<Result<String, String>>) -> IntegrationCondition {
        let runner = Arc::new(MockRunner::new(responses));
        let vcs = test_vcs(runner.clone());
        let (landed, _, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1162"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;
        landed
    }

    #[tokio::test]
    async fn untouched_branch_is_landed_after_convoy_branch_scan_found_no_change_request() {
        let runner = Arc::new(MockRunner::new(vec![Ok("0".into())]));
        let vcs = test_vcs(runner.clone());
        let (landed, _, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            None,
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;

        assert_eq!(landed.value, ConditionValue::True);
        assert_eq!(runner.calls().len(), 1, "checkout inspection does not search for a PR");
    }

    #[tokio::test]
    async fn open_associated_change_request_from_another_branch_holds_landing_when_spec_ref_is_at_base() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("0".into()),
            Ok(r#"{"number":1338,"state":"OPEN","mergedAt":null,"baseRefName":"main"}"#.into()),
        ]));
        let vcs = test_vcs(runner.clone());
        let (landed, _, change_request) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1338"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;

        assert_eq!(landed.value, ConditionValue::False);
        assert_eq!(change_request.expect("associated change request should be observed").state, ChangeRequestState::Open);
        assert_eq!(runner.calls()[1].1[2], "1338");
    }

    #[tokio::test]
    async fn named_change_request_is_unknown_when_forge_cannot_be_consulted() {
        let landed = landed_with_responses(vec![Ok("0".into()), Err("authentication unavailable".into())]).await;
        assert_eq!(landed.value, ConditionValue::Unknown);
    }

    #[tokio::test]
    async fn checkout_only_lookup_cannot_prove_that_the_convoy_has_no_change_request() {
        let runner = Arc::new(MockRunner::new(vec![Ok("0".into())]));
        let vcs = test_vcs(runner.clone());
        let (landed, _, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            None,
            false,
            "2026-07-27T00:00:00Z",
        )
        .await;

        assert_eq!(landed.value, ConditionValue::Unknown);
    }

    #[tokio::test]
    async fn commits_beyond_base_without_change_request_is_not_landed() {
        let runner = Arc::new(MockRunner::new(vec![Ok("2".into())]));
        let vcs = test_vcs(runner.clone());
        let (landed, _, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            None,
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;
        assert_eq!(landed.value, ConditionValue::False);
        assert_eq!(runner.calls().len(), 1);
        assert!(landed.details.iter().any(|detail| detail.contains("2 commits beyond origin/main")), "details: {:?}", landed.details);
    }

    #[tokio::test]
    async fn open_change_request_is_not_landed() {
        let landed = landed_with_responses(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "OPEN", "mergedAt": null, "baseRefName": "main"}]"#.into()),
        ])
        .await;
        assert_eq!(landed.value, ConditionValue::False);
    }

    #[tokio::test]
    async fn bound_change_request_landing_is_keyed_by_id_instead_of_branch() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("0".into()),
            Ok(r#"{"number":1071,"state":"MERGED","mergedAt":"2026-07-27T12:00:00Z","baseRefName":"main","headRefOid":"merged-head"}"#
                .into()),
            Ok(String::new()),
        ]));
        let vcs = test_vcs(runner.clone());
        let (landed, evidence, change_request) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1071"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;

        assert_eq!(landed.value, ConditionValue::True);
        assert_eq!(evidence.as_ref().map(|evidence| evidence.change_request_id.as_str()), Some("1071"));
        assert_eq!(evidence.as_ref().and_then(|evidence| evidence.target_ref.as_deref()), Some("main"));
        assert_eq!(change_request.expect("bound change request should be observed").state, ChangeRequestState::Merged);
        assert_eq!(
            runner.calls()[1],
            (
                "gh".to_string(),
                vec![
                    "pr".to_string(),
                    "view".to_string(),
                    "1071".to_string(),
                    "--json".to_string(),
                    "number,state,mergedAt,baseRefName,mergeable,headRefOid".to_string(),
                ],
            )
        );
    }

    #[tokio::test]
    async fn conflicting_change_request_is_part_of_the_integration_observation() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "OPEN", "mergedAt": null, "baseRefName": "main", "mergeable": "CONFLICTING"}]"#.into()),
        ]));
        let vcs = test_vcs(runner.clone());

        let (_, _, change_request) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1162"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;

        assert_eq!(change_request.expect("open change request should be observed").mergeability, ChangeRequestMergeability::Conflicting);
    }

    #[tokio::test]
    async fn merged_change_request_is_landed() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "MERGED", "mergedAt": "2026-07-27T00:00:00Z", "baseRefName": "main", "headRefOid": "merged-head"}]"#.into()),
            Ok(String::new()),
        ]));
        let vcs = test_vcs(runner.clone());
        let (landed, evidence, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1162"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;
        assert_eq!(landed.value, ConditionValue::True);
        assert!(evidence.expect("merged landing evidence").checkout_head_in_merged_head);
        assert_eq!(runner.calls()[2].1, vec!["merge-base", "--is-ancestor", "HEAD", "merged-head"]);
    }

    #[tokio::test]
    async fn merged_change_request_does_not_land_commit_added_after_merge() {
        let landed = landed_with_responses(vec![
            Ok("3".into()),
            Ok(r#"[{"number": 1162, "state": "MERGED", "mergedAt": "2026-07-27T00:00:00Z", "baseRefName": "main", "headRefOid": "merged-head"}]"#.into()),
            Err(String::new()), // `git merge-base --is-ancestor` exits 1 without stderr.
        ])
        .await;
        assert_eq!(landed.value, ConditionValue::False);
    }

    #[tokio::test]
    async fn missing_merged_pr_head_is_unknown() {
        let landed = landed_with_responses(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "MERGED", "mergedAt": "2026-07-27T00:00:00Z", "baseRefName": "main"}]"#.into()),
        ])
        .await;
        assert_eq!(landed.value, ConditionValue::Unknown);
    }

    #[tokio::test]
    async fn unavailable_merged_pr_commit_is_unknown() {
        let landed = landed_with_responses(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "MERGED", "mergedAt": "2026-07-27T00:00:00Z", "headRefOid": "missing-head"}]"#.into()),
            Err("fatal: Not a valid commit name missing-head".into()),
        ])
        .await;
        assert_eq!(landed.value, ConditionValue::Unknown);
        assert!(landed.details[0].contains("could not be verified"));
    }

    #[tokio::test]
    async fn closed_unmerged_change_request_is_not_landed() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("2".into()),
            Ok(r#"[{"number": 1162, "state": "CLOSED", "mergedAt": null, "baseRefName": "main"}]"#.into()),
        ]));
        let vcs = test_vcs(runner.clone());
        let (landed, evidence, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            Some("main"),
            Some("1162"),
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;
        assert_eq!(landed.value, ConditionValue::False, "{:?}", landed.details);
        assert!(evidence.is_none(), "a closed change request is no landing evidence");
        assert_eq!(runner.calls().len(), 2, "closed PR must not trigger a Git ancestry check");
    }

    #[tokio::test]
    async fn indeterminate_base_without_change_request_is_unknown() {
        let runner = Arc::new(MockRunner::new(vec![Err("fatal: ambiguous argument".into())]));
        let vcs = test_vcs(runner.clone());
        let (landed, _, _) = inspect_landed(
            IntegrationProviders { runner: &*runner, vcs: &vcs, vessel_clone_url: None, github: None },
            Path::new("/checkout"),
            None,
            None,
            true,
            "2026-07-27T00:00:00Z",
        )
        .await;
        assert_eq!(landed.value, ConditionValue::Unknown);
    }
}
