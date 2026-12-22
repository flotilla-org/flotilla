//! Candidate-side validation of durable admission pins. Transport only supplies
//! an inventory; the checker and probe ports do not depend on a running fleet.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use color_eyre::{eyre::eyre, Result};
use flotilla_environment::environment::LocalImageCache;
#[cfg(test)]
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
#[cfg(test)]
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_provisioning::stored::environment::{CloudSandboxRecipe, DockerImage, DockerRecipe, HostDirectRecipe};
use flotilla_resources::{
    pinned_workflow_ref, Convoy, ConvoyPhase, CredentialSpec, CredentialSpecSpec, InputDefinition, K8sResourceObject, PlacedImageIdentity,
    Resource, ResourceObject, SkillCatalogEntry, Vessel, WorkflowTemplateSpec, IMAGE_DIGESTS_CAPABILITY,
};
use serde::Serialize;
use serde_json::Value;

/// The table the engine serves its environments from, which the resource API no longer lists (#5086).
pub(super) const ENVIRONMENT_TABLE: &str = "environment";

/// An environment as the check reads it, from a row of the daemon's [`ENVIRONMENT_TABLE`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FrozenEnvironment {
    pub name: String,
    /// A Docker environment's image, pinned or built at launch; none for an environment that runs
    /// no Docker image (host-direct, or a cloud sandbox).
    pub docker: Option<DockerImage>,
}

impl FrozenEnvironment {
    /// The environment a row of [`ENVIRONMENT_TABLE`] describes, by its name and its provider's
    /// recipe. A recipe no provider declares is refused, never read as one with no image.
    pub fn from_row(row: &Value) -> Result<Self, String> {
        let name = row["resource.name"].as_str().ok_or("environment row has no resource.name")?.to_owned();
        let recipe = &row["recipe"];
        let docker = if let Ok(recipe) = serde_json::from_value::<DockerRecipe>(recipe.clone()) {
            Some(recipe.image)
        } else if serde_json::from_value::<CloudSandboxRecipe>(recipe.clone()).is_ok()
            || serde_json::from_value::<HostDirectRecipe>(recipe.clone()).is_ok()
        {
            None
        } else {
            return Err(format!("environment {name}: its recipe is no provider's: {recipe}"));
        };
        Ok(Self { name, docker })
    }
}

/// A reason is required; accidental empty/boolean annotations never waive a gate.
/// Operators set this through `resource apply` on the Convoy metadata. It records
/// their commitment to abandon and freshly admit this generation after the roll.
pub(super) const READMISSION_ANNOTATION: &str = "flotilla.work/pre-roll-re-admission";

pub(super) trait Probes {
    async fn skills(
        &self,
        selected: &BTreeMap<String, Vec<SkillCatalogEntry>>,
        credentials: &BTreeMap<String, CredentialSpecSpec>,
    ) -> Result<Vec<String>, String>;
    async fn image(&self, reference: &str) -> Result<(), String>;
    /// Whether this host's own image store holds the image with this ID. Evidence only for a
    /// vessel whose Environment is on this host.
    async fn held_on_this_host(&self, image_id: &str) -> bool;
}

/// How long this host's container engine has to answer an image inspection.
const ENGINE_ANSWER_LIMIT: Duration = Duration::from_secs(15);

/// How long a registry has to answer for one manifest.
const REGISTRY_ANSWER_LIMIT: Duration = Duration::from_secs(60);

/// One validation run's probes: what one convoy's check learns, the next reuses.
pub(super) struct CandidateProbes<'a> {
    options: &'a super::ValidationOptions,
    inventory: &'a [Value],
    runner: Arc<dyn CommandRunner>,
    images: &'a dyn LocalImageCache,
    skills: tokio::sync::OnceCell<SkillSupply>,
    /// Set once the engine lets an inspection run out its limit: it is not asked again, so a
    /// stopped engine costs the run one limit rather than one per image.
    engine_silent: AtomicBool,
}

/// The run's fetched skill sources, and the directory that holds them until the run ends.
struct SkillSupply {
    trees: flotilla_daemon::SkillTrees,
    _cache: tempfile::TempDir,
}

impl<'a> CandidateProbes<'a> {
    pub(super) fn new(
        options: &'a super::ValidationOptions,
        inventory: &'a [Value],
        runner: Arc<dyn CommandRunner>,
        images: &'a dyn LocalImageCache,
    ) -> Self {
        Self { options, inventory, runner, images, skills: tokio::sync::OnceCell::new(), engine_silent: AtomicBool::new(false) }
    }

    async fn skill_trees(&self) -> Result<&flotilla_daemon::SkillTrees, String> {
        let supply = self
            .skills
            .get_or_try_init(|| async {
                // A fresh private directory per run (0700, removed on drop): a fixed name under the
                // shared temporary directory could be pre-created by another user, whose Git config
                // there would then run as the operator.
                let cache = tempfile::Builder::new()
                    .prefix("flotilla-skill-probe-")
                    .tempdir()
                    .map_err(|error| format!("create the skill probe's object cache: {error}"))?;
                let trees = flotilla_daemon::SkillTrees::new(
                    Arc::new(flotilla_vcs::vcs::FlotillaVcs::object_cache(Arc::clone(&self.runner))),
                    cache.path().join("objects"),
                );
                Ok::<_, String>(SkillSupply { trees, _cache: cache })
            })
            .await?;
        Ok(&supply.trees)
    }

    /// The image this host's engine holds under `reference`. An engine that refuses, or does not
    /// answer, holds nothing known here.
    async fn inspect_here(&self, reference: &str) -> Option<PlacedImageIdentity> {
        if self.engine_silent.load(Ordering::Relaxed) {
            return None;
        }
        match tokio::time::timeout(ENGINE_ANSWER_LIMIT, self.images.inspect_reference(reference)).await {
            Ok(inspected) => inspected.ok().flatten(),
            Err(_) => {
                self.engine_silent.store(true, Ordering::Relaxed);
                eprintln!(
                    "notice: this host's container engine did not answer within {}s; its images are treated as not known here",
                    ENGINE_ANSWER_LIMIT.as_secs()
                );
                None
            }
        }
    }

    async fn registry_available(&self, reference: &str) -> Result<(), String> {
        tokio::time::timeout(REGISTRY_ANSWER_LIMIT, self.images.registry_available(reference))
            .await
            .unwrap_or_else(|_| Err(format!("no answer within {}s", REGISTRY_ANSWER_LIMIT.as_secs())))
    }
}

impl Probes for CandidateProbes<'_> {
    /// Each crew is fetched and checked as at launch, on this host, with the
    /// operator's token files; crews of one vessel at different revisions of
    /// one source are permitted and returned as notices.
    async fn skills(
        &self,
        selected: &BTreeMap<String, Vec<SkillCatalogEntry>>,
        credentials: &BTreeMap<String, CredentialSpecSpec>,
    ) -> Result<Vec<String>, String> {
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let source = self.options.sources.as_deref().ok_or("frozen skills require --skill-sources (candidate supply directory)")?;
        let trees = self.skill_trees().await?;
        flotilla_daemon::validate_frozen_vessel_skills(trees, source, selected, credentials, &self.options.credential_tokens).await
    }

    async fn held_on_this_host(&self, image_id: &str) -> bool {
        self.inspect_here(image_id).await.is_some_and(|image| image.local_image_id == image_id)
    }

    async fn image(&self, reference: &str) -> Result<(), String> {
        // This fleet-wide probe accepts evidence from any named cache. Placement
        // separately checks the exact host/provider-instance identity.
        let digest = reference.rsplit_once('@').map_or(reference, |(_, digest)| digest);
        for host in self.inventory.iter().filter(|document| document["kind"] == "Host") {
            let inventory = host.pointer(&format!("/status/capabilities/{IMAGE_DIGESTS_CAPABILITY}"));
            if inventory
                .and_then(|value| serde_json::from_value::<flotilla_resources::LocalImageInventories>(value.clone()).ok())
                .is_some_and(|inventory| inventory.0.values().any(|held| held.contains(reference) || held.contains(digest)))
                // Shim `local-image-inventory-list`: old host-only evidence can establish
                // fleet-wide existence, but never a specific cache.
                || inventory.and_then(Value::as_array).is_some_and(|held| held.iter().any(|value| value == reference || value == digest))
            {
                return Ok(());
            }
        }
        // Composed images are referenced by their build's digest directly; an
        // exact registry manifest is checked below. Retired ADR 0053 stage
        // builds carry no availability evidence.
        let mut registries = BTreeSet::new();
        if reference.contains('@') && flotilla_resources::is_image_digest(digest) {
            registries.insert(reference.to_string());
        }
        let mut errors = Vec::new();
        for registry in registries {
            // A location alone is not evidence. Probe with the operator host's
            // configured Docker registry credentials, without building/pulling.
            match self.registry_available(&registry).await {
                Ok(_) => return Ok(()),
                Err(error) => errors.push(format!("registry manifest {registry}: {error}")),
            }
        }
        // Exact identities use the host observations checked above, then exact
        // registry manifests. Local Docker inspection below is only a legacy
        // tag fallback: it cannot prove availability on another fleet host.
        if !errors.is_empty() {
            return Err(format!("image {reference} absent from host digest inventories; {}", errors.join("; ")));
        }
        if !flotilla_resources::is_image_digest(reference) && !reference.contains('@') {
            if self.inspect_here(reference).await.is_some() {
                return Ok(());
            }
            return self
                .registry_available(reference)
                .await
                .map_err(|error| format!("image {reference} unavailable locally and in the registry: {error}"));
        }
        Err(format!("image {reference} is absent from host digest inventories and has no exact registry reference"))
    }
}

#[derive(Debug, Default, Serialize)]
pub(super) struct CategoryCount {
    checked: usize,
    unsatisfied: usize,
    waived: usize,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Report {
    pub inventory_complete: bool,
    live_convoys: usize,
    re_admission: usize,
    skills: CategoryCount,
    workflow: CategoryCount,
    images: CategoryCount,
    grants: CategoryCount,
    pub failures: Vec<String>,
    pub waivers: Vec<String>,
    /// Satisfiable but worth the operator's attention; never a failure.
    pub notices: Vec<String>,
    validated_elsewhere: Vec<String>,
}

#[derive(Clone, Copy)]
enum Category {
    Skills,
    Workflow,
    Images,
    Grants,
}

impl std::fmt::Display for Category {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Skills => "skills",
            Self::Workflow => "workflow",
            Self::Images => "images",
            Self::Grants => "grants",
        })
    }
}

impl Report {
    fn record(&mut self, category: Category, convoy: &str, reference: &str, result: Result<(), String>, waiver: Option<&str>) {
        let count = match category {
            Category::Skills => &mut self.skills,
            Category::Workflow => &mut self.workflow,
            Category::Images => &mut self.images,
            Category::Grants => &mut self.grants,
        };
        count.checked += 1;
        if let Err(error) = result {
            count.unsatisfied += 1;
            let message = format!("Convoy/{convoy} {category} {reference}: {error}");
            if let Some(reason) = waiver {
                count.waived += 1;
                self.waivers.push(format!("{message}; re-admission: {reason}"));
            } else {
                self.failures.push(message);
            }
        }
    }
}

fn decode<T: Resource>(document: &Value) -> Result<ResourceObject<T>> {
    Ok(ResourceObject::from_k8s_object(serde_json::from_value::<K8sResourceObject<T>>(document.clone())?)?)
}

// Routing/diagnostics only: typed metadata requires a namespace and has no
// default. Keep absent metadata visibly invalid rather than inventing a scope.
fn namespace(document: &Value) -> &str {
    document["metadata"]["namespace"].as_str().unwrap_or("<missing namespace>")
}

fn name(document: &Value) -> &str {
    document["metadata"]["name"].as_str().unwrap_or("<unnamed>")
}

pub(super) async fn check(
    inventory: &[Value],
    environments: &[FrozenEnvironment],
    retired: &BTreeSet<(String, String)>,
    probes: &impl Probes,
) -> Result<Report> {
    let mut report = Report { inventory_complete: true, ..Report::default() };
    for document in inventory.iter().filter(|document| document["kind"] == "Convoy") {
        let convoy = decode::<Convoy>(document).map_err(|error| eyre!("Convoy/{}/{}: {error:#}", namespace(document), name(document)))?;
        if convoy.status.as_ref().is_some_and(|status| status.phase.is_terminal()) {
            continue;
        }
        report.live_convoys += 1;
        let ns = &convoy.metadata.namespace;
        let identity = format!("{ns}/{}", convoy.metadata.name);
        let waiver = convoy.metadata.annotations.get(READMISSION_ANNOTATION).map(String::as_str).filter(|reason| !reason.trim().is_empty());
        report.re_admission += usize::from(waiver.is_some());
        let credentials = inventory
            .iter()
            .filter(|document| document["kind"] == "CredentialSpec" && namespace(document) == ns)
            .map(|document| decode::<CredentialSpec>(document).map(|object| (object.metadata.name, object.spec)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let workflow_ref = pinned_workflow_ref(&convoy);
        if retired.contains(&(ns.clone(), workflow_ref.to_string())) {
            report.record(Category::Workflow, &identity, workflow_ref, Err("candidate startup will tombstone this builtin".into()), waiver);
        }
        let snapshot = convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref());
        if let Some(snapshot) = snapshot {
            let spec = WorkflowTemplateSpec::builder()
                .inputs(convoy.spec.inputs.keys().map(|name| InputDefinition { name: name.clone(), description: None }).collect())
                .vessels(snapshot.vessels.clone())
                .turn_delivery(snapshot.turn_delivery.clone())
                .stall_nudges(snapshot.stall_nudges.clone())
                .maybe_exit(snapshot.exit.clone())
                .maybe_supervision(snapshot.supervision.clone())
                .build();
            report.record(
                Category::Workflow,
                &identity,
                workflow_ref,
                flotilla_resources::validate(&spec).map_err(|errors| format!("snapshot is not executable: {errors:?}")),
                waiver,
            );
            for vessel in &snapshot.vessels {
                let granted = vessel
                    .credential_refs
                    .iter()
                    .chain(vessel.credential_scopes.keys())
                    .chain(vessel.credential_permissions.keys())
                    .collect::<BTreeSet<_>>();
                for credential in granted {
                    report.record(
                        Category::Grants,
                        &identity,
                        &format!("{}/{}", vessel.name, credential),
                        credentials
                            .contains_key(credential)
                            .then_some(())
                            .ok_or_else(|| "frozen credential grant has no declared CredentialSpec".into()),
                        waiver,
                    );
                }
                let crews = vessel
                    .crew
                    .iter()
                    .filter(|crew| !crew.skills.selected.is_empty())
                    .map(|crew| (crew.role.clone(), crew.skills.selected.clone()))
                    .collect::<BTreeMap<_, _>>();
                if !crews.is_empty() {
                    let refs = crews
                        .iter()
                        .flat_map(|(crew, selected)| {
                            selected.iter().map(move |entry| format!("{crew}/{}:{}@{}", entry.source, entry.path, entry.revision))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let result = probes.skills(&crews, &credentials).await.map(|notices| {
                        report.notices.extend(notices.into_iter().map(|notice| format!("Convoy/{identity} {}: {notice}", vessel.name)));
                    });
                    report.record(Category::Skills, &identity, &format!("{} [{refs}]", vessel.name), result, waiver);
                }
            }
        } else if convoy.status.as_ref().is_some_and(|status| status.phase != ConvoyPhase::Pending) {
            report.record(
                Category::Workflow,
                &identity,
                workflow_ref,
                Err("live admitted convoy has no frozen workflow snapshot".into()),
                waiver,
            );
        } else {
            // Pending admissions still depend on a live definition. They have
            // no snapshot yet, so confirm the candidate can admit the workflow.
            let canonical = flotilla_resources::current_builtin_workflow_name(workflow_ref);
            let template = inventory
                .iter()
                .find(|document| document["kind"] == "WorkflowTemplate" && namespace(document) == ns && name(document) == workflow_ref)
                .or_else(|| {
                    inventory
                        .iter()
                        .find(|document| document["kind"] == "WorkflowTemplate" && namespace(document) == ns && name(document) == canonical)
                });
            let result = template.ok_or_else(|| "pending workflow definition is unavailable".to_string()).and_then(|template| {
                let spec: WorkflowTemplateSpec = serde_json::from_value(template["spec"].clone()).map_err(|error| error.to_string())?;
                flotilla_resources::validate(&spec).map_err(|errors| format!("workflow is not executable: {errors:?}"))
            });
            report.record(Category::Workflow, &identity, workflow_ref, result, waiver);
        }
        // ADR 0062: the retired `flotilla.work/frozen-image-layers` annotation
        // is ignored; vessels record their composed identity and digest.
        for vessel in inventory.iter().filter(|document| {
            document["kind"] == "Vessel" && namespace(document) == ns && document["spec"]["convoy_ref"] == convoy.metadata.name
        }) {
            let vessel = match decode::<Vessel>(vessel) {
                Ok(vessel) => vessel,
                Err(error) => {
                    // Decode failures are inventory failures, never semantic waivers.
                    report.inventory_complete = false;
                    report.failures.push(format!("Convoy/{identity} Vessel/{ns}/{}: cannot decode frozen vessel: {error:#}", name(vessel)));
                    continue;
                }
            };
            let Some(status) = &vessel.status else {
                continue;
            };
            // Environment records are host-local. A present Environment remains
            // subject to every existing check, even if a stale placement disagrees.
            let environment_is_local = status
                .environment_ref
                .as_ref()
                .is_some_and(|reference| environments.iter().any(|environment| environment.name == *reference));
            if !environment_is_local {
                if let Some(host) = remote_placement_host(inventory, &convoy, &vessel) {
                    report.validated_elsewhere.push(format!(
                        "Convoy/{identity} images Vessel/{ns}/{}: validated on the host that holds it ({host})",
                        vessel.metadata.name
                    ));
                    continue;
                }
            }
            if let Some(environment_ref) = &status.environment_ref {
                let environment = environments.iter().find(|environment| environment.name == *environment_ref);
                if let Some(environment) = environment {
                    // A composed image's build is an engine demand, not a document:
                    // the vessel's launch records the identity it realised.
                    if let Some(docker) = &environment.docker {
                        if let Some(local) = &status.local_image_id {
                            // The Environment is this host's, so its image store is evidence.
                            // A vessel's derived image is untagged, and a store generation
                            // that listed only tagged images never published it.
                            let result = if probes.held_on_this_host(local).await {
                                Ok(())
                            } else {
                                check_identity(probes, local, status.registry_digest.as_deref()).await
                            };
                            report.record(Category::Images, &identity, status.registry_digest.as_deref().unwrap_or(local), result, waiver);
                        } else if let Some(registry) = &status.registry_digest {
                            report.record(Category::Images, &identity, registry, probes.image(registry).await, waiver);
                        } else if let DockerImage::Pinned { reference } = docker {
                            report.record(Category::Images, &identity, reference, probes.image(reference).await, waiver);
                        }
                        // A composed image with no launch identity has not been
                        // realised: the engine builds it at launch, so no frozen
                        // reference exists to check.
                    }
                } else {
                    report.record(
                        Category::Images,
                        &identity,
                        environment_ref,
                        Err("vessel references a frozen Environment that is missing from the inventory".into()),
                        waiver,
                    );
                }
            // No environment_ref is distinct from an unresolved reference:
            // retained landing vessels can still carry a placed image identity.
            } else if let Some(local) = &status.local_image_id {
                report.record(
                    Category::Images,
                    &identity,
                    status.registry_digest.as_deref().unwrap_or(local),
                    check_identity(probes, local, status.registry_digest.as_deref()).await,
                    waiver,
                );
            } else if let Some(registry) = &status.registry_digest {
                report.record(Category::Images, &identity, registry, probes.image(registry).await, waiver);
            }
        }
    }
    Ok(report)
}

// Placement, not the Vessel's authoring root, identifies the execution host:
// an admitting daemon may author an intent projected into a remote actuator.
// flotilla-resources' registry::read_object_value owns the merged read-view
// invariant: it strips authored origin annotations and supplies replica provenance
// itself (the key is defined by replica::ORIGIN_ROOT_ANNOTATION in that crate).
// Missing evidence never turns a refusal into a skip.
fn remote_placement_host(inventory: &[Value], convoy: &ResourceObject<Convoy>, vessel: &ResourceObject<Vessel>) -> Option<String> {
    let host = vessel
        .status
        .as_ref()
        .and_then(|status| status.placement_decision.as_ref())
        .map(|decision| decision.target_host.reference.clone())
        .or_else(|| {
            flotilla_resources::vessel_placement_pin(convoy, &vessel.spec.vessel_name).map(|pin| pin.decision.target_host.reference)
        })
        .or_else(|| {
            convoy
                .status
                .as_ref()
                .and_then(|status| status.placement_decision.as_ref())
                .map(|decision| decision.target_host.reference.clone())
        })?;
    inventory
        .iter()
        .find(|document| document["kind"] == "Host" && namespace(document) == convoy.metadata.namespace && name(document) == host.as_str())
        .filter(|document| document["metadata"]["annotations"]["flotilla.work/origin-root"].as_str().is_some_and(|root| !root.is_empty()))
        .map(|_| host.to_string())
}

async fn check_identity(probes: &impl Probes, local: &str, registry: Option<&str>) -> Result<(), String> {
    match probes.image(local).await {
        Ok(()) => Ok(()),
        Err(local_error) => match registry {
            Some(registry) => probes.image(registry).await.map_err(|error| format!("{local_error}; {error}")),
            None => Err(local_error),
        },
    }
}

pub(crate) fn load_tokens(path: Option<&Path>) -> Result<BTreeMap<String, PathBuf>> {
    use std::io::Read;
    const MAX_TOKEN_MAP_BYTES: u64 = 1024 * 1024;
    let Some(path) = path else { return Ok(BTreeMap::new()) };
    let file = std::fs::File::open(path).map_err(|error| eyre!("read probe token map {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_TOKEN_MAP_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| eyre!("read probe token map {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_TOKEN_MAP_BYTES {
        return Err(eyre!("probe token map {} exceeds the 1 MiB limit", path.display()));
    }
    serde_json::from_slice(&bytes).map_err(|error| eyre!("decode probe token map {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use flotilla_resources::{
        ConvoySpec, ConvoyStatus, CrewSource, CrewSpec, ObjectMeta, ResolvedSkills, Resource, VesselRequirement, WorkflowSnapshot,
    };

    use super::*;

    /// The Docker environment `name` running `image`, read from its row of the environment table.
    fn docker_environment(name: &str, image: DockerImage) -> FrozenEnvironment {
        let recipe = DockerRecipe {
            image,
            declared_adapters: Default::default(),
            required_adapters: Default::default(),
            pull_policy: Default::default(),
            mounts: Vec::new(),
            env: Default::default(),
        };
        let row = serde_json::json!({"resource.home": "host-b", "resource.name": name, "recipe": recipe});
        FrozenEnvironment::from_row(&row).expect("a Docker environment's row")
    }

    // Each provider's recipe reads as its environment: a Docker one by its image, the others as
    // running none; a recipe no provider declares is refused rather than read as imageless.
    #[test]
    fn environment_rows_read_each_providers_recipe() {
        let pinned = docker_environment("pinned", DockerImage::Pinned { reference: "tag".into() });
        assert_eq!(pinned, FrozenEnvironment { name: "pinned".into(), docker: Some(DockerImage::Pinned { reference: "tag".into() }) });
        let direct = serde_json::json!({"resource.name": "direct", "recipe": {"repo_default_dir": "/work"}});
        assert_eq!(FrozenEnvironment::from_row(&direct).expect("host-direct"), FrozenEnvironment { name: "direct".into(), docker: None });
        let cloud = serde_json::json!({"resource.name": "cloud", "recipe": {
            "image": {"Pinned": {"reference": "registry/image@sha256:digest"}},
            "size": {"cpus": 2, "memory_bytes": 1, "disk_bytes": 1}, "lifetime_cap_seconds": null, "env": {}, "probe_needs": []
        }});
        assert_eq!(FrozenEnvironment::from_row(&cloud).expect("cloud sandbox"), FrozenEnvironment { name: "cloud".into(), docker: None });
        let unknown = serde_json::json!({"resource.name": "odd", "recipe": {"something": "else"}});
        assert!(FrozenEnvironment::from_row(&unknown).expect_err("no provider's recipe").contains("odd"));
        assert!(FrozenEnvironment::from_row(&serde_json::json!({"recipe": {}})).is_err(), "a row names its environment");
    }

    /// Record `name` in namespace `fleet` as the store's inventory lists it.
    fn document<T: Resource>(name: &str, spec: T::Spec, status: Option<T::Status>) -> Value {
        let object = ResourceObject::<T> {
            metadata: ObjectMeta {
                name: name.to_owned(),
                namespace: "fleet".to_owned(),
                resource_version: "1".to_owned(),
                labels: Default::default(),
                annotations: Default::default(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: Default::default(),
                merge: None,
            },
            spec,
            status,
        };
        serde_json::to_value(object.to_k8s_object()).expect("document")
    }

    /// `document` as another home's copy appears in the merged read view: its provenance is the
    /// read view's annotations.
    fn replica_of(mut document: Value, origin: &str) -> Value {
        let annotations = document["metadata"]["annotations"].as_object_mut().expect("annotations");
        annotations.insert(flotilla_resources::ORIGIN_ROOT_ANNOTATION.to_owned(), Value::String(origin.to_owned()));
        annotations.insert(
            flotilla_store::replica::LAST_SYNCED_AT_ANNOTATION.to_owned(),
            Value::String(flotilla_resources::clock::now().to_rfc3339()),
        );
        document
    }

    // Operator map errors name their input; bounded reads accept the limit and
    // reject larger files while retaining optional and empty-map behavior.
    #[test]
    fn token_map_errors_name_the_path_and_bound_reads() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("probe map.json");
        assert!(load_tokens(None).expect("optional").is_empty());
        assert!(load_tokens(Some(&path)).expect_err("missing map").to_string().contains(&path.display().to_string()));
        std::fs::write(&path, b"invalid JSON").expect("malformed map");
        assert!(load_tokens(Some(&path)).expect_err("decode map").to_string().contains(&path.display().to_string()));
        let mut bytes = vec![b' '; 1024 * 1024];
        bytes[..2].copy_from_slice(b"{}");
        std::fs::write(&path, &bytes).expect("boundary map");
        assert!(load_tokens(Some(&path)).expect("at limit").is_empty());
        bytes.push(b' ');
        std::fs::write(&path, &bytes).expect("oversized map");
        let error = load_tokens(Some(&path)).expect_err("over limit").to_string();
        assert!(error.contains(&path.display().to_string()) && error.contains("1 MiB"));
        std::fs::write(&path, br#"{"bot":"/private/scoped-token"}"#).expect("map");
        assert_eq!(load_tokens(Some(&path)).expect("valid map")["bot"], PathBuf::from("/private/scoped-token"));
    }

    // Stands in for Git fetch and registry/cache lookup, the two external
    // boundaries. The durable inventory is the records' documents as the store lists them.
    struct Supply {
        revision: String,
        image_available: bool,
    }

    impl Probes for Supply {
        async fn skills(
            &self,
            selected: &BTreeMap<String, Vec<SkillCatalogEntry>>,
            _credentials: &BTreeMap<String, CredentialSpecSpec>,
        ) -> Result<Vec<String>, String> {
            if selected.values().flatten().all(|entry| entry.revision == self.revision) {
                Ok(Vec::new())
            } else {
                Err("pinned revision does not exist".into())
            }
        }
        async fn image(&self, _reference: &str) -> Result<(), String> {
            self.image_available.then_some(()).ok_or_else(|| "digest unavailable".into())
        }
        async fn held_on_this_host(&self, _image_id: &str) -> bool {
            false
        }
    }

    fn frozen_store() -> Vec<Value> {
        let selected = SkillCatalogEntry::builder()
            .source("sdlc".into())
            .repository("owner/skills".into())
            .revision("1".repeat(40))
            .name("research".into())
            .path("skills/research".into())
            .build();
        let crew = CrewSpec::builder()
            .role("governor".into())
            .source(CrewSource::Tool { command: "true".into() })
            .skills(ResolvedSkills { selected: vec![selected], provenance: vec![] })
            .build();
        let status = ConvoyStatus {
            phase: ConvoyPhase::Active,
            workflow_snapshot: Some(WorkflowSnapshot {
                cascade: None,
                exit: None,
                turn_delivery: Default::default(),
                stall_nudges: Default::default(),
                supervision: None,
                vessels: vec![VesselRequirement::builder().name("work".into()).crew(vec![crew]).build()],
            }),
            ..ConvoyStatus::default()
        };
        vec![document::<Convoy>(
            "governor",
            ConvoySpec::builder().project_ref("fleet".into()).workflow_ref("single-agent".into()).build(),
            Some(status),
        )]
    }

    // #2875: a generation change that cannot fetch a governor's old pin refuses
    // the roll, even if the new generation's own skill revision is available.
    #[tokio::test]
    async fn missing_frozen_skill_revision_refuses_and_satisfiable_store_passes() {
        let inventory = frozen_store();
        flotilla_store::validate_resource_document(&inventory[0]).expect("the previous decode-only gate accepts this frozen pin");
        let good =
            check(&inventory, &[], &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true }).await.expect("check");
        assert!(good.failures.is_empty(), "{:?}", good.failures);
        assert_eq!(good.live_convoys, 1);
        assert_eq!(good.skills.checked, 1);
        let bad =
            check(&inventory, &[], &BTreeSet::new(), &Supply { revision: "2".repeat(40), image_available: true }).await.expect("check");
        assert_eq!(bad.skills.unsatisfied, 1);
        assert_eq!(bad.failures.len(), 1);
        assert!(bad.failures[0].contains("Convoy/fleet/governor") && bad.failures[0].contains(&"1".repeat(40)));
    }

    // An explicit reason-bearing marker waives the frozen-reference gate only;
    // blank markers do not waive anything and the unmet references stay visible.
    #[tokio::test]
    async fn readmission_marker_waives_and_reports_each_unsatisfied_reference() {
        let mut inventory = frozen_store();
        let supply = Supply { revision: "2".repeat(40), image_available: false };
        inventory[0]["metadata"]["annotations"][READMISSION_ANNOTATION] = Value::String(" ".into());
        assert_eq!(check(&inventory, &[], &BTreeSet::new(), &supply).await.expect("check").failures.len(), 1);
        inventory[0]["metadata"]["annotations"][READMISSION_ANNOTATION] = Value::String("owner will re-admit after roll".into());
        let report = check(&inventory, &[], &BTreeSet::new(), &supply).await.expect("check");
        assert!(report.failures.is_empty());
        assert_eq!(report.skills.waived, 1);
        assert!(report.waivers[0].contains("owner will re-admit"));
    }

    // A decodable frozen snapshot cannot keep a startup-tombstoned builtin
    // executable. A reference in another namespace is independent.
    #[tokio::test]
    async fn live_snapshot_refusing_retired_builtin_is_namespace_scoped() {
        let inventory = frozen_store();
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        let retired = BTreeSet::from([("fleet".into(), "single-agent".into())]);
        let report = check(&inventory, &[], &retired, &supply).await.expect("check");
        assert_eq!(report.workflow.unsatisfied, 1);
        assert!(report.failures[0].contains("single-agent") && report.failures[0].contains("tombstone"));
        assert!(check(&inventory, &[], &BTreeSet::from([("elsewhere".into(), "single-agent".into())]), &supply)
            .await
            .expect("check")
            .failures
            .is_empty());
    }

    // Pending records without snapshots resolve supported retired-name aliases
    // just as admission does. Unknown definitions remain refusals.
    #[tokio::test]
    async fn pending_workflow_uses_supported_builtin_alias() {
        let mut inventory = frozen_store();
        inventory[0]["status"]["phase"] = serde_json::json!("Pending");
        inventory[0]["status"]["workflow_snapshot"] = Value::Null;
        inventory[0]["spec"]["workflow_ref"] = serde_json::json!("single-agent-contained");
        // The canonical template is built in: the merged inventory carries it without a stored copy.
        let template = flotilla_store::builtin_objects::<flotilla_resources::WorkflowTemplate>("WorkflowTemplate", "fleet")
            .expect("builtin templates")
            .into_iter()
            .find(|template| template.metadata.name == "single-agent")
            .expect("canonical template");
        inventory.push(serde_json::to_value(template.to_k8s_object()).expect("document"));
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        assert!(check(&inventory, &[], &BTreeSet::new(), &supply).await.expect("check").failures.is_empty());
        inventory[0]["spec"]["workflow_ref"] = serde_json::json!("unknown");
        assert_eq!(check(&inventory, &[], &BTreeSet::new(), &supply).await.expect("check").workflow.unsatisfied, 1);
    }

    // A placed vessel's exact image identity and composition remain required
    // after admission. Declared grants in another namespace cannot authorize it.
    #[tokio::test]
    async fn images_and_grants_use_the_frozen_vessel_and_namespace() {
        use flotilla_resources::{CredentialSpec, CredentialSpecSpec, VesselSpec, VesselStatus};
        let mut inventory = frozen_store();
        inventory[0]["status"]["workflow_snapshot"]["vessels"][0]["credential_refs"] = serde_json::json!(["bot"]);
        let spec: CredentialSpecSpec = serde_json::from_value(
            serde_json::json!({"consumer":{"adapter":"gh"}, "source":{"kind":"file","path":"/test/token"},"lifecycle":"static"}),
        )
        .expect("credential");
        let credential_index = inventory.len();
        inventory.push(document::<CredentialSpec>("bot", spec, None));
        let mut environments = vec![docker_environment("environment", DockerImage::Pinned { reference: "old-tag".into() })];
        let digest = format!("registry.example/crew@sha256:{}", "a".repeat(64));
        let vessel_index = inventory.len();
        inventory.push(document::<Vessel>(
            "vessel",
            VesselSpec {
                convoy_ref: "governor".into(),
                vessel_name: "work".into(),
                fulfilment_kind_ref: "contained".into(),
                adopted_checkout_refs: BTreeMap::new(),
            },
            Some(VesselStatus {
                environment_ref: Some("environment".into()),
                registry_digest: Some(digest.clone()),
                ..VesselStatus::default()
            }),
        ));
        // A malformed retained Vessel stays actionable against its convoy and
        // cannot be waived; absent namespaces have no invented default scope.
        let mut malformed = inventory.clone();
        malformed[0]["metadata"]["annotations"][READMISSION_ANNOTATION] = Value::String("re-admit".into());
        malformed[vessel_index]["status"]["phase"] = Value::String("invalid".into());
        let report = check(&malformed, &environments, &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true })
            .await
            .expect("actionable decode report");
        assert!(!report.inventory_complete);
        assert!(report
            .failures
            .iter()
            .any(|failure| failure.contains("Convoy/fleet/governor Vessel/fleet/vessel") && failure.contains("cannot decode")));
        assert!(report.waivers.is_empty());
        let mut missing_namespace = inventory[0].clone();
        missing_namespace["metadata"].as_object_mut().expect("metadata").remove("namespace");
        assert!(decode::<Convoy>(&missing_namespace).is_err(), "typed metadata requires a namespace");
        assert_eq!(namespace(&missing_namespace), "<missing namespace>");
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        let report = check(&inventory, &environments, &BTreeSet::new(), &supply).await.expect("check");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        assert_eq!(report.grants.checked, 1);
        let report = check(&inventory, &environments, &BTreeSet::new(), &Supply { image_available: false, ..supply }).await.expect("check");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains(&digest));
        inventory[credential_index]["metadata"]["namespace"] = Value::String("other".into());
        let report = check(&inventory, &environments, &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true })
            .await
            .expect("check");
        assert_eq!(report.grants.unsatisfied, 1);
        assert!(report.failures[0].contains("bot"));
        inventory[credential_index]["metadata"]["namespace"] = Value::String("fleet".into());
        // On the engine a composed image's build is a demand, never an
        // ImageBuild document: the vessel's recorded digest is what is checked.
        environments[0] = docker_environment("environment", DockerImage::Built);
        let report = check(&inventory, &environments, &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true })
            .await
            .expect("check");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        let report = check(&inventory, &environments, &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: false })
            .await
            .expect("check");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains(&digest), "{:?}", report.failures);
    }

    fn placed_image_inventory() -> Vec<Value> {
        use flotilla_resources::{Host, HostSpec, VesselSpec, VesselStatus};
        let mut inventory = frozen_store();
        inventory.push(document::<Host>("host-b", HostSpec::default(), None));
        let decision = serde_json::from_value(serde_json::json!({
            "policy_name":"contained", "target_host":{"ref":"host-b","display_name":"B"}
        }))
        .expect("placement");
        inventory.push(document::<Vessel>(
            "vessel",
            VesselSpec {
                convoy_ref: "governor".into(),
                vessel_name: "work".into(),
                fulfilment_kind_ref: "contained".into(),
                adopted_checkout_refs: BTreeMap::new(),
            },
            Some(VesselStatus {
                placement_decision: Some(decision),
                environment_ref: Some("environment".into()),
                ..VesselStatus::default()
            }),
        ));
        inventory
    }

    // #2933: a merged convoy placed on B passes on A without B's Environment;
    // B still checks its image and refuses a genuinely missing local Environment.
    #[tokio::test(start_paused = true)]
    async fn frozen_images_follow_placement_across_two_host_inventories() {
        let inventory = placed_image_inventory();
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        // A's merged inventory holds B's convoy, host and vessel as B's copies.
        let host_a: Vec<_> = inventory.iter().cloned().map(|document| replica_of(document, "root-b")).collect();
        let report = check(&host_a, &[], &BTreeSet::new(), &supply).await.expect("A checks merged inventory");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 0);
        assert_eq!(report.validated_elsewhere.len(), 1);
        assert!(report.validated_elsewhere[0].contains("validated on the host that holds it (host-b)"));
        // Delegated references must be visible in the CLI's JSON report.
        let json_report = serde_json::to_value(&report).expect("serialized report");
        assert_eq!(json_report["validated_elsewhere"][0], report.validated_elsewhere[0]);
        assert_eq!(report.skills.checked, 1);
        assert_eq!(report.workflow.checked, 1);
        // Portable references still use candidate supply and merged definitions.
        let mut invalid_portable = host_a.clone();
        invalid_portable[0]["status"]["workflow_snapshot"]["vessels"][0]["credential_refs"] = serde_json::json!(["missing"]);
        let report = check(
            &invalid_portable,
            &[],
            &BTreeSet::from([("fleet".into(), "single-agent".into())]),
            &Supply { revision: "2".repeat(40), image_available: false },
        )
        .await
        .expect("portable checks on A");
        assert_eq!(report.images.unsatisfied, 0);
        assert_eq!(report.skills.unsatisfied, 1);
        assert_eq!(report.workflow.unsatisfied, 1);
        assert_eq!(report.grants.unsatisfied, 1);
        let report = check(&inventory, &[], &BTreeSet::new(), &supply).await.expect("B checks missing Environment");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains("frozen Environment"));
        let environments = vec![docker_environment("environment", DockerImage::Pinned { reference: "frozen-tag".into() })];
        let report = check(&inventory, &environments, &BTreeSet::new(), &supply).await.expect("B checks image");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        // A locally inventoried Environment is checked even with a stale remote pin.
        let report = check(&host_a, &environments, &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: false })
            .await
            .expect("present local Environment");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.validated_elsewhere.is_empty());
        let report = check(&inventory, &environments, &BTreeSet::new(), &Supply { image_available: false, ..supply })
            .await
            .expect("B refuses unavailable image");
        assert_eq!(report.images.unsatisfied, 1);
    }

    // Placement/provenance property: only a known remote placement defers
    // host-local images; local and unknown ownership still refuse missing state.
    // Generators cover all three placement sources plus no pin, local/replica/
    // absent Host records, namespace mismatch, retained images, and waivers.
    #[hegel::test]
    fn image_scope_requires_positive_remote_placement(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let pin_source = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        let host_source = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let other_namespace = tc.draw(gs::booleans());
        let retained = tc.draw(gs::booleans());
        let waiver = tc.draw(gs::booleans());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let mut inventory = placed_image_inventory();
            let decision = inventory[2]["status"]["placement_decision"].take();
            match pin_source {
                0 => inventory[2]["status"]["placement_decision"] = decision,
                1 => {
                    inventory[0]["metadata"]["annotations"][flotilla_resources::VESSEL_PLACEMENTS_ANNOTATION] =
                        serde_json::json!(serde_json::json!({"work":{"policy_ref":"contained", "decision":decision}}).to_string())
                }
                2 => inventory[0]["status"]["placement_decision"] = decision,
                _ => {}
            }
            if host_source == 1 {
                inventory[1]["metadata"]["annotations"]["flotilla.work/origin-root"] = serde_json::json!("root-b");
            } else if host_source == 2 {
                inventory[1]["metadata"]["name"] = serde_json::json!("unrelated-host");
            }
            if other_namespace {
                inventory[1]["metadata"]["namespace"] = serde_json::json!("other");
            }
            if retained {
                inventory[2]["status"]["environment_ref"] = Value::Null;
                inventory[2]["status"]["local_image_id"] = serde_json::json!("frozen-id");
            }
            if waiver {
                inventory[0]["metadata"]["annotations"][READMISSION_ANNOTATION] = serde_json::json!("re-admit");
            }
            let report = check(&inventory, &[], &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: false })
                .await
                .expect("check");
            let remote = pin_source < 3 && host_source == 1 && !other_namespace;
            assert_eq!(report.validated_elsewhere.len(), usize::from(remote));
            assert_eq!(report.images.checked, usize::from(!remote));
            assert_eq!(report.images.unsatisfied, usize::from(!remote));
            assert_eq!(report.images.waived, usize::from(!remote && waiver));
            assert_eq!(report.failures.len(), usize::from(!remote && !waiver));
            assert_eq!(report.skills.checked, 1);
            assert_eq!(report.workflow.checked, 1);
        });
    }

    // The process-boundary stand-in accepts only Docker's exact manifest
    // inspection contract; unrelated calls fail instead of being permissive.
    struct RegistryRunner {
        reference: String,
        available: bool,
        local: Option<bool>,
        calls: std::sync::Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl CommandRunner for RegistryRunner {
        async fn run(&self, command: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            assert_eq!(command, "docker");
            assert_eq!(args, ["manifest", "inspect", &self.reference]);
            assert_eq!(cwd, Path::new("/"));
            *self.calls.lock().expect("calls") += 1;
            self.available.then(|| "manifest".into()).ok_or_else(|| "manifest unknown".into())
        }
        async fn run_output(
            &self,
            command: &str,
            args: &[&str],
            cwd: &Path,
            _label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            assert_eq!(command, "docker");
            assert_eq!(args, ["image", "inspect", &self.reference]);
            assert_eq!(cwd, Path::new("/"));
            let local = self.local.expect("exact digest validation must not probe local tags");
            Ok(flotilla_provider_runtime::CommandOutput {
                stdout: serde_json::json!([{"Id": format!("sha256:{}", "a".repeat(64))}]).to_string(),
                stderr: "image absent".into(),
                exit_code: Some(i32::from(!local)),
            })
        }
        async fn exists(&self, _command: &str, _args: &[&str]) -> bool {
            false
        }
    }

    // Cache OR registry suffices for the frozen identity. The local config SHA
    // and registry manifest SHA differ: a cache hit must not depend on registry
    // availability or cause a registry request. Unrelated host images never count.
    #[hegel::test]
    fn image_identity_cache_or_registry(tc: hegel::TestCase) {
        let cached = tc.draw(hegel::generators::booleans());
        let published = tc.draw(hegel::generators::booleans());
        let duplicates = tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(3));
        // Both pre-roll host-only observations and new per-cache observations
        // can prove fleet-wide existence without selecting a placement cache.
        let legacy_inventory = tc.draw(hegel::generators::booleans());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let local = format!("sha256:{}", "a".repeat(64));
            let registry = format!("registry.example/crew@sha256:{}", "b".repeat(64));
            let held = if cached { local.clone() } else { format!("sha256:{}", "c".repeat(64)) };
            let held = if legacy_inventory { serde_json::json!([held]) } else { serde_json::json!({"cache-a":[held]}) };
            let inventory = vec![serde_json::json!({"kind":"Host", "status":{"capabilities":{IMAGE_DIGESTS_CAPABILITY:held}}}); duplicates];
            let options = super::super::ValidationOptions::default();
            let runner = std::sync::Arc::new(RegistryRunner {
                reference: registry.clone(),
                available: published,
                local: None,
                calls: std::sync::Mutex::new(0),
            });
            let images = flotilla_environment::environment::command_image_cache(runner.clone());
            let probes = CandidateProbes::new(&options, &inventory, runner.clone(), images.as_ref());
            assert_eq!(check_identity(&probes, &local, Some(&registry)).await.is_ok(), cached || published);
            assert_eq!(*runner.calls.lock().expect("calls"), usize::from(!cached));
            if !cached && !published {
                let error = probes.image(&registry).await.expect_err("cache and registry unavailable");
                assert!(error.contains("absent from host digest inventories") && error.contains("manifest unknown"), "{error}");
            }
        });
    }

    // Behaviour: this host's own image store is evidence for an image ID it holds, with no
    // published inventory and no registry digest (a vessel's untagged derived image); an ID the
    // store does not hold is not.
    #[tokio::test]
    async fn an_image_this_host_holds_is_found_without_inventory_or_registry() {
        let local = format!("sha256:{}", "a".repeat(64));
        for held in [true, false] {
            let runner = std::sync::Arc::new(RegistryRunner {
                reference: local.clone(),
                available: false,
                local: Some(held),
                calls: std::sync::Mutex::new(0),
            });
            let images = flotilla_environment::environment::command_image_cache(runner.clone());
            let options = super::super::ValidationOptions::default();
            let probes = CandidateProbes::new(&options, &[], runner.clone(), images.as_ref());
            assert_eq!(probes.held_on_this_host(&local).await, held);
            assert!(check_identity(&probes, &local, None).await.is_err(), "the fleet-wide probe still needs published evidence");
        }
    }

    /// How a stand-in answers a request: at once, as a refusal, or never.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Answer {
        Yes,
        No,
        Never,
    }

    impl Answer {
        async fn given(self) -> bool {
            match self {
                Self::Yes => true,
                Self::No => false,
                Self::Never => std::future::pending().await,
            }
        }
    }

    // Stands in for the docker CLI process: `engine` is how the engine's socket answers an image
    // inspection, `registry` how the registry answers for a manifest, which needs no engine.
    struct DockerCli {
        engine: Answer,
        registry: Answer,
    }

    #[async_trait::async_trait]
    impl CommandRunner for DockerCli {
        async fn run(&self, _command: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            assert_eq!(args[..2], ["manifest", "inspect"]);
            self.registry.given().await.then(|| "manifest".into()).ok_or_else(|| "manifest unknown".into())
        }
        async fn run_output(
            &self,
            _command: &str,
            args: &[&str],
            _cwd: &Path,
            _label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            assert_eq!(args[..2], ["image", "inspect"]);
            let held = self.engine.given().await;
            Ok(flotilla_provider_runtime::CommandOutput {
                stdout: serde_json::json!([{"Id": args[2]}]).to_string(),
                stderr: "Cannot connect to the Docker daemon".into(),
                exit_code: Some(i32::from(!held)),
            })
        }
        async fn exists(&self, _command: &str, _args: &[&str]) -> bool {
            false
        }
    }

    // #5136: with an engine that accepts requests and never answers, the check finishes with the
    // report it gives with no engine at all, and waits for that engine once however many vessels
    // it checks. A registry that never answers is a refusal, not a hang. Generates none to four
    // vessels of this host, each naming its image by local ID, by local ID and registry digest, by
    // registry digest, or by its environment's tag, and every way a registry answers.
    #[hegel::test]
    fn an_engine_that_never_answers_reads_as_no_engine(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let vessels = (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(4)))
            .map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(3)))
            .collect::<Vec<_>>();
        let registry = [Answer::Yes, Answer::No, Answer::Never][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
        let mut inventory = placed_image_inventory();
        let vessel = inventory.pop().expect("the vessel");
        // The crew's skills are another check's, with Git behind it.
        inventory[0]["status"]["workflow_snapshot"]["vessels"][0]["crew"][0]["skills"]["selected"] = serde_json::json!([]);
        for (index, naming) in vessels.iter().enumerate() {
            let mut vessel = vessel.clone();
            vessel["metadata"]["name"] = serde_json::json!(format!("vessel-{index}"));
            if [0, 1].contains(naming) {
                vessel["status"]["local_image_id"] = serde_json::json!(format!("sha256:{}", "a".repeat(64)));
            }
            if [1, 2].contains(naming) {
                vessel["status"]["registry_digest"] = serde_json::json!(format!("registry.example/crew@sha256:{}", "b".repeat(64)));
            }
            inventory.push(vessel);
        }
        let environments = vec![docker_environment("environment", DockerImage::Pinned { reference: "crew:tag".into() })];
        let checked = |engine: Answer| {
            let (inventory, environments) = (&inventory, &environments);
            async move {
                let runner = Arc::new(DockerCli { engine, registry });
                let images = flotilla_environment::environment::command_image_cache(runner.clone());
                let options = super::super::ValidationOptions::default();
                let probes = CandidateProbes::new(&options, inventory, runner, images.as_ref());
                let started = tokio::time::Instant::now();
                let report = check(inventory, environments, &BTreeSet::new(), &probes).await.expect("check");
                (serde_json::to_value(&report).expect("report"), started.elapsed())
            }
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
        runtime.block_on(async {
            let (without, took_without) = checked(Answer::No).await;
            let (silent, took_silent) = checked(Answer::Never).await;
            assert_eq!(silent, without);
            assert_eq!(silent["images"]["checked"], vessels.len());
            assert!(took_silent <= took_without + ENGINE_ANSWER_LIMIT + Duration::from_secs(1), "{took_silent:?} against {took_without:?}");
        });
    }

    /// The operator's Git, counting the fetches it makes.
    #[derive(Default)]
    struct CountingGit {
        fetches: std::sync::Mutex<usize>,
    }

    impl CountingGit {
        fn count(&self, args: &[&str]) {
            *self.fetches.lock().expect("fetches") += usize::from(args.contains(&"fetch"));
        }
    }

    #[async_trait::async_trait]
    impl CommandRunner for CountingGit {
        async fn run(&self, command: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            self.count(args);
            ProcessCommandRunner.run(command, args, cwd, label).await
        }
        async fn run_with_timeout(
            &self,
            command: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
            timeout: Duration,
        ) -> Result<String, String> {
            self.count(args);
            ProcessCommandRunner.run_with_timeout(command, args, cwd, label, timeout).await
        }
        async fn run_output(
            &self,
            command: &str,
            args: &[&str],
            cwd: &Path,
            label: &ChannelLabel,
        ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
            self.count(args);
            ProcessCommandRunner.run_output(command, args, cwd, label).await
        }
        async fn run_to_file(&self, command: &str, args: &[&str], cwd: &Path, output: &Path) -> Result<(), String> {
            self.count(args);
            ProcessCommandRunner.run_to_file(command, args, cwd, output).await
        }
        async fn exists(&self, command: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(command, args).await
        }
    }

    // #5136: convoys that pin the same source commit cost one fetch of it. One example, since each
    // case runs Git: five convoys over the tips of two branches of one repository.
    #[tokio::test(start_paused = true)]
    async fn convoys_pinning_one_source_commit_fetch_it_once() {
        let root = tempfile::tempdir().expect("root");
        let source = root.path().join("source");
        std::fs::create_dir_all(source.join("skills/research")).expect("source directory");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .current_dir(&source)
                .output()
                .expect("spawn git");
            assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).expect("utf-8").trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        let pins = ["main", "next"].map(|branch| {
            git(&["checkout", "-q", "-B", branch]);
            std::fs::write(source.join("skills/research/SKILL.md"), format!("---\nname: research\n---\n{branch}\n")).expect("skill");
            git(&["add", "-A"]);
            git(&["commit", "-q", "-m", branch]);
            git(&["rev-parse", "HEAD"])
        });
        let repository = source.to_str().expect("utf-8 path");
        let supply = root.path().join("supply");
        std::fs::create_dir_all(&supply).expect("supply");
        let manifest =
            serde_json::json!({"schema_version": 5, "sources": [{"name": "sdlc", "repository": repository, "revision": pins[0]}]});
        std::fs::write(supply.join(".flotilla-sources.json"), manifest.to_string()).expect("manifest");

        let inventory = (0..5)
            .map(|index| {
                let mut convoy = frozen_store().remove(0);
                convoy["metadata"]["name"] = serde_json::json!(format!("convoy-{index}"));
                let selected = &mut convoy["status"]["workflow_snapshot"]["vessels"][0]["crew"][0]["skills"]["selected"][0];
                selected["repository"] = serde_json::json!(repository);
                selected["revision"] = serde_json::json!(pins[index % 2]);
                convoy
            })
            .collect::<Vec<_>>();
        let options = super::super::ValidationOptions { sources: Some(supply), ..Default::default() };
        let runner = Arc::new(CountingGit::default());
        let images = flotilla_environment::environment::command_image_cache(runner.clone());
        let probes = CandidateProbes::new(&options, &inventory, runner.clone(), images.as_ref());
        let report = check(&inventory, &[], &BTreeSet::new(), &probes).await.expect("check");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.skills.checked, 5);
        assert_eq!(*runner.fetches.lock().expect("fetches"), 2, "one fetch of each commit");
    }

    // Mutable baseline validation reads the owning provider cache first, then
    // its registry surface only on absence. Generate both independent sources;
    // neither reading may pull or build an image.
    #[hegel::test]
    fn baseline_validation_uses_provider_cache(tc: hegel::TestCase) {
        let local = tc.draw(hegel::generators::booleans());
        let registry = tc.draw(hegel::generators::booleans());
        let runner = std::sync::Arc::new(RegistryRunner {
            reference: "crew:test".into(),
            available: registry,
            local: Some(local),
            calls: std::sync::Mutex::new(0),
        });
        let images = flotilla_environment::environment::command_image_cache(runner.clone());
        let options = super::super::ValidationOptions::default();
        let probes = CandidateProbes::new(&options, &[], runner.clone(), images.as_ref());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            assert_eq!(probes.image("crew:test").await.is_ok(), local || registry);
            assert_eq!(*runner.calls.lock().expect("calls"), usize::from(!local));
        });
    }

    // ADR 0062: the retired frozen-image-layers annotation is ignored. On the
    // engine a composed Environment's build is a demand, not an ImageBuild
    // document: a running vessel's recorded identity is probed with no build in
    // the inventory, and a vessel whose image is not yet realised has nothing
    // frozen to check.
    #[tokio::test]
    async fn composed_images_are_checked_by_the_vessels_recorded_identity() {
        let local = format!("sha256:{}", "a".repeat(64));
        let registry = format!("registry.example/crew@sha256:{}", "b".repeat(64));
        let options = super::super::ValidationOptions::default();
        let inventory = vec![serde_json::json!({"kind":"Host", "status":{"capabilities":{IMAGE_DIGESTS_CAPABILITY:{"cache-a":[]}}}})];
        // Stands in for a registry process: a local ID never reaches it.
        let runner = std::sync::Arc::new(RegistryRunner {
            reference: "unused".into(),
            available: false,
            local: None,
            calls: std::sync::Mutex::new(0),
        });
        let images = flotilla_environment::environment::command_image_cache(runner.clone());
        let probes = CandidateProbes::new(&options, &inventory, runner.clone(), images.as_ref());
        assert!(probes.image(&local).await.is_err(), "an uncached local ID is not available");
        assert_eq!(*runner.calls.lock().expect("calls"), 0);

        let mut inventory = placed_image_inventory();
        inventory[0]["metadata"]["annotations"]["flotilla.work/frozen-image-layers"] = Value::String("{not json".into());
        let vessel_index = inventory.len() - 1;
        let environments = vec![docker_environment("environment", DockerImage::Built)];
        assert!(inventory.iter().all(|document| document["kind"] != "ImageBuild"));
        let unavailable = Supply { revision: "1".repeat(40), image_available: false };
        let available = Supply { revision: "1".repeat(40), image_available: true };
        let report = check(&inventory, &environments, &BTreeSet::new(), &unavailable).await.expect("unrealised");
        assert!(report.failures.is_empty(), "an unrealised composed image has nothing frozen: {:?}", report.failures);
        assert_eq!(report.images.checked, 0);
        inventory[vessel_index]["status"]["local_image_id"] = Value::String(local.clone());
        inventory[vessel_index]["status"]["registry_digest"] = Value::String(registry.clone());
        let report = check(&inventory, &environments, &BTreeSet::new(), &available).await.expect("running");
        assert!(report.failures.is_empty(), "a running composed image passes without an ImageBuild: {:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        let report = check(&inventory, &environments, &BTreeSet::new(), &unavailable).await.expect("missing");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains(&registry), "{:?}", report.failures);
    }

    // Generated inventory property: terminal convoys are exempt; live convoys
    // fail exactly for unsatisfied references unless explicitly re-admitted.
    // Generator crosses empty/boundary collections and mixes terminal phases,
    // valid/missing skill pins, missing grants, malformed snapshots and waivers.
    #[hegel::test]
    fn eligibility_and_category_counts(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let base = frozen_store();
            let mut inventory = Vec::new();
            let mut expected_failures = 0;
            let mut expected_waivers = 0;
            let mut expected_live = 0;
            for index in 0..count {
                let terminal = tc.draw(gs::booleans());
                let waiver = tc.draw(gs::booleans());
                let missing = tc.draw(gs::booleans());
                let grant = tc.draw(gs::booleans());
                let invalid = tc.draw(gs::booleans());
                let mut document = base[0].clone();
                document["metadata"]["name"] = Value::String(format!("convoy-{index}"));
                if terminal {
                    document["status"]["phase"] = Value::String("Landed".into());
                } else {
                    expected_live += 1;
                }
                if waiver {
                    document["metadata"]["annotations"][READMISSION_ANNOTATION] = Value::String("re-admit".into());
                }
                if missing {
                    document["status"]["workflow_snapshot"]["vessels"][0]["crew"][0]["skills"]["selected"][0]["revision"] =
                        Value::String("2".repeat(40));
                }
                if grant {
                    document["status"]["workflow_snapshot"]["vessels"][0]["credential_refs"] = serde_json::json!(["missing"]);
                }
                if invalid {
                    document["status"]["workflow_snapshot"]["vessels"][0]["depends_on"] = serde_json::json!(["undeclared"]);
                }
                let failures = usize::from(missing) + usize::from(grant) + usize::from(invalid);
                if !terminal {
                    if waiver {
                        expected_waivers += failures;
                    } else {
                        expected_failures += failures;
                    }
                }
                inventory.push(document);
            }
            let before = inventory.clone();
            let report =
                check(&inventory, &[], &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true }).await.expect("check");
            assert_eq!(report.live_convoys, expected_live);
            assert_eq!(report.failures.len(), expected_failures);
            assert_eq!(report.waivers.len(), expected_waivers);
            assert_eq!(inventory, before, "validation cannot mutate admission pins");
        });
    }
}
