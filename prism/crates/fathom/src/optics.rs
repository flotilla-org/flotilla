//! Adapt the dive director’s settings to Prism’s HDR resolve.
use crate::Shared;
use prism_world::{HdrOptics, Layer, Resolve};
use wgpu::Device;

pub struct Optics(HdrOptics);

impl Optics {
    pub fn new(d: &Device, shared: &Shared) -> Self {
        Self(HdrOptics::new(d, &shared.optics))
    }
}

impl Layer for Optics {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        self.0.resolver()
    }
}
