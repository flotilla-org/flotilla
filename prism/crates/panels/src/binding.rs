//! Host-specific bindings and immutable observations. See ../README.md.
use super::{Layout, Part, LIMIT};
use std::sync::Arc;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Reading {
    pub position: Option<f32>,
    pub light: Option<f32>,
}

impl Reading {
    /// Deliberate coupling for displays whose motion also drives a meter.
    pub fn linked(value: Option<f32>) -> Self {
        Self {
            position: value,
            light: value,
        }
    }
    fn normalized(self) -> Self {
        let normal = |v: Option<f32>| v.filter(|x| x.is_finite()).map(|x| x.clamp(0., 1.));
        Self {
            position: normal(self.position),
            light: normal(self.light),
        }
    }
}

/// Resolve once per layout or host mapping change, before publishing the candidate.
pub struct Binding<K> {
    layout: Arc<Layout>,
    ports: Box<[K]>,
}

impl<K> Binding<K> {
    pub fn new(
        layout: Arc<Layout>,
        mut resolve: impl FnMut(&str, Part) -> Option<K>,
    ) -> Result<Self, String> {
        let ports = layout
            .0
            .controls
            .iter()
            .map(|c| {
                resolve(&c.id, c.part)
                    .ok_or_else(|| format!("unsupported {:?} binding for {}", c.part, c.id))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { layout, ports })
    }
    /// Read on the producer's tick. A view can retain this frame across replacement.
    pub fn sample(&self, mut read: impl FnMut(&K) -> Reading) -> Frame {
        let mut values = [Reading::default(); LIMIT];
        for (port, value) in self.ports.iter().zip(&mut values) {
            *value = read(port).normalized();
        }
        Frame {
            layout: Arc::clone(&self.layout),
            values,
        }
    }
}

#[derive(Clone)]
pub struct Frame {
    pub(super) layout: Arc<Layout>,
    pub(super) values: [Reading; LIMIT],
}
/// A named control resolved against one immutable layout. The host chooses
/// the occurrence. Rebind when replacing or projecting the layout.
pub struct Anchor {
    layout: Arc<Layout>,
    index: usize,
}

impl Anchor {
    /// Panel-local millimetres, +Y up. A missing observation or stale
    /// layout has no location. A lit control alone is not motion evidence.
    pub fn cap_mm(&self, frame: &Frame) -> Option<[f32; 3]> {
        if !Arc::ptr_eq(&self.layout, &frame.layout) {
            return None;
        }
        let position = frame.values[self.index].position?;
        Some(self.layout.0.controls[self.index].cap_mm(position))
    }
}

impl Frame {
    /// Resolve the local name once when attaching an observer.
    pub fn anchor(&self, id: &str) -> Option<Anchor> {
        let index = self.layout.ids().position(|candidate| candidate == id)?;
        Some(Anchor {
            layout: Arc::clone(&self.layout),
            index,
        })
    }

    /// Derive feedback from a captured tick without polling or changing pose.
    /// The host supplies the rule and owns any state it uses. Unknowns stay unknown.
    pub fn map_lights(&self, mut map: impl FnMut(&str, Part, f32) -> f32) -> Self {
        let mut derived = self.clone();
        for (control, value) in self.layout.0.controls.iter().zip(&mut derived.values) {
            if let Some(light) = value.light {
                value.light = Some(map(&control.id, control.part, light));
                *value = value.normalized();
            }
        }
        derived
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    pub fn readings(&self) -> &[Reading] {
        &self.values[..self.layout.0.controls.len()]
    }
}

/// An alternate view of one source layout. The host chooses the occurrence.
pub struct Projection {
    source: Arc<Layout>,
    view: Binding<usize>,
}

impl Frame {
    /// Resolve a subset or permutation once, before publishing a new appearance.
    /// A renamed or retyped control requires an explicit host binding.
    pub fn projection(&self, layout: Arc<Layout>) -> Result<Projection, String> {
        let controls = &self.layout.0.controls;
        let view = Binding::new(layout, |id, part| {
            controls.iter().position(|c| c.id == id && c.part == part)
        })?;
        Ok(Projection {
            source: Arc::clone(&self.layout),
            view,
        })
    }
}

impl Projection {
    /// Reuse the sampled tick without reading the device again. A different
    /// layout allocation invalidates the prepared indices, even if IDs match.
    pub fn apply(&self, frame: &Frame) -> Option<Frame> {
        Arc::ptr_eq(&self.source, &frame.layout)
            .then(|| self.view.sample(|&index| frame.values[index]))
    }
}

mod pick;
pub use pick::CapHit;

#[cfg(test)]
mod tests;
