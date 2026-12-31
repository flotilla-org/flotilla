mod flight;
mod foley;
mod instrument;
mod layout;
#[cfg(feature = "live")]
mod live;
mod pulse;
mod render;
mod rotor;
mod shape;
#[cfg(test)]
mod tests;
use instrument::Instrument;
use prism_capture::{Capture, FORMAT};
use render::*;
use std::time::Instant;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn run_cli() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "live")]
    match args.as_slice() {
        [cmd] if cmd == "flight" || cmd == "flight-smoke" => {
            return live::run(cmd == "flight-smoke", false, true, None)
        }
        [cmd, path] if cmd == "flight" => {
            return live::run(false, false, true, Some(pulse::Track::decode(path)?))
        }
        [] => return live::run(false, false, false, None),
        [cmd] if cmd == "smoke" => return live::run(true, false, false, None),
        [cmd] if cmd == "pulse" || cmd == "pulse-smoke" => {
            return live::run(cmd == "pulse-smoke", true, false, None)
        }
        [cmd, path] if cmd == "pulse" => {
            return live::run(false, true, false, Some(pulse::Track::decode(path)?))
        }
        _ => {}
    }
    let (cmd, path, extra) = match args.as_slice() {
        [cmd] if cmd == "bench" => ("bench", "", &[][..]),
        [cmd, path, extra @ ..] if matches!(cmd.as_str(),"pulse-film"|"flight-film"|"orbit-film") && extra.len() <= 1 => {
            (cmd.as_str(), path.as_str(), extra)
        }
        [cmd, path, extra @ ..] if cmd == "film" && (extra.is_empty() || matches!(extra,[mode] if mode=="foley")) => ("film", path.as_str(), extra),
        [cmd, path, extra @ ..]
            if cmd == "still"
                && extra
                    .iter()
                    .all(|x| matches!(x.as_str(), "2" | "fast" | "detail")) =>
        {
            ("still", path.as_str(), extra)
        }
        _ => {
            return Err(
                "still FILE [2|fast|detail] | film FILE [foley] | pulse-film FILE [AUDIO] | flight-film FILE [AUDIO] | orbit-film FILE [AUDIO] | bench".into(),
            )
        }
    };
    let adapter =
        pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    eprintln!(
        "{} {:?}",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let size = if cmd.ends_with("film") {
        [1280, 800]
    } else {
        [1440, 900]
    };
    let film = Capture::new(&d, size[0], size[1]);
    let mut studio = Stagecraft::new(&d, FORMAT);
    let mut view = View::default();
    let mut s = Instrument::new(if cmd == "still" && extra.iter().any(|a| a == "2") {
        2
    } else {
        1
    });
    eprintln!("{} parts {:?}", s.layout.len(), s.routes);
    let mut pixels = vec![];
    if cmd == "bench" {
        use glam::vec2;
        let mut wax = shape::preset(1);
        let mut layout = layout::fit(&wax);
        let mut dab = 0.;
        let mut fit = 0.;
        for i in 0..512 {
            let a = i as f32 * 0.103;
            let p = vec2(4.15 + 1.9 * a.sin(), 2.3 * (a * 1.41).cos());
            let start = Instant::now();
            wax.dab(p, p, 0.84, i % 32 < 16);
            let middle = Instant::now();
            layout::refit(&mut layout, &wax, p, p, 0.84);
            dab += (middle - start).as_secs_f64();
            fit += middle.elapsed().as_secs_f64();
        }
        eprintln!(
            "mean dab {:.1} µs, refit {:.1} µs",
            dab * 1e6 / 512.,
            fit * 1e6 / 512.
        );
        for rich in [false, true] {
            view.rich = rich;
            let mut times = Vec::new();
            for i in 0..65 {
                s.tick(1. / 60.);
                let start = Instant::now();
                studio.draw(&d, &q, &film.view(), size, &s, &view);
                let submitted = Instant::now();
                film.collect(&d, &q, &mut pixels)?;
                if i >= 5 {
                    times.push([
                        (submitted - start).as_secs_f64(),
                        submitted.elapsed().as_secs_f64(),
                        start.elapsed().as_secs_f64(),
                    ]);
                }
            }
            eprint!("rich {rich} · submit / wait+copy / total");
            for col in 0..3 {
                times.sort_by(|a, b| a[col].total_cmp(&b[col]));
                eprint!(
                    "  {:.3}/{:.3} ms",
                    times[29][col] * 1e3,
                    times[56][col] * 1e3
                );
            }
            eprintln!(" (p50/p95)");
        }
    } else if cmd != "film" && cmd.ends_with("film") {
        let mut flight =
            (cmd != "pulse-film").then(|| flight::Flight::new(&s, u32::from(cmd == "orbit-film")));
        let track = extra.first().map(|p| pulse::Track::decode(p)).transpose()?;
        let frames = track
            .as_ref()
            .map_or(if flight.is_some() { 288 } else { 192 }, |t| {
                (t.duration() * 24.).ceil() as usize
            });
        view.range = 20.8;
        view.yaw = 0.;
        film.movie(path, 24, "16", None, |sink| {
            for f in 0..frames {
                let t = f as f32 / 24.;
                let bands = track
                    .as_ref()
                    .map_or_else(|| pulse::fixture(t), |source| source.sample(t));
                if let Some(flight) = &mut flight {
                    view.pose = flight.sample(&mut s, t, bands);
                    if f % 72 == 0 {
                        eprintln!("{} seats", s.layout.len());
                    }
                } else {
                    s.bands = bands;
                }
                studio.draw(&d, &q, &film.view(), size, &s, &view);
                film.collect(&d, &q, &mut pixels)?;
                sink.write_all(&pixels)?;
                s.tick(1. / 24.);
            }
            Ok(())
        })?;
    } else if cmd == "film" {
        let scratch = (!extra.is_empty()).then(foley::performance).transpose()?;
        let audio = scratch
            .as_ref()
            .map(|s| s.0.to_str().ok_or("non-UTF8 audio path"))
            .transpose()?;
        film.movie(
            path,
            Instrument::REPLAY_FPS,
            "16",
            audio.map(|file| (file, 0.)),
            |sink| {
                for f in 0..Instrument::REPLAY_TICKS {
                    s.demo(f);
                    let a = f as f32 / Instrument::REPLAY_TICKS as f32 * std::f32::consts::TAU;
                    view.yaw = 0.38 * a.sin();
                    view.pitch = 1.02 - 0.29 * a.cos();
                    view.range = 18.8 - 1.65 * a.cos() + 0.65 * a.sin().powi(2);
                    studio.draw(&d, &q, &film.view(), size, &s, &view);
                    film.collect(&d, &q, &mut pixels)?;
                    sink.write_all(&pixels)?;
                }
                Ok(())
            },
        )?;
    } else {
        if extra.iter().any(|a| a == "detail") {
            view.range = 9.;
            view.pitch = 0.63;
            view.yaw = -0.51;
        }
        view.rich = !extra.iter().any(|a| a == "fast");
        for _ in 0..3 {
            let start = Instant::now();
            studio.draw(&d, &q, &film.view(), size, &s, &view);
            let submitted = Instant::now();
            film.collect(&d, &q, &mut pixels)?;
            eprintln!(
                "submit {:?} wait+copy {:?}",
                submitted - start,
                submitted.elapsed()
            );
        }
        film.still(path, &pixels)?;
    }
    Ok(())
}

#[cfg(unix)]
pub mod peer;
mod score;
pub use score::{Author, Landmarks, Motion, Mounted, Music, PlayerView};

/// A standalone host supplies fresh observations on the presentation thread.
#[cfg(feature = "live")]
pub fn follow(deck: usize, smoke: bool, read: impl Fn() -> Music + 'static) -> Result<()> {
    if deck > 1 {
        return Err("expected deck 0 or 1".into());
    }
    live::start(smoke, true, true, None, Some((deck, Box::new(read))))
}
