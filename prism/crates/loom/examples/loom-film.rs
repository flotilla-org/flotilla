//! loom-film OUT.mp4 [size=1920x1080] [fps=60] [from=0] [to=29] [samples=16]
//! loom-film OUT_DIR at=4.2,20 [size=...] [samples=1] [view=EYE_X,Y,Z,TARGET_X,Y,Z,DEGREES]
//!
//! Stills are PNG. Films go through ffmpeg (set FFMPEG if it isn't on PATH),
//! with crf=16 unless given. `samples` moments are averaged for motion blur, and
//! twice as many while the loom runs fast. Add bench=90 to time each still.
use prism_loom::{block_on, Desk, Loom, SECONDS};
use prism_world::{Camera, Renderer};
use std::{collections::HashMap, error::Error, time::Instant};
use wgpu::*;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or("loom-film OUT [key=value]...")?;
    let options: HashMap<String, String> = args
        .filter_map(|a| a.split_once('=').map(|(k, v)| (k.into(), v.into())))
        .collect();
    let get = |k: &str, default: &str| options.get(k).cloned().unwrap_or_else(|| default.into());
    let size = get("size", "1920x1080");
    let (w, h) = size.split_once('x').ok_or("size=WxH")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    let fps: f32 = get("fps", "60").parse()?;
    if !(fps.is_finite() && fps > 0.) {
        return Err("fps must be finite and positive".into());
    }
    let fixed = if let Some(view) = options.get("view") {
        let values = view
            .split(',')
            .map(str::parse)
            .collect::<Result<Vec<f32>, _>>()?;
        let [ex, ey, ez, tx, ty, tz, fov] = values.as_slice() else {
            return Err("expected view=EYE_X,Y,Z,TARGET_X,Y,Z,DEGREES".into());
        };
        let camera = Camera {
            eye: [*ex, *ey, *ez].into(),
            target: [*tx, *ty, *tz].into(),
            fov_y: fov.to_radians(),
        };
        if !values.iter().all(|v| v.is_finite())
            || camera.eye == camera.target
            || *fov <= 0.
            || *fov >= 180.
        {
            return Err(
                "view needs finite, distinct points and a field of view between 0 and 180 degrees"
                    .into(),
            );
        }
        Some(camera)
    } else {
        None
    };
    let adapter = block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let (d, q) = block_on(adapter.request_device(&Default::default()))?;
    let format = prism_capture::FORMAT;
    let mut renderer = Renderer::with_options(&d, format, Loom::options());
    let mut scene = Loom::new(&d);
    let capture = prism_capture::Capture::new(&d, w, h);
    let view = capture.view();
    let mut desk = Desk {
        renderer: &mut renderer,
        device: &d,
        queue: &q,
        target: &view,
        size: [w, h],
    };
    let mut pixels = Vec::new();

    if let Some(times) = options.get("at") {
        std::fs::create_dir_all(&out)?;
        let samples: u32 = get("samples", "1").parse()?;
        let frames: usize = get("bench", "0").parse()?;
        for t in times.split(',') {
            let t: f32 = t.parse()?;
            let mut shoot = |desk: &mut Desk<'_>| scene.expose(desk, t, fps, samples, fixed);
            if frames > 0 {
                let [median, tail] = prism_capture::benchmark(&d, frames, || shoot(&mut desk))?;
                println!("{t:5.2} s at {w}x{h} · median {median:.1} ms, p95 {tail:.1} ms");
            }
            shoot(&mut desk);
            capture.collect(&d, &q, &mut pixels)?;
            let path = format!("{out}/loom-{t:05.2}.png");
            capture.still(&path, &pixels)?;
            let replay = format!("at={t} size={w}x{h} fps={fps} samples={samples}");
            if let Some(view) = options.get("view") {
                println!("{path} · fixed · {replay} view={view}");
            } else {
                let camera = scene.camera;
                let (e, to, fov) = (camera.eye, camera.target, camera.fov_y.to_degrees());
                println!("{path} · scripted · {replay}");
                println!(
                    "  freeze midpoint · view={},{},{},{},{},{},{fov}",
                    e.x, e.y, e.z, to.x, to.y, to.z
                );
            }
        }
        return Ok(());
    }

    let (from, to): (f32, f32) = (
        get("from", "0").parse()?,
        get("to", &SECONDS.to_string()).parse()?,
    );
    let samples: u32 = get("samples", "16").parse()?;
    capture.movie(&out, fps, &get("crf", "16"), None, |sink| {
        let start = Instant::now();
        let frames = ((to - from) * fps).round() as u32;
        for i in 0..frames {
            let t = from + i as f32 / fps;
            // The shuttle crosses whole picks per frame at speed.
            let busy = (11.0..23.7).contains(&t);
            scene.expose(
                &mut desk,
                t,
                fps,
                if busy { samples * 2 } else { samples },
                fixed,
            );
            capture.collect(&d, &q, &mut pixels)?;
            sink.write_all(&pixels)?;
            if i % 120 == 119 {
                eprintln!(
                    "{}/{frames} in {:.0} s",
                    i + 1,
                    start.elapsed().as_secs_f32()
                );
            }
        }
        Ok(())
    })
}
