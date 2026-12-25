// CPU coverage for the same two-ticket publication path used by Metal.
use std::time::Duration;

use super::*;
use crate::{
    acquisition::arena::{AcquireOutcome, ArenaConfig, ArenaConsumer, ArenaError, PublishOutcome, ReleaseTimeline},
    model::{ColorSpace, PixelFormat},
    native::arena::{ArenaNativeBackend, NativeArenaProducer},
};

// One RGBA pixel per slot. Reconfiguration must be rejected while a write is pending.
impl ArenaNativeBackend for FakeNativeBackend {
    fn pool_allocation_upper_bound(&self, _: &NativeStreamParams, slots: u32) -> Result<u64> {
        Ok(4 * u64::from(slots))
    }

    fn allocate_surface_pool_bounded(&mut self, params: &NativeStreamParams, slots: u32, reserved: u64) -> Result<FakeSurfacePool> {
        assert!(reserved >= self.pool_allocation_upper_bound(params, slots)?);
        self.allocate_surface_pool(params, slots)
    }

    fn allocated_pool_bytes(&self, pool: &FakeSurfacePool) -> Result<u64> {
        Ok(4 * pool.inner.lock().unwrap().slots.len() as u64)
    }

    fn completed_producer_value(&self, fence: &FakeFence) -> Result<u64> {
        Ok(fence.value.load(Ordering::Acquire))
    }

    fn producer_completion_timeline(&self, _: &FakeFence) -> Result<Arc<dyn ReleaseTimeline>> {
        unreachable!("pending writes must block pool retirement")
    }
}

type Writer = NativeArenaProducer<FakeNativeBackend>;

fn pair() -> (Writer, ArenaConsumer) {
    let params = NativeStreamParams {
        width: 1,
        height: 1,
        pixel_format: PixelFormat::Rgba8Unorm,
        color_space: ColorSpace::Srgb,
        modifier: 0,
    };
    let config = ArenaConfig {
        resource_capacity: 5,
        retained_history: 2,
        producer_reserve: 2,
        payload_capacity: 0,
        memory_budget: 1024 * 1024,
        max_incarnations: 1,
        drain_timeout: Duration::from_secs(5),
    };
    let mut writer = Writer::new(FakeNativeBackend::new(FakeSurfaceRegistry::default()), params, config).unwrap();
    let reader = writer.attach(1).unwrap().into_consumer().unwrap();
    (writer, reader)
}

fn prepare(writer: &mut Writer, predecessor: Option<(u64, u64)>, shade: u8) -> (u64, u64) {
    let mut ticket = None;
    assert!(
        writer
            .prepare_with(u64::from(shade), None, predecessor, |backend, pool, slot, fence, value| {
                backend.stage_frame(pool, slot, &FakeCapturedFrame { bytes: vec![shade; 4] })?;
                ticket = Some((backend.fence_id(fence), value));
                backend.signal_fence(fence, value)
            })
            .unwrap()
    );
    ticket.unwrap()
}

#[test]
fn private_slots_publish_once_in_order_even_when_both_writes_are_ready() {
    let (mut writer, reader) = pair();
    let first = prepare(&mut writer, None, 11);
    let reject = |writer: &mut Writer, predecessor| {
        assert!(matches!(
            writer.prepare_with(0, None, predecessor, |_, _, _, _, _| unreachable!()),
            Err(ArenaError::Configuration(_))
        ));
    };
    reject(&mut writer, None);
    reject(&mut writer, Some((first.0 + 1, first.1)));
    let second = prepare(&mut writer, Some(first), 22);
    reject(&mut writer, Some(second));
    assert!(writer.reconfigure(writer.params().clone()).is_err());
    assert!(matches!(writer.finish_render(second.0, second.1, true), Err(ArenaError::Closed)));
    assert!(matches!(reader.acquire_latest(0).unwrap(), AcquireOutcome::Empty));
    let mut previous = None;
    for (cursor, (id, value), shade) in [(1, first, 11), (2, second, 22)] {
        assert_eq!(writer.finish_render(id, value, true).unwrap(), PublishOutcome::Published { cursor });
        assert!(matches!(writer.finish_render(id, value, true), Err(ArenaError::Closed)));
        let AcquireOutcome::Frame(lease) = reader.acquire_latest(cursor - 1).unwrap() else {
            panic!("missing frame {cursor}")
        };
        let d = lease.descriptor();
        assert_eq!((d.cursor, d.fence_id, d.fence_value), (cursor, id, value));
        assert_ne!(previous, Some(d.slot_id));
        previous = Some(d.slot_id);
        assert_eq!(
            writer.backend().registry.surface_bytes(d.pool_id, d.slot_id).unwrap(),
            vec![shade; 4]
        );
    }
}

#[test]
fn cancellation_cannot_publish_either_private_write() {
    let (mut writer, reader) = pair();
    let first = prepare(&mut writer, None, 11);
    let second = prepare(&mut writer, Some(first), 22);
    assert!(matches!(
        writer.finish_render(first.0, first.1, false),
        Err(ArenaError::RecoveryRequired { .. })
    ));
    for (id, value) in [first, second] {
        assert!(matches!(writer.finish_render(id, value, true), Err(ArenaError::Closed)));
    }
    assert!(matches!(reader.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
}

#[test]
fn cancelled_pair_drains_only_after_both_late_completions() {
    let (mut writer, reader) = pair();
    let mut timeline = None;
    let mut stage = |predecessor, shade| {
        let mut ticket = None;
        assert!(
            writer
                .prepare_with(u64::from(shade), None, predecessor, |backend, pool, slot, fence, value| {
                    backend.stage_frame(pool, slot, &FakeCapturedFrame { bytes: vec![shade; 4] })?;
                    timeline.get_or_insert_with(|| Arc::clone(&fence.value));
                    ticket = Some((backend.fence_id(fence), value));
                    Ok(())
                })
                .unwrap()
        );
        ticket.unwrap()
    };
    let first = stage(None, 11);
    let second = stage(Some(first), 22);
    assert_eq!(first.0, second.0);
    assert!(first.1 < second.1);
    let timeline = timeline.unwrap();
    assert_eq!(timeline.load(Ordering::Acquire), 0);
    assert!(matches!(
        writer.finish_render(first.0, first.1, false),
        Err(ArenaError::RecoveryRequired { .. })
    ));
    assert!(matches!(reader.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
    // No reader holds a lease. Only outstanding writes can prevent shutdown.
    drop(reader);
    assert!(!writer.poll_shutdown_ready().unwrap());
    for ((id, value), drained) in [(first, false), (second, true)] {
        timeline.store(value, Ordering::Release);
        assert!(matches!(writer.finish_render(id, value, true), Err(ArenaError::Closed)));
        assert_eq!(writer.poll_shutdown_ready().unwrap(), drained);
    }
}

#[test]
fn failed_successor_poisons_the_outstanding_write() {
    let (mut writer, reader) = pair();
    let first = prepare(&mut writer, None, 11);
    let failed = writer.prepare_with(22, None, Some(first), |_, _, _, _, _| {
        Err(CaptureTransferError::NativeBackend {
            operation: "submit",
            message: "injected failure".into(),
        })
    });
    assert!(failed.is_err());
    assert!(matches!(writer.finish_render(first.0, first.1, true), Err(ArenaError::Closed)));
    assert!(matches!(reader.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
    assert!(matches!(writer.poll_shutdown_ready(), Err(ArenaError::RecoveryRequired { .. })));
}
