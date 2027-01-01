//! A placement-local projection of an observation. See ../AUTHORING.md.
mod spatial;
use super::{study, Mat3, Mesh, Mount, Port, Sample, Vec3, MM};
use glam::vec3;
use prism_core::{
    mapping::{Mapping, Spec},
    signal::Unit,
};
use prism_panels::Anchor;
use serde::Deserialize;
pub(crate) use spatial::SpatialPose;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    occurrence: String,
    follow: String,
    signals: Spec,
    spatial: Option<spatial::Spec>,
}

pub(crate) struct Relationship {
    occurrence: String,
    anchor: Anchor,
    graph: Mapping<Port>,
    shape: Option<spatial::Shape>,
    ports: Vec<Port>,
    last: Option<(Sample, Projection)>,
}

#[derive(Clone, Copy)]
struct Projection {
    sample: Sample,
    drives: [Option<f32>; 4],
}

pub(crate) fn recipes() -> [String; 2] {
    use std::io::Read;
    let Some(dir) = std::env::var_os("HELM_RECIPES") else {
        return [
            include_str!("../recipes/a.json").into(),
            include_str!("../recipes/b.json").into(),
        ];
    };
    ["a.json", "b.json"].map(|file| {
        let path = std::path::Path::new(&dir).join(file);
        let mut text = String::new();
        let read = std::fs::metadata(&path).and_then(|meta| {
            if !meta.is_file() {
                return Err(std::io::Error::other("expected a regular recipe file"));
            }
            std::fs::File::open(&path)?
                .take(65537)
                .read_to_string(&mut text)
        });
        if let Err(reason) = read {
            eprintln!("Rejected {}: {reason}", path.display());
            text.clear();
        }
        text
    })
}

impl Relationship {
    pub(crate) fn occurrence(&self) -> &str {
        &self.occurrence
    }

    pub(crate) fn compile(text: &str) -> Result<Self, String> {
        if text.len() > 65536 {
            return Err("relationship exceeds 64 KiB".into());
        }
        let Document {
            occurrence,
            follow,
            signals,
            spatial,
        } = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if !matches!(occurrence.as_str(), "orbiting" | "published") {
            return Err(format!("unknown placement {occurrence}"));
        }
        let frame = study::sample([0.; 6], [0.; 15]);
        let anchor = frame
            .anchor(&follow)
            .ok_or_else(|| format!("unknown anchor {follow}"))?;
        let mut names: Vec<_> = frame.layout().ids().collect();
        let ports = names.iter().map(|id| Port::named(id).unwrap()).collect();
        let shape = spatial.map(spatial::Spec::compile).transpose()?;
        names.extend(if shape.is_some() {
            spatial::DRIVES
        } else {
            ["wing.lift", "wing.fold", "wing.turn", "wing.ink"]
        });
        let graph =
            Mapping::from_spec(signals, |id| Some((Port::named(id)?, Unit::Scalar)), &names)?;
        Ok(Self {
            occurrence,
            anchor,
            graph,
            shape,
            ports,
            last: None,
        })
    }

    fn project(&mut self, input: Sample) -> Projection {
        if let Some((previous, result)) = self.last {
            if previous == input {
                return result;
            }
        }
        let mut out = [None; 6 + 15 + 4];
        self.graph.sample(
            |port| {
                Some(match *port {
                    Port::Fader(i) => input.faders[i],
                    Port::Pad(i) => input.pads[i],
                })
            },
            &mut out,
        );
        let mut sample = input;
        for (&port, value) in self.ports.iter().zip(out) {
            if let Some(value) = value {
                match port {
                    Port::Fader(i) => sample.faders[i] = value,
                    Port::Pad(i) => sample.pads[i] = value,
                }
            }
        }
        let projection = Projection {
            sample,
            drives: out[self.ports.len()..].try_into().unwrap(),
        };
        self.last = Some((input, projection));
        projection
    }

    pub(crate) fn apply(&mut self, occurrence: &str, input: Sample) -> Sample {
        if occurrence == self.occurrence {
            self.project(input).sample
        } else {
            input
        }
    }

    pub(crate) fn spatial(
        &mut self,
        occurrence: &str,
        input: Sample,
        mount: Mount,
    ) -> Option<SpatialPose> {
        if occurrence != self.occurrence || self.shape.is_none() {
            return None;
        }
        let Projection { sample, drives } = self.project(input);
        let cap = self.anchor.cap_mm(&sample.playback())?;
        Some(self.shape.as_ref()?.pose(mount, cap, drives))
    }

    pub(crate) fn append(
        &mut self,
        occurrence: &str,
        input: Sample,
        mount: Mount,
        mesh: &mut Mesh,
    ) {
        if occurrence != self.occurrence {
            return;
        }
        if self.shape.is_some() {
            if let Some(pose) = self.spatial(occurrence, input, mount) {
                pose.append(mesh);
            }
            return;
        }
        let Projection {
            sample,
            drives: wing,
        } = self.project(input);
        if wing.iter().all(Option::is_none) {
            return;
        }
        let Some(cap) = self.anchor.cap_mm(&sample.playback()) else {
            return;
        };
        let [lift, fold, turn, ink] = wing.map(|v| v.unwrap_or(0.5));
        let at = mount.point(cap) + mount.axes.y_axis * MM * (26. + 26. * lift);
        let axes = mount.axes * Mat3::from_rotation_y((turn - 0.5) * 2.4);
        glider(mesh, at, axes, fold, ink);
    }
}

// A folded paper glider in its own local coordinates. Both sides of each
// fold participate in the same depth, shadow and reflection passes as the hull.
fn glider(mesh: &mut Mesh, at: Vec3, axes: Mat3, fold: f32, ink: f32) {
    let lacquer = vec3(1., 0.085, 0.012).lerp(vec3(0.01, 0.64, 1.), ink);
    let paper = vec3(1., 0.89, 0.65);
    let mut face = |a: Vec3, b: Vec3, c: Vec3, pigment: Vec3| {
        let n = (b - a).cross(c - a).normalize();
        for (normal, points) in [(n, [a, b, c]), (-n, [a, c, b])] {
            for p in points {
                mesh.geometry.indices.push(mesh.geometry.vertices.len() as u32);
                mesh.vertex(
                    at + axes * p * (0.88 * MM),
                    axes * normal,
                    pigment,
                    0.32,
                    0.18,
                    0.,
                );
            }
        }
    };
    let beak = vec3(0., 0., -48.);
    let keel = vec3(0., -12., 20.);
    for side in [-1., 1.] {
        let hinge = vec3(8. * side, 2., 39.);
        let tip = Mat3::from_rotation_z(side * (fold * 1.04 + 0.08)) * vec3(70. * side, 0., 25.);
        let crest = vec3(20. * side, 7., 10.);
        let edge = tip.lerp(beak, 0.24);
        let inset = tip.lerp(hinge, 0.24);
        face(beak, keel, hinge, lacquer * 0.6);
        face(hinge, crest, beak, paper);
        face(crest, edge, beak, lacquer);
        face(crest, inset, edge, paper);
        face(crest, hinge, inset, lacquer * 0.78);
        face(inset, tip, edge, lacquer);
        face(hinge, keel, vec3(0., -4., 53.), paper);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;
    const A: &str = include_str!("../recipes/a.json");
    const B: &str = include_str!("../recipes/b.json");

    #[test]
    fn projection_is_local_and_replayable_after_another_observation() {
        let mut direct = Relationship::compile(A).unwrap();
        let mut inverse = Relationship::compile(B).unwrap();
        let source = signal(114);
        assert!(direct.apply("published", source) == source);
        assert_eq!(direct.apply("orbiting", source).faders[3], source.faders[1]);
        assert_eq!(
            inverse.apply("orbiting", source).faders[3],
            1. - source.faders[1]
        );
        let mount = Mount {
            at: Vec3::ZERO,
            axes: Mat3::IDENTITY,
        };
        let render = |r: &mut Relationship, sample| {
            let mut mesh = Mesh::default();
            r.append("published", sample, mount, &mut mesh);
            assert!(mesh.geometry.vertices.is_empty());
            r.append("orbiting", sample, mount, &mut mesh);
            assert!(!mesh.geometry.vertices.is_empty());
            mesh.geometry.vertices
        };
        let first = render(&mut direct, source);
        assert_ne!(first, render(&mut direct, signal(138)));
        assert_ne!(first, render(&mut inverse, source));
        assert_eq!(first, render(&mut direct, source));
    }

    #[test]
    fn incompatible_or_ambiguous_references_fail_before_adoption() {
        for bad in [
            A.replace("orbiting", "unknown"),
            A.replace("strip-4", "strip-400"),
            A.replace("wing.fold", "camera"),
            A.replace("strip-3", "secret"),
            A.replace("wing.fold", "wing.lift"),
        ] {
            assert!(Relationship::compile(&bad).is_err());
        }
    }
}
