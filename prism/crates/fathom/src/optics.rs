//! Adapt the dive director’s settings to Prism’s HDR resolve.
use crate::Shared;
use prism_world::{HdrOptics, Layer, LayerEncoder, Lens};
use wgpu::{Device, TextureView};

pub struct Optics(HdrOptics);

impl Optics {
    pub fn new(d: &Device, shared: &Shared) -> Self {
        Self(HdrOptics::new(d, &shared.optics))
    }
}

impl Layer for Optics {
    fn resolves(&self) -> bool {
        self.0.resolves()
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        self.0.resolve(lens, e, source, target);
    }
}
