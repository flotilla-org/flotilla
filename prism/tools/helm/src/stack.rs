//! Host policy for independently authored layers. No implied shader ordering.
use super::dawn;
use prism_world::{HdrOptics, HdrSettings, Layer};

#[derive(Debug, PartialEq)]
pub enum Conflict {
    MultipleSkies,
    AfterDisplay,
    MissingResolve,
}

pub fn validate(layers: &[&mut dyn Layer]) -> Result<(), Conflict> {
    let mut sky = false;
    let mut finished = false;
    for layer in layers {
        if layer.fills_sky() && std::mem::replace(&mut sky, true) {
            return Err(Conflict::MultipleSkies);
        }
        if layer.resolves() {
            if finished {
                return Err(Conflict::AfterDisplay);
            }
            finished = layer.display_linear_output();
        } else if layer.display_linear_output() {
            return Err(Conflict::MissingResolve);
        }
    }
    Ok(())
}

pub struct Optics {
    pub layer: HdrOptics,
    settings: HdrSettings,
}

impl Optics {
    pub fn new(device: &wgpu::Device) -> Self {
        let settings = HdrSettings::new(device);
        let layer = HdrOptics::new(device, &settings);
        Self { layer, settings }
    }
    pub fn update(&self, queue: &wgpu::Queue, exposure: f32, bloom: f32) {
        self.settings
            .update(queue, 0.45 + 1.2 * exposure, 0.18 * bloom, 0.15);
    }
}

pub fn check_conflicts(
    device: &wgpu::Device,
    primary_sky: &mut dawn::Dawn,
    primary_film: &mut dawn::Film,
) {
    let (mut sky, mut film) = dawn::layers(device);
    assert_eq!(
        validate(&[primary_sky, &mut sky]),
        Err(Conflict::MultipleSkies)
    );
    assert_eq!(
        validate(&[primary_film, &mut film]),
        Err(Conflict::AfterDisplay)
    );
    let mut optics = Optics::new(device);
    assert_eq!(
        validate(&[primary_film, &mut optics.layer]),
        Err(Conflict::AfterDisplay)
    );
}
