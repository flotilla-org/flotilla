//! Explicit per-renderer policy. Separate renderers may share one device
//! without inheriting each other's host settings or diagnostics.
use crate::{Grade, Livery};

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum GeometryPolicy {
    #[default]
    Full,
    Shared,
    Adaptive,
    Coalesced,
    Both,
    ExactBoth,
    Exact,
    Reflection,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MeterScope {
    All,
    Primary,
    World,
    Reflection,
    Gravel,
}

/// Linear RGB radiance for the stock material, including the rigid surface.
/// Host layers read the same values from the lens block in lens.slang.
/// Ground and sky are the endpoints of the ambient gradient. The rim is
/// the extra reflected lobe. Sky backgrounds, water, equipment and authored
/// light sources use their own colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightColors {
    pub direct: [f32; 3],
    pub ground: [f32; 3],
    pub sky: [f32; 3],
    pub rim: [f32; 3],
}

impl Default for LightColors {
    fn default() -> Self {
        Self {
            direct: [2.3, 1.32, 0.75],
            ground: [0.105, 0.065, 0.14],
            sky: [0.5, 0.62, 0.9],
            rim: [0.16, 0.75, 1.3],
        }
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct RendererOptions {
    /// Compile optional single-group passes on demand or via warmup tickets.
    pub defer_effects: bool,
    pub depth: crate::DepthPolicy,
    pub geometry: GeometryPolicy,
    pub livery: Livery,
    pub grade: Grade,
    pub light_colors: LightColors,
    /// Side length of both sun maps. Defaults to 2048, bounded by the device.
    pub shadow_size: Option<u32>,
    pub raw_splats: bool,
    pub contour: bool,
    pub water_filter: bool,
    pub cel: bool,
    /// Triangular noise of one output LSB in develop. Off keeps stock pixels.
    pub dither: bool,
    /// A host layer resolves its own halo. Develop skips the stock glow,
    /// whose 5x5 taps two texels apart turn point lights into dot grids.
    pub host_halo: bool,
    pub trace_depth: bool,
    pub trace_geometry: bool,
    /// Reuse the model's vertex buffer across passes only if the host
    /// confines every clone of each geometry to a single wgpu device.
    /// By default each renderer retains its own upload.
    pub single_device_models: bool,
    pub trace_budget: bool,
    /// Measure only, leaving the render scale unchanged.
    pub meter_only: Option<MeterScope>,
    /// Skip complete matching blocks when updating changing indices.
    pub partial_indices: bool,
    /// None keeps the stock 512 Ki-index limit. Zero disables retention.
    pub topology_limit: Option<usize>,
}

/// Construction choices are independent of the retained render policy.
#[derive(Default, Clone, Copy, Debug)]
pub struct RendererStartup {
    pub options: RendererOptions,
    /// Build independent output passes on one additional native thread.
    pub parallel: bool,
    /// Record CPU times for modules, passes and deferred compilation or waits.
    pub trace: bool,
}
