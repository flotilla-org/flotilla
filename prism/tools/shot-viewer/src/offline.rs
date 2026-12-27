//! Shared still, benchmark and film export for seekable scenes.
use super::{block_on, Desk, Draw};
use prism_world::{Camera, Renderer, RendererOptions};
use std::{collections::HashMap, error::Error, time::Instant};
use wgpu::*;

/// Consume the same scene callback as the native viewer, without a window.
pub fn export(
    name: &str,
    duration: f32,
    renderer_options: RendererOptions,
    setup: impl FnOnce(&Device, &[String]) -> Result<Draw, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut cli = std::env::args().skip(1);
    let out = cli
        .next()
        .ok_or_else(|| format!("{name}-film OUT [key=value]..."))?;
    let args: Vec<_> = cli.collect();
    let options: HashMap<String, String> = args
        .iter()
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
    eprintln!("{:?}", adapter.get_info().name);
    let (d, q) = block_on(adapter.request_device(&Default::default()))?;
    let format = prism_capture::FORMAT;
    let mut renderer = Renderer::with_options(&d, format, renderer_options);
    let mut draw = setup(&d, &args)?;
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
        let frames: usize = get("bench", "0").parse()?;
        for t in times.split(',') {
            let t: f32 = t.parse()?;

            if frames > 0 {
                let [median, tail] = prism_capture::benchmark(&d, frames, || {
                    draw(&mut desk, t, fixed);
                })?;
                println!("{t:5.2} s at {w}x{h} · median {median:.1} ms, p95 {tail:.1} ms");
            }
            let camera = draw(&mut desk, t, fixed);
            capture.collect(&d, &q, &mut pixels)?;
            let path = format!("{out}/{name}-{t:05.2}.png");
            capture.still(&path, &pixels)?;
            let replay = format!("at={t} size={w}x{h} fps={fps}");
            if let Some(view) = options.get("view") {
                println!("{path} · fixed · {replay} view={view}");
            } else {
                let (e, to, fov) = (camera.eye, camera.target, camera.fov_y.to_degrees());
                println!("{path} · scripted · {replay}");
                println!(
                    "  freeze camera · view={},{},{},{},{},{},{fov}",
                    e.x, e.y, e.z, to.x, to.y, to.z
                );
            }
        }
        return Ok(());
    }

    let (from, to): (f32, f32) = (
        get("from", "0").parse()?,
        get("to", &duration.to_string()).parse()?,
    );
    capture.movie(&out, fps, &get("crf", "16"), None, |sink| {
        let start = Instant::now();
        let frames = ((to - from) * fps).round() as u32;
        for i in 0..frames {
            let t = from + i as f32 / fps;
            draw(&mut desk, t, fixed);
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
