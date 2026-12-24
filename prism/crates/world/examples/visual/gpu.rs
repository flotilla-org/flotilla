//! The adapter, device and saved views shared by the examples.
#![allow(dead_code)] // Each example includes this file and uses part of it.
#[path = "../../src/support.rs"]
mod support;
pub use support::block_on;

pub type Check<T> = Result<T, Box<dyn std::error::Error>>;

/// The adapter in one line, so that a result says which card and driver made it.
pub fn describe(info: &wgpu::AdapterInfo) -> String {
    let wgpu::AdapterInfo {
        name,
        backend,
        device_type,
        driver,
        driver_info,
        ..
    } = info;
    format!("{name} ({device_type:?}, {backend:?}, driver {driver:?} {driver_info:?})")
}

/// The machine's fastest adapter, or the first whose name contains
/// `WGPU_ADAPTER_NAME`. `WGPU_BACKEND` limits the backends looked at, so that
/// one card offered by both Vulkan and DX12 can be drawn by either. Having
/// none is an error, never a skip.
pub fn adapter() -> Check<wgpu::Adapter> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = if let Ok(wanted) = std::env::var("WGPU_ADAPTER_NAME") {
        let backends = wgpu::Backends::all().with_env();
        let mut found = block_on(instance.enumerate_adapters(backends));
        let names: Vec<_> = found.iter().map(|a| a.get_info().name).collect();
        let index = names
            .iter()
            .position(|name| name.to_lowercase().contains(&wanted.to_lowercase()))
            .ok_or_else(|| {
                format!("no graphics adapter matches WGPU_ADAPTER_NAME={wanted:?}, found {names:?}")
            })?;
        found.swap_remove(index)
    } else {
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| {
            format!(
                "no graphics adapter found, so nothing was drawn or checked. On Linux install \
                 a Vulkan driver, such as Mesa's lavapipe (mesa-vulkan-drivers): {e}"
            )
        })?
    };
    eprintln!("adapter: {}", describe(&adapter.get_info()));
    Ok(adapter)
}

/// A device on [`adapter`] with the default features and limits.
pub fn open() -> Check<(wgpu::Device, wgpu::Queue)> {
    device(&adapter()?)
}

/// A device on `adapter` with the default limits, and passthrough shaders
/// where it has them, so precompiled DX12 shaders load (src/render/dxil.rs).
pub fn device(adapter: &wgpu::Adapter) -> Check<(wgpu::Device, wgpu::Queue)> {
    let required_features = adapter.features() & wgpu::Features::PASSTHROUGH_SHADERS;
    Ok(block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features,
        ..Default::default()
    }))?)
}

/// Receives each finished view: a name, its size and its RGBA8 pixels.
pub type Save<'a> = &'a mut dyn FnMut(&str, [u32; 2], &[u8]) -> Check<()>;

/// Write every view to `out` as `name.rgba`.
pub fn raw(out: std::path::PathBuf) -> impl FnMut(&str, [u32; 2], &[u8]) -> Check<()> {
    move |name, _, pixels| Ok(std::fs::write(out.join(format!("{name}.rgba")), pixels)?)
}
