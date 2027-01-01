//! Parse a bounded, passive part list once. Hosts own bindings, observations and clocks.
#[cfg(feature = "render")]
mod parts;
use serde::{Deserialize, Serialize};

#[derive(PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Tint {
    Cyan,
    Amber,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Strip,
    Key,
}

impl Part {
    fn relief_mm(self) -> f32 {
        match self {
            Self::Strip => 0.7,
            Self::Key => 0.2,
        }
    }

    fn footprint_mm(self) -> [f32; 2] {
        match self {
            Self::Strip => [22., 23.],
            Self::Key => [34., 30.],
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Control {
    id: String,
    part: Part,
    x: f32,
    z: Option<f32>,
    tint: Tint,
}
impl Control {
    // Centre of the cap's nominal top, excluding decorative ridges and marks.
    fn cap_mm(&self, position: f32) -> [f32; 3] {
        match self.part {
            Part::Strip => [self.x, 11., -72. + position * 144.],
            Part::Key => [self.x, 7. - 1.5 * position, self.z.expect("validated key")],
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    plate: String,
    divider: Option<f32>,
    controls: Vec<Control>,
}

/// Coordinates in millimetres. Keys have a centre, strips span Z from -72 to +72.
#[derive(Serialize)]
#[serde(transparent)]
pub struct Layout(Document);
const LIMIT: usize = 64;
impl Layout {
    pub fn parse(json: &str) -> Result<Self, String> {
        if json.len() > 16384 {
            return Err("panel document too large".into());
        }
        let doc: Document = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if doc.format != "prism.panel/1"
            || doc.plate != "360x216"
            || doc.divider.is_some_and(|x| x.abs() > 175.)
            || !(1..=LIMIT).contains(&doc.controls.len())
        {
            return Err("unsupported panel, divider or part count".into());
        }
        for (i, c) in doc.controls.iter().enumerate() {
            let fits = match c.part {
                Part::Strip => c.z.is_none() && (-165. ..=161.).contains(&c.x),
                Part::Key => c.x.abs() <= 158. && c.z.is_some_and(|z| z.abs() <= 88.),
            };
            if !fits
                || c.id.is_empty()
                || c.id.len() > 64
                || doc.controls[..i].iter().any(|v| v.id == c.id)
            {
                return Err(format!("invalid or duplicate control at index {i}"));
            }
        }
        Ok(Self(doc))
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.controls.iter().map(|c| c.id.as_str())
    }
}

mod binding;
pub use binding::{Anchor, Binding, CapHit, Frame, Projection, Reading};

#[cfg(feature = "render")]
mod render;
#[cfg(feature = "render")]
pub use render::{MountedPanel, Retained};

pub mod study;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_partial_instrument_with_renamed_input() {
        let text = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
          {"id":"alerts","part":"key","x":50,"z":30,"tint":"amber"},
          {"id":"capacity","part":"strip","x":-10,"tint":"cyan"}]}"#;
        let layout = Layout::parse(text).unwrap();
        assert_eq!(layout.ids().collect::<Vec<_>>(), ["alerts", "capacity"]);
        let encoded = serde_json::to_string(&layout).unwrap();
        assert!(Layout::parse(&encoded).is_ok());
        #[cfg(feature = "render")]
        {
            use glam::Vec3;
            use prism_world::Mesh;
            let bound = Binding::new(layout.into(), |name, _| Some(name == "capacity")).unwrap();
            let draw = |level| {
                let mut mesh = Mesh::default();
                bound
                    .sample(|capacity| Reading::linked(capacity.then_some(level)))
                    .append(&mut mesh, Vec3::ZERO, 0.36);
                mesh
            };
            let low = draw(0.);
            let high = draw(1.);
            assert_eq!(low.geometry.indices, high.geometry.indices);
            assert!(low
                .geometry
                .vertices
                .iter()
                .zip(&high.geometry.vertices)
                .any(|(a, b)| (b.position[2] - a.position[2] - 0.144).abs() < 0.00001));
            assert_eq!(low.geometry.vertices, draw(f32::NAN).geometry.vertices);
        }
        for bad in [
            text.replace("capacity", "alerts"),
            text.replace("360x216", "unknown"),
            text.replace("strip", "callback"),
            text.replace("50", "250"),
        ] {
            assert!(Layout::parse(&bad).is_err());
        }
    }
}
