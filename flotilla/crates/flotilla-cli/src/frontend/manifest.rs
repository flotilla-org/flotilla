use std::sync::Arc;

use color_eyre::Result;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction, NodeId};

use binnacle_described::DescribedSource;
use flotilla_protocol::ConvoyPhase;
use flotilla_resources::ConvoyEnsureSpec;

use super::attach::{
    select::{nested, text},
    tables,
};
use crate::cli::args::{Cli, EnsureSubCommand, ManifestApplyArgs, ManifestRecordArgs, ManifestSubCommand, ReconcileArgs};

use super::connection::{cli_surface_from, connect_daemon, reset_sigpipe};
use super::resource::run_control_command;
use super::targets::resolve_optional_host_node;

pub async fn run_manifest_command(cli: &Cli, command: ManifestSubCommand, format: OutputFormat) -> Result<()> {
    use flotilla_protocol::ManifestResolution;
    reset_sigpipe();
    match command {
        ManifestSubCommand::Status { root, namespace, host } => run_status(cli, root, namespace, host, format).await,
        ManifestSubCommand::Apply(args) => run_apply(cli, args, format).await,
        ManifestSubCommand::Sync(args) => run_resolution(cli, args, ManifestResolution::Sync, format).await,
        ManifestSubCommand::Adopt(args) => run_resolution(cli, args, ManifestResolution::Adopt, format).await,
        ManifestSubCommand::Explain(args) => run_explain(cli, args, format).await,
        ManifestSubCommand::Delete(ManifestRecordArgs { kind, name, namespace, host }) => {
            let node_id = resolve_optional_host_node(cli, host.as_deref()).await?;
            run_at(cli, node_id, CommandAction::ResourceDelete { namespace, kind, name, replica_origin: None }, format).await
        }
    }
}

pub async fn run_reconcile_command(cli: &Cli, args: ReconcileArgs, format: OutputFormat) -> Result<()> {
    let ReconcileArgs { kind, name, namespace } = args;
    run_at(cli, None, CommandAction::ResourceReconcileNow { namespace, kind, name }, format).await
}

async fn run_at(cli: &Cli, node_id: Option<NodeId>, action: CommandAction, format: OutputFormat) -> Result<()> {
    run_control_command(cli, Command { node_id, provisioning_target: None, context_repo: None, action }, format).await
}

async fn run_apply(cli: &Cli, args: ManifestApplyArgs, format: OutputFormat) -> Result<()> {
    let node_id = resolve_optional_host_node(cli, args.host.as_deref()).await?;
    let raw = std::fs::read_to_string(&args.file)
        .map_err(|error| color_eyre::eyre::eyre!("read manifest document {}: {error}", args.file.display()))?;
    let document: serde_json::Value =
        serde_yml::from_str(&raw).map_err(|error| color_eyre::eyre::eyre!("parse manifest document {}: {error}", args.file.display()))?;
    run_at(cli, node_id, CommandAction::ResourceApply { namespace: args.namespace, document }, format).await
}

/// Reads the record's annotations by the resource API: no table holds them.
async fn run_explain(cli: &Cli, args: ManifestRecordArgs, format: OutputFormat) -> Result<()> {
    use flotilla_client::resource::{ResourceClient, ResourceGetRequest};
    let node_id = resolve_optional_host_node(cli, args.host.as_deref()).await?;
    let request = ResourceGetRequest::builder().kind(args.kind).name(args.name).namespace(args.namespace).maybe_node_id(node_id).build();
    let read = ResourceClient::new(connect_daemon(cli).await?).get(request).await.map_err(|error| color_eyre::eyre::eyre!(error))?;
    let explained: Vec<_> = read.records.iter().filter_map(|record| record.object.as_ref()).map(charter_record_explanation).collect();
    match format {
        OutputFormat::Json => println!("{}", flotilla_protocol::output::json_pretty(&explained)),
        OutputFormat::Human => explained.iter().for_each(|record| println!("{}", flotilla_protocol::output::json_pretty(record))),
    }
    Ok(())
}

fn charter_record_explanation(object: &serde_json::Value) -> serde_json::Value {
    let annotations = &object["metadata"]["annotations"];
    serde_json::json!({
        "kind": object["kind"], "namespace": object["metadata"]["namespace"], "name": object["metadata"]["name"],
        "charter": {
            "source": annotations["flotilla.work/manifest-source"].as_str()
                .or_else(|| annotations["flotilla.work/source-repository"].as_str()),
            "path": annotations["flotilla.work/manifest-path"].as_str()
                .or_else(|| annotations["flotilla.work/source-entry-path"].as_str()),
            "revision": annotations["flotilla.work/manifest-revision"].as_str()
                .or_else(|| annotations["flotilla.work/source-commit"].as_str()),
            "root": annotations["flotilla.work/manifest-reconciler-root"],
            "verification_inputs": annotations[flotilla_charter::ops_entry::VERIFICATION_PROVENANCE_ANNOTATION].as_str()
                .and_then(|encoded| serde_json::from_str::<serde_json::Value>(encoded).ok()),
        },
    })
}

async fn run_status(cli: &Cli, root: Option<String>, namespace: String, host: Option<String>, format: OutputFormat) -> Result<()> {
    let node_id = resolve_optional_host_node(cli, host.as_deref()).await?;
    let daemon = connect_daemon(cli).await?;
    let response = flotilla_client::resource::ResourceClient::new(Arc::clone(&daemon))
        .manifest_roots(namespace, node_id)
        .await
        .map_err(|error| color_eyre::eyre::eyre!(error))?;
    let mut rows = Vec::new();
    let mut found = false;
    for record in response.records {
        let Some(object) = record.object else { continue };
        let name = object["metadata"]["name"].as_str().unwrap_or_default();
        if root.as_deref().is_some_and(|root| root != name) {
            continue;
        }
        found = true;
        let spec: flotilla_resources::ManifestRootSpec =
            serde_json::from_value(object["spec"].clone()).map_err(|error| color_eyre::eyre::eyre!("decode ManifestRoot spec: {error}"))?;
        let status: flotilla_resources::ManifestRootStatus = object
            .get("status")
            .filter(|value| !value.is_null())
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| color_eyre::eyre::eyre!("decode ManifestRoot status: {error}"))?
            .unwrap_or_default();
        rows.push((
            serde_json::json!({
                "root": name, "binding": spec.binding, "applied_revision": status.applied_revision,
                "document": {"path": "<source>"},
                "state": {
                    "phase": if status.stalled.is_some() { "refused" } else if status.applied_revision.is_some() { "applied" } else { "pending" },
                    "reason": status.source_error.as_deref().or_else(|| status.stalled.as_ref().map(|stall| stall.evidence.as_str())),
                },
            }),
            None,
        ));
        for (key, state) in status.documents {
            let pending_resolution =
                spec.resolutions.get(&key).filter(|resolution| state.resolved_token.as_deref() != Some(resolution.token.as_str()));
            let resolution_action = spec
                .resolutions
                .get(&key)
                .filter(|resolution| state.resolved_token.as_deref() == Some(resolution.token.as_str()))
                .map(|resolution| resolution.action);
            rows.push((
                serde_json::json!({
                    "root": name,
                    "document": {"path": key.path, "kind": key.kind, "namespace": key.namespace, "name": key.name},
                    "state": state,
                    "pending_resolution": pending_resolution.map(|resolution| &resolution.action),
                }),
                resolution_action,
            ));
        }
    }
    if root.is_some() && !found {
        return Err(color_eyre::eyre::eyre!("ManifestRoot {} not found", root.unwrap_or_default()));
    }
    if format == OutputFormat::Json {
        println!("{}", flotilla_protocol::output::json_pretty(&rows.iter().map(|(row, _)| row).collect::<Vec<_>>()));
    } else {
        for (row, resolution_action) in rows {
            println!("{}", format_manifest_status_row(&row, resolution_action));
        }
    }
    Ok(())
}

fn format_manifest_status_row(row: &serde_json::Value, resolution_action: Option<flotilla_resources::ResolutionAction>) -> String {
    let key = &row["document"];
    let phase = row["state"]["phase"].as_str().unwrap_or("unknown");
    let reason = row["state"]["reason"].as_str().unwrap_or("");
    let reason = match row["state"]["removed_in"].as_str() {
        Some(revision) if reason.is_empty() => format!("removed in {revision}"),
        Some(revision) => format!("removed in {revision}: {reason}"),
        None => reason.to_string(),
    };
    let reason = row["applied_revision"].as_str().map(|revision| format!("{reason} (applied {revision})")).unwrap_or(reason);
    let pending = row["pending_resolution"].as_str().map(|action| format!("pending {action}")).unwrap_or_default();
    let reason = if resolution_action == Some(flotilla_resources::ResolutionAction::Adopt)
        && row["state"]["resolution_outcome"].get("failed").is_some()
    {
        format!("{reason}; adoption may have rewritten the source file; inspect it before retrying with a new token")
    } else {
        reason
    };
    format!(
        "{}\t{}\t{}/{}/{}\t{}\t{}\t{}",
        row["root"].as_str().unwrap_or_default(),
        key["path"].as_str().unwrap_or_default(),
        key["kind"].as_str().unwrap_or_default(),
        key["namespace"].as_str().unwrap_or_default(),
        key["name"].as_str().unwrap_or_default(),
        phase,
        pending,
        reason
    )
}

/// A standing role's live convoy, as the `convoys` table's row reads.
#[derive(Clone, Debug)]
struct Generation {
    ensure: String,
    launch: i64,
    /// The configuration that admitted it.
    admitted: Option<ConvoyEnsureSpec>,
    branch: Option<String>,
}

impl Generation {
    /// The live convoys of `convoys` that a standing role was admitted as.
    fn listed(convoys: &DescribedSource) -> Result<Vec<Generation>> {
        let mut generations = Vec::new();
        for &row in convoys.row_keys() {
            let Some(ensure) = text(convoys, row, "ensured_from") else { continue };
            let phase = text(convoys, row, "status.phase").unwrap_or_default();
            if serde_json::from_value::<ConvoyPhase>(serde_json::Value::String(phase)).is_ok_and(ConvoyPhase::is_terminal) {
                continue;
            }
            let launch = nested(convoys, row, "launch").and_then(|launch| launch.as_i64());
            generations.push(Generation {
                launch: launch.ok_or_else(|| color_eyre::eyre::eyre!("a convoy of {ensure} has no launch"))?,
                admitted: nested(convoys, row, "ensure_admission").map(serde_json::from_value).transpose()?,
                branch: text(convoys, row, "spec.ref"),
                ensure,
            });
        }
        Ok(generations)
    }
}

/// The standing roles `ensures`, the `convoy_ensure` table, declares, by name: every home's rows, so
/// a name may be declared more than once.
fn declared_ensures(ensures: &DescribedSource) -> Result<Vec<(String, ConvoyEnsureSpec)>> {
    let declared = |&row: &_| {
        let name = text(ensures, row, "resource.name").ok_or_else(|| color_eyre::eyre::eyre!("a ConvoyEnsure row has no name"))?;
        let required = |field: &str| text(ensures, row, field).ok_or_else(|| color_eyre::eyre::eyre!("ConvoyEnsure {name} has no {field}"));
        let list = |field: &str| nested(ensures, row, field).ok_or_else(|| color_eyre::eyre::eyre!("ConvoyEnsure {name} has no {field}"));
        let spec = ConvoyEnsureSpec::builder()
            .project_ref(required("project")?)
            .role(required("role")?)
            .maybe_driver_ref(text(ensures, row, "driver"))
            .workflow_ref(text(ensures, row, "workflow").unwrap_or_default())
            .maybe_placement_policy(text(ensures, row, "placement"))
            .maybe_escalation_reason(text(ensures, row, "escalation_reason"))
            .repositories(serde_json::from_value(list("repositories")?)?)
            .maybe_presents_as(text(ensures, row, "presents_as"))
            .agent_overrides(serde_json::from_value(list("agent_overrides")?)?)
            .build();
        Ok((name, spec))
    };
    ensures.row_keys().iter().map(declared).collect()
}

/// The ensures whose current generation (newest live convoy ensured from them) was admitted under
/// another configuration than they declare now. Drift is derived from the generation, never held.
fn drifted_ensure_names(
    ensures: impl IntoIterator<Item = (String, ConvoyEnsureSpec)>,
    generations: impl IntoIterator<Item = Generation>,
) -> std::collections::BTreeSet<String> {
    let mut current = std::collections::BTreeMap::<String, Generation>::new();
    for generation in generations {
        if current.get(&generation.ensure).is_none_or(|held| held.launch < generation.launch) {
            current.insert(generation.ensure.clone(), generation);
        }
    }
    let drifted = |(name, declared): &(String, ConvoyEnsureSpec)| {
        current.get(name).is_some_and(|generation| {
            !flotilla_resources::admission_changes(declared, generation.admitted.as_ref(), generation.branch.as_deref()).is_empty()
        })
    };
    // Homes declaring one name are one role: authority routing resolves the active generation and
    // rejects ambiguous multiple admissions.
    ensures.into_iter().filter(drifted).map(|(name, _)| name).collect()
}

pub async fn run_ensure_command(cli: &Cli, command: EnsureSubCommand, format: OutputFormat) -> Result<()> {
    let EnsureSubCommand::Roll { name, drifted, namespace, host } = command;
    let node_id = resolve_optional_host_node(cli, host.as_deref()).await?;
    let daemon = connect_daemon(cli).await?;
    let names = if drifted {
        let at = cli.daemon_endpoint().map_err(|error| color_eyre::eyre::eyre!(error))?;
        let read = async |table| tables::read(&at, table).await.map_err(|error| color_eyre::eyre::eyre!(error));
        let ensures = read(tables::ENSURES).await?;
        let convoys = read(tables::CONVOYS).await?;
        drifted_ensure_names(declared_ensures(&ensures)?, Generation::listed(&convoys)?)
    } else {
        std::collections::BTreeSet::from([name.expect("clap requires a name without --drifted")])
    };
    let total = names.len();
    let mut errors = Vec::new();
    for name in names {
        let result = crate::cli::run_command(
            &*daemon,
            Command {
                node_id: node_id.clone(),
                provisioning_target: None,
                context_repo: None,
                action: CommandAction::ConvoyEnsureRoll { namespace: namespace.clone(), name: name.clone() },
            },
            format,
        )
        .await;
        match result {
            Ok(CommandValue::Error { message }) => errors.push(format!("{name}: {message}")),
            Err(message) => errors.push(format!("{name}: {message}")),
            Ok(_) => {}
        }
    }
    // A successful request can be a no-op or a driver handoff, not an admission.
    match format {
        OutputFormat::Human => println!("{} successful, {} failed", total - errors.len(), errors.len()),
        OutputFormat::Json => println!("{}", serde_json::json!({"successful": total - errors.len(), "failed": errors.len()})),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(color_eyre::eyre::eyre!(errors.join("\n")))
    }
}

async fn run_resolution(
    cli: &Cli,
    args: ManifestRecordArgs,
    resolution: flotilla_protocol::ManifestResolution,
    format: OutputFormat,
) -> Result<()> {
    let ManifestRecordArgs { kind, name, namespace, host } = args;
    let node_id = resolve_optional_host_node(cli, host.as_deref()).await?;
    let principal =
        cli_surface_from(std::env::var("FLOTILLA_CREW_ROLE").ok().as_deref(), std::env::var("FLOTILLA_NAMESPACE").ok().as_deref())
            .principal_ref;
    let requested_by = format!("{}/{}", principal.namespace, principal.name);
    run_at(cli, node_id, CommandAction::ResourceManifestResolve { namespace, kind, name, resolution, requested_by }, format).await
}

#[cfg(test)]
mod tests {
    use binnacle_described::{decode_json_line, DescribedSource, HostRequest, Received, Scope};
    use flotilla_resources::ConvoyEnsureSpec;
    use serde_json::json;

    use super::{tables, Generation};

    /// `table` holding `rows` of `columns`, each a name and type, the first its key, as its watch
    /// sends them.
    fn fed(table: &str, columns: &[(&str, &str)], rows: &[serde_json::Value]) -> DescribedSource {
        let mut source = DescribedSource::new(table, Scope::new("flotilla"));
        assert!(matches!(source.poll_request(), Some(HostRequest::OpenWatch(_))));
        let fields: Vec<_> = columns.iter().map(|(name, ty)| json!({ "name": name, "type": ty })).collect();
        let schema = json!({ "fields": fields, "primaryKey": [columns[0].0] });
        for message in [json!({ "type": "table", "schema": schema }), json!({ "type": "rows", "rows": rows })] {
            let message = decode_json_line(message.to_string().as_bytes()).expect("a watch message");
            assert!(matches!(source.receive(message), Received::Applied(_)));
        }
        source
    }

    /// The standing roles' live convoys among `rows` of the `convoys` table.
    fn generations(rows: &[serde_json::Value]) -> color_eyre::Result<Vec<Generation>> {
        let columns = [
            ("metadata.name", "string"),
            ("ensured_from", "string"),
            ("launch", "integer"),
            ("status.phase", "string"),
            ("ensure_admission", "object"),
            ("spec.ref", "string"),
        ];
        Generation::listed(&fed(tables::CONVOYS, &columns, rows))
    }

    // Glue: explain projects applier-owned provenance from both authored record formats.
    #[test]
    fn explain_reports_charter_revision() {
        for (source, path, revision) in
            [("manifest-source", "manifest-path", "manifest-revision"), ("source-repository", "source-entry-path", "source-commit")]
        {
            let annotations = json!({ format!("flotilla.work/{source}"): "repo", format!("flotilla.work/{path}"): "input.yaml", format!("flotilla.work/{revision}"): "commit-123" });
            let explanation = super::charter_record_explanation(
                &json!({ "kind": "Project", "metadata": { "name": "app", "namespace": "flotilla", "annotations": annotations }}),
            );
            assert_eq!(explanation["charter"]["revision"], "commit-123");
            assert_eq!(explanation["charter"]["path"], "input.yaml");
            assert_eq!(explanation["charter"]["source"], "repo");
        }
    }

    // Behaviour (#5274): a `convoy_ensure` row carries every field a role's drift is judged by, so
    // the declaration read from it is the one stored, whichever optional fields it holds; a row
    // without its repositories is an error, not a role declaring none.
    #[test]
    fn a_declared_role_is_read_whole_from_its_row() {
        let columns = [
            ("resource.name", "string"),
            ("project", "string"),
            ("role", "string"),
            ("driver", "string"),
            ("workflow", "string"),
            ("placement", "string"),
            ("escalation_reason", "string"),
            ("presents_as", "string"),
            ("repositories", "array"),
            ("agent_overrides", "array"),
        ];
        let agents = json!([{ "capability": "governor", "adapter": "claude-code" }]);
        let full = json!({
            "resource.name": "governor", "project": "demo", "role": "governor", "driver": "kiwi", "workflow": "standing",
            "placement": "lab", "escalation_reason": "why", "presents_as": "Gov", "repositories": ["a", "b"], "agent_overrides": agents,
        });
        let least = json!({ "resource.name": "scout", "project": "demo", "role": "scout", "workflow": "", "repositories": [], "agent_overrides": [] });
        let read = super::declared_ensures(&fed(tables::ENSURES, &columns, &[full, least.clone()])).expect("typed rows");
        let stored = [
            json!({
                "project_ref": "demo", "role": "governor", "driver_ref": "kiwi", "workflow_ref": "standing", "placement_policy": "lab",
                "escalation_reason": "why", "presents_as": "Gov", "repositories": ["a", "b"], "agent_overrides": agents,
            }),
            json!({ "project_ref": "demo", "role": "scout", "workflow_ref": "", "repositories": [] }),
        ];
        let stored = stored.map(|spec| serde_json::from_value::<ConvoyEnsureSpec>(spec).expect("a spec"));
        assert_eq!(read, [("governor".to_owned(), stored[0].clone()), ("scout".to_owned(), stored[1].clone())]);

        let mut partial = least;
        partial.as_object_mut().expect("a row").remove("repositories");
        assert!(super::declared_ensures(&fed(tables::ENSURES, &columns, &[partial])).is_err());
    }

    // Behaviour (#3108): an ensure is drifted when its current generation, the newest live convoy
    // ensured from it, was admitted under another configuration or works on another branch than
    // its project and role name (#4818); older or ended generations and replica copies do not
    // count twice, and a malformed record is an error, not a silent skip.
    #[test]
    fn drifted_batch_selection_reads_each_roles_current_generation() {
        use flotilla_protocol::ConvoyPhase;
        let declared = |role: &str, workflow: &str| {
            ConvoyEnsureSpec::builder()
                .project_ref("demo".to_string())
                .role(role.to_string())
                .workflow_ref(workflow.to_string())
                .repositories(vec![])
                .build()
        };
        let ensures = ["governor", "scout", "keeper"].map(|role| (role.to_owned(), declared(role, "standing")));
        let on_branch = |name: &str, ensure: &str, launch: u64, phase: ConvoyPhase, admitted: &ConvoyEnsureSpec, branch: &str| {
            json!({
                "metadata.name": name, "ensured_from": ensure, "launch": launch, "status.phase": phase,
                "ensure_admission": admitted, "spec.ref": branch,
            })
        };
        let generation = |name: &str, ensure: &str, launch: u64, phase: ConvoyPhase, admitted: &ConvoyEnsureSpec| {
            on_branch(name, ensure, launch, phase, admitted, &format!("demo/{ensure}"))
        };
        let convoys = vec![
            // The governor's current generation predates a workflow change; an ended newer one does not count.
            generation("governor-1", "governor", 1, ConvoyPhase::Active, &declared("governor", "older")),
            generation("governor-2", "governor", 2, ConvoyPhase::Failed, &declared("governor", "standing")),
            // The scout's current generation is its newest live one, admitted as declared.
            generation("scout-1", "scout", 1, ConvoyPhase::Active, &declared("scout", "older")),
            generation("scout-2", "scout", 2, ConvoyPhase::Active, &declared("scout", "standing")),
            // The keeper was admitted as declared, on the branch an older build named by its role alone.
            on_branch("keeper-1", "keeper", 1, ConvoyPhase::Active, &declared("keeper", "standing"), "keeper"),
        ];
        let replicated = ensures.iter().chain(ensures.iter()).cloned();
        assert_eq!(
            super::drifted_ensure_names(replicated, generations(&convoys).expect("typed rows")),
            std::collections::BTreeSet::from(["governor".to_string(), "keeper".to_string()])
        );
        let mut malformed = convoys[0].clone();
        malformed["ensure_admission"] = json!({ "role": 7 });
        assert!(generations(&[malformed]).is_err(), "malformed records must not silently disappear");
    }

    #[test]
    fn manifest_status_warns_that_failed_adoption_may_have_written_source() {
        let row = serde_json::json!({
            "root": "manifest-123",
            "document": {"path": "policy.yaml", "kind": "FulfilmentKind", "namespace": "flotilla", "name": "adopt-me"},
            "state": {
                "phase": "refused",
                "reason": "live spec changed while adopting",
                "resolved_token": "token-1",
                "resolution_outcome": {"failed": "live spec changed while adopting"}
            },
            "pending_resolution": null
        });

        assert_eq!(
            super::format_manifest_status_row(&row, Some(flotilla_resources::ResolutionAction::Adopt)),
            "manifest-123\tpolicy.yaml\tFulfilmentKind/flotilla/adopt-me\trefused\t\tlive spec changed while adopting; adoption may have rewritten the source file; inspect it before retrying with a new token"
        );
    }

    // Behaviour (#3992): a removed document's row names the revision that removed it.
    #[test]
    fn manifest_status_names_the_revision_that_removed_a_document() {
        let row = |state: serde_json::Value| {
            serde_json::json!({
                "root": "manifest-123",
                "document": {"path": "grant.json", "kind": "CredentialGrant", "namespace": "flotilla", "name": "grant"},
                "state": state,
                "pending_resolution": null
            })
        };
        assert_eq!(
            super::format_manifest_status_row(&row(serde_json::json!({"phase": "deleted", "removed_in": "f451954"})), None),
            "manifest-123\tgrant.json\tCredentialGrant/flotilla/grant\tdeleted\t\tremoved in f451954"
        );
        let orphaned = serde_json::json!({"phase": "orphaned", "reason": "live spec edited", "removed_in": "f451954"});
        assert_eq!(
            super::format_manifest_status_row(&row(orphaned), None),
            "manifest-123\tgrant.json\tCredentialGrant/flotilla/grant\torphaned\t\tremoved in f451954: live spec edited"
        );
    }

    #[test]
    fn manifest_status_does_not_warn_for_failed_sync() {
        let row = serde_json::json!({
            "root": "manifest-123",
            "document": {"path": "policy.yaml", "kind": "FulfilmentKind", "namespace": "flotilla", "name": "adopt-me"},
            "state": {
                "phase": "refused",
                "reason": "live spec changed while syncing",
                "resolution_outcome": {"failed": "live spec changed while syncing"}
            },
            "pending_resolution": null
        });

        assert_eq!(
            super::format_manifest_status_row(&row, Some(flotilla_resources::ResolutionAction::Sync)),
            "manifest-123\tpolicy.yaml\tFulfilmentKind/flotilla/adopt-me\trefused\t\tlive spec changed while syncing"
        );
    }
}
