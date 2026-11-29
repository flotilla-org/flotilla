use flotilla_store_memory::InMemoryBackend;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use flotilla_resources::{
    engine_records::{KindRecords, LogPosition, Record, Since},
    ApiPaths, InputMeta, LifecycleAuthority, NoStatusPatch, Resource, ResourceError, ResourceObject, StatusPatch,
};
use flotilla_store::{
    controller::{
        ControllerLoop, LabelJoinWatch, LabelMappedWatch, ReconcileErrorExhaustion, ReconcileErrorPolicy, ReconcileFailure,
        ReconcileOutcome, Reconciler, ResolverLabelMappedWatch,
    },
    ResourceBackend, TypedResolver,
};
use flotilla_store_testkit::fixtures::{resource_meta, TestLoopHarness};
use serde::{Deserialize, Serialize};
use tokio::{sync::Notify, time::timeout};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PrimaryResource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PrimarySpec {
    value: String,
}

impl Resource for PrimaryResource {
    type Spec = PrimarySpec;
    type Status = ();
    type StatusPatch = NoStatusPatch;

    const API_PATHS: ApiPaths = ApiPaths { group: "flotilla.work", version: "v1", plural: "test-primaries", kind: "TestPrimary" };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SecondaryResource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SecondarySpec {
    value: String,
}

impl Resource for SecondaryResource {
    type Spec = SecondarySpec;
    type Status = ();
    type StatusPatch = NoStatusPatch;

    const API_PATHS: ApiPaths = ApiPaths { group: "flotilla.work", version: "v1", plural: "test-secondaries", kind: "TestSecondary" };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FailureResource;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct FailureStatus {
    degraded: bool,
    message: Option<String>,
    consecutive_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MarkDegraded(ReconcileFailure);

impl StatusPatch<FailureStatus> for MarkDegraded {
    fn apply(&self, status: &mut FailureStatus) {
        status.degraded = true;
        status.message = Some(self.0.message.clone());
        status.consecutive_failures = self.0.consecutive_failures;
    }
}

impl Resource for FailureResource {
    type Spec = PrimarySpec;
    type Status = FailureStatus;
    type StatusPatch = MarkDegraded;

    const API_PATHS: ApiPaths = ApiPaths { group: "flotilla.work", version: "v1", plural: "test-failures", kind: "TestFailure" };
}

#[derive(Clone)]
struct BudgetedFailureReconciler {
    attempts: Arc<AtomicUsize>,
    persist_degraded: bool,
    wake_degraded: Arc<AtomicBool>,
}

impl Reconciler for BudgetedFailureReconciler {
    type Resource = FailureResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Err(ResourceError::other("provider registry unavailable"))
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        unreachable!("dependency failure should prevent reconcile")
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }

    fn reconcile_error_policy(&self) -> Option<ReconcileErrorPolicy> {
        Some(ReconcileErrorPolicy {
            max_consecutive_failures: 3,
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(40),
            exhaustion: ReconcileErrorExhaustion::Park,
        })
    }

    fn reconcile_degraded_patch(&self, _obj: &ResourceObject<Self::Resource>, failure: &ReconcileFailure) -> Option<MarkDegraded> {
        self.persist_degraded.then(|| MarkDegraded(failure.clone()))
    }

    fn is_reconcile_degraded(&self, obj: &ResourceObject<Self::Resource>) -> bool {
        obj.status.as_ref().is_some_and(|status| status.degraded)
    }

    async fn degraded_object_needs_reconcile(&self, _obj: &ResourceObject<Self::Resource>) -> Result<bool, ResourceError> {
        Ok(self.wake_degraded.swap(false, Ordering::SeqCst))
    }
}

#[derive(Clone)]
struct RecordingReconciler {
    reconciled: Arc<Mutex<Vec<String>>>,
    notify: Arc<Notify>,
}

impl RecordingReconciler {
    fn new(reconciled: Arc<Mutex<Vec<String>>>) -> Self {
        Self { reconciled, notify: Arc::new(Notify::new()) }
    }

    fn with_notify(reconciled: Arc<Mutex<Vec<String>>>, notify: Arc<Notify>) -> Self {
        Self { reconciled, notify }
    }
}

impl Reconciler for RecordingReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.reconciled.lock().expect("reconciled lock").push(obj.metadata.name.clone());
        self.notify.notify_one();
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }
}

#[derive(Clone)]
struct FailingObjectReconciler {
    failed_name: String,
    reconciled: Arc<Mutex<Vec<String>>>,
}

impl Reconciler for FailingObjectReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.reconciled.lock().expect("reconciled lock").push(obj.metadata.name.clone());
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        if obj.metadata.name == self.failed_name {
            return Err(ResourceError::other("object-specific teardown failure"));
        }
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        Some("flotilla.work/test-finalizer")
    }
}

#[derive(Clone)]
struct FinalizingReconciler {
    finalized: Arc<Mutex<Vec<String>>>,
}

impl Reconciler for FinalizingReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        self.finalized.lock().expect("finalized lock").push(obj.metadata.name.clone());
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        Some("flotilla.work/test-finalizer")
    }
}

#[derive(Clone)]
struct RacingFinalizerRemovalReconciler {
    finalized: Arc<Mutex<Vec<String>>>,
    primaries: TypedResolver<PrimaryResource>,
}

impl Reconciler for RacingFinalizerRemovalReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        self.finalized.lock().expect("finalized lock").push(obj.metadata.name.clone());
        let meta = InputMeta::from(&obj.metadata).without_finalizer("flotilla.work/test-finalizer");
        match self.primaries.update(&meta, &obj.metadata.resource_version, &obj.spec).await {
            Ok(_) | Err(ResourceError::NotFound { .. }) => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        Some("flotilla.work/test-finalizer")
    }
}

fn delete_synchronously<T: Resource>(resolver: TypedResolver<T>, name: String) {
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime for synchronous delete");
        runtime.block_on(async move {
            resolver.delete(&name).await.expect("synchronous delete should succeed");
        });
    });
    assert!(handle.join().is_ok(), "synchronous delete thread should not panic");
}

#[derive(Clone)]
struct RacingAttachReconciler {
    primaries: TypedResolver<PrimaryResource>,
    target: String,
    raced: Arc<AtomicBool>,
}

impl Reconciler for RacingAttachReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        if !self.raced.swap(true, Ordering::SeqCst) {
            delete_synchronously(self.primaries.clone(), self.target.clone());
        }
        Some("flotilla.work/test-finalizer")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatusfulResource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StatusfulSpec {
    value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StatusfulStatus {
    touched: bool,
}

enum TouchPatch {
    Touch,
}

impl StatusPatch<StatusfulStatus> for TouchPatch {
    fn apply(&self, status: &mut StatusfulStatus) {
        match self {
            Self::Touch => status.touched = true,
        }
    }
}

impl Resource for StatusfulResource {
    type Spec = StatusfulSpec;
    type Status = StatusfulStatus;
    type StatusPatch = TouchPatch;

    const API_PATHS: ApiPaths = ApiPaths { group: "flotilla.work", version: "v1", plural: "test-statusful", kind: "TestStatusful" };
}

#[derive(Clone)]
struct RacingStatusPatchReconciler {
    primaries: TypedResolver<StatusfulResource>,
    target: String,
    reconciled: Arc<Mutex<Vec<String>>>,
}

impl Reconciler for RacingStatusPatchReconciler {
    type Resource = StatusfulResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.reconciled.lock().expect("reconciled lock").push(obj.metadata.name.clone());
        if obj.metadata.name == self.target {
            delete_synchronously(self.primaries.clone(), obj.metadata.name.clone());
        }
        ReconcileOutcome::new(Some(TouchPatch::Touch))
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }
}

#[derive(Clone)]
struct RestartingSecondaryWatch {
    spawns: Arc<AtomicUsize>,
}

impl flotilla_store::controller::SecondaryWatch for RestartingSecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        _sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async move {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

#[derive(Clone)]
struct ExpiringSecondaryWatch {
    spawns: Arc<AtomicUsize>,
    expire: Arc<Notify>,
    spawned: Arc<Notify>,
}

impl flotilla_store::controller::SecondaryWatch for ExpiringSecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        _sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async move {
            let spawn = self.spawns.fetch_add(1, Ordering::SeqCst);
            self.spawned.notify_one();
            if spawn == 0 {
                self.expire.notified().await;
                return Err(ResourceError::WatchExpired {
                    requested_version: "1".to_string(),
                    compacted_through: Some("2".to_string()),
                    reason: "events through 2 were compacted".to_string(),
                });
            }
            std::future::pending().await
        })
    }
}

#[derive(Clone)]
struct FailingSecondaryWatch;

#[derive(Clone)]
struct FloodingSecondaryWatch {
    sent: Arc<AtomicUsize>,
}

impl flotilla_store::controller::SecondaryWatch for FloodingSecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async move {
            loop {
                sender.send("alpha".to_string()).await.map_err(|_| ResourceError::other("queue closed"))?;
                self.sent.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        })
    }
}

/// Asks for every primary each time `fire` is notified, as a change that names none of them does.
#[derive(Clone)]
struct EverySecondaryWatch {
    fire: Arc<Notify>,
}

impl flotilla_store::controller::SecondaryWatch for EverySecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async move {
            loop {
                self.fire.notified().await;
                sender.send_every();
            }
        })
    }
}

#[derive(Clone)]
struct BlockingFirstReconciler {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    first: Arc<AtomicBool>,
    reconciled: Arc<Mutex<Vec<String>>>,
}

impl Reconciler for BlockingFirstReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        if obj.metadata.name == "alpha" && self.first.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(())
    }

    fn reconcile(
        &self,
        obj: &ResourceObject<Self::Resource>,
        _: &Self::Prepared,
        _: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.reconciled.lock().expect("reconciled lock").push(obj.metadata.name.clone());
        ReconcileOutcome::new(None)
    }

    async fn run_finalizer(&self, _: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }
    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }
}

impl flotilla_store::controller::SecondaryWatch for FailingSecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        _sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async { Err(ResourceError::other("secondary watch failed")) })
    }
}

fn primary_meta(name: &str) -> InputMeta {
    resource_meta().name(name).call()
}

fn primary_meta_with_authority(name: &str, authority: LifecycleAuthority) -> InputMeta {
    primary_meta(name).with_lifecycle_authority(authority)
}

fn secondary_meta(name: &str, primary: &str) -> InputMeta {
    resource_meta().name(name).labels([("flotilla.work/primary".to_string(), primary.to_string())].into_iter().collect()).call()
}

fn grouped_primary_meta(name: &str, group: &str) -> InputMeta {
    resource_meta().name(name).labels([("flotilla.work/group".to_string(), group.to_string())].into_iter().collect()).call()
}

fn grouped_secondary_meta(name: &str, group: &str) -> InputMeta {
    resource_meta().name(name).labels([("flotilla.work/group".to_string(), group.to_string())].into_iter().collect()).call()
}

#[tokio::test]
async fn controller_loop_reconciles_existing_primary_objects_from_initial_list() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial list should reconcile alpha");

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_watches_survive_resume_on_a_generational_backend() {
    let backend = ResourceBackend::new(InMemoryBackend::observed());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let secondaries = backend.clone().using::<SecondaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(LabelMappedWatch::<SecondaryResource, PrimaryResource> {
                label_key: "flotilla.work/primary",
                _marker: std::marker::PhantomData,
            })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend: backend.clone(),
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("primary watch should resume within the store generation");

    {
        let mut reconciled = reconciled.lock().expect("reconciled lock");
        reconciled.clear();
    }

    secondaries
        .create(&secondary_meta("secondary-a", "alpha"), &SecondarySpec { value: "wake".to_string() })
        .await
        .expect("secondary create should succeed");

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("secondary watch should resume within the store generation");

    harness.shutdown().await;
}

#[tokio::test]
async fn resolver_label_mapped_watch_resumes_on_a_generational_observed_backend() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let observed = ResourceBackend::new(InMemoryBackend::observed());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let observed_secondaries = observed.clone().using::<SecondaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(ResolverLabelMappedWatch::<SecondaryResource, PrimaryResource> {
                label_key: "flotilla.work/primary",
                resolver: observed_secondaries.clone(),
                _marker: std::marker::PhantomData,
            })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial list should reconcile alpha");

    {
        let mut reconciled = reconciled.lock().expect("reconciled lock");
        reconciled.clear();
    }

    observed_secondaries
        .create(&secondary_meta("secondary-a", "alpha"), &SecondarySpec { value: "wake".to_string() })
        .await
        .expect("observed secondary create should succeed");

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("observed secondary watch should resume within the store generation");

    harness.shutdown().await;
}

#[tokio::test]
async fn label_mapped_watch_enqueues_primary_named_in_secondary_label() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let secondaries = backend.clone().using::<SecondaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(LabelMappedWatch::<SecondaryResource, PrimaryResource> {
                label_key: "flotilla.work/primary",
                _marker: std::marker::PhantomData,
            })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend: backend.clone(),
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().filter(|name| *name == "alpha").count() >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial list should reconcile alpha once");

    {
        let mut reconciled = reconciled.lock().expect("reconciled lock");
        reconciled.clear();
    }

    secondaries
        .create(&secondary_meta("secondary-a", "alpha"), &SecondarySpec { value: "wake".to_string() })
        .await
        .expect("secondary create should succeed");

    timeout(Duration::from_secs(1), async {
        loop {
            let hits = reconciled.lock().expect("reconciled lock").iter().filter(|name| *name == "alpha").count();
            if hits >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("secondary watch should enqueue alpha");

    harness.shutdown().await;
}

#[tokio::test]
async fn label_join_watch_enqueues_each_primary_sharing_the_label_value() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let secondaries = backend.clone().using::<SecondaryResource>("flotilla");
    primaries
        .create(&grouped_primary_meta("alpha", "convoy-a"), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("alpha create should succeed");
    primaries
        .create(&grouped_primary_meta("beta", "convoy-a"), &PrimarySpec { value: "two".to_string() })
        .await
        .expect("beta create should succeed");
    primaries
        .create(&grouped_primary_meta("gamma", "convoy-b"), &PrimarySpec { value: "three".to_string() })
        .await
        .expect("gamma create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(LabelJoinWatch::<SecondaryResource, PrimaryResource> {
                label_key: "flotilla.work/group",
                _marker: std::marker::PhantomData,
            })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend: backend.clone(),
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let reconciled = reconciled.lock().expect("reconciled lock").clone();
            let alpha_hits = reconciled.iter().filter(|name| *name == "alpha").count();
            let beta_hits = reconciled.iter().filter(|name| *name == "beta").count();
            let gamma_hits = reconciled.iter().filter(|name| *name == "gamma").count();
            if alpha_hits >= 1 && beta_hits >= 1 && gamma_hits >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial list should reconcile each primary once");

    {
        let mut reconciled = reconciled.lock().expect("reconciled lock");
        reconciled.clear();
    }

    secondaries
        .create(&grouped_secondary_meta("secondary-a", "convoy-a"), &SecondarySpec { value: "wake".to_string() })
        .await
        .expect("secondary create should succeed");

    timeout(Duration::from_secs(1), async {
        loop {
            let reconciled = reconciled.lock().expect("reconciled lock").clone();
            let alpha_hits = reconciled.iter().filter(|name| *name == "alpha").count();
            let beta_hits = reconciled.iter().filter(|name| *name == "beta").count();
            let gamma_hits = reconciled.iter().filter(|name| *name == "gamma").count();
            if alpha_hits >= 1 && beta_hits >= 1 && gamma_hits == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("join watch should wake both matching primaries and no non-matches");

    harness.shutdown().await;
}

#[tokio::test]
async fn duplicate_secondary_events_for_the_same_primary_are_deduped_per_burst() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let secondaries = backend.clone().using::<SecondaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(LabelMappedWatch::<SecondaryResource, PrimaryResource> {
                label_key: "flotilla.work/primary",
                _marker: std::marker::PhantomData,
            })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend: backend.clone(),
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().filter(|name| *name == "alpha").count() >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial list should reconcile alpha once");

    {
        let mut reconciled = reconciled.lock().expect("reconciled lock");
        reconciled.clear();
    }

    let secondary_a_meta = secondary_meta("secondary-a", "alpha");
    let secondary_b_meta = secondary_meta("secondary-b", "alpha");
    let secondary_a_spec = SecondarySpec { value: "wake-a".to_string() };
    let secondary_b_spec = SecondarySpec { value: "wake-b".to_string() };
    let create_a = secondaries.create(&secondary_a_meta, &secondary_a_spec);
    let create_b = secondaries.create(&secondary_b_meta, &secondary_b_spec);
    let (_a, _b) = tokio::join!(create_a, create_b);

    timeout(Duration::from_secs(1), async {
        loop {
            if !reconciled.lock().expect("reconciled lock").is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("secondary burst should wake alpha");

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reconciled.lock().expect("reconciled lock").as_slice(), &["alpha".to_string()]);

    harness.shutdown().await;
}

#[tokio::test]
async fn flooded_secondary_queue_does_not_block_resync_or_other_primaries() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("create alpha");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let sent = Arc::new(AtomicUsize::new(0));
    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    let waiting = entered.notified();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: vec![Box::new(FloodingSecondaryWatch { sent: Arc::clone(&sent) })],
            reconciler: BlockingFirstReconciler {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
                first: Arc::new(AtomicBool::new(true)),
                reconciled: Arc::clone(&reconciled),
            },
            backend,
        }
        .run(),
    );
    timeout(Duration::from_secs(1), waiting).await.expect("alpha should enter prepare");
    timeout(Duration::from_secs(1), async {
        while sent.load(Ordering::SeqCst) < 128 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("secondary flood should exceed the old queue capacity");
    primaries.create(&primary_meta("beta"), &PrimarySpec { value: "one".to_string() }).await.expect("create beta");
    tokio::time::sleep(Duration::from_millis(20)).await;
    release.notify_one();
    timeout(Duration::from_secs(1), async {
        while !reconciled.lock().expect("reconciled lock").contains(&"beta".to_string()) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("resync and beta must keep progressing under a hot alpha watch");
    harness.shutdown().await;
}

#[tokio::test]
async fn a_secondary_asking_for_every_primary_reconciles_each_once_more() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    for name in ["alpha", "beta"] {
        primaries.create(&primary_meta(name), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");
    }
    let fire = Arc::new(Notify::new());
    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(EverySecondaryWatch { fire: Arc::clone(&fire) })],
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            // No resync falls due in the test: only the secondary's request wakes both.
            backend,
        }
        .run(),
    );
    let count = |name: &str| reconciled.lock().expect("reconciled lock").iter().filter(|seen| seen.as_str() == name).count();
    timeout(Duration::from_secs(1), async {
        while count("alpha") < 1 || count("beta") < 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the initial list should reconcile both");

    fire.notify_one();
    timeout(Duration::from_secs(1), async {
        while count("alpha") < 2 || count("beta") < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("asking for every primary should reconcile both again");
    harness.shutdown().await;
}

#[tokio::test]
async fn event_during_reconcile_requeues_the_same_name() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("create alpha");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    let waiting = entered.notified();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: BlockingFirstReconciler {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
                first: Arc::new(AtomicBool::new(true)),
                reconciled: Arc::clone(&reconciled),
            },
            backend,
        }
        .run(),
    );
    timeout(Duration::from_secs(1), waiting).await.expect("alpha should enter prepare");
    let alpha = primaries.get("alpha").await.expect("get alpha");
    primaries
        .update(&InputMeta::from(&alpha.metadata), &alpha.metadata.resource_version, &PrimarySpec { value: "two".to_string() })
        .await
        .expect("update alpha during reconcile");
    release.notify_one();
    timeout(Duration::from_secs(1), async {
        while reconciled.lock().expect("reconciled lock").iter().filter(|name| *name == "alpha").count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("alpha should reconcile again after its in-flight update");
    harness.shutdown().await;
}

#[tokio::test]
async fn work_queue_enqueues_each_name_only_once() {
    let (sender, mut receiver) = flotilla_store::controller::WorkQueueSender::channel();
    for _ in 0..256 {
        sender.send("alpha".to_string()).await.expect("enqueue alpha");
    }
    sender.send("beta".to_string()).await.expect("enqueue beta");
    assert_eq!(receiver.try_recv().expect("alpha queued"), "alpha");
    assert_eq!(receiver.try_recv().expect("beta queued"), "beta");
    assert!(receiver.try_recv().is_err(), "duplicate alpha must not occupy queue space");
}

#[tokio::test]
async fn finalizer_failure_does_not_stop_other_objects_from_reconciling() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let failing_meta = resource_meta()
        .name("alpha-failing")
        .finalizers(vec!["flotilla.work/test-finalizer".to_string()])
        .deletion_timestamp(chrono::Utc::now())
        .call();
    primaries.create(&failing_meta, &PrimarySpec { value: "one".to_string() }).await.expect("failing primary create should succeed");
    primaries
        .create(&primary_meta("beta-healthy"), &PrimarySpec { value: "two".to_string() })
        .await
        .expect("healthy primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: FailingObjectReconciler { failed_name: "alpha-failing".to_string(), reconciled: Arc::clone(&reconciled) },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").contains(&"beta-healthy".to_string()) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("healthy primary should reconcile despite another object's permanent failure");

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_runs_finalizer_and_deletes_resource_after_finalizer_completion() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let meta = resource_meta()
        .name("alpha")
        .finalizers(vec!["flotilla.work/test-finalizer".to_string()])
        .deletion_timestamp(chrono::Utc::now())
        .call();
    primaries.create(&meta, &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let finalized = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: FinalizingReconciler { finalized: Arc::clone(&finalized) },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let finalized_hits = finalized.lock().expect("finalized lock").iter().filter(|name| *name == "alpha").count();
            if finalized_hits >= 1 && matches!(primaries.get("alpha").await, Err(ResourceError::NotFound { .. })) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("finalizer should run and then the deleting resource should disappear");

    assert!(matches!(primaries.get("alpha").await, Err(ResourceError::NotFound { .. })));

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_survives_notfound_when_removing_finalizer() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let meta = resource_meta()
        .name("alpha")
        .finalizers(vec!["flotilla.work/test-finalizer".to_string()])
        .deletion_timestamp(chrono::Utc::now())
        .call();
    primaries.create(&meta, &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let finalized = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: RacingFinalizerRemovalReconciler { finalized: Arc::clone(&finalized), primaries: primaries.clone() },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let finalized_alpha = finalized.lock().expect("finalized lock").iter().any(|name| name == "alpha");
            if finalized_alpha && matches!(primaries.get("alpha").await, Err(ResourceError::NotFound { .. })) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("alpha should be finalized and removed by the racing delete");

    primaries.create(&primary_meta("beta"), &PrimarySpec { value: "two".to_string() }).await.expect("beta create should succeed");

    timeout(Duration::from_secs(1), async {
        loop {
            let object = primaries.get("beta").await.expect("beta should still exist");
            if object.metadata.finalizers == vec!["flotilla.work/test-finalizer".to_string()] {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("controller loop should continue after finalizer removal NotFound");

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_survives_notfound_when_attaching_finalizer() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: RacingAttachReconciler {
                primaries: primaries.clone(),
                target: "alpha".to_string(),
                raced: Arc::new(AtomicBool::new(false)),
            },
            backend,
        }
        .run(),
    );

    harness
        .wait_until(Duration::from_secs(1), || {
            let primaries = primaries.clone();
            async move { matches!(primaries.get("alpha").await, Err(ResourceError::NotFound { .. })) }
        })
        .await;

    primaries.create(&primary_meta("beta"), &PrimarySpec { value: "two".to_string() }).await.expect("second primary create should succeed");
    harness
        .wait_until(Duration::from_secs(1), || {
            let primaries = primaries.clone();
            async move {
                primaries
                    .get("beta")
                    .await
                    .is_ok_and(|object| object.metadata.finalizers == vec!["flotilla.work/test-finalizer".to_string()])
            }
        })
        .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_survives_notfound_when_patching_status() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<StatusfulResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &StatusfulSpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: RacingStatusPatchReconciler {
                primaries: primaries.clone(),
                target: "alpha".to_string(),
                reconciled: Arc::clone(&reconciled),
            },
            backend,
        }
        .run(),
    );

    harness
        .wait_until(Duration::from_secs(1), || {
            let primaries = primaries.clone();
            let reconciled = Arc::clone(&reconciled);
            async move {
                let alpha_reconciled = reconciled.lock().expect("reconciled lock").iter().any(|name| name == "alpha");
                alpha_reconciled && matches!(primaries.get("alpha").await, Err(ResourceError::NotFound { .. }))
            }
        })
        .await;

    primaries
        .create(&primary_meta("beta"), &StatusfulSpec { value: "two".to_string() })
        .await
        .expect("second primary create should succeed");
    harness
        .wait_until(Duration::from_secs(1), || {
            let reconciled = Arc::clone(&reconciled);
            async move { reconciled.lock().expect("reconciled lock").iter().any(|name| name == "beta") }
        })
        .await;

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_adds_finalizer_to_managed_resources() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: FinalizingReconciler { finalized: Arc::new(Mutex::new(Vec::new())) },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let object = primaries.get("alpha").await.expect("primary get should succeed");
            if object.metadata.finalizers == vec!["flotilla.work/test-finalizer".to_string()] {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("controller should attach its finalizer");

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_skips_reconcile_for_observed_and_adopted_resources() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries
        .create(&primary_meta_with_authority("a-adopted", LifecycleAuthority::Adopted), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("adopted primary create should succeed");
    primaries
        .create(&primary_meta_with_authority("b-observed", LifecycleAuthority::Observed), &PrimarySpec { value: "two".to_string() })
        .await
        .expect("observed primary create should succeed");
    primaries.create(&primary_meta("z-managed"), &PrimarySpec { value: "three".to_string() }).await.expect("managed create should succeed");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if reconciled.lock().expect("reconciled lock").iter().any(|name| name == "z-managed") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("managed primary should reconcile");

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reconciled.lock().expect("reconciled lock").as_slice(), &["z-managed".to_string()]);

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_does_not_add_finalizers_to_observed_or_adopted_resources() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries
        .create(&primary_meta_with_authority("a-adopted", LifecycleAuthority::Adopted), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("adopted primary create should succeed");
    primaries
        .create(&primary_meta_with_authority("b-observed", LifecycleAuthority::Observed), &PrimarySpec { value: "two".to_string() })
        .await
        .expect("observed primary create should succeed");
    primaries.create(&primary_meta("z-managed"), &PrimarySpec { value: "three".to_string() }).await.expect("managed create should succeed");

    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: FinalizingReconciler { finalized: Arc::new(Mutex::new(Vec::new())) },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            let object = primaries.get("z-managed").await.expect("managed primary get should succeed");
            if object.metadata.finalizers == vec!["flotilla.work/test-finalizer".to_string()] {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("controller should attach its finalizer to managed primary");

    assert!(primaries.get("a-adopted").await.expect("adopted primary get should succeed").metadata.finalizers.is_empty());
    assert!(primaries.get("b-observed").await.expect("observed primary get should succeed").metadata.finalizers.is_empty());

    harness.shutdown().await;
}

#[tokio::test]
async fn controller_loop_removes_existing_adopted_finalizer_without_running_teardown() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let meta = resource_meta()
        .name("a-adopted")
        .finalizers(vec!["flotilla.work/test-finalizer".to_string()])
        .deletion_timestamp(chrono::Utc::now())
        .call()
        .with_lifecycle_authority(LifecycleAuthority::Adopted);
    primaries.create(&meta, &PrimarySpec { value: "one".to_string() }).await.expect("adopted primary create should succeed");

    let finalized = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: Vec::new(),
            reconciler: FinalizingReconciler { finalized: Arc::clone(&finalized) },
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), async {
        loop {
            if matches!(primaries.get("a-adopted").await, Err(ResourceError::NotFound { .. })) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("adopted primary should be unblocked without teardown");

    assert!(finalized.lock().expect("finalized lock").is_empty());

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn repeated_identical_reconcile_errors_back_off_and_park_as_degraded() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let failures = backend.clone().using::<FailureResource>("flotilla");
    failures
        .create(&primary_meta("terminal-a"), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("failure resource should be created");
    let attempts = Arc::new(AtomicUsize::new(0));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: failures.clone(),
            secondaries: Vec::new(),
            reconciler: BudgetedFailureReconciler {
                attempts: Arc::clone(&attempts),
                persist_degraded: true,
                wake_degraded: Arc::new(AtomicBool::new(false)),
            },
            backend,
        }
        .run(),
    );

    for _ in 0..20 {
        tokio::task::yield_now().await;
        if attempts.load(Ordering::SeqCst) == 1 {
            break;
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    tokio::time::advance(Duration::from_millis(9)).await;
    tokio::task::yield_now().await;
    assert_eq!(attempts.load(Ordering::SeqCst), 1, "first retry must respect its backoff");
    tokio::time::advance(Duration::from_millis(1)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
        if attempts.load(Ordering::SeqCst) == 2 {
            break;
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    tokio::time::advance(Duration::from_millis(19)).await;
    tokio::task::yield_now().await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "second retry must use an increased backoff");
    tokio::time::advance(Duration::from_millis(1)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
        if failures.get("terminal-a").await.expect("failure resource should remain").status.as_ref().is_some_and(|status| status.degraded) {
            break;
        }
    }

    let status = failures.get("terminal-a").await.expect("failure resource should remain").status.expect("degraded status");
    assert!(status.degraded);
    assert_eq!(status.consecutive_failures, 3);
    assert_eq!(status.message.as_deref(), Some("provider registry unavailable"));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    tokio::time::advance(Duration::from_secs(120)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 3, "degraded object must remain parked across resyncs");

    failures.delete("terminal-a").await.expect("degraded resource should be deleted");
    failures
        .create(&primary_meta("terminal-a"), &PrimarySpec { value: "replacement".to_string() })
        .await
        .expect("same-name replacement should be created");
    for _ in 0..20 {
        tokio::task::yield_now().await;
        if attempts.load(Ordering::SeqCst) == 4 {
            break;
        }
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 4, "same-name replacement must not inherit the deleted object's failure budget");

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn explicit_lifecycle_wake_bypasses_a_parked_objects_remaining_backoff() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let failures = backend.clone().using::<FailureResource>("flotilla");
    failures
        .create(&primary_meta("terminal-a"), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("failure resource should be created");
    let attempts = Arc::new(AtomicUsize::new(0));
    let wake_degraded = Arc::new(AtomicBool::new(false));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: failures.clone(),
            secondaries: Vec::new(),
            reconciler: BudgetedFailureReconciler {
                attempts: Arc::clone(&attempts),
                persist_degraded: true,
                wake_degraded: Arc::clone(&wake_degraded),
            },
            backend,
        }
        .run(),
    );

    for delay in [0, 10, 20] {
        tokio::time::advance(Duration::from_millis(delay)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if attempts.load(Ordering::SeqCst) == 3 {
                break;
            }
        }
    }
    let degraded = failures.get("terminal-a").await.expect("degraded failure resource");
    assert!(degraded.status.as_ref().is_some_and(|status| status.degraded));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    wake_degraded.store(true, Ordering::SeqCst);
    failures
        .update(
            &InputMeta::from(&degraded.metadata),
            &degraded.metadata.resource_version,
            &PrimarySpec { value: "lifecycle-wake".to_string() },
        )
        .await
        .expect("lifecycle change should be persisted");
    for _ in 0..20 {
        tokio::task::yield_now().await;
        if attempts.load(Ordering::SeqCst) == 4 {
            break;
        }
    }

    assert_eq!(attempts.load(Ordering::SeqCst), 4, "explicit lifecycle wake must bypass the remaining retry delay");

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn exhausted_budget_keeps_retrying_until_degraded_status_is_persistable() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let failures = backend.clone().using::<FailureResource>("flotilla");
    failures
        .create(&primary_meta("terminal-a"), &PrimarySpec { value: "one".to_string() })
        .await
        .expect("failure resource should be created");
    let attempts = Arc::new(AtomicUsize::new(0));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: failures.clone(),
            secondaries: Vec::new(),
            reconciler: BudgetedFailureReconciler {
                attempts: Arc::clone(&attempts),
                persist_degraded: false,
                wake_degraded: Arc::new(AtomicBool::new(false)),
            },
            backend,
        }
        .run(),
    );

    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    for delay in [10, 20, 40] {
        tokio::time::advance(Duration::from_millis(delay)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    assert_eq!(attempts.load(Ordering::SeqCst), 4, "missing degraded persistence must not silently park the object");
    assert!(failures.get("terminal-a").await.expect("failure resource should remain").status.is_none());

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn secondary_watch_restart_is_backed_off() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");

    let spawns = Arc::new(AtomicUsize::new(0));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(RestartingSecondaryWatch { spawns: Arc::clone(&spawns) })],
            reconciler: RecordingReconciler::new(Arc::new(Mutex::new(Vec::new()))),
            backend,
        }
        .run(),
    );

    tokio::task::yield_now().await;
    assert_eq!(spawns.load(Ordering::SeqCst), 1, "watch should start immediately");

    tokio::time::advance(Duration::from_millis(99)).await;
    tokio::task::yield_now().await;
    assert_eq!(spawns.load(Ordering::SeqCst), 1, "watch should not restart before the backoff elapses");

    tokio::time::advance(Duration::from_millis(1)).await;
    timeout(Duration::from_secs(1), async {
        loop {
            if spawns.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("secondary watch should restart once the backoff elapses");

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn secondary_watch_that_keeps_exiting_backs_off_with_a_cap() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");

    let spawns = Arc::new(AtomicUsize::new(0));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(RestartingSecondaryWatch { spawns: Arc::clone(&spawns) })],
            reconciler: RecordingReconciler::new(Arc::new(Mutex::new(Vec::new()))),
            backend,
        }
        .run(),
    );

    let advance = |total: Duration| async move {
        for _ in 0..(total.as_millis() / 50) {
            tokio::time::advance(Duration::from_millis(50)).await;
            tokio::task::yield_now().await;
        }
    };
    advance(Duration::from_secs(10)).await;
    let early = spawns.load(Ordering::SeqCst);
    assert!((3..=9).contains(&early), "10s at 10 starts a second would be 100; got {early}");

    advance(Duration::from_secs(300)).await;
    let later = spawns.load(Ordering::SeqCst);
    assert!(later - early <= 15, "the delay is capped at 30s, so 300s allows about 10 starts; got {}", later - early);

    harness.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn expired_secondary_watch_resyncs_primaries_without_restarting_controller_loop() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");

    let spawns = Arc::new(AtomicUsize::new(0));
    let expire = Arc::new(Notify::new());
    let spawned = Arc::new(Notify::new());
    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let reconciled_notify = Arc::new(Notify::new());
    let first_spawned = spawned.notified();
    let initially_reconciled = reconciled_notify.notified();
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(ExpiringSecondaryWatch {
                spawns: Arc::clone(&spawns),
                expire: Arc::clone(&expire),
                spawned: Arc::clone(&spawned),
            })],
            reconciler: RecordingReconciler::with_notify(Arc::clone(&reconciled), Arc::clone(&reconciled_notify)),
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(1), first_spawned).await.expect("secondary watch should start");
    timeout(Duration::from_secs(1), initially_reconciled).await.expect("initial primary list should reconcile alpha");
    assert_eq!(spawns.load(Ordering::SeqCst), 1, "watch should start immediately");
    reconciled.lock().expect("reconciled lock").clear();

    let resynced = reconciled_notify.notified();
    expire.notify_one();
    timeout(Duration::from_secs(1), resynced).await.expect("expiry should immediately resync all primaries");
    assert!(reconciled.lock().expect("reconciled lock").contains(&"alpha".to_string()), "expiry should immediately resync all primaries");

    let restarted = spawned.notified();
    tokio::time::advance(Duration::from_millis(100)).await;
    timeout(Duration::from_secs(1), restarted).await.expect("expired secondary watch should restart in place");
    assert_eq!(spawns.load(Ordering::SeqCst), 2, "expired secondary watch should restart in place");

    harness.shutdown().await;
}

#[tokio::test]
async fn non_expiry_secondary_watch_error_still_exits_controller_loop() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let result = timeout(
        Duration::from_secs(1),
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(FailingSecondaryWatch)],
            reconciler: RecordingReconciler::new(Arc::new(Mutex::new(Vec::new()))),
            backend,
        }
        .run(),
    )
    .await
    .expect("controller loop should return the watch error")
    .expect_err("non-expiry watch error should reach supervision");

    assert_eq!(result, ResourceError::other("secondary watch failed"));
}

// The delete actuations went with the vessel's move onto the engine (#3108): DeleteVessel was
// the last one, and a vessel's launch is released by its home, not deleted by a controller.

/// Asks for one more pass a millisecond after each of its first passes per object.
#[derive(Clone)]
struct RequeuingReconciler {
    passes: Arc<AtomicUsize>,
}

impl Reconciler for RequeuingReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        Ok(())
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.passes.fetch_add(1, Ordering::SeqCst);
        let mut outcome = ReconcileOutcome::new(None);
        outcome.requeue_after = Some(Duration::from_millis(1));
        outcome
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }
}

// Behaviour (#3206): an observed loop counts every object it takes from its
// queue, times each reconcile, counts the requeues reconciles ask for, and
// counts each full resync (here a change naming no primary) with the objects it enqueued.
#[tokio::test]
async fn an_observed_controller_loop_records_wakes_requeues_and_resyncs() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    for name in ["alpha", "beta"] {
        primaries.create(&primary_meta(name), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");
    }
    let passes = Arc::new(AtomicUsize::new(0));
    let fire = Arc::new(Notify::new());
    let metrics = Arc::new(flotilla_store::load_metrics::ControllerLoadMetrics::default());
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: vec![Box::new(EverySecondaryWatch { fire: Arc::clone(&fire) })],
            reconciler: RequeuingReconciler { passes: Arc::clone(&passes) },
            backend,
        }
        .run_observed(Arc::clone(&metrics)),
    );
    timeout(Duration::from_secs(5), async {
        while metrics.resyncs.get() < 2 || passes.load(Ordering::SeqCst) < 6 {
            fire.notify_one();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the loop requeues and resyncs");
    harness.shutdown().await;

    let snapshot = metrics.snapshot();
    let passes = passes.load(Ordering::SeqCst) as u64;
    assert_eq!(snapshot.reconcile.count(), passes, "one timing per reconcile");
    assert_eq!(snapshot.requeues, passes, "every pass asked to run again");
    assert!(snapshot.wakes >= passes, "every reconcile began with a wake");
    assert_eq!(snapshot.resync_enqueued, snapshot.resyncs * 2, "each resync enqueues both objects");
    assert_eq!(snapshot.failures, 0);
    assert!(snapshot.queue_peak >= 1);
}

/// Fails its first `failures` prepares, as a transient read would, then reconciles; or holds each
/// object behind a durable retry wake until `due`.
struct RetriedReconciler {
    failures: Arc<AtomicUsize>,
    due: Option<chrono::DateTime<chrono::Utc>>,
    reconciled: Arc<AtomicUsize>,
}

impl Reconciler for RetriedReconciler {
    type Resource = PrimaryResource;
    type Prepared = ();

    async fn prepare(&self, _obj: &ResourceObject<Self::Resource>) -> Result<Self::Prepared, ResourceError> {
        if self.failures.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
            return Err(ResourceError::other("transient prepare failure"));
        }
        Ok(())
    }

    fn reconcile(
        &self,
        _obj: &ResourceObject<Self::Resource>,
        _deps: &Self::Prepared,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> ReconcileOutcome<Self::Resource> {
        self.reconciled.fetch_add(1, Ordering::SeqCst);
        ReconcileOutcome::new(None)
    }

    fn retry_disposition(&self, _obj: &ResourceObject<Self::Resource>) -> Option<flotilla_resources::ControllerRetryDisposition> {
        self.due.map(|next_attempt_at| flotilla_resources::ControllerRetryDisposition::Retryable { next_attempt_at })
    }

    async fn run_finalizer(&self, _obj: &ResourceObject<Self::Resource>) -> Result<(), ResourceError> {
        Ok(())
    }

    fn finalizer_name(&self) -> Option<&'static str> {
        None
    }
}

// With no periodic resync, a reconciler without an error policy that fails is retried by the
// loop itself, with no change to wake it.
#[tokio::test]
async fn a_failed_reconcile_without_a_policy_is_retried_without_an_event() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");
    let reconciled = Arc::new(AtomicUsize::new(0));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: RetriedReconciler { failures: Arc::new(AtomicUsize::new(2)), due: None, reconciled: Arc::clone(&reconciled) },
            backend,
        }
        .run(),
    );
    // Two failures back off 1 s, then 2 s.
    timeout(Duration::from_secs(10), async {
        while reconciled.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the loop retries the failed object");
    harness.shutdown().await;
}

// With no periodic resync, an object held behind a durable retry wake is woken at its due time.
#[tokio::test]
async fn a_retry_wake_is_woken_at_its_due_time() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");
    let reconciled = Arc::new(AtomicUsize::new(0));
    let due = chrono::Utc::now() + chrono::Duration::milliseconds(300);
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: RetriedReconciler { failures: Arc::new(AtomicUsize::new(0)), due: Some(due), reconciled: Arc::clone(&reconciled) },
            backend,
        }
        .run(),
    );
    timeout(Duration::from_secs(5), async {
        while reconciled.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the due retry wakes the object");
    assert!(chrono::Utc::now() >= due, "not before its due time");
    harness.shutdown().await;
}

/// Holds the controller's work queue, as a watch that registers with it would.
#[derive(Clone)]
struct QueueHoldingSecondaryWatch {
    queue: Arc<Mutex<Option<flotilla_store::controller::WorkQueueSender>>>,
}

impl flotilla_store::controller::SecondaryWatch for QueueHoldingSecondaryWatch {
    type Primary = PrimaryResource;

    fn clone_box(&self) -> Box<dyn flotilla_store::controller::SecondaryWatch<Primary = Self::Primary>> {
        Box::new(self.clone())
    }

    fn spawn(
        self: Box<Self>,
        _backend: ResourceBackend,
        _namespace: String,
        sender: flotilla_store::controller::WorkQueueSender,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ResourceError>> + Send>> {
        Box::pin(async move {
            *self.queue.lock().expect("queue lock") = Some(sender);
            std::future::pending().await
        })
    }
}

// A reconciler without an error policy is retried a finite number of times, then parked with its
// error told; a change to the object wakes it at once and starts its count again.
#[tokio::test(start_paused = true)]
async fn a_failing_reconcile_without_a_policy_parks_after_ten_tries_and_a_change_revives_it() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    primaries.create(&primary_meta("alpha"), &PrimarySpec { value: "one".to_string() }).await.expect("primary create should succeed");
    let failures = Arc::new(AtomicUsize::new(usize::MAX));
    let reconciled = Arc::new(AtomicUsize::new(0));
    let queue = Arc::new(Mutex::new(None));
    let metrics = Arc::new(flotilla_store::load_metrics::ControllerLoadMetrics::default());
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries.clone(),
            secondaries: vec![Box::new(QueueHoldingSecondaryWatch { queue: Arc::clone(&queue) })],
            reconciler: RetriedReconciler { failures: Arc::clone(&failures), due: None, reconciled: Arc::clone(&reconciled) },
            backend,
        }
        .run_observed(Arc::clone(&metrics)),
    );
    let parked = || queue.lock().expect("queue lock").as_ref().and_then(|queue| queue.parked("alpha"));
    // Ten failures back off 1, 2, 4 ... 60 s: well within an hour.
    timeout(Duration::from_secs(3600), async {
        while parked().is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the failing object parks");
    assert_eq!(usize::MAX - failures.load(Ordering::SeqCst), 10, "ten tries before parking");
    assert!(parked().expect("parked").contains("transient prepare failure"), "the parked error is told");
    assert_eq!(metrics.snapshot().parked, 1, "the gauge counts the parked object");
    // Parked: nothing retries it.
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(usize::MAX - failures.load(Ordering::SeqCst), 10, "a parked object is not retried");

    // A change wakes it at once; this time it succeeds and is no longer parked.
    failures.store(0, Ordering::SeqCst);
    let current = primaries.get("alpha").await.expect("alpha");
    primaries
        .update(&InputMeta::from(&current.metadata), &current.metadata.resource_version, &PrimarySpec { value: "two".to_string() })
        .await
        .expect("change alpha");
    timeout(Duration::from_secs(5), async {
        while reconciled.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the change revives the parked object");
    assert_eq!(parked(), None, "a reconciled object is no longer parked");
    assert_eq!(metrics.snapshot().parked, 0, "the gauge drops it");
    harness.shutdown().await;
}

/// Primaries served as the engine serves a kind: every listing reads the records, and each write
/// ticks the watchers. The controller's own list, the first listing that is not a watch's
/// opening one (taken right after it subscribes), holds once it has read, until the test
/// releases it, whichever of its list and watch the controller opens first.
#[derive(Debug, Default)]
struct HeldListingPort {
    records: Mutex<Vec<Record<PrimaryResource>>>,
    /// Each write's name, in order: the log a position counts.
    written: Mutex<Vec<String>>,
    subscribers: Mutex<Vec<futures::channel::mpsc::UnboundedSender<()>>>,
    subscribed: AtomicBool,
    listed: AtomicBool,
    held: Notify,
    release: Notify,
}

impl HeldListingPort {
    fn put(&self, name: &str) {
        let record = Record {
            name: name.into(),
            home: "kiwi".into(),
            version: 1,
            created_at: chrono::DateTime::UNIX_EPOCH,
            labels: Default::default(),
            annotations: Default::default(),
            spec: PrimarySpec { value: "one".into() },
            status: None,
        };
        self.records.lock().expect("records").push(record);
        self.written.lock().expect("written").push(name.into());
        for subscriber in self.subscribers.lock().expect("subscribers").iter() {
            subscriber.unbounded_send(()).ok();
        }
    }
}

#[async_trait::async_trait]
impl KindRecords<PrimaryResource> for HeldListingPort {
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        Vec::new()
    }
    fn ticks(&self) -> flotilla_resources::engine_records::Ticks {
        flotilla_resources::engine_records::Ticks::AtCommit
    }
    fn home(&self) -> String {
        "kiwi".into()
    }
    async fn get(&self, name: &str) -> Result<Option<Record<PrimaryResource>>, String> {
        Ok(self.records.lock().expect("records").iter().find(|record| record.name == name).cloned())
    }
    async fn list(&self) -> Result<Vec<Record<PrimaryResource>>, String> {
        self.sources().await
    }
    async fn sources(&self) -> Result<Vec<Record<PrimaryResource>>, String> {
        let listed = self.records.lock().expect("records").clone();
        let opening = self.subscribed.swap(false, Ordering::SeqCst);
        if !opening && !self.listed.swap(true, Ordering::SeqCst) {
            self.held.notify_one();
            self.release.notified().await;
        }
        Ok(listed)
    }
    async fn positioned(&self) -> Result<(Vec<Record<PrimaryResource>>, LogPosition), String> {
        let position = self.position().await?;
        Ok((self.sources().await?, position))
    }
    async fn position(&self) -> Result<LogPosition, String> {
        let written = self.written.lock().expect("written").len() as u64;
        Ok(LogPosition::logged([("kiwi".to_owned(), written)].into()))
    }
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let from = position.homes.get("kiwi").copied().unwrap_or(0) as usize;
        let names = self.written.lock().expect("written").get(from..).ok_or("ahead of the log")?.iter().cloned().collect();
        Ok(Since::Changed { names, through: self.position().await? })
    }
    async fn copies(&self, name: &str) -> Result<Vec<Record<PrimaryResource>>, String> {
        Ok(self.get(name).await?.into_iter().collect())
    }
    async fn apply(
        &self,
        _name: &str,
        _version: Option<u64>,
        _labels: &std::collections::BTreeMap<String, String>,
        _annotations: &std::collections::BTreeMap<String, String>,
        _spec: &PrimarySpec,
    ) -> Result<Record<PrimaryResource>, flotilla_resources::engine_records::WriteError> {
        Err("read only".to_owned().into())
    }
    async fn set_status(
        &self,
        _name: &str,
        _version: u64,
        _status: &(),
    ) -> Result<Record<PrimaryResource>, flotilla_resources::engine_records::WriteError> {
        Err(String::from("read only").into())
    }
    async fn delete(&self, _name: &str) -> Result<(), String> {
        Err("read only".into())
    }
    async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, String> {
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        self.subscribers.lock().expect("subscribers").push(sender);
        self.subscribed.store(true, Ordering::SeqCst);
        Ok(futures::StreamExt::boxed(receiver))
    }
}

// Behaviour: an engine-served primary's watch cannot resume from a listing, so a change committed
// after the controller's list read the records, and before that list returned, still reaches a
// reconcile. Listing before watching loses it: the watch opens on a listing that already holds it.
#[tokio::test]
async fn controller_loop_reconciles_an_engine_change_committed_during_its_initial_list() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let port = Arc::new(HeldListingPort::default());
    port.put("alpha");
    backend.install_engine_kind::<PrimaryResource>(Arc::clone(&port) as Arc<dyn KindRecords<PrimaryResource>>);

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: backend.clone().using::<PrimaryResource>("flotilla"),
            secondaries: Vec::new(),
            reconciler: RecordingReconciler::new(Arc::clone(&reconciled)),
            backend,
        }
        .run(),
    );

    timeout(Duration::from_secs(5), port.held.notified()).await.expect("the controller lists");
    port.put("beta");
    port.release.notify_one();

    timeout(Duration::from_secs(5), async {
        loop {
            {
                let reconciled = reconciled.lock().expect("reconciled lock");
                if ["alpha", "beta"].iter().all(|name| reconciled.iter().any(|reconciled| reconciled == name)) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the listed primary and the one committed during the list are both reconciled");

    harness.shutdown().await;
}

// Behaviour: a name two homes hold reads as the copy listed last, and a change to either copy
// changes it. Here the copy that sorts first changes, while the selected one stands: the watch
// still reports the name modified, carrying the selected copy, and the controller reconciles it.
#[tokio::test(start_paused = true)]
async fn a_change_to_a_names_first_copy_wakes_its_watchers_with_the_selected_copy() {
    use flotilla_resources::WatchStart;
    use futures::StreamExt;

    let backend = ResourceBackend::new(InMemoryBackend::default());
    let profile = flotilla_kind_records_testkit::Profile {
        writes: false,
        status: false,
        labels: false,
        annotations: false,
        status_moves_version: false,
    };
    let records = Arc::new(flotilla_kind_records_testkit::MemoryRecords::<PrimaryResource>::with_profile("zulu", profile));
    records.hold("alpha", "shared", PrimarySpec { value: "alpha's".into() }, None);
    records.hold("zulu", "shared", PrimarySpec { value: "zulu's".into() }, None);
    backend.install_engine_kind::<PrimaryResource>(Arc::clone(&records) as Arc<dyn KindRecords<PrimaryResource>>);
    let primaries = backend.clone().using::<PrimaryResource>("flotilla");
    let mut watch = primaries.watch(WatchStart::Now).await.expect("watch");

    let reconciled = Arc::new(Mutex::new(Vec::new()));
    let notify = Arc::new(Notify::new());
    let mut harness = TestLoopHarness::new();
    harness.spawn(
        ControllerLoop {
            primary: primaries,
            secondaries: Vec::new(),
            reconciler: RecordingReconciler::with_notify(Arc::clone(&reconciled), Arc::clone(&notify)),
            backend,
        }
        .run(),
    );
    let reconciles = || reconciled.lock().expect("reconciled lock").iter().filter(|name| *name == "shared").count();
    timeout(Duration::from_secs(5), async {
        while reconciles() == 0 {
            notify.notified().await;
        }
    })
    .await
    .expect("the listed name is reconciled");

    records.hold("alpha", "shared", PrimarySpec { value: "alpha's, changed".into() }, None);
    let event = timeout(Duration::from_secs(5), watch.next()).await.expect("an event").expect("open watch").expect("event");
    match event {
        flotilla_resources::WatchEvent::Modified(object) => {
            assert_eq!((object.metadata.name.as_str(), object.spec.value.as_str()), ("shared", "zulu's"))
        }
        other => panic!("expected the name modified, got {other:?}"),
    }
    timeout(Duration::from_secs(5), async {
        while reconciles() < 2 {
            notify.notified().await;
        }
    })
    .await
    .expect("the change to the first copy reconciles the name again");

    harness.shutdown().await;
}
