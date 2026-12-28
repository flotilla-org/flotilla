//! Render the dive offline through ffmpeg (set FFMPEG if it isn't on PATH).
//!
//! fathom-film OUT.mp4 [size=1920x1080] [fps=60] [from=0] [to=100] [fish=120000] [school=60] [crf=16] [audio=FILE]
//! fathom-film OUT_DIR at=3,12.5,24 [size=...]            stills as PNG
//! Use depth=reverse to try reversed perspective, or depth=forward (default).
//! Add view=EYE_X,Y,Z,TARGET_X,Y,Z,DEGREES to replace the scripted lens.
use prism_fathom::{Fathom, SECONDS};
use prism_world::{DepthPolicy, Renderer};
use std::{collections::HashMap, error::Error, io::Write, time::Instant};
use wgpu::*;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let out = args.next().ok_or("fathom-film OUT [key=value]...")?;
    let options: HashMap<String, String> = args
        .filter_map(|a| a.split_once('=').map(|(k, v)| (k.into(), v.into())))
        .collect();
    let get = |k: &str, default: &str| options.get(k).cloned().unwrap_or_else(|| default.into());
    let size = get("size", "1920x1080");
    let (w, h) = size.split_once('x').ok_or("size=WxH")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    let (fps, from, to): (f64, f64, f64) = (
        get("fps", "60").parse()?,
        get("from", "0").parse()?,
        get("to", &SECONDS.to_string()).parse()?,
    );

    let instance = Instance::default();
    let adapter = prism_fathom::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let drawn_by = adapter.get_info();
    eprintln!("adapter: {} ({:?})", drawn_by.name, drawn_by.backend);
    let (d, q) = prism_fathom::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: Fathom::limits(),
        ..Default::default()
    }))?;
    let format = prism_capture::FORMAT;
    let mut render = Fathom::options();
    render.depth = match get("depth", "forward").as_str() {
        "forward" => DepthPolicy::Forward,
        "reverse" => DepthPolicy::All,
        _ => return Err("depth must be forward or reverse".into()),
    };
    let mut renderer = Renderer::with_options(&d, format, render);
    let mut scene = Fathom::with_school_depth(
        &d,
        &q,
        get("fish", "120000").parse()?,
        get("school", "60").parse()?,
        render.depth,
    );
    match get("shafts", "reference").as_str() {
        "reference" => (),
        "paired" => scene.medium.set_paired_shadows(&d, true),
        _ => return Err("shafts must be reference or paired".into()),
    }
    scene.whale_pixels = options.get("whale_pixels").map(|n| n.parse()).transpose()?;
    scene.medium.set_sample_lighting(
        &d,
        options
            .get("samples")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or_default(),
    );
    let capture = prism_capture::Capture::new(&d, w, h);
    let view = capture.view();
    let free: Option<Vec<f32>> = options
        .get("view")
        .map(|v| v.split(',').map(str::parse).collect())
        .transpose()?;
    let mut frame = |t: f64, sink: &mut dyn Write| -> Result<(), Box<dyn Error>> {
        scene.advance(&d, &q, t as f32);
        if let Some([ex, ey, ez, tx, ty, tz, fov]) = free.as_deref() {
            scene.camera = prism_world::Camera {
                eye: [*ex, *ey, *ez].into(),
                target: [*tx, *ty, *tz].into(),
                fov_y: fov.to_radians(),
            };
        }
        let mut e = d.create_command_encoder(&Default::default());
        scene.compose(&mut renderer, &d, &q, &mut e, &view, [w, h]);
        capture.write(&d, &q, e, sink)
    };
    if let Some(times) = options.get("at") {
        std::fs::create_dir_all(&out)?;
        for t in times.split(',') {
            let t: f64 = t.parse()?;
            capture.pipe_still(&format!("{out}/fathom-{t:06.2}.png"), |sink| frame(t, sink))?;
        }
        return Ok(());
    }
    let audio = options.get("audio").map(|file| (file.as_str(), from));
    capture.movie(&out, fps, &get("crf", "16"), audio, |sink| {
        let start = Instant::now();
        let frames = ((to - from) * fps).round() as u64;
        for i in 0..frames {
            frame(from + i as f64 / fps, sink)?;
            if i % 300 == 299 {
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
