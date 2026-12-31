use crate::{
    convoy_admission::ConvoyStartTask,
    repository_inspection::{RepositoryInspection, RepositoryInspector},
};
use async_trait::async_trait;
use flotilla_resources::RepositorySpec;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

// Shared boundary stand-in for repository inspection and asynchronous worker
// submission. Tests supply an inspector or retain queued tasks without a process.
#[derive(Default)]
pub(crate) struct TestProjectOperations {
    pub inspector: Option<Arc<dyn RepositoryInspector>>,
    pub identity_resolutions: AtomicUsize,
    pub available: AtomicBool,
    pub inspections: AtomicUsize,
    /// The remote every inspected checkout reports; without one, inspection is unexpected.
    pub checkout_remote: Option<String>,
    pub tasks: std::sync::Mutex<Vec<ConvoyStartTask>>,
    /// The clones Projects follow, as a host's `project-bootstraps.toml` holds them.
    pub followed: std::sync::Mutex<Vec<flotilla_config::FollowedBootstrap>>,
    /// The standing roles last sent for each project.
    pub declared: std::sync::Mutex<std::collections::BTreeMap<String, Vec<flotilla_resources::DeclaredRole>>>,
}
#[async_trait]
impl crate::project_ops::ProjectOperations for TestProjectOperations {
    async fn image_check(
        &self,
        _: &flotilla_protocol::image_check::ImageCheckRequest,
    ) -> Result<flotilla_protocol::image_check::ImageCheckReport, String> {
        panic!("no image checks")
    }
    async fn image_build_retry(&self, _: &str) -> Result<String, String> {
        panic!("no image build retries")
    }
    async fn declare_standing_roles(
        &self,
        _: &str,
        project: &str,
        roles: Vec<flotilla_resources::DeclaredRole>,
    ) -> Result<crate::project_ops::RolesTaken, crate::project_ops::StandingRolesNotDeclared> {
        self.declared.lock().unwrap().insert(project.to_owned(), roles);
        Ok(Default::default())
    }
    async fn home_named(&self, home: &str) -> String {
        home.to_owned()
    }
    fn standing_roles_taken(&self, _: &str, project: &str, roles: &[flotilla_resources::DeclaredRole]) -> bool {
        self.declared.lock().unwrap().get(project).is_some_and(|declared| declared == roles)
    }
    async fn read_roles_elsewhere(&self, _: &str, _: &str) -> Result<Vec<crate::project_ops::RolesReadAt>, String> {
        Ok(Vec::new())
    }
    async fn resolve_repository_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        RepositorySpec::remote(remote)
    }
    fn spawn_convoy_start(&self, task: ConvoyStartTask) -> bool {
        if !self.available.load(Ordering::SeqCst) {
            return false;
        }
        self.tasks.lock().unwrap().push(task);
        true
    }

    fn remember_bootstrap_checkout(&self, _inspection: &RepositoryInspection) -> Result<(), String> {
        Ok(())
    }
    fn followed_bootstraps(&self) -> Result<Vec<flotilla_config::FollowedBootstrap>, String> {
        Ok(self.followed.lock().unwrap().clone())
    }
    fn follow_bootstrap(&self, followed: flotilla_config::FollowedBootstrap) -> Result<(), String> {
        let mut records = self.followed.lock().unwrap();
        records.retain(|existing| existing.namespace != followed.namespace || existing.name != followed.name);
        records.push(followed);
        Ok(())
    }
    fn observation_roots(&self) -> Result<Vec<std::path::PathBuf>, String> {
        Ok(Vec::new())
    }
    async fn repository_inspector(&self) -> Result<Arc<dyn RepositoryInspector>, String> {
        self.inspector.clone().ok_or_else(|| "unexpected repository_inspector".into())
    }
    // Stand-in for Git inspection I/O; checkout persistence uses real stores.
    async fn inspect_repository_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        let url = self.checkout_remote.as_deref().ok_or_else(|| "unexpected inspect_repository_path".to_string())?;
        self.inspections.fetch_add(1, Ordering::SeqCst);
        Ok(RepositoryInspection {
            spec: RepositorySpec::remote(url)?,
            checkout: crate::repository_inspection::LocalCheckoutInspection {
                path: path.into(),
                host_ref: "host".into(),
                git_ref: "main".into(),
                is_main: true,
            },
            transport_url: Some(url.into()),
            replaces_prior_repository: false,
        })
    }
    async fn resolve_forge_identity_in(&self, _namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        self.identity_resolutions.fetch_add(1, Ordering::SeqCst);
        Ok(spec)
    }
    async fn forge_identity_in(&self, _namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        self.identity_resolutions.fetch_add(1, Ordering::SeqCst);
        Ok(spec)
    }
}

impl TestProjectOperations {
    pub fn with_inspector(inspector: Arc<dyn RepositoryInspector>) -> Self {
        Self { inspector: Some(inspector), ..Self::default() }
    }
}

/// The engine's readings as a daemon installs them, its environments, clones and checkouts with
/// none held, shared: building a store per table or hegel case is slow.
pub(crate) fn no_held_checkouts() -> &'static Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads> {
    static READS: std::sync::OnceLock<Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>> = std::sync::OnceLock::new();
    READS.get_or_init(|| flotilla_provisioning_testkit::EngineFixture::default().reads())
}

/// Every kind admission reads, served from `engine`'s surface as the composition root fills them.
pub(crate) fn kinds_of(engine: &flotilla_provisioning_testkit::EngineReads) -> crate::kinds::AdmissionKinds {
    let reads = &engine.reads;
    crate::kinds::AdmissionKinds {
        projects: reads.listed(),
        repositories: reads.listed(),
        forges: reads.listed(),
        hosts: reads.listed(),
        fulfilment_kinds: reads.listed(),
        workflow_templates: reads.listed(),
        crew_defaults: reads.listed(),
        designations: reads.listed(),
        credential_grants: reads.listed(),
        credentials: reads.listed(),
        image_layers: reads.listed(),
        change_requests: reads.listed(),
        crews: engine.lifecycle(),
        dispatch_weights: reads.listed(),
    }
}

/// [`kinds_of`] a home that admits convoys: its crews are read beside its convoys.
pub(crate) fn home_kinds(home: &flotilla_engine_convoys_testkit::EngineHome) -> crate::kinds::AdmissionKinds {
    crate::kinds::AdmissionKinds { crews: Arc::clone(home.convoys.reads()), ..kinds_of(&home.engine) }
}
