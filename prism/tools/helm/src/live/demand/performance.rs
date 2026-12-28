//! Deterministic input and cue trial. Only the host commits a prepared route.
use super::super::admission::{self, rehearse, Candidate};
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
    Revision(usize),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observation: Option<observation::Stamp>,
    requested: Option<Route>,
    manual: bool,
}

#[derive(Serialize, Deserialize)]
struct Recording {
    recipes: [String; 2],
    #[serde(default)]
    revisions: Vec<String>,
    #[serde(default)]
    outcomes: Vec<(usize, Option<u64>, String)>,
    frames: Vec<Decision>,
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
        let mut check = admission::checker(stage, max_bytes);
        let (start, commands) = sync_channel::<usize>(3);
        let (results, ready) = sync_channel(3);
        std::thread::spawn(move || {
            let mut retained = Vec::with_capacity(2);

            while let Ok(index) = commands.recv() {
                let text = documents.get(index).map(String::as_str).unwrap_or("{}");
                let result = check(text, index == 1).map(|(candidate, targets)| {
                    if retain {
                        retained.push(targets);
                    }
                    candidate
                });
                if results.send((index, result)).is_err() {
                    break;
                }
            }
        });
        Self { start, ready }
    }
}

enum Source {
    Replay,
    Observed(observation::Input),
    Predicted {
        producer: Option<Poses>,
        prefetch: bool,
    },
}
impl Source {
    fn open(mode: Mode) -> Self {
        if mode == Mode::Replay {
            return Self::Replay;
        }
        if mode == Mode::Live {
            if let Some(path) = std::env::var_os("HELM_OBSERVATIONS") {
                return Self::Observed(observation::Input::open(path.into()));
            }
        }
        let mut poses = Poses::new().unwrap();
        poses.prefetch(1, 114);
        Self::Predicted {
            producer: Some(poses),
            prefetch: std::env::var_os("HELM_UNPLANNED").is_none(),
        }
    }

    fn sample(
        &mut self,
        score: &Score,
        frame: usize,
        epoch: u64,
        tick: u64,
        previous: Option<Sample>,
    ) -> (Option<observation::Stamp>, bool, Sample) {
        match self {
            Self::Replay => unreachable!("recorded decisions bypass sampling"),
            Self::Observed(source) => match source.read(frame).1 {
                Some((stamp, input)) => (Some(stamp), false, input),
                None => (
                    None,
                    true,
                    Sample {
                        faders: [0.; 6],
                        pads: [0.; 15],
                    },
                ),
            },
            Self::Predicted { producer, prefetch } => {
                let [lost, restored] = score.lost_observation;
                if frame == lost {
                    producer.take();
                }
                if frame + 1 == restored {
                    *producer = Poses::new().ok();
                    if let Some(poses) = producer.as_mut() {
                        poses.prefetch(epoch, tick + 1);
                    }
                }
                let holding = (lost..restored).contains(&frame);
                let observation = producer.as_mut().filter(|_| !holding).and_then(|poses| {
                    let sample = poses.sample(epoch, tick);
                    if *prefetch && frame + 1 == score.loop_at {
                        poses.prefetch(2, score.return_tick);
                    }
                    sample
                });
                let input = observation.unwrap_or_else(|| {
                    if holding {
                        previous.unwrap_or_else(|| signal(tick))
                    } else {
                        signal(tick)
                    }
                });

                (None, observation.is_none(), input)
            }
        }
    }
}

pub(super) struct Performance {
    mode: Mode,
    score: Option<Score>,
    gestures: Option<Vec<Option<f32>>>,
    scripted_drag: bool,
    work: Option<Work>,
    inbox: Option<admission::Inbox>,
    additions: Vec<Option<Relationship>>,
    source: Source,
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
            Recording {
                recipes: if mode == Mode::Live && std::env::var_os("HELM_BINDING").is_some() {
                    Default::default()
                } else {
                    relationship::recipes()
                },
                revisions: Vec::with_capacity(32),
                outcomes: Vec::with_capacity(32),
                frames: Vec::with_capacity(368),
            }
        };
        let score = (mode != Mode::Replay).then(Score::load);
        let inbox = if mode == Mode::Live && std::env::var_os("HELM_BINDING").is_some() {
            Some(
                admission::Inbox::open(stage, score.as_ref().unwrap().max_geometry_bytes)
                    .expect("open live binding"),
            )
        } else {
            None
        };
        let mut additions = Vec::with_capacity(32);
        for text in &recording.revisions {
            additions.push(Some(rehearse(text).unwrap().relationship));
        }
        let work = (inbox.is_none()
            && matches!(mode, Mode::Live | Mode::Rehearse | Mode::Resident))
        .then(|| {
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
            inbox,
            additions,
            source: Source::open(mode),
            score,

            scripted_drag: mode != Mode::Replay
                && ["HELM_BINDING", "HELM_RECIPES", "HELM_CUES"]
                    .iter()
                    .all(|k| std::env::var_os(k).is_none()),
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
        } else if self.scripted_drag {
            // The fixed drag assumes unobstructed controls and known cue boundaries.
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
        let (stamp, fallback, input) = self.source.sample(
            score,
            frame,
            epoch,
            tick,
            self.recording.frames.last().map(|d| d.input),
        );
        let requested = if let Some(inbox) = &mut self.inbox {
            inbox
                .due(admission::Boundary::Frame(frame as u64))
                .and_then(|offer| {
                    let route = match offer.change {
                        Err(reason) => {
                            self.recording.outcomes.push((frame, offer.at, reason));
                            return None;
                        }
                        Ok(None) => Route::Original,
                        Ok(Some(c)) => {
                            let index = self.additions.len();
                            self.details.push((
                                frame,
                                index,
                                c.rehearsal_us,
                                c.vertices,
                                c.pipelines,
                                c.bytes,
                            ));
                            self.recording.revisions.push(offer.text);
                            self.additions.push(Some(c.relationship));
                            Route::Revision(index)
                        }
                    };
                    Some(route)
                })
        } else {
            score
                .requests
                .get(&frame)
                .copied()
                .filter(|_| self.mode == Mode::Live)
        };
        let route = match requested {
            Some(Route::A) if self.routes[0].is_some() => Route::A,
            Some(Route::B) if self.routes[1].is_some() => Route::B,
            Some(Route::Original) => Route::Original,
            Some(r @ Route::Revision(_)) => r,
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
            fallback,
            observation: stamp,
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
            || (frame > 0 && {
                let prior = self.recording.frames[frame - 1];
                prior.epoch != d.epoch
                    || prior.observation.map(|s| s.generation)
                        != d.observation.map(|s| s.generation)
            })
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
                Route::Original | Route::Revision(_) => None,
                Route::A => Some(0usize),
                Route::B => Some(1),
            };
            if let Some(i) = index(self.active) {
                self.routes[i] = stage.relationship.take();
            }
            stage.relationship = match d.route {
                Route::Revision(i) => {
                    Some(self.additions[i].take().expect("recorded contribution"))
                }
                _ => index(d.route).map(|i| self.routes[i].take().unwrap()),
            };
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
        for (frame, at, reason) in &self.recording.outcomes {
            eprintln!("Held previous route at {frame} for cue {at:?}: {reason}");
        }
        println!("stale,{}", self.stale_checked);
        for (frame, revision, us, vertices, pipelines, bytes) in &self.details {
            println!("proposal,{frame},{revision},{us},{vertices},{pipelines},{bytes}");
        }
        if self.inbox.is_none() && matches!(self.mode, Mode::Rehearse | Mode::Resident | Mode::Live)
        {
            assert!(self.rejected, "invalid proposal was not rejected");
        }
        if !self.replaying() {
            if let Some(path) = std::env::var_os("HELM_RECORD") {
                fs::write(path, serde_json::to_vec(&self.recording).unwrap()).unwrap();
            }
        }
    }
}
