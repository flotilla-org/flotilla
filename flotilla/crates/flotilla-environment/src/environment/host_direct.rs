//! Host adoption is an environment lifecycle, with no backing to create or kill.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use flotilla_protocol::{EnvironmentId, ImageId};

use super::{
    EnvironmentHandle, EnvironmentInput, EnvironmentProvider, PreparedEnvironment, ProvisionedEnvironment, ProvisionedMount, VesselError,
};
use crate::environment::{PrepareOpts, ProvisionOpts};
use flotilla_provider_runtime::CommandRunner;

/// Legacy handles require an image id even for image-free adoption.
const HOST_DIRECT_IMAGE_SENTINEL: &str = "host-direct:no-image";

pub struct HostDirectEnvironmentProvider {
    runner: Arc<dyn CommandRunner>,
    environment: HashMap<String, String>,
    owner: Arc<()>,
    handles: Mutex<HashMap<EnvironmentId, Arc<HostHandle>>>,
}

impl HostDirectEnvironmentProvider {
    pub fn new(runner: Arc<dyn CommandRunner>, environment: HashMap<String, String>) -> Self {
        Self { runner, environment, owner: Arc::new(()), handles: Mutex::new(HashMap::new()) }
    }
}

#[async_trait]
impl EnvironmentProvider for HostDirectEnvironmentProvider {
    async fn detect_readiness(&self) -> super::ProviderReadiness {
        super::ProviderReadiness::Ready
    }
    fn kind(&self) -> super::ProviderKind {
        super::ProviderKind::new(super::EnvironmentClass::HostDirect, "host-direct")
    }
    fn capabilities(&self) -> Option<super::ProviderCapabilities> {
        Some(Self::capability_declaration())
    }

    fn legacy_input(&self) -> Option<EnvironmentInput> {
        Some(EnvironmentInput::HostDirect)
    }

    fn detection(&self) -> Option<&dyn super::EnvironmentDetection> {
        Some(self)
    }

    async fn prepare(
        &self,
        spec: &flotilla_resources::EnvironmentSpec,
        _opts: &PrepareOpts,
    ) -> Result<PreparedEnvironment, super::EnvironmentProvisionError> {
        if Some(EnvironmentInput::of(spec)?) != self.legacy_input() {
            return Err("host-direct provider requires a host-direct spec".into());
        }
        Ok(PreparedEnvironment::new(&self.owner, ()))
    }

    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, super::EnvironmentProvisionError> {
        prepared.get::<()>(&self.owner)?;
        if !opts.tokens.is_empty()
            || !opts.provisioned_mounts.is_empty()
            || !opts.tools.is_empty()
            || opts.cpu_limit.is_some()
            || !opts.devices.is_empty()
        {
            return Err("host-direct adoption cannot install tokens, mounts, tools, devices, or resource limits".into());
        }
        let mut handles = self.handles.lock().expect("host adoption lock");
        handles.retain(|_, handle| !handle.detached.load(Ordering::Acquire));
        Ok(Arc::clone(handles.entry(id.clone()).or_insert_with(|| {
            Arc::new(HostHandle {
                backing_id: id.canonical_string(),
                detached: AtomicBool::new(false),
                id,
                runner: Arc::clone(&self.runner),
                environment: self.environment.clone(),
                image: ImageId::new(HOST_DIRECT_IMAGE_SENTINEL),
            })
        })) as EnvironmentHandle)
    }

    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        Ok(self
            .handles
            .lock()
            .expect("host adoption lock")
            .values()
            .filter(|handle| !handle.detached.load(Ordering::Acquire))
            .map(|handle| Arc::clone(handle) as EnvironmentHandle)
            .collect())
    }

    async fn destroy(&self, identity: &str) -> Result<(), String> {
        self.handles.lock().expect("host adoption lock").retain(|id, handle| {
            let matches = handle.backing_id == identity || id.as_str() == identity;
            if matches {
                handle.detached.store(true, Ordering::Release);
            }
            !matches
        });
        Ok(())
    }
}

struct HostHandle {
    backing_id: String,
    detached: AtomicBool,
    id: EnvironmentId,
    runner: Arc<dyn CommandRunner>,
    environment: HashMap<String, String>,
    image: ImageId,
}

#[async_trait]
impl ProvisionedEnvironment for HostHandle {
    /// A host backing is the host itself.
    fn provider_descriptor(&self) -> Option<flotilla_resources::EnvironmentProviderDescriptor> {
        None
    }
    fn capabilities(&self) -> super::ProviderCapabilities {
        HostDirectEnvironmentProvider::capability_declaration()
    }
    fn backing_id(&self) -> &str {
        &self.backing_id
    }

    fn id(&self) -> &EnvironmentId {
        &self.id
    }
    fn image(&self) -> &ImageId {
        &self.image
    }
    fn container_name(&self) -> Option<&str> {
        None
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        Vec::new()
    }
    async fn observe(&self) -> super::ProviderObservation {
        super::ProviderObservation::new(if self.detached.load(Ordering::Acquire) {
            super::ObservationState::Gone { cause: Some(super::GoneCause::DestroyedByRequest) }
        } else {
            super::ObservationState::Running
        })
    }

    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        Ok(self.environment.clone())
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        Arc::clone(&self.runner)
    }
    /// The host is the vessel: its agent works in process, through the host runner.
    fn agent(&self) -> Arc<dyn super::VesselAgent> {
        Arc::new(HostVesselAgent::new(Arc::clone(&self.runner)))
    }
    async fn destroy(&self) -> Result<(), String> {
        self.detached.store(true, Ordering::Release);
        Ok(())
    }
}

#[async_trait]
impl super::EnvironmentDetection for HostDirectEnvironmentProvider {
    async fn detect(
        &self,
        image: Option<&str>,
        _devices: &[String],
        context: &flotilla_provider_runtime::execution_context::ObservationContext,
        binary: &str,
        args: &[&str],
        scratch: &std::path::Path,
    ) -> Result<flotilla_provider_runtime::CommandOutput, super::VesselError> {
        if image.is_some() {
            return Err(super::VesselError::Refused("host-direct detection does not accept an image".into()));
        }
        super::detection::host_detection(self.runner.clone(), context, binary, args, scratch).await
    }
}

impl HostDirectEnvironmentProvider {
    fn capability_declaration() -> super::ProviderCapabilities {
        super::ProviderCapabilities {
            material_modes: vec![super::MaterialMode::Frozen, super::MaterialMode::Pushed, super::MaterialMode::Shared],
            checkout_strategies: vec![
                super::CheckoutStrategy::HostWorktree,
                super::CheckoutStrategy::HostClone,
                super::CheckoutStrategy::CloneInVessel,
            ],
            workspace_root: "/".into(),
            fallback_runner: true,
            receives_host_tools: false,
            per_vessel: false,
            egress_route: super::EgressRoute::Open,
            ..Default::default()
        }
    }
}

/// The agent of a vessel that is this host: commands and delivery through the host runner, as
/// [`super::vessel_ops::RunnerVesselAgent`]'s, and its files listed and followed, and directories
/// given to its user, in this process, as drydock's agent does in its vessel. Only this host's own vessel has it: a runner that
/// reaches another machine's files reads none of them here.
pub struct HostVesselAgent(super::vessel_ops::RunnerVesselAgent);

impl HostVesselAgent {
    /// `runner` runs on this host.
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self(super::vessel_ops::RunnerVesselAgent(runner))
    }
}

#[async_trait]
impl super::VesselAgent for HostVesselAgent {
    async fn ready(&self) -> Result<(), VesselError> {
        self.0.ready().await
    }
    async fn forward_socket(&self, guest: &std::path::Path) -> Result<std::path::PathBuf, VesselError> {
        self.0.forward_socket(guest).await
    }
    async fn push_tools(&self, tools: &[super::EnvironmentTool]) -> Result<(), VesselError> {
        self.0.push_tools(tools).await
    }
    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.0.commands()
    }
    async fn writable_base(&self) -> Result<std::path::PathBuf, VesselError> {
        self.0.writable_base().await
    }
    async fn stat(&self, path: &std::path::Path) -> Result<Option<super::EntryKind>, VesselError> {
        self.0.stat(path).await
    }
    async fn create_dir(&self, path: &std::path::Path, mode: u32) -> Result<(), VesselError> {
        self.0.create_dir(path, mode).await
    }
    async fn own_dir(&self, path: &std::path::Path) -> Result<(), VesselError> {
        Ok(tokio::fs::create_dir_all(path).await?)
    }
    async fn read(&self, path: &std::path::Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        self.0.read(path, limit).await
    }
    async fn write(&self, path: &std::path::Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        self.0.write(path, bytes, mode).await
    }
    async fn symlink(&self, path: &std::path::Path, target: &std::path::Path) -> Result<(), VesselError> {
        self.0.symlink(path, target).await
    }
    fn follows_files(&self) -> Result<bool, String> {
        Ok(cfg!(unix))
    }
    #[cfg(unix)]
    async fn list_dir(&self, path: &std::path::Path) -> Result<Option<Vec<super::DirEntry>>, VesselError> {
        Ok(super::host_files::list_dir(path).await?)
    }
    #[cfg(unix)]
    async fn entry(&self, path: &std::path::Path) -> Result<Option<super::DirEntry>, VesselError> {
        Ok(super::host_files::entry(path).await?)
    }
    #[cfg(unix)]
    async fn read_range(&self, path: &std::path::Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        Ok(super::host_files::read_range(path, start, len).await?)
    }
    #[cfg(unix)]
    async fn follow_file(&self, path: &std::path::Path, start: u64) -> Result<super::FileFollow, VesselError> {
        Ok(super::host_files::follow_file(path, start).await?)
    }
}
