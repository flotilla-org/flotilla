//! Precompile Prism's world passes for DX12 (a trial, see src/render/dxil.rs).
//!
//!     WGPU_BACKEND=dx12 cargo run --release -p prism-world --features performance --example dxil -- <directory>
//!
//! Builds the renderers with wgpu's debug log on, saves the HLSL wgpu
//! generates for each pass as `<key>.<entry>.<stage>.hlsl`, and compiles it
//! with `dxc` (or `DXC`) to `.dxil` beside it. Run the renderer with
//! `PRISM_DXIL=<directory>` on a device with `PASSTHROUGH_SHADERS` to load it.
#[path = "visual/gpu.rs"]
mod gpu;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Files by name, and the names that two different HLSL texts claimed.
#[derive(Default)]
struct Saved {
    files: BTreeMap<String, String>,
    conflicts: Vec<String>,
}

struct Capture(Mutex<Saved>);

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target().starts_with("wgpu_hal")
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        // wgpu-hal 31, dx12/device.rs: "Naga generated shader for {entry:?} at {stage:?}:\n{source}"
        let Some(rest) = message.strip_prefix("Naga generated shader for \"") else {
            return;
        };
        let Some((entry, rest)) = rest.split_once("\" at ") else {
            return;
        };
        let Some((stage, source)) = rest.split_once(":\n") else {
            return;
        };
        let Some(key) = prism_world::dxil_capture_key() else {
            return;
        };
        let name = format!("{key}.{entry}.{stage}");
        let mut saved = self.0.lock().unwrap();
        match saved.files.get(&name) {
            Some(previous) if previous != source => saved.conflicts.push(name),
            Some(_) => {}
            None => {
                saved.files.insert(name, source.to_owned());
            }
        }
    }

    fn flush(&self) {}
}

fn main() -> gpu::Check<()> {
    let out: PathBuf = std::env::args()
        .nth(1)
        .ok_or("usage: dxil <directory>")?
        .into();
    std::fs::create_dir_all(&out)?;
    // SAFETY: single-threaded, before any renderer or thread exists.
    unsafe { std::env::set_var("PRISM_DXIL_CAPTURE", "1") };
    let capture: &'static Capture = Box::leak(Box::new(Capture(Default::default())));
    log::set_logger(capture).map_err(|e| e.to_string())?;
    log::set_max_level(log::LevelFilter::Debug);

    let (device, _queue) = gpu::open()?;
    let backend = device.adapter_info().backend;
    if backend != wgpu::Backend::Dx12 {
        return Err(format!("drew with {backend:?}; set WGPU_BACKEND=dx12").into());
    }
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let startup = || prism_world::RendererStartup {
        options: prism_world::RendererOptions {
            defer_effects: false,
            ..Default::default()
        },
        ..Default::default()
    };
    drop(startup().build(&device, format));
    drop(startup().build_with_rigid_surface(&device, format));
    log::set_max_level(log::LevelFilter::Off);

    let saved = capture.0.lock().unwrap();
    if !saved.conflicts.is_empty() {
        return Err(format!("one key, two HLSL texts: {:?}", saved.conflicts).into());
    }
    let dxc = std::env::var("DXC").unwrap_or_else(|_| "dxc".into());
    for (name, source) in &saved.files {
        let (_, entry_stage) = name.split_once('.').unwrap();
        let (entry, stage) = entry_stage.split_once('.').unwrap();
        let profile = match stage {
            "Vertex" => "vs_6_0",
            "Fragment" => "ps_6_0",
            "Compute" => "cs_6_0",
            other => return Err(format!("{name}: no profile for {other}").into()),
        };
        let hlsl = out.join(format!("{name}.hlsl"));
        std::fs::write(&hlsl, source)?;
        // The arguments wgpu-hal passes to DXC (dx12/shader_compilation.rs).
        let status = std::process::Command::new(&dxc)
            .args([
                "-E",
                entry,
                "-T",
                profile,
                "-HV",
                "2018",
                "-no-warnings",
                "-Ges",
                "-Fo",
            ])
            .arg(out.join(format!("{name}.dxil")))
            .arg(&hlsl)
            .status()?;
        if !status.success() {
            return Err(format!("{dxc} failed on {name}").into());
        }
    }
    println!(
        "{} entry points compiled into {}",
        saved.files.len(),
        out.display()
    );
    Ok(())
}
