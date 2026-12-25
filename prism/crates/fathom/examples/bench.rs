//! Measure the dive on this machine: `bench [size=1920x1080] [fish=120000] [school=60] [at=21] [budget=HZ]`.
//!
//! Frame times cover encoding, submission and GPU completion of one frame at
//! a time, so they are upper bounds on a pipelined display loop. With
//! `--features pass-timing` it adds GPU medians per pass. Those passes can
//! overlap on a tile-based GPU and don't add up to the frame.
use prism_fathom::{block_on, Fathom};
use prism_world::Renderer;
use std::{collections::HashMap, error::Error, time::Instant};
use wgpu::*;

const MOMENTS: [(&str, f64); 8] = [
    ("waterline", 5.),
    ("approach", 14.),
    ("inside the ball", 21.),
    ("strike from below", 31.),
    ("sleeping whales", 46.),
    ("medusae", 62.),
    ("coil, skimming", 84.),
    ("coil, above", 95.),
];

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() -> Result<(), Box<dyn Error>> {
    let options: HashMap<String, String> = std::env::args()
        .skip(1)
        .filter_map(|a| a.split_once('=').map(|(k, v)| (k.into(), v.into())))
        .collect();
    let size = options.get("size").map_or("1920x1080", |s| s);
    let (w, h) = size.split_once('x').ok_or("size=WxH")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    let fish: u32 = options.get("fish").map_or("120000", |s| s).parse()?;
    let rate = options
        .get("school")
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or_default();
    let at = options.get("at").map(|n| n.parse::<f64>()).transpose()?;
    if at.is_some_and(|t| !MOMENTS.iter().any(|(_, m)| *m == t)) {
        return Err("at must name a benchmark time in seconds".into());
    }
    let adapter = block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let budget = options
        .get("budget")
        .map(|s| s.parse::<u32>())
        .transpose()?;
    if budget.is_some() && cfg!(feature = "pass-timing") {
        return Err("run budget and pass-timing separately, both own pass timestamps".into());
    }
    let clock = if cfg!(feature = "pass-timing") || budget.is_some() {
        Features::TIMESTAMP_QUERY
    } else {
        Features::empty()
    };
    let (d, q) = block_on(adapter.request_device(&DeviceDescriptor {
        required_features: clock,
        required_limits: Fathom::limits(),
        ..Default::default()
    }))?;
    let format = TextureFormat::Bgra8UnormSrgb;
    let start = Instant::now();
    let mut renderer = Renderer::with_options(&d, format, Fathom::options());
    if budget.is_some() && !renderer.set_budget(&d, &q, budget) {
        return Err("budget needs 15..=240 Hz and GPU timestamps".into());
    }
    let built = start.elapsed();
    let mut scene = Fathom::with_school(&d, &q, fish, rate);
    scene.whale_pixels = options.get("whale_pixels").map(|n| n.parse()).transpose()?;
    scene.medium.set_sample_lighting(
        &d,
        options
            .get("samples")
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or_default(),
    );
    println!(
        "{} {w}x{h}, {fish} fish. Renderer {:.0} ms, scene {:.0} ms",
        adapter.get_info().name,
        built.as_secs_f64() * 1e3,
        (start.elapsed() - built).as_secs_f64() * 1e3
    );
    let view = d
        .create_texture(&TextureDescriptor {
            label: Some("Bench"),
            size: Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());
    println!("moment,median ms,p95 ms,cpu ms,step ms");
    for (name, t) in MOMENTS {
        if at.is_some_and(|want| want != t) {
            continue;
        }
        scene.advance(&d, &q, t as f32);
        d.poll(PollType::wait_indefinitely())?;
        let (mut frames, mut cpu, mut steps) = (Vec::new(), Vec::new(), Vec::new());
        #[cfg(feature = "pass-timing")]
        let mut passes: Vec<(&str, Vec<f64>)> = Vec::new();
        let mut steps_by_scale: Vec<(u32, u32)> = Vec::new();
        let mut last = 0;
        let mut school_total = std::time::Duration::ZERO;
        for i in 1..=110 {
            // The school steps first and alone, so both parts can be timed.
            let start = Instant::now();
            scene.advance(&d, &q, (t + i as f64 / 60.) as f32);
            let posed = start.elapsed();
            d.poll(PollType::wait_indefinitely())?;
            let stepped = start.elapsed();
            #[cfg(feature = "pass-timing")]
            {
                renderer
                    .timing
                    .get_or_insert_with(|| prism_world::timing::Timing::new(&d));
            }
            let start = Instant::now();
            let mut e = d.create_command_encoder(&Default::default());
            scene.compose(&mut renderer, &d, &q, &mut e, &view, [w, h]);
            q.submit([e.finish()]);
            let recorded = start.elapsed();
            // This harness waits for the school separately. Only count the
            // remaining wait after CPU preparation, never overlapping work.
            renderer.set_external_work(stepped - posed);
            d.poll(PollType::wait_indefinitely())?;
            let done = start.elapsed();
            #[cfg(feature = "pass-timing")]
            let measured = renderer.timing.as_mut().unwrap().measure(&d, &q)?;
            // Let clocks and caches settle after the jump.
            if i <= 20 {
                continue;
            }
            if let Some((id, _, scale)) = renderer.budget_reading() {
                if id != last {
                    match steps_by_scale.last_mut() {
                        Some((previous, count)) if *previous == scale => *count += 1,
                        _ => steps_by_scale.push((scale, 1)),
                    }
                    last = id;
                }
            }
            school_total += stepped;
            frames.push(done.as_secs_f64() * 1e3);
            cpu.push((posed + recorded).as_secs_f64() * 1e3);
            steps.push(stepped.as_secs_f64() * 1e3);
            #[cfg(feature = "pass-timing")]
            {
                let mut sums: Vec<(&str, f64)> = Vec::new();
                for (label, us) in measured {
                    match sums.iter_mut().find(|s| s.0 == label) {
                        Some(s) => s.1 += us,
                        None => sums.push((label, us)),
                    }
                }
                for (label, us) in sums {
                    match passes.iter_mut().find(|p| p.0 == label) {
                        Some(p) => p.1.push(us),
                        None => passes.push((label, vec![us])),
                    }
                }
            }
        }
        eprintln!(
            "{name} school {rate:?} average advance + fence {:.4} ms/redraw",
            school_total.as_secs_f64() * 1e3 / frames.len() as f64
        );
        let median = percentile(&mut frames, 0.5);
        println!(
            "{name},{:.2},{:.2},{:.2},{:.2}",
            median,
            percentile(&mut frames, 0.95),
            percentile(&mut cpu, 0.5),
            percentile(&mut steps, 0.5)
        );
        if budget.is_some() {
            eprintln!("{name} runs (requested eighths, samples) {steps_by_scale:?}");
            if steps_by_scale.is_empty() {
                return Err("no GPU budget measurements".into());
            }
        }
        #[cfg(feature = "pass-timing")]
        for (label, mut v) in passes {
            v.retain(|x| x.is_finite());
            if !v.is_empty() {
                println!(
                    "  {label},group_ms={:.2},frame_ms={median:.2}",
                    percentile(&mut v, 0.5) / 1e3
                );
            }
        }
    }
    Ok(())
}
