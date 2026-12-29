//! Precompile Prism's world passes for DX12 (see src/render/dxil.rs).
//!
//!     cargo run --release -p prism-world --features performance --example dxil -- <directory>
//!
//! Builds the renderers on DX12 with wgpu's debug log on, takes the HLSL
//! wgpu generates for each pass, and compiles it with DXC (`DXC`, else the
//! newest Windows SDK's, else `dxc` on PATH) into `<key>.<entry>.<stage>.dxil`,
//! with a `manifest.txt` naming them. `//prism:dxil` runs it at build time; a
//! host ships the directory as `prism-dxil` beside its executable.
//!
//! The HLSL does not depend on the adapter (WARP and an AMD card gave the
//! same bytes for every pass), so any DX12 adapter, WARP included, will do.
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
        // A Buck genrule names its output in OUT.
        .or_else(|| std::env::var("OUT").ok())
        .ok_or("usage: dxil <directory>")?
        .into();
    std::fs::create_dir_all(&out)?;
    // SAFETY: single-threaded, before any renderer or thread exists.
    unsafe { std::env::set_var("PRISM_DXIL_CAPTURE", "1") };
    let capture: &'static Capture = Box::leak(Box::new(Capture(Default::default())));
    log::set_logger(capture).map_err(|e| e.to_string())?;
    log::set_max_level(log::LevelFilter::Debug);

    // SAFETY: still single-threaded.
    unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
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
    let dxc = dxc();
    let mut manifest = vec![prism_world::DXIL_MANIFEST_VERSION.to_owned()];
    for (name, source) in &saved.files {
        let (_, entry_stage) = name.split_once('.').unwrap();
        let (entry, stage) = entry_stage.split_once('.').unwrap();
        let profile = match stage {
            "Vertex" => "vs_6_0",
            "Fragment" => "ps_6_0",
            "Compute" => "cs_6_0",
            other => return Err(format!("{name}: no profile for {other}").into()),
        };
        let hlsl = std::env::temp_dir().join(format!("prism-{}-{name}.hlsl", std::process::id()));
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
            .status()
            .map_err(|e| format!("{}: {e}", dxc.display()))?;
        std::fs::remove_file(&hlsl)?;
        if !status.success() {
            return Err(format!("{} failed on {name}", dxc.display()).into());
        }
        manifest.push(format!("{name}.dxil"));
    }
    manifest.push(String::new());
    std::fs::write(out.join("manifest.txt"), manifest.join("\n"))?;
    println!(
        "{} entry points compiled into {}",
        saved.files.len(),
        out.display()
    );
    Ok(())
}

/// `DXC`, else the newest Windows SDK's dxc.exe, else `dxc` on PATH.
fn dxc() -> PathBuf {
    if let Some(dxc) = std::env::var_os("DXC") {
        return dxc.into();
    }
    let kits = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\Program Files (x86)".into())
        .join(r"Windows Kits\10\bin");
    let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(&kits)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse)
                .collect::<Result<Vec<u32>, _>>()
                .ok()?;
            let dxc = entry.path().join(r"x64\dxc.exe");
            dxc.is_file().then_some((version, dxc))
        })
        .collect();
    found.sort();
    found.pop().map_or_else(|| "dxc".into(), |(_, dxc)| dxc)
}
