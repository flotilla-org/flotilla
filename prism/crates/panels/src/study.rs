//! The two host studies use the same strip and key numbering convention.
use super::{Binding, Frame, Layout, Part, Reading};
use std::sync::Arc;

#[cfg(feature = "study")]
use {glam::Vec3, prism_world::Mesh, std::sync::LazyLock};

/// Zero-based host addresses, independent of document order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    Fader(usize),
    Pad(usize),
}

impl Port {
    /// Resolve the study's canonical one-based names.
    pub fn named(id: &str) -> Option<Self> {
        let (bank, n) = id.split_once('-')?;
        if n.starts_with(['0', '+']) {
            return None;
        }
        let index = n.parse::<usize>().ok()?.checked_sub(1)?;
        match bank {
            "strip" if index < 6 => Some(Self::Fader(index)),
            "key" if index < 15 => Some(Self::Pad(index)),
            _ => None,
        }
    }
}

/// A candidate ready for the host to adopt at a frame boundary.
/// A layout may omit ports. Each visible control needs a unique compatible port.
pub struct Prepared(Binding<Port>);

impl Prepared {
    pub fn parse(json: &str) -> Result<Self, String> {
        Self::bind(Layout::parse(json)?.into(), Port::named)
    }

    /// Use a host resolver for explicit renames. Fall back to [Port::named]
    /// for unchanged names. The resolver runs only during preparation.
    pub fn bind(
        layout: Arc<Layout>,
        mut resolve: impl FnMut(&str) -> Option<Port>,
    ) -> Result<Self, String> {
        let mut faders = [false; 6];
        let mut pads = [false; 15];
        Binding::new(layout, |id, part| {
            let port = resolve(id)?;
            let occupied = match (part, port) {
                (Part::Strip, Port::Fader(i)) => faders.get_mut(i)?,
                (Part::Key, Port::Pad(i)) => pads.get_mut(i)?,
                _ => return None,
            };
            if *occupied {
                return None;
            }
            *occupied = true;
            Some(port)
        })
        .map(Self)
    }

    pub fn observe(&self, read: impl FnMut(&Port) -> Reading) -> Frame {
        self.0.sample(read)
    }

    pub fn sample(&self, faders: [f32; 6], pads: [f32; 15]) -> Frame {
        self.0.sample(|port| {
            Reading::linked(Some(match *port {
                Port::Fader(i) => faders[i],
                Port::Pad(i) => pads[i],
            }))
        })
    }
}

#[cfg(feature = "study")]
pub fn instrument() -> &'static Prepared {
    static STUDY: LazyLock<Prepared> =
        LazyLock::new(|| Prepared::parse(include_str!("study.json")).expect("packaged study"));
    &STUDY
}

#[cfg(feature = "study")]
pub fn sample(faders: [f32; 6], pads: [f32; 15]) -> Frame {
    instrument().sample(faders, pads)
}

#[cfg(feature = "study")]
pub fn append(mesh: &mut Mesh, center: Vec3, width: f32, faders: [f32; 6], pads: [f32; 15]) {
    sample(faders, pads).append(mesh, center, width);
}

#[cfg(test)]
mod tests;
