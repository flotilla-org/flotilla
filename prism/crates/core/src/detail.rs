//! Detail demands in world XZ metres, independent of the observer. A lower
//! ratio asks for more detail. Taking the minimum preserves stronger requests
//! and the existing geomorph, regardless of producer order.
use glam::Vec2;

#[derive(Clone, Copy)]
pub struct Region(Shape);

#[derive(Clone, Copy)]
enum Shape {
    Focus {
        center: Vec2,
        altitude_squared: f32,
    },
    Rectangle {
        center: Vec2,
        half: Vec2,
        threshold_squared: f32,
        reach_squared: f32,
    },
}

impl Region {
    /// Add a focus with the same squared-distance falloff as a lens.
    pub fn focus(center: Vec2, altitude_squared: f32) -> Self {
        assert!(center.is_finite() && altitude_squared.is_finite() && altitude_squared >= 0.);
        Self(Shape::Focus {
            center,
            altitude_squared,
        })
    }

    /// Request local refinement until the longest edge is shorter than
    /// threshold. Half extents may be zero for swept lines or points.
    ///
    /// The diameter of a triangle's longest edge encloses it. To split a
    /// shared edge, BOTH parent triangles must also have been reached.
    /// The child midpoint moves by L / sqrt(8), child length is L / sqrt(2).
    /// Radius kL with k >= (1 + sqrt(2)) / 2 covers every child's disc.
    /// Round k² up to 1.5 to stay conservative near equality.
    pub fn rectangle(center: Vec2, half: Vec2, threshold: f32) -> Self {
        assert!(center.is_finite() && half.is_finite() && half.min_element() >= 0.);
        assert!(threshold.is_finite() && threshold > 0.);
        Self(Shape::Rectangle {
            center,
            half,
            threshold_squared: threshold * threshold,
            reach_squared: 1.5,
        })
    }

    /// Regression comparisons only. This reach can leave T-junctions.
    #[doc(hidden)]
    #[must_use]
    pub fn diameter_only(mut self) -> Self {
        if let Shape::Rectangle { reach_squared, .. } = &mut self.0 {
            *reach_squared = 0.25;
        }
        self
    }
}

/// The producer count bounds both storage and work per edge. Compact once
/// before tessellation, so disabled requests cost no work on the hot path.
pub struct Regions<const N: usize> {
    requests: [Region; N],
    len: usize,
}

impl<const N: usize> Regions<N> {
    pub fn new(requests: [Option<Region>; N]) -> Self {
        let mut active = [Region::focus(Vec2::ZERO, 0.); N];
        let mut len = 0;
        for region in requests.into_iter().flatten() {
            active[len] = region;
            len += 1;
        }
        Self {
            requests: active,
            len,
        }
    }

    pub fn active(&self) -> &[Region] {
        &self.requests[..self.len]
    }
}

/// Combine a lens distance squared / edge length squared with all
/// simulation demands. Both triangles sharing an edge must call this
/// with the same midpoint, squared length and active requests.
#[inline]
pub fn ratio(mut current: f32, mid: Vec2, edge_squared: f32, regions: &[Region]) -> f32 {
    for &region in regions {
        match region.0 {
            Shape::Focus {
                center,
                altitude_squared,
            } => {
                current =
                    current.min((mid.distance_squared(center) + altitude_squared) / edge_squared);
            }
            Shape::Rectangle {
                center,
                half,
                threshold_squared,
                reach_squared,
            } => {
                if edge_squared >= threshold_squared {
                    let gap = ((mid - center).abs() - half).max(Vec2::ZERO);
                    if gap.length_squared() <= edge_squared * reach_squared {
                        return 0.;
                    }
                }
            }
        }
    }
    current
}
