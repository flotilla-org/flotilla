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

use base64::{engine::general_purpose::STANDARD, Engine as _};
use color_eyre::{eyre::eyre, Result};
use flotilla_environment::environment::LocalImageCache;
#[cfg(test)]
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
#[cfg(test)]
use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_provisioning::stored::environment::{CloudSandboxRecipe, DockerImage, DockerRecipe, HostDirectRecipe};
use flotilla_resources::{
    AdmissionDocument, CredentialSpec, CredentialSpecSpec, InputDefinition, K8sResourceObject, PlacedImageIdentity, Resource,
    ResourceObject, SkillCatalogEntry, WorkflowTemplateSpec, IMAGE_DIGESTS_CAPABILITY,
};
use serde::Serialize;
use serde_json::Value;

/// The engine tables the live convoys and their vessels are read from (#5086, #5273), in the order
/// to read them: a vessel's environment is made before the vessel is realised, and its launch facts
/// are written as the environment is.
pub(super) const CONVOY_TABLE: &str = "convoy";
pub(super) const VESSEL_TABLE: &str = "vessel";
pub(super) const ENVIRONMENT_TABLE: &str = "environment";
pub(super) const LAUNCH_FACTS_TABLE: &str = "environment_launch_facts";

/// The state of a convoy that has not ended.
const OPEN: &str = "Open";

/// A live convoy as the check reads it: what its admission froze.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FrozenConvoy {
    pub name: String,
    pub workflow_ref: String,
    pub admission: AdmissionDocument,
}

impl FrozenConvoy {
    /// The live convoys the rows of [`CONVOY_TABLE`] describe. One whose admission this candidate
    /// cannot decode is refused by name: what it froze is not known.
    pub fn from_rows(rows: &[Value]) -> Result<Vec<Self>, String> {
        let mut read = Vec::new();
        for row in rows {
            if text(row, "state", CONVOY_TABLE)? != OPEN {
                continue;
            }
            let name = text(row, "resource.name", CONVOY_TABLE)?;
            // A standing role's convoy whose crew has not started has frozen nothing.
            if row["admission"].is_null() {
                continue;
            }
            // The document is the engine's bytes, which a table row carries as base64.
            let bytes = STANDARD
                .decode(text(row, "admission", CONVOY_TABLE)?)
                .map_err(|error| format!("convoy {name}: its admission is not base64: {error}"))?;
            let admission = AdmissionDocument::decode(&name, &bytes).map_err(|error| error.to_string())?;
            read.push(Self { name, workflow_ref: text(row, "workflow_ref", CONVOY_TABLE)?, admission });
        }
        Ok(read)
    }
}

/// The states of a launch that has not ended.
const LIVE: [&str; 3] = ["Requested", "Realised", "Releasing"];

/// A live vessel launch as the check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FrozenVessel {
    pub name: String,
    pub convoy: String,
    /// The host it is placed on.
    pub host: String,
    pub image: VesselImage,
}

/// What a vessel's environment says of the image it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum VesselImage {
    /// Nothing frozen: it has no environment yet, its environment runs no Docker image (host-direct,
    /// or a cloud sandbox), or its image is built at its launch, which has not happened.
    None,
    /// It is realised in this environment, which the inventory does not hold.
    MissingEnvironment(String),
    /// The identities its environment's launch recorded, one at least.
    Launched { local: Option<String>, registry: Option<String> },
    /// Its environment has not launched, and pins this reference.
    Pinned(String),
}

impl FrozenVessel {
    /// The live vessels the rows of [`VESSEL_TABLE`] describe, each with the image its own row of
    /// [`ENVIRONMENT_TABLE`] and of [`LAUNCH_FACTS_TABLE`] names at its home.
    pub fn from_rows(vessels: &[Value], environments: &[Value], facts: &[Value]) -> Result<Vec<Self>, String> {
        let named = |rows: &'_ [Value], table: &str| {
            rows.iter()
                .map(|row| Ok(((text(row, "resource.home", table)?, text(row, "resource.name", table)?), row.clone())))
                .collect::<Result<BTreeMap<_, _>, String>>()
        };
        let environments = named(environments, ENVIRONMENT_TABLE)?;
        let facts = named(facts, LAUNCH_FACTS_TABLE)?;
        let mut read = Vec::new();
        for row in vessels {
            let state = text(row, "state", VESSEL_TABLE)?;
            if !LIVE.contains(&state.as_str()) {
                continue;
            }
            let home = text(row, "resource.home", VESSEL_TABLE)?;
            let name = text(row, "resource.name", VESSEL_TABLE)?;
            // A realised vessel's identity is its environment; before that, one is held for it.
            let environment = match row["identity"].as_str() {
                Some(identity) => Some((home.clone(), identity.to_owned())),
                None => environments
                    .iter()
                    .find(|((at, _), environment)| {
                        *at == home
                            && environment["holder"].as_str() == Some(format!("vessel:{name}").as_str())
                            && environment["state"].as_str().is_some_and(|state| LIVE.contains(&state))
                    })
                    .map(|(key, _)| key.clone()),
            };
            let image = match environment {
                None => VesselImage::None,
                Some(key) => match environments.get(&key) {
                    None => VesselImage::MissingEnvironment(key.1),
                    Some(environment) => vessel_image(&key.1, &environment["recipe"], facts.get(&key))?,
                },
            };
            read.push(Self { convoy: text(row, "convoy", VESSEL_TABLE)?, host: text(row, "host", VESSEL_TABLE)?, name, image });
        }
        Ok(read)
    }
}

fn text(row: &Value, column: &str, table: &str) -> Result<String, String> {
    row[column].as_str().map(str::to_owned).ok_or_else(|| format!("a row of `{table}` has no {column}"))
}

/// The image of environment `name`, by its provider's `recipe` and its launch's `facts`. A recipe
/// no provider declares is refused, never read as one with no image.
fn vessel_image(name: &str, recipe: &Value, facts: Option<&Value>) -> Result<VesselImage, String> {
    let Ok(docker) = serde_json::from_value::<DockerRecipe>(recipe.clone()) else {
        let imageless = serde_json::from_value::<CloudSandboxRecipe>(recipe.clone()).is_ok()
            || serde_json::from_value::<HostDirectRecipe>(recipe.clone()).is_ok();
        return match imageless {
            true => Ok(VesselImage::None),
            false => Err(format!("environment {name}: its recipe is no provider's: {recipe}")),
        };
    };
    let fact = |column: &str| facts.and_then(|facts| facts[column].as_str()).map(str::to_owned);
    Ok(match (fact("local_image_id"), fact("registry_digest"), docker.image) {
        (None, None, DockerImage::Pinned { reference }) => VesselImage::Pinned(reference),
        (None, None, DockerImage::Built) => VesselImage::None,
        (local, registry, _) => VesselImage::Launched { local, registry },
    })
}

pub(super) trait Probes {
    async fn skills(
        &self,
        selected: &BTreeMap<String, Vec<SkillCatalogEntry>>,
        credentials: &BTreeMap<String, CredentialSpecSpec>,
    ) -> Result<Vec<String>, String>;
    async fn image(&self, reference: &str) -> Result<(), String>;
    /// Whether this host's own image store holds the image with this ID. Evidence only for a
    /// vessel placed on this host.
    async fn held_on_this_host(&self, image_id: &str) -> bool;
}

/// How long this host's container engine has to answer an image inspection.
const ENGINE_ANSWER_LIMIT: Duration = Duration::from_secs(15);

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
            match self.images.registry_available(&registry).await {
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
                .images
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
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Report {
    pub inventory_complete: bool,
    live_convoys: usize,
    skills: CategoryCount,
    workflow: CategoryCount,
    images: CategoryCount,
    grants: CategoryCount,
    pub failures: Vec<String>,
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
    fn record(&mut self, category: Category, convoy: &str, reference: &str, result: Result<(), String>) {
        let count = match category {
            Category::Skills => &mut self.skills,
            Category::Workflow => &mut self.workflow,
            Category::Images => &mut self.images,
            Category::Grants => &mut self.grants,
        };
        count.checked += 1;
        if let Err(error) = result {
            count.unsatisfied += 1;
            self.failures.push(format!("Convoy/{convoy} {category} {reference}: {error}"));
        }
    }
}

fn decode<T: Resource>(document: &Value) -> Result<ResourceObject<T>> {
    Ok(ResourceObject::from_k8s_object(serde_json::from_value::<K8sResourceObject<T>>(document.clone())?)?)
}

fn name(document: &Value) -> &str {
    document["metadata"]["name"].as_str().unwrap_or("<unnamed>")
}

/// Checks what every live convoy froze against the candidate and `inventory`, the definitions and
/// hosts of the daemon's one namespace. `retired` names the builtin workflows the candidate's
/// startup tombstones.
pub(super) async fn check(
    inventory: &[Value],
    convoys: &[FrozenConvoy],
    vessels: &[FrozenVessel],
    retired: &BTreeSet<String>,
    probes: &impl Probes,
) -> Result<Report> {
    let mut report = Report { inventory_complete: true, ..Report::default() };
    if convoys.is_empty() {
        return Ok(report);
    }
    let credentials = inventory
        .iter()
        .filter(|document| document["kind"] == "CredentialSpec")
        .map(|document| decode::<CredentialSpec>(document).map(|object| (object.metadata.name, object.spec)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    for convoy in convoys {
        report.live_convoys += 1;
        let identity = &convoy.name;
        let workflow_ref = &convoy.workflow_ref;
        if retired.contains(workflow_ref) {
            report.record(Category::Workflow, identity, workflow_ref, Err("candidate startup will tombstone this builtin".into()));
        }
        let snapshot = &convoy.admission.workflow_snapshot;
        let spec = WorkflowTemplateSpec::builder()
            .inputs(convoy.admission.inputs.keys().map(|name| InputDefinition { name: name.clone(), ..Default::default() }).collect())
            .vessels(snapshot.vessels.clone())
            .turn_delivery(snapshot.turn_delivery.clone())
            .stall_nudges(snapshot.stall_nudges.clone())
            .maybe_exit(snapshot.exit.clone())
            .maybe_supervision(snapshot.supervision.clone())
            .build();
        report.record(
            Category::Workflow,
            identity,
            workflow_ref,
            flotilla_resources::validate_structure(&spec).map_err(|errors| format!("snapshot is not executable: {errors:?}")),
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
                    identity,
                    &format!("{}/{}", vessel.name, credential),
                    credentials
                        .contains_key(credential)
                        .then_some(())
                        .ok_or_else(|| "frozen credential grant has no declared CredentialSpec".into()),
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
                report.record(Category::Skills, identity, &format!("{} [{refs}]", vessel.name), result);
            }
        }
        // An environment's launch records its image's identity and digest (ADR 0062).
        for vessel in vessels.iter().filter(|vessel| vessel.convoy == convoy.name) {
            if on_another_host(inventory, &vessel.host) {
                report.validated_elsewhere.push(format!(
                    "Convoy/{identity} images Vessel/{}: validated on the host that holds it ({})",
                    vessel.name, vessel.host
                ));
                continue;
            }
            let (reference, result) = match &vessel.image {
                VesselImage::None => continue,
                VesselImage::MissingEnvironment(environment) => {
                    (environment, Err("vessel references a frozen Environment that is missing from the inventory".into()))
                }
                VesselImage::Launched { local: Some(local), registry } => {
                    // The vessel is this host's, so its image store is evidence. A vessel's derived
                    // image is untagged, and a store generation that listed only tagged images
                    // never published it.
                    let result = match probes.held_on_this_host(local).await {
                        true => Ok(()),
                        false => check_identity(probes, local, registry.as_deref()).await,
                    };
                    (registry.as_ref().unwrap_or(local), result)
                }
                VesselImage::Launched { local: None, registry: Some(reference) } | VesselImage::Pinned(reference) => {
                    (reference, probes.image(reference).await)
                }
                VesselImage::Launched { local: None, registry: None } => continue,
            };
            report.record(Category::Images, identity, reference, result);
        }
    }
    Ok(report)
}

/// Whether `host` is another host than the one the inventory is read on: its Host record is another
/// home's copy, which the merged view marks with its origin. A host the inventory does not hold is
/// no evidence, so a vessel placed there is checked here.
fn on_another_host(inventory: &[Value], host: &str) -> bool {
    inventory
        .iter()
        .find(|document| document["kind"] == "Host" && name(document) == host)
        .is_some_and(|host| host["metadata"]["annotations"]["flotilla.work/origin-root"].as_str().is_some_and(|root| !root.is_empty()))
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
    use flotilla_resources::{ConvoySpec, CrewSource, CrewSpec, ObjectMeta, ResolvedSkills, Resource, VesselRequirement, WorkflowSnapshot};

    use super::*;

    fn docker_recipe(image: DockerImage) -> Value {
        serde_json::to_value(DockerRecipe {
            image,
            declared_adapters: Default::default(),
            required_adapters: Default::default(),
            pull_policy: Default::default(),
            mounts: Vec::new(),
            env: Default::default(),
        })
        .expect("recipe")
    }

    /// Vessel `vessel` of convoy `governor`, placed on `host-b`, running `image`.
    fn vessel(image: VesselImage) -> FrozenVessel {
        FrozenVessel { name: "vessel".into(), convoy: "governor".into(), host: "host-b".into(), image }
    }

    // A vessel reads its own home's environment, by the identity it was realised as and before
    // that by its holder, and that environment's image: what its launch recorded, else what its
    // recipe pins; no other provider's environment has one. A vessel that ended is not checked, an
    // environment that ended is held for no vessel, and a row that says nothing it must is refused.
    #[test]
    fn a_vessels_image_is_read_from_the_tables_of_its_home() {
        let vessel = |state: &str, identity: Option<&str>| {
            serde_json::json!({"resource.home": "home-b", "resource.name": "v#1", "convoy": "governor", "host": "host-b",
                "state": state, "identity": identity})
        };
        let environment = |home: &str, state: &str, recipe: &Value| serde_json::json!({"resource.home": home, "resource.name": "env", "state": state, "holder": "vessel:v#1", "recipe": recipe});
        let image = |vessel: &Value, environments: &[Value], facts: &[Value]| {
            FrozenVessel::from_rows(std::slice::from_ref(vessel), environments, facts)
                .map(|read| read.into_iter().next().map(|read| read.image))
        };
        let pinned = docker_recipe(DockerImage::Pinned { reference: "tag".into() });
        let built = docker_recipe(DockerImage::Built);
        let direct = serde_json::json!({"repo_default_dir": "/work"});
        let cloud = serde_json::json!({
            "image": {"Pinned": {"reference": "registry/image@sha256:digest"}},
            "size": {"cpus": 2, "memory_bytes": 1, "disk_bytes": 1}, "lifetime_cap_seconds": null, "env": {}, "probe_needs": []
        });
        let requested = vessel("Requested", None);
        let realised = vessel("Realised", Some("env"));
        for (recipe, expected) in [
            (&pinned, VesselImage::Pinned("tag".into())),
            (&built, VesselImage::None),
            (&direct, VesselImage::None),
            (&cloud, VesselImage::None),
        ] {
            let environments = [environment("home-a", "Realised", &serde_json::json!({})), environment("home-b", "Realised", recipe)];
            for vessel in [&requested, &realised] {
                assert_eq!(image(vessel, &environments, &[]).expect("rows"), Some(expected.clone()));
            }
        }
        let fact = |home: &str| serde_json::json!({"resource.home": home, "resource.name": "env", "local_image_id": format!("id-{home}"), "registry_digest": null});
        let environments = [environment("home-b", "Realised", &built)];
        assert_eq!(
            image(&realised, &environments, &[fact("home-a"), fact("home-b")]).expect("rows"),
            Some(VesselImage::Launched { local: Some("id-home-b".into()), registry: None })
        );
        assert_eq!(image(&realised, &[], &[]).expect("rows"), Some(VesselImage::MissingEnvironment("env".into())));
        assert_eq!(image(&requested, &[], &[]).expect("rows"), Some(VesselImage::None));
        assert_eq!(image(&requested, &[environment("home-b", "Gone", &pinned)], &[]).expect("rows"), Some(VesselImage::None));
        assert_eq!(image(&vessel("Gone", None), &environments, &[]).expect("rows"), None);
        let unknown = [environment("home-b", "Realised", &serde_json::json!({"something": "else"}))];
        assert!(image(&realised, &unknown, &[]).expect_err("no provider's recipe").contains("env"));
        assert!(image(&serde_json::json!({}), &[], &[]).is_err(), "a row names its vessel");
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

    /// A live convoy whose one crew pins a skill at revision `1111…`.
    fn frozen_convoy(name: &str) -> FrozenConvoy {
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
        let workflow = WorkflowSnapshot {
            cascade: None,
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
            vessels: vec![VesselRequirement::builder().name("work".into()).crew(vec![crew]).build()],
        };
        let spec = ConvoySpec::builder().project_ref("fleet".into()).workflow_ref("single-agent".into()).build();
        FrozenConvoy { name: name.to_owned(), workflow_ref: "single-agent".into(), admission: AdmissionDocument::of(name, &spec, workflow) }
    }

    impl FrozenConvoy {
        fn work(&mut self) -> &mut VesselRequirement {
            &mut self.admission.workflow_snapshot.vessels[0]
        }

        fn skill(&mut self) -> &mut SkillCatalogEntry {
            &mut self.work().crew[0].skills.selected[0]
        }
    }

    // The check reads each live convoy's admission from its row, whatever else ended ones hold. An
    // admission that does not decode is refused, naming the convoy, and so is a row without one.
    #[test]
    fn live_convoys_are_read_from_the_tables_rows() {
        let convoy = frozen_convoy("governor");
        let row = |state: &str, admission: Value| {
            serde_json::json!({"resource.home": "kiwi", "resource.name": "governor", "state": state,
                "workflow_ref": "single-agent", "admission": admission})
        };
        let admission = Value::String(STANDARD.encode(convoy.admission.encode().expect("admission")));
        let unreadable = Value::String(STANDARD.encode(b"not cbor"));
        // The open one with no admission has started no crew, so it froze nothing (#5633).
        let rows = [row("Delivered", unreadable.clone()), row("Open", admission), row("Retired", Value::Null), row("Open", Value::Null)];
        assert_eq!(FrozenConvoy::from_rows(&rows).expect("rows"), [convoy]);
        for admission in [unreadable, Value::String("!".into())] {
            assert!(FrozenConvoy::from_rows(&[row("Open", admission)]).is_err());
        }
    }

    // #2875: a generation change that cannot fetch a governor's old pin refuses
    // the roll, even if the new generation's own skill revision is available.
    #[tokio::test]
    async fn missing_frozen_skill_revision_refuses_and_satisfiable_store_passes() {
        let convoys = [frozen_convoy("governor")];
        let good =
            check(&[], &convoys, &[], &BTreeSet::new(), &Supply { revision: "1".repeat(40), image_available: true }).await.expect("check");
        assert!(good.failures.is_empty(), "{:?}", good.failures);
        assert_eq!(good.live_convoys, 1);
        assert_eq!(good.skills.checked, 1);
        let bad =
            check(&[], &convoys, &[], &BTreeSet::new(), &Supply { revision: "2".repeat(40), image_available: true }).await.expect("check");
        assert_eq!(bad.skills.unsatisfied, 1);
        assert_eq!(bad.failures.len(), 1);
        assert!(bad.failures[0].contains("Convoy/governor") && bad.failures[0].contains(&"1".repeat(40)));
    }

    // A decodable frozen snapshot cannot keep a startup-tombstoned builtin executable.
    #[tokio::test]
    async fn a_live_convoy_of_a_retired_builtin_is_refused() {
        let convoys = [frozen_convoy("governor")];
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        let report = check(&[], &convoys, &[], &BTreeSet::from(["single-agent".into()]), &supply).await.expect("check");
        assert_eq!(report.workflow.unsatisfied, 1);
        assert!(report.failures[0].contains("single-agent") && report.failures[0].contains("tombstone"));
        assert!(check(&[], &convoys, &[], &BTreeSet::from(["another".into()]), &supply).await.expect("check").failures.is_empty());
    }

    // A placed vessel's exact image identity stays required after admission, and so does the
    // definition of each credential its work was granted.
    #[tokio::test]
    async fn images_and_grants_are_the_frozen_vessels() {
        let mut convoys = [frozen_convoy("governor")];
        convoys[0].work().credential_refs = BTreeSet::from(["bot".into()]).into_iter().collect();
        let spec: CredentialSpecSpec = serde_json::from_value(
            serde_json::json!({"consumer":{"adapter":"gh"}, "source":{"kind":"file","path":"/test/token"},"lifecycle":"static"}),
        )
        .expect("credential");
        let inventory = [document::<CredentialSpec>("bot", spec, None)];
        let digest = format!("registry.example/crew@sha256:{}", "a".repeat(64));
        let vessels = [vessel(VesselImage::Launched { local: None, registry: Some(digest.clone()) })];
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        let report = check(&inventory, &convoys, &vessels, &BTreeSet::new(), &supply).await.expect("check");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        assert_eq!(report.grants.checked, 1);
        let other = [FrozenVessel { convoy: "another".into(), ..vessels[0].clone() }];
        let report = check(&inventory, &convoys, &other, &BTreeSet::new(), &supply).await.expect("check");
        assert_eq!(report.images.checked, 0, "another convoy's vessel is not this one's");
        let report = check(&[], &convoys, &vessels, &BTreeSet::new(), &supply).await.expect("check");
        assert_eq!(report.grants.unsatisfied, 1);
        assert!(report.failures[0].contains("bot"));
        let report =
            check(&inventory, &convoys, &vessels, &BTreeSet::new(), &Supply { image_available: false, ..supply }).await.expect("check");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains(&digest));
    }

    /// The host a frozen convoy's vessel is placed on.
    fn placed_host() -> Vec<Value> {
        use flotilla_resources::{Host, HostSpec};
        vec![document::<Host>("host-b", HostSpec::default(), None)]
    }

    // #2933: a merged convoy placed on B passes on A, whatever A holds of its environment;
    // B checks its image and refuses a genuinely missing environment.
    #[tokio::test(start_paused = true)]
    async fn frozen_images_follow_placement_across_two_host_inventories() {
        let inventory = placed_host();
        let mut convoys = [frozen_convoy("governor")];
        let supply = Supply { revision: "1".repeat(40), image_available: true };
        let missing = [vessel(VesselImage::MissingEnvironment("environment".into()))];
        let pinned = [vessel(VesselImage::Pinned("frozen-tag".into()))];
        // A's merged inventory holds B's host as B's copy.
        let host_a: Vec<_> = inventory.iter().cloned().map(|document| replica_of(document, "root-b")).collect();
        for vessels in [&missing, &pinned] {
            let report = check(&host_a, &convoys, vessels, &BTreeSet::new(), &supply).await.expect("A checks merged inventory");
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert_eq!(report.images.checked, 0);
            assert_eq!(report.validated_elsewhere.len(), 1);
            assert!(report.validated_elsewhere[0].contains("validated on the host that holds it (host-b)"));
            // Delegated references must be visible in the CLI's JSON report.
            let json_report = serde_json::to_value(&report).expect("serialized report");
            assert_eq!(json_report["validated_elsewhere"][0], report.validated_elsewhere[0]);
            assert_eq!(report.skills.checked, 1);
            assert_eq!(report.workflow.checked, 1);
        }
        // Portable references still use candidate supply and merged definitions.
        convoys[0].work().credential_refs = BTreeSet::from(["missing".into()]).into_iter().collect();
        let report = check(
            &host_a,
            &convoys,
            &pinned,
            &BTreeSet::from(["single-agent".into()]),
            &Supply { revision: "2".repeat(40), image_available: false },
        )
        .await
        .expect("portable checks on A");
        assert_eq!(report.images.unsatisfied, 0);
        assert_eq!(report.skills.unsatisfied, 1);
        assert_eq!(report.workflow.unsatisfied, 1);
        assert_eq!(report.grants.unsatisfied, 1);
        let convoys = [frozen_convoy("governor")];
        let report = check(&inventory, &convoys, &missing, &BTreeSet::new(), &supply).await.expect("B checks missing Environment");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains("frozen Environment"));
        let report = check(&inventory, &convoys, &pinned, &BTreeSet::new(), &supply).await.expect("B checks image");
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        let report = check(&inventory, &convoys, &pinned, &BTreeSet::new(), &Supply { image_available: false, ..supply })
            .await
            .expect("B refuses unavailable image");
        assert_eq!(report.images.unsatisfied, 1);
    }

    // Placement/provenance property: only a host known to be another defers its vessels' images;
    // this host and unknown ownership still refuse missing state. Generators cover local, replica
    // and absent Host records and each image that can fail.
    #[hegel::test]
    fn image_scope_requires_positive_remote_placement(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let host_source = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let image = match tc.draw(gs::integers::<usize>().min_value(0).max_value(2)) {
            0 => VesselImage::MissingEnvironment("environment".into()),
            1 => VesselImage::Launched { local: Some("frozen-id".into()), registry: None },
            _ => VesselImage::Pinned("frozen-tag".into()),
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let mut inventory = placed_host();
            if host_source == 1 {
                inventory[0]["metadata"]["annotations"]["flotilla.work/origin-root"] = serde_json::json!("root-b");
            } else if host_source == 2 {
                inventory[0]["metadata"]["name"] = serde_json::json!("unrelated-host");
            }
            let supply = Supply { revision: "1".repeat(40), image_available: false };
            let report = check(&inventory, &[frozen_convoy("governor")], &[vessel(image)], &BTreeSet::new(), &supply).await.expect("check");
            let remote = host_source == 1;
            assert_eq!(report.validated_elsewhere.len(), usize::from(remote));
            assert_eq!(report.images.checked, usize::from(!remote));
            assert_eq!(report.images.unsatisfied, usize::from(!remote));
            assert_eq!(report.failures.len(), usize::from(!remote));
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
                stderr: "Error: No such image: absent".into(),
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
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let local = format!("sha256:{}", "a".repeat(64));
            let registry = format!("registry.example/crew@sha256:{}", "b".repeat(64));
            let held = if cached { local.clone() } else { format!("sha256:{}", "c".repeat(64)) };
            let held = serde_json::json!({"cache-a":[held]});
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
    // it checks. Generates none to four vessels of this host, each naming its image by local ID,
    // by local ID and registry digest, by registry digest, or by its environment's tag, with a
    // registry that holds the image or does not.
    #[hegel::test]
    fn an_engine_that_never_answers_reads_as_no_engine(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let vessels = (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(4)))
            .map(|_| {
                let local = Some(format!("sha256:{}", "a".repeat(64)));
                let registry = Some(format!("registry.example/crew@sha256:{}", "b".repeat(64)));
                vessel(match tc.draw(gs::integers::<usize>().min_value(0).max_value(3)) {
                    0 => VesselImage::Launched { local, registry: None },
                    1 => VesselImage::Launched { local, registry },
                    2 => VesselImage::Launched { local: None, registry },
                    _ => VesselImage::Pinned("crew:tag".into()),
                })
            })
            .collect::<Vec<_>>();
        let registry = if tc.draw(gs::booleans()) { Answer::Yes } else { Answer::No };
        let inventory = placed_host();
        // The crew's skills are another check's, with Git behind it.
        let mut convoys = [frozen_convoy("governor")];
        convoys[0].work().crew[0].skills.selected.clear();
        let checked = |engine: Answer| {
            let (inventory, convoys, vessels) = (&inventory, &convoys, &vessels);
            async move {
                let runner = Arc::new(DockerCli { engine, registry });
                let images = flotilla_environment::environment::command_image_cache(runner.clone());
                let options = super::super::ValidationOptions::default();
                let probes = CandidateProbes::new(&options, inventory, runner, images.as_ref());
                let started = tokio::time::Instant::now();
                let report = check(inventory, convoys, vessels, &BTreeSet::new(), &probes).await.expect("check");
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

        let convoys = (0..5)
            .map(|index| {
                let mut convoy = frozen_convoy(&format!("convoy-{index}"));
                convoy.skill().repository = repository.to_owned();
                convoy.skill().revision = pins[index % 2].clone();
                convoy
            })
            .collect::<Vec<_>>();
        let options = super::super::ValidationOptions { sources: Some(supply), ..Default::default() };
        let runner = Arc::new(CountingGit::default());
        let images = flotilla_environment::environment::command_image_cache(runner.clone());
        let probes = CandidateProbes::new(&options, &[], runner.clone(), images.as_ref());
        let report = check(&[], &convoys, &[], &BTreeSet::new(), &probes).await.expect("check");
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

    // ADR 0062: on the engine a composed Environment's build is a demand, not an ImageBuild
    // document: a running vessel's recorded identity is probed with no build in
    // the inventory, and a vessel whose image is not yet built has nothing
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

        let inventory = placed_host();
        let convoys = [frozen_convoy("governor")];
        let unavailable = Supply { revision: "1".repeat(40), image_available: false };
        let available = Supply { revision: "1".repeat(40), image_available: true };
        let report = check(&inventory, &convoys, &[vessel(VesselImage::None)], &BTreeSet::new(), &unavailable).await.expect("unrealised");
        assert!(report.failures.is_empty(), "an unrealised composed image has nothing frozen: {:?}", report.failures);
        assert_eq!(report.images.checked, 0);
        let running = [vessel(VesselImage::Launched { local: Some(local.clone()), registry: Some(registry.clone()) })];
        let report = check(&inventory, &convoys, &running, &BTreeSet::new(), &available).await.expect("running");
        assert!(report.failures.is_empty(), "a running composed image passes without an ImageBuild: {:?}", report.failures);
        assert_eq!(report.images.checked, 1);
        let report = check(&inventory, &convoys, &running, &BTreeSet::new(), &unavailable).await.expect("missing");
        assert_eq!(report.images.unsatisfied, 1);
        assert!(report.failures[0].contains(&registry), "{:?}", report.failures);
    }

    // Generated property over none to six live convoys, each with a valid or missing skill pin, a
    // missing grant or none, and a sound or malformed snapshot: the check refuses once for each
    // unsatisfied reference.
    #[hegel::test]
    fn every_unsatisfied_reference_is_one_failure(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let mut convoys = Vec::new();
        let mut expected = 0;
        for index in 0..tc.draw(gs::integers::<usize>().min_value(0).max_value(6)) {
            let mut convoy = frozen_convoy(&format!("convoy-{index}"));
            if tc.draw(gs::booleans()) {
                convoy.skill().revision = "2".repeat(40);
                expected += 1;
            }
            if tc.draw(gs::booleans()) {
                convoy.work().credential_refs = BTreeSet::from(["missing".into()]).into_iter().collect();
                expected += 1;
            }
            if tc.draw(gs::booleans()) {
                convoy.work().depends_on = vec!["undeclared".into()];
                expected += 1;
            }
            convoys.push(convoy);
        }
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let supply = Supply { revision: "1".repeat(40), image_available: true };
            let report = check(&[], &convoys, &[], &BTreeSet::new(), &supply).await.expect("check");
            assert_eq!(report.live_convoys, convoys.len());
            assert_eq!(report.failures.len(), expected, "{:?}", report.failures);
        });
    }
}
