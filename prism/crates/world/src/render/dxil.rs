//! Precompiled DXIL for the world passes on DX12 (a trial, #5221).
//!
//! wgpu compiles every pipeline's HLSL with FXC or DXC on each run, which
//! takes seconds per renderer. `examples/dxil.rs` saves the HLSL wgpu
//! generates for each pass and compiles it once with DXC. With `PRISM_DXIL`
//! set to that directory, a DX12 device created with
//! `Features::PASSTHROUGH_SHADERS` loads the DXIL instead. A pass with no
//! file falls back to wgpu's own compilation.
//!
//! The HLSL depends on the pipeline layout, so both modes give every pass
//! the explicit layout of [`super::depth::shared_layout`]. The key covers the
//! WGSL, the entry points, the bindings and the wgpu version, so a changed
//! shader or a wgpu upgrade misses rather than loading stale code.
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::OnceLock;
use wgpu::{Backend, Device, Features, ShaderModule};

#[derive(Debug)]
pub(super) enum Mode {
    Off,
    /// `PRISM_DXIL_CAPTURE` is set: label wgpu's HLSL with pass keys.
    Capture,
    Load(PathBuf),
}

/// One answer per process. Hosts set the variables before the first renderer.
pub(super) fn mode(device: &Device) -> &'static Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    MODE.get_or_init(|| {
        if device.adapter_info().backend != Backend::Dx12 {
            Mode::Off
        } else if std::env::var_os("PRISM_DXIL_CAPTURE").is_some() {
            Mode::Capture
        } else if let Some(dir) = std::env::var_os("PRISM_DXIL") {
            if device.features().contains(Features::PASSTHROUGH_SHADERS) {
                Mode::Load(dir.into())
            } else {
                Mode::Off
            }
        } else {
            Mode::Off
        }
    })
}

/// FNV-1a: stable across Rust releases, unlike the std hasher.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for part in parts {
        for b in part.iter().chain(&[0xff]) {
            h = (h ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
    }
    h
}

pub(super) fn key(sources: &[&str], vs: &str, fs: Option<&str>, bindings: &[u32]) -> String {
    let bindings: Vec<u8> = bindings.iter().flat_map(|b| b.to_le_bytes()).collect();
    let mut parts: Vec<&[u8]> = sources.iter().map(|s| s.as_bytes()).collect();
    parts.extend([
        b"wgpu 31.0.1".as_slice(),
        vs.as_bytes(),
        fs.unwrap_or("").as_bytes(),
        &bindings,
    ]);
    format!("{vs}-{}-{:016x}", fs.unwrap_or("none"), fnv(&parts))
}

thread_local! {
    static CAPTURING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The key of the pass this thread is building, while capturing.
pub fn capture_key() -> Option<String> {
    CAPTURING.with(|k| k.borrow().clone())
}

pub(super) fn capturing<T>(key: &str, f: impl FnOnce() -> T) -> T {
    CAPTURING.with(|k| *k.borrow_mut() = Some(key.to_owned()));
    let out = f();
    CAPTURING.with(|k| *k.borrow_mut() = None);
    out
}

/// The DXIL of one entry point, if it was captured and compiled.
pub(super) fn load(
    device: &Device,
    dir: &std::path::Path,
    key: &str,
    entry: &str,
    stage: &str,
) -> Option<ShaderModule> {
    let dxil = std::fs::read(dir.join(format!("{key}.{entry}.{stage}.dxil"))).ok()?;
    let desc = wgpu::ShaderModuleDescriptorPassthrough {
        label: Some(entry),
        entry_points: vec![wgpu::PassthroughShaderEntryPoint {
            name: entry.into(),
            workgroup_size: (0, 0, 0),
        }]
        .into(),
        dxil: Some(dxil.into()),
        ..Default::default()
    };
    // SAFETY: the DXIL was compiled by DXC from the HLSL wgpu generated for
    // this WGSL, entry and layout (the key), so it matches the root signature.
    Some(unsafe { device.create_shader_module_passthrough(desc) })
}
