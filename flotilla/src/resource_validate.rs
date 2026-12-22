#[cfg(unix)]
pub(crate) mod frozen;
#[cfg(unix)]
mod retirement;

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use color_eyre::{eyre::eyre, Result};
#[cfg(unix)]
use flotilla_admission::repository_inspection::{inspect_project_ops_entries, OperationalEntryInventory, RepositoryInspector};
#[cfg(unix)]
use flotilla_charter::ops_entry::{parse_operational_entry, OperationalEntryFile};
#[cfg(unix)]
use flotilla_config::ConfigStore;
#[cfg(unix)]
use flotilla_core::in_process::decided::ENGINE_STORE;
use flotilla_core::in_process::DEFAULT_PROVISIONING_NAMESPACE;
#[cfg(unix)]
use flotilla_core::repository_inspection::GitRepositoryInspector;
#[cfg(unix)]
use flotilla_daemon::stopped_store::StoppedStore;
#[cfg(unix)]
use flotilla_environment::environment::command_image_cache;
#[cfg(unix)]
use flotilla_paths::path_context::ExecutionEnvironmentPath;
#[cfg(unix)]
use flotilla_protocol::NodeId;
#[cfg(unix)]
use flotilla_provider_runtime::ProcessCommandRunner;
#[cfg(unix)]
use flotilla_resources::{
    K8sResourceObject, Project, ReadResourceObject, ReplicationClass, ResourceError, ResourceObject, ResourceProvenance,
    ORIGIN_ROOT_ANNOTATION,
};
use flotilla_store::validate_resource_document;
#[cfg(unix)]
use flotilla_store::{
    decode_stored_resource_document, replica::LAST_SYNCED_AT_ANNOTATION, retired_resource_kind, REGISTERED_RESOURCE_KINDS,
};
#[cfg(unix)]
use flotilla_vcs::{
    providers::git_worktree::GitWorktreeStrategy,
    vcs::{FixedVcsResolver, FlotillaVcs, GitCheckoutStrategy},
};
use serde::Deserialize;
use serde_json::Value;

#[cfg(unix)]
const VALIDATION_INSPECTION_HOST: &str = "candidate-validation";

/// Candidate host configuration and optional probes for pre-roll validation.
#[cfg(unix)]
pub(crate) struct ValidationOptions {
    pub sources: Option<PathBuf>,
    pub credential_tokens: BTreeMap<String, PathBuf>,
    /// How long a daemon request refused because the daemon's store is busy is retried.
    pub busy_retry: Duration,
}

#[cfg(unix)]
impl Default for ValidationOptions {
    fn default() -> Self {
        Self { sources: None, credential_tokens: BTreeMap::new(), busy_retry: DEFAULT_BUSY_RETRY }
    }
}

/// How long `--from-daemon` validation waits out a daemon whose store is busy, unless overridden.
#[cfg(unix)]
pub(crate) const DEFAULT_BUSY_RETRY: Duration = Duration::from_secs(60);

#[cfg(unix)]
const BUSY_RETRY_FIRST_DELAY: Duration = Duration::from_millis(250);

#[cfg(unix)]
const BUSY_RETRY_MAX_DELAY: Duration = Duration::from_secs(5);

/// The command path's refusal when its interactive deadline passes
/// (`crates/flotilla-daemon/src/server/request_dispatch.rs`), which has no shared constant.
#[cfg(unix)]
const STORE_BUSY_INTERACTIVE_MESSAGE: &str = "resource store busy: interactive request deadline exceeded";

/// The daemon's resource socket. Every request validation makes goes through [`Daemon::send`],
/// which waits out a busy store's refusal for up to `busy_retry`.
#[cfg(unix)]
struct Daemon {
    client: reqwest::Client,
    busy_retry: Duration,
}

/// A daemon reply, read whole so that a busy refusal can be recognised before the caller sees it.
#[cfg(unix)]
struct DaemonReply {
    url: String,
    status: reqwest::StatusCode,
    body: Vec<u8>,
}

#[cfg(unix)]
impl Daemon {
    async fn get(&self, url: String) -> Result<DaemonReply> {
        self.send(self.client.get(url)).await
    }

    /// Send `request`, retrying with a doubling delay while the daemon refuses it because its store
    /// is busy, until `busy_retry` has passed; the last refusal is then returned as the reply, so
    /// the caller fails with the daemon's message. Every other reply and every transport error is
    /// returned at once.
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<DaemonReply> {
        let started = Instant::now();
        let mut delay = BUSY_RETRY_FIRST_DELAY;
        loop {
            let attempt = request.try_clone().ok_or_else(|| eyre!("daemon request cannot be repeated"))?;
            let response = attempt.send().await?;
            let reply = DaemonReply { url: response.url().to_string(), status: response.status(), body: response.bytes().await?.to_vec() };
            let Some(refusal) = reply.store_busy() else {
                return Ok(reply);
            };
            let spent = started.elapsed();
            if spent + delay > self.busy_retry {
                return Ok(reply);
            }
            eprintln!(
                "{}: daemon refused ({}: {refusal}); retrying in {delay:?} ({:.1}s of {}s spent)",
                reply.url,
                reply.status,
                spent.as_secs_f64(),
                self.busy_retry.as_secs()
            );
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(BUSY_RETRY_MAX_DELAY);
        }
    }
}

#[cfg(unix)]
impl DaemonReply {
    fn status(&self) -> reqwest::StatusCode {
        self.status
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|error| eyre!("decode {}: {error}", self.url))
    }

    fn error_for_status(self) -> Result<Self> {
        if self.status.is_client_error() || self.status.is_server_error() {
            return Err(eyre!("{}: {}: {}", self.url, self.status, self.text()));
        }
        Ok(self)
    }

    /// The daemon's message when this reply refuses the request because the store is busy. Shim
    /// `store-busy-message-sniff`: the wire carries no typed category for it, so a server error whose
    /// status body's `message` is the store's busy refusal, which `ResourceError::is_store_busy`
    /// recognises, or the command path's interactive-deadline refusal, is matched by text. Retires
    /// when the hosts interface carries a typed busy refusal and its oldest version reaches it.
    fn store_busy(&self) -> Option<String> {
        #[derive(Deserialize)]
        struct StatusBody {
            message: String,
        }
        if !self.status.is_server_error() {
            return None;
        }
        let message = serde_json::from_slice::<StatusBody>(&self.body).ok()?.message;
        (message == STORE_BUSY_INTERACTIVE_MESSAGE || ResourceError::other(message.as_str()).is_store_busy()).then_some(message)
    }
}

// Candidate validation, including import enforcement, requires the Unix resource
// socket; non-Unix callers receive this unsupported-operation error.
#[cfg(not(unix))]
pub async fn validate_daemon(_socket: &Path, _local_roots: Option<&[PathBuf]>, _skill_catalog: Option<&Path>) -> Result<usize> {
    Err(eyre!("daemon resource-socket validation is only supported on Unix"))
}

/// Query JSON directly over the daemon's resource socket.
#[cfg(all(unix, test))]
pub async fn validate_daemon(socket: &Path, local_roots: Option<&[PathBuf]>, skill_catalog: Option<&Path>) -> Result<usize> {
    validate_daemon_with_options(socket, local_roots, skill_catalog, &ValidationOptions::default()).await
}

#[cfg(unix)]
pub async fn validate_daemon_with_options(
    socket: &Path,
    local_roots: Option<&[PathBuf]>,
    skill_catalog: Option<&Path>,
    probes: &ValidationOptions,
) -> Result<usize> {
    validate_daemon_with_preview(socket, local_roots, skill_catalog, probes, |preview| {
        println!("workflow retirement preview: {}", serde_json::to_string(preview)?);
        Ok(())
    })
    .await
}

#[cfg(unix)]
async fn validate_daemon_with_preview(
    socket: &Path,
    local_roots: Option<&[PathBuf]>,
    skill_catalog: Option<&Path>,
    probes: &ValidationOptions,
    mut report: impl FnMut(&retirement::RetirementPreview) -> Result<()>,
) -> Result<usize> {
    let catalog = skill_catalog.map(load_catalog).transpose()?;
    let mut skill_documents = Vec::new();
    let daemon = Daemon { client: reqwest::Client::builder().unix_socket(socket).build()?, busy_retry: probes.busy_retry };
    let base = "http://flotilla.local";
    let discovery = daemon.get(format!("{base}/apis/flotilla.work/v1")).await?;
    let discovered = discovery.status().is_success();
    let mut additional_stores = Vec::new();
    let kind_namespaces = if discovered {
        let document: Value = discovery.json()?;
        additional_stores = document
            .get("stores")
            .map(|stores| {
                stores
                    .as_array()
                    .ok_or_else(|| eyre!("daemon stores inventory is not an array"))?
                    .iter()
                    .map(|store| store.as_str().map(str::to_string).ok_or_else(|| eyre!("invalid resource store path")))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        discovery_kind_namespaces(&document)?
    } else if discovery.status() == reqwest::StatusCode::NOT_FOUND {
        // Previous-generation daemons predate discovery. All daemon-managed
        // records in that generation use the default namespace.
        REGISTERED_RESOURCE_KINDS.iter().map(|kind| (kind.plural.to_string(), vec!["flotilla".to_string()])).collect()
    } else {
        let status = discovery.status();
        let body = discovery.text();
        return Err(eyre!("daemon kind discovery failed: {status}: {body}"));
    };

    let mut collections = kind_namespaces.into_iter().map(|(kind, namespaces)| (base.to_string(), kind, namespaces)).collect::<Vec<_>>();
    for prefix in additional_stores {
        // Deliberately fail closed: admitting an unknown store would skip
        // persisted records that this candidate cannot inventory before a roll.
        // Shim `observed-store-prefix`: only older daemons advertise `/observed`, their replicated
        // observations. Retires when no host advertises it.
        if prefix != "/observed" {
            return Err(eyre!("unknown advertised resource store {prefix:?}"));
        }
        let store_base = format!("{base}{prefix}");
        let document: Value = daemon.get(format!("{store_base}/apis/flotilla.work/v1")).await?.error_for_status()?.json()?;
        collections
            .extend(discovery_kind_namespaces(&document)?.into_iter().map(|(kind, namespaces)| (store_base.clone(), kind, namespaces)));
    }

    let mut failed = false;
    let mut count = 0;
    let mut projects = BTreeMap::<String, Vec<ResourceObject<Project>>>::new();
    let mut frozen_inventory = Vec::new();
    let mut frozen_inventory_failed = false;
    let mut retirement_templates = Vec::new();
    let mut retirement_projects = Vec::new();
    let mut retirement_designations = Vec::new();
    let mut retirement_inventory_failed = false;
    let has_templates = collections.iter().any(|(store, kind, _)| store == base && kind == "workflowtemplates");
    let mut charter_namespaces = std::collections::BTreeSet::new();
    for (store_base, kind, namespaces) in collections {
        // A kind the candidate no longer serves as a resource, which an older daemon still lists:
        // its records are the engine's, which this candidate decodes from the tables.
        if let Some(retired) = retired_resource_kind(&kind) {
            println!("{store_base}/{kind}: skipped: this candidate reads {} from the `{}` table", retired.plural, retired.table);
            continue;
        }
        let replication = REGISTERED_RESOURCE_KINDS.iter().find(|entry| entry.plural == kind).map(|entry| entry.replication_class);
        let query = if replication.is_some_and(|class| class != ReplicationClass::None) { "?replicaSources=true" } else { "" };
        for namespace in namespaces {
            if namespace.is_empty() || namespace.contains(['/', '?', '#']) {
                return Err(eyre!("daemon kind discovery returned invalid namespace {namespace:?} for {kind}"));
            }
            let retirement_collection =
                store_base == base && has_templates && matches!(kind.as_str(), "workflowtemplates" | "projects" | "fleetdesignations");
            // The engine holds manifest roots, which the kind's listing does not serve: a namespace
            // discovery names for them is asked for its bound charter inputs, and answers empty
            // when none is bound.
            if store_base == base && kind == "manifestroots" {
                charter_namespaces.insert(namespace.clone());
            }
            let label = format!("{store_base}/{namespace}/{kind}");
            let url = format!("{store_base}/apis/flotilla.work/v1/namespaces/{namespace}/{kind}{query}");
            let response = daemon.get(url).await.map_err(|error| eyre!("list {label}: {error}"))?;
            if response.status() == reqwest::StatusCode::BAD_REQUEST && !discovered {
                let message = response.text();
                if message.contains("unknown resource kind") {
                    // A candidate may know a kind that the old daemon does not serve.
                    continue;
                }
                eprintln!("{label}: daemon list failed: {message}");
                retirement_inventory_failed |= retirement_collection;
                frozen_inventory_failed = true;
                failed = true;
                continue;
            }
            if !response.status().is_success() {
                eprintln!("{label}: daemon list failed: {}", response.text());
                retirement_inventory_failed |= retirement_collection;
                frozen_inventory_failed = true;
                failed = true;
                continue;
            }
            let document: Value = response.json().map_err(|error| eyre!("decode {label} list: {error}"))?;
            let items = document.get("items").and_then(Value::as_array).ok_or_else(|| eyre!("{label}: daemon list has no items array"))?;
            for item in items {
                count += 1;
                let name = item.pointer("/metadata/name").and_then(Value::as_str).unwrap_or("<unnamed>");
                if store_base == base && kind == "projects" {
                    match serde_json::from_value::<K8sResourceObject<Project>>(item.clone())
                        .map_err(|error| error.to_string())
                        .and_then(|object| ResourceObject::from_k8s_object(object).map_err(|error| error.to_string()))
                    {
                        Ok(project) => projects.entry(namespace.clone()).or_default().push(project),
                        Err(error) => {
                            eprintln!("{label}/{name}: {error}");
                            failed = true;
                        }
                    }
                }
                if let Err(error) = validate_stored_record(item) {
                    eprintln!("{label}/{name}: {error}");
                    failed = true;
                }
            }
            let frozen_collection =
                store_base == base && matches!(kind.as_str(), "convoys" | "vessels" | "credentialspecs" | "hosts" | "workflowtemplates");
            let skill_collection =
                store_base == base && catalog.is_some() && matches!(kind.as_str(), "projects" | "crewdefaults" | "fleetdesignations");
            if retirement_collection || frozen_collection || skill_collection {
                // All semantic gates use one merged view, as startup and admission
                // do. Raw provenance was independently decoded above.
                let fetched = async {
                    let merged: Value = daemon
                        .get(format!("{base}/apis/flotilla.work/v1/namespaces/{namespace}/{kind}?includeReplicas=true"))
                        .await?
                        .error_for_status()?
                        .json()?;
                    merged.get("items").and_then(Value::as_array).cloned().ok_or_else(|| eyre!("merged list has no items"))
                }
                .await;
                match fetched {
                    Ok(items) => {
                        if frozen_collection {
                            frozen_inventory.extend(items.iter().cloned());
                        }
                        if skill_collection {
                            skill_documents.extend(items.iter().cloned());
                        }
                        if retirement_collection {
                            match kind.as_str() {
                                "workflowtemplates" => retirement_templates.extend(items),
                                "projects" => retirement_projects.extend(items),
                                _ => retirement_designations.extend(items),
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("{label}: merged validation inventory: {error:#}");
                        retirement_inventory_failed |= retirement_collection;
                        frozen_inventory_failed |= frozen_collection;
                        failed = true;
                    }
                }
            }
        }
    }
    let retirement_inventory =
        (!retirement_inventory_failed).then_some((retirement_templates, retirement_projects, retirement_designations));
    // The environments the frozen vessels stand on, which the engine serves as a table.
    let mut environments = Vec::new();
    if !frozen_inventory_failed && frozen_inventory.iter().any(|document| document["kind"] == "Vessel") {
        match environment_rows(&daemon, base).await {
            Ok(read) => environments = read,
            Err(error) => {
                eprintln!("{base}/tables/{}: frozen validation inventory: {error:#}", frozen::ENVIRONMENT_TABLE);
                frozen_inventory_failed = true;
                failed = true;
            }
        }
    }
    failed |= semantic_gates(retirement_inventory, &frozen_inventory, &environments, frozen_inventory_failed, probes, &mut report).await?;
    for namespace in charter_namespaces {
        let response = daemon.get(format!("{base}/apis/flotilla.work/v1/namespaces/{namespace}/charterinputs")).await?;
        if !response.status().is_success() {
            eprintln!("{namespace}: bound charter inventory refused: {}", response.text());
            failed = true;
            continue;
        }
        let inputs: Vec<OperationalEntryFile> = response.json()?;
        for input in inputs {
            let result = parse_documents(Path::new(&input.path), &input.contents).and_then(|documents| {
                for document in documents {
                    validate_resource_document(&document)?;
                }
                Ok(())
            });
            if let Err(error) = result {
                eprintln!("{}: {error}", input.path);
                failed = true;
            }
        }
    }
    // Build the old-endpoint fallback lazily, once for all namespaces.
    let mut local_inventory = None;
    for (namespace, registered) in projects {
        let response = daemon.get(format!("{base}/apis/flotilla.work/v1/namespaces/{namespace}/operationalentries")).await?;
        let status = response.status();
        let (success, body) = if status.is_success() { (Some(response.json::<Value>()?), None) } else { (None, Some(response.text())) };
        let result = if let Some(document) = success {
            validate_ops_inventory(&serde_json::from_value(document)?)
        } else {
            let body = body.unwrap_or_default();
            let absent = ops_inventory_endpoint_absent(status, &body);
            match local_roots {
                // A peer's inventory can only be replaced by inspection on that host.
                None if absent => Err(eyre!("ops inventory endpoint not found on peer; run the candidate validation on that host")),
                None => Err(eyre!("{namespace}: cannot inspect operational entries: {body}")),
                Some(roots) => {
                    // The gate checks the candidate's selection and parsing rules, so on
                    // this host a refusal from the running daemon's inventory (which applies
                    // the previous generation's rules) is re-inspected by the candidate
                    // rather than blocking the fix for it. An absent endpoint never means
                    // an empty inventory either.
                    if !absent {
                        eprintln!("{namespace}: running daemon refused its ops inventory ({status}: {body}); inspecting this host's checkouts with the candidate");
                    }
                    async {
                        if local_inventory.is_none() {
                            local_inventory = Some(local_ops_inventory(roots).await);
                        }
                        let (inspector, paths) = local_inventory.as_ref().expect("initialized local inventory");
                        validate_project_ops(&registered, paths, inspector).await
                    }
                    .await
                }
            }
        };
        match result {
            Ok(0) => {}
            Ok(entries) => println!("validated {entries} operational entries in {namespace}"),
            Err(error) => {
                eprintln!("{namespace}: {error}");
                failed = true;
            }
        }
    }
    if failed {
        Err(eyre!("resource validation failed after checking {count} stored records"))
    } else {
        if let Some(catalog) = &catalog {
            validate_skill_documents(catalog, &skill_documents)?;
        }
        println!("validated {count} stored records");
        Ok(count)
    }
}

/// The workflow-retirement preview, when its inventory is whole, then the frozen-reference check
/// over `frozen_inventory`; whether either failed. Shared by the live and the stopped-store gates.
#[cfg(unix)]
async fn semantic_gates(
    retirement_inventory: Option<(Vec<Value>, Vec<Value>, Vec<Value>)>,
    frozen_inventory: &[Value],
    environments: &[frozen::FrozenEnvironment],
    frozen_inventory_failed: bool,
    probes: &ValidationOptions,
    report: &mut impl FnMut(&retirement::RetirementPreview) -> Result<()>,
) -> Result<bool> {
    let mut failed = false;
    let mut retired = std::collections::BTreeSet::new();
    let retirement_inventory_failed = retirement_inventory.is_none();
    if let Some((templates, projects, designations)) = retirement_inventory {
        match retirement::preview(&templates, &projects, &designations) {
            Ok(preview) => {
                retired.extend(preview.definitions.iter().map(|definition| {
                    (
                        definition["metadata"]["namespace"].as_str().unwrap_or("flotilla").to_string(),
                        definition["metadata"]["name"].as_str().unwrap_or("<unnamed>").to_string(),
                    )
                }));
                if let Err(error) = report(&preview) {
                    eprintln!("workflow retirement report: {error:#}");
                    failed = true;
                }
            }
            Err(error) => {
                eprintln!("workflow retirement preview: {error:#}");
                failed = true;
            }
        }
    }
    let image_cache = command_image_cache(Arc::new(ProcessCommandRunner));
    let mut frozen_report = frozen::check(
        frozen_inventory,
        environments,
        &retired,
        &frozen::CandidateProbes {
            options: probes,
            inventory: frozen_inventory,
            runner: Arc::new(ProcessCommandRunner),
            images: image_cache.as_ref(),
        },
    )
    .await?;
    frozen_report.inventory_complete &= !frozen_inventory_failed && !retirement_inventory_failed;
    println!("frozen-reference satisfiability: {}", serde_json::to_string(&frozen_report)?);
    for error in &frozen_report.failures {
        eprintln!("{error}");
    }
    for notice in &frozen_report.notices {
        eprintln!("notice: {notice}");
    }
    failed |= !frozen_report.failures.is_empty();
    Ok(failed)
}

/// Every environment the daemon's [`frozen::ENVIRONMENT_TABLE`] holds, at every home, read page
/// by page.
#[cfg(unix)]
async fn environment_rows(daemon: &Daemon, base: &str) -> Result<Vec<frozen::FrozenEnvironment>> {
    let mut environments = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut query = vec![("format", "jsonl"), ("limit", "10000")];
        if let Some(cursor) = &cursor {
            query.push(("cursor", cursor));
        }
        let request = daemon.client.get(format!("{base}/tables/{}/rows", frozen::ENVIRONMENT_TABLE)).query(&query);
        let reply = daemon.send(request).await?.error_for_status()?;
        cursor = None;
        for line in reply.text().lines().filter(|line| !line.trim().is_empty()) {
            let message: Value = serde_json::from_str(line).map_err(|error| eyre!("decode a table message: {error}"))?;
            match message["type"].as_str() {
                Some("rows") => {
                    for row in message["rows"].as_array().ok_or_else(|| eyre!("a rows message has no rows"))? {
                        environments.push(frozen::FrozenEnvironment::from_row(row).map_err(|error| eyre!(error))?);
                    }
                    cursor = message["cursor"].as_str().map(str::to_owned);
                }
                Some("resync") => return Err(eyre!("the table read was resynced: {}", message["reason"])),
                _ => {}
            }
        }
        if cursor.is_none() {
            return Ok(environments);
        }
    }
}

/// This host's checkouts under `roots`, inspected with the candidate's rules for the ops gate.
#[cfg(unix)]
async fn local_ops_inventory(roots: &[PathBuf]) -> (GitRepositoryInspector, BTreeMap<flotilla_resources::RepositoryKey, Vec<PathBuf>>) {
    let runner = Arc::new(ProcessCommandRunner);
    // Inspection only reads absolute repository paths. The checkout
    // strategy is required by the resolver but never creates worktrees.
    let vcs = FlotillaVcs::new(
        ExecutionEnvironmentPath::new("/"),
        runner.clone(),
        GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new("unused".into(), runner.clone()))),
    );
    let inspector = GitRepositoryInspector::new(runner, Arc::new(FixedVcsResolver(Arc::new(vcs))), VALIDATION_INSPECTION_HOST);
    let paths = inspect_validation_roots(roots, &inspector).await;
    (inspector, paths)
}

/// The pre-roll gate against a stopped daemon (cut-over B1): the engine store in the state
/// directory, as the candidate's first start reads it, checked as [`validate_daemon_with_options`]
/// checks a running daemon, which it answers through a daemon composed over a copy of the store
/// ([`StoppedStore`]). So the checks are the same: records decoded, the workflow-retirement
/// preview, the frozen-reference check over the environments the store holds, the skill catalog,
/// every registered Project's operational entries and the bound charter inputs of manifest roots.
///
/// A state directory with no store has nothing to check.
#[cfg(unix)]
pub(crate) async fn validate_store_with_options(
    config: &ConfigStore,
    local_roots: &[PathBuf],
    skill_catalog: Option<&Path>,
    probes: &ValidationOptions,
) -> Result<usize> {
    let Some(store) = StoppedStore::open(config, local_roots.to_vec()).await.map_err(|error| eyre!(error))? else {
        println!(
            "no stored records: {} is absent, so the first start begins empty",
            config.state_dir().as_path().join(ENGINE_STORE).display()
        );
        return Ok(0);
    };
    validate_daemon_with_options(store.socket(), Some(local_roots), skill_catalog, probes).await
}

#[cfg(unix)]
fn discovery_kind_namespaces(document: &Value) -> Result<Vec<(String, Vec<String>)>> {
    let kinds = document
        .get("kinds")
        .and_then(Value::as_array)
        .ok_or_else(|| eyre!("daemon kind discovery response has no kinds array"))?
        .iter()
        .map(|kind| kind.as_str().map(str::to_string).ok_or_else(|| eyre!("daemon kind discovery contains a non-string kind")))
        .collect::<Result<Vec<_>>>()?;
    let namespaces = document
        .get("namespaces")
        .and_then(Value::as_object)
        .ok_or_else(|| eyre!("daemon kind discovery response has no namespace inventory"))?;
    kinds
        .into_iter()
        .map(|kind| {
            let found = namespaces
                .get(&kind)
                .and_then(Value::as_array)
                .ok_or_else(|| eyre!("daemon kind discovery has no namespaces for {kind}"))?
                .iter()
                .map(|namespace| namespace.as_str().map(str::to_string).ok_or_else(|| eyre!("invalid namespace for {kind}")))
                .collect::<Result<Vec<_>>>()?;
            Ok((kind, found))
        })
        .collect::<Result<Vec<_>>>()
}

/// Whether a daemon lacks the operational-entries inventory endpoint. Previous
/// generations either have no route (404) or reject the kind as unknown (400),
/// and both fall back to candidate-side local inspection. Validating a peer
/// without local roots fails closed either way; on the daemon's own host the
/// candidate also re-inspects after any other inventory refusal.
///
/// Shim `ops-inventory-endpoint-absent`: the 400 match is coupled to older daemons' message for
/// an unregistered kind ("unknown resource kind '<kind>' (supported: ...)"). Retires when every
/// host serves the endpoint.
#[cfg(unix)]
fn ops_inventory_endpoint_absent(status: reqwest::StatusCode, body: &str) -> bool {
    status == reqwest::StatusCode::NOT_FOUND || (status == reqwest::StatusCode::BAD_REQUEST && body.contains("unknown resource kind"))
}

#[cfg(unix)]
fn validate_ops_files(files: &[OperationalEntryFile]) -> Result<usize> {
    let mut count = 0;
    let mut errors = Vec::new();
    for file in files {
        match parse_operational_entry(&file.contents) {
            Ok(Some(entry)) if entry.unknown_fields.is_empty() => count += 1,
            Ok(Some(entry)) => errors.extend(entry.unknown_fields.iter().map(|field| format!("{}: unknown field `{field}`", file.path))),
            Ok(None) => {}
            Err(error) => errors.push(format!("{}: {error}", file.path)),
        }
    }
    if errors.is_empty() {
        Ok(count)
    } else {
        Err(eyre!("operational entry validation refused:\n{}", errors.join("\n")))
    }
}

#[cfg(unix)]
async fn inspect_validation_roots(
    roots: &[PathBuf],
    inspector: &dyn RepositoryInspector,
) -> BTreeMap<flotilla_resources::RepositoryKey, Vec<PathBuf>> {
    let mut paths = BTreeMap::new();
    for root in roots {
        // A root without a derivable identity cannot back any ops member. Report
        // it and continue: a member that needed it still fails as unavailable.
        match inspector.inspect_path(root, None).await {
            Ok(inspection) => paths.entry(inspection.spec.key()).or_insert_with(Vec::new).push(root.clone()),
            Err(error) => eprintln!("{}: not identified for ops validation: {error}", root.display()),
        }
    }
    paths
}

#[cfg(unix)]
async fn validate_project_ops(
    projects: &[ResourceObject<Project>],
    paths: &BTreeMap<flotilla_resources::RepositoryKey, Vec<PathBuf>>,
    inspector: &dyn RepositoryInspector,
) -> Result<usize> {
    let reads = projects.iter().map(listed_read).collect::<Result<Vec<_>>>()?;
    validate_ops_inventory(&inspect_project_ops_entries(&reads, paths, inspector).await.map_err(|error| eyre!(error))?)
}

/// A listed Project with the provenance the daemon's read view annotated it with: another home's
/// copy carries its origin root and when it was read, this host's own copy neither.
#[cfg(unix)]
fn listed_read(project: &ResourceObject<Project>) -> Result<ReadResourceObject<Project>> {
    let annotations = &project.metadata.annotations;
    let provenance = match annotations.get(ORIGIN_ROOT_ANNOTATION) {
        None => ResourceProvenance::Local,
        Some(origin_root) => {
            let synced = annotations
                .get(LAST_SYNCED_AT_ANNOTATION)
                .ok_or_else(|| eyre!("Project/{}: replica copy has no `{LAST_SYNCED_AT_ANNOTATION}`", project.metadata.name))?;
            let last_synced_at = chrono::DateTime::parse_from_rfc3339(synced)
                .map_err(|error| eyre!("Project/{}: `{LAST_SYNCED_AT_ANNOTATION}`: {error}", project.metadata.name))?
                .with_timezone(&chrono::Utc);
            ResourceProvenance::Replica { origin_root: NodeId::new(origin_root.as_str()), last_synced_at }
        }
    };
    Ok(ReadResourceObject { object: project.clone(), provenance })
}

#[cfg(unix)]
fn validate_ops_inventory(inventory: &OperationalEntryInventory) -> Result<usize> {
    for unavailable in &inventory.unavailable {
        println!("{unavailable}; validated on the hosts that hold it");
    }
    validate_ops_files(&inventory.entries)
}

pub fn validate_path(path: &Path, skill_catalog: Option<&Path>) -> Result<()> {
    let catalog = skill_catalog.map(load_catalog).transpose()?;
    let mut skill_documents = Vec::new();
    let mut grant_documents = Vec::new();
    let mut files = Vec::new();
    collect_files(path, &mut files)?;
    if files.is_empty() {
        return Err(eyre!("no JSON or YAML resource documents found under {}", path.display()));
    }
    files.sort();
    let mut failed = false;
    for file in &files {
        let content = match std::fs::read_to_string(file) {
            Ok(content) => content,
            Err(error) => {
                eprintln!("{}: {error}", file.display());
                failed = true;
                continue;
            }
        };
        let documents = parse_documents(file, &content);
        match documents {
            Ok(documents) => {
                for (index, document) in documents.iter().enumerate() {
                    let label = format!("{}#{}", file.display(), index + 1);
                    if catalog.is_some() && matches!(document["kind"].as_str(), Some("Project" | "CrewDefaults" | "FleetDesignation")) {
                        skill_documents.push(document.clone());
                    }
                    match validate_resource_document(document) {
                        Ok(()) => {
                            if document["kind"].as_str() == Some("CredentialGrant") {
                                grant_documents.push(document.clone());
                            }
                            println!("{label}: valid");
                        }
                        Err(error) => {
                            eprintln!("{label}: {error}");
                            failed = true;
                        }
                    }
                }
            }
            Err(error) => {
                eprintln!("{}: {error}", file.display());
                failed = true;
            }
        }
    }
    if let Err(error) = validate_grant_documents(&grant_documents) {
        eprintln!("{error}");
        failed = true;
    }
    if failed {
        Err(eyre!("resource validation failed"))
    } else {
        if let Some(catalog) = &catalog {
            validate_skill_documents(catalog, &skill_documents)?;
        }
        Ok(())
    }
}

/// Validate potential co-selection, including future roles and multi-repository vessels.
/// Namespace boundaries remain independent, as they are at admission.
fn validate_grant_documents(documents: &[Value]) -> Result<()> {
    use std::collections::BTreeMap;

    use flotilla_resources::{validate_matching_grant_permissions, CredentialGrantSpec};

    let mut namespaces = BTreeMap::<String, Vec<(String, CredentialGrantSpec)>>::new();
    for document in documents {
        let namespace = document["metadata"]["namespace"].as_str().unwrap_or(DEFAULT_PROVISIONING_NAMESPACE).to_string();
        // Schema validation reports malformed documents separately. They must
        // not hide composition errors among the remaining valid grants.
        let Some(name) = document["metadata"]["name"].as_str() else { continue };
        let Ok(spec) = serde_json::from_value::<CredentialGrantSpec>(document["spec"].clone()) else { continue };
        namespaces.entry(namespace).or_default().push((name.to_string(), spec));
    }
    let mut errors = Vec::new();
    for (namespace, grants) in namespaces {
        for (index, (name, grant)) in grants.iter().enumerate() {
            for (other_name, other) in &grants[index + 1..] {
                if grant.selector.overlaps(&other.selector) {
                    if let Err(error) = validate_matching_grant_permissions([(name.as_str(), grant), (other_name.as_str(), other)]) {
                        errors.extend(error.lines().map(|message| format!("{namespace}: {message}")));
                    }
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(eyre!("credential grant validation refused:\n{}", errors.join("\n")))
    }
}

fn load_catalog(path: &Path) -> Result<Vec<flotilla_resources::SkillCatalogEntry>> {
    let catalog: Vec<flotilla_resources::SkillCatalogEntry> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let manifest = serde_json::from_str(&std::fs::read_to_string(path.with_file_name(".flotilla-sources.json"))?)?;
    flotilla_resources::crew_defaults::validate_catalog(&catalog, &manifest).map_err(|error| eyre!(error))?;
    Ok(catalog)
}

fn validate_skill_documents(catalog: &[flotilla_resources::SkillCatalogEntry], documents: &[Value]) -> Result<()> {
    use std::collections::BTreeMap;

    use flotilla_resources::{role_cascade::validate_cascade_skills, CrewDefaultsSpec, ProjectSpec};
    #[derive(Default)]
    struct SkillNamespace {
        defaults: BTreeMap<String, CrewDefaultsSpec>,
        projects: BTreeMap<String, ProjectSpec>,
        fleet: Option<String>,
    }
    let mut namespaces = BTreeMap::<String, SkillNamespace>::new();
    for document in documents {
        let namespace = document["metadata"]["namespace"].as_str().unwrap_or(DEFAULT_PROVISIONING_NAMESPACE).to_string();
        let data = namespaces.entry(namespace).or_default();
        let name = document["metadata"]["name"].as_str().ok_or_else(|| eyre!("cascade resource name missing"))?;
        match document["kind"].as_str() {
            Some("CrewDefaults") => {
                let spec = serde_json::from_value(document["spec"].clone())?;
                if data.defaults.get(name).is_some_and(|previous| previous != &spec) {
                    return Err(eyre!("conflicting CrewDefaults/{name} declarations"));
                }
                data.defaults.insert(name.into(), spec);
            }
            Some("Project") => {
                let spec = serde_json::from_value(document["spec"].clone())?;
                if data.projects.get(name).is_some_and(|previous| previous != &spec) {
                    return Err(eyre!("conflicting Project/{name} declarations"));
                }
                data.projects.insert(name.into(), spec);
            }
            Some("FleetDesignation") => {
                data.fleet = Some(serde_json::from_value::<flotilla_resources::FleetDesignationSpec>(document["spec"].clone())?.project);
            }
            _ => {}
        }
    }
    for (namespace, data) in namespaces {
        validate_cascade_skills(catalog, &data.projects, &data.defaults.into_iter().collect::<Vec<_>>(), data.fleet)
            .map_err(|error| eyre!("{namespace}: {error}"))?;
    }
    println!("validated crew skill declarations against the candidate catalog");
    Ok(())
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let file_type = std::fs::symlink_metadata(path)?.file_type();
    if file_type.is_file() {
        files.push(path.to_path_buf());
    } else if file_type.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let candidate = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                collect_files(&candidate, files)?;
            } else if file_type.is_file() && matches!(candidate.extension().and_then(|ext| ext.to_str()), Some("json" | "yaml" | "yml")) {
                files.push(candidate);
            }
        }
    } else {
        return Err(eyre!("resource path is not a regular file or directory: {}", path.display()));
    }
    Ok(())
}

fn parse_documents(path: &Path, content: &str) -> Result<Vec<Value>> {
    if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
        return Ok(vec![serde_json::from_str(content)?]);
    }
    let mut documents = Vec::new();
    for document in serde_yml::Deserializer::from_str(content) {
        let value = Value::deserialize(document)?;
        if !value.is_null() {
            documents.push(value);
        }
    }
    if documents.is_empty() {
        Err(eyre!("no resource documents"))
    } else {
        Ok(documents)
    }
}

/// Live-store records were written by the running generation, so the candidate
/// checks that it can read them (N→N+1), not that they meet current authoring rules.
#[cfg(unix)]
fn validate_stored_record(item: &Value) -> Result<(), ResourceError> {
    decode_stored_resource_document(item).map(drop)
}

#[cfg(all(test, unix))]
mod tests {
    // HTTP audit (#1512): inventory/resource validation speaks the owned daemon
    // API over a local Unix socket. The socket integration tests below exercise
    // its actual server; no external-service stand-in or recorded replay applies.
    use std::{path::Path, sync::Arc, time::Duration};

    use flotilla_config::ConfigStore;
    use flotilla_daemon::server::DaemonServer;
    use flotilla_discovery_testkit::fake_discovery;
    use flotilla_resources::{
        ConvoySpec, ConvoyStatus, InputMeta, ObjectMeta, Project, ProjectSpec, Resource, ResourceObject, ORIGIN_ROOT_ANNOTATION,
    };
    use flotilla_store::replica::LAST_SYNCED_AT_ANNOTATION;
    use flotilla_store::validate_resource_document;
    use flotilla_test_support::TestSocketDir;
    use serde_json::Value;

    use super::{
        collect_files, inspect_validation_roots, ops_inventory_endpoint_absent, parse_documents, validate_daemon, validate_grant_documents,
        validate_path, validate_project_ops, VALIDATION_INSPECTION_HOST,
    };

    /// Record `meta.name` in `namespace` as the daemon's resource API lists it.
    fn object<T: Resource>(namespace: &str, meta: &InputMeta, spec: &T::Spec) -> ResourceObject<T> {
        ResourceObject {
            metadata: ObjectMeta {
                name: meta.name.clone(),
                namespace: namespace.to_owned(),
                resource_version: "1".to_owned(),
                labels: meta.labels.clone(),
                annotations: meta.annotations.clone(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: Default::default(),
                merge: None,
            },
            spec: spec.clone(),
            status: T::initial_status(meta).expect("initial status"),
        }
    }

    // Owner ruling #2491: the actual offline manifest command catches the
    // mixed case across files, including a listed empty map, before admission.
    #[test]
    fn manifest_gate_refuses_mixed_grant_permissions() {
        let root = tempfile::tempdir().expect("manifest directory");
        let grant = |name: &str, namespace: &str, role: &str, listed: bool| {
            serde_json::json!({
                "apiVersion":"flotilla.work/v1", "kind":"CredentialGrant",
                "metadata":{"name":name,"namespace":namespace},
                "spec":{"selector":{"projects":["demo"],"roles":[role]},"credentials":["app"],
                    "permissions":if listed { serde_json::json!({"app":{}}) } else { serde_json::json!({}) }}
            })
        };
        let base = grant("base", "flotilla", "governor", false);
        let listed = grant("elevation", "flotilla", "governor", true);
        std::fs::write(root.path().join("base.json"), base.to_string()).expect("base");
        std::fs::write(root.path().join("listed.json"), listed.to_string()).expect("listed");
        assert!(validate_path(root.path(), None).is_err());
        let error = validate_grant_documents(&[base.clone(), listed.clone()]).expect_err("mixed policy refused").to_string();
        for name in ["base", "elevation", "app", "explicit"] {
            assert!(error.contains(name), "{error}");
        }
        // Disjoint roles do not co-select for one crew (admission also forbids
        // different grant sets across co-located roles); namespaces are independent.
        assert!(validate_grant_documents(&[base.clone(), grant("elevation", "flotilla", "coder", true)]).is_ok());
        assert!(validate_grant_documents(&[base.clone(), grant("elevation", "other", "governor", true)]).is_ok());
        // Homogeneous unlisted and explicit policy remains valid.
        assert!(validate_grant_documents(&[base, grant("second", "flotilla", "governor", false)]).is_ok());
        assert!(validate_grant_documents(&[listed, grant("second", "flotilla", "governor", true)]).is_ok());
    }

    // A malformed grant must not hide diagnostics for valid grants; every
    // conflicting pair and credential is reported in one manifest validation pass.
    #[test]
    fn manifest_gate_reports_all_conflicts_despite_malformed_documents() {
        let grant = |name: &str, credentials: &[&str], permissions: Value| {
            serde_json::json!({
                "apiVersion":"flotilla.work/v1", "kind":"CredentialGrant", "metadata":{"name":name},
                "spec":{"selector":{}, "credentials":credentials, "permissions":permissions}
            })
        };
        let documents = vec![
            serde_json::json!({"kind":"CredentialGrant", "metadata":{"name":"malformed"}, "spec":{"selector":{},"credentials":false}}),
            grant("base", &["app", "other"], serde_json::json!({})),
            grant("elevation", &["app", "other"], serde_json::json!({"app":{},"other":{}})),
            grant("second-base", &["extra"], serde_json::json!({})),
            grant("second-elevation", &["extra"], serde_json::json!({"extra":{}})),
        ];
        let error = validate_grant_documents(&documents).expect_err("all valid conflicts are reported").to_string();
        for credential in ["app", "other", "extra"] {
            assert!(error.contains(&format!("credential `{credential}`")), "{error}");
        }
        for grant in ["base", "elevation", "second-base", "second-elevation"] {
            assert!(error.contains(&format!("grant `{grant}`")), "{error}");
        }
        let root = tempfile::tempdir().expect("manifest directory");
        for (index, document) in documents.into_iter().enumerate() {
            std::fs::write(root.path().join(format!("{index}.json")), document.to_string()).expect("manifest");
        }
        assert!(validate_path(root.path(), None).is_err(), "malformed manifests still refuse the overall validation");
    }

    #[test]
    fn previous_generation_daemons_fall_back_to_local_ops_inspection() {
        // A previous-generation daemon rejects the new kind as unknown (live r445 behaviour):
        // the pre-roll check must inspect ops locally, not fail the install.
        let unknown = "invalid resource: unknown resource kind 'operationalentries' (supported: artifacts, convoys)";
        assert!(ops_inventory_endpoint_absent(reqwest::StatusCode::BAD_REQUEST, unknown));
        assert!(ops_inventory_endpoint_absent(reqwest::StatusCode::NOT_FOUND, ""));
        // Real refusals stay refusals.
        assert!(!ops_inventory_endpoint_absent(reqwest::StatusCode::BAD_REQUEST, "invalid namespace"));
        assert!(!ops_inventory_endpoint_absent(reqwest::StatusCode::UNPROCESSABLE_ENTITY, "unknown resource kind"));
        assert!(!ops_inventory_endpoint_absent(reqwest::StatusCode::INTERNAL_SERVER_ERROR, ""));
    }

    #[test]
    fn reports_the_nested_field_of_a_stale_manifest() {
        let yaml = "apiVersion: flotilla.work/v1\nkind: CredentialSpec\nmetadata:\n  name: lab\nspec:\n  consumer:\n    adapter: forgejo\n    server_url: https://forge.example\n    username: bot\n  source: {}\n  lifecycle: {}\n";
        let document = &parse_documents(Path::new("credential.yaml"), yaml).expect("parse yaml")[0];
        let error = validate_resource_document(document).expect_err("old Forgejo shape must fail");
        assert!(error.to_string().contains("spec.consumer"), "{error}");
        assert!(error.to_string().contains("forge_ref"), "{error}");
    }

    #[test]
    fn parses_multiple_yaml_documents() {
        let yaml = "kind: FulfilmentKind\n---\nkind: Forge\n";
        assert_eq!(parse_documents(Path::new("resources.yaml"), yaml).expect("parse yaml").len(), 2);
    }

    #[test]
    fn reports_an_unknown_field_in_embedded_status() {
        let mut status = serde_json::to_value(ConvoyStatus::default()).expect("encode convoy status");
        status["workflow_snapshot"] = serde_json::json!({"vessels": [{"name": "work", "crew": [], "retired_field": true}]});
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": "Convoy",
            "metadata": {"name": "sample"},
            "spec": serde_json::to_value(ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("default".to_string()).build()).expect("encode convoy spec"),
            "status": status
        });
        let error = validate_resource_document(&document).expect_err("unknown nested status field must fail");
        assert!(error.to_string().contains("status.workflow_snapshot.vessels[0]"), "{error}");
        assert!(error.to_string().contains("retired_field"), "{error}");
    }

    // Authoring rules added after a record was stored must not refuse the
    // candidate: #3420 requires an explicit forge-observation decision on new
    // Host conditions, while stored conditions decode through its default.
    #[test]
    fn stored_records_are_checked_for_decoding_not_authoring_rules() {
        use flotilla_resources::{api_version, ConditionValue, Host, HostCondition, HostStatus, Resource};
        let condition = HostCondition::builder()
            .condition_type("Example")
            .value(ConditionValue::False)
            .reason("Example")
            .message("stored by the previous generation")
            .observed_at(chrono::Utc::now())
            .blocks_forge_observation(false)
            .build();
        let mut status = serde_json::to_value(HostStatus { conditions: vec![condition], ..Default::default() }).unwrap();
        status["conditions"][0].as_object_mut().unwrap().remove("blocks_forge_observation");
        let document = serde_json::json!({
            "apiVersion": api_version(Host::API_PATHS),
            "kind": "Host",
            "metadata": {"name": "host"},
            "spec": {},
            "status": status,
        });
        assert!(validate_resource_document(&document).is_err(), "authoring still requires the decision");
        super::validate_stored_record(&document).expect("previous-generation Host record decodes");
    }

    // Process-boundary stand-in serves previous-generation raw records. The
    // candidate inspects every advertised store, and a retired field
    // (`legacy_message_receipts`) decodes and is dropped.
    #[tokio::test]
    async fn daemon_gate_reads_every_advertised_store() {
        use flotilla_resources::{TerminalSession, TerminalSessionSource, TerminalSessionSpec, TerminalSessionStatus};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::UnixListener,
        };
        rigging_tls::install_default_provider();
        for legacy in [false, true] {
            let record = object::<TerminalSession>(
                "flotilla",
                &InputMeta::builder().name("queue".into()).build(),
                &TerminalSessionSpec::builder()
                    .env_ref("env".into())
                    .role("tool".into())
                    .source(TerminalSessionSource::Tool { command: "true".into() })
                    .cwd("/workspace".into())
                    .pool("cleat".into())
                    .build(),
            );
            let mut document = serde_json::to_value(record.to_k8s_object()).unwrap();
            document["status"] = serde_json::to_value(TerminalSessionStatus::default()).unwrap();
            let mut old = document.clone();
            if legacy {
                old["status"]["legacy_message_receipts"] = serde_json::json!({"old-input":{"sender":null,"receiver":null}});
            }
            let socket_dir = TestSocketDir::new();
            let socket = socket_dir.socket_path("old-message-api.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let server = tokio::spawn(async move {
                for (path, body) in [
                    (
                        "/apis/flotilla.work/v1",
                        serde_json::json!({"kinds":["terminalsessions"], "namespaces":{"terminalsessions":["flotilla"]},"stores":["/observed"]}),
                    ),
                    (
                        "/observed/apis/flotilla.work/v1",
                        serde_json::json!({"kinds":["terminalsessions"], "namespaces":{"terminalsessions":["flotilla"]}}),
                    ),
                    (
                        "/apis/flotilla.work/v1/namespaces/flotilla/terminalsessions?replicaSources=true",
                        serde_json::json!({"items":[document]}),
                    ),
                    (
                        "/observed/apis/flotilla.work/v1/namespaces/flotilla/terminalsessions?replicaSources=true",
                        serde_json::json!({"items":[old]}),
                    ),
                ] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 1024];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        let read = stream.read(&mut buffer).await.unwrap();
                        assert!(read > 0);
                        request.extend_from_slice(&buffer[..read]);
                    }
                    assert!(String::from_utf8_lossy(&request).starts_with(&format!("GET {path} HTTP/1.1")));
                    let body = body.to_string();
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                }
            });
            assert_eq!(validate_daemon(&socket, None, None).await.expect("every store's records decode"), 2);
            server.await.unwrap();
        }
    }

    // A strict stand-in at the resource HTTP boundary checks GET-only merged
    // inventory wiring. Preview errors must not prevent subsequent ops checks.
    #[tokio::test]
    async fn retirement_inventory_wiring_and_errors_keep_ops_checks_running() {
        use flotilla_resources::{WorkflowTemplate, WorkflowTemplateSpec, MANAGED_BY_LABEL};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::UnixListener,
        };
        rigging_tls::install_default_provider();
        for mode in 0..6 {
            let project = object::<Project>(
                "flotilla",
                &InputMeta::builder().name("demo".into()).build(),
                &ProjectSpec::builder().display_name("Demo".into()).default_workflow_ref("orphan".into()).build(),
            );
            let project = serde_json::to_value(project.to_k8s_object()).expect("project document");
            let mut meta = InputMeta::builder().name("orphan".into()).build();
            meta.labels.insert(MANAGED_BY_LABEL.into(), "builtin".into());
            let template = object::<WorkflowTemplate>("flotilla", &meta, &WorkflowTemplateSpec::builder().build());
            let template = serde_json::to_value(template.to_k8s_object()).expect("template document");
            let socket_dir = TestSocketDir::new();
            let socket = socket_dir.socket_path("retirement.sock");
            let listener = UnixListener::bind(&socket).expect("stand-in socket");
            let server = tokio::spawn(async move {
                let mut requests = Vec::new();
                loop {
                    let (mut stream, _) = listener.accept().await.expect("accept request");
                    let mut request = Vec::new();
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        let mut buffer = [0; 1024];
                        let count = stream.read(&mut buffer).await.expect("request");
                        assert!(count > 0);
                        request.extend_from_slice(&buffer[..count]);
                    }
                    let request = String::from_utf8(request).expect("HTTP text");
                    let mut words = request.split_whitespace();
                    assert_eq!(words.next(), Some("GET"), "validation must never mutate the daemon");
                    let path = words.next().expect("request path").to_string();
                    requests.push(path.clone());
                    let mut status = "200 OK";
                    let body = if path == "/apis/flotilla.work/v1" {
                        let mut kinds = vec!["projects"];
                        let mut namespaces = serde_json::json!({"projects":["flotilla"]});
                        if mode != 0 {
                            kinds.push("workflowtemplates");
                            namespaces["workflowtemplates"] = serde_json::json!(["flotilla"]);
                        }
                        serde_json::json!({"kinds":kinds,"namespaces":namespaces,"stores":["/observed"]})
                    } else if path == "/observed/apis/flotilla.work/v1" {
                        serde_json::json!({"kinds":["workflowtemplates"],"namespaces":{"workflowtemplates":["flotilla"]}})
                    } else if path.starts_with("/observed/") {
                        assert!(path.ends_with("workflowtemplates?replicaSources=true"));
                        serde_json::json!({"items":[template.clone()]})
                    } else if path.ends_with("/projects?replicaSources=true") {
                        serde_json::json!({"items":[project.clone()]})
                    } else if path.ends_with("/projects?includeReplicas=true") {
                        serde_json::json!({"items": [if mode == 4 { serde_json::json!({"spec":false}) } else {project.clone()}]})
                    } else if path.ends_with("/workflowtemplates?replicaSources=true") {
                        // Raw provenance deliberately differs from the merged definition.
                        if mode == 5 {
                            status = "500 Internal Server Error";
                        }
                        serde_json::json!({"items":[]})
                    } else if path.ends_with("/workflowtemplates?includeReplicas=true") {
                        match mode {
                            2 => {
                                status = "500 Internal Server Error";
                                serde_json::json!({"error":"inventory refused"})
                            }
                            3 => serde_json::json!({}),
                            _ => serde_json::json!({"items":[template.clone()]}),
                        }
                    } else {
                        assert!(path.ends_with("/operationalentries"), "unexpected request {path}");
                        serde_json::json!({"entries":[],"unavailable":[]})
                    };
                    let body = body.to_string();
                    stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes())
                        .await.expect("response");
                    if path.ends_with("/operationalentries") {
                        return requests;
                    }
                }
            });
            let mut reports = Vec::new();
            let result = super::validate_daemon_with_preview(&socket, Some(&[]), None, &super::ValidationOptions::default(), |report| {
                reports.push(serde_json::to_value(report)?);
                Ok(())
            })
            .await;
            assert_eq!(result.is_err(), mode >= 2, "mode {mode}");
            let requests = tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .expect("preview failures must still reach ops")
                .expect("stand-in completed ops check");
            assert!(requests.last().expect("requests").ends_with("/operationalentries"));
            assert_eq!(
                requests.iter().filter(|p| p.contains("includeReplicas=true")).count(),
                if mode == 0 {
                    0
                } else if mode == 5 {
                    1
                } else {
                    2
                }
            );
            if mode >= 2 {
                assert!(reports.is_empty(), "an incomplete preview must never appear complete");
            }
            if mode <= 1 {
                assert_eq!(reports.len(), 1);
                assert_eq!(reports[0]["definitions"].as_array().expect("definitions").len(), usize::from(mode == 1));
                assert_eq!(reports[0]["references"].as_array().expect("references").len(), usize::from(mode == 1));
            }
        }
    }

    // `resource validate` decodes every home's copy through the replica-source list: another
    // home's Project, relayed to the served daemon, comes back with that home as its origin.
    #[tokio::test]
    async fn replica_source_list_serves_another_homes_definition() {
        rigging_tls::install_default_provider();
        let root = std::env::temp_dir().join(format!("flotilla-replica-sources-{}", uuid::Uuid::new_v4()));
        for (dir, machine) in [("config", "served-machine"), ("other", "other-machine")] {
            std::fs::create_dir_all(root.join(dir)).expect("create daemon directory");
            std::fs::write(root.join(dir).join("daemon.toml"), format!("machine_id = \"{machine}\"\n")).expect("write daemon identity");
        }
        let socket_dir = TestSocketDir::new();
        let socket = socket_dir.socket_path("daemon.sock");
        let config = Arc::new(ConfigStore::with_base(root.join("config")));
        let server = DaemonServer::new(vec![], config, fake_discovery(false), socket.clone(), Duration::from_secs(30))
            .await
            .expect("build in-process daemon server");
        let other = flotilla_core::in_process::InProcessDaemon::new(
            vec![],
            Arc::new(ConfigStore::with_base(root.join("other"))),
            fake_discovery(false),
            flotilla_protocol::HostName::new("other"),
        )
        .await;
        other
            .resource_reads()
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("theirs".to_string()).build(),
                ProjectSpec::builder().display_name("Theirs".to_string()).default_workflow_ref("default".to_string()).build(),
            )
            .await
            .expect("create Project on the other home");
        let served = server.daemon();
        let _link = flotilla_daemon_testkit::server::spawn_in_memory_request_topology(Arc::clone(&other), Arc::clone(&served))
            .await
            .expect("connect the other home");
        tokio::time::timeout(Duration::from_secs(5), async {
            while served.resource_reads().keyed::<Project>().get("flotilla", "theirs").await.is_err() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the other home's Project reaches the served daemon");
        let task = tokio::spawn(async move { server.run().await });
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let client = reqwest::Client::builder().unix_socket(socket.as_path()).build().expect("resource socket client");
        let listed = client
            .get("http://flotilla.local/apis/flotilla.work/v1/namespaces/flotilla/projects?replicaSources=true")
            .send()
            .await
            .expect("replica-source list");
        assert_eq!(listed.status(), reqwest::StatusCode::OK);
        let listed = listed.json::<Value>().await.expect("replica-source list document");
        let theirs = listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["metadata"]["name"] == "theirs")
            .expect("the other home's Project is listed");
        assert_eq!(theirs["metadata"]["annotations"][flotilla_store::replica::ORIGIN_ROOT_ANNOTATION], other.node_id().to_string());
        task.abort();
    }

    #[tokio::test]
    async fn validates_mixed_kinds_from_an_in_process_daemon() {
        rigging_tls::install_default_provider();
        let root = std::env::temp_dir().join(format!("flotilla-live-validate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("config")).expect("create daemon directory");
        std::fs::write(root.join("config/daemon.toml"), "machine_id = \"test-machine\"\n").expect("write daemon identity");
        let config = Arc::new(ConfigStore::with_base(root.join("config")));
        let socket_dir = TestSocketDir::new();
        let socket = socket_dir.socket_path("daemon.sock");
        let server = DaemonServer::new(vec![], config, fake_discovery(false), socket.clone(), Duration::from_secs(30))
            .await
            .expect("build in-process daemon server");
        // The ops inventory reads the engine's checkouts, as a composed daemon's does.
        flotilla_daemon_testkit::engine::engine(&server.daemon());
        let reads = server.daemon().resource_reads();
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("sample-project".to_string()).build(),
                ProjectSpec::builder().display_name("Sample".to_string()).default_workflow_ref("default".to_string()).build(),
            )
            .await
            .expect("create project");
        // Convoys are admitted on the engine, not written to the store; validation only reads them.
        flotilla_daemon_testkit::engine::admit_convoy(
            &server.daemon(),
            flotilla_engine_convoys_testkit::convoy(
                "flotilla",
                "sample-convoy",
                ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("default".to_string()).build(),
                flotilla_engine_convoys_testkit::single_agent("coder"),
            ),
        )
        .await;
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("ops-project".to_string()).build(),
                ProjectSpec::builder()
                    .display_name("Ops".to_string())
                    .default_workflow_ref("default".to_string())
                    .skills(std::collections::BTreeMap::from([("governor".to_string(), vec!["missing".to_string()])]))
                    .build(),
            )
            .await
            .expect("create ops project");
        // The engine holds definitions in the daemon's one namespace, so a replicated convoy that
        // names one is in that namespace too.
        reads
            .keyed::<flotilla_resources::WorkflowTemplate>()
            .apply(
                "flotilla",
                flotilla_store::kind_ports::ApplyMeta::of(&InputMeta::builder().name("default".into()).build()),
                flotilla_resources::WorkflowTemplateSpec::builder().build(),
            )
            .await
            .expect("satisfiable pending workflow");
        // Validation over another home's launch is not covered: the engine's convoys come from
        // their homes' records, and the testkit cannot yet seed another home's records at a daemon.
        let charter_dir = tempfile::tempdir().expect("local bound charter");
        let charter_file = charter_dir.path().join("policy.yaml");
        let charter_text =
            "apiVersion: flotilla.work/v1\nkind: FulfilmentKind\nmetadata:\n  name: candidate-kind\nspec:\n  host_ref: host\n  pool: default\n  realisation: host_direct\n";
        std::fs::write(&charter_file, charter_text).expect("charter document");
        server
            .daemon()
            .manifest_roots()
            .declare(
                "flotilla",
                "candidate-charter",
                flotilla_resources::manifest_roots::RootDeclaration {
                    host: server.daemon().local_host_id().expect("host identity").to_string(),
                    path: charter_dir.path().to_string_lossy().into_owned(),
                    source: "local".into(),
                    binding: Some(flotilla_resources::CharterSource::LocalDirectory {
                        directory: charter_dir.path().to_string_lossy().into_owned().into(),
                    }),
                    ops: false,
                },
            )
            .await
            .expect("bound root");
        let task = tokio::spawn(async move { server.run().await });
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let client = reqwest::Client::builder().unix_socket(socket.as_path()).build().expect("resource socket client");
        let inventory = client
            .get("http://flotilla.local/apis/flotilla.work/v1/namespaces/flotilla/operationalentries")
            .send()
            .await
            .expect("raw ops endpoint");
        assert_eq!(inventory.status(), reqwest::StatusCode::OK);
        assert_eq!(inventory.json::<serde_json::Value>().await.expect("inventory")["entries"], serde_json::json!([]));
        validate_daemon(&socket, Some(&[]), None).await.expect("validate primary store");
        // #2720: the candidate parses the current bound inputs, even before a
        // daemon applies them. A malformed new head must refuse the roll.
        let inputs = client
            .get("http://flotilla.local/apis/flotilla.work/v1/namespaces/flotilla/charterinputs")
            .send()
            .await
            .expect("charter inventory");
        assert_eq!(inputs.status(), reqwest::StatusCode::OK);
        let inputs: Vec<flotilla_charter::ops_entry::OperationalEntryFile> = inputs.json().await.expect("raw charter inputs");
        assert!(inputs.iter().any(|input| input.contents == charter_text));
        std::fs::write(&charter_file, "bad: [").expect("bad charter revision");
        assert!(validate_daemon(&socket, Some(&[]), None).await.is_err());
        std::fs::write(&charter_file, charter_text).expect("restore charter");

        // Intended: schema compatibility alone cannot admit a Project whose
        // skill declaration is absent from the candidate's supply catalog.
        let catalog = root.join(".flotilla-skill-catalog.json");
        std::fs::write(&catalog, serde_json::json!([{"source":"source", "repository":"owner/repo", "revision":"1".repeat(40), "name":"research", "path":"skills/research"}]).to_string()).expect("catalog");
        std::fs::write(root.join(".flotilla-sources.json"), serde_json::json!({"schema_version":5,"sources":[{"name":"source","repository":"https://github.com/owner/repo.git","revision":"1".repeat(40)}]}).to_string()).expect("source manifest");
        let error =
            validate_daemon(&socket, Some(&[]), Some(&catalog)).await.expect_err("pre-roll checks registered projects in every namespace");
        assert!(error.to_string().contains("ops") && error.to_string().contains("missing"), "{error}");
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("unavailable".to_string()).build(),
                ProjectSpec::builder()
                    .display_name("Unavailable".to_string())
                    .default_workflow_ref("default".to_string())
                    .repositories(vec![flotilla_resources::ProjectRepositorySpec {
                        charter_store: None,
                        repo: flotilla_resources::RepositoryKey("unavailable-ops".into()),
                        alias: None,
                        roles: std::collections::BTreeSet::from([flotilla_resources::ProjectRepositoryRole::Ops]),
                        subpath: None,
                        subpaths: Vec::new(),
                        default_branch: None,
                    }])
                    .build(),
            )
            .await
            .expect("create unavailable project");
        let reported = client
            .get("http://flotilla.local/apis/flotilla.work/v1/namespaces/flotilla/operationalentries")
            .send()
            .await
            .expect("missing-source endpoint");
        assert_eq!(reported.status(), reqwest::StatusCode::OK);
        let reported = reported.json::<serde_json::Value>().await.expect("inventory");
        assert_eq!(reported["entries"], serde_json::json!([]));
        assert!(reported["unavailable"][0].as_str().expect("unavailable member").contains("unavailable-ops"), "{reported}");
        // This host's daemon refuses to load a source it holds no checkout of, so
        // the source is validated on the hosts that do, not refused here.
        validate_daemon(&socket, Some(&[]), None).await.expect("a source without a local checkout is reported, not refused");
        task.abort();
        std::fs::remove_dir_all(root).expect("remove daemon directory");
    }

    #[tokio::test]
    async fn candidate_reads_ops_entries_from_a_detached_checkout_with_ambiguous_remotes() {
        use std::sync::Arc;

        use flotilla_core::repository_inspection::GitRepositoryInspector;
        use flotilla_paths::path_context::ExecutionEnvironmentPath;
        use flotilla_provider_runtime::ProcessCommandRunner;
        use flotilla_resources::{ProjectRepositoryRole, ProjectRepositorySpec, RepositorySpec};
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FixedVcsResolver;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        let tmp_guard = tempfile::tempdir().expect("temporary ops repository");
        let tmp = tmp_guard.path().to_path_buf();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git").args(args).current_dir(tmp.as_path()).status().expect("fixture git").success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["remote", "add", "github", "https://github.com/example/ops"]);
        git(&["remote", "add", "lab", "https://forge.example.test/lab/ops"]);
        std::fs::write(
            tmp.as_path().join("governor.md"),
            "---\nkind: ensure\nrole: governor\n---\nworkflow: govern\nunknown_option: true\n",
        )
        .expect("ops entry");
        git(&["add", "."]);
        git(&["commit", "-m", "fixture"]);
        git(&["checkout", "--detach"]);
        // The daemon loads committed entries only; working-tree drafts are not inputs.
        std::fs::write(
            tmp.as_path().join("draft.md"),
            "---\nkind: ensure\nrole: governor\n---\nworkflow: govern\ndraft_only_field: true\n",
        )
        .expect("untracked draft");
        std::fs::write(
            tmp.as_path().join("governor.md"),
            "---\nkind: ensure\nrole: governor\n---\nworkflow: govern\nuncommitted_edit: true\n",
        )
        .expect("uncommitted edit");
        let spec = RepositorySpec::remote("https://github.com/example/ops").expect("repository");
        let project = object::<Project>(
            "flotilla",
            &InputMeta::builder()
                .name("demo".to_string())
                .annotations(std::collections::BTreeMap::from([(
                    flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION.into(),
                    spec.key().to_string(),
                )]))
                .build(),
            &ProjectSpec::builder()
                .display_name("Demo".to_string())
                .default_workflow_ref("govern".to_string())
                .repositories(vec![ProjectRepositorySpec {
                    charter_store: None,
                    repo: spec.key(),
                    alias: Some("ops".into()),
                    roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Ops]),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        );
        let runner = Arc::new(ProcessCommandRunner);
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new(tmp.as_path()),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new("unused".into(), runner.clone()))),
        );
        let inspector = GitRepositoryInspector::new(runner, Arc::new(FixedVcsResolver(Arc::new(vcs))), VALIDATION_INSPECTION_HOST);
        // Issue #2484: selection comes from host-local Checkout facts keyed by
        // established identity, even when fresh remote inspection is ambiguous.
        let paths = std::collections::BTreeMap::from([(spec.key(), vec![tmp.clone()])]);
        let error = validate_project_ops(std::slice::from_ref(&project), &paths, &inspector)
            .await
            .expect_err("candidate parses the selected checkout's entries");
        assert!(error.to_string().contains("unknown_option"), "{error}");
        assert!(!error.to_string().contains("draft_only_field"), "untracked files are not validated: {error}");
        assert!(!error.to_string().contains("uncommitted_edit"), "uncommitted edits are not validated: {error}");
    }

    #[tokio::test]
    async fn candidate_checks_registered_ops_entries_and_fails_on_unknown_fields() {
        rigging_tls::install_default_provider();
        use std::sync::Arc;

        use flotilla_core::repository_inspection::GitRepositoryInspector;
        use flotilla_paths::path_context::ExecutionEnvironmentPath;
        use flotilla_provider_runtime::ProcessCommandRunner;
        use flotilla_resources::{ProjectRepositoryRole, ProjectRepositorySpec, RepositorySpec};
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FixedVcsResolver;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        let tmp_guard = tempfile::tempdir().expect("temporary ops repository");
        let tmp = tmp_guard.path().to_path_buf();
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["remote", "add", "origin", "https://github.com/example/ops"],
        ] {
            assert!(std::process::Command::new("git").args(args).current_dir(tmp.as_path()).status().expect("fixture git").success());
        }
        std::fs::write(
            tmp.as_path().join("governor.md"),
            "---\nkind: ensure\nrole: governor\n---\nworkflow: govern\nunknown_option: true\n",
        )
        .expect("invalid ops entry");
        assert!(std::process::Command::new("git").args(["add", "."]).current_dir(tmp.as_path()).status().expect("stage fixture").success());
        assert!(std::process::Command::new("git")
            .args(["commit", "-m", "fixture"])
            .current_dir(tmp.as_path())
            .status()
            .expect("commit fixture")
            .success());
        let spec = RepositorySpec::remote("https://github.com/example/ops").expect("repository");
        let project = object::<Project>(
            "flotilla",
            &InputMeta::builder()
                .name("demo".to_string())
                .annotations(std::collections::BTreeMap::from([(
                    flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION.into(),
                    spec.key().to_string(),
                )]))
                .build(),
            &ProjectSpec::builder()
                .display_name("Demo".to_string())
                .default_workflow_ref("govern".to_string())
                .repositories(vec![ProjectRepositorySpec {
                    charter_store: None,
                    repo: spec.key(),
                    alias: Some("ops".into()),
                    roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Ops]),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        );
        let runner = Arc::new(ProcessCommandRunner);
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new(tmp.as_path()),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new("unused".into(), runner.clone()))),
        );
        let inspector = GitRepositoryInspector::new(runner, Arc::new(FixedVcsResolver(Arc::new(vcs))), VALIDATION_INSPECTION_HOST);
        // Bootstrap location comes from local roots, never replicated metadata.
        let paths = inspect_validation_roots(std::slice::from_ref(&tmp), &inspector).await;
        let error = validate_project_ops(std::slice::from_ref(&project), &paths, &inspector)
            .await
            .expect_err("candidate rejects unknown ops field");
        assert!(error.to_string().contains("governor.md"));
        assert!(error.to_string().contains("unknown_option"));
        // Another home's Project, as the read view lists it: this host never materializes its
        // ops entries, so its checkout here is not this host's gate.
        let mut elsewhere = project.clone();
        elsewhere.metadata.annotations.insert(ORIGIN_ROOT_ANNOTATION.into(), "home".into());
        elsewhere.metadata.annotations.insert(LAST_SYNCED_AT_ANNOTATION.into(), flotilla_resources::clock::now().to_rfc3339());
        let validated = validate_project_ops(&[elsewhere], &paths, &inspector).await.expect("validated at the project's home");
        assert_eq!(validated, 0);
        // Exercise the actual candidate path against a previous-generation API,
        // including continued checking when a peer cannot provide local roots.
        use std::sync::atomic::{AtomicUsize, Ordering};

        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::UnixListener,
        };
        let socket_dir = TestSocketDir::new();
        let socket = socket_dir.socket_path("old-api.sock");
        let listener = UnixListener::bind(&socket).expect("old daemon socket");
        let document = serde_json::to_value(project.to_k8s_object()).expect("project API record");
        let endpoint_reads = Arc::new(AtomicUsize::new(0));
        let reads = endpoint_reads.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("accept validator");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut bytes = [0; 1024];
                    let count = stream.read(&mut bytes).await.expect("request bytes");
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&bytes[..count]);
                }
                let request = String::from_utf8(request).expect("HTTP request");
                let path = request.split_whitespace().nth(1).expect("request path").split('?').next().expect("path");
                let (status, body) = if path == "/apis/flotilla.work/v1" {
                    ("200 OK", serde_json::json!({"kinds":["projects"], "namespaces":{"projects":["flotilla","other"]}}))
                } else if path.ends_with("/projects") {
                    let mut project = document.clone();
                    if path.contains("/other/") {
                        project["metadata"]["namespace"] = serde_json::json!("other");
                    }
                    ("200 OK", serde_json::json!({"items":[project]}))
                } else {
                    assert!(path.ends_with("/operationalentries"), "{path}");
                    reads.fetch_add(1, Ordering::SeqCst);
                    ("404 Not Found", serde_json::json!({"error":"unknown endpoint"}))
                };
                let body = body.to_string();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .expect("old API response");
            }
        });
        let error =
            validate_daemon(&socket, Some(std::slice::from_ref(&tmp)), None).await.expect_err("candidate fallback parses invalid ops");
        assert!(error.to_string().contains("resource validation failed"));
        assert_eq!(endpoint_reads.load(Ordering::SeqCst), 2, "both namespaces inspected by the candidate");
        endpoint_reads.store(0, Ordering::SeqCst);
        let _ = validate_daemon(&socket, None, None).await.expect_err("a peer without inventory must fail closed");
        assert_eq!(endpoint_reads.load(Ordering::SeqCst), 2, "a missing root must not skip the remaining namespace");
        server.abort();

        let mut unavailable = project.clone();
        unavailable.metadata.annotations.clear();
        // This host's daemon cannot load a source it has no checkout of; the
        // hosts holding a checkout validate it at their own install.
        let validated = validate_project_ops(&[unavailable], &std::collections::BTreeMap::new(), &inspector)
            .await
            .expect("a source without a local checkout is reported, not refused");
        assert_eq!(validated, 0);
        let worktree_guard = tempfile::tempdir().expect("worktree directory");
        let mut worktrees = Vec::new();
        for name in ["convoy-a", "convoy-b"] {
            let worktree = worktree_guard.path().join(name);
            assert!(std::process::Command::new("git")
                .args(["worktree", "add", "-b", &format!("convoy/{name}")])
                .arg(&worktree)
                .current_dir(&tmp)
                .status()
                .expect("convoy worktree")
                .success());
            worktrees.push(worktree);
        }
        let mut worktrees_only = project.clone();
        worktrees_only.metadata.annotations.clear();
        let worktree_paths = inspect_validation_roots(&worktrees, &inspector).await;
        let validated = validate_project_ops(&[worktrees_only], &worktree_paths, &inspector)
            .await
            .expect("a host holding only convoy worktrees reports the source unavailable");
        assert_eq!(validated, 0);
        let duplicate_guard = tempfile::tempdir().expect("duplicate checkout directory");
        let duplicate = duplicate_guard.path().to_path_buf();
        assert!(std::process::Command::new("git")
            .args(["clone", "--local"])
            .arg(&tmp)
            .arg(&duplicate)
            .status()
            .expect("duplicate main checkout")
            .success());
        assert!(std::process::Command::new("git")
            .args(["remote", "set-url", "origin", "https://github.com/example/ops"])
            .current_dir(&duplicate)
            .status()
            .expect("same repository identity")
            .success());
        let paths = inspect_validation_roots(&[tmp.clone(), duplicate.clone()], &inspector).await;
        let error = validate_project_ops(&[project], &paths, &inspector).await.expect_err("ambiguous main checkouts fail the gate");
        assert!(error.to_string().contains("no unambiguous main checkout"), "{error}");
    }

    #[tokio::test]
    async fn on_host_candidate_reinspects_after_a_daemon_inventory_refusal() {
        // This HTTP client must work when the test runs in its own process.
        rigging_tls::install_default_provider();
        use std::collections::BTreeSet;

        use flotilla_resources::{ProjectRepositoryRole, ProjectRepositorySpec, RepositoryKey};
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::UnixListener,
        };
        // A previous-generation daemon refuses its inventory under rules the
        // candidate fixes (#2579): on the daemon's own host the candidate's
        // inspection decides; validating a peer without local roots fails closed.
        let project = object::<Project>(
            "flotilla",
            &InputMeta::builder().name("demo".to_string()).build(),
            &ProjectSpec::builder()
                .display_name("Demo".to_string())
                .default_workflow_ref("default".to_string())
                .repositories(vec![ProjectRepositorySpec {
                    charter_store: None,
                    repo: RepositoryKey("ops-elsewhere".into()),
                    alias: None,
                    roles: BTreeSet::from([ProjectRepositoryRole::Ops]),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        );
        let document = serde_json::to_value(project.to_k8s_object()).expect("project API record");
        let socket_dir = TestSocketDir::new();
        let socket = socket_dir.socket_path("refusing.sock");
        let listener = UnixListener::bind(&socket).expect("refusing daemon socket");
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("accept validator");
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut bytes = [0; 1024];
                    let count = stream.read(&mut bytes).await.expect("request bytes");
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&bytes[..count]);
                }
                let request = String::from_utf8(request).expect("HTTP request");
                let path = request.split_whitespace().nth(1).expect("request path").split('?').next().expect("path").to_string();
                let (status, body) = if path == "/apis/flotilla.work/v1" {
                    ("200 OK", serde_json::json!({"kinds":["projects"], "namespaces":{"projects":["flotilla"]}}))
                } else if path.ends_with("/projects") {
                    ("200 OK", serde_json::json!({"items":[document.clone()]}))
                } else {
                    assert!(path.ends_with("/operationalentries"), "{path}");
                    (
                        "422 Unprocessable Entity",
                        serde_json::json!({"message":"Project/demo: ops member ops-elsewhere has no unambiguous main checkout"}),
                    )
                };
                let body = body.to_string();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .expect("refusal response");
            }
        });
        validate_daemon(&socket, Some(&[]), None).await.expect("the candidate reports the source unavailable on this host");
        let error = validate_daemon(&socket, None, None).await.expect_err("a peer's refusal stands without local roots");
        assert!(error.to_string().contains("resource validation failed"), "{error}");
        server.abort();
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinked_directories() {
        let root = std::env::temp_dir().join(format!("flotilla-validate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).expect("create test directory");
        let manifest = root.join("resource.yaml");
        std::fs::write(&manifest, "kind: FulfilmentKind\n").expect("write manifest");
        std::os::unix::fs::symlink(&root, root.join("loop")).expect("create directory symlink");

        let mut files = Vec::new();
        collect_files(&root, &mut files).expect("collect files");
        assert_eq!(files, vec![manifest]);

        std::fs::remove_dir_all(&root).expect("remove test directory");
    }
    #[test]
    fn pre_roll_refuses_multiple_defaults_in_one_namespace() {
        // Intended: the offline pre-roll gate enforces admission's singleton.
        let first = serde_json::json!({"kind":"CrewDefaults", "metadata":{"name":"one", "namespace":"fleet"}, "spec":{}});
        let second = serde_json::json!({"kind":"CrewDefaults", "metadata":{"name":"two", "namespace":"fleet"}, "spec":{}});
        assert!(super::validate_skill_documents(&[], &[first, second])
            .expect_err("ambiguous fleet defaults")
            .to_string()
            .contains("at most one CrewDefaults"));
    }

    // A second declaration cannot hide a missing skill in the same resource.
    #[test]
    fn pre_roll_refuses_conflicting_duplicates_instead_of_shadowing_them() {
        let invalid = serde_json::json!({"kind":"Project", "metadata":{"name":"child"}, "spec":{"display_name":"Child", "skills":{"coder":["missing"]}}});
        let valid = serde_json::json!({"kind":"Project", "metadata":{"name":"child"}, "spec":{"display_name":"Child"}});
        assert!(super::validate_skill_documents(&[], &[invalid, valid])
            .expect_err("conflicting declarations")
            .to_string()
            .contains("conflicting Project/child"));
    }

    #[test]
    fn pre_roll_resolves_all_projects_with_their_namespace_defaults() {
        // Intended: a valid project cannot mask another project's missing import;
        // defaults in one namespace never apply to a project in another.
        let catalog = vec![flotilla_resources::SkillCatalogEntry::builder()
            .source("source".into())
            .repository("owner/repo".into())
            .revision("1".repeat(40))
            .name("research".into())
            .path("skills/research".into())
            .build()];
        let defaults = serde_json::json!({"kind":"CrewDefaults", "metadata":{"name":"fleet", "namespace":"first"}, "spec":{"skills":{"coder":["research"]}}});
        let good = serde_json::json!({"kind":"Project", "metadata":{"name":"good", "namespace":"first"}, "spec":{"display_name":"good","default_workflow_ref":"work"}});
        let bad = serde_json::json!({"kind":"Project", "metadata":{"name":"bad", "namespace":"second"}, "spec":{"display_name":"bad","default_workflow_ref":"work", "skills":{"coder":["missing"]}}});
        assert!(super::validate_skill_documents(&catalog, &[defaults.clone(), good.clone()]).is_ok());
        let error = super::validate_skill_documents(&catalog, &[defaults, good, bad]).expect_err("every registered project is checked");
        assert!(error.to_string().contains("second") && error.to_string().contains("missing"));
    }
}

#[cfg(all(test, unix))]
mod frozen_reference_regression {
    use flotilla_resources::{ConvoySpec, ConvoyStatus};
    use flotilla_test_support::TestSocketDir;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };

    // #2901/#2875: a schema-valid admitted governor with frozen skill pins must
    // refuse when the candidate cannot resolve/authorize its skill supply.
    // The true resource HTTP boundary is injected; records use the real decoder.
    #[tokio::test]
    async fn candidate_refuses_schema_valid_unresolvable_governor_pin() {
        rigging_tls::install_default_provider();
        let mut status = serde_json::to_value(ConvoyStatus::default()).expect("status");
        status["phase"] = serde_json::json!("Active");
        status["workflow_snapshot"] = serde_json::json!({"vessels":[{"name":"work","crew":[{
            "role":"governor", "selector":{"capability":"cli.agent"},
            "skills":{"selected":[{"source":"sdlc", "repository":"owner/skills", "revision":"1111111111111111111111111111111111111111", "name":"research", "path":"skills/research"}],"provenance":[]}
        }]}]});
        let document = serde_json::json!({"apiVersion":"flotilla.work/v1", "kind":"Convoy",
            "metadata":{"name":"governor","namespace":"fleet","resourceVersion":"1","creationTimestamp":"2026-10-07T00:00:00Z"},
            "spec":ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("single-agent".into()).build(), "status":status});
        super::validate_resource_document(&document).expect("previous decode-only gate accepts this pin");
        let directory = TestSocketDir::new();
        let socket = directory.socket_path("frozen.sock");
        let listener = UnixListener::bind(&socket).expect("stand-in socket");
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let mut bytes = [0; 1024];
                    let count = stream.read(&mut bytes).await.expect("read");
                    assert!(count > 0);
                    request.extend_from_slice(&bytes[..count]);
                }
                let request = String::from_utf8(request).expect("HTTP text");
                let mut words = request.split_whitespace();
                assert_eq!(words.next(), Some("GET"));
                let path = words.next().expect("path");
                let body = if path == "/apis/flotilla.work/v1" {
                    serde_json::json!({"kinds":["convoys"],"namespaces":{"convoys":["fleet"]}})
                } else {
                    assert!(path.starts_with("/apis/flotilla.work/v1/namespaces/fleet/convoys?"));
                    serde_json::json!({"items":[document.clone()]})
                }
                .to_string();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .expect("response");
            }
        });
        let result = super::validate_daemon(&socket, Some(&[]), None).await;
        server.abort();
        assert!(result.is_err(), "a schema-valid frozen skill pin without resolvable candidate supply must refuse");
    }
}

#[cfg(all(test, unix))]
mod busy_daemon_retry {
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use flotilla_resources::ResourceError;
    use flotilla_test_support::TestSocketDir;
    use serde_json::{json, Value};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
        task::JoinHandle,
    };

    const BUSY_INTERACTIVE: &str = "resource store busy: interactive request deadline exceeded";

    fn busy_read() -> (&'static str, Value) {
        ("500 Internal Server Error", json!({"message": ResourceError::STORE_BUSY_READ_DEADLINE_MESSAGE}))
    }

    fn discovery() -> (&'static str, Value) {
        ("200 OK", json!({"kinds":["terminalsessions"],"namespaces":{"terminalsessions":["flotilla"]}}))
    }

    fn empty_list() -> (&'static str, Value) {
        ("200 OK", json!({"items":[]}))
    }

    // Stand-in for the previous generation's resource HTTP boundary: it answers each
    // request with the next scripted reply, checking the path, and keeps accepting
    // afterwards so an unexpected extra request fails the assertion on the count.
    fn serve(socket: &std::path::Path, script: Vec<(&'static str, (&'static str, Value))>) -> (JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
        let listener = UnixListener::bind(socket).expect("stand-in socket");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let task = tokio::spawn(async move {
            let mut script = script.into_iter();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut request = Vec::new();
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let mut buffer = [0u8; 4096];
                    let read = stream.read(&mut buffer).await.expect("request");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let request = String::from_utf8_lossy(&request).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or_default().split('?').next().unwrap_or_default().to_string();
                let served = {
                    let mut log = log.lock().expect("request log");
                    log.push(path.clone());
                    log.len()
                };
                let (status, body) = match script.next() {
                    Some((expected, reply)) => {
                        assert_eq!(path, expected, "request {served} out of order");
                        reply
                    }
                    None => ("599 Unscripted", json!({"message": format!("unscripted request {path}")})),
                };
                // An array is a stream of table messages, one JSON line each.
                let (content_type, body) = match body {
                    Value::Array(lines) => ("application/x-ndjson", lines.iter().map(|line| format!("{line}\n")).collect::<String>()),
                    body => ("application/json", body.to_string()),
                };
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        (task, requests)
    }

    // Pre-roll on kiwi (2026-11-19): a previous-generation daemon whose store is briefly
    // busy refuses reads with "resource store busy". Validation waits that out on every
    // request it makes, the first and the later ones, and then validates as usual.
    #[tokio::test]
    async fn a_briefly_busy_daemon_is_retried_until_it_answers() {
        rigging_tls::install_default_provider();
        let directory = TestSocketDir::new();
        let socket = directory.socket_path("busy.sock");
        let list = "/apis/flotilla.work/v1/namespaces/flotilla/terminalsessions";
        let (server, requests) = serve(
            &socket,
            vec![
                ("/apis/flotilla.work/v1", busy_read()),
                ("/apis/flotilla.work/v1", busy_read()),
                ("/apis/flotilla.work/v1", discovery()),
                (list, ("500 Internal Server Error", json!({"code":"command_error","message":BUSY_INTERACTIVE}))),
                (list, empty_list()),
            ],
        );
        let result = super::validate_daemon(&socket, None, None).await;
        server.abort();
        assert_eq!(result.expect("validation waits out the busy refusals"), 0);
        assert_eq!(requests.lock().unwrap().len(), 5);
    }

    // The roll gate (#5086): a candidate that no longer serves clones, environments, checkouts
    // and image builds as resources validates a previous-generation daemon that still lists
    // them, records the candidate cannot decode, without asking for them. The environments its
    // frozen vessels stand on are read from the engine's `environment` table instead, page by
    // page; a table it cannot read fails the gate.
    #[tokio::test]
    async fn a_daemon_still_serving_the_retired_kinds_validates() {
        use flotilla_resources::{api_version, ObjectMeta, Resource, ResourceObject, Vessel, VesselSpec, VesselStatus};
        rigging_tls::install_default_provider();
        let directory = TestSocketDir::new();
        let retired = ["clones", "environments", "checkouts", "imagebuilds"];
        let kinds = retired.iter().copied().chain(["vessels"]).collect::<Vec<_>>();
        let namespaces = kinds.iter().map(|kind| (kind.to_string(), json!(["flotilla"]))).collect::<serde_json::Map<_, _>>();
        let discovery = ("200 OK", json!({"kinds": kinds, "namespaces": namespaces}));
        let vessel = ResourceObject::<Vessel> {
            metadata: ObjectMeta {
                name: "vessel".into(),
                namespace: "flotilla".into(),
                resource_version: "1".into(),
                labels: Default::default(),
                annotations: Default::default(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: Default::default(),
                merge: None,
            },
            spec: VesselSpec {
                convoy_ref: "convoy".into(),
                vessel_name: "work".into(),
                fulfilment_kind_ref: "contained".into(),
                adopted_checkout_refs: Default::default(),
            },
            status: Some(VesselStatus { environment_ref: Some("environment".into()), ..Default::default() }),
        };
        let mut vessel = serde_json::to_value(vessel.to_k8s_object()).expect("vessel document");
        vessel["apiVersion"] = json!(api_version(Vessel::API_PATHS));
        let vessels = ("200 OK", json!({"items": [vessel]}));
        let environment = json!({"resource.home": "kiwi", "resource.name": "environment", "recipe": {"repo_default_dir": "/work"}});
        let first_page = ("200 OK", json!([{"type": "table"}, {"type": "rows", "rows": [environment], "cursor": "next"}]));
        let last_page = ("200 OK", json!([{"type": "rows", "rows": [], "cursor": null}, {"type": "synced"}]));
        let list = "/apis/flotilla.work/v1/namespaces/flotilla/vessels";
        let rows = "/tables/environment/rows";
        let socket = directory.socket_path("previous.sock");
        let (server, requests) = serve(
            &socket,
            vec![
                ("/apis/flotilla.work/v1", discovery.clone()),
                (list, vessels.clone()),
                (list, vessels.clone()),
                (rows, first_page),
                (rows, last_page),
            ],
        );
        let result = super::validate_daemon(&socket, None, None).await;
        server.abort();
        assert_eq!(result.expect("the retired kinds are skipped"), 1, "only the vessel is a stored record the candidate reads");
        let requests = requests.lock().unwrap().clone();
        assert!(requests.iter().all(|path| retired.iter().all(|kind| !path.ends_with(kind))), "{requests:?}");

        let socket = directory.socket_path("tableless.sock");
        let refused = ("404 Not Found", json!({"code": "not_found", "message": "no table environment"}));
        let (server, _) =
            serve(&socket, vec![("/apis/flotilla.work/v1", discovery), (list, vessels.clone()), (list, vessels), (rows, refused)]);
        let result = super::validate_daemon(&socket, None, None).await;
        server.abort();
        assert!(result.is_err(), "the frozen vessels' environments are not known");
    }

    // A store that stays busy past the retry budget fails with the daemon's own message.
    #[tokio::test]
    async fn a_daemon_busy_past_the_budget_fails_with_its_message() {
        rigging_tls::install_default_provider();
        let directory = TestSocketDir::new();
        let socket = directory.socket_path("busy.sock");
        let (server, requests) = serve(&socket, (0..20).map(|_| ("/apis/flotilla.work/v1", busy_read())).collect());
        // Delays of 250 ms then 500 ms: the third attempt would pass the 600 ms budget.
        let options = super::ValidationOptions { busy_retry: Duration::from_millis(600), ..Default::default() };
        let result = super::validate_daemon_with_options(&socket, None, None, &options).await;
        server.abort();
        let error = format!("{:#}", result.expect_err("a persistently busy daemon fails validation"));
        assert!(error.contains(ResourceError::STORE_BUSY_READ_DEADLINE_MESSAGE), "{error}");
        assert_eq!(requests.lock().unwrap().len(), 2);
    }

    // Any other refusal fails at once, as before: one request, no retry.
    #[tokio::test]
    async fn any_other_daemon_refusal_is_not_retried() {
        rigging_tls::install_default_provider();
        let directory = TestSocketDir::new();
        let socket = directory.socket_path("broken.sock");
        let (server, requests) = serve(
            &socket,
            vec![("/apis/flotilla.work/v1", ("500 Internal Server Error", json!({"message":"database disk image is malformed"})))],
        );
        let result = super::validate_daemon(&socket, None, None).await;
        server.abort();
        let error = format!("{:#}", result.expect_err("the refusal fails validation"));
        assert!(error.contains("database disk image is malformed"), "{error}");
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    // Behaviour (cut-over B1): the pre-roll check passes a healthy fleet-shaped store and refuses
    // a broken record the same way whether the daemon is running (`--from-daemon`) or stopped
    // (`--from-store`), because a stopped store is opened by the daemon the candidate composes
    // and read through the same resource API.
    #[tokio::test(start_paused = true)]
    async fn a_running_and_a_stopped_engine_store_are_validated_alike_through_the_cli() {
        use clap::Parser;
        use flotilla_cli::cli::args::{Cli, SubCommand};
        use flotilla_daemon_testkit::daemon::TestDaemon;
        use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
        use flotilla_resources::{Convoy, ConvoyPhase, CrewDefaults, CrewDefaultsSpec};

        rigging_tls::install_default_provider();
        let skills = tempfile::tempdir().expect("skills directory");
        std::fs::write(skills.path().join("catalog.json"), "[]").expect("catalog");
        std::fs::write(skills.path().join(".flotilla-sources.json"), r#"{"sources":[]}"#).expect("sources");
        let catalog = skills.path().join("catalog.json");
        let validate = |dir: &std::path::Path, from: &'static str| {
            let catalog = catalog.clone();
            let dir = dir.to_path_buf();
            async move {
                let mut cli = Cli::try_parse_from([
                    "flotilla",
                    "--config-dir",
                    dir.to_str().expect("utf-8 path"),
                    "--state-dir",
                    dir.to_str().expect("utf-8 path"),
                    "resource",
                    "validate",
                    from,
                    "--skill-catalog",
                    catalog.to_str().expect("utf-8 path"),
                ])
                .expect("the validate command parses");
                let Some(SubCommand::Resource { command }) = cli.command.take() else { panic!("a resource command") };
                crate::cli::run_resource_command(&cli, command, flotilla_protocol::output::OutputFormat::Human).await
            }
        };

        let daemon = TestDaemon::builder().start().await;
        let name = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        daemon
            .wait::<Convoy>("Landed", |convoy| {
                convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
            })
            .await;
        let dir = daemon.config_dir();
        let socket = flotilla_paths::path_policy::daemon_socket_path(&dir);
        std::fs::create_dir_all(socket.parent().expect("a socket directory")).expect("socket directory");
        let serving = daemon.serve_socket(&socket);
        validate(&dir, "--from-daemon").await.expect("the running daemon's healthy store validates");
        drop(serving);
        let stopped = daemon.stop().await;
        validate(&dir, "--from-store").await.expect("the stopped healthy store validates");

        // A crew-skill default naming a skill the candidate's catalog does not hold.
        let daemon = stopped.start().await;
        let skills = std::collections::BTreeMap::from([("*".to_owned(), vec!["missing-skill".to_owned()])]);
        daemon.apply::<CrewDefaults>("broken", CrewDefaultsSpec::builder().skills(skills).build()).await;
        let serving = daemon.serve_socket(&socket);
        let running = validate(&dir, "--from-daemon").await.expect_err("the running daemon's broken record is refused");
        drop(serving);
        let _stopped = daemon.stop().await;
        let offline = validate(&dir, "--from-store").await.expect_err("the stopped broken record is refused");
        for error in [format!("{running:#}"), format!("{offline:#}")] {
            assert!(error.contains("missing-skill"), "{error}");
        }
    }
}
