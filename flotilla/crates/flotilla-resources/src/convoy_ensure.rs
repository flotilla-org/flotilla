use std::collections::BTreeSet;

use flotilla_protocol::AgentOverride;
use serde::{Deserialize, Serialize};

use crate::{resource::define_resource, status_patch::NoStatusPatch, ReplicationClass, RepositoryKey};

// No status is written: a standing role's state is derived from its generations (#3108).
define_resource!(
    ConvoyEnsure,
    "convoyensures",
    ConvoyEnsureSpec,
    ConvoyEnsureStatus,
    NoStatusPatch,
    replication = ReplicationClass::Definitions,
    queryable = &["metadata.name", "spec.project_ref", "spec.role", "metadata.annotations.\"flotilla.work/materialized-project\""]
);

/// Desired state for one standing convoy.
///
/// The referenced workflow must have no exit declaration. `repositories` is
/// the project-member subset selected by the ops entry; an empty set is never
/// materialized by project refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ConvoyEnsureSpec {
    pub project_ref: String,
    pub role: String,
    /// Shim `convoy-ensure-driver`: the host an older build admitted this role's generations at.
    /// Still written for those builds; nothing here acts on it, as the project's home admits them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_ref: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presents_as: Option<String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_overrides: Vec<AgentOverride>,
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

/// The repositories a standing role's declaration, or the workflow template it runs, names that its
/// Project no longer lists, one line each: a Project moved onto another repository leaves them on
/// the old key until its operational entries are materialized again (#4847). Empty when every
/// repository is a member.
pub fn membership_changes(
    declared: &ConvoyEnsureSpec,
    project: &crate::ProjectSpec,
    workflow: Option<(&str, &crate::WorkflowTemplateSpec)>,
) -> Vec<String> {
    let members = project.repositories.iter().map(|member| &member.repo).collect::<BTreeSet<_>>();
    let mut changes = declared
        .repositories
        .iter()
        .filter(|repository| !members.contains(repository))
        .map(|repository| format!("repository {repository} is no longer a member of project {}", declared.project_ref))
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
            format!("workflow template {name} names repository {repository}, no longer a member of project {}", declared.project_ref)
        }));
    }
    changes
}

/// How the standing role `declared` differs from its current generation, `convoy`: the
/// configuration that admitted it, and the branch it works on. Empty when nothing has drifted.
pub fn generation_changes(declared: &ConvoyEnsureSpec, convoy: &crate::convoy_records::ConvoyRecord) -> Vec<String> {
    admission_changes(declared, convoy.admission.as_ref().and_then(|admission| admission.ensure_admission.as_ref()), convoy.branch())
}

/// [`generation_changes`] of a generation `admitted` by that configuration, working on `branch`.
pub fn admission_changes(declared: &ConvoyEnsureSpec, admitted: Option<&ConvoyEnsureSpec>, branch: Option<&str>) -> Vec<String> {
    let mut changes = config_changes(declared, admitted);
    let worked = branch.unwrap_or_default();
    let branch = standing_branch(&declared.project_ref, &declared.role);
    if worked != branch {
        changes.push(was_now("branch", Some(worked).filter(|worked| !worked.is_empty()), Some(&branch)));
    }
    changes
}

/// The command that rolls standing role `ensure`, starting its crew again if its launches failed.
pub fn ensure_roll_command(ensure: &str) -> String {
    format!("flotilla ensure roll {ensure}")
}

/// How `declared` differs from the configuration that admitted a role's current generation, one
/// line per change; `admitted` is `None` when that generation recorded none. Empty when they agree.
/// A role's drift is derived from its generation, never held (#3108).
fn config_changes(declared: &ConvoyEnsureSpec, admitted: Option<&ConvoyEnsureSpec>) -> Vec<String> {
    let Some(old) = admitted else {
        // Never infer a previous generation's admission baseline from the
        // latest observed declaration: it may already have silently drifted.
        return vec!["the settings it was started with were not recorded".into()];
    };
    let mut changes = Vec::new();
    for repo in declared.repositories.iter().filter(|repo| !old.repositories.contains(repo)) {
        changes.push(format!("repository added: {repo}"));
    }
    for repo in old.repositories.iter().filter(|repo| !declared.repositories.contains(repo)) {
        changes.push(format!("repository removed: {repo}"));
    }
    if old.repositories != declared.repositories && changes.is_empty() {
        changes.push("repository order changed".into());
    }
    if old.workflow_ref != declared.workflow_ref {
        // An empty one is the workflow the role's parent chain gives.
        let named = |workflow| Some(workflow).filter(|workflow: &&str| !workflow.is_empty()).or(Some("the role's own"));
        changes.push(was_now("workflow", named(&old.workflow_ref), named(&declared.workflow_ref)));
    }
    if old.placement_policy != declared.placement_policy {
        changes.push(was_now("placement", old.placement_policy.as_deref(), declared.placement_policy.as_deref()));
    }
    if old.agent_overrides != declared.agent_overrides {
        changes.extend(agent_changes(&old.agent_overrides, &declared.agent_overrides));
    }
    if old.presents_as != declared.presents_as {
        changes.push(was_now("presentation", old.presents_as.as_deref(), declared.presents_as.as_deref()));
    }
    if old.escalation_reason != declared.escalation_reason {
        changes.push(was_now("reason for its placement", old.escalation_reason.as_deref(), declared.escalation_reason.as_deref()));
    }
    if old.project_ref != declared.project_ref {
        changes.push(was_now("project", Some(&old.project_ref), Some(&declared.project_ref)));
    }
    if old.role != declared.role {
        changes.push(was_now("role", Some(&old.role), Some(&declared.role)));
    }
    changes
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

/// What a person is told of standing role `declared` running with settings changed since, as
/// `changes` lists: what is running in the first line, then each change.
pub fn drift_message(declared: &ConvoyEnsureSpec, ensure: &str, changes: &[String]) -> String {
    let capitalized = |line: &String| {
        let mut chars = line.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    };
    let changes = changes.iter().map(|change| format!("- {}", capitalized(change))).collect::<Vec<_>>().join("\n");
    format!(
        "The {} {} is running with old settings\n\nWhat changed since it started:\n\n{changes}\n\n\
         Relaunch it to use the new settings, or acknowledge this to leave it as it is. \
         `{}` relaunches it from a terminal.",
        declared.project_ref,
        declared.role,
        ensure_roll_command(ensure)
    )
}

/// A ConvoyEnsure holds no status: a standing role's state is derived from its generations
/// (#3108). An older status object decodes, its fields dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvoyEnsureStatus {}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;

    // Behaviour: an ensure has no status, so an older status object decodes with its fields dropped.
    #[test]
    fn an_older_status_decodes_to_the_empty_status() {
        for value in [json!({ "strikes": 3, "hold_reason": "restart_limit" }), json!({})] {
            let status: ConvoyEnsureStatus = serde_json::from_value(value).expect("decode status");
            assert_eq!(status, ConvoyEnsureStatus {});
        }
    }

    // Behaviour: a person reads each changed setting in words, before and after, and nothing of how
    // the record holds it.
    #[test]
    fn a_drift_is_told_in_words() {
        let declared = |change: serde_json::Value| -> ConvoyEnsureSpec {
            let mut spec = json!({ "project_ref": "porthole", "role": "governor", "workflow_ref": "govern", "repositories": [] });
            spec.as_object_mut().expect("a spec").extend(change.as_object().expect("a change").clone());
            serde_json::from_value(spec).expect("decode ensure")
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
            (json!({ "presents_as": "project" }), json!({}), "presentation: was project, now not set"),
            (json!({}), json!({ "workflow_ref": "" }), "workflow: was govern, now the role's own"),
        ];
        for (old, new, says) in cases {
            assert_eq!(config_changes(&declared(new), Some(&declared(old))), [says]);
        }
        let told = drift_message(&declared(json!({})), "porthole-governor", &["placement: was not set, now docker".into()]);
        assert_eq!(told.lines().next(), Some("The porthole governor is running with old settings"));
        assert!(
            told.contains("\n- Placement: was not set, now docker\n") && told.contains("`flotilla ensure roll porthole-governor`"),
            "{told}"
        );
    }

    #[test]
    fn agent_overrides_are_optional_and_empty_values_serialize_away() {
        let spec: ConvoyEnsureSpec = serde_json::from_value(json!({
            "project_ref": "flotilla",
            "role": "governor",
            "workflow_ref": "govern",
            "repositories": []
        }))
        .expect("decode ensure without agent overrides");

        assert!(spec.agent_overrides.is_empty());
        assert!(serde_json::to_value(spec).expect("serialize ensure").get("agent_overrides").is_none());
    }
}
