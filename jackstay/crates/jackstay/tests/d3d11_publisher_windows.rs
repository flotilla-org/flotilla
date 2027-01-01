#![cfg(all(windows, feature = "backend-windows"))]
//! Borrowed publish on D3D11 (docs/design/native-video-tracks.md): a source's
//! textures served as `d3d11` over a pipe, the CPU mirror filled only while a
//! `cpu` consumer is served (primed for a source that stays still), and a CPU
//! publisher offering `cpu` alone. No window or capture is involved.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::{
        arena::{AcquireOutcome, ArenaConsumer, FrameLease},
        socket::CpuSetupClient,
        video::Video,
    },
    handshake::{Form, video::Format},
    model::PixelFormat,
    native::windows::{
        AdapterSelection, D3d11CapturedFrame, D3d11Device, Rendered, SharedFenceHandle, SharedTextureHandle,
        capture::{CaptureArena, PublicationMode, PublicationPreference, capture_item_for_visual},
        publisher::{D3d11Publisher, Published},
        setup::D3d11SetupClient,
    },
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn device() -> Arc<D3d11Device> {
    Arc::new(D3d11Device::new(AdapterSelection::Default).unwrap_or_else(|_| D3d11Device::new(AdapterSelection::Warp).unwrap()))
}

fn pattern(width: u32, height: u32, seed: u8) -> Vec<u8> {
    (0..width * height * 4)
        .map(|index| (index as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

/// A texture the source owns; the publisher only borrows it.
fn frame(device: &D3d11Device, width: u32, height: u32, seed: u8) -> D3d11CapturedFrame {
    D3d11CapturedFrame::new(
        device
            .upload(width, height, PixelFormat::Bgra8Unorm, &pattern(width, height, seed))
            .unwrap(),
    )
}

fn sample(consumer: &D3d11Device, frame: &FrameLease) -> Vec<u8> {
    let native = frame.native_resources::<SharedTextureHandle, SharedFenceHandle>().unwrap();
    let texture = consumer.open_texture(native.surface).unwrap();
    let ready = consumer.open_fence(native.sync_handle).unwrap();
    consumer
        .read_pixels(&texture, &[(&ready, frame.descriptor().fence_value)], TIMEOUT)
        .unwrap()
}

/// A CPU consumer served `cpu` on a pipe, counted as mirror demand.
struct CpuConsumer {
    setup: CpuSetupClient,
    consumer: ArenaConsumer,
    serving: thread::JoinHandle<()>,
}

impl CpuConsumer {
    fn attach(video: &Arc<dyn Video>) -> Self {
        let (server, client) = jackstay::local::pipe_pair().unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let video = Arc::clone(video);
        let serving = thread::spawn(move || video.serve(server, Form::Cpu, None).unwrap());
        // SAFETY: the sole producer is the publisher's CPU arena, served on this pipe.
        let mut setup = unsafe { CpuSetupClient::from_stream(client) };
        let consumer = setup.attach(1).unwrap();
        Self { setup, consumer, serving }
    }

    /// Wait for a frame of this size and these bytes.
    fn until(&mut self, size: (u32, u32), bytes: &[u8], what: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            assert!(Instant::now() < deadline, "no {what} CPU frame");
            match self.consumer.acquire_latest(0).unwrap() {
                AcquireOutcome::Frame(frame) => {
                    let descriptor = frame.descriptor();
                    if (descriptor.width, descriptor.height) == size && frame.bytes() == bytes {
                        assert_eq!(descriptor.stride, size.0 * 4);
                        return;
                    }
                }
                AcquireOutcome::Reconfiguration => {
                    self.setup.install_configuration(&mut self.consumer).unwrap();
                }
                AcquireOutcome::Closed => panic!("CPU arena closed"),
                _ => {}
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn detach(self) {
        drop(self.consumer);
        drop(self.setup);
        self.serving.join().unwrap();
    }
}

#[test]
fn borrowed_frames_serve_d3d11_and_mirror_into_cpu_only_while_a_cpu_consumer_is_served() {
    let device = device();
    let publisher = D3d11Publisher::new(
        Arc::clone(&device),
        &CaptureArena::default(),
        PublicationPreference::D3d11,
        (16, 16),
    )
    .unwrap();
    if let PublicationMode::Cpu { reason, .. } = publisher.mode() {
        eprintln!("skipping: this adapter publishes CPU frames ({reason})");
        return;
    }
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let forms = video.descriptor().forms;
    assert_eq!(
        forms.iter().map(|offered| offered.form).collect::<Vec<_>>(),
        [Form::D3d11, Form::Cpu]
    );
    assert_eq!(forms[0].adapter, Some(device.adapter().luid.to_bytes()));
    assert!(forms.iter().all(|offered| offered.formats == [Format::Bgra8]));

    assert_eq!(
        publisher.lock().unwrap().publish(&frame(&device, 16, 16, 3), 1).unwrap(),
        Published::Published
    );
    // An older frame is never published after a newer one.
    assert_eq!(
        publisher.lock().unwrap().publish(&frame(&device, 16, 16, 9), 1).unwrap(),
        Published::Dropped
    );

    let (server, client) = jackstay::local::pipe_pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let serving = {
        let video = Arc::clone(&video);
        thread::spawn(move || video.serve(server, Form::D3d11, None).unwrap())
    };
    // SAFETY: the sole producer is the publisher's D3D11 arena, served on this pipe.
    let mut setup = unsafe { D3d11SetupClient::from_stream(client) };
    let reader = Arc::new(D3d11Device::new(AdapterSelection::Luid(setup.describe().unwrap().adapter.luid)).unwrap());
    let d3d11 = setup.attach(2, &reader).unwrap();
    let AcquireOutcome::Frame(first) = d3d11.acquire_latest(0).unwrap() else {
        panic!("missing D3D11 frame")
    };
    assert_eq!(sample(&reader, &first), pattern(16, 16, 3));
    let cursor = first.cursor();
    drop(first);
    let mirror = publisher.lock().unwrap().video();
    assert!(!mirror.cpu().wanted(), "nothing is copied without a CPU consumer");

    // A CPU consumer of a source that stays still: priming copies the newest
    // frame once.
    let mut cpu = CpuConsumer::attach(&video);
    let deadline = Instant::now() + TIMEOUT;
    while !mirror.cpu().wanted() {
        assert!(Instant::now() < deadline, "the CPU consumer was never served");
        thread::sleep(Duration::from_millis(5));
    }
    video.prime().unwrap();
    cpu.until((16, 16), &pattern(16, 16, 3), "primed");

    // Every frame reaches both while the CPU consumer is served, a new size
    // included.
    publisher.lock().unwrap().publish(&frame(&device, 16, 16, 5), 2).unwrap();
    cpu.until((16, 16), &pattern(16, 16, 5), "second");
    let AcquireOutcome::Frame(second) = d3d11.acquire_latest(cursor).unwrap() else {
        panic!("missing second D3D11 frame")
    };
    assert_eq!(sample(&reader, &second), pattern(16, 16, 5));
    drop(second);
    // The D3D11 arena drops frames until its new size is ready; retry.
    let mut timestamp = 3;
    let deadline = Instant::now() + TIMEOUT;
    while publisher.lock().unwrap().publish(&frame(&device, 20, 10, 6), timestamp).unwrap() != Published::Published {
        assert!(Instant::now() < deadline, "the resized frame never published");
        timestamp += 1;
        thread::sleep(Duration::from_millis(5));
    }
    cpu.until((20, 10), &pattern(20, 10, 6), "resized");

    cpu.detach();
    assert!(!mirror.cpu().wanted());
    drop(d3d11);
    drop(setup);
    serving.join().unwrap();
}

#[test]
fn a_mirror_copy_dropped_while_its_arena_is_replaced_reaches_the_cpu_consumer_once_primed() {
    use jackstay::{
        model::ColorSpace,
        native::{NativeStreamParams, arena::ArenaNativeBackend, windows::D3d11FrameBackend},
    };
    let device = device();
    // Room for one D3D11 pool or one mirror arena of the larger size, never
    // a mirror of both sizes at once.
    let bound = D3d11FrameBackend::new(Arc::clone(&device))
        .pool_allocation_upper_bound(
            &NativeStreamParams {
                width: 256,
                height: 256,
                pixel_format: PixelFormat::Bgra8Unorm,
                color_space: ColorSpace::Srgb,
                modifier: 0,
            },
            6,
        )
        .unwrap();
    let arena = CaptureArena {
        memory_budget: bound + 16 * 4096,
        ..CaptureArena::default()
    };
    let publisher = D3d11Publisher::new(Arc::clone(&device), &arena, PublicationPreference::D3d11, (256, 256)).unwrap();
    assert!(matches!(publisher.mode(), PublicationMode::D3d11 { .. }), "{:?}", publisher.mode());
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let mut cpu = CpuConsumer::attach(&video);
    // A pump turn: the new consumer's prime finds nothing published yet.
    video.prime().unwrap();
    let first = pattern(256, 256, 1);
    assert!(matches!(
        publisher.lock().unwrap().publish(&frame(&device, 256, 256, 1), 1).unwrap(),
        Published::Published
    ));
    // A held frame keeps the old mirror arena, so its replacement pauses for
    // capacity and the resized frame's copy is dropped.
    let deadline = Instant::now() + TIMEOUT;
    let held = loop {
        assert!(Instant::now() < deadline, "no first CPU frame");
        match cpu.consumer.acquire_latest(0).unwrap() {
            AcquireOutcome::Frame(frame) if frame.bytes() == first => break frame,
            AcquireOutcome::Reconfiguration => {
                cpu.setup.install_configuration(&mut cpu.consumer).unwrap();
            }
            _ => thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(matches!(
        publisher.lock().unwrap().publish(&frame(&device, 256, 192, 2), 2).unwrap(),
        Published::Published
    ));
    // The source is now static: it publishes nothing more. Once the old
    // arena is released, the pump's prime copies the resized frame.
    drop(held);
    cpu.consumer.relinquish_configuration();
    let second = pattern(256, 192, 2);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "the resized frame never reached the CPU consumer");
        video.prime().unwrap();
        match cpu.consumer.acquire_latest(0).unwrap() {
            AcquireOutcome::Frame(frame) if (frame.descriptor().width, frame.descriptor().height) == (256, 192) => {
                assert_eq!(frame.bytes(), second);
                break;
            }
            AcquireOutcome::Reconfiguration => {
                cpu.setup.install_configuration(&mut cpu.consumer).unwrap();
            }
            AcquireOutcome::Closed => panic!("CPU arena closed"),
            _ => {}
        }
        thread::sleep(Duration::from_millis(5));
    }
    cpu.detach();
}

#[test]
fn a_cpu_publisher_offers_and_serves_cpu_only() {
    let device = device();
    let publisher = D3d11Publisher::new(Arc::clone(&device), &CaptureArena::default(), PublicationPreference::Cpu, (8, 8)).unwrap();
    assert!(matches!(publisher.mode(), PublicationMode::Cpu { .. }));
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let forms = video.descriptor().forms;
    assert_eq!(forms.iter().map(|offered| offered.form).collect::<Vec<_>>(), [Form::Cpu]);
    let (server, _client) = jackstay::local::pipe_pair().unwrap();
    assert!(video.serve(server, Form::D3d11, None).is_err(), "d3d11 is not published");

    let mut cpu = CpuConsumer::attach(&video);
    publisher.lock().unwrap().publish(&frame(&device, 8, 8, 1), 1).unwrap();
    cpu.until((8, 8), &pattern(8, 8, 1), "first");
    publisher.lock().unwrap().publish(&frame(&device, 8, 8, 2), 2).unwrap();
    cpu.until((8, 8), &pattern(8, 8, 2), "second");
    cpu.detach();
}

/// An adopted slot rendered on the publisher's own context: here a copy of
/// a texture, standing in for a renderer's draw.
#[test]
fn a_renderer_on_the_publishers_context_fills_adopted_slots() {
    let device = device();
    let publisher = D3d11Publisher::new(
        Arc::clone(&device),
        &CaptureArena::default(),
        PublicationPreference::D3d11,
        (16, 16),
    )
    .unwrap();
    if let PublicationMode::Cpu { reason, .. } = publisher.mode() {
        eprintln!("skipping: this adapter publishes CPU frames ({reason})");
        return;
    }
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let mut cpu = CpuConsumer::attach(&video);
    let mirror = publisher.lock().unwrap().video();
    let deadline = Instant::now() + TIMEOUT;
    while !mirror.cpu().wanted() {
        assert!(Instant::now() < deadline, "the CPU consumer was never served");
        thread::sleep(Duration::from_millis(5));
    }
    let (server, client) = jackstay::local::pipe_pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let serving = {
        let video = Arc::clone(&video);
        thread::spawn(move || video.serve(server, Form::D3d11, None).unwrap())
    };
    // SAFETY: the sole producer is the publisher's D3D11 arena.
    let mut setup = unsafe { D3d11SetupClient::from_stream(client) };
    let reader = Arc::new(D3d11Device::new(AdapterSelection::Luid(device.luid())).unwrap());
    let d3d11 = setup.attach(2, &reader).unwrap();
    let mut cursor = 0;
    for (timestamp, seed) in [(1, 11), (2, 12)] {
        let source = device.upload(16, 16, PixelFormat::Bgra8Unorm, &pattern(16, 16, seed)).unwrap();
        // SAFETY: the copy covers the whole slot and is queued on the
        // publisher's immediate context before returning.
        let published = unsafe {
            publisher.lock().unwrap().render((16, 16), timestamp, |slot| {
                assert_eq!((slot.width, slot.height), (16, 16));
                // SAFETY: both textures belong to this device; the context is locked.
                device.context().CopyResource(slot.texture, &source);
                Ok(Rendered::OnContext)
            })
        }
        .unwrap();
        assert_eq!(published, Published::Published);
        let AcquireOutcome::Frame(frame) = d3d11.acquire_latest(cursor).unwrap() else {
            panic!("missing D3D11 frame {timestamp}")
        };
        assert_eq!(sample(&reader, &frame), pattern(16, 16, seed));
        cursor = frame.cursor();
        drop(frame);
        cpu.until((16, 16), &pattern(16, 16, seed), "rendered");
    }
    cpu.detach();
    drop(d3d11);
    drop(setup);
    serving.join().unwrap();
}

#[test]
fn a_cpu_publisher_lends_no_slots() {
    let device = device();
    let mut publisher = D3d11Publisher::new(device, &CaptureArena::default(), PublicationPreference::Cpu, (8, 8)).unwrap();
    let arena = std::sync::Arc::clone(publisher.video().cpu().producer());
    let consumer = ArenaConsumer::from_grant(arena.lock().unwrap().attach(1).unwrap()).unwrap();
    // SAFETY: refused before any slot is lent.
    let refused = unsafe { publisher.render((16, 16), 1, |_| panic!("no slot to lend")) };
    assert!(refused.is_err(), "a new size is refused, not reconfigured");
    assert!(!matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Reconfiguration));
}

#[test]
fn a_capture_item_needs_a_composition_visual() {
    let not_a_visual = windows::Foundation::PropertyValue::CreateInt32(7).unwrap();
    let refused = capture_item_for_visual(&not_a_visual).unwrap_err();
    assert!(refused.to_string().contains("not a composition visual"), "{refused}");
}
