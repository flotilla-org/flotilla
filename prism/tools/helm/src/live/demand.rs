//! Opt-in display receipts for the Swell demand replay. See demand.md.
use super::*;
mod observation;
mod performance;
use std::time::Duration;
use winit::event_loop::ControlFlow;

pub(super) fn enabled() -> bool {
    std::env::var_os("HELM_DEMAND").is_some()
        && std::env::args().nth(1).as_deref() == Some("--cadence")
}

fn due(frame: usize) -> [bool; 2] {
    [
        !(120..300).contains(&frame),
        (frame >= 300 || (60..180).contains(&frame)) && frame.is_multiple_of(6),
    ]
}

struct Draw {
    frame: usize,
    deadline_ns: u64,
    sim_ns: u64,
    tick: u64,
    preparation: u64,
    view: usize,
    serial: u64,
    sim: Duration,
    submit: Duration,
    prepare: u64,
    bytes: u64,
    pick: Option<(u64, u64, u64)>,
    value: f32,
}

#[derive(Default)]
pub(super) struct Trial {
    performance: Option<performance::Performance>,
    movie: bool,
    stress: bool,
    delay: bool,
    retired: Option<display::Receipts>,
    close_ns: [u64; 2],
    window_start: u64,
    close_parts_ns: [u64; 4],
    epoch: Option<(Instant, u64)>,
    frame: usize,
    input: display::InputTrial,
    draws: Vec<Draw>,
    spans: Vec<(u64, f64, Option<Duration>)>,
}

impl Trial {
    pub(super) fn new(stage: &Stage) -> Self {
        let observer = std::env::var("HELM_OBSERVER_TRIAL");
        Self {
            performance: performance::Performance::open(stage),
            delay: matches!(observer.as_deref(), Ok("delay" | "combined")),
            stress: matches!(observer.as_deref(), Ok("1" | "combined")),
            movie: std::env::var_os("HELM_MOVIE").is_some(),
            draws: Vec::with_capacity(440),
            spans: Vec::with_capacity(440),
            ..Self::default()
        }
    }
    fn scheduled(&self, frame: usize) -> [bool; 2] {
        if self.performance.is_some() {
            [
                true,
                frame < 320 && frame.is_multiple_of(6) && !(150..240).contains(&frame),
            ]
        } else {
            due(frame)
        }
    }

    pub(super) fn step(&mut self, el: &ActiveEventLoop, stage: &mut Stage, views: &mut Vec<View>) {
        if el.exiting() {
            return;
        }
        let (epoch, source_ns) = *self.epoch.get_or_insert_with(|| {
            assert!(stage
                .renderer
                .set_budget(&stage.device, &stage.queue, Some(60)));
            stage.reuse = match std::env::var("HELM_DEMAND").unwrap().as_str() {
                "shared" => true,
                "separate" => false,
                _ => panic!("expected shared or separate"),
            };
            assert!(std::env::var_os("HELM_TRACE").is_some(), "set HELM_TRACE=1");
            (Instant::now(), display::now_ns())
        });
        let frame = self.frame;
        let offset = |n: usize| Duration::from_secs_f64(n as f64 / 60.);
        let deadline = |n| epoch + offset(n);
        if Instant::now() < deadline(frame) {
            el.set_control_flow(ControlFlow::WaitUntil(deadline(frame)));
            return;
        }
        if frame == 368 {
            for d in &self.draws {
                let Draw {
                    frame,
                    deadline_ns,
                    sim_ns,
                    tick,
                    preparation,
                    view,
                    serial,
                    sim,
                    submit,
                    prepare,
                    bytes,
                    pick,
                    value,
                } = d;
                let stamp = if let Some(v) = views.get(*view) {
                    display::trace(&v.display, *frame, *view, *serial);
                    v.display.stamp(*serial)
                } else {
                    self.retired.as_ref().unwrap().stamp(*serial)
                };
                if let Some((copied, held, scratch)) = pick {
                    println!("pick,{frame},{view},{serial},{copied},{held},{scratch}");
                }
                println!(
                    "source,{frame},{view},{serial},{deadline_ns},{sim_ns},{tick},{preparation}"
                );
                println!(
                    "draw,{frame},{view},{serial},{prepare},{bytes},{},{},{value},{}",
                    sim.as_nanos(),
                    submit.as_nanos(),
                    stamp
                );
            }
            for (origin, ms, age) in &self.spans {
                if let Some(age) = age {
                    println!("expired,{origin},{ms},{}", age.as_nanos());
                } else {
                    println!("span,{origin},{ms}");
                }
            }
            self.input.report();
            if let Some(show) = &self.performance {
                show.finish();
                println!("close,{},{}", self.close_ns[0], self.close_ns[1]);
                let [window, surface, poses, layer] = self.close_parts_ns;
                println!("release,{window},{surface},{poses},{layer}");
                if std::env::var_os("HELM_TRACE").is_some() {
                    if let Some(peer) = &self.retired {
                        let [will_close, peer_nil] = peer.window_trace();
                        let [_, main_nil] = views[0].display.receipts().window_trace();
                        let start = self.window_start;
                        println!("window,{start},{will_close},{},{main_nil},{peer_nil}", start + window);
                    }
                }
            }
            el.exit();
            return;
        }
        if frame == 300 && std::env::var_os("HELM_DELAY_RESTORE").is_some() {
            std::thread::sleep(Duration::from_millis(16));
        }
        stage.tick = 114 + frame as u64;
        if let Some(show) = &mut self.performance {
            show.inject(stage, &views[0], &mut self.input, frame);
            show.advance(stage, views, frame);
        } else if frame < 120 {
            self.input.inject(stage, views, frame);
        }
        for (view, v) in views.iter_mut().enumerate() {
            if !self.scheduled(frame)[view] {
                continue;
            }
            let expected = [SIZE, [320, 180]][view];
            assert_eq!(<[u32; 2]>::from(v.window.inner_size()), expected);
            let sim_ns = display::now_ns();
            let sim = if stage.sea.last == Some(stage.tick) {
                Duration::ZERO
            } else {
                let start = Instant::now();
                stage.simulate();
                start.elapsed()
            };
            let renderer = &stage.renderer;
            let preps = renderer.prepare_count();
            let writes = renderer.dynamic_mesh_bytes();
            let proof = stage
                .proof
                .as_ref()
                .filter(|_| {
                    (self.movie && view == 0)
                        || matches!(frame, 54 | 90 | 114 | 174 | 300 | 354)
                        || (self.performance.is_some()
                            && matches!(frame, 132 | 180 | 210 | 252 | 270 | 282 | 294 | 318))
                })
                .map(|dir| dir.join(format!("{frame}-{view}.rgba")));
            let start = Instant::now();
            let serial = v.serial;
            let drawn = stage.draw_with(v, proof, |surface| {
                if view == 1 && self.delay && matches!(frame, 66 | 102 | 252 | 306) {
                    // Two 60 Hz periods, then the actual surface acquisition.
                    std::thread::sleep(Duration::from_nanos(1_000_000_000 / 30));
                }
                match (view, self.stress, frame) {
                    (1, true, 54 | 60 | 240 | 246) => CurrentSurfaceTexture::Timeout,
                    (1, true, 114 | 270) => CurrentSurfaceTexture::Occluded,
                    (1, true, 132 | 282) => CurrentSurfaceTexture::Outdated,
                    _ => surface.get_current_texture(),
                }
            });
            if !drawn {
                assert_eq!(serial, v.serial);
                assert_eq!(writes, stage.renderer.dynamic_mesh_bytes());
                assert_eq!(preps, stage.renderer.prepare_count());
                println!("miss,{frame},{view},{serial}");
                continue;
            }
            let submit = start.elapsed();
            let renderer = &mut stage.renderer;
            renderer.tag_budget(1 + (frame * 2 + view) as u64);
            renderer.finish_observers();
            let fresh = renderer.budget_spans().iter().map(|s| (s, None));
            let expired = renderer
                .expired_budget_spans()
                .iter()
                .map(|(s, age)| (s, Some(*age)));
            for (span, age) in fresh.chain(expired) {
                self.spans.push((
                    span.origin,
                    (span.end - span.start) as f64 * span.period_ns as f64 / 1e6,
                    age,
                ));
            }
            let pick = stage.depth_reader.as_ref().map(|reader| {
                let (_, pose) = v.poses[v.serial as usize % v.poses.len()]
                    .as_ref()
                    .filter(|(id, _)| *id == v.serial)
                    .unwrap();
                let copied = pose
                    .depth
                    .as_ref()
                    .map_or(0, depth_map::Image::copied_bytes);
                let held = v
                    .poses
                    .iter()
                    .flatten()
                    .filter_map(|(_, pose)| pose.depth.as_ref())
                    .chain(v.recycled.iter())
                    .map(depth_map::Image::buffer_bytes)
                    .sum();
                (copied, held, reader.scratch_bytes())
            });
            self.draws.push(Draw {
                frame,
                deadline_ns: source_ns + offset(frame).as_nanos() as u64,
                sim_ns,
                tick: v.drawn.0,
                preparation: v.drawn.1,
                view,
                serial: v.serial,
                sim,
                submit,
                prepare: renderer.prepare_count() - preps,
                bytes: renderer.dynamic_mesh_bytes() - writes,
                pick,
                value: v.poses[v.serial as usize % v.poses.len()]
                    .as_ref()
                    .unwrap()
                    .1
                    .sample
                    .faders[1],
            });
            if stage.proof.is_some() {
                stage.read(v)
            }
        }
        if self.performance.is_some() && frame == 319 {
            let start = display::now_ns();
            let peer = views.pop().unwrap();
            self.retired = Some(peer.display.receipts());
            stage.panel.release(peer.window.id());
            stage.renderer.retain_observer(SIZE);
            let releasing = display::now_ns();
            // Preserve View field order and measure the original last-owner drops.
            drop(peer.window);
            let window = display::now_ns();
            drop(peer.surface);
            let surface = display::now_ns();
            drop((peer.config, peer.poses, peer.recycled));
            let poses = display::now_ns();
            drop((peer.display, peer.readback, peer.pending));
            let end = display::now_ns();
            self.window_start = releasing;
            self.close_ns = [releasing - start, end - releasing];
            self.close_parts_ns = [
                window - releasing,
                surface - window,
                poses - surface,
                end - poses,
            ];
        }
        self.frame += 1;
        while !self.scheduled(self.frame).contains(&true) {
            self.frame += 1;
        }
        el.set_control_flow(ControlFlow::WaitUntil(deadline(self.frame)));
    }
}

#[test]
fn schedule() {
    let frames: Vec<_> = (0..360).map(due).collect();
    assert_eq!(frames.iter().filter(|v| v[0]).count(), 180);
    assert_eq!(frames.iter().filter(|v| v[1]).count(), 30);
    assert_eq!(frames.iter().filter(|v| v.contains(&true)).count(), 190);
    assert!(frames[180..300].iter().all(|v| *v == [false, false]));
}
