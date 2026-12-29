// Two duellists are often read and written by the same index.
#![allow(clippy::needless_range_loop)]

mod assets;
mod body;
mod duel;
mod herd;
#[cfg(feature = "live")]
mod live;
mod marks;
mod rival;
mod scene;
mod shape;
mod show;
mod sound;
mod tape;

use duel::{Cue, Duel, HZ};
use prism_capture::{Capture, FORMAT};
use prism_shot_viewer::{block_on, Desk};
use prism_world::Renderer;
use rival::{Rival, Style, LEVELS};
use scene::{options, Scene, View};
use tape::{Replay, Tape};
use wgpu::*;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Studio {
    device: Device,
    queue: Queue,
    renderer: Renderer,
    scene: Scene,
    film: Capture,
    size: [u32; 2],
}
impl Studio {
    fn new(size: [u32; 2]) -> Result<Self> {
        let a = block_on(Instance::default().request_adapter(&Default::default()))?;
        eprintln!("{} {:?}", a.get_info().name, a.get_info().backend);
        let (device, queue) = block_on(a.request_device(&Default::default()))?;
        Ok(Self {
            renderer: Renderer::with_options(&device, FORMAT, options()),
            scene: Scene::new(&device, &queue),
            film: Capture::new(&device, size[0], size[1]),
            device,
            queue,
            size,
        })
    }
    fn draw(&mut self, d: &Duel, view: View) {
        self.scene.draw(
            &mut Desk {
                device: &self.device,
                queue: &self.queue,
                renderer: &mut self.renderer,
                size: self.size,
                target: &self.film.view(),
            },
            d,
            view,
        );
    }
    fn shot(&mut self, d: &Duel, view: View, pixels: &mut Vec<u8>) -> Result<()> {
        self.draw(d, view);
        self.film.collect(&self.device, &self.queue, pixels)
    }
}

fn view(name: Option<&String>) -> Result<View> {
    Ok(match name.map(String::as_str) {
        None | Some("near") => View::Near(0),
        Some("rival") => View::Near(1),
        Some("wide") => View::Wide,
        Some(v) => return Err(format!("no view called {v}: near, rival or wide").into()),
    })
}
/// Whose eyes the marks speak to.
fn person(view: View) -> Option<usize> {
    match view {
        View::Near(i) => Some(i),
        View::Wide => None,
    }
}
#[cfg(feature = "live")]
fn level(name: Option<&String>) -> Result<Style> {
    let name = name.map_or("gentle", String::as_str);
    LEVELS
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("no rival called {name}: gentle, even or sharp").into())
}

/// Two local opponents play one match onto a tape.
fn spar(seed: u32) -> Tape {
    let mut d = Duel::new(seed);
    let mut who = [0, 1].map(|i| Rival::new(i, seed + 17 * i as u32, LEVELS[1]));
    let mut tape = Tape { seed, keys: vec![] };
    while !matches!(d.phase, duel::Phase::Over { t: 240, .. }) && d.tick < HZ * 600 {
        let keys = [who[0].play(&d), who[1].play(&d)];
        tape.keys.push(keys);
        d.step(keys);
    }
    tape
}

const USAGE: &str = "miscount [play [gentle|even|sharp] | replay TAPE [VIEW] | spar SEED TAPE | trace TAPE
  | still TAPE TICK PNG [VIEW] | film TAPE FPS MP4 [VIEW] | bench TAPE TICK ... | tournament ROUNDS [levels]
  | rematch TAPE TIMES]
VIEW is near, rival or wide.";

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let replay = |path: &String| Tape::read(path).map(Replay::new);
    match (
        args.first().map(String::as_str),
        args.get(1..).unwrap_or(&[]),
    ) {
        #[cfg(feature = "live")]
        (None | Some("play"), rest) => {
            live::run(live::Source::Person(level(rest.first())?), View::Near(0))
        }
        #[cfg(feature = "live")]
        (Some("replay"), [path, rest @ ..]) => {
            live::run(live::Source::Tape(Tape::read(path)?), view(rest.first())?)
        }
        (Some("spar"), [seed, path]) => Ok(spar(seed.parse()?).save(path.as_ref())?),
        (Some("sound"), [path, wav, rest @ ..]) => {
            Ok(sound::export(Tape::read(path)?, wav, view(rest.first())?)?)
        }
        (Some("sound"), _) => Err("miscount sound TAPE WAV [near|rival|wide]".into()),
        (Some("trace"), [path]) => {
            let mut r = replay(path)?;
            for t in 1..=r.tape.keys.len() as u32 {
                let d = r.seek(t);
                let cues: Vec<_> = d
                    .cues
                    .iter()
                    .filter(|c| !matches!(c, Cue::Tally(..)))
                    .collect();
                if !cues.is_empty() {
                    println!("{t} round {} {cues:?}", d.round + 1);
                }
            }
            let d = &r.duel;
            println!(
                "{} ticks, {} to {}, {:?}",
                d.tick, d.who[0].wins, d.who[1].wins, d.phase
            );
            Ok(())
        }
        (Some("still"), [path, tick, png, rest @ ..]) => {
            let view = view(rest.first())?;
            let mut r = replay(path)?;
            let mut studio = Studio::new([1280, 720])?;
            let mut pixels = vec![];
            studio.scene.marks.you = person(view);
            studio.scene.marks.hints = true;
            let d = r.play(tick.parse()?, |d| studio.scene.show.see(d));
            studio.shot(d, view, &mut pixels)?;
            studio.film.still(png, &pixels)
        }
        (Some("film"), [path, fps, mp4, rest @ ..]) => {
            let fps: u32 = fps.parse()?;
            if !(1..=120).contains(&fps) {
                return Err("expected fps in 1..120".into());
            }
            let view = view(rest.first())?;
            let mut r = replay(path)?;
            let mut studio = Studio::new([1280, 720])?;
            studio.scene.marks.you = person(view);
            studio.scene.marks.hints = true;
            let film = Capture::new(&studio.device, 1280, 720);
            let frames = (r.tape.keys.len() as u64 * fps as u64).div_ceil(HZ as u64);
            let mut pixels = vec![];
            film.movie(mp4, fps, "20", None, |sink| {
                for n in 0..frames {
                    let tick = (n * HZ as u64 / fps as u64) as u32;
                    let d = r.play(tick, |d| studio.scene.show.see(d));
                    studio.shot(d, view, &mut pixels)?;
                    sink.write_all(&pixels)?;
                }
                Ok(())
            })
        }
        (Some("bench"), [path, ticks @ ..]) => {
            let mut r = replay(path)?;
            let mut studio = Studio::new([1920, 1080])?;
            let device = studio.device.clone();
            for tick in ticks {
                let d = r.play(tick.parse()?, |d| studio.scene.show.see(d));
                let one = prism_capture::benchmark(&device, 60, || studio.draw(d, View::Near(0)))?;
                let two = prism_capture::benchmark(&device, 60, || {
                    studio.draw(d, View::Near(0));
                    studio.draw(d, View::Wide);
                })?;
                println!("{tick}: one view {one:.2?} ms, two {two:.2?} ms (median, p95)");
            }
            Ok(())
        }
        (Some("tournament"), [rounds, rest @ ..]) => {
            let levels = [rival::BEGINNER, LEVELS[0], LEVELS[1], LEVELS[2]];
            let styles: &[Style] = if rest.first().is_some_and(|s| s == "levels") {
                &levels
            } else {
                &rival::HABITS
            };
            rival::tournament(styles, rounds.parse()?);
            Ok(())
        }
        (Some("rematch"), [path, times]) => {
            let tape = Tape::read(path)?;
            let times = times.parse()?;
            for style in LEVELS {
                rival::rematch(&tape, style, times);
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
