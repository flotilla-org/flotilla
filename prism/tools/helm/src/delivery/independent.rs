//! Separate devices and command queues on the same Metal GPU. The worker
//! waits for completion. The window never waits for the worker.
use super::*;
use jackstay::acquisition::arena::FrameLease;
use prism_shot_viewer::block_on;
use std::sync::{mpsc, Arc, Mutex};

type Request = (u64, f32, Option<Camera>);
type Exposure = (Request, Sample);
type Reply = (u64, Camera, FrameLease, u32);

#[path = "process.rs"]
mod process;
pub(super) use process::serve;

fn publisher(
    owner: Arc<Mutex<NativeArenaProducer<MacosFrameBackend>>>,
) -> impl FnMut(Request, Sample) -> Option<(u64, Camera)> {
    let adapter = block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let mut slots = jackstay_wgpu::slots::Targets::render_attachments(&d, &q);
    let mut scene = panel(&d);
    let stop = std::env::var("HELM_STOP_BEFORE")
        .ok()
        .map(|s| s.parse::<u64>().unwrap());
    let stall_tick = std::env::var("HELM_STALL_TICK").map_or(24, |s| s.parse::<u64>().unwrap());
    let mut stall = std::env::var("HELM_STALL_MS")
        .ok()
        .map(|s| Duration::from_millis(s.parse().unwrap()));
    // Fault injection can start after a cold launch on a shared absolute clock.
    let relative = std::env::var_os("HELM_FAULT_FROM_FIRST").is_some();
    let mut first = None;
    move |(frame, seconds, fixed), sample| {
        let elapsed = if relative {
            frame.saturating_sub(*first.get_or_insert(frame))
        } else {
            frame
        };
        if stop.is_some_and(|at| elapsed >= at) {
            return None;
        }
        if elapsed >= stall_tick {
            if let Some(delay) = stall.take() {
                std::thread::sleep(delay);
            }
        }

        let mut camera = None;
        // SAFETY: the scene submits a complete RGBA8 write to q, and
        // retains no target. Publication waits on this queue's timeline.
        let outcome = unsafe {
            slots.publish_completed(&owner, 0, |texture| {
                camera = Some(scene(
                    &d,
                    &q,
                    texture,
                    panel_film::Exposure {
                        seconds,
                        fixed,
                        frame,
                        sample,
                        off: false,
                    },
                ));
                Ok(())
            })
        }
        .unwrap();
        let PublishOutcome::Published { cursor: next } = outcome else {
            panic!("worker saturated at {frame}")
        };
        Some((next, camera.unwrap()))
    }
}

fn produce(input: mpsc::Receiver<Exposure>, output: mpsc::SyncSender<Reply>) {
    let mut producer = arena();
    let consumer = producer.attach(6).unwrap().into_consumer().unwrap();
    let mut publish = publisher(Arc::new(Mutex::new(producer)));
    let mut cursor = 0;
    while let Ok(((frame, seconds, fixed), sample)) = input.recv() {
        let Some((next, camera)) = publish((frame, seconds, fixed), sample) else {
            break;
        };
        let AcquireOutcome::Frame(lease) = consumer.acquire_latest(cursor).unwrap() else {
            panic!("worker missing publication at {frame}")
        };
        assert_eq!(lease.descriptor().cursor, next);
        cursor = next;
        if output
            .send((frame, camera, lease, std::process::id()))
            .is_err()
        {
            break;
        }
    }
}

// A publisher can reuse the same cursor numbers as its predecessor.
// The trailing field drops after the actual Jackstay lease, once every
// submitted blit and the selected picture have released their references.
struct Released(u32, u64);

impl Drop for Released {
    fn drop(&mut self) {
        eprintln!("reader release {} {}", self.0, self.1);
    }
}

struct Picture {
    issued: feed::Reading,
    camera: Camera,
    texture: Texture,
    lease: Arc<(FrameLease, Option<Released>)>,
    until: Option<Instant>,
}

pub(super) fn setup(d: &Device, mut feed: Feed, window: bool, external: bool) -> Draw {
    let trace = external && window && std::env::var("HELM_READER_TRACE").as_deref() == Ok("1");
    let mut draw_number = 0u64;
    let mut proof = proof::Proof::open(d, &feed);
    let mut bridge = (matches!(feed, Feed::Live { .. })
        && std::env::var("HELM_LOCAL_BRIDGE").as_deref() == Ok("1"))
    .then(|| (panel(d), local_target(d)));
    let mut transitioning = false;
    let (tx, input) = mpsc::sync_channel(1);
    let (output, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("helm-source".into())
        .spawn(move || {
            if external {
                if let Err(err) = process::receive(input, output) {
                    eprintln!("receiver ended: {err}");
                }
            } else {
                produce(input, output)
            }
        })
        .unwrap();
    // The caller chooses a validity bound. Measure from demand, so an
    // overdue reply cannot renew its own lifetime just by arriving late.
    let validity = std::env::var("HELM_MAX_AGE_MS")
        .ok()
        .map(|s| Duration::from_millis(s.parse().unwrap()));
    let mut current: Option<Picture> = None;
    let mut closed = false;
    let mut pending = None;
    let mut requested = 0;
    let mut received = 0;
    let mut blitter = None;
    let draw: Draw = Box::new(move |desk, seconds, fixed| {
        draw_number += 1;
        let d = desk.device;
        let q = desk.queue;
        let reading = feed.read(requested, (!window).then_some(seconds));
        let frame = reading.frame;
        let exposure = ((frame, reading.seconds, fixed), reading.sample);
        let mut expired = false;
        if let Some(picture) = &current {
            if picture.until.is_some_and(|when| Instant::now() >= when) {
                current = None;
            } else if !reading.accepts(picture.issued.stamp) {
                current = None;
                transitioning = bridge.is_some();
            }
        }
        let result = if window {
            match rx.try_recv() {
                Ok(reply) => Some(reply),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    current = None;
                    pending = None;
                    closed = true;
                    None
                }
            }
        } else {
            tx.try_send(exposure).unwrap();
            pending = Some((frame, None::<Instant>, reading));
            requested += 1;
            // Export requires the precise requested frame, even at cold start.
            Some(rx.recv_timeout(Duration::from_secs(20)).unwrap())
        };
        if let Some((frame, camera, lease, pid)) = result {
            let (expected, until, issued) = pending.take().unwrap();
            let stamp = issued.stamp;
            assert_eq!(expected, frame);
            let retired = !reading.accepts(stamp);
            let late = until.is_some_and(|when| Instant::now() >= when);
            expired = retired || late;
            if late || !retired {
                transitioning = false;
            }
            if retired && matches!(feed, Feed::Live { trace: true, .. }) {
                eprintln!("retired issued={frame} now={} late={late}", reading.frame);
            }
            if !expired {
                let native = lease
                    .native_resources::<IoSurface, SharedEventHandle>()
                    .unwrap();
                // SAFETY: publish_completed has retired the complete write on
                // the independent queue. Retain the previous lease until the
                // receiver queue has completed every blit that sampled it.
                let texture =
                    unsafe { jackstay_wgpu::slots::sampled_rgba8(d, native.surface) }.unwrap();
                if let Some(proof) = &mut proof {
                    proof.record(d, q, &texture, issued);
                }
                current = Some(Picture {
                    issued,
                    camera,
                    texture,
                    lease: Arc::new({
                        let release = trace.then(|| Released(pid, lease.cursor()));
                        (lease, release)
                    }),
                    until,
                });
            }
            received += 1;
        }
        // Refill immediately on receipt. Waiting until the next draw to
        // request again imposes a half-refresh ceiling even on an idle GPU.
        if window && !closed && pending.is_none() {
            if tx.try_send(exposure).is_ok() {
                pending = Some((frame, validity.map(|age| Instant::now() + age), reading));
                requested += 1;
            } else {
                current = None;
                closed = true;
            }
        }
        // A bridge only covers a change of observation. A dead or overdue
        // connection must still clear. When a valid request is pending, use
        // its exact exposure so its eventual arrival cannot rewind the lens.
        if closed
            || pending.is_some_and(|(_, until, _)| until.is_some_and(|when| Instant::now() >= when))
        {
            transitioning = false;
        }
        let local = if transitioning {
            let (render, texture) = bridge.as_mut().unwrap();
            let exposure = pending
                .filter(|(_, _, r)| reading.accepts(r.stamp))
                .map_or(reading, |(_, _, r)| r);
            let camera = render(
                d,
                q,
                texture,
                panel_film::Exposure {
                    seconds: exposure.seconds,
                    frame: exposure.frame,
                    sample: exposure.sample,
                    fixed,
                    off: false,
                },
            );
            if let Some(proof) = &mut proof {
                proof.record(d, q, texture, exposure);
            }
            Some((exposure, camera, &*texture))
        } else {
            None
        };
        let selected = current
            .as_ref()
            .map(|p| (p.issued, p.camera, &p.texture))
            .or(local);
        feed.trace(reading.frame, selected.map(|(r, _, _)| r));
        let mut encoder = d.create_command_encoder(&Default::default());
        let camera = if let Some((_, camera, texture)) = selected {
            let blit = blitter.get_or_insert_with(|| {
                util::TextureBlitter::new(d, desk.target.texture().format())
            });
            blit.copy(
                d,
                &mut encoder,
                &texture.create_view(&Default::default()),
                desk.target,
            );
            camera
        } else {
            encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: desk.target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            Camera {
                eye: Vec3::Z,
                target: Vec3::ZERO,
                fov_y: 1.,
            }
        };
        q.submit([encoder.finish()]);
        if let Some(picture) = &current {
            let hold = Arc::clone(&picture.lease);
            let n = draw_number;
            if let Some(Released(pid, cursor)) = &hold.1 {
                eprintln!("reader submit {pid} {cursor} {n}");
            }
            q.on_submitted_work_done(move || {
                if let Some(Released(pid, cursor)) = &hold.1 {
                    eprintln!("reader done {pid} {cursor} {n}");
                }
                drop(hold);
            });
        }
        println!(
            "delivery requested={requested} received={received} active={} closed={closed} expired={expired} local={transitioning}",
            selected.is_some()
        );
        camera
    });
    if !trace {
        return draw;
    }
    let mut trial = ReaderTrial {
        draw: Some(draw),
        device: d.clone(),
    };
    Box::new(move |desk, seconds, fixed| trial.draw.as_mut().unwrap()(desk, seconds, fixed))
}

// Only the observer trial drains, once after the event loop. Release the
// selected picture first so any outstanding readers are its only owners.
struct ReaderTrial {
    draw: Option<Draw>,
    device: Device,
}

impl Drop for ReaderTrial {
    fn drop(&mut self) {
        eprintln!("reader close");
        drop(self.draw.take());
        match self.device.poll(PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(2)),
        }) {
            Ok(_) => eprintln!("reader drained"),
            Err(error) => eprintln!("reader failed {error:?}"),
        }
    }
}
