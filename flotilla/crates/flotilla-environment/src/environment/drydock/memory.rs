//! An in-memory drydock: the provider API over a table of environments and
//! exposures, with observation streams the test hands in.
use super::api::*;
use async_trait::async_trait;
use futures::stream::BoxStream;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub(crate) struct MemoryApi {
    pub declaration: Mutex<ProviderDeclaration>,
    pub environments: Mutex<BTreeMap<String, Environment>>,
    pub inwards: Mutex<BTreeMap<(String, String), Inward>>,
    pub outwards: Mutex<BTreeMap<(String, String), Outward>>,
    pub egress: Mutex<BTreeMap<String, EgressCaptureRequest>>,
    /// Each observe call's cursor.
    pub cursors: Mutex<Vec<Option<String>>>,
    /// Whether it tells of a change in its declaration, as a drydockd before that did not.
    pub tells_declarations: std::sync::atomic::AtomicBool,
    /// Tells of room, as a drydockd before that did not: none, and it does not know the question.
    pub room: Mutex<Option<tokio::sync::broadcast::Sender<()>>>,
    /// How often it was asked to.
    pub asked_room: std::sync::atomic::AtomicU32,
    /// What each observe call returns; an empty queue answers a closed stream error.
    pub streams: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<ObservationStream>>,
    /// How many of the next outward exposures are made with their answer lost.
    pub lost_outwards: Mutex<u32>,
    /// How many of the next provisions, and egress captures, are done with their answer lost.
    pub lost_provisions: Mutex<u32>,
    pub lost_captures: Mutex<u32>,
    /// Why an outward exposure or a capture it is given does not stand; none, and it does.
    pub unready: Mutex<Option<ExposureError>>,
    /// Who it reports owning the mounts of what it makes. Only an inspect states mounts.
    pub mounts_owner: Mutex<Option<flotilla_resources::EnvironmentUser>>,
    /// Refuse each provision with this reason, having left this.
    pub refuse_provision: Mutex<Option<(ProtocolErrorKind, String, Left)>>,
    /// Every prepare request, in order.
    pub prepares: Mutex<Vec<PrepareRequest>>,
    pub provisions: Mutex<Vec<ProvisionRequest>>,
    /// Every suspend, and resume with its token, in order.
    pub power: Mutex<Vec<String>>,
    /// Why it does not answer the next listing of its instances.
    pub unlisted: Mutex<Option<String>>,
    pub agent_socket: std::path::PathBuf,
    /// The user it reports its environments' images declare.
    pub image_user: Mutex<Option<String>>,
    next: Mutex<u64>,
}

impl MemoryApi {
    /// An instance named `provider`, ready, and the sender its observe calls read.
    pub fn new(provider: &str, agent_socket: std::path::PathBuf) -> (Arc<Self>, tokio::sync::mpsc::Sender<ObservationStream>) {
        let (streams, receiver) = tokio::sync::mpsc::channel(4);
        let api = Self {
            declaration: Mutex::new(ProviderDeclaration {
                module: provider.into(),
                capabilities: Capabilities {
                    workspace_root: "/workspace".into(),
                    fallback_runner: false,
                    host_filesystem: false,
                    storage: Vec::new(),
                    remaps_users: None,
                    egress: None,
                    suspend_resume: false,
                    suspend_preserves_memory: None,
                    semantics: Semantics::default(),
                },
                readiness: Readiness::Ready,
                storage_host: None,
                devices: Vec::new(),
                device_choices: None,
            }),
            environments: Default::default(),
            inwards: Default::default(),
            outwards: Default::default(),
            egress: Default::default(),
            cursors: Default::default(),
            tells_declarations: true.into(),
            room: Default::default(),
            asked_room: Default::default(),
            streams: tokio::sync::Mutex::new(receiver),
            refuse_provision: Default::default(),
            lost_outwards: Default::default(),
            lost_provisions: Default::default(),
            lost_captures: Default::default(),
            unready: Default::default(),
            mounts_owner: Default::default(),
            prepares: Default::default(),
            provisions: Default::default(),
            power: Default::default(),
            unlisted: Default::default(),
            agent_socket,
            image_user: Mutex::new(Some("1234:1234".into())),
            next: Default::default(),
        };
        (Arc::new(api), streams)
    }

    fn environment(&self, provider: &str, id: &str) -> ApiResult<Environment> {
        self.environments
            .lock()
            .expect("environments")
            .get(id)
            .filter(|environment| environment.provider == provider)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("environment {id}")))
    }
}

/// Whether this answer is one of those `left` to lose.
fn lose(left: &Mutex<u32>) -> bool {
    let mut left = left.lock().expect("answers to lose");
    let lost = *left > 0;
    *left = left.saturating_sub(1);
    lost
}

#[async_trait]
impl ProviderApi for MemoryApi {
    async fn hello(&self) -> ApiResult<Hello> {
        let module = self.declaration.lock().expect("declaration").module.clone();
        Ok(Hello {
            compatible: true,
            host_version: "memory-1".into(),
            loadable_modules: vec![LoadableModule { name: module, version: "module-1".into() }],
            tells_declarations: self.tells_declarations.load(std::sync::atomic::Ordering::Relaxed),
        })
    }
    async fn providers(&self) -> ApiResult<Vec<Instance>> {
        if let Some(reason) = self.unlisted.lock().expect("unlisted").take() {
            return Err(ApiError::Unanswered(reason));
        }
        let module = self.declaration.lock().expect("declaration").module.clone();
        Ok(vec![Instance { name: module.clone(), module }])
    }
    async fn provider(&self, provider: &str) -> ApiResult<ProviderDeclaration> {
        let declaration = self.declaration.lock().expect("declaration").clone();
        if declaration.module != provider {
            return Err(ApiError::not_found(format!("provider {provider}")));
        }
        Ok(declaration)
    }
    async fn prepare(&self, provider: &str, request: &PrepareRequest) -> ApiResult<Prepared> {
        self.prepares.lock().expect("prepares").push(request.clone());
        // Drydock refuses a prepare while the instance is not ready, with its reason.
        match &self.declaration.lock().expect("declaration").readiness {
            Readiness::Ready => {}
            Readiness::MissingTool { reason } | Readiness::MissingCredential { reason } | Readiness::VersionMismatch { reason } => {
                return Err(ApiError::NotReady(reason.clone()))
            }
            Readiness::Unknown { reason } | Readiness::ParentNotReady { reason, .. } => {
                return Err(ApiError::protocol(ProtocolErrorKind::Unavailable, "not ready", reason.clone()))
            }
        }
        Ok(Prepared {
            provider: provider.into(),
            id: format!("prepared-{}", request.image_digest.len()),
            platform: request.platform.clone().unwrap_or_else(|| Platform::new("linux", "amd64")),
            image_digest: request.image_digest.clone(),
            tools_digest: request.tools_digest.clone(),
            image_user: None,
        })
    }
    async fn provision(&self, provider: &str, request: &ProvisionRequest) -> Result<Provisioned, ProvisionError> {
        if let Some((kind, reason, left)) = self.refuse_provision.lock().expect("refusal").clone() {
            return Err(ProvisionError { error: ApiError::protocol(kind, "refused", reason), left });
        }
        self.provisions.lock().expect("provisions").push(request.clone());
        let mut environments = self.environments.lock().expect("environments");
        if let Some(existing) = environments.values().find(|e| e.provider == provider && e.label.as_deref() == Some(&request.label)) {
            return Ok(Provisioned::Existing(Environment { mounts: None, ..existing.clone() }));
        }
        let owner = *self.mounts_owner.lock().expect("mounts owner");
        let mut next = self.next.lock().expect("next");
        *next += 1;
        let environment = Environment {
            id: format!("backing-{next}"),
            label: Some(request.label.clone()),
            provider: provider.into(),
            state: Observation::Running,
            platform: Some(request.prepared.platform.clone()),
            mounts: Some(request.mounts.iter().map(|mount| Mounted { target: mount.target.clone(), owner }).collect()),
            image_user: self.image_user.lock().expect("image user").clone(),
            resources: None,
            timestamp: None,
        };
        environments.insert(environment.id.clone(), environment.clone());
        if lose(&self.lost_provisions) {
            return Err(ProvisionError { error: ApiError::Unanswered("connection reset".into()), left: Left::Unknown });
        }
        Ok(Provisioned::Created(environment))
    }
    async fn list(&self, provider: &str) -> ApiResult<Vec<Environment>> {
        Ok(self
            .environments
            .lock()
            .expect("environments")
            .values()
            .filter(|e| e.provider == provider)
            .map(|e| Environment { mounts: None, ..e.clone() })
            .collect())
    }
    async fn inspect(&self, provider: &str, id: &str) -> ApiResult<Environment> {
        self.environment(provider, id)
    }
    async fn destroy(&self, _: &str, id: &str) -> ApiResult<()> {
        self.environments.lock().expect("environments").remove(id);
        Ok(())
    }
    async fn suspend(&self, provider: &str, id: &str) -> ApiResult<ResumeToken> {
        self.environment(provider, id)?;
        self.power.lock().expect("power").push(format!("suspend {id}"));
        Ok(ResumeToken { token: format!("token-of-{id}") })
    }
    async fn resume(&self, provider: &str, id: &str, token: &ResumeToken) -> ApiResult<()> {
        self.environment(provider, id)?;
        self.power.lock().expect("power").push(format!("resume {id} {}", token.token));
        Ok(())
    }
    async fn observe(&self, since: Option<&str>) -> ApiResult<ObservationStream> {
        self.cursors.lock().expect("cursors").push(since.map(str::to_owned));
        self.streams.lock().await.recv().await.ok_or_else(|| ApiError::Other("observation stream closed".into()))
    }
    async fn room(&self) -> ApiResult<BoxStream<'static, ApiResult<RoomFreed>>> {
        self.asked_room.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let room = self.room.lock().expect("room").as_ref().map(|room| room.subscribe());
        let room = room.ok_or_else(|| ApiError::not_found("unknown route"))?;
        Ok(Box::pin(futures::stream::unfold(room, |mut room| async move {
            room.recv().await.ok().map(|()| (Ok(RoomFreed { provider: "memory".into() }), room))
        })))
    }
    async fn put_inward(&self, provider: &str, id: &str, name: &str, request: &InwardRequest) -> ApiResult<Inward> {
        self.environment(provider, id)?;
        // The agent's exposure reaches the stand-in agent's socket; any other is a path of its own.
        let local = match &request.target {
            InwardTarget::Unix(_) if name == "agent" => self.agent_socket.display().to_string(),
            _ => format!("/exposures/{id}/{name}.sock"),
        };
        let inward = Inward { target: request.target.clone(), local: Local::Unix(local), error: None };
        self.inwards.lock().expect("inwards").insert((id.into(), name.into()), inward.clone());
        Ok(inward)
    }
    async fn inward(&self, provider: &str, id: &str, name: &str) -> ApiResult<Inward> {
        self.environment(provider, id)?;
        self.inwards.lock().expect("inwards").get(&(id.into(), name.into())).cloned().ok_or_else(|| ApiError::not_found(name.to_owned()))
    }
    async fn put_outward(&self, provider: &str, id: &str, name: &str, request: &OutwardRequest) -> ApiResult<Outward> {
        self.environment(provider, id)?;
        let outward = Outward { guest: request.guest.clone(), destination: request.destination.clone(), ready: true, error: None };
        let outward = match self.unready.lock().expect("unready").clone() {
            Some(error) => Outward { ready: false, error: Some(error), ..outward },
            None => outward,
        };
        self.outwards.lock().expect("outwards").insert((id.into(), name.into()), outward.clone());
        if lose(&self.lost_outwards) {
            return Err(ApiError::Unanswered("connection reset".into()));
        }
        Ok(outward)
    }
    async fn outward(&self, provider: &str, id: &str, name: &str) -> ApiResult<Outward> {
        self.environment(provider, id)?;
        self.outwards.lock().expect("outwards").get(&(id.into(), name.into())).cloned().ok_or_else(|| ApiError::not_found(name.to_owned()))
    }
    async fn put_egress(&self, provider: &str, id: &str, request: &EgressCaptureRequest) -> ApiResult<EgressCapture> {
        self.environment(provider, id)?;
        let declared = self.declaration.lock().expect("declaration").capabilities.egress.clone();
        if !declared.is_some_and(|egress| egress.routes.contains(&EgressRoute::TransparentProxy)) {
            return Err(ApiError::protocol(
                ProtocolErrorKind::Refused,
                "refused",
                "the provider does not declare the transparent_proxy route",
            ));
        }
        self.egress.lock().expect("egress").insert(id.into(), request.clone());
        if lose(&self.lost_captures) {
            return Err(ApiError::Unanswered("connection reset".into()));
        }
        let error = self.unready.lock().expect("unready").clone();
        Ok(EgressCapture { upstream: request.upstream.clone(), ready: error.is_none(), error })
    }
    async fn reach_kind(&self, provider: &str, id: &str) -> ApiResult<ReachKind> {
        self.environment(provider, id)?;
        Ok(ReachKind::Ssh)
    }
    async fn relay(&self, provider: &str, id: &str) -> ApiResult<ByteStream> {
        self.environment(provider, id)?;
        Err(ApiError::protocol(ProtocolErrorKind::Refused, "refused", "this vessel's reach is not a relay"))
    }
}
