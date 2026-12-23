use std::{process::Command, time::Duration};

use jackstay::{
    acquisition::arena::{
        AcquireOutcome, ArenaConfig, ArenaConsumer, ArenaProducer, Cancellation, ConsumerGrant, FrameDescriptor, PublishOutcome,
        WaitInterest, WaitOutcome,
    },
    model::host_time_ns,
};

#[path = "support/child.rs"]
mod child;
#[path = "support/setup.rs"]
mod setup;

fn config() -> ArenaConfig {
    ArenaConfig {
        resource_capacity: 6,
        retained_history: 2,
        producer_reserve: 1,
        payload_capacity: 4,
        memory_budget: 1024 * 1024,
        max_incarnations: 4,
        drain_timeout: std::time::Duration::from_secs(5),
    }
}

#[test]
fn a_mapped_cpu_lease_keeps_its_descriptor_and_bytes_after_many_ring_wraps() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
    let descriptor = FrameDescriptor {
        sequence: 7,
        width: 1,
        height: 1,
        stride: 4,
        ..FrameDescriptor::default()
    };
    assert_eq!(
        producer.publish(descriptor, b"abcd").unwrap(),
        PublishOutcome::Published { cursor: 1 }
    );
    let AcquireOutcome::Frame(held) = consumer.acquire_latest(0).unwrap() else {
        panic!("first frame missing")
    };
    assert_eq!(held.bytes(), b"abcd");
    for sequence in 8..108 {
        assert!(matches!(
            producer.publish(FrameDescriptor { sequence, ..descriptor }, b"wxyz").unwrap(),
            PublishOutcome::Published { .. }
        ));
        assert_eq!(held.bytes(), b"abcd");
        assert_eq!(held.descriptor().sequence, 7);
    }
    let AcquireOutcome::Frame(latest) = consumer.acquire_latest(held.cursor()).unwrap() else {
        panic!("latest frame missing")
    };
    assert_eq!(latest.bytes(), b"wxyz");
    assert_eq!(latest.descriptor().sequence, 107);
}

#[test]
fn publishing_stamps_unset_timestamps_with_host_time() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
    let before = host_time_ns();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let AcquireOutcome::Frame(stamped) = consumer.acquire_latest(0).unwrap() else {
        panic!("stamped frame missing")
    };
    assert!((before..=host_time_ns()).contains(&stamped.descriptor().timestamp_ns));
    let given = FrameDescriptor {
        timestamp_ns: 5,
        ..FrameDescriptor::default()
    };
    producer.publish(given, b"wxyz").unwrap();
    let AcquireOutcome::Frame(kept) = consumer.acquire_latest(stamped.cursor()).unwrap() else {
        panic!("timestamped frame missing")
    };
    assert_eq!(kept.descriptor().timestamp_ns, 5);
}

#[test]
fn duplicate_and_overlapping_leases_keep_independent_holding_credit() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let first = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
    let second = ArenaConsumer::from_grant(producer.attach(1).unwrap()).unwrap();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let AcquireOutcome::Frame(a) = first.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    let AcquireOutcome::Frame(b) = first.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    let AcquireOutcome::Frame(c) = second.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    assert!(matches!(first.acquire_latest(0).unwrap(), AcquireOutcome::HoldingLimit));
    assert!(matches!(second.acquire_latest(0).unwrap(), AcquireOutcome::HoldingLimit));
    drop(a);
    for _ in 0..100 {
        assert!(matches!(
            producer.publish(FrameDescriptor::default(), b"wxyz").unwrap(),
            PublishOutcome::Published { .. }
        ));
    }
    assert_eq!(b.bytes(), b"abcd");
    assert_eq!(c.bytes(), b"abcd");
    let AcquireOutcome::Frame(new) = first.acquire_latest(0).unwrap() else {
        panic!("released credit unavailable")
    };
    assert_eq!(new.bytes(), b"wxyz");
    assert!(matches!(first.acquire_latest(0).unwrap(), AcquireOutcome::HoldingLimit));
}

#[test]
fn closure_stops_acquisition_but_old_leases_keep_capacity_until_their_owner_finishes() {
    let mut settings = config();
    settings.max_incarnations = 1;
    let mut producer = ArenaProducer::new(settings).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
    let old_id = consumer.incarnation();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let AcquireOutcome::Frame(held) = consumer.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    producer.close(old_id).unwrap();
    assert!(matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
    assert!(producer.attach(1).is_err());
    drop(consumer);
    assert!(producer.attach(1).is_err());
    for _ in 0..20 {
        producer.publish(FrameDescriptor::default(), b"wxyz").unwrap();
    }
    assert_eq!(held.bytes(), b"abcd");
    drop(held);
    let restarted = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
    assert_ne!(old_id, restarted.incarnation());
    let AcquireOutcome::Frame(frame) = restarted.acquire_latest(0).unwrap() else {
        panic!("restart cannot acquire")
    };
    assert_eq!(frame.bytes(), b"wxyz");
}

#[test]
fn an_abandoned_grant_returns_its_reservation_without_a_consumer_process() {
    let mut settings = config();
    settings.max_incarnations = 1;
    let mut producer = ArenaProducer::new(settings).unwrap();
    let grant = producer.attach(2).unwrap();
    assert!(producer.attach(1).is_err());
    drop(grant);
    let _consumer = ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap();
}

#[test]
fn producer_shutdown_preserves_held_payload_and_closes_new_acquisitions() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(1).unwrap()).unwrap();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    drop(producer);
    assert_eq!(frame.bytes(), b"abcd");
    assert!(matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
}

#[test]
fn stopped_producer_waits_for_both_consumer_mapping_and_frame_retirement() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(1).unwrap()).unwrap();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() else {
        panic!("missing frame")
    };
    assert!(!producer.poll_shutdown_ready().unwrap());
    producer.stop();
    assert!(matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
    assert!(producer.attach(1).is_err());
    assert!(!producer.poll_shutdown_ready().unwrap());
    drop(consumer);
    assert!(!producer.poll_shutdown_ready().unwrap());
    assert_eq!(frame.bytes(), b"abcd");
    drop(frame);
    assert!(producer.poll_shutdown_ready().unwrap());
}

#[test]
fn ordered_delivery_reports_a_published_gap_and_exact_selection_never_substitutes() {
    let mut producer = ArenaProducer::new(config()).unwrap();
    let consumer = ArenaConsumer::from_grant(producer.attach(1).unwrap()).unwrap();
    assert!(matches!(consumer.acquire_next(0).unwrap(), AcquireOutcome::Empty));
    for sequence in 1..=5 {
        producer
            .publish(
                FrameDescriptor {
                    sequence,
                    ..FrameDescriptor::default()
                },
                b"abcd",
            )
            .unwrap();
    }
    assert!(matches!(
        consumer.acquire_next(1).unwrap(),
        AcquireOutcome::Gap { first: 2, last: 3 }
    ));
    assert!(matches!(consumer.acquire_exact(2).unwrap(), AcquireOutcome::Miss { cursor: 2 }));
    let AcquireOutcome::Frame(first) = consumer.acquire_next(0).unwrap() else {
        panic!("oldest retained missing")
    };
    assert_eq!(first.cursor(), 4);
    drop(first);
    let AcquireOutcome::Frame(next) = consumer.acquire_next(4).unwrap() else {
        panic!("ordered successor missing")
    };
    assert_eq!(next.cursor(), 5);
    drop(next);
    assert!(matches!(consumer.acquire_next(5).unwrap(), AcquireOutcome::Empty));
    assert!(matches!(consumer.acquire_next(u64::MAX).unwrap(), AcquireOutcome::Empty));
    assert!(matches!(consumer.acquire_exact(u64::MAX).unwrap(), AcquireOutcome::Empty));
    assert!(consumer.acquire_exact(0).is_err());
}

#[test]
fn a_separate_consumer_process_retains_a_frame_with_no_per_frame_broker_exchange() {
    let listener = setup::Listener::bind("arena");
    let mut producer = ArenaProducer::new(config()).unwrap();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "mapped_arena_child", "--nocapture"])
        .env("JACKSTAY_ARENA_TEST_SOCKET", listener.address())
        .spawn()
        .unwrap();
    let (descriptor, fds) = producer.attach_process(2, child.id()).unwrap().into_parts().unwrap();
    let mut stream = listener.accept();
    stream.send(&descriptor);
    stream.send_objects(&child, &fds);
    assert_eq!(stream.read_byte(), 1);
    for sequence in 2..=100 {
        assert!(matches!(
            producer
                .publish(
                    FrameDescriptor {
                        sequence,
                        ..FrameDescriptor::default()
                    },
                    b"wxyz"
                )
                .unwrap(),
            PublishOutcome::Published { .. }
        ));
    }
    // Test barrier only: no frame metadata, acquire, or release message crosses
    // this channel after setup. The child's next acquire is shared-memory only.
    stream.write_byte(2);
    assert_eq!(stream.read_byte(), 3);
    producer
        .publish(
            FrameDescriptor {
                sequence: 101,
                ..FrameDescriptor::default()
            },
            b"next",
        )
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "subprocess helper invoked by a_separate_consumer_process_retains_a_frame_with_no_per_frame_broker_exchange"]
fn mapped_arena_child() {
    let mut stream = setup::Link::connect(&std::env::var("JACKSTAY_ARENA_TEST_SOCKET").unwrap());
    let descriptor = stream.recv();
    let fds = stream.recv_objects(6).try_into().unwrap();
    // SAFETY: the parent is the sole conforming producer; this process is the
    // only recipient of the single-use grant and does not fork its mappings.
    let grant = unsafe { ConsumerGrant::from_parts(descriptor, fds) }.unwrap();
    let mut consumer = ArenaConsumer::from_grant(grant).unwrap();
    let AcquireOutcome::Frame(held) = consumer.acquire_latest(0).unwrap() else {
        panic!("child missing initial frame")
    };
    stream.write_byte(1);
    assert_eq!(stream.read_byte(), 2);
    assert_eq!(held.bytes(), b"abcd");
    let AcquireOutcome::Frame(latest) = consumer.acquire_latest(held.cursor()).unwrap() else {
        panic!("child missing latest frame")
    };
    assert_eq!(latest.bytes(), b"wxyz");
    assert_eq!(latest.descriptor().sequence, 100);
    drop(latest);
    let observed = consumer.events();
    stream.write_byte(3);
    let cancel = Cancellation::new().unwrap();
    let WaitOutcome::Changed(events) = consumer
        .wait(observed, WaitInterest::DATA, &cancel, Some(Duration::from_secs(60)))
        .unwrap()
    else {
        panic!("cross-process publication wake was lost")
    };
    assert_eq!(events.data_cursor, 101);
    assert_eq!(held.bytes(), b"abcd");
    let AcquireOutcome::Frame(next) = consumer.acquire_latest(100).unwrap() else {
        panic!("child missing frame after wait")
    };
    assert_eq!(next.bytes(), b"next");
}

#[test]
fn a_killed_producer_process_leaves_the_consumers_frames_and_mappings_intact() {
    let listener = setup::Listener::bind("producer");
    let mut child = child::KillOnDrop(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "producer_arena_child", "--nocapture"])
            .env("JACKSTAY_ARENA_TEST_SOCKET", listener.address())
            .env("JACKSTAY_ARENA_TEST_CONSUMER", std::process::id().to_string())
            .spawn()
            .unwrap(),
    );
    let mut stream = listener.accept();
    let descriptor = stream.recv();
    let fds = stream.take_objects(&child, 6).try_into().unwrap();
    // SAFETY: the child is the sole conforming producer and bound this grant
    // to this process, which neither forks nor forwards it.
    let grant = unsafe { ConsumerGrant::from_parts(descriptor, fds) }.unwrap();
    let mut consumer = ArenaConsumer::from_grant(grant).unwrap();
    let AcquireOutcome::Frame(held) = consumer.acquire_latest(0).unwrap() else {
        panic!("missing producer frame")
    };
    // The producer dies without stopping its arena or running destructors.
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(held.bytes(), b"abcd");
    // Producer exit is not an arena event: the setup channel reports it. The
    // mappings stay valid and waiting neither fails nor reports a change.
    let AcquireOutcome::Frame(again) = consumer.acquire_latest(0).unwrap() else {
        panic!("retained frame lost with its producer")
    };
    assert_eq!(again.bytes(), b"abcd");
    let observed = consumer.events();
    let cancel = Cancellation::new().unwrap();
    assert_eq!(
        consumer
            .wait(observed, WaitInterest::ALL, &cancel, Some(Duration::from_millis(50)))
            .unwrap(),
        WaitOutcome::TimedOut
    );
    drop((held, again));
    drop(consumer);
}

#[test]
#[ignore = "subprocess helper invoked by a_killed_producer_process_leaves_the_consumers_frames_and_mappings_intact"]
fn producer_arena_child() {
    let consumer = std::env::var("JACKSTAY_ARENA_TEST_CONSUMER").unwrap().parse().unwrap();
    let mut stream = setup::Link::connect(&std::env::var("JACKSTAY_ARENA_TEST_SOCKET").unwrap());
    let mut producer = ArenaProducer::new(config()).unwrap();
    producer.publish(FrameDescriptor::default(), b"abcd").unwrap();
    let (descriptor, fds) = producer.attach_process(2, consumer).unwrap().into_parts().unwrap();
    stream.send(&descriptor);
    stream.offer_objects(&fds);
    // Keep the producer, its objects and its cleanup owner alive until the
    // parent kills this process.
    loop {
        std::thread::park();
    }
}

#[test]
fn setup_rejects_control_resource_or_claim_mappings_from_another_arena() {
    use jackstay::acquisition::arena::ArenaError;
    for swapped in 0..3 {
        let mut first = ArenaProducer::new(config()).unwrap();
        let mut second = ArenaProducer::new(config()).unwrap();
        let (descriptor, mut fds) = first.attach_process(1, std::process::id()).unwrap().into_parts().unwrap();
        let (_, mut foreign) = second.attach_process(1, std::process::id()).unwrap().into_parts().unwrap();
        std::mem::swap(&mut fds[swapped], &mut foreign[swapped]);
        // SAFETY: every mapping was initialized by a conforming producer and
        // each claim page is unused and belongs solely to this process. Only
        // setup identity is inconsistent; it must fail before any acquisition.
        let result = unsafe { ConsumerGrant::from_parts(descriptor, fds) }.and_then(ArenaConsumer::from_grant);
        assert!(
            matches!(result, Err(ArenaError::Mapping(_))),
            "mixed setup mapping {swapped} was accepted"
        );
    }
}
