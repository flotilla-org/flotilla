use super::*;
use jackstay::{
    acquisition::arena::{ArenaConfig, FrameDescriptor},
    affordances::{Domain, Event, Snapshot},
    input::{Config, Outcome, Work},
    local::{Endpoint, Scope, Transport},
    model::{ColorSpace, DamageKind, FrameSyncKind, PixelFormat},
};
use jackstay_producer::{Builder, Frame, Producer};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

// Absolute deadlines keep the animation clock independent of CPU/GPU cost.
// Skip missed ticks instead of issuing a burst after a slow frame.
struct Cadence {
    interval: Duration,
    next: Option<Instant>,
}
impl Cadence {
    fn new() -> Self {
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(FPS)),
            next: None,
        }
    }
    fn advance(&mut self, start: Instant, index: &mut u32) {
        if !HD {
            *index = (*index + 1) % FRAMES;
            thread::park_timeout(self.interval.saturating_sub(start.elapsed()));
            return;
        }
        let mut deadline = self.next.unwrap_or(start) + self.interval;
        let now = Instant::now();
        let skipped = now.saturating_duration_since(deadline).as_nanos() / self.interval.as_nanos();
        if skipped > 0 {
            deadline += self.interval * skipped as u32;
        }
        *index = (*index + 1 + (skipped % u128::from(FRAMES)) as u32) % FRAMES;
        self.next = Some(deadline);
        while Instant::now() < deadline {
            thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

#[derive(Default)]
struct Slot {
    visible: bool,
    generation: u64,
    #[cfg(test)]
    dequeued: u64,
    frame: Option<Frame>,
}

struct Source {
    slot: Arc<Mutex<Slot>>,
    worker: thread::Thread,
}
impl Producer for Source {
    fn frame(&mut self) -> Option<Frame> {
        let mut s = self.slot.lock().unwrap();
        let frame = s.frame.take()?;
        #[cfg(test)]
        {
            s.dequeued = frame.descriptor.sequence;
        }
        Some(frame)
    }
    fn execute(&mut self, _: Work) -> Outcome {
        Outcome::Unsupported
    }
    fn affordance(&mut self, event: Event) {
        let visible = match event {
            Event::Snapshot(Snapshot::Presentation(p)) => p.visible,
            Event::Closed | Event::Snapshot(Snapshot::Withdraw(Domain::Presentation)) => false,
            _ => return,
        };
        let mut slot = self.slot.lock().unwrap();
        if slot.visible != visible {
            slot.visible = visible;
            slot.generation += 1;
            slot.frame = None;
            self.worker.unpark();
        }
    }
}

pub fn serve(name: &str) -> Result<()> {
    run(name, || false, false)
}

// The local launcher is the only writer. EOF also revokes on launcher death.
pub fn leased(name: &str) -> Result<()> {
    use std::io::Read;
    let owner = thread::current();
    let lease = thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0u8]);
        owner.unpark();
    });
    run(name, || lease.is_finished(), true)
}

fn run(name: &str, stop: impl Fn() -> bool, leased: bool) -> Result<()> {
    serve_slot(name, stop, leased, Arc::default())
}

fn serve_slot(
    name: &str,
    stop: impl Fn() -> bool,
    leased: bool,
    slot: Arc<Mutex<Slot>>,
) -> Result<()> {
    let endpoint = Endpoint::new(Scope::User, name, Transport::LocalStream)?;
    let arena = ArenaConfig {
        resource_capacity: 6,
        retained_history: 1,
        producer_reserve: 1,
        payload_capacity: BYTES,
        memory_budget: if HD { 64 << 20 } else { 16 << 20 },
        max_incarnations: 4,
        drain_timeout: Duration::from_secs(2),
    };
    let source = Builder::new(
        endpoint,
        arena,
        Config::default(),
        Source {
            slot: slot.clone(),
            worker: thread::current(),
        },
    )
    .without_input()
    .max_connections(1)
    .start_on_demand()?;
    if leased {
        let engine = option_env!("PRISM_AMBIENT_ENGINE").unwrap_or("unknown");
        println!("ready {name} {engine}");
    } else {
        eprintln!("ready {name}");
    }
    let mut shot = None;
    let mut sequence = 0;
    let mut index = 0;
    let mut cadence = Cadence::new();
    while !stop() && !source.is_finished() {
        let (visible, generation) = {
            let s = slot.lock().unwrap();
            (s.visible, s.generation)
        };
        if !visible {
            cadence.next = None;
            if shot.take().is_some() {
                eprintln!("idle after {sequence} frames");
            }
            thread::park_timeout(Duration::from_secs(1));
            continue;
        }
        let tick = Instant::now();
        if shot.is_none() {
            shot = Some(device::SceneDevice::new()?);
        }
        if slot.lock().unwrap().generation != generation {
            continue;
        }
        let capture = Instant::now();
        let origin = jackstay::model::host_time_ns();
        let bytes = shot.as_mut().unwrap().capture(index)?;
        let mut state = slot.lock().unwrap();
        if state.generation != generation {
            continue;
        }
        sequence += 1;
        state.frame = Some(Frame {
            descriptor: FrameDescriptor {
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH * 4,
                pixel_format: PixelFormat::Rgba8Unorm as u32,
                color_space: ColorSpace::Srgb as u32,
                damage_kind: DamageKind::FullFrame as u32,
                sync_kind: FrameSyncKind::CpuCopyComplete as u32,
                timestamp_ns: origin,
                sequence,
                ..Default::default()
            },
            bytes,
        });
        drop(state);
        if sequence == 1 {
            eprintln!("first frame {:?}", tick.elapsed());
        }
        cadence.advance(capture, &mut index);
    }
    source.stop()?;
    Ok(())
}

// Launchd grants this process exactly one named XPC service. The private
// owner connection supplies the attach token and bounds the service lifetime.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Writer {
    Staged,
    Direct,
    One,
    Two,
    Completed,
    Signaled,
    Pipeline,
}
pub fn metal(name: &str, path: &str, writer: Writer) -> Result<()> {
    use jackstay::native::{
        NativeStreamParams,
        arena::NativeArenaProducer,
        macos::{MacosFrameBackend, xpc::arena::XpcArenaServer},
    };
    use std::{io::Read, os::unix::net::UnixStream};
    let mut owner = UnixStream::connect(path)?;
    let mut token = [0; 32];
    owner.read_exact(&mut token)?;
    let arena = ArenaConfig {
        resource_capacity: 6,
        retained_history: 1,
        producer_reserve: if writer == Writer::Pipeline { 2 } else { 1 },
        payload_capacity: 0,
        memory_budget: if HD { 64 << 20 } else { 16 << 20 },
        max_incarnations: 4,
        drain_timeout: Duration::from_secs(2),
    };
    let params = NativeStreamParams {
        width: WIDTH,
        height: HEIGHT,
        pixel_format: PixelFormat::Rgba8Unorm,
        color_space: ColorSpace::Srgb,
        modifier: 0,
    };
    let publisher = Arc::new(Mutex::new(NativeArenaProducer::new(
        MacosFrameBackend::new()?,
        params,
        arena,
    )?));
    let server = XpcArenaServer::start_named(
        name,
        Some(String::from_utf8(token.into())?),
        publisher.clone(),
    )?;
    let slot = Arc::new(Mutex::new(Slot::default()));
    let control = Builder::new(
        Endpoint::new(Scope::User, name, Transport::LocalStream)?,
        ArenaConfig {
            payload_capacity: 4,
            ..arena
        },
        Config::default(),
        Source {
            slot: slot.clone(),
            worker: thread::current(),
        },
    )
    .without_input()
    .max_connections(1)
    .start_on_demand()?;
    writeln!(
        owner,
        "ready {} {}",
        std::process::id(),
        env!("PRISM_AMBIENT_ENGINE")
    )?;
    let worker = thread::current();
    let lease = thread::spawn(move || {
        let _ = owner.read(&mut [0]);
        worker.unpark();
    });
    let mut scene = None;
    let mut index = 0;
    let mut cadence = Cadence::new();
    let mut published = 0;
    let mut dropped = 0;
    let direct = writer != Writer::Staged;
    let mut pipeline = if writer == Writer::Pipeline {
        Some(jackstay::native::macos::RenderPipeline::new(
            publisher.clone(),
        )?)
    } else {
        None
    };
    let counter = if pipeline.is_some() {
        "queued"
    } else {
        "published"
    };

    let mut report = Instant::now();
    while !lease.is_finished() && !control.is_finished() {
        let (visible, generation) = {
            let s = slot.lock().unwrap();
            (s.visible, s.generation)
        };
        if !visible {
            cadence.next = None;

            if let Some(p) = &mut pipeline {
                p.drain()?;
            }
            if scene.take().is_some() {
                eprintln!("idle after {index} frames");
            }
            publisher.lock().unwrap().poll_cleanup()?;
            thread::park_timeout(Duration::from_secs(1));
            continue;
        }
        let start = Instant::now();
        if scene.is_none() {
            let shot = Shot::new()?;
            let finish = surface::Finish::new(&shot.device);
            let targets = metal_target::Targets::new(&shot.device, &shot.queue);
            let limit = match writer {
                Writer::One => 1,
                Writer::Two => 2,
                _ => 0,
            };
            let budget = std::num::NonZeroUsize::new(limit).map(metal_target::Budget::new);
            scene = Some((shot, finish, targets, budget));
        }
        let (shot, finish, targets, budget) = scene.as_mut().unwrap();
        let origin = jackstay::model::host_time_ns();
        let accepted = if direct {
            if let Some(b) = budget {
                b.admit(&shot.device, Duration::from_secs(1))?;
            }
            if slot.lock().unwrap().generation != generation {
                continue;
            }
            // SAFETY: Finish writes every RGBA8 texel and submits on shot.queue.
            unsafe {
                let encode = |dst: &Texture| {
                    let submission = finish.submit(shot, index, dst)?;
                    if let Some(b) = budget {
                        b.submitted(submission);
                    }
                    if writer == Writer::Completed {
                        shot.device.poll(PollType::Wait {
                            submission_index: None,
                            timeout: Some(Duration::from_secs(1)),
                        })?;
                    }
                    Ok(())
                };
                if let Some(p) = &mut pipeline {
                    targets.enqueue(p, origin, encode)?
                } else {
                    let result = if writer == Writer::Signaled {
                        targets.publish_completed(&publisher, origin, encode)?
                    } else {
                        targets.publish(&mut publisher.lock().unwrap(), origin, encode)?
                    };
                    matches!(
                        result,
                        jackstay::acquisition::arena::PublishOutcome::Published { .. }
                    )
                }
            }
        } else {
            let frame = finish.render(shot, index)?;
            if slot.lock().unwrap().generation != generation {
                continue;
            }
            matches!(
                publisher.lock().unwrap().publish(&frame, origin)?,
                jackstay::acquisition::arena::PublishOutcome::Published { .. }
            )
        };
        if HD {
            if accepted {
                published += 1;
            } else {
                dropped += 1;
            }
            if report.elapsed() >= Duration::from_secs(1) {
                eprintln!(
                    "{counter} {published} dropped {dropped} over {:?}",
                    report.elapsed()
                );
                report = Instant::now();
                published = 0;
                dropped = 0;
            }
        }
        if index == 0 {
            eprintln!(
                "direct={direct} first native frame {:?} {:?} writer={writer:?}",
                start.elapsed(),
                accepted
            );
        }
        cadence.advance(start, &mut index);
    }
    if let Some(p) = &mut pipeline {
        p.drain()?;
    }
    drop(server);
    publisher.lock().unwrap().stop();
    control.stop()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jackstay::{
        acquisition::{arena::AcquireOutcome, socket::CpuSetupClient},
        affordances::Presentation,
        handshake::{self, Selected},
        input::Mode,
        local,
    };

    #[test]
    #[ignore = "uses Metal and a private local Jackstay endpoint"]
    fn visible_only() {
        let name = format!("ambient-test-{}", std::process::id());
        let ep = Endpoint::new(Scope::User, &name, Transport::LocalStream).unwrap();
        let (stop, signal) = std::sync::mpsc::channel::<()>();
        let slot = Arc::<Mutex<Slot>>::default();
        let monitor = slot.clone();
        let handle = thread::spawn(move || {
            serve_slot(&name, || signal.try_recv().is_ok(), false, slot).unwrap()
        });
        let wait = || thread::sleep(Duration::from_millis(10));
        let start = Instant::now();
        let stream = loop {
            if let Ok(c) = local::connect(&ep) {
                break c.into_stream();
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            wait();
        };
        let offer = handshake::connect(stream).unwrap();
        assert!(
            !offer
                .offer()
                .tracks
                .iter()
                .any(|t| t.id == jackstay_producer::INPUT)
        );
        let tracks =
            [jackstay_producer::VIDEO, jackstay_producer::AFFORDANCES].map(|id| Selected {
                id,
                required: true,
                write: false,
            });
        let connection = offer.select(&tracks, Mode::Cooperative).unwrap();
        let hints = connection.affordances.unwrap();
        // SAFETY: This process opened the blocking stream to our own test source
        // and moves sole ownership to the setup client. No grants are forwarded.
        let mut setup = unsafe { CpuSetupClient::from_stream(connection.media) };
        let consumer = setup.attach(1).unwrap();
        let next = |cursor| {
            let start = Instant::now();
            loop {
                if let AcquireOutcome::Frame(f) = consumer.acquire_latest(cursor).unwrap() {
                    assert_eq!(f.descriptor().pixel_format, PixelFormat::Rgba8Unorm as u32);
                    assert_eq!(f.descriptor().color_space, ColorSpace::Srgb as u32);
                    assert_eq!(f.bytes().len(), BYTES);
                    assert!(f.bytes().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
                    return (f.cursor(), f.bytes().to_vec());
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                wait();
            }
        };
        // A frame handed off before the producer saw the withdrawal can
        // still arrive afterwards. Fence by source sequence, not sleep.
        let idle = |after| {
            let fence = loop {
                let s = monitor.lock().unwrap();
                if !s.visible {
                    assert!(s.frame.is_none());
                    break s.dequeued;
                }
                drop(s);
                assert!(start.elapsed() < Duration::from_secs(10));
                wait();
            };
            thread::sleep(Duration::from_millis(300));
            assert_eq!(monitor.lock().unwrap().dequeued, fence);
            if let AcquireOutcome::Frame(f) = consumer.acquire_latest(after).unwrap() {
                assert!(f.descriptor().sequence <= fence);
                f.cursor()
            } else {
                after
            }
        };
        idle(0);
        hints.publish(Presentation::default()).unwrap();
        let (first, a) = next(0);
        let (second, b) = next(first);
        assert!(a != b);
        hints
            .publish(Presentation {
                visible: false,
                ..Default::default()
            })
            .unwrap();
        let after_hide = idle(second);
        hints.publish(Presentation::default()).unwrap();
        let (last, _) = next(after_hide);
        drop(hints);
        idle(last);
        drop(consumer);
        drop(setup);
        stop.send(()).unwrap();
        handle.thread().unpark();
        handle.join().unwrap();
        assert!(local::connect(&ep).is_err());
        assert!(a == Shot::new().unwrap().frame(0).unwrap());
    }
}
