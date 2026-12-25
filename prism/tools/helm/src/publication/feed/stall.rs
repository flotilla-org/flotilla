//! CPU-only experiment. Workers may stop making progress. Host steps never
//! wait on either worker, including when both slots are still occupied.
use super::*;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

struct Lane {
    requests: SyncSender<Request>,
    replies: Receiver<(u64, Snapshot)>,
    busy: bool,
}

struct Host {
    lanes: [Lane; 2],
    source: Option<Source>,
    generation: u64,
    deadline: Option<u64>,
    last_tick: Option<u64>,
}

impl Host {
    // Replacing the source, even with the same recording, retires its picks.
    // A cancelled job occupies its lane until it actually finishes.
    fn bind(&mut self, source: Option<Source>) {
        self.generation += 1;
        self.source = source;
        self.last_tick = None;
        self.deadline = None;
    }

    fn request(&mut self, now: u64, tick: u64) -> bool {
        let Some(source) = self.source else {
            return false;
        };
        if self.last_tick.is_some_and(|last| tick < last) {
            self.bind(Some(source));
        }
        if self.deadline.is_some() {
            return false;
        }
        for lane in &mut self.lanes {
            if !lane.busy
                && lane
                    .requests
                    .try_send(Request {
                        source,
                        tick,
                        generation: self.generation,
                    })
                    .is_ok()
            {
                lane.busy = true;
                // Three synthetic host steps. This clock must not rewind with a take.
                self.deadline = Some(now + 3);
                self.last_tick = Some(tick);
                return true;
            }
        }
        false
    }

    fn poll(&mut self, now: u64) -> Option<Snapshot> {
        // Expire before adopting even a ready reply after a long host gap.
        if self.deadline.is_some_and(|limit| now >= limit) {
            self.bind(self.source);
        }
        let mut ready = None;
        for lane in &mut self.lanes {
            if !lane.busy {
                continue;
            }
            match lane.replies.try_recv() {
                Ok((generation, sample)) => {
                    lane.busy = false;
                    if generation == self.generation {
                        self.deadline = None;
                        ready = Some(sample);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => lane.busy = false,
            }
        }
        ready
    }
}

// Only the test driver waits. Each started job pauses before sampling until
// the driver releases it. Timeouts detect a broken fixture, never set policy.
struct Gate {
    started: Receiver<()>,
    resume: SyncSender<()>,
    published: Receiver<()>,
}

impl Gate {
    fn entered(&self) {
        self.started.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    fn finish(&self) {
        self.resume.try_send(()).unwrap();
        self.published.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

fn exercise(test: impl FnOnce(Host, [Gate; 2], &take::Recording, &Snapshot)) {
    let take = take::Recording::parse(include_str!("../../../take.txt")).unwrap();
    let initial = Snapshot::new(signal(114).playback());
    std::thread::scope(|scope| {
        let spawn = || {
            let (requests, jobs) = sync_channel::<Request>(1);
            let (results, replies) = sync_channel(1);
            let (begin, started) = sync_channel(1);
            let (resume, paused) = sync_channel(1);
            let (sent, published) = sync_channel(1);
            let mut snapshot = initial.clone();
            let take = &take;
            scope.spawn(move || {
                while let Ok(request) = jobs.recv() {
                    if begin.send(()).is_err() || paused.recv().is_err() {
                        break;
                    }
                    let result = request.render(take, &mut snapshot);
                    if results.send(result).is_err() || sent.send(()).is_err() {
                        break;
                    }
                }
            });
            (
                Lane {
                    requests,
                    replies,
                    busy: false,
                },
                Gate {
                    started,
                    resume,
                    published,
                },
            )
        };
        let (a, first) = spawn();
        let (b, second) = spawn();
        test(
            Host {
                lanes: [a, b],
                source: Some(Source::Generated),
                generation: 0,
                deadline: None,
                last_tick: None,
            },
            [first, second],
            &take,
            &initial,
        );
    });
}

#[test]
fn replacement_poses_while_the_original_is_stalled() {
    exercise(|mut host, [first, second], take, initial| {
        let mut world = World::default();
        let id = world.mounts.mount("orbiting", initial.assembly()).unwrap();
        let point = initial
            .frame
            .anchor("strip-2")
            .unwrap()
            .cap_mm(&initial.frame)
            .unwrap();
        let old = initial
            .frame
            .pick_cap_mm(
                (id, host.generation),
                [point[0], 200., point[2]],
                [0., -1., 0.],
            )
            .unwrap();
        assert!(host.request(0, 114));
        first.entered();
        host.bind(Some(Source::Recording));
        assert!(host.request(1, 122));
        second.entered();
        second.finish();
        let active = host.poll(2).unwrap();
        assert!(active.frame.readings() == take.frame(122).readings());
        assert!(old.resolve(&(id, host.generation), &active.frame).is_none());
        active.pose(world.mounts.get_mut(id).unwrap(), Mat4::IDENTITY);
        first.finish();
        assert!(host.poll(3).is_none());
        assert!(host.request(4, 138));
        first.entered();
        host.bind(None);
        world.mounts.remove(id).unwrap();
        assert!(!host.request(5, 138));
        first.finish();
        assert!(host.poll(6).is_none());
        assert!(world.mounts.is_empty());
    });
}

#[test]
fn two_stalls_bound_work_and_allow_recovery() {
    exercise(|mut host, [first, second], _, _| {
        assert!(host.request(0, 114));
        first.entered();
        assert!(host.poll(2).is_none());
        assert!(!host.request(2, 115));
        assert!(host.poll(3).is_none());
        assert!(host.request(3, 117));
        second.entered();
        let mut world = World::default();
        for now in 4..104 {
            assert!(host.poll(now).is_none());
            assert!(!host.request(now, 114 + now));
            // An unrelated pool tap starts at tick 114. Check the solved
            // strike once at birth, once after a second and once after expiry.
            let sample = matches!(now, 4 | 64 | 103);
            world.advance_hidden(&pool::POOL, &pool::input(110 + now), &[], &[], sample);
            if sample && now < 103 {
                assert_eq!(world.fluid.strikes.len(), 1);
                assert_eq!(world.fluid.strikes[0][2], (now - 4) as f32 / 60.);
            }
        }
        assert!(world.fluid.strikes.is_empty());
        first.finish();
        assert!(host.poll(104).is_none());
        assert!(host.request(104, 218));
        first.entered();
        first.finish();
        second.finish();
        let recovered = host.poll(105).unwrap();
        assert!(recovered.frame.readings() == signal(218).playback().readings());
    });
}

#[test]
fn ready_reply_expires_before_adoption_and_detach_never_joins() {
    exercise(|mut host, [first, _second], _, _| {
        assert!(host.request(0, 114));
        first.entered();
        first.finish();
        assert!(host.poll(3).is_none());
        assert!(host.request(3, 117));
        first.entered();
        drop(host);
        // The worker cannot finish until after the host has already returned.
        first.resume.try_send(()).unwrap();
        assert!(matches!(
            first.published.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
    });
}

#[test]
fn rewinding_retires_even_a_ready_result_before_the_new_pick() {
    exercise(|mut host, [first, second], take, _| {
        host.bind(Some(Source::Recording));
        assert!(host.request(0, 138));
        first.entered();
        first.finish();
        assert!(host.request(1, 114));
        second.entered();
        assert!(host.poll(1).is_none());
        second.finish();
        let rewound = host.poll(2).unwrap();
        assert!(rewound.frame.readings() == take.frame(114).readings());
    });
}
