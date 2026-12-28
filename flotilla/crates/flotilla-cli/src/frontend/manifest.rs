use std::{collections::BTreeSet, sync::Arc};

use color_eyre::Result;
use flotilla_protocol::{commands::CommandValue, output::OutputFormat, Command, CommandAction, NodeId};

use binnacle_described::DescribedSource;

use super::attach::{
    select::{nested, text},
    tables,
};
use crate::cli::args::{Cli, ManifestApplyArgs, ManifestRecordArgs, ManifestSubCommand, ReconcileArgs};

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

/// The standing convoys of `convoys`, the `convoys` table, whose crews run other settings than git
/// declares now.
fn drifted(convoys: &DescribedSource) -> BTreeSet<String> {
    let changed =
        |row| nested(convoys, row, "standing.changes").is_some_and(|changes| changes.as_array().is_some_and(|all| !all.is_empty()));
    convoys.row_keys().iter().filter(|&&row| changed(row)).filter_map(|&row| text(convoys, row, "metadata.name")).collect()
}

/// `flotilla convoy roll --drifted`: rolls each changed standing convoy.
pub async fn run_roll_drifted(cli: &Cli, format: OutputFormat) -> Result<()> {
    let daemon = connect_daemon(cli).await?;
    let at = cli.daemon_endpoint().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let names = drifted(&tables::read(&at, tables::CONVOYS).await.map_err(|error| color_eyre::eyre::eyre!(error))?);
    let total = names.len();
    let mut errors = Vec::new();
    for name in names {
        let action = CommandAction::ConvoyRoll { namespace: None, name: name.clone() };
        let command = Command { node_id: None, provisioning_target: None, context_repo: None, action };
        match crate::cli::run_command(&*daemon, command, format).await {
            Ok(CommandValue::Error { message }) | Err(message) => errors.push(format!("{name}: {message}")),
            Ok(_) => {}
        }
    }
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
    use serde_json::json;

    use super::tables;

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

    // Behaviour (#5633): the changed standing convoys are those whose row lists a change: not one
    // that runs its declared settings, one that has not started, or an ordinary one.
    #[test]
    fn drifted_convoys_are_those_whose_rows_list_changes() {
        let columns = [("metadata.name", "string"), ("standing.started", "boolean"), ("standing.changes", "array")];
        let rows = [
            json!({ "metadata.name": "governor#1", "standing.started": true, "standing.changes": ["workflow: was a, now b"] }),
            json!({ "metadata.name": "scout#1", "standing.started": true, "standing.changes": [] }),
            json!({ "metadata.name": "keeper#1", "standing.started": false, "standing.changes": [] }),
            json!({ "metadata.name": "ordinary#1" }),
        ];
        assert_eq!(super::drifted(&fed(tables::CONVOYS, &columns, &rows)), ["governor#1".to_owned()].into());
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
