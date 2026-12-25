//! Passive interaction with an immutable observation. A host still owns
//! the displayed camera, depth/occlusion, mount generation and permissions.
use super::{Anchor, Frame};
use std::sync::Arc;

/// A control on a particular presented occurrence. The host supplies a
/// generation key that changes when the instance or its binding is replaced.
pub struct CapHit<K> {
    occurrence: K,
    anchor: Anchor,
    t: f32,
}

impl<K: Eq> CapHit<K> {
    /// Ray parameter at the nominal contact plane. Keep direction unnormalised
    /// after transforming a common world ray to compare hits across mounts.
    pub fn t(&self) -> f32 {
        self.t
    }

    /// Highest authored detail above the nominal cap plane, in local
    /// millimetres. Use this bound when testing a hit against scene depth.
    pub fn relief_mm(&self) -> f32 {
        self.anchor.layout.0.controls[self.anchor.index]
            .part
            .relief_mm()
    }

    /// Follow the selected control through motion, rejecting replacement,
    /// removal by layout change, and loss of its observed position.
    pub fn resolve(&self, occurrence: &K, frame: &Frame) -> Option<(&str, [f32; 3])> {
        if occurrence != &self.occurrence {
            return None;
        }
        let point = self.anchor.cap_mm(frame)?;
        Some((&self.anchor.layout.0.controls[self.anchor.index].id, point))
    }
}

impl Frame {
    /// Pick against the displayed frame in local millimetres (+Y up).
    /// Tests the same rectangular top contacts as the panel material.
    /// Side walls, bevels, legends and surrounding geometry are excluded.
    /// A parked cap with no observation can occlude but cannot be selected.
    pub fn pick_cap_mm<K: Eq>(
        &self,
        occurrence: K,
        origin: [f32; 3],
        direction: [f32; 3],
    ) -> Option<CapHit<K>> {
        if direction[1] >= 0. || !origin.into_iter().chain(direction).all(f32::is_finite) {
            return None;
        }
        let mut nearest = f32::INFINITY;
        let mut selected = None;
        for (index, control) in self.layout.0.controls.iter().enumerate() {
            let position = self.values[index].position;
            let [x, y, z] = control.cap_mm(position.unwrap_or_default());
            let t = (y - origin[1]) / direction[1];
            if t < 0. || t > nearest || !t.is_finite() {
                continue;
            }
            let [w, d] = control.part.footprint_mm();
            let dx = direction[0].mul_add(t, origin[0]) - x;
            let dz = direction[2].mul_add(t, origin[2]) - z;
            if dx.abs() <= w * 0.5 && dz.abs() <= d * 0.5 {
                // Ambiguous coincident contacts have no stable winner.
                selected = (t < nearest && position.is_some()).then_some(index);
                nearest = t;
            }
        }
        let index = selected?;
        Some(CapHit {
            occurrence,
            anchor: Anchor {
                layout: Arc::clone(&self.layout),
                index,
            },
            t: nearest,
        })
    }
}
