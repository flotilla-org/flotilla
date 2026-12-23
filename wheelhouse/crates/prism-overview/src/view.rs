//! Framing and displayed-pose picking for the [spatial overview](../SPATIAL-COMPOSITION.md).
use crate::world::HitBox;
use glam::{vec3, Vec2, Vec3};
use prism_world::Camera;

pub(super) fn camera(aspect: f32, yaw: f32, pitch: f32, zoom: f32, focus: f32, center: Vec3) -> Camera {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.clamp(0.0, 1.54).sin_cos();
    let back = vec3(-sy * cp, sp, cy * cp);
    let right = back.cross(Vec3::Y).normalize();
    let up = right.cross(back);
    let t = focus.clamp(0., 1.);
    let target = vec3(0., 1.5, 0.).lerp(center, t);
    let half = vec3(5.9, 2., 4.).lerp(vec3(0.9, 0.55, 0.675), t);

    // Each frustum side bounds the distance needed to fit the most exposed
    // corner. Keep 5% on each edge at unit zoom, then zoom optically.
    let slope = 0.4;
    let mut distance = 0.0_f32;
    for axis in [right / aspect, -right / aspect, up, -up] {
        distance = distance.max(half.dot((back + axis / (0.9 * slope)).abs()));
    }
    Camera { eye: target + back * distance, target, fov_y: 2. * (slope / zoom.max(0.1)).atan() }
}

/// Normalized top-left coordinates with canonical Prism depth (near 0, far 1).
pub(super) fn project(cam: &Camera, aspect: f32, point: Vec3) -> Option<Vec3> {
    let clip = cam.matrix(aspect) * point.extend(1.);
    if clip.w <= 0. {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    let p = vec3(0.5 + ndc.x * 0.5, 0.5 - ndc.y * 0.5, ndc.z);
    (p.cmpge(Vec3::ZERO).all() && p.cmple(Vec3::ONE).all()).then_some(p)
}

/// Anchor a cropped item to its visible body. Never clamp a hidden
/// marker onto the screen or transfer its label to a nearer occurrence.
pub(super) fn item_anchor(cam: &Camera, aspect: f32, boxes: &[HitBox], index: usize, band: std::ops::RangeInclusive<f32>) -> Option<Vec2> {
    let b = boxes.get(index)?;
    if b.item == 0 {
        return None;
    }
    let axis = b.rotation * Vec3::Y * (b.max.y - b.min.y);
    for fraction in [0.75, 0.5, 0.25] {
        let Some(q) = project(cam, aspect, b.pivot() + axis * fraction) else { continue };
        if band.contains(&q.y) && pick(cam, aspect, q.truncate(), boxes) == Some(index) {
            return Some(q.truncate());
        }
    }
    None
}

pub(super) fn pick(cam: &Camera, aspect: f32, xy: Vec2, boxes: &[HitBox]) -> Option<usize> {
    if !(xy.cmpge(Vec2::ZERO).all() && xy.cmple(Vec2::ONE).all()) {
        return None;
    }
    let inv = cam.matrix(aspect).inverse();
    let unproject = |z| inv.project_point3(vec3(2. * xy.x - 1., 1. - 2. * xy.y, z));
    let start = unproject(0.);
    let delta = unproject(1.) - start;
    if !delta.is_finite() {
        return None;
    }
    boxes.iter().enumerate().filter_map(|(i, b)| entry(start, delta, b).map(|t| (i, t))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

pub(super) fn entry(start: Vec3, delta: Vec3, b: &HitBox) -> Option<f32> {
    let (start, delta) = if b.rotation == glam::Quat::IDENTITY {
        (start, delta)
    } else {
        let pivot = b.pivot();
        let inv = b.rotation.conjugate();
        (pivot + inv * (start - pivot), inv * delta)
    };
    // Intersect the upper half of the cap in the deck frame. Use
    // closest approach to avoid subtracting two large squared distances.
    if b.cap_radius > 0. && delta.length_squared() > 0. {
        let center = b.pivot() + Vec3::Y * (b.max.y - b.min.y);
        let rel = start - center;
        let t = -rel.dot(delta) / delta.length_squared();
        let chord2 = b.cap_radius * b.cap_radius - (rel + t * delta).length_squared();
        if chord2 >= 0. {
            let hit = t - (chord2 / delta.length_squared()).sqrt();
            if (0.0..=1.).contains(&hit) && rel.y + hit * delta.y >= 0. {
                return Some(hit);
            }
        }
    }
    let mut near = 0.0_f32;
    let mut far = 1.0_f32;
    for i in 0..3 {
        if delta[i] == 0. {
            if !(b.min[i]..=b.max[i]).contains(&start[i]) {
                return None;
            }
            continue;
        }
        let a = (b.min[i] - start[i]) / delta[i];
        let z = (b.max[i] - start[i]) / delta[i];
        near = near.max(a.min(z));
        far = far.min(a.max(z));
        if near > far {
            return None;
        }
    }
    Some(near)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(p: Vec3, radius: f32) -> HitBox {
        HitBox {
            cap_radius: 0.,
            rotation: glam::Quat::IDENTITY,
            min: p - Vec3::splat(radius),
            max: p + Vec3::splat(radius),
            group: 1,
            cluster: 2,
            item: 3,
        }
    }

    #[test]
    fn cropped_item_needs_a_pickable_body_in_the_available_band() {
        let cam = Camera { eye: Vec3::Z * 4., target: Vec3::ZERO, fov_y: 0.8 };
        let mut tall = cube(Vec3::ZERO, 0.2);
        tall.max.y = 3.;
        assert!(project(&cam, 1., tall.max).is_none());
        let p = item_anchor(&cam, 1., &[tall], 0, 0.15..=0.9).unwrap();
        assert_eq!(pick(&cam, 1., p, &[tall]), Some(0));
        let cover = cube(Vec3::Z * 2., 0.9);
        assert_eq!(item_anchor(&cam, 1., &[tall, cover], 0, 0.15..=0.9), None);
        assert_eq!(item_anchor(&cam, 1., &[tall], 0, 0.8..=0.9), None);
    }

    #[test]
    fn overview_and_focused_group_fit_in_portrait_and_landscape() {
        let center = vec3(5., 2.45, -3.3);
        for aspect in [0.5, 1., 2.] {
            for yaw in [0., 0.7, 1.57, 3.] {
                for (focus, half) in [(0., vec3(5.9, 2., 4.)), (1., vec3(0.9, 0.55, 0.675))] {
                    let cam = camera(aspect, yaw, 0.6, 1., focus, center);
                    if focus == 1. {
                        assert_eq!(cam.target, center);
                    }
                    for x in [-1., 1.] {
                        for y in [-1., 1.] {
                            for z in [-1., 1.] {
                                let p = cam.target + half * vec3(x, y, z);
                                assert!(project(&cam, aspect, p).is_some());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn oblique_pick_hits_nearest_face_even_when_centers_are_reversed() {
        let p = vec3(2., 1., 1.);
        let cam = camera(1.6, 0.53, 0.6, 1.2, 0.4, p);
        let xy = project(&cam, 1.6, p).unwrap().truncate();
        let tiny = cube(p, 0.02);
        let large = cube(p + (p - cam.eye).normalize() * 0.2, 0.5);
        assert_eq!(pick(&cam, 1.6, xy, &[tiny, large]), Some(1));
    }

    #[test]
    fn rotated_support_and_cap_occlude_objects_behind_them() {
        let mut b = cube(Vec3::ZERO, 0.5);
        b.rotation = glam::Quat::from_rotation_z(0.9);
        b.cap_radius = 0.4;
        let up = b.rotation * Vec3::Y;
        let origin = b.pivot() + up * 2.;
        let hit = entry(origin, -up * 2., &b).unwrap();
        assert!((hit - 0.3).abs() < 1e-5);
        assert!(entry(origin + Vec3::Z * 0.6, -up * 2., &b).is_none());
        b.cap_radius = 0.;
        assert!((entry(origin, -up * 2., &b).unwrap() - 0.5).abs() < 1e-5);
    }

    #[test]
    fn clips_ray_to_visible_segment_and_handles_parallel_slabs() {
        let cam = camera(1., 0., 0., 1., 1., Vec3::ZERO);
        let behind = cam.eye + Vec3::Z;
        let distant = cam.eye - Vec3::Z * 190.;
        assert!(project(&cam, 1., behind).is_none());
        assert!(project(&cam, 1., distant).is_none());
        assert!(project(&cam, 1., Vec3::Y).unwrap().y < 0.5);
        let boxes = [cube(behind, 0.1), cube(distant, 0.1), cube(Vec3::X, 0.1), cube(cam.eye, 0.01)];
        assert_eq!(pick(&cam, 1., Vec2::splat(0.5), &boxes), None);
        assert_eq!(pick(&cam, 1., Vec2::splat(0.5), &[cube(Vec3::ZERO, 0.1)]), Some(0));
    }
}
