//! A project's standing roles (#5633): what git declares of each, and the configuration its convoy
//! was admitted with or wants. Nothing stores a role of its own: a standing role is the convoy
//! that holds it.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use flotilla_protocol::{AgentOverride, StandingRoleDeclaration};
use serde::{Deserialize, Serialize};

use crate::{RepositoryKey, PROVISIONING_RETRY_BACKOFF};

/// A standing crew's failures in a row that hold its role for a person.
pub const FAILURE_LIMIT: u32 = 3;
/// A crew that ran this long before it failed counts as the first failure of a new run.
pub const FAILURES_RESET_AFTER: Duration = Duration::minutes(10);

/// When a standing crew that failed `failures` times in a row, the last at `last`, starts again;
/// none once they reach [`FAILURE_LIMIT`], when its role waits for a person or a changed entry.
pub fn next_start(failures: u32, last: DateTime<Utc>) -> Option<DateTime<Utc>> {
    (failures < FAILURE_LIMIT)
        .then(|| last + Duration::from_std(PROVISIONING_RETRY_BACKOFF.delay(failures)).expect("a bounded backoff is representable"))
}

/// What starting a standing role's crew uses of its declaration. A convoy that does not run its
/// role's holds it as `wanted`.
///
/// The workflow must have no exit declaration. `repositories` is the project-member subset its ops
/// entry selected, never empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct StandingConfiguration {
    /// Empty means resolve the standing role workflow through its parent chain.
    #[builder(default)]
    #[serde(default)]
    pub workflow_ref: String,
    /// A FulfilmentKind's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_reason: Option<String>,
    pub repositories: Vec<RepositoryKey>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_overrides: Vec<AgentOverride>,
}

impl StandingConfiguration {
    /// Its canonical CBOR (ADR 0063), as a convoy stores what it wants.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        flotilla_cbor::to_vec(self, &flotilla_cbor::DEFAULT_LIMITS)
            .map_err(|error| format!("a standing role's configuration has no canonical CBOR form: {error}"))
    }

    pub fn decode(convoy: &str, bytes: &[u8]) -> Result<Self, String> {
        flotilla_cbor::from_slice(bytes, &flotilla_cbor::DEFAULT_LIMITS)
            .map_err(|error| format!("convoy {convoy}: the configuration it wants does not decode: {error}"))
    }
}

/// The role and configuration a standing convoy's crew was started with, as its admission froze
/// them: the first, or a roll's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::HasShape)]
pub struct StandingAdmission {
    pub project_ref: String,
    pub role: String,
    #[builder(default)]
    #[serde(flatten)]
    #[shape(undescribed)]
    pub configuration: StandingConfiguration,
}

/// One standing role as git declares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct DeclaredRole {
    pub role: String,
    /// What its convoy is called when it opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub configuration: StandingConfiguration,
}

impl From<DeclaredRole> for StandingRoleDeclaration {
    fn from(DeclaredRole { role, title, configuration }: DeclaredRole) -> Self {
        let StandingConfiguration { workflow_ref, placement_policy, escalation_reason, repositories, agent_overrides } = configuration;
        let repositories = repositories.into_iter().map(|repository| repository.0).collect();
        Self { role, title, workflow_ref, placement_policy, escalation_reason, repositories, agent_overrides }
    }
}

impl From<StandingRoleDeclaration> for DeclaredRole {
    fn from(declared: StandingRoleDeclaration) -> Self {
        let StandingRoleDeclaration { role, title, workflow_ref, placement_policy, escalation_reason, repositories, agent_overrides } =
            declared;
        let repositories = repositories.into_iter().map(RepositoryKey).collect();
        let configuration = StandingConfiguration { workflow_ref, placement_policy, escalation_reason, repositories, agent_overrides };
        Self { role, title, configuration }
    }
}

/// The branch a standing convoy of `role` in `project` works on, in every member repository:
/// `<project>/<role>`. A role is unique only within its project, while a repository may be a
/// member of several projects; naming the project keeps two projects' roles off one branch
/// (#4818). A project name has no `/`, so no two (project, role) pairs spell the same branch.
pub fn standing_branch(project: &str, role: &str) -> String {
    format!("{project}/{role}")
}

/// `repositories` in order, each named once: aliases bound at subpaths of one repository resolve
/// to it once (#4847).
pub fn distinct_repositories(repositories: Vec<RepositoryKey>) -> Vec<RepositoryKey> {
    let mut seen = BTreeSet::new();
    repositories.into_iter().filter(|repository| seen.insert(repository.clone())).collect()
}

/// The repositories a standing role's `configuration`, or the workflow template it runs, names that
/// `project`, named `project_ref`, no longer lists, one line each: a Project moved onto another repository
/// leaves them on the old key until its operational entries are read again (#4847). Empty when
/// every repository is a member.
pub fn membership_changes(
    configuration: &StandingConfiguration,
    project_ref: &str,
    project: &crate::ProjectSpec,
    workflow: Option<(&str, &crate::WorkflowTemplateSpec)>,
) -> Vec<String> {
    let members = project.repositories.iter().map(|member| &member.repo).collect::<BTreeSet<_>>();
    let mut changes = configuration
        .repositories
        .iter()
        .filter(|repository| !members.contains(repository))
        .map(|repository| format!("repository {repository} is no longer a member of project {project_ref}"))
        .collect::<Vec<_>>();
    if let Some((name, workflow)) = workflow {
        let named = workflow
            .repository_refs
            .iter()
            .flatten()
            .chain(workflow.vessels.iter().flat_map(|vessel| vessel.repository_refs.iter().flatten()))
            .filter(|repository| !members.contains(repository))
            .collect::<BTreeSet<_>>();
        changes.extend(named.into_iter().map(|repository| {
            format!("workflow template {name} names repository {repository}, no longer a member of project {project_ref}")
        }));
    }
    changes
}

/// How `wanted` differs from the configuration a role's crew was started with, one line per
/// change; `admitted` is `None` when its admission recorded none. Empty when they agree.
pub fn configuration_changes(wanted: &StandingConfiguration, admitted: Option<&StandingConfiguration>) -> Vec<String> {
    let Some(old) = admitted else {
        // Never infer what a crew was started with from the latest declaration: it may already
        // have silently drifted.
        return vec!["the settings it was started with were not recorded".into()];
    };
    let mut changes = Vec::new();
    for repo in wanted.repositories.iter().filter(|repo| !old.repositories.contains(repo)) {
        changes.push(format!("repository added: {repo}"));
    }
    for repo in old.repositories.iter().filter(|repo| !wanted.repositories.contains(repo)) {
        changes.push(format!("repository removed: {repo}"));
    }
    if old.repositories != wanted.repositories && changes.is_empty() {
        changes.push("repository order changed".into());
    }
    if old.workflow_ref != wanted.workflow_ref {
        // An empty one is the workflow the role's parent chain gives.
        let named = |workflow| Some(workflow).filter(|workflow: &&str| !workflow.is_empty()).or(Some("the role's own"));
        changes.push(was_now("workflow", named(&old.workflow_ref), named(&wanted.workflow_ref)));
    }
    if old.placement_policy != wanted.placement_policy {
        changes.push(was_now("placement", old.placement_policy.as_deref(), wanted.placement_policy.as_deref()));
    }
    if old.agent_overrides != wanted.agent_overrides {
        changes.extend(agent_changes(&old.agent_overrides, &wanted.agent_overrides));
    }
    if old.escalation_reason != wanted.escalation_reason {
        changes.push(was_now("reason for its placement", old.escalation_reason.as_deref(), wanted.escalation_reason.as_deref()));
    }
    changes
}

/// The command that rolls the standing convoy holding `role` of `project`: it applies what the
/// convoy wants, and starts its crew again.
pub fn roll_command(project: &str, role: &str) -> String {
    format!("flotilla convoy roll {}", crate::convoy_address::convoy_address(role, project))
}

/// One changed setting, before and after, as a person reads it.
fn was_now(setting: &str, was: Option<&str>, now: Option<&str>) -> String {
    format!("{setting}: was {}, now {}", was.unwrap_or("not set"), now.unwrap_or("not set"))
}

/// What a role's crew is run by, before and after, a line for each capability it changed for.
fn agent_changes(old: &[AgentOverride], declared: &[AgentOverride]) -> Vec<String> {
    let run_by = |overrides: &[AgentOverride], capability: &str| {
        let chosen = overrides.iter().filter(|agent| agent.capability == capability).map(chosen).collect::<Vec<_>>();
        if chosen.is_empty() {
            DRAWN.to_owned()
        } else {
            chosen.join(" or ")
        }
    };
    let capabilities = old.iter().chain(declared).map(|agent| agent.capability.as_str()).collect::<BTreeSet<_>>();
    let changes = capabilities
        .into_iter()
        .map(|capability| (capability, run_by(old, capability), run_by(declared, capability)))
        .filter(|(_, was, now)| was != now)
        .map(|(capability, was, now)| was_now(&format!("agent for {capability}"), Some(&was), Some(&now)))
        .collect::<Vec<_>>();
    if changes.is_empty() {
        return vec!["the order of its agents changed".into()];
    }
    changes
}

/// What an agent choice leaves out, or a capability with none, is drawn from.
const DRAWN: &str = "picked by the fleet's dispatch weights";

/// The harness, model and shape `agent` names, such as `claude-code with model claude-opus-5-5`.
fn chosen(agent: &AgentOverride) -> String {
    let with = [("model", &agent.model), ("shape", &agent.shape)];
    let with = with.iter().filter_map(|(name, value)| Some(format!("{name} {}", value.as_ref()?))).collect::<Vec<_>>().join(" and ");
    match (agent.adapter.as_deref(), with.is_empty()) {
        (Some(adapter), true) => adapter.to_owned(),
        (Some(adapter), false) => format!("{adapter} with {with}"),
        (None, true) => DRAWN.to_owned(),
        (None, false) => format!("any harness with {with}"),
    }
}

/// What a person is told of standing role `role` of `project` running with settings changed since,
/// as `changes` lists: what is running in the first line, then each change.
pub fn drift_message(project: &str, role: &str, changes: &[String]) -> String {
    let capitalized = |line: &String| {
        let mut chars = line.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    };
    let changes = changes.iter().map(|change| format!("- {}", capitalized(change))).collect::<Vec<_>>().join("\n");
    format!(
        "The {project} {role} is running with old settings\n\nWhat changed since it started:\n\n{changes}\n\n\
         Relaunch it to use the new settings, or acknowledge this to leave it as it is. \
         `{}` relaunches it from a terminal.",
        roll_command(project, role)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // Behaviour: a person reads each changed setting in words, before and after, and nothing of how
    // the record holds it.
    #[test]
    fn a_drift_is_told_in_words() {
        let configured = |change: serde_json::Value| -> StandingConfiguration {
            let mut configuration = json!({ "workflow_ref": "govern", "repositories": [] });
            configuration.as_object_mut().expect("a configuration").extend(change.as_object().expect("a change").clone());
            serde_json::from_value(configuration).expect("decode")
        };
        let coding = |rest: serde_json::Value| {
            let mut agent = json!({ "capability": "coding" });
            agent.as_object_mut().expect("an agent").extend(rest.as_object().expect("its choice").clone());
            json!({ "agent_overrides": [agent] })
        };
        let cases = [
            (
                coding(json!({ "adapter": "claude-code", "model": "claude-opus-5-5" })),
                coding(json!({ "adapter": "codex", "model": "gpt", "shape": "feeder" })),
                "agent for coding: was claude-code with model claude-opus-5-5, now codex with model gpt and shape feeder",
            ),
            (
                json!({}),
                coding(json!({ "model": "gpt" })),
                "agent for coding: was picked by the fleet's dispatch weights, now any harness with model gpt",
            ),
            (json!({}), json!({ "placement_policy": "docker" }), "placement: was not set, now docker"),
            (json!({}), json!({ "workflow_ref": "" }), "workflow: was govern, now the role's own"),
        ];
        for (old, new, says) in cases {
            assert_eq!(configuration_changes(&configured(new), Some(&configured(old))), [says]);
        }
        let told = drift_message("porthole", "governor", &["placement: was not set, now docker".into()]);
        assert_eq!(told.lines().next(), Some("The porthole governor is running with old settings"));
        assert!(
            told.contains("\n- Placement: was not set, now docker\n") && told.contains("`flotilla convoy roll governor@porthole`"),
            "{told}"
        );
    }

    // Behaviour: what a convoy wants reads back as stored; and an admission an earlier build froze,
    // with the driver and presentation a role no longer has, reads with them dropped.
    #[test]
    fn a_configuration_reads_back_and_an_earlier_admission_reads() {
        let configuration =
            StandingConfiguration::builder().workflow_ref("govern".into()).repositories(vec![RepositoryKey("r".into())]).build();
        let stored = configuration.encode().expect("encode");
        assert_eq!(StandingConfiguration::decode("c", &stored).expect("decode"), configuration);
        let earlier = json!({ "project_ref": "p", "role": "governor", "driver_ref": "kiwi", "workflow_ref": "govern",
            "repositories": ["r"], "presents_as": "fleet" });
        let bytes = flotilla_cbor::to_vec(&earlier, &flotilla_cbor::DEFAULT_LIMITS).expect("encode");
        let read: StandingAdmission = flotilla_cbor::from_slice(&bytes, &flotilla_cbor::DEFAULT_LIMITS).expect("decode");
        assert_eq!(read, StandingAdmission { project_ref: "p".into(), role: "governor".into(), configuration });
    }
}
