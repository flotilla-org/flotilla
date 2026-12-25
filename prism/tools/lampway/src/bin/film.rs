//! film OUT.mp4 take=FILE [view=chase|contact|trackside] [size=1920x1080] [fps=60] [from=0] [to=END] [slow=1]
//! film OUT_DIR take=FILE at=SECONDS,... [view=a,b] [size=...] [bench=FRAMES]
//!      [masonry=plain|terracotta] [larch=slim|cutout|stable] [without=trees,casters,verge,blur,optics]
//! film TAKE.txt drive=lamps|line|wide|bad     write a take with the built-in rider
//!
//! Replays the inputs from the start and draws the same scene as `play`.
use prism_lampway::{
    block_on,
    course::Course,
    ride::{Driver, Event, Input, Ride, Take, DT, HZ},
    scene::{Desk, Scene, View},
};

use std::{collections::HashMap, error::Error, sync::Arc, time::Instant};
use wgpu::*;

fn drive(name: &str, course: Arc<Course>) -> Result<(Take, Ride), Box<dyn Error>> {
    let plain = |_: &Ride, i: Input| i;
    Ok(match name {
        "lamps" => Driver::default().run(course, plain),
        // Ignore the lamps and take the inside of every bend.
        "line" => Driver {
            lamps: false,
            inside: 1.7,
            nerve: 0.86,
            ..Default::default()
        }
        .run(course, plain),
        "wide" => Driver {
            lamps: false,
            inside: -1.3,
            tuck: false,
            nerve: 0.8,
        }
        .run(course, plain),
        // Steer hard into the bank in the first left bend, then carry on.
        "bad" => Driver::default().run(course, |r, i| {
            if (150.0..176.).contains(&r.distance()) {
                Input {
                    steer: 100,
                    tuck: true,
                    ..Default::default()
                }
            } else {
                i
            }
        }),
        _ => return Err("drive=lamps|line|wide|bad".into()),
    })
}

fn report(ride: &Ride) {
    let hits = ride
        .events
        .iter()
        .filter(|(_, e)| matches!(e, Event::Struck { .. }))
        .count();
    println!(
        "{:.2} s, {} of {} lamps, best {:.1} m/s, {hits} hits, finished {:?}",
        ride.seconds(),
        ride.lamps_lit(),
        ride.lit.len(),
        ride.best,
        ride.finished,
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or("film OUT [key=value]...")?;
    let options: HashMap<String, String> = args
        .filter_map(|a| a.split_once('=').map(|(k, v)| (k.into(), v.into())))
        .collect();
    let get = |k: &str, default: &str| options.get(k).cloned().unwrap_or_else(|| default.into());
    let course = Arc::new(Course::new());
    if let Some(name) = options.get("drive") {
        let (take, ride) = drive(name, course)?;
        std::fs::write(&out, take.write())?;
        report(&ride);
        for (t, e) in &ride.events {
            println!("  {t:6.2} {e:?}");
        }
        return Ok(());
    }
    let take = Take::parse(&std::fs::read_to_string(get("take", "takes/lamps.txt"))?)?;
    let size = get("size", "1920x1080");
    let (w, h) = size.split_once('x').ok_or("size=WxH")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    let views = get("view", "chase")
        .split(',')
        .map(|v| View::parse(v).ok_or("view=chase|contact|trackside"))
        .collect::<Result<Vec<_>, _>>()?;

    let adapter = block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let (d, q) = block_on(adapter.request_device(&Default::default()))?;
    let depth = Scene::depth(&get("depth", "forward"))?;
    let surfaces = prism_lampway::scene::SurfaceOptions::parse(
        &get("masonry", "plain"),
        &get("larch", "slim"),
    )?;
    let (mut renderer, mut scene) =
        Scene::setup_surfaces(&d, &q, &course, prism_capture::FORMAT, depth, surfaces);
    scene.set_motion(&d, get("motion", "original").parse()?);
    scene.without = get("without", "").split(',').map(str::to_owned).collect();
    let capture = prism_capture::Capture::new(&d, w, h);
    let target = capture.view();
    let mut pixels = Vec::new();
    let mut ride = Ride::new(course.clone());
    // Seconds of ride to step to, and the fraction of the last tick shown.
    let reach = |ride: &mut Ride, t: f32| {
        let ticks = (t / DT).max(0.);
        while (ride.tick as f32) < ticks.ceil() {
            ride.step(take.at(ride.tick as usize));
        }
        1. - (ticks.ceil() - ticks)
    };
    let mut desk = Desk {
        renderer: &mut renderer,
        device: &d,
        queue: &q,
        target: &target,
        size: [w, h],
    };

    if let Some(times) = options.get("at") {
        std::fs::create_dir_all(&out)?;
        let frames: usize = get("bench", "0").parse()?;
        for t in times.split(',') {
            let t: f32 = t.parse()?;
            let u = reach(&mut ride, t);
            for &view in &views {
                let mut shoot = |scene: &mut Scene| {
                    let mut e = d.create_command_encoder(&Default::default());
                    scene.prepare(&mut desk, &mut e, &ride, u);
                    assert!(scene.draw(&mut desk, &mut e, &course, view));
                    q.submit([e.finish()]);
                };
                if frames > 0 {
                    let [median, tail] =
                        prism_capture::benchmark(&d, frames, || shoot(&mut scene))?;
                    println!(
                        "{t:6.2} s {:9} {w}x{h} median {median:.1} ms, p95 {tail:.1} ms",
                        view.name()
                    );
                }
                shoot(&mut scene);
                capture.collect(&d, &q, &mut pixels)?;
                let path = format!("{out}/{t:06.2}-{}.png", view.name());
                capture.still(&path, &pixels)?;
                println!(
                    "{path} · {:.0} m at {:.1} m/s, {} lamps",
                    ride.distance(),
                    ride.speed(),
                    ride.lamps_lit()
                );
            }
        }
        return Ok(());
    }

    let fps: f32 = get("fps", "60").parse()?;
    let slow: f32 = get("slow", "1").parse()?;
    if !(fps > 0. && slow > 0.) {
        return Err("fps and slow must be positive".into());
    }
    let from: f32 = get("from", "0").parse()?;
    let to: f32 = get("to", &(take.0.len() as f32 / HZ as f32).to_string()).parse()?;
    // Half the frame's own time, so slow motion is also sharper.
    scene.shutter = 0.5 / fps / slow;
    let frames = ((to - from) * fps * slow).round() as u32;
    let start = Instant::now();
    capture.movie(&out, fps, &get("crf", "17"), None, |sink| {
        for i in 0..frames {
            let u = reach(&mut ride, from + i as f32 / fps / slow);
            let mut e = d.create_command_encoder(&Default::default());
            scene.prepare(&mut desk, &mut e, &ride, u);
            assert!(scene.draw(&mut desk, &mut e, &course, views[0]));
            q.submit([e.finish()]);
            capture.collect(&d, &q, &mut pixels)?;
            sink.write_all(&pixels)?;
        }
        Ok(())
    })?;
    println!(
        "{out} · {frames} frames in {:.0} s",
        start.elapsed().as_secs_f32()
    );
    report(&ride);
    Ok(())
}
