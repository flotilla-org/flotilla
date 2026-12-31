#[path = "support/page_size.rs"]
mod allocation_pages;
use std::ptr;

use jackstay::{
    acquisition::arena::FrameDescriptor,
    ffi::*,
    ffi_acquisition::{producer::*, *},
};

fn config(payload_capacity: u64, memory_budget: u64) -> JsCpuProducerConfig {
    JsCpuProducerConfig {
        resource_capacity: 6,
        retained_history: 2,
        producer_reserve: 1,
        max_incarnations: 2,
        payload_capacity,
        memory_budget,
        drain_timeout_ns: 5_000_000_000,
    }
}

unsafe fn publish(producer: *mut JsCpuProducer, bytes: &[u8]) -> JsStatus {
    let descriptor = FrameDescriptor {
        width: (bytes.len() / 4) as u32,
        height: 1,
        stride: bytes.len() as u32,
        pixel_format: JS_PIXEL_FORMAT_BGRA8_UNORM,
        ..Default::default()
    };
    let mut cursor = 0;
    // SAFETY: caller owns producer; descriptor and byte/output buffers are live.
    unsafe { js_cpu_producer_publish(producer, &descriptor, bytes.as_ptr(), bytes.len(), &mut cursor) }
}

#[test]
fn c_producer_reserves_duplicate_holds_and_refuses_destruction_until_frames_retire() {
    // SAFETY: exclusive handles and valid disjoint buffers; each owner is
    // destroyed once, and byte borrows stay within the held frame lifetime.
    unsafe {
        let mut producer = ptr::null_mut();
        let mut consumer = ptr::null_mut();
        assert_eq!(js_cpu_producer_create(&config(4, 1024 * 1024), &mut producer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(producer, 4, &mut consumer), JS_STATUS_CAPACITY);
        assert!(consumer.is_null());
        assert_eq!(js_cpu_producer_attach(producer, 2, &mut consumer), JS_STATUS_OK);
        assert_eq!(publish(producer, b"held"), JS_STATUS_OK);
        let mut first = ptr::null_mut();
        let mut second = ptr::null_mut();
        let mut spare = ptr::null_mut();
        let mut range = JsAcquisitionRange::default();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut first, &mut range),
            JS_STATUS_OK
        );
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut second, &mut range),
            JS_STATUS_OK
        );
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut spare, &mut range),
            JS_STATUS_HOLDING_LIMIT
        );
        for _ in 0..100 {
            assert_eq!(publish(producer, b"next"), JS_STATUS_OK);
        }
        assert_eq!(js_acquired_frame_release(&mut first), JS_STATUS_OK);
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut spare, &mut range),
            JS_STATUS_OK
        );
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_DRAINING);
        assert!(!producer.is_null());
        let mut rejected = ptr::null_mut();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut rejected, &mut range),
            JS_STATUS_CLOSED
        );
        assert_eq!(publish(producer, b"late"), JS_STATUS_CLOSED);
        js_acquisition_consumer_destroy(&mut consumer);
        let mut bytes = ptr::null();
        let mut len = 0;
        assert_eq!(js_acquired_frame_bytes(second, &mut bytes, &mut len), JS_STATUS_OK);
        assert_eq!(std::slice::from_raw_parts(bytes, len), b"held");
        assert_eq!(js_acquired_frame_release(&mut spare), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_DRAINING);
        assert_eq!(js_acquired_frame_release(&mut second), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
        assert!(producer.is_null());
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
    }
}

#[test]
fn c_producer_reports_a_capacity_pause_and_resumes_after_the_old_frame_retires() {
    // SAFETY: exclusively owned matching handles, no concurrent operations.
    unsafe {
        let mut producer = ptr::null_mut();
        let mut consumer = ptr::null_mut();
        assert_eq!(js_cpu_producer_create(&config(32 * 1024, 512 * 1024), &mut producer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(producer, 1, &mut consumer), JS_STATUS_OK);
        assert_eq!(publish(producer, b"held"), JS_STATUS_OK);
        let mut old = ptr::null_mut();
        let mut range = JsAcquisitionRange::default();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut old, &mut range),
            JS_STATUS_OK
        );
        let mut transition = JsCpuReconfiguration::default();
        assert_eq!(
            js_cpu_producer_reconfigure(producer, 64 * 1024, &mut transition),
            JS_STATUS_PAUSED_CAPACITY
        );
        assert!(transition.requested_bytes > transition.available_bytes);
        assert_eq!(publish(producer, b"drop"), JS_STATUS_DROPPED);
        assert_eq!(js_acquisition_relinquish_configuration(consumer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_configure_consumer(producer, consumer), JS_STATUS_EMPTY);
        assert_eq!(js_cpu_producer_advance(producer, &mut transition), JS_STATUS_PAUSED_CAPACITY);
        assert_eq!(js_acquired_frame_release(&mut old), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_advance(producer, &mut transition), JS_STATUS_OK);
        assert!(transition.generation > 1);
        assert_eq!(js_cpu_producer_configure_consumer(producer, consumer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_configure_consumer(producer, consumer), JS_STATUS_EMPTY);
        assert_eq!(publish(producer, b"new size"), JS_STATUS_OK);
        let mut frame = ptr::null_mut();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut frame, &mut range),
            JS_STATUS_OK
        );
        let mut descriptor = FrameDescriptor::default();
        assert_eq!(js_acquired_frame_describe(frame, &mut descriptor), JS_STATUS_OK);
        assert_eq!(descriptor.config_generation, transition.generation);
        assert_eq!(descriptor.sync_kind, JS_FRAME_SYNC_CPU_COPY_COMPLETE);
        assert_eq!(js_acquired_frame_release(&mut frame), JS_STATUS_OK);
        js_acquisition_consumer_destroy(&mut consumer);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
    }
}

#[test]
fn a_foreign_current_configuration_is_rejected_even_if_incarnation_numbers_match() {
    // SAFETY: valid exclusive handles; cross-producer association is checked
    // by the API and must return an error before importing an offer.
    unsafe {
        let mut first = ptr::null_mut();
        let mut second = ptr::null_mut();
        let mut consumer = ptr::null_mut();
        let mut other = ptr::null_mut();
        assert_eq!(js_cpu_producer_create(&config(4, 1024 * 1024), &mut first), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_create(&config(4, 1024 * 1024), &mut second), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(second, 1, &mut consumer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(first, 1, &mut other), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_configure_consumer(first, consumer), JS_STATUS_INVALID_ARGUMENT);
        js_acquisition_consumer_destroy(&mut consumer);
        js_acquisition_consumer_destroy(&mut other);
        assert_eq!(js_cpu_producer_destroy(&mut first), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_destroy(&mut second), JS_STATUS_OK);
    }
}

#[test]
fn a_drain_timeout_keeps_the_owner_and_storage_until_actual_release() {
    // SAFETY: valid exclusive handles and disjoint outputs; no GPU or other
    // asynchronous access is submitted, so dropping the held frame ends use.
    unsafe {
        let mut producer = ptr::null_mut();
        let mut consumer = ptr::null_mut();
        let mut limits = config(4, 1024 * 1024);
        limits.drain_timeout_ns = 1;
        assert_eq!(js_cpu_producer_create(&limits, &mut producer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(producer, 1, &mut consumer), JS_STATUS_OK);
        assert_eq!(publish(producer, b"held"), JS_STATUS_OK);
        let mut frame = ptr::null_mut();
        let mut range = JsAcquisitionRange::default();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut frame, &mut range),
            JS_STATUS_OK
        );
        js_acquisition_consumer_destroy(&mut consumer);
        assert!(matches!(
            js_cpu_producer_destroy(&mut producer),
            JS_STATUS_DRAINING | JS_STATUS_RECOVERY_REQUIRED
        ));
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_RECOVERY_REQUIRED);
        assert!(!producer.is_null());
        let mut bytes = ptr::null();
        let mut len = 0;
        assert_eq!(js_acquired_frame_bytes(frame, &mut bytes, &mut len), JS_STATUS_OK);
        assert_eq!(std::slice::from_raw_parts(bytes, len), b"held");
        assert_eq!(js_acquired_frame_release(&mut frame), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
    }
}

// Issue #75: the C reserve/commit path publishes without copy-in, preserves
// leased bytes across reuse, and abandon makes reservation capacity available.
#[test]
fn c_reservations_publish_and_preserve_live_leases() {
    use jackstay::acquisition::arena::{WriterDescriptor, WriterSlot};
    // SAFETY: serialized exclusive owners, disjoint output buffers. All views
    // finish before commit/abandon and exported views are closed before owners.
    unsafe {
        let mut producer = ptr::null_mut();
        let mut consumer = ptr::null_mut();
        assert_eq!(js_cpu_producer_create(&config(4, 1 << 20), &mut producer), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_attach(producer, 1, &mut consumer), JS_STATUS_OK);
        assert_eq!(publish(producer, b"held"), JS_STATUS_OK);
        let mut held = ptr::null_mut();
        let mut range = JsAcquisitionRange::default();
        assert_eq!(
            js_acquisition_acquire(consumer, JS_ACQUIRE_LATEST, 0, &mut held, &mut range),
            JS_STATUS_OK
        );
        for value in 0..32u8 {
            let mut reservation = ptr::null_mut();
            let mut bytes = ptr::null_mut();
            let mut len = 0;
            let mut slot = WriterSlot {
                arena_scope: [0; 16],
                generation: 0,
                slot: 0,
            };
            assert_eq!(
                js_cpu_producer_reserve(producer, &mut reservation, &mut bytes, &mut len, &mut slot),
                JS_STATUS_OK
            );
            assert_eq!(len, 4);
            if value % 3 == 0 {
                assert_eq!(js_cpu_producer_abandon(&mut reservation), JS_STATUS_OK);
            } else {
                std::slice::from_raw_parts_mut(bytes, len).fill(value);
                let descriptor = FrameDescriptor {
                    payload_len: 4,
                    width: 1,
                    height: 1,
                    stride: 4,
                    pixel_format: JS_PIXEL_FORMAT_BGRA8_UNORM,
                    ..Default::default()
                };
                let mut cursor = 0;
                assert_eq!(js_cpu_producer_commit(&mut reservation, &descriptor, &mut cursor), JS_STATUS_OK);
                assert!(cursor > 1);
            }
            assert!(reservation.is_null());
            let mut bytes = ptr::null();
            let mut len = 0;
            assert_eq!(js_acquired_frame_bytes(held, &mut bytes, &mut len), JS_STATUS_OK);
            assert_eq!(std::slice::from_raw_parts(bytes, len), b"held");
        }
        let mut export = ptr::null_mut();
        let mut object = JS_OS_OBJECT_NONE;
        let mut layout = WriterDescriptor {
            arena_scope: [0; 16],
            generation: 0,
            map_len: 0,
            slot_capacity: 0,
            slots: 0,
        };
        assert_eq!(
            js_cpu_producer_export_writer(producer, &mut export, &mut layout, &mut object),
            JS_STATUS_OK
        );
        let mut writer = ptr::null_mut();
        assert_eq!(js_cpu_writer_import(&layout, &mut object, &mut writer), JS_STATUS_OK);
        let mut reservation = ptr::null_mut();
        let mut bytes = ptr::null_mut();
        let mut len = 0;
        let mut slot = WriterSlot {
            arena_scope: [0; 16],
            generation: 0,
            slot: 0,
        };
        assert_eq!(
            js_cpu_producer_reserve(producer, &mut reservation, &mut bytes, &mut len, &mut slot),
            JS_STATUS_OK
        );
        let mut transition = JsCpuReconfiguration::default();
        assert_eq!(js_cpu_producer_reconfigure(producer, 8, &mut transition), JS_STATUS_OK);
        let descriptor = FrameDescriptor {
            payload_len: 4,
            width: 1,
            height: 1,
            stride: 4,
            pixel_format: JS_PIXEL_FORMAT_BGRA8_UNORM,
            ..Default::default()
        };
        let mut cursor = 0;
        assert_eq!(
            js_cpu_producer_commit(&mut reservation, &descriptor, &mut cursor),
            JS_STATUS_INVALID_ARGUMENT
        );
        assert!(reservation.is_null());
        assert_eq!(
            js_cpu_producer_reserve(producer, &mut reservation, &mut bytes, &mut len, &mut slot),
            JS_STATUS_OK
        );
        assert_eq!(js_cpu_writer_slot_view(writer, &slot, &mut bytes, &mut len), JS_STATUS_STALE);
        assert!(bytes.is_null());
        assert_eq!(len, 0);
        js_cpu_producer_abandon(&mut reservation);
        js_cpu_writer_destroy(&mut writer);
        js_cpu_writer_export_destroy(&mut export);
        js_acquired_frame_release(&mut held);
        js_acquisition_consumer_destroy(&mut consumer);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
    }
}

// Issue #75: C reserve/export return no object during a capacity pause, and
// export lifetime keeps old payload charged until every child mapping closes.
#[test]
fn c_reserve_and_export_pause_until_old_export_retires() {
    let page = allocation_pages::page_size();
    use jackstay::acquisition::arena::{WriterDescriptor, WriterSlot};
    // SAFETY: exclusive handles and disjoint outputs; duplicate object is closed
    // before its export owner, with no outstanding delegate writes or views.
    unsafe {
        let mut producer = ptr::null_mut();
        assert_eq!(
            js_cpu_producer_create(&config(page as u64, (16 * page) as u64), &mut producer),
            JS_STATUS_OK
        );
        let mut export = ptr::null_mut();
        let mut object = JS_OS_OBJECT_NONE;
        let mut layout = WriterDescriptor {
            arena_scope: [0; 16],
            generation: 0,
            map_len: 0,
            slot_capacity: 0,
            slots: 0,
        };
        assert_eq!(
            js_cpu_producer_export_writer(producer, &mut export, &mut layout, &mut object),
            JS_STATUS_OK
        );
        let mut writer = ptr::null_mut();
        assert_eq!(js_cpu_writer_import(&layout, &mut object, &mut writer), JS_STATUS_OK);
        let mut transition = JsCpuReconfiguration::default();
        // Replacement: 12 payload pages + records/control = 14 pages.
        // Old export retains 7 more pages, exceeding the 16-page budget.
        assert_eq!(
            js_cpu_producer_reconfigure(producer, (2 * page) as u64, &mut transition),
            JS_STATUS_PAUSED_CAPACITY
        );
        let mut reservation = ptr::null_mut();
        let mut bytes = ptr::null_mut();
        let mut len = 0;
        let mut slot = WriterSlot {
            arena_scope: [0; 16],
            generation: 0,
            slot: 0,
        };
        assert_eq!(
            js_cpu_producer_reserve(producer, &mut reservation, &mut bytes, &mut len, &mut slot),
            JS_STATUS_DROPPED
        );
        assert!(reservation.is_null());
        assert!(bytes.is_null());
        assert_eq!(len, 0);
        let mut paused_export = ptr::null_mut();
        assert_eq!(
            js_cpu_producer_export_writer(producer, &mut paused_export, &mut layout, &mut object),
            JS_STATUS_DROPPED
        );
        assert!(paused_export.is_null());
        assert_eq!(object, JS_OS_OBJECT_NONE);
        assert_eq!(js_cpu_writer_destroy(&mut writer), JS_STATUS_OK);
        assert_eq!(js_cpu_writer_export_destroy(&mut export), JS_STATUS_OK);
        assert_eq!(js_cpu_producer_advance(producer, &mut transition), JS_STATUS_OK);
        assert_eq!(
            js_cpu_producer_reserve(producer, &mut reservation, &mut bytes, &mut len, &mut slot),
            JS_STATUS_OK
        );
        assert_eq!(len, 2 * page);
        js_cpu_producer_abandon(&mut reservation);
        assert_eq!(js_cpu_producer_destroy(&mut producer), JS_STATUS_OK);
    }
}
