#![cfg(windows)]
//! Adopted slots on Windows: wgpu on Direct3D 12 renders whole frames into a
//! D3D11 publisher's shared slots. A D3D11 consumer on its own device and a
//! CPU consumer of the mirror both see each frame, ordered behind the queue's
//! signal of the shared readiness fence.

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
    handshake::Form,
    model::PixelFormat,
    native::windows::{
        AdapterLuid, AdapterSelection, D3d11CapturedFrame, D3d11Device, SharedFenceHandle, SharedTextureHandle,
        capture::{CaptureArena, PublicationMode, PublicationPreference},
        publisher::{D3d11Publisher, Published},
        setup::D3d11SetupClient,
    },
};
use jackstay_wgpu::slots;
use wgpu::{Color, LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp};

const TIMEOUT: Duration = Duration::from_secs(5);
const SIZE: (u32, u32) = (32, 16);

/// A wgpu Direct3D 12 device and the adapter it runs on.
fn wgpu_device() -> Option<(wgpu::Device, wgpu::Queue, AdapterLuid)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    // SAFETY: a plain query; the guard is dropped before other wgpu calls.
    let luid = unsafe {
        let hal = adapter.as_hal::<wgpu::hal::api::Dx12>()?;
        AdapterLuid::from_luid(hal.as_raw().GetDesc2().ok()?.AdapterLuid)
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((device, queue, luid))
}

fn solid(color: [u8; 4]) -> Vec<u8> {
    color.repeat((SIZE.0 * SIZE.1) as usize)
}

/// Clear the whole slot to `color` on the queue.
fn clear(device: &wgpu::Device, queue: &wgpu::Queue, color: Color) -> impl FnOnce(&wgpu::Texture) -> jackstay_wgpu::Result<()> {
    move |texture| {
        let view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(color),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        queue.submit([encoder.finish()]);
        Ok(())
    }
}

fn sample(consumer: &D3d11Device, frame: &FrameLease) -> Vec<u8> {
    let native = frame.native_resources::<SharedTextureHandle, SharedFenceHandle>().unwrap();
    let texture = consumer.open_texture(native.surface).unwrap();
    let ready = consumer.open_fence(native.sync_handle).unwrap();
    consumer
        .read_pixels(&texture, &[(&ready, frame.descriptor().fence_value)], TIMEOUT)
        .unwrap()
}

/// Wait for a CPU mirror frame with these bytes.
fn until_cpu(setup: &mut CpuSetupClient, consumer: &mut ArenaConsumer, bytes: &[u8], what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "no {what} CPU frame");
        match consumer.acquire_latest(0).unwrap() {
            AcquireOutcome::Frame(frame) if frame.bytes() == bytes => return,
            AcquireOutcome::Reconfiguration => {
                setup.install_configuration(consumer).unwrap();
            }
            AcquireOutcome::Closed => panic!("mirror closed"),
            _ => {}
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn wgpu_renders_whole_frames_into_d3d11_slots_seen_by_gpu_and_cpu_consumers() {
    let Some((device, queue, luid)) = wgpu_device() else {
        eprintln!("skipping: no Direct3D 12 adapter for wgpu");
        return;
    };
    let d3d11 = Arc::new(D3d11Device::new(AdapterSelection::Luid(luid)).unwrap());
    let publisher = D3d11Publisher::new(Arc::clone(&d3d11), &CaptureArena::default(), PublicationPreference::D3d11, SIZE).unwrap();
    if let PublicationMode::Cpu { reason, .. } = publisher.mode() {
        eprintln!("skipping: this adapter publishes CPU frames ({reason})");
        return;
    }
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let mut targets = slots::Targets::new(&device, &queue);

    // A D3D11 consumer on its own device, served over a pipe.
    let (server, client) = jackstay::local::pipe_pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let serving = {
        let video = Arc::clone(&video);
        thread::spawn(move || video.serve(server, Form::D3d11, None).unwrap())
    };
    // SAFETY: the sole producer is the publisher's D3D11 arena.
    let mut setup = unsafe { D3d11SetupClient::from_stream(client) };
    let reader = D3d11Device::new(AdapterSelection::Luid(luid)).unwrap();
    let consumer = setup.attach(2, &reader).unwrap();

    // A CPU consumer of the mirror.
    let (cpu_server, cpu_client) = jackstay::local::pipe_pair().unwrap();
    cpu_client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let cpu_serving = {
        let video = Arc::clone(&video);
        thread::spawn(move || video.serve(cpu_server, Form::Cpu, None).unwrap())
    };
    // SAFETY: the sole producer is the publisher's CPU mirror.
    let mut cpu_setup = unsafe { CpuSetupClient::from_stream(cpu_client) };
    let mut cpu = cpu_setup.attach(1).unwrap();
    let mirror = publisher.lock().unwrap().video();
    let deadline = Instant::now() + TIMEOUT;
    while !mirror.cpu().wanted() {
        assert!(Instant::now() < deadline, "the CPU consumer was never served");
        thread::sleep(Duration::from_millis(5));
    }

    let mut cursor = 0;
    for (timestamp, color, bytes) in [
        (1, Color::RED, solid([0, 0, 255, 255])),
        (2, Color::GREEN, solid([0, 255, 0, 255])),
        (3, Color::BLUE, solid([255, 0, 0, 255])),
    ] {
        // SAFETY: the clear covers the whole slot and is submitted on this queue.
        let published =
            unsafe { targets.publish_into(&mut publisher.lock().unwrap(), SIZE, timestamp, clear(&device, &queue, color)) }.unwrap();
        assert_eq!(published, Published::Published);
        let AcquireOutcome::Frame(frame) = consumer.acquire_latest(cursor).unwrap() else {
            panic!("missing D3D11 frame {timestamp}")
        };
        assert_eq!(sample(&reader, &frame), bytes, "D3D11 frame {timestamp}");
        cursor = frame.cursor();
        drop(frame);
        until_cpu(&mut cpu_setup, &mut cpu, &bytes, &format!("mirror {timestamp}"));
    }

    drop(cpu);
    drop(cpu_setup);
    cpu_serving.join().unwrap();
    drop(consumer);
    drop(setup);
    serving.join().unwrap();
}

#[test]
fn readiness_completes_in_frame_order_when_a_later_frame_is_rendered_on_another_queue() {
    let Some((device, queue, luid)) = wgpu_device() else {
        eprintln!("skipping: no Direct3D 12 adapter for wgpu");
        return;
    };
    let d3d11 = Arc::new(D3d11Device::new(AdapterSelection::Luid(luid)).unwrap());
    let publisher = D3d11Publisher::new(Arc::clone(&d3d11), &CaptureArena::default(), PublicationPreference::D3d11, SIZE).unwrap();
    if let PublicationMode::Cpu { reason, .. } = publisher.mode() {
        eprintln!("skipping: this adapter publishes CPU frames ({reason})");
        return;
    }
    let publisher = Arc::new(Mutex::new(publisher));
    let video: Arc<dyn Video> = publisher.clone();
    let mut targets = slots::Targets::new(&device, &queue);
    let (server, client) = jackstay::local::pipe_pair().unwrap();
    client.set_read_timeout(Some(TIMEOUT)).unwrap();
    let serving = {
        let video = Arc::clone(&video);
        thread::spawn(move || video.serve(server, Form::D3d11, None).unwrap())
    };
    // SAFETY: the sole producer is the publisher's D3D11 arena.
    let mut setup = unsafe { D3d11SetupClient::from_stream(client) };
    let reader = D3d11Device::new(AdapterSelection::Luid(luid)).unwrap();
    let consumer = setup.attach(2, &reader).unwrap();

    // Frame 1 is copied on the D3D11 context, held there behind a gate the
    // test opens later: a slow first submission.
    let gate = d3d11.create_shared_fence().unwrap();
    gate.gpu_wait(&d3d11, 1).unwrap();
    let red = D3d11CapturedFrame::new(
        d3d11
            .upload(SIZE.0, SIZE.1, PixelFormat::Bgra8Unorm, &solid([0, 0, 255, 255]))
            .unwrap(),
    );
    assert_eq!(publisher.lock().unwrap().publish(&red, 1).unwrap(), Published::Published);
    // Frame 2 is rendered on the Direct3D 12 queue, which is idle.
    // SAFETY: the clear covers the whole slot and is submitted on this queue.
    let published = unsafe { targets.publish_into(&mut publisher.lock().unwrap(), SIZE, 2, clear(&device, &queue, Color::GREEN)) }.unwrap();
    assert_eq!(published, Published::Published);
    let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() else {
        panic!("missing frame 2")
    };
    assert_eq!(frame.descriptor().fence_value, 2);
    let native = frame.native_resources::<SharedTextureHandle, SharedFenceHandle>().unwrap();
    let ready = reader.open_fence(native.sync_handle).unwrap();
    // Frame 2's readiness must wait for frame 1's: a consumer takes value 2
    // as covering frame 1 too.
    assert!(
        !ready.wait_cpu(2, Duration::from_millis(500)),
        "frame 2 was ready before frame 1 was written"
    );
    assert_eq!(ready.completed_value(), 0);

    // Open the gate from another device: both frames complete, in order.
    let opener = D3d11Device::new(AdapterSelection::Luid(luid)).unwrap();
    opener
        .open_fence(&gate.export_handle().unwrap())
        .unwrap()
        .signal_gpu(&opener, 1)
        .unwrap();
    assert!(ready.wait_cpu(2, TIMEOUT), "frame 2 never completed");
    assert_eq!(sample(&reader, &frame), solid([0, 255, 0, 255]));
    drop(frame);
    drop(consumer);
    drop(setup);
    serving.join().unwrap();
}

#[test]
fn a_wgpu_device_on_another_adapter_is_refused() {
    let Some((device, queue, luid)) = wgpu_device() else {
        eprintln!("skipping: no Direct3D 12 adapter for wgpu");
        return;
    };
    let other = jackstay::native::windows::adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| adapter.luid != luid)
        .map(|adapter| adapter.luid);
    let Some(other) = other else {
        eprintln!("skipping: only one adapter");
        return;
    };
    let d3d11 = Arc::new(D3d11Device::new(AdapterSelection::Luid(other)).unwrap());
    let mut publisher = D3d11Publisher::new(d3d11, &CaptureArena::default(), PublicationPreference::D3d11, SIZE).unwrap();
    let mut targets = slots::Targets::new(&device, &queue);
    // SAFETY: refused before any slot is lent.
    let refused = unsafe { targets.publish_into(&mut publisher, SIZE, 1, clear(&device, &queue, Color::RED)) };
    assert!(refused.unwrap_err().to_string().contains("adapter"));
}
