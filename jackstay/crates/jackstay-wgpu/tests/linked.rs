//! A linked source that draws with wgpu, shown through the consumer session to
//! a viewer that reads with plain Metal, on the viewer's queue and on the
//! source's own.
//!
//! The source's drawing waits on the GPU until the test opens a gate, and the
//! viewer submits its reading before that. So the pixels are right only if the
//! two are ordered on the GPU.
#![cfg(target_os = "macos")]

use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, mpsc},
    time::Duration,
};

use jackstay::{
    consumer::{Config, Linked, NativeFrame, Route, Session, State, Taken},
    frame::{ColorSpace, PixelFormat, Readiness},
    native::macos::{ConsumerFence, linked::MetalImages},
};
use jackstay_frame::linked::{Failure, Image, LinkedSource, Request, Source, abi::JS_NATIVE_HANDLE_MTL_TEXTURE};
use jackstay_wgpu::linked::{Arrangement, Gpu, Images};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue, MTLDevice, MTLEvent,
    MTLOrigin, MTLResourceOptions, MTLSharedEvent, MTLSharedEventHandle, MTLSize, MTLTexture,
};
use wgpu::{Color, LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp};

const TIMEOUT: Duration = Duration::from_secs(20);

type Event = Retained<ProtocolObject<dyn MTLSharedEvent>>;

/// Metal documents shared events as usable from any thread.
#[derive(Clone)]
struct Gate(Event);
// SAFETY: as above.
unsafe impl Send for Gate {}

struct Opened {
    arrangement: Arrangement,
    queue: usize,
}

/// Clears each image to a colour made of the moment asked for.
struct Painter {
    gpu: Gpu,
    images: Images,
    gate: Gate,
    drawn: mpsc::Sender<u64>,
}

fn failure(error: Box<dyn std::error::Error>) -> Failure {
    Failure::new(error.to_string())
}

impl Source for Painter {
    fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure> {
        let (gpu, gate) = (&self.gpu, &self.gate);
        // The first frame of a size has the clock's time; the test asks for
        // the small ones. Only these wait at the gate.
        let shade = u8::try_from(request.source_time_ns).unwrap_or(0);
        // SAFETY: the image is this request's, from this source's host, and
        // this thread alone submits.
        unsafe {
            self.images.draw(request, image, |texture| {
                if shade != 0 {
                    gpu.queue
                        .as_hal::<wgpu::hal::api::Metal>()
                        .ok_or("requires Metal")?
                        .add_wait_event(gate.0.clone(), shade.into());
                }
                let view = texture.create_view(&Default::default());
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                drop(encoder.begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color {
                                r: f64::from(shade) / 255.,
                                g: 64. / 255.,
                                b: 1.,
                                a: 1.,
                            }),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                }));
                Ok(vec![encoder.finish()])
            })
        }
        .map_err(failure)?;
        let _ = self.drawn.send(request.source_time_ns);
        Ok(())
    }
}

/// The viewer's GPU.
struct Metal {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    release: Event,
    released: u64,
}

struct Reading {
    commands: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    len: usize,
}

impl Metal {
    /// Submit a reading of the frame, and give the value its end signals.
    fn read(&mut self, frame: &NativeFrame) -> (Reading, u64) {
        assert_eq!(frame.handle_kind, JS_NATIVE_HANDLE_MTL_TEXTURE);
        let (width, height) = (frame.info.width as usize, frame.info.height as usize);
        // SAFETY: a held linked frame's texture is live.
        let texture = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        assert_eq!((texture.width(), texture.height()), (width, height));
        let (row, len) = (width * 4, width * height * 4);
        let buffer = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .unwrap();
        let commands = self.queue.commandBuffer().unwrap();
        if let Readiness::Signal(value) = frame.info.readiness {
            // SAFETY: the frame borrows its live handle.
            let handle = unsafe { &*frame.readiness.cast::<MTLSharedEventHandle>() };
            let ready = self.device.newSharedEventWithHandle(handle).unwrap();
            commands.encodeWaitForEvent_value(ProtocolObject::<dyn MTLEvent>::from_ref(&*ready), value);
        }
        let blit = commands.blitCommandEncoder().unwrap();
        // SAFETY: the copy covers the texture and fills the buffer exactly.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                texture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize { width, height, depth: 1 },
                &buffer,
                0,
                row,
                len,
            );
        }
        blit.endEncoding();
        self.released += 1;
        commands.encodeSignalEvent_value(ProtocolObject::<dyn MTLEvent>::from_ref(&*self.release), self.released);
        commands.commit();
        (Reading { commands, buffer, len }, self.released)
    }
}

impl Reading {
    fn finished(&self) -> bool {
        self.commands.status() == MTLCommandBufferStatus::Completed
    }

    fn pixels(self) -> Vec<u8> {
        self.commands.waitUntilCompleted();
        assert!(self.finished(), "{:?}", self.commands.error());
        // SAFETY: the GPU has finished with this shared buffer of `len` bytes.
        unsafe { std::slice::from_raw_parts(self.buffer.contents().as_ptr().cast::<u8>(), self.len) }.to_vec()
    }
}

fn colour(shade: u8, format: PixelFormat, pixels: usize) -> Vec<u8> {
    let pixel = match format {
        PixelFormat::Bgra8Unorm => [255, 64, shade, 255],
        _ => [shade, 64, 255, 255],
    };
    pixel.repeat(pixels)
}

struct Viewer {
    session: Session,
    wakes: mpsc::Receiver<()>,
    drawn: mpsc::Receiver<u64>,
}

impl Viewer {
    fn show(&self, width: u32, height: u32) {
        self.session.present(width, height, 1.0, true, true);
    }

    /// Ask for a moment's frame and take it, releasing the earlier ones unread.
    fn frame(&self, time: u64) -> NativeFrame {
        self.session.request_frame(time, 0);
        loop {
            let mut state = State::default();
            match self.session.snapshot(&mut state, true, 0) {
                Taken::Native(frame) if frame.info.source_time_ns == time => return frame,
                Taken::Native(frame) => self.session.release(frame.frame, frame.incarnation, 0),
                Taken::Cpu(_) => panic!("a linked frame is not copied"),
                Taken::None => self.wakes.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
                    panic!(
                        "no frame {time}: {} / {}; drawn {:?}",
                        state.media_status.as_str(),
                        state.path_status.as_str(),
                        self.drawn.try_iter().collect::<Vec<_>>()
                    )
                }),
            }
        }
    }
}

fn check(arrangement: Arrangement, format: PixelFormat) {
    let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default())).unwrap();
    // SAFETY: only the device is taken, and retained.
    let device: Retained<ProtocolObject<dyn MTLDevice>> = unsafe { adapter.as_hal::<wgpu::hal::api::Metal>() }.unwrap().raw_device().into();
    let queue = device.newCommandQueue().unwrap();
    let (gate, release) = (Gate(device.newSharedEvent().unwrap()), device.newSharedEvent().unwrap());
    let raw = |object: *const c_void| NonNull::new(object.cast_mut()).unwrap();
    let queue_ptr = Retained::as_ptr(&queue).cast::<c_void>();
    // SAFETY: live Metal objects.
    let images = unsafe {
        match arrangement {
            Arrangement::Shared => MetalImages::on_queue(raw(queue_ptr)),
            Arrangement::Own => MetalImages::on_device(raw(Retained::as_ptr(&device).cast())),
        }
    };
    // SAFETY: a live shared event.
    let reads = unsafe { ConsumerFence::from_event(raw(Retained::as_ptr(&release).cast())) };
    let ((opened_tx, opened), (drawn_tx, drawn), (wake, wakes)) = (mpsc::channel(), mpsc::channel(), mpsc::channel());
    let source_gate = gate.clone();
    let source = LinkedSource::new(move |host| {
        // SAFETY: the host above is Metal's.
        let gpu = unsafe { Gpu::open(&host, &Default::default()) }.map_err(failure)?;
        let _ = opened_tx.send(Opened {
            arrangement: gpu.arrangement,
            queue: gpu.raw_queue() as usize,
        });
        Ok(Painter {
            images: Images::new(&gpu),
            gpu,
            gate: source_gate.clone(),
            drawn: drawn_tx.clone(),
        })
    });
    let session = Session::start(Config {
        media: String::new(),
        input: String::new(),
        route: Route::Linked(Linked::new(
            source,
            Box::new(images),
            3.try_into().unwrap(),
            format,
            ColorSpace::Srgb,
            Some(Arc::new(reads)),
        )),
        native: None,
        wake: Some(Box::new(move || {
            let _ = wake.send(());
        })),
    })
    .unwrap();
    session.connect(false);
    let viewer = Viewer { session, wakes, drawn };
    let mut metal = Metal {
        device,
        queue,
        release,
        released: 0,
    };

    viewer.show(16, 9);
    let first = viewer.frame(1);
    let opened = opened.recv_timeout(TIMEOUT).unwrap();
    // The answer to "is one queue really shared": wgpu submits to this one.
    assert_eq!(opened.arrangement, arrangement);
    assert_eq!(opened.queue == queue_ptr as usize, arrangement == Arrangement::Shared);
    assert_eq!(first.info.readiness == Readiness::QueueOrder, arrangement == Arrangement::Shared);

    // Published and being read, and not yet drawn.
    let (reading, _) = metal.read(&first);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!reading.finished(), "the viewer read before the source drew");
    gate.0.setSignaledValue(1);
    assert!(reading.pixels() == colour(1, format, 16 * 9), "the first frame's pixels");

    // Hold it through a resize, while the images of the new size are reused.
    viewer.show(8, 4);
    for shade in 2..=9_u8 {
        let frame = viewer.frame(shade.into());
        assert_eq!((frame.info.width, frame.info.height), (8, 4));
        let (reading, done) = metal.read(&frame);
        // Released while the GPU has still to draw and read it.
        viewer.session.release(frame.frame, frame.incarnation, done);
        gate.0.setSignaledValue(shade.into());
        assert!(reading.pixels() == colour(shade, format, 8 * 4), "the pixels of frame {shade}");
    }
    let (reading, done) = metal.read(&first);
    assert!(reading.pixels() == colour(1, format, 16 * 9), "the held frame changed");

    // And once more after the source has gone.
    viewer.session.stop();
    let (reading, last) = metal.read(&first);
    assert!(last > done);
    assert!(
        reading.pixels() == colour(1, format, 16 * 9),
        "the held frame changed after the stop"
    );
    viewer.session.release(first.frame, first.incarnation, last);
}

#[test]
fn right_pixels_with_the_source_on_its_own_queue() {
    check(Arrangement::Own, PixelFormat::Bgra8Unorm);
}

#[test]
fn right_pixels_with_the_source_on_the_viewers_queue() {
    check(Arrangement::Shared, PixelFormat::Rgba8Unorm);
}
