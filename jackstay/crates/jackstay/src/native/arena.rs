//! Native staging backed by the common acquisition arena. Native reuse checks
//! supplement the shared claim; they do not replace acquisition ownership.

use std::sync::Arc;

use super::{NativeFrameBackend, NativeStreamParams, SlotClaim, SlotReuseCandidate};
use crate::{
    acquisition::{
        IncarnationId,
        arena::{
            ArenaConfig, ArenaConsumer, ArenaError, ArenaProducer, ConfigurationGrant, ConfigurationInstall, ConsumerGrant,
            FrameDescriptor, FrameLease, PublishOutcome, ReconfigurationStatus, ReleaseTimeline, ReleaseTimelineRegistration,
            RemoteConsumerGrant, ResourceAttachment, RetiredResource,
        },
    },
    model::{DamageKind, FrameSyncKind},
};

/// Extra facts required by the arena contract. An already allocated/imported
/// pool supplies its actual byte footprint; producer writes need completion
/// evidence independently of consumer release timelines.
pub trait ArenaNativeBackend: NativeFrameBackend {
    /// Backing-storage bytes to reserve before allocating a pool. Includes
    /// native row/allocation alignment; excludes the arena's separate maps.
    fn pool_allocation_upper_bound(&self, params: &NativeStreamParams, slot_count: u32) -> crate::Result<u64>;
    /// Allocate only if the native layout fits the already reserved bound.
    /// Revalidate before creating storage, including if native alignment has
    /// changed since preflight. Any partial allocation is destroyed on error.
    fn allocate_surface_pool_bounded(
        &mut self,
        params: &NativeStreamParams,
        slot_count: u32,
        reserved_bytes: u64,
    ) -> crate::Result<Self::SurfacePool>;
    fn allocated_pool_bytes(&self, pool: &Self::SurfacePool) -> crate::Result<u64>;
    fn completed_producer_value(&self, fence: &Self::Fence) -> crate::Result<u64>;
    /// An independently retained view of actual producer completion. Retired
    /// pools keep this proof source even after a replacement becomes current.
    fn producer_completion_timeline(&self, fence: &Self::Fence) -> crate::Result<Arc<dyn ReleaseTimeline>>;
}

pub struct NativeArenaGrant<S, Y, G = ConsumerGrant> {
    pub pool_id: u64,
    pub surface_handles: Vec<S>,
    pub fence_id: u64,
    pub sync_handle: Y,
    // Field order matters: unconsumed native handles drop before the grant
    // acknowledges mapping retirement to the producer.
    pub consumer: G,
}

pub type NativeConfigurationGrant<B> =
    NativeArenaGrant<<B as NativeFrameBackend>::SurfaceHandle, <B as NativeFrameBackend>::SyncHandle, ConfigurationGrant>;

#[derive(Debug)]
struct RetainedNativeResources<S, Y> {
    pool_id: u64,
    surfaces: Vec<S>,
    fence_id: u64,
    sync_handle: Y,
}

impl<S, Y> ResourceAttachment for RetainedNativeResources<S, Y>
where
    S: std::fmt::Debug + Send + Sync + 'static,
    Y: std::fmt::Debug + Send + Sync + 'static,
{
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn validate_descriptor(&self, descriptor: &FrameDescriptor) -> Result<(), ArenaError> {
        if descriptor.pool_id != self.pool_id
            || descriptor.fence_id != self.fence_id
            || descriptor.slot_id as usize >= self.surfaces.len()
            || descriptor.sync_kind != FrameSyncKind::NativeTimeline as u32
        {
            return Err(ArenaError::Mapping(
                "native frame contradicts retained pool, slot, or readiness identity",
            ));
        }
        Ok(())
    }
}

impl<S, Y> NativeArenaGrant<S, Y>
where
    S: std::fmt::Debug + Send + Sync + 'static,
    Y: std::fmt::Debug + Send + Sync + 'static,
{
    /// Consume setup into the common consumer. The resource generation owns
    /// its native handles through all acquired and deferred frame lifetimes.
    pub fn into_consumer(self) -> Result<ArenaConsumer, ArenaError> {
        let slots = self.surface_handles.len();
        ArenaConsumer::from_native_grant(
            self.consumer,
            slots,
            Box::new(RetainedNativeResources {
                pool_id: self.pool_id,
                surfaces: self.surface_handles,
                fence_id: self.fence_id,
                sync_handle: self.sync_handle,
            }),
        )
    }
}

impl<S, Y> NativeArenaGrant<S, Y, ConfigurationGrant>
where
    S: std::fmt::Debug + Send + Sync + 'static,
    Y: std::fmt::Debug + Send + Sync + 'static,
{
    /// Install the resource map and native handles as one generation. On every
    /// rejection, destroy handles before acknowledging the disposed offer.
    pub fn install(self, consumer: &mut ArenaConsumer) -> Result<ConfigurationInstall, ArenaError> {
        consumer.install_native_configuration(
            self.consumer,
            self.surface_handles.len(),
            Box::new(RetainedNativeResources {
                pool_id: self.pool_id,
                surfaces: self.surface_handles,
                fence_id: self.fence_id,
                sync_handle: self.sync_handle,
            }),
        )
    }
}

struct RetiredNativePool<P> {
    _pool: P,
    readiness: Arc<dyn ReleaseTimeline>,
    submitted: u64,
}

impl<P: Send> RetiredResource for RetiredNativePool<P> {
    fn ready(&self) -> Result<bool, ArenaError> {
        Ok(self.readiness.completed_value()? >= self.submitted)
    }
}

/// Borrowed only while the acquired frame still owns its resource generation.
/// Satisfy the descriptor's readiness value before using the surface.
pub struct NativeFrameResources<'a, S, Y> {
    pub surface: &'a S,
    pub sync_handle: &'a Y,
}

impl FrameLease {
    pub fn native_resources<S, Y>(&self) -> Result<NativeFrameResources<'_, S, Y>, ArenaError>
    where
        S: std::fmt::Debug + Send + Sync + 'static,
        Y: std::fmt::Debug + Send + Sync + 'static,
    {
        let resources = self
            .retained_resources()
            .and_then(|resources| resources.as_any().downcast_ref::<RetainedNativeResources<S, Y>>())
            .ok_or(ArenaError::Mapping("frame has no retained resources for this native backend"))?;
        Ok(NativeFrameResources {
            surface: &resources.surfaces[self.descriptor().slot_id as usize],
            sync_handle: &resources.sync_handle,
        })
    }
}

pub struct NativeArenaProducer<B: ArenaNativeBackend> {
    arena: ArenaProducer,
    backend: B,
    pool: Option<B::SurfacePool>,
    fence: B::Fence,
    params: NativeStreamParams,
    pending_params: Option<(NativeStreamParams, u64)>,
    generation: u64,
    submitted: Vec<u64>,
    sequence: u64,
    fence_value: u64,
    dropped: u64,
    pending_drops: u32,
    pending_frame: Option<FrameDescriptor>,
    successor: Option<FrameDescriptor>,
    /// The newest committed frame, while its pool is installed.
    latest: Option<FrameDescriptor>,
    faulted: bool,
    stopped: bool,
}

impl<B: ArenaNativeBackend> NativeArenaProducer<B>
where
    B::SurfacePool: Send + 'static,
{
    /// Create a bounded native pool after validating the arena geometry and
    /// complete initial byte charge against the configured budget.
    pub fn new(mut backend: B, params: NativeStreamParams, config: ArenaConfig) -> Result<Self, ArenaError> {
        if config.payload_capacity != 0 {
            return Err(ArenaError::Configuration("native arena has no inline payload"));
        }
        let bound = backend.pool_allocation_upper_bound(&params, config.resource_capacity)?;
        ArenaProducer::validate_external_allocation(config, bound)?;
        let pool = backend.allocate_surface_pool_bounded(&params, config.resource_capacity, bound)?;
        let fence = backend.create_fence()?;
        Self::from_allocated_parts(backend, pool, fence, params, config)
    }

    /// Admit an existing native allocation. Pool byte accounting is checked
    /// before allocating arena metadata or admitting consumers. Negotiated
    /// pools can be supplied by their compositor; authority stays with the host.
    pub fn from_allocated_parts(
        backend: B,
        pool: B::SurfacePool,
        fence: B::Fence,
        params: NativeStreamParams,
        config: ArenaConfig,
    ) -> Result<Self, ArenaError> {
        if config.payload_capacity != 0 {
            return Err(ArenaError::Configuration("native arena has no inline payload"));
        }
        if backend.export_surface_handles(&pool)?.len() != config.resource_capacity as usize {
            return Err(ArenaError::Configuration("native pool capacity differs from arena capacity"));
        }
        let arena = ArenaProducer::with_external_allocation(config, backend.allocated_pool_bytes(&pool)?)?;
        Ok(Self {
            arena,
            backend,
            pool: Some(pool),
            fence,
            params,
            pending_params: None,
            generation: 1,
            submitted: vec![0; config.resource_capacity as usize],
            sequence: 0,
            fence_value: 0,
            dropped: 0,
            pending_drops: 0,
            pending_frame: None,
            successor: None,
            latest: None,
            faulted: false,
            stopped: false,
        })
    }

    /// The backend, for its device and adapter identity. Staging stays with
    /// [`Self::publish`].
    #[must_use]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Current stream parameters (the last installed configuration).
    #[must_use]
    pub fn params(&self) -> &NativeStreamParams {
        &self.params
    }

    /// The installed pool and the descriptor of the newest frame published
    /// into it, for a copy of what consumers currently see (the CPU mirror
    /// priming a new consumer). Reads of its slot submitted on the producer's
    /// own queue before the next publication see that frame; the slot is
    /// rewritten only after a later publication claims it.
    #[must_use]
    pub fn latest(&self) -> Option<(&B::SurfacePool, &FrameDescriptor)> {
        Some((self.pool.as_ref()?, self.latest.as_ref()?))
    }

    /// Whether a reconfiguration is waiting for capacity.
    #[must_use]
    pub fn reconfiguration_pending(&self) -> bool {
        self.pending_params.is_some()
    }

    pub fn attach(&mut self, holding: u32) -> Result<NativeArenaGrant<B::SurfaceHandle, B::SyncHandle>, ArenaError> {
        let consumer = self.arena.attach(holding)?;
        self.grant(consumer)
    }

    pub fn attach_process(
        &mut self,
        holding: u32,
        pid: u32,
    ) -> Result<NativeArenaGrant<B::SurfaceHandle, B::SyncHandle, RemoteConsumerGrant>, ArenaError> {
        let consumer = self.arena.attach_process(holding, pid)?;
        self.grant(consumer)
    }

    /// [`ArenaProducer::attach_process_handle`] for native resources: bound to
    /// a process handle the host holds for its verified setup peer.
    #[cfg(windows)]
    pub fn attach_process_handle(
        &mut self,
        holding: u32,
        process: std::os::windows::io::BorrowedHandle<'_>,
    ) -> Result<NativeArenaGrant<B::SurfaceHandle, B::SyncHandle, RemoteConsumerGrant>, ArenaError> {
        let consumer = self.arena.attach_process_handle(holding, process)?;
        self.grant(consumer)
    }

    fn grant<G>(&self, consumer: G) -> Result<NativeArenaGrant<B::SurfaceHandle, B::SyncHandle, G>, ArenaError> {
        let pool = self.pool.as_ref().ok_or(ArenaError::Configuration("native allocation is paused"))?;
        // On export failure, local handle owners must drop before the grant
        // acknowledges its mapping reference. Do not move the grant into a
        // partially evaluated struct initializer before these fallible calls.
        let surface_handles = self.backend.export_surface_handles(pool)?;
        let sync_handle = self.backend.export_sync_handle(&self.fence)?;
        Ok(NativeArenaGrant {
            consumer,
            pool_id: self.backend.pool_id(pool),
            surface_handles,
            fence_id: self.backend.fence_id(&self.fence),
            sync_handle,
        })
    }

    pub fn reconfigure(&mut self, params: NativeStreamParams) -> Result<ReconfigurationStatus, ArenaError> {
        if self.faulted || self.stopped {
            return Err(ArenaError::Closed);
        }
        if self.pending_params.is_some() || self.pending_frame.is_some() {
            return Err(crate::acquisition::AdmissionError::ReconfigurationPending.into());
        }
        let bound = self.backend.pool_allocation_upper_bound(&params, self.submitted.len() as u32)?;
        let readiness = self.backend.producer_completion_timeline(&self.fence)?;
        self.arena.begin_native_reconfiguration(bound, || {
            self.pending_params = Some((params, bound));
            Box::new(RetiredNativePool {
                _pool: self.pool.take().expect("installed native pool"),
                readiness,
                submitted: self.fence_value,
            })
        })?;
        self.advance_reconfiguration()
    }

    pub fn advance_reconfiguration(&mut self) -> Result<ReconfigurationStatus, ArenaError> {
        if self.faulted || self.stopped {
            return Err(ArenaError::Closed);
        }
        let Some((params, bound)) = &self.pending_params else {
            return Ok(ReconfigurationStatus::Ready {
                generation: self.generation,
            });
        };
        let (status, pool) = self.arena.advance_with_allocation(|| {
            let pool = self
                .backend
                .allocate_surface_pool_bounded(params, self.submitted.len() as u32, *bound)?;
            let bytes = self.backend.allocated_pool_bytes(&pool)?;
            Ok((pool, bytes))
        })?;
        if let Some(pool) = pool {
            self.pool = Some(pool);
            self.latest = None;
            self.params = self.pending_params.take().expect("installed native proposal").0;
            self.submitted.fill(0);
            let ReconfigurationStatus::Ready { generation } = status else {
                unreachable!("installed pool")
            };
            self.generation = generation;
            self.arena.signal_reconfiguration()?;
        }
        Ok(status)
    }

    pub fn configuration_offer(&mut self, incarnation: IncarnationId) -> Result<Option<NativeConfigurationGrant<B>>, ArenaError> {
        self.arena
            .configuration_offer(incarnation)?
            .map(|consumer| self.grant(consumer))
            .transpose()
    }

    pub fn publish(&mut self, frame: &B::CapturedFrame, timestamp_ns: u64) -> Result<PublishOutcome, ArenaError> {
        if self.faulted || self.stopped {
            return Err(ArenaError::Closed);
        }
        let hint = self.backend.frame_slot_hint(frame);
        self.publish_with(timestamp_ns, hint, |backend, pool, slot, fence, value| {
            backend.stage_frame(pool, slot, frame)?;
            backend.signal_fence(fence, value)
        })
    }

    // All writers go through the same acquisition, consumer retirement and
    // producer completion checks. A failed submit poisons the arena.
    pub(super) fn publish_with(
        &mut self,
        timestamp_ns: u64,
        hint: Option<u32>,
        submit: impl FnOnce(&mut B, &mut B::SurfacePool, u32, &mut B::Fence, u64) -> crate::Result<()>,
    ) -> Result<PublishOutcome, ArenaError> {
        if !self.prepare_with(timestamp_ns, hint, None, submit)? {
            return Ok(PublishOutcome::Dropped);
        }
        self.commit_pending()
    }

    pub(super) fn prepare_with(
        &mut self,
        timestamp_ns: u64,
        hint: Option<u32>,
        predecessor: Option<(u64, u64)>,
        submit: impl FnOnce(&mut B, &mut B::SurfacePool, u32, &mut B::Fence, u64) -> crate::Result<()>,
    ) -> Result<bool, ArenaError> {
        if self.faulted || self.stopped {
            return Err(ArenaError::Closed);
        }
        // Only the owner of the preceding submission may append to the FIFO.
        if self.successor.is_some()
            || self
                .pending_frame
                .as_ref()
                .is_some_and(|f| Some((f.fence_id, f.fence_value)) != predecessor)
        {
            return Err(ArenaError::Configuration("publication already pending"));
        }
        self.faulted = true;
        match self.prepare_frame(timestamp_ns, hint, submit) {
            Ok(frame) => {
                self.faulted = false;
                if let Some(frame) = frame {
                    if self.pending_frame.is_some() {
                        self.successor = Some(frame)
                    } else {
                        self.pending_frame = Some(frame)
                    }
                    // Each prepared descriptor already includes its preceding drops.
                    self.pending_drops = 0;
                    Ok(true)
                } else {
                    self.dropped = self.dropped.saturating_add(1);
                    self.pending_drops = self.pending_drops.saturating_add(1);
                    Ok(false)
                }
            }
            Err(e) => {
                self.arena.stop();
                Err(e)
            }
        }
    }

    #[cfg(any(test, all(target_os = "macos", feature = "backend-macos")))]
    pub(super) fn finish_render(&mut self, id: u64, value: u64, signaled: bool) -> Result<PublishOutcome, ArenaError> {
        if !self
            .pending_frame
            .as_ref()
            .is_some_and(|f| f.fence_id == id && f.fence_value == value)
        {
            return Err(ArenaError::Closed);
        }
        if !signaled {
            self.stop();
            return Err(ArenaError::RecoveryRequired {
                reason: "render completion cancelled".into(),
            });
        }
        self.commit_pending()
    }

    fn commit_pending(&mut self) -> Result<PublishOutcome, ArenaError> {
        if self.stopped || self.faulted {
            return Err(ArenaError::Closed);
        }
        let frame = self.pending_frame.take().ok_or(ArenaError::Mapping("missing prepared frame"))?;
        self.faulted = true;
        let result = self.arena.commit_resource(frame);
        if result.is_err() {
            self.arena.stop()
        } else {
            if matches!(result, Ok(PublishOutcome::Published { .. })) {
                self.latest = Some(frame);
            }
            self.pending_frame = self.successor.take();
            self.faulted = false;
        }
        result
    }

    fn prepare_frame(
        &mut self,
        timestamp_ns: u64,
        hint: Option<u32>,
        submit: impl FnOnce(&mut B, &mut B::SurfacePool, u32, &mut B::Fence, u64) -> crate::Result<()>,
    ) -> Result<Option<FrameDescriptor>, ArenaError> {
        self.sequence = self.sequence.checked_add(1).ok_or(ArenaError::GenerationsExhausted)?;
        let ready = self.backend.completed_producer_value(&self.fence)?;
        let mut submit = Some(submit);
        let pool = &mut self.pool;
        self.arena.prepare_resource(|slot, previous_cursor| {
            let pool = pool.as_mut().expect("installed arena has a native pool");
            // The first write can already have signaled but still be private.
            if self.pending_frame.as_ref().is_some_and(|f| f.slot_id == slot)
                || hint.is_some_and(|hint| hint != slot)
                || self.submitted[slot as usize] > ready
            {
                return Ok(None);
            }
            let candidate = SlotReuseCandidate {
                slot_id: slot,
                last_cursor: previous_cursor,
            };
            match self.backend.claim_reusable_slot(pool, &[candidate])? {
                SlotClaim::WouldBlock => return Ok(None),
                SlotClaim::Ready { slot_id } if slot_id != slot => {
                    return Err(ArenaError::Mapping("backend selected an unclaimed native slot"));
                }
                SlotClaim::Ready { .. } => {}
            }
            self.fence_value = self.fence_value.checked_add(1).ok_or(ArenaError::GenerationsExhausted)?;
            self.submitted[slot as usize] = self.fence_value;
            let write = submit.take().ok_or(ArenaError::Mapping("native slot already written"))?;
            write(&mut self.backend, pool, slot, &mut self.fence, self.fence_value)?;
            Ok(Some(FrameDescriptor {
                sequence: self.sequence,
                timestamp_ns,
                config_generation: self.generation,
                pool_id: self.backend.pool_id(pool),
                slot_id: slot,
                width: self.params.width,
                height: self.params.height,
                pixel_format: self.params.pixel_format as u32,
                color_space: self.params.color_space as u32,
                payload_kind: self.backend.payload_kind() as u32,
                modifier: self.params.modifier,
                sync_kind: FrameSyncKind::NativeTimeline as u32,
                fence_id: self.backend.fence_id(&self.fence),
                fence_value: self.fence_value,
                damage_kind: DamageKind::FullFrame as u32,
                damage_base_sequence: self.sequence,
                dropped_before_publish: self.pending_drops,
                producer_drop_count: self.dropped,
                ..FrameDescriptor::default()
            }))
        })
    }

    pub fn register_release_timeline(
        &mut self,
        incarnation: IncarnationId,
        timeline: Arc<dyn ReleaseTimeline>,
    ) -> Result<ReleaseTimelineRegistration, ArenaError> {
        self.arena.register_release_timeline(incarnation, timeline)
    }

    pub fn poll_cleanup(&mut self) -> Result<usize, ArenaError> {
        self.arena.poll_cleanup()
    }

    pub fn cleanup_failures(&self) -> Vec<crate::acquisition::arena::CleanupFailure> {
        self.arena.cleanup_failures()
    }

    pub fn retry_cleanup(&mut self, incarnation: IncarnationId) -> Result<(), ArenaError> {
        self.arena.retry_cleanup(incarnation)
    }

    pub fn close(&mut self, incarnation: IncarnationId) -> Result<(), ArenaError> {
        self.arena.close(incarnation)
    }

    /// End publication and acquisition while preserving all unresolved use.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.arena.stop();
    }

    /// The host may dispose the producer only after consumer ownership and
    /// actual producer writes have drained. It must also relinquish all its
    /// other producer/setup owners before treating the allocation as destroyed.
    pub fn poll_shutdown_ready(&mut self) -> Result<bool, ArenaError> {
        if self.faulted {
            return Err(ArenaError::RecoveryRequired {
                reason: "native producer failed; backend use may be unresolved".to_owned(),
            });
        }
        if !self.stopped || !self.arena.poll_shutdown_ready()? {
            return Ok(false);
        }
        Ok(self.backend.completed_producer_value(&self.fence)? >= self.fence_value)
    }
}
