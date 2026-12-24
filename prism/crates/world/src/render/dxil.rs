//! Precompiled DXIL for the world passes on DX12 (#5221).
//!
//! wgpu compiles every pipeline's HLSL with DXC (or FXC) on each run, which
//! takes seconds per renderer. The build compiles it once instead:
//! `//prism:dxil` runs `examples/dxil.rs`, which saves the HLSL wgpu
//! generates for each pass and compiles it with DXC into a directory with a
//! `manifest.txt`. A host ships that directory as `prism-dxil` beside its
//! executable; `PRISM_DXIL` names another. On a DX12 device created with
//! `Features::PASSTHROUGH_SHADERS`, each pass loads its DXIL.
//!
//! A pass whose DXIL is missing, or whose pipeline the device refuses (an
//! adapter without shader model 6.0, or a stale file), is compiled by wgpu as
//! before. With `PRISM_DXIL_STRICT` set, either panics instead: CI draws the
//! visual check that way, so a set that does not match the build fails it.
//!
//! The HLSL depends on the pipeline layout, so both modes give every pass
//! the explicit layout of [`super::depth::shared_layout`]. The key covers the
//! WGSL, the entry points, the bindings and the wgpu version, so a changed
//! shader or a wgpu upgrade misses rather than loading stale code.
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use wgpu::{Backend, Device, Features, ShaderModule};

/// The manifest's first line: the set is for this wgpu's HLSL.
pub const MANIFEST_VERSION: &str = "prism-dxil 1, wgpu 31.0.1";

#[derive(Debug)]
pub(super) struct Set {
    dir: PathBuf,
    files: HashSet<String>,
    strict: bool,
}

#[derive(Debug)]
pub(super) enum Mode {
    Off,
    /// `PRISM_DXIL_CAPTURE` is set: label wgpu's HLSL with pass keys.
    Capture,
    Load(Set),
}

static LOADED: AtomicUsize = AtomicUsize::new(0);
static COMPILED: AtomicUsize = AtomicUsize::new(0);

/// How many passes loaded precompiled DXIL, and how many wgpu compiled
/// because theirs was missing or refused, in this process so far.
pub fn status() -> (usize, usize) {
    (
        LOADED.load(Ordering::Relaxed),
        COMPILED.load(Ordering::Relaxed),
    )
}

fn strict() -> bool {
    std::env::var_os("PRISM_DXIL_STRICT").is_some()
}

/// `PRISM_DXIL`, or `prism-dxil` beside the executable.
fn directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PRISM_DXIL") {
        return Some(dir.into());
    }
    let beside = std::env::current_exe().ok()?.parent()?.join("prism-dxil");
    beside.is_dir().then_some(beside)
}

fn read_set(dir: &Path) -> Result<Set, String> {
    let manifest = std::fs::read_to_string(dir.join("manifest.txt"))
        .map_err(|e| format!("{}: {e}", dir.join("manifest.txt").display()))?;
    let mut lines = manifest.lines();
    let version = lines.next().unwrap_or("");
    if version != MANIFEST_VERSION {
        return Err(format!(
            "{} is for {version:?}, not {MANIFEST_VERSION:?}",
            dir.display()
        ));
    }
    Ok(Set {
        dir: dir.to_owned(),
        files: lines.map(str::to_owned).collect(),
        strict: strict(),
    })
}

/// One answer per process. Hosts set the variables before the first renderer.
pub(super) fn mode(device: &Device) -> &'static Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    MODE.get_or_init(|| {
        if device.adapter_info().backend != Backend::Dx12 {
            return Mode::Off;
        }
        if std::env::var_os("PRISM_DXIL_CAPTURE").is_some() {
            return Mode::Capture;
        }
        let Some(dir) = directory() else {
            assert!(
                !strict(),
                "PRISM_DXIL_STRICT: no precompiled DXIL (set PRISM_DXIL)"
            );
            return Mode::Off;
        };
        if !device.features().contains(Features::PASSTHROUGH_SHADERS) {
            assert!(
                !strict(),
                "PRISM_DXIL_STRICT: the device lacks Features::PASSTHROUGH_SHADERS"
            );
            return Mode::Off;
        }
        match read_set(&dir) {
            Ok(set) => Mode::Load(set),
            Err(e) => {
                assert!(!strict(), "PRISM_DXIL_STRICT: {e}");
                Mode::Off
            }
        }
    })
}

impl Set {
    /// The DXIL of one entry point, if the set has it.
    pub(super) fn load(
        &self,
        device: &Device,
        key: &str,
        entry: &str,
        stage: &str,
    ) -> Option<ShaderModule> {
        let name = format!("{key}.{entry}.{stage}.dxil");
        if !self.files.contains(&name) {
            return None;
        }
        let dxil = std::fs::read(self.dir.join(&name)).ok()?;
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
        // SAFETY: the DXIL was compiled by DXC from the HLSL wgpu generated
        // for this WGSL, entry and layout (the key), so it matches the root
        // signature; a pipeline the device refuses falls back (`refused`).
        Some(unsafe { device.create_shader_module_passthrough(desc) })
    }

    pub(super) fn loaded(&self) {
        LOADED.fetch_add(1, Ordering::Relaxed);
    }

    /// wgpu compiles this pass: its DXIL is missing or was refused.
    pub(super) fn compiled(&self, key: &str, why: &str) {
        assert!(!self.strict, "PRISM_DXIL_STRICT: {key}: {why}");
        COMPILED.fetch_add(1, Ordering::Relaxed);
    }
}

/// An error scope's result. Native wgpu resolves `pop()` at once; poll until
/// it does rather than pull in an executor.
pub(super) fn popped(scope: wgpu::ErrorScopeGuard) -> Option<wgpu::Error> {
    let mut future = std::pin::pin!(scope.pop());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(out) = std::future::Future::poll(future.as_mut(), &mut cx) {
            return out;
        }
        std::thread::yield_now();
    }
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
        MANIFEST_VERSION.as_bytes(),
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
