//! Prometheus exposition from the daemon's existing load instrumentation.
use std::{
    fmt::Write,
    sync::{Arc, OnceLock},
};

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use flotilla_core::in_process::local_host::LocalHostReading;
use flotilla_store::load_metrics::{callers, ControllerMetricsRegistry, HistogramSnapshot, ReadCounts, ReplicationLoadMetrics};

use super::{process_memory::ProcessMemory, RouterState};

#[derive(Default)]
pub(in crate::server) struct LoadMetrics {
    pub controllers: OnceLock<Arc<ControllerMetricsRegistry>>,
    pub replication: Arc<ReplicationLoadMetrics>,
}

pub(super) async fn handle(State(RouterState(state)): State<RouterState>) -> Response {
    if !state.metrics_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Some(metrics), Some(daemon)) = (&state.load_metrics, &state.daemon) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Serve only Prometheus 0.0.4 text, without OpenMetrics negotiation. Recheck
    // histogram-family and separate _max gauge names before changing formats.
    let local = daemon.local_host_reading().await;
    let limits = account_limits(daemon).await;
    let text = render(metrics, daemon, &local, &limits);
    ([(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], text).into_response()
}

/// The usage limits the account records hold that have not reset (#5046), by credential, as the
/// Unix second each resets: published so another host's draw skips the account through the
/// metrics alone. A read that fails publishes none, and says so in the log.
async fn account_limits(daemon: &flotilla_core::in_process::InProcessDaemon) -> Vec<(String, i64)> {
    let namespace = daemon.provisioning_namespace().await;
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    match daemon.account_records().credential_limits(&namespace).await {
        Ok(limits) => limits
            .into_iter()
            .filter(|(_, limit)| limit.resets_at > now)
            .filter_map(|(credential, limit)| Some((credential.0.to_string(), limit.resets_at.to_datetime()?.timestamp())))
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "the account limits could not be read for /metrics");
            Vec::new()
        }
    }
}

fn escaped(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', "\\n").replace('"', "\\\"")
}
struct Exposition {
    host: String,
    current: String,
    families: std::collections::BTreeMap<String, String>,
}
impl Exposition {
    fn finish(self) -> String {
        self.families.into_values().collect()
    }
    fn family(&mut self, name: &str, kind: &str) {
        self.current = name.to_owned();
        let help = match name {
            "flotilla_store_queue_wait_seconds" => {
                "Time queued before a store read or write starts (the decided store: waiting for its lock), in seconds."
            }
            "flotilla_store_execution_seconds" => {
                "Store read or write execution time, excluding queue wait (the decided store: its lock held), in seconds."
            }
            "flotilla_store_wal_frames" => "Frames in the store's write-ahead log at its writer's last checkpoint.",
            "flotilla_store_write_queue_depth" => "Writers waiting for the decided store's lock now.",
            "flotilla_store_wal_uncheckpointed_frames" => {
                "Write-ahead log frames the writer's last checkpoint could not copy back, because a reader holds them."
            }
            "flotilla_store_wal_checkpoints_total" => {
                "The writer's write-ahead log checkpoints: complete, or starved by a reader holding the log."
            }
            "flotilla_convoys_waiting_capacity" => "Convoys this home holds that wait for capacity on a host their placement chose.",
            "flotilla_convoys_unreadable" => "Convoy launches, at any home, whose records cannot be read; each is listed with why.",
            "flotilla_forge_calls_total" => "Calls made to forges, by the job that made them, as whom and against which budget.",
            "flotilla_disk_free_bytes" => "Free bytes on the filesystem convoy admission measures.",
            "flotilla_admission_free_space_floor_bytes" => "The free space below which this host admits no convoy, in bytes.",
            "flotilla_daemon_info" => "This daemon's version, as a label; always 1.",
            "flotilla_daemon_start_time_seconds" => "When this daemon started, in Unix seconds.",
            "flotilla_heap_in_use_bytes" => "Bytes in the blocks the allocator has given this daemon, each as large as it made it, and not had back.",
            "flotilla_heap_free_bytes" => "Bytes the allocator holds free for this daemon to allocate, and has not given back to the system.",
            "flotilla_memory_resident_bytes" => "Bytes of this daemon's memory in RAM.",
            "flotilla_memory_swapped_bytes" => "Bytes of this daemon's memory in swap.",
            "flotilla_blob_sync_pending" => "Blobs written locally that the fleet tiers do not hold yet.",
            "flotilla_blob_sync_failing" => "1 while the last blob sync pass failed; the error is logged when it changes.",
            "flotilla_account_usage_used_percent" => {
                "Share of an account's usage window used, in percent, as its harness last reported it; the account is named by its credential."
            }
            "flotilla_account_usage_resets_at_seconds" => "When an account's usage window resets, in Unix seconds, as its harness last reported it.",
            "flotilla_account_usage_observed_at_seconds" => "When this daemon received an account's usage window reading, in Unix seconds.",
            "flotilla_account_limit_resets_at_seconds" => {
                "When an account at a usage limit its harness reported resets, in Unix seconds; the account is named by its credential."
            }
            "flotilla_allocated_bytes_total" => {
                "Bytes each operation has allocated, those of the operations inside it not counted. With \
                 flotilla_allocating_now_bytes, they add up to flotilla_process_allocated_bytes_total."
            }
            "flotilla_allocations_total" => "Allocations each operation has made; see flotilla_allocated_bytes_total.",
            "flotilla_operation_freed_bytes_total" => "Bytes each operation has freed, whichever operation allocated them.",
            "flotilla_operation_most_held_bytes" => {
                "The most bytes one run of each operation has held at once since startup, of what it allocated itself and had not freed."
            }
            "flotilla_operation_runs_total" => "Times each operation has started.",
            "flotilla_process_allocated_bytes_total" => "Bytes this daemon has allocated.",
            "flotilla_process_allocations_total" => "Allocations this daemon has made.",
            "flotilla_allocating_now_bytes" => "Bytes allocated in operations running now that no operation is given yet.",
            "flotilla_held_bytes" => {
                "Bytes each part of this daemon holds in memory now; `unclaimed` is what the process holds less the rest, so all of \
                 them add up to it."
            }
            "flotilla_held_items" => "How many of its own things each part of this daemon holds in memory now.",
            _ => "Daemon load instrumentation; counters are cumulative and peaks are high-water marks since startup.",
        };
        self.families.entry(self.current.clone()).or_insert_with(|| format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
    }
    fn sample(&mut self, name: &str, labels: &str, value: impl std::fmt::Display) {
        writeln!(self.families.get_mut(&self.current).expect("family declared"), "{name}{{host=\"{}\"{labels}}} {value}", self.host)
            .unwrap();
    }
    fn number(&mut self, name: &str, kind: &str, labels: &str, value: impl std::fmt::Display) {
        self.family(name, kind);
        self.sample(name, labels, value);
    }
    fn histogram(&mut self, name: &str, labels: &str, histogram: &HistogramSnapshot) {
        self.family(name, "histogram");
        // The histogram's own export bounds, then +Inf for everything above the last.
        for (upper, count) in histogram.cumulative_buckets() {
            self.sample(&format!("{name}_bucket"), &format!("{labels},le=\"{}\"", upper as f64 / 1_000_000.0), count);
        }
        self.sample(&format!("{name}_bucket"), &format!("{labels},le=\"+Inf\""), histogram.exported_count());
        self.sample(&format!("{name}_sum"), labels, histogram.sum_micros() as f64 / 1_000_000.0);
        self.sample(&format!("{name}_count"), labels, histogram.exported_count());
        self.number(&format!("{name}_max"), "gauge", labels, histogram.summary().max_micros as f64 / 1_000_000.0);
    }
    /// Operations are span names, some with a field of a fixed set of values.
    fn allocations(&mut self, report: &flotilla_tracing::allocations::Report) {
        let operations = report.operations.iter().map(|line| (line.operation.as_str(), line.allocated));
        for (operation, allocated) in operations.chain([("outside any span", report.outside)]) {
            let labels = format!(",operation=\"{}\"", escaped(operation));
            self.number("flotilla_allocated_bytes_total", "counter", &labels, allocated.bytes);
            self.number("flotilla_allocations_total", "counter", &labels, allocated.allocations);
            self.number("flotilla_operation_freed_bytes_total", "counter", &labels, allocated.freed_bytes);
            if let Some(bytes) = allocated.most_held_bytes {
                self.number("flotilla_operation_most_held_bytes", "gauge", &labels, bytes);
            }
        }
        for line in &report.operations {
            self.number("flotilla_operation_runs_total", "counter", &format!(",operation=\"{}\"", escaped(&line.operation)), line.runs);
        }
        self.number("flotilla_allocating_now_bytes", "gauge", "", report.running.bytes);
        self.number("flotilla_process_allocated_bytes_total", "counter", "", report.total.bytes);
        self.number("flotilla_process_allocations_total", "counter", "", report.total.allocations);
    }
    fn held(&mut self, report: &flotilla_tracing::held::Report) {
        for part in &report.parts {
            self.number("flotilla_held_bytes", "gauge", &format!(",part=\"{}\"", escaped(&part.part)), part.bytes);
        }
        if let Some(bytes) = report.unclaimed {
            self.number("flotilla_held_bytes", "gauge", ",part=\"unclaimed\"", bytes);
        }
        for (part, items) in report.parts.iter().map(|part| (&part.part, part.items)) {
            self.number("flotilla_held_items", "gauge", &format!(",part=\"{}\"", escaped(part)), items);
        }
    }
    /// One caller's engine reads, by kind: callers are controller kinds and fixed task names.
    fn reads(&mut self, caller: &str, reads: &ReadCounts) {
        for (kind, counts) in reads {
            let labels = format!(",caller=\"{}\",kind=\"{}\"", escaped(caller), escaped(kind));
            for (shape, value) in [("keyed", counts.keyed), ("index", counts.index), ("whole_kind", counts.whole_kind)] {
                self.number("flotilla_engine_reads_total", "counter", &format!("{labels},shape=\"{shape}\""), value);
            }
            for (name, value) in [
                ("read_rows", counts.rows),
                ("records_decoded", counts.decoded),
                ("records_converted", counts.converted),
                ("writes_refused", counts.refused),
            ] {
                self.number(&format!("flotilla_engine_{name}_total"), "counter", &labels, value);
            }
        }
    }
}
fn render(
    metrics: &LoadMetrics,
    daemon: &flotilla_core::in_process::InProcessDaemon,
    local: &LocalHostReading,
    limits: &[(String, i64)],
) -> String {
    let mut out = Exposition { current: String::new(), host: escaped(daemon.host_name().as_str()), families: Default::default() };
    // This host's live figures: the stored Host carries only what remote readers decide on.
    if let Some(bytes) = local.disk_free_bytes {
        out.number("flotilla_disk_free_bytes", "gauge", "", bytes);
    }
    if let Some(bytes) = local.admission_free_space_floor_bytes {
        out.number("flotilla_admission_free_space_floor_bytes", "gauge", "", bytes);
    }
    if let Some(version) = &local.daemon_version {
        out.number("flotilla_daemon_info", "gauge", &format!(",version=\"{}\"", escaped(version)), 1);
    }
    if let Some(started_at) = local.daemon_started_at {
        out.number("flotilla_daemon_start_time_seconds", "gauge", "", started_at.timestamp());
    }
    let memory = ProcessMemory::read();
    for (name, bytes) in [
        ("flotilla_heap_in_use_bytes", memory.heap_in_use),
        ("flotilla_heap_free_bytes", memory.heap_free),
        ("flotilla_memory_resident_bytes", memory.resident),
        ("flotilla_memory_swapped_bytes", memory.swapped),
    ] {
        if let Some(bytes) = bytes {
            out.number(name, "gauge", "", bytes);
        }
    }
    out.allocations(&flotilla_tracing::allocations::report());
    out.held(&flotilla_tracing::held::report(None));
    if let Some(sync) = &local.blob_sync {
        out.number("flotilla_blob_sync_pending", "gauge", "", sync.pending_count);
        out.number("flotilla_blob_sync_failing", "gauge", "", u8::from(sync.last_error.is_some()));
    }
    // What this daemon's crews last reported of their accounts' usage windows (#5045), as the
    // vendor reported them: an unreported window has no sample, never a zero. These and the limits
    // below carry no `fleet` label, and the lab's metrics server answers `[admission]
    // usage_query_url` only with series that have none (`fleet=""`): adding the label here would
    // hide them from that query, so the lab's query must change with it.
    for (key, reading) in daemon.account_usage().readings() {
        let mut labels =
            format!(",credential=\"{}\",source=\"{}\",window=\"{}\"", escaped(&key.credential), escaped(&key.source), escaped(&key.window));
        for (name, value) in
            [("limit", key.limit), ("window_minutes", key.window_minutes.map(|minutes| minutes.to_string())), ("model", key.model)]
        {
            if let Some(value) = value {
                write!(labels, ",{name}=\"{}\"", escaped(&value)).unwrap();
            }
        }
        out.number("flotilla_account_usage_used_percent", "gauge", &labels, &reading.used_percent);
        if let Some(resets_at) = reading.resets_at {
            out.number("flotilla_account_usage_resets_at_seconds", "gauge", &labels, resets_at);
        }
        out.number("flotilla_account_usage_observed_at_seconds", "gauge", &labels, reading.observed_at.timestamp());
    }
    // Each account at a usage limit that has not reset (#5046), beside its readings.
    for (credential, resets_at) in limits {
        out.number("flotilla_account_limit_resets_at_seconds", "gauge", &format!(",credential=\"{}\"", escaped(credential)), resets_at);
    }
    // The decided store's waits and executions are its lock's holds.
    let decided = daemon.decided_store_metrics().snapshot();
    for (operation, wait, execution) in
        [("read", &decided.read_wait, &decided.read_execution), ("write", &decided.write_wait, &decided.write_execution)]
    {
        let labels = format!(",store=\"decided\",operation=\"{operation}\"");
        out.histogram("flotilla_store_queue_wait_seconds", &labels, wait);
        out.histogram("flotilla_store_execution_seconds", &labels, execution);
    }
    for (caller, holds) in &decided.callers {
        for (operation, sums) in [("read", &holds.read), ("write", &holds.write)] {
            let labels = format!(",store=\"decided\",caller=\"{}\",operation=\"{operation}\"", escaped(caller));
            out.number("flotilla_store_holds_total", "counter", &labels, sums.holds);
            out.number("flotilla_store_lock_wait_seconds_total", "counter", &labels, sums.wait_micros as f64 / 1_000_000.0);
            out.number("flotilla_store_held_seconds_total", "counter", &labels, sums.held_micros as f64 / 1_000_000.0);
        }
    }
    let wal = daemon.decided_store().wal();
    let labels = ",store=\"decided\"";
    out.number("flotilla_store_wal_frames", "gauge", labels, wal.frames);
    out.number("flotilla_store_wal_uncheckpointed_frames", "gauge", labels, wal.uncheckpointed);
    for (result, count) in [("complete", wal.complete), ("starved", wal.starved)] {
        out.number("flotilla_store_wal_checkpoints_total", "counter", &format!("{labels},result=\"{result}\""), count);
    }
    // Whether the single writer queues: the deepest queue a write has found.
    out.number("flotilla_store_write_queue_peak", "gauge", labels, decided.write_queue_peak);
    out.number("flotilla_store_write_queue_depth", "gauge", labels, daemon.decided_store().store().waiting());
    // The views each home's commits reach readers through (#4662).
    for (home, lag) in daemon.views_metrics().snapshot() {
        out.histogram("flotilla_views_lag_seconds", &format!(",home=\"{}\"", escaped(&home)), &lag);
    }
    for (home, behind) in daemon.views().behind() {
        out.number("flotilla_views_behind", "gauge", &format!(",home=\"{}\"", escaped(&home)), behind);
    }
    if let Some(controllers) = metrics.controllers.get() {
        // Kinds are registered by the compiled controller set, never resource IDs.
        for (kind, snapshot) in controllers.snapshot() {
            let labels = format!(",kind=\"{}\"", escaped(&kind));
            out.histogram("flotilla_controller_queue_wait_seconds", &labels, &snapshot.queue_wait);
            out.histogram("flotilla_controller_reconcile_seconds", &labels, &snapshot.reconcile);
            for (name, value) in [
                ("wakes", snapshot.wakes),
                ("enqueued", snapshot.enqueued),
                ("enqueued_coalesced", snapshot.enqueued_coalesced),
                ("requeues", snapshot.requeues),
                ("requeues_coalesced", snapshot.requeues_coalesced),
                ("failures", snapshot.failures),
                ("resyncs", snapshot.resyncs),
                ("resync_enqueued", snapshot.resync_enqueued),
                ("skipped", snapshot.skipped),
            ] {
                out.number(&format!("flotilla_controller_{name}_total"), "counter", &labels, value);
            }
            out.number("flotilla_controller_busy_seconds_total", "counter", &labels, snapshot.busy_micros as f64 / 1_000_000.0);
            out.number("flotilla_controller_queue_peak", "gauge", &labels, snapshot.queue_peak);
            out.number("flotilla_controller_parked", "gauge", &labels, snapshot.parked);
            out.reads(&kind, &snapshot.reads);
            out.reads(&format!("{kind} watches"), &snapshot.watch_reads);
        }
    }
    for (caller, reads) in callers() {
        out.reads(&caller, &reads);
    }
    let convoys = daemon.engine_convoys().memory();
    out.number("flotilla_convoys_waiting_capacity", "gauge", "", convoys.capacity_waits());
    out.number("flotilla_convoys_unreadable", "gauge", "", convoys.unreadable());
    let replication = metrics.replication.snapshot();
    for (name, value) in [
        ("snapshots", replication.snapshots),
        ("stream_failures", replication.stream_failures),
        ("events_applied", replication.events_applied),
    ] {
        out.number(&format!("flotilla_replication_{name}_total"), "counter", "", value);
    }
    for (made, calls) in flotilla_provider_runtime::forge_calls() {
        let (caller, identity, budget) = (escaped(&made.caller), escaped(&made.identity), escaped(&made.budget));
        let labels = format!(",caller=\"{caller}\",identity=\"{identity}\",budget=\"{budget}\"");
        out.number("flotilla_forge_calls_total", "counter", &labels, calls);
    }
    for row in daemon.forge_budget_rows() {
        let labels = format!(",identity=\"{}\",budget=\"{}\"", escaped(&row.identity), escaped(&row.budget));
        for (name, value) in
            [("window_calls", row.calls), ("window_reported_cost", row.reported_cost), ("window_unreported_calls", row.unreported_calls)]
        {
            out.number(&format!("flotilla_forge_budget_{name}"), "gauge", &labels, value);
        }
        out.number("flotilla_forge_budget_window_start_seconds", "gauge", &labels, row.window_start.timestamp());
        if let Some(value) = row.remaining {
            out.number("flotilla_forge_budget_remaining", "gauge", &labels, value);
        }
        if let Some(at) = row.retry_at {
            out.number("flotilla_forge_budget_retry_at_seconds", "gauge", &labels, at.timestamp());
        }
    }
    for row in daemon.forge_budget_counter_rows() {
        let labels = format!(",identity=\"{}\",budget=\"{}\"", escaped(&row.identity), escaped(&row.budget));
        for (name, value) in [("calls", row.calls), ("reported_cost", row.reported_cost), ("unreported_calls", row.unreported_calls)] {
            out.number(&format!("flotilla_forge_budget_{name}_total"), "counter", &labels, value);
        }
    }
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::super::HttpRouter;
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use flotilla_store::load_metrics::{ExportBounds, LatencyHistogram, StoreExecution};
    use std::time::Duration;
    use tower::ServiceExt;

    // Behaviour: a short dummy-fleet runtime exports every instrumentation group
    // through GET /metrics without credentials after a dummy crew launches.
    // Real SQLite, controllers and router are used. The discovery testkit replaces
    // subprocesses at the OS boundary so no live forge or fleet is contacted.
    #[tokio::test(start_paused = true)]
    async fn dummy_fleet_metrics_scrape() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(flotilla_config::ConfigStore::with_base(dir.path().to_path_buf()));
        std::fs::write(dir.path().join("daemon.toml"), "machine_id = \"metrics-host\"\n[dummy_fleet]\n").unwrap();
        let daemon_config = config.load_daemon_config().unwrap();
        let mut discovery = flotilla_discovery_testkit::fake_discovery_with_host_directories(dir.path());
        let fleet = crate::dummy_fleet::install_dummy_fleet(&daemon_config, config.state_dir().as_path(), &mut discovery).unwrap().unwrap();
        let metrics = Arc::new(LoadMetrics::default());
        let daemon = flotilla_core::in_process::InProcessDaemon::new(
            vec![],
            config.clone(),
            discovery,
            flotilla_protocol::HostName::new("metrics-host"),
        )
        .await;
        fleet.resume();
        let runtime = crate::runtime::DaemonRuntime::start_with_options(
            daemon.clone(),
            config,
            None,
            crate::runtime::RuntimeOptions { controller_resync_interval: Duration::from_millis(200), ..Default::default() },
        )
        .await
        .unwrap();
        metrics.controllers.set(runtime.controller_metrics.clone()).unwrap();
        // Exercise the real budget wrapper over a fake subprocess, including a
        // failed subprocess attempt; the attempt must remain counted.
        let _ = daemon
            .discovery_runtime()
            .runner
            .run("gh", &["api", "repos/org/repo"], dir.path(), &flotilla_provider_runtime::ChannelLabel::Default)
            .await;
        let forge = flotilla_dummy_fleet::catalog::forge(&fleet.config().forge_service_url);
        daemon
            .resource_reads()
            .keyed::<flotilla_resources::Forge>()
            .create("flotilla", &flotilla_resources::InputMeta::builder().name(forge.forge_id.clone()).build(), forge.clone())
            .await
            .unwrap();
        // Run one real dummy crew before scraping, through the same catalog
        // and command port used by the fleet integration harness.
        use flotilla_daemon_api::daemon::DaemonHandle;
        use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
        use flotilla_resources::{
            FleetDesignation, FleetDesignationSpec, FulfilmentKind, Host, InputMeta, Project, Repository, WorkflowTemplate,
            FLEET_DESIGNATION_NAME,
        };
        let reads = daemon.resource_reads();
        // The fleet is designated, as the dummy catalog designates it: a checkout's branch is
        // looked up through the fleet's forge observer role.
        let repository = catalog::repository(&forge).unwrap();
        reads
            .keyed::<Project>()
            .create("flotilla", &InputMeta::builder().name(catalog::FLEET_PROJECT.into()).build(), catalog::fleet_project(&repository))
            .await
            .unwrap();
        reads
            .keyed::<FleetDesignation>()
            .create(
                "flotilla",
                &InputMeta::builder().name(FLEET_DESIGNATION_NAME.into()).build(),
                FleetDesignationSpec {
                    fleet: Some("lab".into()),
                    project: "fleet".into(),
                    image_cache: None,
                    homes: vec!["0".repeat(64)],
                    people: Vec::new(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let host = reads.listed::<Host>().local("flotilla").await.unwrap().remove(0);
        let repositories = reads.keyed::<Repository>();
        repositories
            .create("flotilla", &InputMeta::builder().name(repository.key().to_string()).build(), repository.clone())
            .await
            .unwrap();
        reads
            .keyed::<FulfilmentKind>()
            .create(
                "flotilla",
                &InputMeta::builder().name(DUMMY_FULFILMENT_KIND.into()).build(),
                catalog::fulfilment_kind(&host.metadata.name),
            )
            .await
            .unwrap();
        reads
            .keyed::<WorkflowTemplate>()
            .create("flotilla", &InputMeta::builder().name(CrewMix::Coder.workflow_name().into()).build(), CrewMix::Coder.workflow(1))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if repositories.get("flotilla", &repository.key().to_string()).await.ok().and_then(|r| r.status?.default_branch).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let hosts = reads.keyed::<Host>();
        tokio::time::timeout(Duration::from_secs(30), async {
            while !hosts.get("flotilla", &host.metadata.name).await.ok().and_then(|host| host.status).is_some_and(|status| {
                status
                    .fulfilment_facts
                    .get(DUMMY_FULFILMENT_KIND)
                    .is_some_and(|facts| facts.harnesses.contains_key(flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER))
            }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the dummy kind's harness is observed");
        daemon
            .execute(
                flotilla_protocol::Command::builder()
                    .action(catalog::dispatch("metrics-load", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND))
                    .build(),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while fleet.snapshot().sessions_launched == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("dummy crew launched before scrape");
        let logins = Arc::new(super::super::LoginStore::new(daemon.clock_for_scenarios()));
        let router = HttpRouter::for_daemon(daemon.clone(), logins.clone(), Default::default())
            .with_load_metrics(metrics.clone(), true)
            .into_router();
        let response = router.clone().oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()[axum::http::header::CONTENT_TYPE].to_str().unwrap().contains("version=0.0.4"));
        let bytes = to_bytes(response.into_body(), 8_000_000).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        let scrape = prometheus_parse::Scrape::parse(text.lines().map(|line| Ok(line.to_owned()))).unwrap();
        assert!(!scrape.samples.is_empty());
        for family in [
            "flotilla_store_queue_wait_seconds",
            "flotilla_store_execution_seconds",
            "flotilla_controller_reconcile_seconds",
            "flotilla_replication_stream_failures_total",
            "flotilla_forge_calls_total",
            "flotilla_forge_budget_calls_total",
            "flotilla_forge_budget_window_calls",
            "flotilla_store_queue_wait_seconds_max",
            "flotilla_store_execution_seconds_max",
            "flotilla_controller_queue_wait_seconds",
            "flotilla_controller_queue_wait_seconds_max",
            "flotilla_controller_reconcile_seconds_max",
            "flotilla_controller_busy_seconds_total",
            "flotilla_controller_queue_peak",
            "flotilla_controller_parked",
            "flotilla_controller_wakes_total",
            "flotilla_controller_requeues_total",
            "flotilla_controller_requeues_coalesced_total",
            "flotilla_controller_failures_total",
            "flotilla_controller_resyncs_total",
            "flotilla_controller_resync_enqueued_total",
            "flotilla_controller_skipped_total",
            "flotilla_replication_snapshots_total",
            "flotilla_replication_events_applied_total",
            "flotilla_forge_budget_reported_cost_total",
            "flotilla_forge_budget_unreported_calls_total",
            "flotilla_forge_budget_window_reported_cost",
            "flotilla_forge_budget_window_unreported_calls",
            "flotilla_forge_budget_window_start_seconds",
            "flotilla_store_wal_frames",
            "flotilla_store_wal_uncheckpointed_frames",
            "flotilla_store_wal_checkpoints_total",
            "flotilla_store_write_queue_depth",
        ] {
            assert!(text.contains(&format!("# TYPE {family} ")), "missing {family}");
        }
        for sample in &scrape.samples {
            assert_eq!(sample.labels.get("host"), Some("metrics-host"));
            match &sample.value {
                prometheus_parse::Value::Counter(value)
                | prometheus_parse::Value::Gauge(value)
                | prometheus_parse::Value::Untyped(value) => assert!(value.is_finite() && *value >= 0.0),
                prometheus_parse::Value::Histogram(buckets) => {
                    assert!(buckets.windows(2).all(|pair| pair[0].count <= pair[1].count));
                    // Each histogram exports its own bounds (at most 25) and +Inf.
                    assert!(buckets.len() <= 26, "{} exports {} buckets", sample.metric, buckets.len());
                }
                _ => panic!("unexpected summary"),
            }
        }
        for name in ["flotilla_store_queue_wait_seconds_count", "flotilla_store_execution_seconds_count"] {
            assert!(text.lines().filter(|line| line.starts_with(name)).any(|line| line
                .rsplit_once(' ')
                .unwrap()
                .1
                .parse::<u64>()
                .unwrap()
                > 0));
        }
        assert!(text.contains("flotilla_forge_budget_calls_total{host=\"metrics-host\",identity=\"host gh login\",budget=\"REST\"} 1"));
        runtime.shutdown().await;
    }

    // Behaviour: the loopback policy admits GET /metrics without credentials,
    // including its disabled 404, while protecting other routes and enforcing
    // Host/Origin. This glue test needs no fleet, controllers or resync polling.
    #[tokio::test]
    async fn metrics_tcp_policy_and_disabled_route() {
        // This HTTP client must work when the test runs in its own process.
        rigging_tls::install_default_provider();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("daemon.toml"), "machine_id = \"metrics-policy\"\n").unwrap();
        let config = Arc::new(flotilla_config::ConfigStore::with_base(dir.path().to_path_buf()));
        let metrics = Arc::new(LoadMetrics::default());
        let daemon = flotilla_core::in_process::InProcessDaemon::new(
            vec![],
            config,
            flotilla_discovery_testkit::fake_discovery(false),
            flotilla_protocol::HostName::new("metrics-policy"),
        )
        .await;
        let logins = Arc::new(super::super::LoginStore::new(daemon.clock_for_scenarios()));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for enabled in [false, true] {
            let router = HttpRouter::for_daemon(daemon.clone(), logins.clone(), Default::default())
                .with_load_metrics(metrics.clone(), enabled)
                .into_router();
            let listen = super::super::ListenAddress::resolve("127.0.0.1:0").await.unwrap();
            let listener =
                super::super::TcpListener::bind(&listen, dir.path(), logins.clone(), super::super::hooks::HookKey::generate().unwrap())
                    .await
                    .unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(listener.serve(router, std::future::pending()));
            let expected = if enabled { StatusCode::OK } else { StatusCode::NOT_FOUND };
            assert_eq!(client.get(format!("{url}/metrics")).send().await.unwrap().status(), expected);
            assert_eq!(client.get(format!("{url}/v1/hello")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                client.get(format!("{url}/metrics")).header("Host", "public.example").send().await.unwrap().status(),
                StatusCode::MISDIRECTED_REQUEST
            );
            assert_eq!(
                client.get(format!("{url}/metrics")).header("Origin", "https://public.example").send().await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            task.abort();
            let _ = task.await;
        }
    }

    // Behaviour: the lines of flotilla_allocated_bytes_total, one of them for what no operation
    // did, and flotilla_allocating_now_bytes add up to flotilla_process_allocated_bytes_total.
    #[test]
    fn allocation_lines_add_up_to_the_process_total() {
        use flotilla_tracing::allocations::{Allocated, OperationCost, Report};
        let of = |bytes| Allocated { bytes, allocations: bytes / 10, freed_bytes: bytes / 2, frees: 1, most_held_bytes: Some(bytes / 4) };
        let line = |operation: &str, bytes| OperationCost { operation: operation.into(), runs: 3, allocated: of(bytes) };
        let mut out = Exposition { current: String::new(), host: "here".into(), families: Default::default() };
        out.allocations(&Report {
            operations: vec![line("views.load", 700), line("GET /tables/{table}/rows", 200)],
            outside: Allocated { most_held_bytes: None, ..of(60) },
            running: of(40),
            total: of(1_000),
        });
        let text = out.finish();
        // Each line of the family `name`, its value after the last space.
        let sum = |name: &str| -> u64 {
            let lines = text.lines().filter(|line| line.starts_with(&format!("{name}{{")));
            lines.map(|line| line.rsplit_once(' ').expect("a value").1.parse::<u64>().expect("a number")).sum()
        };
        assert_eq!(sum("flotilla_process_allocated_bytes_total"), 1_000);
        assert_eq!(sum("flotilla_allocated_bytes_total") + sum("flotilla_allocating_now_bytes"), 1_000);
        assert!(text.contains("flotilla_allocated_bytes_total{host=\"here\",operation=\"outside any span\"} 60"), "{text}");
        assert!(text.contains("flotilla_operation_runs_total{host=\"here\",operation=\"views.load\"} 3"), "{text}");
        assert!(text.contains("flotilla_operation_most_held_bytes{host=\"here\",operation=\"views.load\"} 175"), "{text}");
        assert_eq!(sum("flotilla_operation_most_held_bytes"), 175 + 50, "none for what is in no span: {text}");
    }

    // Behaviour: each part has a line, and what they claim above the total shows as a negative
    // `unclaimed`, which has no line of items.
    #[test]
    fn held_lines_add_up_to_what_the_process_holds() {
        use flotilla_tracing::held::{Part, Report};
        let part = |part: &str, bytes, items| Part { part: part.into(), bytes, items };
        let mut out = Exposition { current: String::new(), host: "here".into(), families: Default::default() };
        let parts = vec![part("convoy records", 900, 3), part("trees", 200, 0)];
        out.held(&Report { parts, total: Some(1_000), unclaimed: Some(-100), heap: None });
        let text = out.finish();
        let lines: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
        assert_eq!(
            lines,
            [
                "flotilla_held_bytes{host=\"here\",part=\"convoy records\"} 900",
                "flotilla_held_bytes{host=\"here\",part=\"trees\"} 200",
                "flotilla_held_bytes{host=\"here\",part=\"unclaimed\"} -100",
                "flotilla_held_items{host=\"here\",part=\"convoy records\"} 3",
                "flotilla_held_items{host=\"here\",part=\"trees\"} 0",
            ]
        );
    }

    /// A fleet tier that refuses every request.
    struct UnreachableFleet;

    #[async_trait::async_trait]
    impl crate::blobs::BlobStore for UnreachableFleet {
        async fn put(&self, _: &[u8]) -> Result<crate::blobs::BlobDigest, String> {
            Err("fleet unreachable".into())
        }
        async fn get(&self, _: &crate::blobs::BlobDigest) -> Result<Option<Vec<u8>>, String> {
            Err("fleet unreachable".into())
        }
        async fn has(&self, _: &crate::blobs::BlobDigest) -> Result<bool, String> {
            Err("fleet unreachable".into())
        }
        async fn delete(&self, _: &crate::blobs::BlobDigest) -> Result<(), String> {
            Err("fleet unreachable".into())
        }
    }

    // Behaviour: GET /metrics exports this host's free disk, admission floor, version, start time
    // and blob sync, which the stored Host does not carry; remote readers take them from here.
    #[tokio::test]
    async fn metrics_export_the_local_host_figures() {
        use crate::blobs::BlobStore as _;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("daemon.toml"), "machine_id = \"metrics-local\"\n").unwrap();
        let config = Arc::new(flotilla_config::ConfigStore::with_base(dir.path().to_path_buf()));
        let daemon = flotilla_core::in_process::InProcessDaemon::new(
            vec![],
            config,
            flotilla_discovery_testkit::fake_discovery(false),
            flotilla_protocol::HostName::new("metrics-local"),
        )
        .await;
        let blobs =
            Arc::new(crate::blobs::TieredBlobStore::new(&dir.path().join("blobs"), vec![("fleet".into(), Arc::new(UnreachableFleet))]));
        blobs.put(b"written while the fleet is away").await.unwrap();
        blobs.sync_once().await.unwrap();
        let started_at = chrono::DateTime::from_timestamp(1_790_000_000, 0).unwrap();
        daemon
            .install_local_host_identity(flotilla_core::in_process::local_host::LocalHostIdentity {
                version: "metrics-version".into(),
                started_at,
                blob_sync: Some(blobs),
            })
            .unwrap();
        let logins = Arc::new(super::super::LoginStore::new(daemon.clock_for_scenarios()));
        let router = HttpRouter::for_daemon(daemon.clone(), logins, Default::default())
            .with_load_metrics(Arc::new(LoadMetrics::default()), true)
            .into_router();
        let response = router.oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 8_000_000).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        prometheus_parse::Scrape::parse(text.lines().map(|line| Ok(line.to_owned()))).unwrap();
        for sample in [
            format!("flotilla_disk_free_bytes{{host=\"metrics-local\"}} {}", 100u64 * 1024 * 1024 * 1024),
            format!("flotilla_admission_free_space_floor_bytes{{host=\"metrics-local\"}} {}", 20u64 * 1024 * 1024 * 1024),
            "flotilla_daemon_info{host=\"metrics-local\",version=\"metrics-version\"} 1".to_string(),
            "flotilla_daemon_start_time_seconds{host=\"metrics-local\"} 1790000000".to_string(),
            "flotilla_blob_sync_pending{host=\"metrics-local\"} 1".to_string(),
            "flotilla_blob_sync_failing{host=\"metrics-local\"} 1".to_string(),
        ] {
            assert!(text.lines().any(|line| line == sample), "missing {sample}");
        }
        assert!(!text.contains("fleet unreachable"), "the sync error text is not a label");
        // The daemon's own memory (#5149): every figure where the platform gives it, none elsewhere.
        for (name, given) in [
            ("flotilla_heap_in_use_bytes", cfg!(all(target_os = "linux", target_env = "gnu"))),
            ("flotilla_heap_free_bytes", cfg!(all(target_os = "linux", target_env = "gnu"))),
            ("flotilla_memory_resident_bytes", cfg!(target_os = "linux")),
            ("flotilla_memory_swapped_bytes", cfg!(target_os = "linux")),
        ] {
            assert_eq!(text.lines().any(|line| line.starts_with(&format!("{name}{{"))), given, "{name}");
        }
    }

    // Behaviour (#5045): a running Claude Code crew's status line, as Claude Code 2.1.337 sent it on
    // a crew setup token, reaches `/metrics` under the credential its role is bound to: only the
    // window it reported (`seven_day`), with the share and reset as reported and the time it was
    // received. A status line from before the first reply, carrying no `rate_limits`, publishes
    // nothing, and a crew with no bound credential, or whose binding has ended (#5188), names no
    // account, so publishes nothing either.
    #[tokio::test]
    async fn a_crews_reported_usage_windows_are_published_by_its_bound_credential() {
        use flotilla_protocol::AgentHookTerminalRef;
        use flotilla_resources::{
            account_access::{
                binding_name, requester_address, AccessName, AccountBindingSpec, BindingState, CredentialName, EpochEntry, PendingBinding,
                Selection,
            },
            terminal_records::{TerminalLaunchRequest, TerminalLaunchSource},
            TerminalBrief,
        };
        use flotilla_schema::{Records, State, Timestamp};

        use crate::server::{
            request_dispatch::{handle_agent_hook, HookIdentityPolicy},
            tests::empty_daemon,
        };
        use crate::testkits::engine::{engine, run_session};

        const NAMESPACE: &str = "flotilla";
        let (_tmp, daemon) = empty_daemon().await;
        let host = daemon.local_host_id().expect("local host").as_str().to_owned();
        let crew = |session: &str, convoy: &str| {
            // Aboard a ready vessel of `convoy`, as a crew is.
            let vessel = engine(&daemon).vessels.request(convoy, "work", &host);
            engine(&daemon).vessels.ready(&vessel, "host-direct");
            let spec = TerminalLaunchRequest {
                session: session.to_string(),
                environment: "host-direct".into(),
                vessel: Some(vessel),
                role: "coder".into(),
                pool: "test".into(),
                cwd: "/workspace".into(),
                env: Default::default(),
                source: TerminalLaunchSource::Agent {
                    capability: "code".into(),
                    adapter: None,
                    model: None,
                    brief: TerminalBrief { artifact_digest: None, path: "brief.md".into(), content: "work".into(), copies: Vec::new() },
                },
            };
            run_session(&daemon, &spec, &Default::default());
        };
        crew("terminal-bound-coder", "bound");
        crew("terminal-unbound-coder", "unbound");
        crew("terminal-ended-coder", "ended");
        let access = AccessName(flotilla_agent::account_access::CLAUDE_SUBSCRIPTION.into());
        let opened = Timestamp::from_micros(0);
        let mut epochs = Records::new();
        epochs.append(1, EpochEntry { epoch: "1".into(), observed_at: opened }).unwrap();
        let binding = |convoy: &str, credential: &str| PendingBinding {
            name: binding_name(convoy, "coder", &access),
            spec: AccountBindingSpec {
                requester: requester_address(Some("demo"), convoy, "coder").unwrap(),
                item: "claude-code".into(),
                requirement: access.clone(),
                credential: CredentialName(credential.into()),
                account: Some("ada@example.com".into()),
                grants: Default::default(),
                selection: Selection::Draw { index: 0, chance_ppm: None },
                epochs: epochs.clone(),
                opened_at: opened,
                state: State::new(BindingState::Open, opened),
            },
        };
        let accounts = daemon.account_records();
        accounts.open(NAMESPACE, vec![binding("bound", "claude-work-oauth"), binding("ended", "claude-old-oauth")]).await.unwrap();
        let ended = accounts.requester_binding(NAMESPACE, "ended", "coder", &access).await.unwrap().unwrap();
        let closed = BindingState::Closed { reason: "the convoy ended".into(), delivered_until: None };
        accounts.end(NAMESPACE, &ended, closed, opened).await.unwrap();

        let agents = flotilla_agent::shared_in_memory_agent_state_store();
        let hook = |session: &str, event: &str, payload: &str| {
            let terminal = AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: session.into() };
            // As `flotilla hook claude-code <event>` builds it from its stdin.
            flotilla_agent::hook_event("claude-code", event, payload.as_bytes(), Some(terminal), None).unwrap()
        };
        let policy = HookIdentityPolicy::PlacedTerminal;
        let before = include_str!("../../../../flotilla-agent/tests/fixtures/claude-code-2.1.337/status-line-before-reply.json");
        let after = include_str!("../../../../flotilla-agent/tests/fixtures/claude-code-2.1.337/status-line-after-reply.json");
        for session in ["terminal-bound-coder", "terminal-unbound-coder", "terminal-ended-coder"] {
            let start = serde_json::json!({ "session_id": session, "cwd": "/workspace", "hook_event_name": "SessionStart" }).to_string();
            for (event, payload) in [("session-start", start.as_str()), ("status-line", before), ("status-line", after)] {
                handle_agent_hook(&agents, policy, Some(Arc::clone(&daemon)), hook(session, event, payload)).await.unwrap();
            }
        }

        // A usage limit the binding records (#5046) is published beside the readings, so another
        // host skips the account through the metrics alone.
        let bound = daemon
            .account_records()
            .requester_binding(NAMESPACE, "bound", "coder", &AccessName(flotilla_agent::account_access::CLAUDE_SUBSCRIPTION.into()))
            .await
            .unwrap()
            .unwrap();
        let resets_at = Timestamp::from_datetime(&(flotilla_resources::clock::now() + chrono::Duration::hours(3)));
        let limit = flotilla_resources::account_access::UsageLimitEntry {
            notice: "You've hit your weekly limit".into(),
            resets_at,
            observed_at: Timestamp::from_datetime(&flotilla_resources::clock::now()),
        };
        assert!(daemon.account_records().observe_limit(NAMESPACE, &bound, limit).await.unwrap());

        let logins = Arc::new(super::super::LoginStore::new(daemon.clock_for_scenarios()));
        let router = HttpRouter::for_daemon(daemon.clone(), logins, Default::default())
            .with_load_metrics(Arc::new(LoadMetrics::default()), true)
            .into_router();
        let response = router.oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap()).await.unwrap();
        let bytes = to_bytes(response.into_body(), 8_000_000).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        prometheus_parse::Scrape::parse(text.lines().map(|line| Ok(line.to_owned()))).unwrap();
        let limits = text.lines().filter(|line| line.starts_with("flotilla_account_limit_")).collect::<Vec<_>>();
        let resets = resets_at.to_datetime().unwrap().timestamp();
        assert_eq!(
            limits,
            [format!("flotilla_account_limit_resets_at_seconds{{host=\"local\",credential=\"claude-work-oauth\"}} {resets}")]
        );
        let usage = text.lines().filter(|line| line.starts_with("flotilla_account_usage_")).collect::<Vec<_>>();
        let labels = "host=\"local\",credential=\"claude-work-oauth\",source=\"claude-code-status-line\",window=\"seven_day\"";
        let [observed, resets, used] = usage.as_slice() else { panic!("one window's three samples: {usage:#?}") };
        assert_eq!(*used, format!("flotilla_account_usage_used_percent{{{labels}}} 3"));
        assert_eq!(*resets, format!("flotilla_account_usage_resets_at_seconds{{{labels}}} 1798268400"));
        let (series, at) = observed.rsplit_once(' ').unwrap();
        assert_eq!(series, format!("flotilla_account_usage_observed_at_seconds{{{labels}}}"));
        let at: i64 = at.parse().unwrap();
        assert!((flotilla_resources::clock::now().timestamp() - at).abs() < 60, "received now: {observed}");
        assert!(!text.contains("ada@example.com"), "no account email is published");
    }

    // Behaviour: a value above a histogram's last bound reaches only +Inf, and the
    // finite buckets are exactly the histogram's own bounds.
    #[test]
    fn a_value_above_the_last_bound_reaches_only_inf() {
        let histogram = LatencyHistogram::<StoreExecution>::default();
        histogram.record(Duration::MAX);
        let mut out = Exposition { current: String::new(), host: "host".into(), families: Default::default() };
        out.histogram("latency_seconds", "", &histogram.snapshot());
        let text = out.finish();
        let scrape = prometheus_parse::Scrape::parse(text.lines().map(|line| Ok(line.to_owned()))).unwrap();
        let sample = scrape.samples.iter().find(|sample| sample.metric == "latency_seconds").unwrap();
        let prometheus_parse::Value::Histogram(buckets) = &sample.value else { panic!("expected histogram") };
        let (infinite, finite) = buckets.split_last().unwrap();
        assert!(infinite.less_than.is_infinite());
        assert_eq!(infinite.count, 1.0);
        let bounds = finite.iter().map(|bucket| bucket.less_than).collect::<Vec<_>>();
        assert_eq!(bounds, StoreExecution::MICROS.iter().map(|bound| *bound as f64 / 1_000_000.0).collect::<Vec<_>>());
        assert!(finite.iter().all(|bucket| bucket.count == 0.0));
    }

    // Behaviour: bucket exposition conserves counts and sums, uses inclusive
    // cumulative bounds, and always terminates with +Inf. The generator spans
    // empty/duplicate samples, zero, values exactly on a bound, and values past the
    // last bound.
    #[hegel::test]
    fn histogram_exposition_conserves_observations(tc: hegel::TestCase) {
        let mut values =
            tc.draw(hegel::generators::vecs(hegel::generators::integers::<u64>().min_value(0).max_value(3_000_000)).max_size(40));
        let on_bounds = tc.draw(hegel::generators::vecs(hegel::generators::sampled_from(StoreExecution::MICROS.to_vec())).max_size(10));
        values.extend(on_bounds);
        let histogram = LatencyHistogram::<StoreExecution>::default();
        for value in &values {
            histogram.record(Duration::from_micros(*value));
        }
        let mut out = Exposition { current: String::new(), host: "host".into(), families: Default::default() };
        out.histogram("latency_seconds", "", &histogram.snapshot());
        let text = out.finish();
        let mut last = 0;
        for line in text.lines().filter(|line| line.starts_with("latency_seconds_bucket")) {
            let (series, count) = line.rsplit_once(' ').unwrap();
            let count: u64 = count.parse().unwrap();
            let bound = series.split("le=\"").nth(1).unwrap().split('"').next().unwrap();
            let expected = if bound == "+Inf" {
                values.len()
            } else {
                let upper: f64 = bound.parse().unwrap();
                values.iter().filter(|value| **value as f64 / 1_000_000.0 <= upper).count()
            };
            assert_eq!(count, expected as u64);
            assert!(count >= last);
            last = count;
        }
        assert_eq!(last, values.len() as u64);
        assert!(text.contains(&format!("latency_seconds_bucket{{host=\"host\",le=\"+Inf\"}} {}\n", values.len())));
        assert!(text.contains(&format!("latency_seconds_count{{host=\"host\"}} {}\n", values.len())));
        assert!(text.contains(&format!("latency_seconds_sum{{host=\"host\"}} {}\n", values.iter().sum::<u64>() as f64 / 1_000_000.0)));
        prometheus_parse::Scrape::parse(text.lines().map(|line| Ok(line.to_owned()))).unwrap();
    }
}
