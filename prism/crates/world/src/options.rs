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

#[derive(Default, Clone, Copy, Debug)]
pub struct RendererOptions {
    /// Compile optional single-group passes on demand or via warmup tickets.
    pub defer_effects: bool,
    pub depth: crate::DepthPolicy,
    pub geometry: GeometryPolicy,
    pub livery: Livery,
    pub grade: Grade,
    pub raw_splats: bool,
    pub contour: bool,
    pub water_filter: bool,
    pub cel: bool,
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
    /// Record CPU construction times for modules and passes.
    pub trace: bool,
}
