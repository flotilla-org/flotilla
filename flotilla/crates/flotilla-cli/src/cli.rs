pub mod args;
pub mod image_check;
pub mod retired;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write as _,
};

use chrono::{DateTime, Utc};
use comfy_table::{presets::UTF8_FULL_CONDENSED, Cell, Table};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{
    commands::project_refresh_words,
    commands::{ExplainedHolds, ExplainedSubjectFact},
    old_names::{OldNameSide, OldNamesResponse},
    output::OutputFormat,
    CliListKind, CliListResponse, Command, CommandValue, CrewListResponse, DaemonEvent, EnvironmentInfo, EnvironmentStatus,
    EvidenceFreshness, FleetHealthResponse, FleetHostStaleness, FleetListResponse, FleetObservationAgreement, FleetStaleness,
    FulfilmentListResponse, FulfilmentRow, HostProvidersResponse, HostStatusResponse, NodeInfo, ProjectListResponse, RepoProvidersResponse,
    StatusResponse, StreamKey,
};

use crate::socket::{DaemonEndpoint, SocketDaemon};

fn format_status_response_human(status: &StatusResponse) -> String {
    if status.repos.is_empty() {
        return "No repository provider status available.\n".into();
    }
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Repo", "Path", "Health", "Unavailable"]);
    for repo in &status.repos {
        let name = repo.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut health: Vec<String> = repo
            .provider_health
            .iter()
            .flat_map(|(cat, providers)| {
                providers.iter().map(move |(name, ok)| format!("{cat}/{name}: {}", if *ok { "ok" } else { "error" }))
            })
            .collect();
        health.sort();
        let health_str = if health.is_empty() { "-".into() } else { health.join(", ") };
        let unavailable = repo
            .unmet_requirements
            .iter()
            .map(|requirement| match &requirement.value {
                Some(value) => format!("{}: {value}", requirement.factory),
                None => format!("{}: {}", requirement.factory, requirement.kind),
            })
            .collect::<Vec<_>>()
            .join(", ");
        table.add_row(vec![
            Cell::new(&name),
            Cell::new(repo.path.display()),
            Cell::new(&health_str),
            Cell::new(if unavailable.is_empty() { "-" } else { &unavailable }),
        ]);
    }
    format!("{table}\n")
}

fn format_link(linked: bool) -> &'static str {
    if linked {
        "linked"
    } else {
        "unlinked"
    }
}

fn inventory_is_empty(inventory: &flotilla_protocol::ToolInventory) -> bool {
    inventory.binaries.is_empty() && inventory.sockets.is_empty() && inventory.auth.is_empty() && inventory.env_vars.is_empty()
}

fn environment_status_label(status: &EnvironmentStatus) -> String {
    match status {
        EnvironmentStatus::Building => "building".to_string(),
        EnvironmentStatus::Starting => "starting".to_string(),
        EnvironmentStatus::Running => "running".to_string(),
        EnvironmentStatus::Stopped => "stopped".to_string(),
        EnvironmentStatus::Failed(message) if message.starts_with(EnvironmentStatus::UNKNOWN) => message.clone(),
        EnvironmentStatus::Failed(message) => format!("failed: {message}"),
    }
}

fn format_visible_environments_human(environments: &[EnvironmentInfo]) -> String {
    if environments.is_empty() {
        return String::new();
    }

    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Kind", "Id", "Display Name", "Status", "Image"]);
    for environment in environments {
        match environment {
            EnvironmentInfo::Direct { id, display_name, status, .. } => {
                table.add_row(vec![
                    Cell::new("direct"),
                    Cell::new(id.as_str()),
                    Cell::new(display_name.as_deref().unwrap_or("-")),
                    Cell::new(environment_status_label(status)),
                    Cell::new("-"),
                ]);
            }
            EnvironmentInfo::Provisioned { id, display_name, image, status } => {
                table.add_row(vec![
                    Cell::new("provisioned"),
                    Cell::new(id.as_str()),
                    Cell::new(display_name.as_deref().unwrap_or("-")),
                    Cell::new(environment_status_label(status)),
                    Cell::new(image.as_str()),
                ]);
            }
        }
    }
    format!("Visible Environments:\n{table}\n")
}

fn node_label(node: &NodeInfo) -> &str {
    &node.display_name
}

fn format_host_list_human(response: &flotilla_protocol::HostListResponse) -> String {
    if response.hosts.is_empty() {
        return "No hosts known.\n".into();
    }

    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Host", "Node", "Local", "Link", "Summary", "Repos", "Stopped Controllers"]);
    for host in &response.hosts {
        table.add_row(vec![
            Cell::new(host.host_name.as_str()),
            Cell::new(host.node.as_ref().map(node_label).unwrap_or("-")),
            Cell::new(if host.is_local { "yes" } else { "no" }),
            Cell::new(format_link(host.linked)),
            Cell::new(if host.has_summary { "yes" } else { "no" }),
            Cell::new(host.repo_count),
            Cell::new(if host.stopped_controllers.is_empty() { "-".to_owned() } else { host.stopped_controllers.join("; ") }),
        ]);
    }
    format!("{table}\n")
}

fn format_observation_time(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(at) = at else {
        return "-".to_string();
    };
    let age = now.signed_duration_since(at).num_seconds().max(0);
    format!("{} ({age}s ago)", at.format("%Y-%m-%d %H:%M:%SZ"))
}

fn format_disk_free(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "-".to_string(), |bytes| format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
}

fn format_sleep_inhibition(health: &flotilla_protocol::SleepInhibitionHealth) -> String {
    match health {
        flotilla_protocol::SleepInhibitionHealth::NotRequired => "not required".to_string(),
        flotilla_protocol::SleepInhibitionHealth::Held => "held".to_string(),
        flotilla_protocol::SleepInhibitionHealth::Acquiring { consecutive_failures, .. } => {
            format!("acquiring ({consecutive_failures} failures)")
        }
        flotilla_protocol::SleepInhibitionHealth::Failed { consecutive_failures, message } => {
            format!("FAILED ({consecutive_failures}): {message}")
        }
    }
}

pub(crate) fn format_fleet_health_human(response: &FleetHealthResponse) -> String {
    let now = Utc::now();
    let mut output = if response.hosts.is_empty() {
        "No hosts known.\n".to_string()
    } else {
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec![
            "Host",
            "Version",
            "Daemon Gen",
            "Uptime",
            "Link",
            "Last Heartbeat",
            "Replica Sync",
            "Replica Gen",
            "Crew",
            "Convoys",
            "Surfaces",
            "Disk Free",
            "Blob Sync",
            "Sleep Inhibition",
            "Staleness",
            "Diagnosis",
            "Fulfilments",
        ]);
        for host in &response.hosts {
            let name = if host.is_local { format!("{} (local)", host.host) } else { host.host.to_string() };
            let row = match host.staleness {
                FleetHostStaleness::Current => "current",
                FleetHostStaleness::Stale => "STALE",
                FleetHostStaleness::Unknown => "unknown",
            };
            let mut diagnoses = Vec::new();
            if !host.degraded_conditions.is_empty() {
                diagnoses.push(format!("⚠ DEGRADED: {}", host.degraded_conditions.join("; ")));
            }
            if !host.credential_attention.is_empty() {
                let details = host.credential_attention.iter().map(|attention| attention.message.as_str()).collect::<Vec<_>>().join("; ");
                diagnoses.push(format!("⚠ CREDENTIALS: {details}"));
            }
            if matches!(&host.sleep_inhibition, flotilla_protocol::SleepInhibitionHealth::Failed { .. }) {
                diagnoses.push("⚠ SLEEP INHIBITION FAILED".to_string());
            }
            if host.observation_agreement == FleetObservationAgreement::Disagree {
                diagnoses.push("⚠ DISAGREE".to_string());
            }
            let diagnosis = if diagnoses.is_empty() {
                match host.observation_agreement {
                    FleetObservationAgreement::Unknown => "unknown".to_string(),
                    FleetObservationAgreement::Agree | FleetObservationAgreement::Disagree => "agree".to_string(),
                }
            } else {
                diagnoses.join("; ")
            };
            table.add_row(vec![
                Cell::new(name),
                Cell::new(host.daemon_version.as_deref().unwrap_or("-")),
                Cell::new(host.daemon_generation.as_deref().unwrap_or("-")),
                Cell::new(host.daemon_uptime_seconds.map_or_else(|| "-".to_string(), |seconds| format!("{seconds}s"))),
                Cell::new(format_link(host.linked)),
                Cell::new(format_observation_time(host.heartbeat_at, now)),
                Cell::new(format_observation_time(host.replica_last_sync, now)),
                Cell::new(host.replica_generation.as_deref().unwrap_or("-")),
                Cell::new(host.crew_count),
                Cell::new(host.convoy_count),
                Cell::new(format!(
                    "{} available · {} handled · {} need you",
                    host.surface_states.available, host.surface_states.stalled_handled, host.surface_states.needs_you
                )),
                Cell::new(format_disk_free(host.disk_free_bytes)),
                Cell::new(host.blob_sync.as_ref().map_or_else(
                    || "-".to_string(),
                    |sync| match &sync.last_error {
                        Some(error) => format!("{} pending; {error}", sync.pending_count),
                        None => format!("{} pending", sync.pending_count),
                    },
                )),
                Cell::new(format_sleep_inhibition(&host.sleep_inhibition)),
                Cell::new(row),
                Cell::new(diagnosis),
                Cell::new(host.fulfilments.iter().map(format_fulfilment_summary).collect::<Vec<_>>().join("; ")),
            ]);
        }
        format!("{table}\n")
    };
    if !response.forge_budgets.is_empty() {
        output.push_str("\nForge budgets (hourly):\n");
        for row in &response.forge_budgets {
            output.push_str(&format!(
                "  {} / {} / {}: {} calls, {} reported cost, {} calls without reported cost, remaining {}, retry {}\n",
                row.host,
                row.identity,
                row.budget,
                row.calls,
                row.reported_cost,
                row.unreported_calls,
                row.remaining.map(|value| value.to_string()).unwrap_or_else(|| "unknown".into()),
                row.retry_at.map(|at| at.to_rfc3339()).unwrap_or_else(|| "none".into())
            ));
        }
    }
    output
}

fn format_fulfilment_summary(kind: &FulfilmentRow) -> String {
    let harnesses = kind
        .harnesses
        .iter()
        .map(|(name, facts)| {
            let models = facts
                .models
                .iter()
                .map(|(model, fact)| format!("{model}={} ({})", if fact.usable { "yes" } else { "no" }, fact.source))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name} {} [{models}]", facts.version)
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{}: {} | {}", kind.name, kind.grants.join(", "), harnesses)
}

pub(crate) fn format_fulfilment_list_human(response: &FulfilmentListResponse) -> String {
    if response.kinds.is_empty() {
        return "No fulfilment kinds known.\n".to_string();
    }
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Kind", "Host", "Realisation", "Pool", "Grants", "Harness / Models", "Toolchains", "GUI", "Free Slots"]);
    for kind in &response.kinds {
        let harnesses = kind
            .harnesses
            .iter()
            .map(|(name, facts)| {
                let models = facts
                    .models
                    .iter()
                    .map(|(model, fact)| format!("{model}: {} ({})", if fact.usable { "yes" } else { "no" }, fact.source))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{name} {}: {models}", facts.version)
            })
            .collect::<Vec<_>>()
            .join("; ");
        table.add_row(vec![
            Cell::new(&kind.name),
            Cell::new(&kind.host_ref),
            Cell::new(&kind.realisation),
            Cell::new(&kind.pool),
            Cell::new(kind.grants.join(", ")),
            Cell::new(harnesses),
            Cell::new(kind.toolchains.iter().map(|(name, version)| format!("{name} {version}")).collect::<Vec<_>>().join(", ")),
            Cell::new(kind.gui_session_logged_in.map_or("-", |logged_in| if logged_in { "yes" } else { "no" })),
            Cell::new(slots_now(kind.free_vessel_slots, kind.max_vessels, kind.crew_pool_missing)),
        ]);
    }
    format!("{table}\n")
}

/// The vessel slots a kind has now: none can be used while its terminal pool is missing.
fn slots_now(free: Option<u32>, cap: Option<u32>, crew_pool_missing: Option<bool>) -> String {
    match crew_pool_missing {
        Some(true) => "no terminal pool".to_string(),
        Some(false) | None => vessel_slots(free, cap),
    }
}

/// Free vessel slots, with the host's declared cap when it has one (#3793).
fn vessel_slots(free: Option<u32>, cap: Option<u32>) -> String {
    match (free, cap) {
        (Some(free), Some(cap)) => format!("{free} of {cap}"),
        (None, Some(cap)) => format!("unknown of {cap}"),
        (Some(free), None) => free.to_string(),
        (None, None) => "unbounded".to_string(),
    }
}

fn format_project_list_human(response: &ProjectListResponse) -> String {
    if response.projects.is_empty() {
        return "No projects known.\n".into();
    }

    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Project", "Fleet", "Parent", "Display Name", "Repositories", "Issue Source", "Workflow", "Conflict", "Address"]);
    for project in &response.projects {
        let repository_count = project.repositories.len();
        let repositories = if repository_count <= 3 {
            project
                .repositories
                .iter()
                .map(|repository| repository.slug.as_deref().unwrap_or(flotilla_protocol::UNKNOWN_REPOSITORY_LABEL))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            format!("{repository_count} repositories")
        };
        let issue_source = match project.issue_sources.as_slice() {
            [] => "-".to_string(),
            [source] => format!("{} / {}", source.service.trim_end_matches('/'), source.scope),
            sources => format!("{} sources", sources.len()),
        };
        let stale_marker = if project.declaration_stale { " (stale)" } else { "" };
        table.add_row(vec![
            Cell::new(format!("{}/{}", project.namespace, project.name)),
            Cell::new(if project.is_fleet { "fleet" } else { "" }),
            Cell::new(project.parent.as_deref().unwrap_or("-")),
            Cell::new(&project.display_name),
            Cell::new(repositories),
            Cell::new(issue_source),
            Cell::new(&project.default_workflow_ref),
            Cell::new(match &project.declaration_refused {
                Some(message) => format!("DeclarationRefused{stale_marker}: {message}"),
                None if !project.conflicts.is_empty() => format!("! {}", project.conflicts.join(", ")),
                None => String::new(),
            }),
            Cell::new(project.address.human_label()),
        ]);
    }
    format!("{table}\n")
}

fn format_cli_list_human(response: &CliListResponse) -> String {
    if response.items.is_empty() {
        return match response.list_kind {
            CliListKind::Repo => "No repositories available.\n".into(),
            CliListKind::Checkout => "No active checkouts found.\n".into(),
            CliListKind::Cr => "No open change requests found.\n".into(),
            CliListKind::Agent => "No active agent sessions found.\n".into(),
        };
    }
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Repository", "Reference", "Name", "Status", "Provider"]);
    for item in &response.items {
        table.add_row(vec![
            Cell::new(item.repo.as_deref().unwrap_or("-")),
            Cell::new(&item.reference),
            Cell::new(&item.name),
            Cell::new(&item.status),
            Cell::new(item.provider.as_deref().unwrap_or("-")),
        ]);
    }
    format!("{table}\n")
}

fn format_issue_page_human(page: &flotilla_protocol::issue_query::IssueResultPage) -> String {
    if page.items.is_empty() {
        return "No open issues found.\n".into();
    }
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Issue", "Title", "Labels"]);
    for issue in &page.items {
        table.add_row(vec![
            Cell::new(format!("{}#{}", issue.reference.source.scope, issue.reference.id)),
            Cell::new(&issue.title),
            Cell::new(issue.labels.join(", ")),
        ]);
    }
    let mut output = format!("{table}\n");
    if page.has_more {
        output.push_str("More issues available.\n");
    }
    output
}

fn format_last_round(at: Option<DateTime<Utc>>) -> String {
    match at {
        Some(at) => {
            format!("{} ({}s ago)", at.format("%Y-%m-%d %H:%M:%S UTC"), Utc::now().signed_duration_since(at).num_seconds().max(0))
        }
        None => "none yet".to_owned(),
    }
}

fn format_host_status_human(response: &HostStatusResponse) -> String {
    let mut out = String::new();
    out.push_str(&format!("Host: {}\n", response.host_name));
    out.push_str(&format!("Node: {}\n", node_label(&response.node)));
    out.push_str(&format!("Link: {}\n", format_link(response.linked)));
    out.push_str(&format!("Repositories: {}\n", response.repo_count));
    if let Some(stream) = &response.change_stream {
        out.push_str(&format!("Change stream: watermark {}, {} consecutive failures\n", stream.watermark, stream.consecutive_failures));
        out.push_str(&format!("Change stream last round: {}\n", format_last_round(stream.followed_at)));
        if let Some(error) = &stream.last_error {
            out.push_str(&format!("Change stream error: {error}\n"));
        }
    }
    if let Some(sync) = &response.blob_sync {
        out.push_str(&format!("Blob sync: {} pending\n", sync.pending_count));
        if let Some(error) = &sync.last_error {
            out.push_str(&format!("Blob sync error: {error}\n"));
        }
    }

    if let Some(summary) = &response.summary {
        out.push_str("\nSystem:\n");
        if let Some(os) = &summary.system.os {
            out.push_str(&format!("  OS: {os}\n"));
        }
        if let Some(arch) = &summary.system.arch {
            out.push_str(&format!("  Arch: {arch}\n"));
        }
        if let Some(cpus) = summary.system.cpu_count {
            out.push_str(&format!("  CPUs: {cpus}\n"));
        }
        if let Some(memory) = summary.system.memory_total_mb {
            out.push_str(&format!("  Memory: {} MB\n", memory));
        }
    }

    out.push_str(&format_visible_environments_human(&response.visible_environments));

    out
}

fn format_host_providers_human(response: &HostProvidersResponse) -> String {
    let mut out = String::new();
    out.push_str(&format!("Host: {}\n", response.host_name));
    out.push_str(&format!("Node: {}\n", node_label(&response.node)));
    out.push_str(&format!("Link: {}\n", format_link(response.linked)));

    out.push_str("\nInventory:\n");
    if !response.is_local {
        // A peer's tools are observed by its own daemon and not replicated here.
        out.push_str("  Held on that host; not shown here. Run this command on that host.\n");
    } else if inventory_is_empty(&response.summary.inventory) {
        out.push_str("  No inventory facts.\n");
    } else {
        for fact in &response.summary.inventory.binaries {
            out.push_str(&format!("  binary: {}\n", fact.name));
        }
        for fact in &response.summary.inventory.sockets {
            out.push_str(&format!("  socket: {}\n", fact.name));
        }
        for fact in &response.summary.inventory.auth {
            out.push_str(&format!("  auth: {}\n", fact.name));
        }
        for fact in &response.summary.inventory.env_vars {
            out.push_str(&format!("  env: {}\n", fact.name));
        }
    }

    out.push_str("\nProviders:\n");
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Category", "Name", "Health"]);
    for provider in &response.summary.providers {
        table.add_row(vec![
            Cell::new(&provider.category),
            Cell::new(&provider.name),
            Cell::new(provider.disabled_reason.as_ref().map_or_else(
                || if provider.healthy { "ok".to_string() } else { "error".to_string() },
                |reason| format!("disabled: {reason}"),
            )),
        ]);
    }
    out.push_str(&table.to_string());
    out.push('\n');
    out.push_str(&format_visible_environments_human(&response.visible_environments));
    out
}

fn format_fleet_staleness(staleness: &FleetStaleness) -> String {
    match staleness {
        FleetStaleness::Local => "local".to_string(),
        FleetStaleness::Fresh { last_sync } => format!("fresh ({})", last_sync.format("%H:%M:%S")),
        FleetStaleness::Stale { last_sync } => format!("stale ({})", last_sync.format("%H:%M:%S")),
        FleetStaleness::Unreachable { last_sync, message } => match last_sync {
            Some(last_sync) => format!("unreachable ({}, {})", last_sync.format("%H:%M:%S"), message),
            None => format!("unreachable ({message})"),
        },
    }
}

fn format_fleet_list_human(response: &FleetListResponse) -> String {
    let mut out = String::new();
    if let Some(project) = &response.fleet_project {
        out.push_str(&format!("Fleet Project: {}/{}\n", project.namespace, project.name));
    }
    if response.rows.is_empty() {
        out.push_str("No crew sessions found.\n");
    } else {
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec![
            "Convoy",
            "Subjects",
            "Vessel",
            "Crew",
            "State",
            "Surface",
            "Attention",
            "Host",
            "Placement",
            "Staleness",
            "Promises",
        ]);
        for row in &response.rows {
            let vessel = match &row.authority {
                Some(authority) => format!("{} ({authority})", row.vessel),
                None => row.vessel.clone(),
            };
            table.add_row(vec![
                Cell::new(&row.convoy),
                Cell::new({
                    let mut grouped = std::collections::BTreeMap::<flotilla_protocol::Relationship, Vec<&str>>::new();
                    for subject in &row.subjects {
                        grouped.entry(subject.relationship).or_default().push(&subject.short);
                    }
                    grouped
                        .into_iter()
                        .map(|(relationship, references)| format!("{} {}", relationship.as_str().replace('_', " "), references.join(", ")))
                        .collect::<Vec<_>>()
                        .join(" · ")
                }),
                Cell::new(vessel),
                Cell::new(&row.crew),
                Cell::new(&row.crew_state),
                Cell::new(if row.convoy_ref.is_some() { row.surface_state.label() } else { "-" }),
                Cell::new(attention_label(row.attention, row.waiting_for.as_deref())),
                Cell::new(row.host.as_str()),
                Cell::new(row.placement_decision.as_ref().map_or_else(
                    || "-".to_string(),
                    |decision| {
                        let refusals = if decision.refused_candidates.is_empty() {
                            String::new()
                        } else {
                            format!("; {} refused", decision.refused_candidates.len())
                        };
                        let viable = if decision.viable_not_selected.is_empty() {
                            String::new()
                        } else {
                            format!("; {} viable not selected", decision.viable_not_selected.len())
                        };
                        format!("{} on {}{refusals}{viable}", decision.kind, decision.target_host.display_name)
                    },
                )),
                Cell::new(format_fleet_staleness(&row.staleness)),
                Cell::new(
                    row.promise_counts
                        .iter()
                        .map(|(owner, counts)| {
                            format!(
                                "{owner}: {}",
                                counts.iter().map(|(state, count)| format!("{count} {state}")).collect::<Vec<_>>().join(", ")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; "),
                ),
            ]);
        }
        out.push_str(&table.to_string());
        out.push('\n');
    }

    if !response.declaration_attention.is_empty() {
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec!["Declaration", "Condition", "Attention"]);
        for row in &response.declaration_attention {
            table.add_row(vec![
                Cell::new(format!("{}/{}/{}", row.resource.namespace, row.resource.kind, row.resource.name)),
                Cell::new(row.condition.to_string()),
                Cell::new(&row.message),
            ]);
        }
        out.push_str(&table.to_string());
        out.push('\n');
    }

    if response.replicas.iter().any(|replica| !replica.reachable) {
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec!["Replica", "Status", "Last Sync", "Generation"]);
        for replica in &response.replicas {
            if replica.reachable {
                continue;
            }
            let status = replica.message.as_deref().unwrap_or("unreachable");
            table.add_row(vec![
                Cell::new(replica.host.as_str()),
                Cell::new(status),
                Cell::new(replica.last_sync.map(|ts| ts.to_rfc3339()).unwrap_or_else(|| "-".to_string())),
                Cell::new(replica.generation.as_deref().unwrap_or("-")),
            ]);
        }
        out.push_str("\nReplica status:\n");
        out.push_str(&table.to_string());
        out.push('\n');
    }

    out
}

/// A crew's attention as a person reads it: an idle one that waits says what for.
fn attention_label(attention: Option<flotilla_protocol::CrewAttention>, waiting_for: Option<&str>) -> String {
    match (attention, waiting_for) {
        (Some(flotilla_protocol::CrewAttention::Idle) | None, Some(waiting_for)) => format!("waiting for {waiting_for}"),
        (Some(attention), _) => attention.to_string(),
        (None, None) => "-".to_string(),
    }
}

fn format_crew_list_human(response: &CrewListResponse) -> String {
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header(vec!["Role", "Vessel", "Kind", "State", "Attention", "Adapter", "Model", "Stance", "Reason"]);
    for member in &response.members {
        table.add_row(vec![
            Cell::new(&member.role),
            Cell::new(member.vessel.as_deref().unwrap_or(&response.vessel)),
            Cell::new(&member.kind),
            Cell::new(&member.state),
            Cell::new(attention_label(member.attention, member.waiting_for.as_deref())),
            Cell::new(member.adapter.as_deref().unwrap_or("-")),
            Cell::new(member.model.as_deref().unwrap_or("-")),
            Cell::new(member.stance.as_deref().unwrap_or("-")),
            Cell::new(member.reason.as_deref().unwrap_or("-")),
        ]);
    }
    let mut charter = String::new();
    if let Some(error) = &response.project_error {
        let _ = writeln!(charter, "Live Project unavailable: {error}");
    }
    if let Some(project) = &response.project {
        let _ = writeln!(charter, "Live Project: {}/{} ({})", project.namespace, project.name, project.display_name);
        for repository in &project.repositories {
            let roles = repository.roles.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
            let _ = writeln!(
                charter,
                "  {}  alias={}  roles=[{}]  subpath={}  branch={}  remotes=[{}]",
                repository.key,
                repository.alias.as_deref().unwrap_or("-"),
                roles,
                if repository.subpaths.is_empty() {
                    repository.subpath.clone().unwrap_or_else(|| "-".to_string())
                } else {
                    repository.subpaths.join(",")
                },
                repository.default_branch.as_deref().unwrap_or("-"),
                repository.remotes.join(", ")
            );
        }
    }
    let alerts = response.credential_alerts.iter().map(|alert| format!("Credential attention: {alert}\n")).collect::<String>();
    format!("Convoy: {}  Vessel: {} ({})\n{}\n{alerts}{charter}", response.convoy, response.vessel, response.vessel_ref, table)
}

fn explained_condition_label(condition: Option<&flotilla_protocol::ExplainedCondition>) -> String {
    condition.map_or_else(
        || "missing".to_string(),
        |condition| {
            format!("{} @ {} ({:?})", condition.value, condition.observed_at.as_deref().unwrap_or("unknown"), condition.freshness)
                .to_lowercase()
        },
    )
}

fn explanation_provenance_label(provenance: Option<&flotilla_protocol::ResourceRecordProvenance>) -> String {
    match provenance {
        Some(flotilla_protocol::ResourceRecordProvenance::Local { node_id }) => format!("local:{node_id}"),
        Some(flotilla_protocol::ResourceRecordProvenance::Replica { origin_root, .. }) => format!("replica:{origin_root}"),
        None => "-".to_string(),
    }
}

fn format_subject_fact(fact: Option<&ExplainedSubjectFact>) -> String {
    let value = fact.and_then(|fact| fact.value.as_deref()).unwrap_or("unknown");
    match fact.map_or(EvidenceFreshness::Missing, |fact| fact.freshness) {
        EvidenceFreshness::Fresh => value.to_string(),
        EvidenceFreshness::Stale => format!("{value} (stale)"),
        EvidenceFreshness::Missing => format!("{value} (missing)"),
    }
}

/// Each role setting the weighted draw chose (#4783): its value, the probability it was drawn
/// with and the weights' version.
fn drawn_settings(cascade: Option<&serde_json::Value>) -> Vec<String> {
    let Some(settings) = cascade.and_then(|cascade| cascade.get("settings")).and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    settings
        .iter()
        .filter(|(_, setting)| setting.get("layer").and_then(serde_json::Value::as_str) == Some("sampled"))
        .map(|(field, setting)| {
            let text = |key: &str| setting.get(key).and_then(serde_json::Value::as_str).unwrap_or("?");
            let probability = setting.get("probability").and_then(serde_json::Value::as_f64).map_or("?".to_owned(), |p| format!("{p:.3}"));
            format!("Drawn {field}: {} (p={probability}, weights {})", text("value"), text("weights_version"))
        })
        .collect()
}

pub(crate) fn format_convoy_explanation_human(explanation: &flotilla_protocol::ConvoyExplanation) -> String {
    let cascade_text = explanation
        .cascade
        .as_ref()
        .map(|cascade| format!("\nResolved defaults:\n{}\n", serde_json::to_string_pretty(cascade).expect("serialize cascade")))
        .unwrap_or_default();
    let mut output = format!("Convoy: {}/{}\n", explanation.namespace, explanation.convoy);
    if !explanation.role.is_empty() {
        let _ = writeln!(output, "Role: {}", explanation.role);
    }
    if let Some(by) = &explanation.made_by {
        let whom = explanation.made_for.as_ref().map(|person| format!(", for {person}")).unwrap_or_default();
        let _ = writeln!(output, "Made by: {by}{whom}");
    }
    let _ = writeln!(output, "Phase: {}", explanation.phase);
    if !explanation.features.is_empty() {
        let features: Vec<String> = explanation.features.iter().map(|feature| format!("{} ({})", feature.name, feature.source)).collect();
        let _ = writeln!(output, "Features: {}", features.join(", "));
    }
    if !explanation.launches.is_empty() {
        let _ = writeln!(output, "Launches:");
        for launch in &explanation.launches {
            let reason = launch.reason.as_deref().map(|reason| format!(": {reason}")).unwrap_or_default();
            let _ = writeln!(output, "  {} at {} ({}){reason}", launch.launches.join(", "), launch.at.to_rfc3339(), launch.why);
        }
    }
    if let Some(wanted) = &explanation.wanted {
        let workflow = Some(wanted.workflow_ref.as_str()).filter(|workflow| !workflow.is_empty()).unwrap_or("the role's own");
        let placement = wanted.placement_policy.as_deref().map(|placement| format!(", placement {placement}")).unwrap_or_default();
        let repositories = Some(wanted.repositories.join(", ")).filter(|keys| !keys.is_empty()).unwrap_or_else(|| "none".into());
        let _ = writeln!(output, "Declared: workflow {workflow}{placement}, repositories {repositories}");
    }
    for change in &explanation.changes {
        let _ = writeln!(output, "Changed since it started: {change}");
    }
    for line in drawn_settings(explanation.cascade.as_ref()) {
        let _ = writeln!(output, "{line}");
    }
    for warning in &explanation.warnings {
        let _ = writeln!(output, "Warning: {warning}");
    }
    if let Some(naming) = &explanation.naming {
        match naming {
            flotilla_protocol::ConvoyNaming::Explicit => {
                let _ = writeln!(output, "Naming: explicit");
            }
            flotilla_protocol::ConvoyNaming::AiUtility { utility } => {
                let _ = writeln!(output, "Naming: AI utility ({utility})");
            }
            flotilla_protocol::ConvoyNaming::DeterministicFallback { reason } => {
                let _ = writeln!(output, "Naming: deterministic fallback ({reason})");
            }
        }
    } else {
        let _ = writeln!(output, "Naming: unknown (not recorded)");
    }
    for hold in &explanation.holds {
        let _ = writeln!(output, "Turn delivery: {} held since={}: {}", hold.source, hold.raised_at, hold.reason);
    }
    if let Some(message) = explanation.message.as_deref() {
        let _ = writeln!(output, "Message: {message}");
    }
    for (vessel, reason) in &explanation.waiting_vessels {
        let _ = writeln!(output, "Vessel {vessel} waits for its host: {reason}");
    }
    for loss in &explanation.vessel_losses {
        let relaunched = loss.relaunched_at.map(|at| format!(" and was relaunched at {}", at.to_rfc3339())).unwrap_or_default();
        let reason = loss.reason.as_deref().unwrap_or("its host recorded no reason");
        let _ = writeln!(output, "Vessel {} stopped at {}{relaunched}: {reason}", loss.vessel, loss.lost_at.to_rfc3339());
    }
    for (role, needs) in &explanation.role_needs {
        let _ = writeln!(output, "Needs for {role}: {}", if needs.is_empty() { "(none)".to_string() } else { needs.join(", ") });
    }
    for decision in &explanation.allocation {
        let _ = writeln!(output, "Allocation for {}: {} ({})", decision.vessel, decision.roles.join(", "), decision.reason);
        for handoff in &decision.crossed_handoffs {
            let _ = writeln!(output, "  Artifact handoff: {handoff}");
        }
    }
    let mut write_placement = |label: &str, placement: &flotilla_protocol::PlacementDecision| {
        let _ = writeln!(output, "{label}: {} on {}", placement.kind, placement.target_host.display_name);
        if !placement.minimal_alternatives.is_empty() {
            let _ = writeln!(output, "Minimal alternatives: {}", placement.minimal_alternatives.join(", "));
        }
        if let Some(reason) = &placement.escalation_reason {
            let _ = writeln!(output, "Escalation: {reason}");
        }
        for refusal in &placement.refused_candidates {
            let _ = writeln!(output, "  Refused {} on {}: {}", refusal.kind, refusal.target_host.display_name, refusal.reason);
        }
        for passed in &placement.viable_not_selected {
            let _ = writeln!(output, "  Passed over {} on {}: {}", passed.kind, passed.target_host.display_name, passed.reason);
        }
        if let Some(allocation) = &placement.allocation {
            if let Some(reason) = &allocation.reservation_reason {
                let _ = writeln!(output, "Reserved platform capacity used: {reason}");
            }
            if !allocation.candidates.is_empty() {
                let _ = writeln!(output, "  Candidates at admission:");
            }
            for candidate in &allocation.candidates {
                let _ = writeln!(
                    output,
                    "    {} on {}: cost {}, ready {}, sleep until {}, free slots {}, single tenant {}, reserved {}, minimal {}, available {}{}",
                    candidate.kind,
                    candidate.host,
                    candidate.cost_class,
                    candidate.host_ready,
                    candidate.sleeping_until.map_or_else(|| "none".to_string(), |until| until.to_rfc3339()),
                    vessel_slots(candidate.free_vessel_slots, candidate.max_vessels),
                    candidate.single_tenant,
                    candidate.reserved_for_platform,
                    candidate.minimal,
                    candidate.available,
                    if candidate.kind == allocation.chosen_kind { " (chosen)" } else { "" },
                );
            }
        }
        let placed = |slots: &&flotilla_protocol::commands::ExplainedSlots| {
            slots.kind == placement.kind && slots.host_ref == placement.target_host.reference.as_str()
        };
        if let Some(slots) = explanation.current_slots.iter().find(placed) {
            let free = slots_now(slots.free_vessel_slots, slots.max_vessels, slots.crew_pool_missing);
            let _ = writeln!(output, "  Now: {} on {}: free slots {free}", slots.kind, placement.target_host.display_name);
        }
    };
    for (vessel, observation) in &explanation.environment_observations {
        println!("Environment for vessel {vessel}:");
        if let Some(limits) = &observation.memory_limits {
            println!("  Memory limit: {} bytes; swap limit: {} bytes", limits.memory_bytes, limits.swap_bytes);
        }
        if let Some(limit) = observation.memory_limit_bytes {
            println!("  Memory limit: {limit} bytes; swap limit: not stated");
        }
        if let Some(usage) = observation.memory_usage_bytes {
            println!("  Last memory usage: {usage} bytes (observed {})", observation.memory_observed_at.as_deref().unwrap_or("unknown"));
        }
        if let Some(termination) = &observation.termination {
            println!("  {termination}; Docker OOMKilled={}", termination.oom_killed);
            if let Some(evidence) = &termination.evidence {
                println!("  Evidence: {evidence}");
            }
        } else if let Some(ending) = observation.ending() {
            println!("  {ending}");
        }
    }
    if explanation.vessel_placements.is_empty() {
        if let Some(placement) = &explanation.placement {
            write_placement("Fulfilment", placement);
        }
    } else {
        for (vessel, placement) in &explanation.vessel_placements {
            write_placement(&format!("Fulfilment for {vessel}"), placement);
        }
    }
    for binding in &explanation.account_bindings {
        let account = binding.account.as_deref().map(|account| format!(" ({account})")).unwrap_or_default();
        let _ = writeln!(
            output,
            "Account for {}: {}{account} [{}] for {}, {}",
            binding.role, binding.credential, binding.state, binding.requirement, binding.selection
        );
        if let Some(reason) = &binding.reason {
            let until = binding.delivered_until.as_deref().map(|until| format!("; directly delivered until {until}")).unwrap_or_default();
            let _ = writeln!(output, "  Reason: {reason}{until}");
        }
        let _ = writeln!(output, "  Grants: {}; epochs: {}", binding.grants.join(", "), binding.epochs.join(" -> "));
        // The candidates are the launch's decision document's (#5047), which the Decisions block lists:
        // one that could not be read says so, never that there were no others.
        match &explanation.decisions {
            Some(flotilla_protocol::ExplainedDecisions::Kept { .. }) => {}
            Some(flotilla_protocol::ExplainedDecisions::Unavailable { .. }) => {
                let _ = writeln!(output, "  Candidates: not known (the launch's decision document is unavailable; see Decisions)");
            }
            // A daemon before #5047 sends the binding's own candidates (shim `explained-binding-candidates`).
            None => {
                let _ = writeln!(output, "  Candidates: {}", binding.candidates.join(", "));
                for (credential, reason) in &binding.exclusions {
                    let _ = writeln!(output, "  Excluded {credential}: {reason}");
                }
            }
        }
        for provision in &binding.provisions {
            let _ = writeln!(
                output,
                "  Provisioned at {}: {} {} into {}, update {}{}",
                provision.place,
                provision.implementation,
                provision.mechanism,
                provision.home,
                provision.update_mode,
                provision.delivered_epoch.as_deref().map(|epoch| format!(", delivered epoch {epoch}")).unwrap_or_default()
            );
        }
    }
    for delivery in &explanation.access_deliveries {
        let _ = writeln!(output, "Delivered {} at {} ({}) into {}", delivery.access, delivery.place, delivery.harness, delivery.home);
        if let Some(connection) = &delivery.agent_connection {
            let _ = writeln!(output, "  agent connection: {connection}");
        }
        if let Some(error) = &delivery.agent_connection_error {
            let _ = writeln!(output, "  agent connection unknown: {error}");
        }
        for need in &delivery.needs {
            let _ = writeln!(output, "  {}: {} {}", need.need, need.mechanism, need.digest);
        }
        if let Some(retry) = &delivery.retry {
            let _ = writeln!(
                output,
                "  Failed at {} (attempt {}), retrying after {}: {}",
                retry.need, retry.attempts, retry.next_at, retry.error
            );
        }
    }
    if let Some(decisions) = &explanation.decisions {
        output.push_str(&crate::decisions::render(decisions));
    }
    for stalled in &explanation.stalls {
        let _ = writeln!(output, "Stalled: {}", serde_json::to_string_pretty(stalled).expect("stall condition serializes"));
    }
    let standing = explanation.settlement.mode == flotilla_protocol::commands::SETTLEMENT_MODE_STANDING;
    let verdict = if explanation.settlement.satisfied { "SATISFIED" } else { "HOLDING" };
    if standing {
        output.push_str("Settlement: STANDING (no exit table)\n");
    } else {
        match &explanation.settlement.disposition {
            Some(disposition) => {
                let _ = writeln!(output, "Settlement: {verdict} ({}, {disposition})", explanation.settlement.mode);
            }
            None => {
                let _ = writeln!(output, "Settlement: {verdict} ({})", explanation.settlement.mode);
            }
        }
    }
    let _ = writeln!(
        output,
        "Freshness: checkout evidence < {}s; change requests <= {}s",
        explanation.evidence_ttl_seconds, explanation.change_request_stale_after_seconds
    );
    if !explanation.settlement.unmet.is_empty() {
        output.push_str("\nUnmet expectations:\n");
        for unmet in &explanation.settlement.unmet {
            let _ = writeln!(output, "  - {}: {} — {}", unmet.reason, unmet.subject, unmet.detail);
        }
    }
    if !explanation.settlement.discharged.is_empty() {
        output.push_str("\nDischarged unread (no vessel left to read them):\n");
        for discharge in &explanation.settlement.discharged {
            let unmet = &discharge.expectation;
            let _ = writeln!(output, "  - {}: {} — {}", unmet.reason, unmet.subject, unmet.detail);
            for vessel in &discharge.ended_vessels {
                let reason = vessel.reason.as_deref().map(|reason| format!(" ({reason})")).unwrap_or_default();
                let _ = writeln!(output, "      {} {}{} at {}", vessel.launch, vessel.reading, reason, vessel.ended_at);
            }
        }
    }

    if !explanation.unclaimed_work.is_empty() {
        output.push_str("\nCrew work needing a settlement claim:\n");
        for work in &explanation.unclaimed_work {
            let _ = writeln!(output, "  - {}/{} ({})", work.vessel, work.role, work.evidence.replace('_', " "));
        }
    }

    if let Some(held_by) = &explanation.held_by {
        output.push_str("\nHeld by:\n");
        let holds = match held_by {
            ExplainedHolds::Retired => {
                output.push_str("  retired\n");
                &[][..]
            }
            ExplainedHolds::Open { holds } => {
                output.push_str("  open: it retires once it ends and nothing holds it\n");
                holds.as_slice()
            }
            ExplainedHolds::Ended { holds } if holds.is_empty() => {
                output.push_str("  nothing holds it\n");
                &[][..]
            }
            ExplainedHolds::Ended { holds } => holds.as_slice(),
        };
        for hold in holds {
            let _ = match hold.split_once(':') {
                Some((kind, name)) => writeln!(output, "  - {kind}: {name}"),
                None => writeln!(output, "  - {hold}"),
            };
        }
    }

    output.push_str("\nArtifacts:\n");
    if explanation.artifacts.is_empty() {
        output.push_str("  (none)\n");
    } else {
        for artifact in &explanation.artifacts {
            let _ = writeln!(
                output,
                "  - {}: {}{}",
                artifact.kind,
                artifact.address,
                artifact.view_url.as_ref().map_or_else(String::new, |url| format!(" {url}"))
            );
        }
    }

    output.push_str("\nPromises:\n");
    if explanation.promises.is_empty() {
        output.push_str("  (none)\n");
    }
    for promise in &explanation.promises {
        let _ = writeln!(output, "{}", serde_json::to_string_pretty(promise).expect("format promise"));
    }
    output.push_str("\nDecision ledgers:\n");
    if explanation.decision_ledgers.is_empty() {
        output.push_str("  (no settlement claims)\n");
    } else {
        for ledger in &explanation.decision_ledgers {
            if ledger.missing {
                let detail = if ledger.comment_url.is_some() {
                    "PR comment exists, decision-ledger artifact not found"
                } else {
                    "decision-ledger artifact not found"
                };
                let _ = writeln!(
                    output,
                    "  - {}/{} claimed_at={} MISSING ({detail}) comment={}",
                    ledger.vessel,
                    ledger.role,
                    ledger.claimed_at.as_deref().unwrap_or("-"),
                    ledger.comment_url.as_deref().unwrap_or("-")
                );
            } else {
                let _ = writeln!(
                    output,
                    "  - {}/{} claimed_at={} artifact={} comment={}",
                    ledger.vessel,
                    ledger.role,
                    ledger.claimed_at.as_deref().unwrap_or("-"),
                    ledger.artifact_address.as_deref().unwrap_or("-"),
                    ledger.comment_url.as_deref().unwrap_or("-")
                );
            }
            if ledger.projection_missing {
                let _ = writeln!(
                    output,
                    "    PR projection MISSING ({})",
                    ledger.projection_error.as_deref().unwrap_or("no PR comment recorded")
                );
            }
        }
    }

    for (checkout, message) in &explanation.degraded_checkouts {
        output.push_str(&format!("\nDegraded checkout {checkout}: {message}\n"));
    }
    output.push_str("\nExpected checkouts:\n");
    if explanation.checkouts.is_empty() {
        output.push_str("  (none; artifact-less claim exit)\n");
    } else {
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec!["Checkout", "Observed", "Source", "Landed", "Clean", "Pushed"]);
        for checkout in &explanation.checkouts {
            table.add_row(vec![
                Cell::new(&checkout.name),
                Cell::new(if checkout.observed { "yes" } else { "NO" }),
                Cell::new(explanation_provenance_label(checkout.provenance.as_ref())),
                Cell::new(explained_condition_label(checkout.landed.as_ref())),
                Cell::new(explained_condition_label(checkout.clean.as_ref())),
                Cell::new(explained_condition_label(checkout.pushed.as_ref())),
            ]);
        }
        let _ = writeln!(output, "{table}");
        // A clone that is not ready is what its checkout waits on, or why it failed.
        for checkout in &explanation.checkouts {
            let Some(clone) = &checkout.clone else { continue };
            if let Some(reason) = clone.reading.reason() {
                let _ = writeln!(output, "  {} clone {}: {} ({reason})", checkout.name, clone.name, clone.reading.label());
            }
        }
        // A checkout whose release keeps failing says why, and since when.
        for checkout in &explanation.checkouts {
            let Some(held) = &checkout.held else { continue };
            let reason = held.reason.replace('\n', "\n    ");
            let _ = writeln!(output, "  {}: Removal failing: {reason} since {}", checkout.name, held.since.to_rfc3339());
        }
    }

    output.push_str("\nSubjects:\n");
    if explanation.subjects.is_empty() {
        output.push_str("  (none)\n");
    } else {
        let mut grouped =
            std::collections::BTreeMap::<flotilla_protocol::Relationship, Vec<&flotilla_protocol::result_set::ConvoySubjectRow>>::new();
        for subject in &explanation.subjects {
            grouped.entry(subject.relationship).or_default().push(subject);
        }
        for (relationship, subjects) in grouped {
            let references = subjects.iter().map(|subject| subject.short.as_str()).collect::<Vec<_>>().join(", ");
            let _ = writeln!(output, "  {} {references}", relationship.as_str().replace('_', " "));
            for subject in subjects {
                if subject.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest {
                    let observation = explanation.subject_observations.iter().find(|observation| observation.subject == subject.subject);
                    let _ = writeln!(
                        output,
                        "    {} state={} checks={} mergeable={} review={} actionable_at_head={} readiness={}",
                        subject.short,
                        format_subject_fact(observation.map(|o| &o.state)),
                        format_subject_fact(observation.map(|o| &o.checks)),
                        format_subject_fact(observation.map(|o| &o.mergeable)),
                        format_subject_fact(observation.map(|o| &o.review)),
                        format_subject_fact(observation.map(|o| &o.review_actionable_at_head)),
                        format_subject_fact(observation.map(|o| &o.readiness))
                    );
                }
                if let Some(url) = &subject.url {
                    let _ = writeln!(output, "    {} {url}", subject.short);
                }
            }
        }
    }

    output.push_str("\nChange requests:\n");
    if explanation.change_requests.is_empty() {
        output.push_str("  (none)\n");
    } else {
        for request in &explanation.change_requests {
            let fields = request.fields.as_ref().map_or_else(|| "missing".to_string(), serde_json::Value::to_string);
            let _ = writeln!(
                output,
                "  - {} started_for={} observed={} source={} observed_at={} freshness={:?}\n    fields={}",
                request.name,
                request.bound,
                request.observed,
                explanation_provenance_label(request.provenance.as_ref()),
                request.observed_at.as_deref().unwrap_or("-"),
                request.freshness,
                fields
            );
            if let Some(error) = &request.observation_error {
                let _ = writeln!(output, "    observation_error={error}");
            }
        }
    }

    for request in &explanation.unfollowed_change_requests {
        let _ = writeln!(output, "  - {} is open on {} and NOT FOLLOWED: {}", request.name, request.branch, request.reason);
    }

    output.push_str("\nArmed subscriptions:\n");
    if explanation.subscriptions.is_empty() {
        output.push_str("  (none recorded on this host)\n");
    } else {
        for subscription in &explanation.subscriptions {
            let _ = writeln!(output, "  - {} watcher={}", subscription.id, subscription.watcher);
            for leaf in &subscription.leaves {
                let _ = writeln!(output, "    leaf: {leaf}");
            }
            for firing in &subscription.last_leaf_firings {
                let _ = writeln!(output, "    last firing: {} => {} at {}", firing.leaf, firing.value, firing.fired_at);
            }
        }
    }

    if !explanation.messages.is_empty() {
        output.push_str("\nMessages:\n");
        for message in &explanation.messages {
            let _ = writeln!(
                output,
                "  - {} {} -> {} ({}) {} since {}{}",
                message.name,
                message.sender,
                message.receiver,
                message.relation,
                message.phase,
                message.since,
                message.reason.as_ref().map_or_else(String::new, |reason| format!(": {reason}"))
            );
            if let Some(error) = &message.receiver_error {
                let _ = writeln!(output, "    receiver_error={error}");
            }
        }
        // #3460: why waiting Messages cannot reach an idle-looking crew.
        for delivery in &explanation.crew_deliveries {
            if let Some(obstruction) = &delivery.obstruction {
                let _ = writeln!(output, "  delivery to {} is blocked: {obstruction}", delivery.role);
            }
        }
    }

    if !explanation.queued_turns.is_empty() {
        output.push_str("\nQueued turns (not submitted):\n");
        for turn in &explanation.queued_turns {
            let _ = writeln!(
                output,
                "  - {} {}/{} revision={} rung={} queued_at={} age={}s{}: {}",
                turn.source,
                turn.vessel,
                turn.role,
                turn.subject_revision,
                match turn.rung {
                    flotilla_protocol::TurnDeliveryRung::WarmSession => "warm-session",
                    flotilla_protocol::TurnDeliveryRung::FreshAgent => "fresh-agent",
                },
                turn.queued_at,
                turn.age_seconds,
                if turn.overdue { " OVERDUE" } else { "" },
                turn.blocking_reason
            );
        }
    }
    output.push_str("\nCrew delivery:\n");
    for (crew, skills) in &explanation.skills {
        writeln!(output, "Skills {crew}: {skills}").expect("write skill explanation");
    }
    if explanation.crew_deliveries.is_empty() {
        output.push_str("  (none)\n");
    } else {
        for delivery in &explanation.crew_deliveries {
            let _ = writeln!(
                output,
                "  - {} role={} last_rung={}",
                delivery.session,
                delivery.role,
                delivery.last_delivery_rung.as_deref().unwrap_or("not recorded")
            );
            if let Some(condition) = &delivery.terminal_condition {
                let _ = writeln!(output, "    {condition}");
            }
            if let Some(obstruction) = &delivery.obstruction {
                let _ = writeln!(output, "    blocked: {obstruction}");
            }
        }
    }
    output.push_str(&cascade_text);
    output
}

/// Extract a short display name from a repo path (last path component).
/// Falls back to the full path display for root or non-UTF-8 paths,
/// matching `flotilla_core::model::repo_name`.
fn repo_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string())
}

fn repo_label(path: Option<&std::path::Path>, identity: &flotilla_protocol::RepoIdentity) -> String {
    path.map(repo_name).unwrap_or_else(|| identity.path.clone())
}

fn format_stall_evidence(text: &str, full: bool) -> String {
    if full {
        return text.to_string();
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut abbreviated: String = text.chars().take(160).collect();
    if text.chars().count() > 160 {
        abbreviated.push('…');
    }
    abbreviated
}

/// One block per waiting message: its name, inbox, sender, home and what
/// settles it, then its body.
fn format_person_inbox_human(inbox: &flotilla_protocol::PersonInboxResponse) -> String {
    if inbox.items.is_empty() {
        return "no messages wait for you".into();
    }
    let blocks: Vec<_> = inbox
        .items
        .iter()
        .map(|item| {
            format!(
                "{}\n  to {} from {} at {}, expects {}\n\n{}",
                item.message,
                item.inbox,
                item.sender,
                item.home,
                item.expects,
                item.body.lines().map(|line| format!("  {line}")).collect::<Vec<_>>().join("\n")
            )
        })
        .collect();
    blocks.join("\n\n")
}

/// A start's preview: each value with where it comes from, a draw's odds, the notes on it, then
/// what the start would refuse and what the preview did not check.
fn format_convoy_preview(preview: &flotilla_protocol::ConvoyPreview) -> String {
    use flotilla_protocol::SourceKind;
    use std::fmt::Write as _;
    let mut output = String::new();
    for field in &preview.fields {
        let name = match &field.role {
            Some(role) => format!("{} ({role})", field.name),
            None => field.name.clone(),
        };
        let value = match &field.value {
            serde_json::Value::Null if !field.odds.is_empty() => {
                field.odds.iter().map(|odds| format!("{} {:.0}%", odds.value, odds.chance * 100.0)).collect::<Vec<_>>().join(", ")
            }
            serde_json::Value::Null => "-".to_owned(),
            serde_json::Value::String(value) => value.clone(),
            serde_json::Value::Array(values) if values.is_empty() => "-".to_owned(),
            other => other.to_string(),
        };
        let source = &field.source;
        let mut from = match source.kind {
            SourceKind::Request => "request",
            SourceKind::Project => "project",
            SourceKind::Fleet => "fleet",
            SourceKind::Workflow => "workflow",
            SourceKind::Builtin => "builtin",
            SourceKind::Computed => "computed",
            SourceKind::Draw => "draw",
            SourceKind::Unset => "unset",
        }
        .to_owned();
        for detail in [&source.name, &source.reason].into_iter().flatten() {
            let _ = write!(from, ": {detail}");
        }
        let _ = writeln!(output, "{name}: {value}  [{from}]");
        for note in &field.notes {
            let _ = writeln!(output, "    {note}");
        }
        for (value, reason) in field.options.iter().filter_map(|option| Some((&option.value, option.refused.as_ref()?))) {
            let _ = writeln!(output, "    {value}: {reason}");
        }
        for (value, reason) in field.options.iter().filter_map(|option| Some((&option.value, option.never_drawn.as_ref()?))) {
            let _ = writeln!(output, "    {value}: never drawn, though it can be chosen: {reason}");
        }
    }
    for refusal in &preview.refusals {
        let at = match (&refusal.field, &refusal.role) {
            (Some(field), Some(role)) => format!(" {field} ({role})"),
            (Some(field), None) => format!(" {field}"),
            _ => String::new(),
        };
        let _ = writeln!(output, "refused{at}: {}", refusal.summary.as_ref().unwrap_or(&refusal.reason));
        for detail in &refusal.details {
            let _ = writeln!(output, "    {detail}");
        }
    }
    for unchecked in &preview.unchecked {
        let _ = writeln!(output, "not checked: {unchecked}");
    }
    let _ = writeln!(output, "{}", if preview.ready { "ready" } else { "not ready" });
    output
}

/// Each old name with who still needs it, those that can go last, then the clients no fleet update
/// reaches, which the person deleting a name judges for themselves.
fn format_old_names_human(response: &OldNamesResponse) -> String {
    let side = |side: &OldNameSide| {
        let mut text = format!("{} {}", side.side, side.name);
        if let Some(host) = side.host.as_ref().filter(|_| side.side == "vessel" || side.side == "client") {
            let _ = write!(text, " on {host}");
        }
        if let Some(speaks) = &side.speaks {
            let _ = write!(text, ", which speaks {speaks}");
        }
        if let Some(why) = &side.why {
            let _ = write!(text, ": {why}");
        }
        if let Some(at) = side.heard_at {
            let _ = write!(text, " (last heard {})", at.format("%Y-%m-%d %H:%M"));
        }
        text
    };
    let mut output = String::new();
    let (held, free): (Vec<_>, Vec<_>) = response.names.iter().partition(|row| !row.needed_by.is_empty());
    for row in held.iter().chain(&free) {
        let of = if row.of.is_empty() { String::new() } else { format!(" of {}", row.of) };
        let now = row.now.as_ref().map_or_else(|| "removed".to_owned(), |now| format!("now {now}"));
        let _ = writeln!(output, "{} {}{of}, {now}; used {} times since the daemons started", row.kind, row.name, row.uses);
        if row.needed_by.is_empty() {
            output.push_str("    can go now\n");
        }
        for needed in &row.needed_by {
            let _ = writeln!(output, "    needed by {}", side(needed));
        }
    }
    if response.names.is_empty() {
        output.push_str("No old names are read\n");
    }
    if !response.outside.is_empty() {
        output.push_str("Clients no fleet update reaches, which hold no name up:\n");
        for client in &response.outside {
            let _ = writeln!(output, "    {}", side(client));
        }
    }
    output
}

/// Format a `CommandValue` as a short human-readable string.
pub(crate) fn format_command_result(result: &flotilla_protocol::commands::CommandValue) -> String {
    use crate::frontend::session_log;
    use flotilla_protocol::commands::CommandValue;
    match result {
        CommandValue::Ok => "ok".to_string(),
        CommandValue::CrewEscalated { receiver } => format!("escalated to {receiver}"),
        CommandValue::CrewEscalationRefused { rung, reason } => format!("escalation refused at {rung} rung: {reason}"),
        CommandValue::CrewFollowUpDelivered => flotilla_protocol::commands::CREW_FOLLOW_UP_INSTRUCTION.to_string(),
        CommandValue::ResourceReconciled { message, .. } => message.clone(),
        CommandValue::DrydockRoom { room } => room.why_not().unwrap_or_else(|| "has room".to_owned()),
        CommandValue::StandingRolesDeclared { changes, unapplied } => [changes.as_slice(), unapplied].concat().join("\n"),
        CommandValue::VerbInvoked { invoked } => serde_json::to_string(&invoked.outcomes).unwrap_or_default(),
        CommandValue::ConvoyBriefDelivered { displaced: Some(displaced) } => {
            format!("brief delivered now; displaced pending brief:\n{displaced}")
        }
        CommandValue::ConvoyBriefInformational { message } => message.clone(),
        CommandValue::Blob { content: Some(content) } => format!("blob, {} base64 characters", content.len()),
        CommandValue::Blob { content: None } => "no such blob is held here".to_string(),
        CommandValue::ConvoyBriefDelivered { displaced: None } => "brief delivered now".to_string(),
        CommandValue::ConvoyBriefQueued { displaced, waiting } => {
            let mut output = "brief queued for turn end".to_string();
            // #4795: why the crew's terminal cannot take it now, when that is known.
            if let Some(waiting) = waiting {
                output.push_str(&format!("; waiting: {waiting}"));
            }
            if let Some(displaced) = displaced {
                output.push_str(&format!("; displaced brief:\n{displaced}"));
            }
            output
        }
        CommandValue::ConvoyBriefWithdrawn { withdrawn: Some(withdrawn) } => format!("pending brief withdrawn:\n{withdrawn}"),
        CommandValue::ConvoyBriefWithdrawn { withdrawn: None } => "no pending brief to withdraw".to_string(),
        CommandValue::RepoTracked { path, resolved_from, identity_change } => {
            let mut output = match resolved_from {
                Some(original) => format!("observing checkout: {} (resolved from {})", path.display(), original.display()),
                None => format!("observing checkout: {}", path.display()),
            };
            if let Some(change) = identity_change {
                output.push_str(&format!("\nrepository identity changed: {} → {}", change.previous_display, change.current_display));
            }
            output
        }
        CommandValue::RepoUntracked { path } => format!("stopped observing checkout: {}", path.display()),
        CommandValue::Refreshed { repository_count, identity_changes, .. } => {
            let mut output = format!("refreshed {repository_count} repo(s)");
            for change in identity_changes {
                output.push_str(&format!("\nrepository identity changed: {} → {}", change.previous_display, change.current_display));
            }
            output
        }
        CommandValue::HostAdaptersAccepted { host, dropped, expected } => {
            let named = |adapters: &BTreeSet<String>| match adapters.is_empty() {
                true => "none".to_owned(),
                false => adapters.iter().map(String::as_str).collect::<Vec<_>>().join(", "),
            };
            format!("host {host}: agent adapters dropped: {}; expected from now on: {}", named(dropped), named(expected))
        }
        CommandValue::CheckoutCreated { branch, .. } => format!("checkout created: {branch}"),
        CommandValue::CheckoutRemoved { branch } => format!("checkout removed: {branch}"),

        CommandValue::BranchNameGenerated { name, .. } => format!("branch name: {name}"),
        CommandValue::CheckoutStatus(status) => {
            let mut parts = vec![format!("checkout status: {}", status.branch)];
            if let Some(cr) = &status.change_request_status {
                parts.push(format!("PR: {cr}"));
            }
            if let Some(sha) = &status.merge_commit_sha {
                parts.push(format!("merged via {}", &sha[..sha.len().min(7)]));
            }
            if !status.unpushed_commits.is_empty() {
                parts.push(format!("{} unpushed", status.unpushed_commits.len()));
            }
            if status.has_uncommitted {
                parts.push("uncommitted changes".to_string());
            }
            if let Some(error) = &status.change_request_error {
                parts.push(format!("PR unknown: {error}"));
            }
            if let Some(error) = &status.unpushed_commits_error {
                parts.push(format!("unpushed commits unknown: {error}"));
            }
            if let Some(error) = &status.uncommitted_files_error {
                parts.push(format!("uncommitted changes unknown: {error}"));
            }
            parts.join(", ")
        }
        CommandValue::Error { message } => format!("error: {message}"),
        CommandValue::Cancelled => "cancelled".to_string(),
        CommandValue::RepositoryResolved { key: Some(key) } => format!("Repository/{key}"),
        CommandValue::RepositoryResolved { key: None } => "no matching Repository".into(),
        CommandValue::RepoProviders(providers) => format_repo_providers_human(providers),
        // HostList remains a protocol-level query used by host/environment
        // target resolution; keep its formatter for direct query diagnostics
        // even though `host list` now presents the richer fleet-health view.
        CommandValue::HostList(hosts) => format_host_list_human(hosts),
        CommandValue::ProjectList(projects) => format_project_list_human(projects),
        CommandValue::CliList(items) => format_cli_list_human(items),
        CommandValue::HostStatus(status) => format_host_status_human(status),
        CommandValue::HostProviders(providers) => format_host_providers_human(providers),
        CommandValue::FleetHealth(fleet) => format_fleet_health_human(fleet),
        CommandValue::FleetPostInstall { report, .. } => serde_json::to_string_pretty(report).expect("JSON report serializes"),
        CommandValue::OldNames(names) => format_old_names_human(names),
        CommandValue::FulfilmentList(kinds) => format_fulfilment_list_human(kinds),
        CommandValue::ImageCheck(report) => {
            image_check::format_image_check_human(&image_check::ImageCheckOutcome { report: (**report).clone(), timed_out: false })
        }
        CommandValue::ImageBuild(build) => format!("image build {}: {} (attempt {})\n", build.name, build.phase.as_str(), build.attempt),
        CommandValue::ImageBuildRetried { launch } => format!("launched {launch}"),
        CommandValue::TerminalStarted { address } => format!("started terminal {address}"),
        CommandValue::FleetList(fleet) => format_fleet_list_human(fleet),
        CommandValue::CrewStalls(stalls) => {
            if stalls.rows.is_empty() {
                return "No stalled crew obligations".to_string();
            }
            let mut output =
                String::from("PROJECT / CONVOY | VESSEL / ROLE | RUNG | SUPERVISOR | AGE | PROPOSE | SHARED CAUSE | EVIDENCE\n");
            let groups: BTreeMap<_, _> = stalls
                .rows
                .iter()
                .map(|row| row.cause_group.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .enumerate()
                .map(|(index, cause)| (cause, index + 1))
                .collect();
            for row in &stalls.rows {
                let evidence = row.evidence.as_deref().map(|evidence| format_stall_evidence(evidence, stalls.full));
                // What an absent field says: that the stall has none, unless its home did not answer.
                let absent = |of_the_stall: &str| if row.not_known_here.is_some() { "not known here" } else { of_the_stall }.to_owned();
                let supervisor = row
                    .supervisor
                    .clone()
                    .or_else(|| row.supervisor_absence_reason.as_ref().map(|reason| format!("none: {reason}")))
                    .unwrap_or_else(|| absent("none: no supervisor recorded"));
                let supervisor = format_stall_evidence(&supervisor, stalls.full);
                let proposed = row.proposed_disposition.map(|value| value.to_string()).unwrap_or_else(|| absent("-"));
                let _ = writeln!(
                    output,
                    "{} / {} | {} / {} | {} | {} | {} | {} | group {} ({}) | {}",
                    row.project_display_name.as_deref().or(row.project.as_deref()).unwrap_or("-"),
                    row.convoy_display_name,
                    row.vessel.clone().unwrap_or_else(|| absent("-")),
                    if row.role.is_empty() { "-" } else { &row.role },
                    row.rung.map(|rung| rung.to_string()).unwrap_or_else(|| absent("unknown")),
                    supervisor,
                    row.age_seconds.map(|age| format!("{age}s")).unwrap_or_else(|| absent("unknown")),
                    proposed,
                    groups[row.cause_group.as_str()],
                    row.shared_cause_count,
                    evidence.as_deref().unwrap_or("-")
                );
                if let Some(why) = &row.not_known_here {
                    let _ = writeln!(output, "  the rest of this row is not known here: {why}");
                }
                if let (true, Some(raised_at)) = (stalls.full || row.not_known_here.is_some(), row.raised_at) {
                    let _ = writeln!(output, "  operator attention raised: {}", raised_at.to_rfc3339());
                }
                if stalls.full && !row.artifacts.is_empty() {
                    let _ = writeln!(output, "  artifacts: {}", row.artifacts.join(", "));
                }
            }
            output
        }
        CommandValue::CrewCapabilities { card } => card.clone(),
        CommandValue::MessageContacts { text, .. } => text.clone(),
        CommandValue::CrewList(crew) => format_crew_list_human(crew),
        CommandValue::PersonInbox(inbox) => format_person_inbox_human(inbox),
        CommandValue::DaemonLogs { lines } => lines.join("\n"),
        CommandValue::SessionLogs { streams, unsaved } => session_log::listing(streams, unsaved),
        CommandValue::SessionLog(page) => format!("{}{}", session_log::text(page), session_log::next(page)),
        CommandValue::ProjectExplanation(explanation) => serde_json::to_string_pretty(explanation).expect("serialize project explanation"),
        CommandValue::ConvoyExplanation(explanation) => format_convoy_explanation_human(explanation),
        CommandValue::Decisions(decisions) => crate::decisions::render(decisions),
        CommandValue::ResourceRead(response) => {
            let mut output = String::new();
            for record in &response.records {
                let name = record
                    .object
                    .as_ref()
                    .and_then(|object| object.pointer("/metadata/name"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("<unknown>");
                let origin = match &record.provenance {
                    flotilla_protocol::ResourceRecordProvenance::Local { node_id } => node_id,
                    flotilla_protocol::ResourceRecordProvenance::Replica { origin_root, .. } => origin_root,
                };
                let _ = writeln!(output, "{}/{}/{} origin: {origin}", response.resource_kind, response.namespace, name);
            }
            output.push_str(&flotilla_protocol::output::json_pretty(response));
            output
        }
        CommandValue::ResourceObject(response) => flotilla_protocol::output::json_pretty(&response.value),
        CommandValue::ResourceDeleted(response) => {
            let name = response.value["metadata"]["name"].as_str().unwrap_or("<unknown>");
            let api_version = response.value["apiVersion"].as_str().unwrap_or("<unknown>");
            if let Some(origin_root) = &response.replica_origin {
                format!(
                    "collected replica {api_version}/{}/{}/{name} from {origin_root}\nA newer update from the authority may recreate it.",
                    response.kind, response.namespace,
                )
            } else {
                format!(
                    "deleted {api_version}/{}/{}/{name}\nControllers may recreate code-owned objects.",
                    response.kind, response.namespace,
                )
            }
        }
        CommandValue::ResourceAlreadyDeleted(response) => {
            let name = response.value["metadata"]["name"].as_str().unwrap_or("<unknown>");
            let api_version = response.value["apiVersion"].as_str().unwrap_or("<unknown>");
            format!("already deleted {api_version}/{}/{}/{name}", response.kind, response.namespace)
        }
        CommandValue::ResourceWatchEvent(response) => flotilla_protocol::output::json_pretty(response),
        CommandValue::IssuePage(page) => format_issue_page_human(page),
        CommandValue::IssuesByIds { items } => format!("issues by ids: {} items", items.len()),
        CommandValue::ConvoyCreated { name } => format!("convoy created: {name}"),
        CommandValue::AccountRebound { convoy, role, credential, account, selection } => {
            let account = account.as_deref().map(|account| format!(" (account {account})")).unwrap_or_default();
            format!("account rebound: {convoy} {role} -> {credential}{account}, {selection}; its harness restarts on the new account and continues its conversation")
        }
        CommandValue::ConvoyAbandoned { name } => format!("convoy abandoned: {name}"),
        CommandValue::ConvoyPreviewed { preview } => match serde_json::from_value(preview.clone()) {
            Ok(preview) => format_convoy_preview(&preview),
            Err(_) => serde_json::to_string_pretty(preview).unwrap_or_default(),
        },
        CommandValue::ConvoyStarted { name, warnings, .. } => {
            let mut output = format!("convoy started: {name}");
            for warning in warnings {
                let _ = write!(output, "\nWarning: {warning}");
            }
            output
        }
        CommandValue::WorkflowTemplateApplied { name } => format!("workflow template applied: {name}"),
        CommandValue::ProjectAdded { name } => format!("project added: {name}"),
        CommandValue::ProjectApplied { name } => format!("project applied: {name}"),
        CommandValue::ProjectRegistered { name, members, moved_from } => {
            let moved = moved_from.as_ref().map(|from| format!("; moved from {from}")).unwrap_or_default();
            format!("project registered: {name} ({members} members){moved}")
        }
        CommandValue::ProjectRefreshed { name, members, converged, changes, operational_entries, roles_unapplied } => {
            let (outcome, lines) = project_refresh_words(*converged, changes, operational_entries, roles_unapplied.as_deref());
            let entries: String = lines.iter().map(|line| format!("\n{line}")).collect();
            format!("project refreshed: {name} ({members} members, {outcome}){entries}")
        }
        CommandValue::Unreached { record, host, reason } => {
            format!("{record} runs at its home {host}, which is unreachable ({reason}); nothing was sent")
        }
    }
}

pub(crate) fn format_event_human(event: &flotilla_protocol::DaemonEvent) -> String {
    use flotilla_protocol::DaemonEvent;
    match event {
        DaemonEvent::RepoDelta(delta) => {
            format!("[repo]     {}: provider delta (seq {})", repo_label(delta.repo.as_deref(), &delta.repo_identity), delta.seq)
        }
        DaemonEvent::RepoRefreshCompleted { repo_identity, repo } => {
            format!("[refresh]  {}: completed", repo_label(repo.as_deref(), repo_identity))
        }
        DaemonEvent::RepoTracked(info) => {
            format!("[repo]     {}: observing checkout", info.name)
        }
        DaemonEvent::RepoUntracked { repo_identity, path } => {
            format!("[repo]     {}: stopped observing checkout", repo_label(path.as_deref(), repo_identity))
        }
        DaemonEvent::CommandStarted { repo_identity, repo, description, .. } => {
            if repo.is_none() && repo_identity.authority.is_empty() && repo_identity.path.is_empty() {
                // Query commands have no repo context — show description only
                format!("[query]    {description}")
            } else {
                format!("[command]  {}: started \"{}\"", repo_label(repo.as_deref(), repo_identity), description)
            }
        }
        DaemonEvent::CommandFinished { node_id, repo_identity, repo, result, ran_at, .. } => {
            if repo.is_none() && repo_identity.authority.is_empty() && repo_identity.path.is_empty() {
                // Query commands have no repo context — show result directly
                let ran = match (result, ran_at) {
                    // It ran nowhere yet.
                    (CommandValue::Unreached { .. }, _) => return format_command_result(result),
                    (_, Some(flotilla_protocol::RanAt { host, home_of: Some(record) })) => format!("ran at {host}, the home of {record}"),
                    (_, Some(flotilla_protocol::RanAt { host, home_of: None })) => format!("ran at {host}"),
                    (_, None) => format!("ran on {node_id}"),
                };
                format!("{}\n{ran}", format_command_result(result))
            } else {
                format!(
                    "[command]  {}: finished on {node_id} \u{2192} {}",
                    repo_label(repo.as_deref(), repo_identity),
                    format_command_result(result)
                )
            }
        }
        DaemonEvent::CommandStepUpdate { repo_identity, repo, description, step_index, step_count, .. } => {
            format!("[step]     {}: {} ({}/{})", repo_label(repo.as_deref(), repo_identity), description, step_index + 1, step_count)
        }
        DaemonEvent::HostSnapshot(snap) => {
            format!("[host]     {}: {} (seq {})", node_label(&snap.node), format_link(snap.linked), snap.seq)
        }
        DaemonEvent::HostRemoved { environment_id, seq } => {
            format!("[host]     {environment_id}: removed (seq {seq})")
        }
        DaemonEvent::ResultSet(result_set) => {
            format!("[query]     {}: full result set (seq {}, {} rows)", result_set.query(), result_set.seq, result_set.rows.len())
        }
        DaemonEvent::ResultDelta(delta) => {
            format!(
                "[query]     {}: delta (seq {}, {} changed, {} removed)",
                delta.query(),
                delta.seq,
                delta.changes.changed_len(),
                delta.changes.removed_len()
            )
        }
        DaemonEvent::LeafFired(fire) => format!("[leaf]      {} fired (value: {})", fire.leaf, fire.value),
        DaemonEvent::LeafWaitFailed(failure) => format!("[leaf]      wait {} failed: {}", failure.subscription_id, failure.reason),
    }
}

/// Extract the (stream_key, seq) from a snapshot/delta event, if present.
fn event_stream_seq(event: &DaemonEvent) -> Option<(StreamKey, u64)> {
    match event {
        DaemonEvent::HostSnapshot(snap) => Some((StreamKey::Host { environment_id: snap.environment_id.clone() }, snap.seq)),
        DaemonEvent::HostRemoved { environment_id, seq } => Some((StreamKey::Host { environment_id: environment_id.clone() }, *seq)),
        DaemonEvent::ResultSet(result_set) => Some((StreamKey::Query { query: result_set.query() }, result_set.seq)),
        DaemonEvent::ResultDelta(delta) => Some((StreamKey::Query { query: delta.query() }, delta.seq)),
        DaemonEvent::RepoDelta(_)
        | DaemonEvent::RepoTracked(_)
        | DaemonEvent::RepoRefreshCompleted { .. }
        | DaemonEvent::RepoUntracked { .. }
        | DaemonEvent::CommandStarted { .. }
        | DaemonEvent::CommandFinished { .. }
        | DaemonEvent::CommandStepUpdate { .. }
        | DaemonEvent::LeafFired(_)
        | DaemonEvent::LeafWaitFailed(_) => None,
    }
}

pub async fn run_status(endpoint: &DaemonEndpoint, format: OutputFormat) -> Result<(), String> {
    let daemon = SocketDaemon::connect_endpoint(endpoint).await.map_err(|e| format!("cannot connect to daemon: {e}"))?;
    let status = daemon.get_status().await?;
    let output = match format {
        OutputFormat::Human => format_status_response_human(&status),
        OutputFormat::Json => flotilla_protocol::output::json_pretty(&status),
    };
    print!("{output}");
    Ok(())
}

fn format_repo_providers_human(resp: &RepoProvidersResponse) -> String {
    let mut out = String::new();
    out.push_str(&format!("Repository: {}\n", resp.repository));
    if let Some(path) = &resp.path {
        out.push_str(&format!("Checkout: {}\n", path.display()));
    }
    if let Some(slug) = &resp.slug {
        out.push_str(&format!("Slug: {slug}\n"));
    }

    if !resp.host_discovery.is_empty() {
        out.push_str("\nHost Discovery:\n");
        for entry in &resp.host_discovery {
            let mut details: Vec<String> = entry.detail.iter().map(|(k, v)| format!("{k}={v}")).collect();
            details.sort();
            out.push_str(&format!("  {} ({})\n", entry.kind, details.join(", ")));
        }
    }

    if !resp.repo_discovery.is_empty() {
        out.push_str("\nRepo Discovery:\n");
        for entry in &resp.repo_discovery {
            let mut details: Vec<String> = entry.detail.iter().map(|(k, v)| format!("{k}={v}")).collect();
            details.sort();
            out.push_str(&format!("  {} ({})\n", entry.kind, details.join(", ")));
        }
    }

    if !resp.providers.is_empty() {
        out.push_str("\nProviders:\n");
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED);
        table.set_header(vec!["Category", "Name", "Health"]);
        for p in &resp.providers {
            table.add_row(vec![
                Cell::new(&p.category),
                Cell::new(&p.name),
                Cell::new(p.disabled_reason.as_ref().map_or_else(
                    || if p.healthy { "ok".to_string() } else { "error".to_string() },
                    |reason| format!("disabled: {reason}"),
                )),
            ]);
        }
        out.push_str(&table.to_string());
        out.push('\n');
    }

    if !resp.unmet_requirements.is_empty() {
        out.push_str("\nUnmet Requirements:\n");
        for ur in &resp.unmet_requirements {
            match &ur.value {
                Some(value) => out.push_str(&format!("  {}: {} ({value})\n", ur.factory, ur.kind)),
                None => out.push_str(&format!("  {}: {}\n", ur.factory, ur.kind)),
            }
        }
    }
    out
}

/// Print a batch of bootstrap events and record each stream's highest seq so
/// the live loop can suppress duplicates the broadcast buffer also delivers.
fn print_bootstrap_events(events: &[DaemonEvent], replay_seqs: &mut HashMap<StreamKey, u64>, format: OutputFormat) {
    for event in events {
        if let Some((stream_key, seq)) = event_stream_seq(event) {
            replay_seqs.entry(stream_key).and_modify(|s| *s = (*s).max(seq)).or_insert(seq);
        }
        let line = match format {
            OutputFormat::Human => format_event_human(event),
            OutputFormat::Json => flotilla_protocol::output::json_line(event),
        };
        println!("{line}");
    }
}

pub async fn run_watch(endpoint: &DaemonEndpoint, format: OutputFormat) -> Result<(), String> {
    loop {
        let daemon = flotilla_client::reconnect::connect_with_retry(
            || SocketDaemon::connect_endpoint(endpoint),
            |notice| match notice {
                flotilla_client::reconnect::ReconnectNotice::Attempt { attempt } => {
                    eprintln!("connecting to daemon (attempt {attempt})...");
                }
                flotilla_client::reconnect::ReconnectNotice::Retry { error, delay, .. } => {
                    eprintln!("cannot connect to daemon: {error}; retrying in {:.1}s...", delay.as_secs_f64());
                }
            },
        )
        .await?;
        if let Err(error) = run_watch_connection(daemon, format).await {
            eprintln!("{error}; reconnecting...");
        }
    }
}

async fn run_watch_connection(daemon: std::sync::Arc<dyn DaemonHandle>, format: OutputFormat) -> Result<(), String> {
    // Subscribe before replay so events emitted between replay and the loop
    // are buffered rather than silently dropped.
    let mut rx = daemon.subscribe();

    // Replay current state so the user sees an initial snapshot for every
    // observed repository, matching how the TUI bootstraps.
    let mut replay_seqs: HashMap<StreamKey, u64> = HashMap::new();
    match daemon.replay_since(&HashMap::new()).await {
        Ok(events) => print_bootstrap_events(&events, &mut replay_seqs, format),
        Err(e) => {
            eprintln!("warning: failed to replay initial state: {e}");
        }
    }

    // Subscribe to every named query so watch shows the full data plane.
    let cursors: Vec<flotilla_protocol::QueryCursor> = flotilla_protocol::QueryId::ALWAYS_MATERIALIZED
        .iter()
        .cloned()
        .map(|query| flotilla_protocol::QueryCursor { query, since: None })
        .collect();
    let subscriber_id = uuid::Uuid::new_v4();
    match daemon.subscribe_queries(subscriber_id, &cursors).await {
        Ok(events) => print_bootstrap_events(&events, &mut replay_seqs, format),
        Err(e) => {
            eprintln!("warning: failed to subscribe to queries: {e}");
        }
    }

    if matches!(format, OutputFormat::Human) {
        eprintln!("watching events (Ctrl-C to stop)...");
    }

    loop {
        match rx.recv().await {
            Ok(event) => {
                // Skip events already covered by replay to avoid duplicates.
                if let Some((stream_key, seq)) = event_stream_seq(&event) {
                    if let Some(&replay_seq) = replay_seqs.get(&stream_key) {
                        if seq <= replay_seq {
                            continue;
                        }
                    }
                }
                let line = match format {
                    OutputFormat::Human => format_event_human(&event),
                    OutputFormat::Json => flotilla_protocol::output::json_line(&event),
                };
                println!("{line}");
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                eprintln!("warning: skipped {n} events");
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return Err("daemon disconnected".to_string()),
        }
    }
}

/// The status a command exits with for the daemon's answer, or none when the answer is a success.
/// An error, a refused route and a failed post-install exit 1; a command sent and not answered
/// exits EX_TEMPFAIL, which a script can tell from a refusal.
pub fn exit_status(result: &CommandValue) -> Option<i32> {
    match result {
        CommandValue::Error { .. }
        | CommandValue::Unreached { .. }
        | CommandValue::CrewEscalationRefused { .. }
        | CommandValue::FleetPostInstall { failed: true, .. } => Some(1),
        _ => None,
    }
}

pub async fn run_command(daemon: &dyn DaemonHandle, command: Command, format: OutputFormat) -> Result<CommandValue, String> {
    if command.action.is_query() {
        return run_query_command(daemon, command, format).await;
    }
    flotilla_client::wait_for_command(daemon, command, |progress| match (progress, format) {
        (flotilla_client::CommandProgress::Event(event), OutputFormat::Human) => println!("{}", format_event_human(event)),
        // A preview's JSON is its document.
        (
            flotilla_client::CommandProgress::Event(DaemonEvent::CommandFinished {
                result: CommandValue::ConvoyPreviewed { preview }, ..
            }),
            OutputFormat::Json,
        ) => println!("{}", flotilla_protocol::output::json_pretty(preview)),
        (flotilla_client::CommandProgress::Event(DaemonEvent::CommandFinished { result, .. }), OutputFormat::Json) => {
            println!("{}", flotilla_protocol::output::json_pretty(result))
        }
        (flotilla_client::CommandProgress::Skipped(skipped), OutputFormat::Human) => eprintln!("warning: skipped {skipped} events"),
        (flotilla_client::CommandProgress::Event(_) | flotilla_client::CommandProgress::Skipped(_), OutputFormat::Json) => {}
    })
    .await
}

async fn run_query_command(daemon: &dyn DaemonHandle, command: Command, format: OutputFormat) -> Result<CommandValue, String> {
    let result = daemon.execute_query(command, uuid::Uuid::new_v4()).await?;
    match format {
        OutputFormat::Human => {
            print!("{}", format_command_result(&result));
        }
        OutputFormat::Json => {
            println!("{}", flotilla_protocol::output::json_pretty(&result));
        }
    }
    match result {
        CommandValue::Error { .. } => Ok(result),
        CommandValue::Cancelled => Err("command cancelled".into()),
        result => Ok(result),
    }
}

#[cfg(test)]
mod test_daemon;
#[cfg(test)]
mod tests;
