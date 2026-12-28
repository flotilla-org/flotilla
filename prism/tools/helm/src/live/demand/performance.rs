//! Deterministic input and cue trial. Only the host commits a prepared route.
mod preview;
use super::*;
use crate::{relationship::Relationship, transport::Poses};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Score {
    prepare: [usize; 2],
    max_geometry_bytes: usize,
    requests: std::collections::BTreeMap<usize, Route>,
    operator_camera: Vec<usize>,
    loop_at: usize,
    return_tick: u64,
    lost_observation: [usize; 2],
}

impl Score {
    fn load() -> Self {
        let text = std::env::var_os("HELM_CUES").map(|path| fs::read_to_string(path).unwrap());
        let score: Score = serde_json::from_str(
            text.as_deref()
                .unwrap_or(include_str!("../../../recipes/cues.json")),
        )
        .unwrap();
        assert!(
            (1..360).contains(&score.loop_at) && score.return_tick < 114 + score.loop_at as u64
        );
        score
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
enum Route {
    Original,
    A,
    B,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Decision {
    epoch: u64,
    tick: u64,
    route: Route,
    lens: usize,
    input: Sample,
    fader: Option<f32>,
    fallback: bool,
    requested: Option<Route>,
    manual: bool,
}

#[derive(Serialize, Deserialize)]
struct Recording {
    recipes: [String; 2],
    frames: Vec<Decision>,
}

struct Candidate {
    relationship: Relationship,
    rehearsal_us: u128,
    vertices: usize,
    pipelines: usize,
    bytes: usize,
}

fn rehearse(text: &str) -> Result<Candidate, String> {
    let start = Instant::now();
    let mut relationship = Relationship::compile(text)?;
    if relationship.occurrence() != "orbiting" {
        return Err("placement unavailable".into());
    }
    let mut mesh = Mesh::default();
    let mark = mesh.geometry_mark();
    let mount = Mount {
        at: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let mut vertices = 0;
    let mut bytes = 0;
    for tick in 114..474 {
        mesh.rewind_geometry(mark);
        let sample = signal(tick);
        let output = relationship.apply("orbiting", sample);
        relationship.append("orbiting", sample, mount, &mut mesh);
        bytes = bytes.max(
            std::mem::size_of_val(mesh.vertices.as_slice())
                + std::mem::size_of_val(mesh.indices.as_slice()),
        );
        vertices = vertices.max(mesh.vertices.len());
        if !output
            .faders
            .iter()
            .chain(&output.pads)
            .all(|x| (0.0..=1.).contains(x))
            || mesh
                .vertices
                .iter()
                .any(|v| v.position.iter().any(|x| !x.is_finite()))
        {
            return Err("invalid rehearsal pose".into());
        }
    }
    Ok(Candidate {
        relationship,
        rehearsal_us: start.elapsed().as_micros(),
        vertices,
        pipelines: 0,
        bytes,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Baseline,
    Rehearse,
    Resident,
    Live,
    Replay,
}

struct Work {
    start: SyncSender<usize>,
    ready: Receiver<(usize, Result<Candidate, String>)>,
}

impl Work {
    fn new(stage: &Stage, documents: [String; 2], retain: bool, max_bytes: usize) -> Self {
        let (device, queue) = (stage.device.clone(), stage.queue.clone());
        let (start, commands) = sync_channel::<usize>(3);
        let (results, ready) = sync_channel(3);
        std::thread::spawn(move || {
            let mut retained = Vec::with_capacity(2);
            let mut preview = None;
            while let Ok(index) = commands.recv() {
                let text = documents.get(index).map(String::as_str).unwrap_or("{}");
                let start = Instant::now();
                let result = rehearse(text).and_then(|mut c| {
                    if c.bytes > max_bytes {
                        return Err("geometry budget exceeded".into());
                    }
                    let renderer = preview.get_or_insert_with(|| {
                        preview::Preview::new(device.clone(), queue.clone())
                    });
                    let targets = renderer.render(&mut c)?;
                    if retain {
                        retained.push(targets);
                    }
                    c.rehearsal_us = start.elapsed().as_micros();
                    Ok(c)
                });
                if results.send((index, result)).is_err() {
                    break;
                }
            }
        });
        Self { start, ready }
    }
}

pub(super) struct Performance {
    mode: Mode,
    score: Option<Score>,
    prefetch: bool,
    gestures: Option<Vec<Option<f32>>>,
    work: Option<Work>,
    producer: Option<Poses>,
    recording: Recording,
    routes: [Option<Relationship>; 2],
    active: Route,
    rejected: bool,
    stale_checked: usize,
    details: Vec<(usize, usize, u128, usize, usize, usize)>,
    memory: Vec<[u64; 2]>,
}

impl Performance {
    pub(super) fn open(stage: &Stage) -> Option<Self> {
        let mode = match std::env::var("HELM_SHOW").ok()?.as_str() {
            "baseline" => Mode::Baseline,
            "rehearse" => Mode::Rehearse,
            "resident" => Mode::Resident,
            "live" => Mode::Live,
            "replay" => Mode::Replay,
            _ => panic!("unknown HELM_SHOW"),
        };
        let mut routes = [None, None];
        let mut producer = None;
        let recording = if mode == Mode::Replay {
            let data = fs::read(std::env::var_os("HELM_RECORD").unwrap()).unwrap();
            let take: Recording = serde_json::from_slice(&data).unwrap();
            assert_eq!(take.frames.len(), 368);
            for ((slot, text), route) in routes
                .iter_mut()
                .zip(&take.recipes)
                .zip([Route::A, Route::B])
            {
                if take.frames.iter().any(|f| f.route == route) {
                    *slot = Some(rehearse(text).unwrap().relationship);
                }
            }
            take
        } else {
            let mut poses = Poses::new().unwrap();
            poses.prefetch(1, 114);
            producer = Some(poses);
            Recording {
                recipes: relationship::recipes(),
                frames: Vec::with_capacity(368),
            }
        };
        let score = (mode != Mode::Replay).then(Score::load);
        let work = matches!(mode, Mode::Live | Mode::Rehearse | Mode::Resident).then(|| {
            Work::new(
                stage,
                recording.recipes.clone(),
                mode != Mode::Rehearse,
                score.as_ref().unwrap().max_geometry_bytes,
            )
        });
        Some(Self {
            mode,
            work,
            producer,
            score,
            prefetch: std::env::var_os("HELM_UNPLANNED").is_none(),
            gestures: std::env::var_os("HELM_GESTURES").map(|path| {
                let data = fs::read(path).unwrap();
                let trace: Recording = serde_json::from_slice(&data).unwrap();
                assert_eq!(trace.frames.len(), 368);
                trace.frames.into_iter().map(|d| d.fader).collect()
            }),
            recording,
            routes,
            active: Route::Original,
            rejected: false,
            stale_checked: 0,
            details: Vec::with_capacity(3),
            memory: Vec::with_capacity(368),
        })
    }

    pub(super) fn inject(
        &self,
        stage: &mut Stage,
        view: &View,
        input: &mut display::InputTrial,
        frame: usize,
    ) {
        if let Some(gestures) = &self.gestures {
            stage.panel.overrides[1] = gestures[frame];
        } else if !self.replaying() {
            input.take(stage, view, frame);
        }
    }

    fn replaying(&self) -> bool {
        self.mode == Mode::Replay
    }

    fn prepare(&mut self, frame: usize) {
        let Some(work) = &self.work else { return };
        // Hold the second proposal until after its first deadline. Losing a cue
        // never changes the display later just because a result turns up.
        let [a, b] = self.score.as_ref().unwrap().prepare;
        for (index, scheduled) in [a, b, 160].into_iter().enumerate() {
            if frame == scheduled {
                let _ = work.start.try_send(index);
            }
        }
        while let Ok((index, result)) = work.ready.try_recv() {
            if let Ok(c) = result {
                self.details.push((
                    frame,
                    index,
                    c.rehearsal_us,
                    c.vertices,
                    c.pipelines,
                    c.bytes,
                ));
                if self.mode != Mode::Rehearse {
                    self.routes[index] = Some(c.relationship);
                }
            } else {
                self.rejected |= index == 2;
                self.details.push((frame, index, 0, 0, 0, 0));
            }
        }
    }

    fn decide(&mut self, stage: &Stage, views: &[View], frame: usize) -> Decision {
        if self.replaying() {
            return self.recording.frames[frame];
        }
        self.prepare(frame);
        let score = self.score.as_ref().unwrap();
        let (epoch, tick) = if frame < score.loop_at {
            (1, 114 + frame as u64)
        } else {
            (2, score.return_tick + (frame - score.loop_at) as u64)
        };
        let [lost, restored] = score.lost_observation;
        if frame == lost {
            self.producer.take();
        }
        if frame + 1 == restored {
            self.producer = Poses::new().ok();
            if let Some(poses) = self.producer.as_mut() {
                poses.prefetch(epoch, tick + 1);
            }
        }
        let holding = (lost..restored).contains(&frame);
        let observation = self
            .producer
            .as_mut()
            .filter(|_| !holding)
            .and_then(|poses| {
                let sample = poses.sample(epoch, tick);
                if self.prefetch && frame + 1 == score.loop_at {
                    poses.prefetch(2, score.return_tick);
                }
                sample
            });
        let input = observation.unwrap_or_else(|| {
            if holding && frame > 0 {
                self.recording.frames[frame - 1].input
            } else {
                signal(tick)
            }
        });
        let requested = score
            .requests
            .get(&frame)
            .copied()
            .filter(|_| self.mode == Mode::Live);
        let route = match requested {
            Some(Route::A) if self.routes[0].is_some() => Route::A,
            Some(Route::B) if self.routes[1].is_some() => Route::B,
            Some(Route::Original) => Route::Original,
            _ => self.active,
        };
        let manual = score.operator_camera.contains(&frame);
        let d = Decision {
            epoch,
            tick,
            route,
            requested,
            manual,
            lens: if manual {
                1 - views[0].lens
            } else {
                views[0].lens
            },
            input: stage.panel.with_input(input),
            fader: stage.panel.overrides[1],
            fallback: observation.is_none(),
        };
        self.recording.frames.push(d);
        d
    }

    pub(super) fn advance(&mut self, stage: &mut Stage, views: &mut [View], frame: usize) {
        let d = self.decide(stage, views, frame);
        stage.tick = d.tick;
        stage.source = Some(d.input);
        if views[0].lens != d.lens {
            stage.command(&mut views[0], "camera");
        }
        if self.active != d.route
            || (frame > 0 && self.recording.frames[frame - 1].epoch != d.epoch)
        {
            stage.panel.invalidate();
            let v = &views[0];
            let latest = v.display.latest();
            if let Some((_, old)) = v.poses[latest as usize % v.poses.len()]
                .as_ref()
                .filter(|(id, _)| *id == latest)
            {
                let p = old.project("strip-2");
                stage.panel.press(v.window.id(), old, p);
                assert!(stage.panel.grip.is_none() && old.key != stage.panel.key);
                self.stale_checked += 1;
            }
            stage.prepared = None;
        }
        if self.active != d.route {
            let index = |r| match r {
                Route::Original => None,
                Route::A => Some(0usize),
                Route::B => Some(1),
            };
            if let Some(i) = index(self.active) {
                self.routes[i] = stage.relationship.take();
            }
            stage.relationship = index(d.route).map(|i| self.routes[i].take().unwrap());
            self.active = d.route;
        }
        // Drop the sender after the last withdrawal. The worker owns its
        // command stream and preview targets through GPU completion.
        if d.requested == Some(Route::Original)
            && self.score.as_ref().is_some_and(|s| {
                s.requests
                    .last_key_value()
                    .is_some_and(|(&last, _)| last == frame)
            })
        {
            self.work.take();
            self.routes = [None, None];
        }
        self.memory.push(views[0].display.residency());
    }

    pub(super) fn finish(&self) {
        for (i, (d, [resident, gpu])) in self.recording.frames.iter().zip(&self.memory).enumerate()
        {
            if let Some(request) = d.requested {
                println!("request,{i},{request:?},{:?}", d.route);
            }
            if d.manual {
                println!("camera,{i},{}", d.lens);
            }
            println!(
                "cue,{i},{},{},{:?},{},{},{resident},{gpu}",
                d.epoch,
                d.tick,
                d.route,
                d.lens,
                u8::from(d.fallback)
            );
        }
        println!("stale,{}", self.stale_checked);
        for (frame, revision, us, vertices, pipelines, bytes) in &self.details {
            println!("proposal,{frame},{revision},{us},{vertices},{pipelines},{bytes}");
        }
        if matches!(self.mode, Mode::Rehearse | Mode::Resident | Mode::Live) {
            assert!(self.rejected, "invalid proposal was not rejected");
        }
        if !self.replaying() {
            if let Some(path) = std::env::var_os("HELM_RECORD") {
                fs::write(path, serde_json::to_vec(&self.recording).unwrap()).unwrap();
            }
        }
    }
}
