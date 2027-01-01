//! Read-only activity deck for the experimental 3D Scatter view.
use super::{Camera, Mesh, Tile, Vec3};
use prism_panels::study as control_study;
use std::{env, sync::LazyLock};

pub(super) fn enabled(mode: u32) -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| matches!(env::var("WH_CONTROL_STUDY").as_deref(), Ok("1" | "lights")));
    mode == 1 && *ENABLED
}

pub(super) fn sample(sorted: &[Tile]) -> prism_panels::Frame {
    let mut faders = [0.; 6];
    let mut pads = [0.; 15];
    for (fader, group) in faders.iter_mut().zip(sorted.chunk_by(|a, b| a.group == b.group)) {
        let working = group.iter().filter(|t| t.status == 1).count();
        *fader = working as f32 / group.len() as f32;
    }
    for (pad, cluster) in pads.iter_mut().zip(sorted.chunk_by(|a, b| (a.group, a.cluster) == (b.group, b.cluster))) {
        *pad = cluster
            .iter()
            .map(|t| {
                if t.current != 0 || t.status == 2 {
                    1.
                } else if t.attention != 0 || t.status == 3 {
                    0.7
                } else if t.status == 1 {
                    0.35
                } else {
                    0.
                }
            })
            .fold(0., f32::max);
    }
    // A workspace status illuminates a key. Only the optional linked study also depresses it.
    static LINKED: LazyLock<bool> = LazyLock::new(|| env::var("WH_CONTROL_STUDY").as_deref() == Ok("1"));
    if *LINKED {
        return control_study::sample(faders, pads);
    }
    use control_study::Port;
    use prism_panels::Reading;
    control_study::instrument().observe(|port| match *port {
        Port::Fader(i) => Reading::linked(Some(faders[i])),
        Port::Pad(i) => Reading { position: None, light: Some(pads[i]) },
    })
}

pub(super) fn mount(mesh: &mut Mesh, frame: prism_panels::Frame) -> prism_panels::Retained {
    frame.retain(mesh, Vec3::new(0., 0.15, -6.4), 8.)
}

pub(super) fn frame(camera: &mut Camera, focus: f32) {
    // Fit the extended chart at overview scale. Keep the existing close fit at each destination.
    let wide = 1. - focus;
    let shift = Vec3::new(0., -0.45, -3.1) * wide;
    camera.eye += shift + (camera.eye - camera.target) * (0.18 * wide);
    camera.target += shift;
}

#[test]
#[ignore = "run separately with WH_CONTROL_STUDY=1"]
fn control_study_refresh_matches_a_fresh_scatter() {
    use super::{view, Branch, LensState, Scene, Stage};
    use rigging_alloc::allocations;
    use std::sync::Arc;

    assert!(enabled(1));
    let mut stage = Stage::default();
    let mut mesh = Mesh::default();
    let mut scene = Scene::new();
    let tile = Tile { group: 1, cluster: 2, item: 3, ..Tile::default() };
    scene.update(&[tile], 1200, 800, &mut []);
    scene.branches = Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }, Branch { group: 1, id: 2, parent: 1, layout: 0 }]);
    scene.pose = LensState { mode: 1, yaw: 0.18, pitch: 0.61, zoom: 1., ..Default::default() };
    let (frame, _) = stage.draw(&mut mesh, &scene);
    let mut standalone = Mesh::default();
    mount(&mut standalone, sample(&[tile]));
    let first = mesh.geometry.vertices.len() - standalone.geometry.vertices.len();
    assert_eq!(mesh.geometry.vertices[first..], standalone.geometry.vertices);
    for vertex in &mesh.geometry.vertices[first..] {
        assert!(view::project(&frame.camera, 1.5, Vec3::from_slice(&vertex.position)).is_some());
    }
    drop(frame);
    let initial = mesh.geometry.vertices[first..].to_vec();
    let idle = allocations(|| {
        assert!(!stage.draw(&mut mesh, &scene).1);
    });
    scene.spatial_mut()[0].status = 1;
    let busy = allocations(|| {
        assert!(stage.draw(&mut mesh, &scene).1);
    });
    eprintln!("Control deck allocations idle={idle} status={busy}");
    assert_eq!(idle, 0);
    assert!(initial != mesh.geometry.vertices[first..]);
    assert!(stage.patches().is_empty());
    let mut reference = Mesh::default();
    Stage::default().draw(&mut reference, &scene);
    assert!(mesh == reference);
    if env::var("WH_CONTROL_STUDY").as_deref() == Ok("lights") {
        let fixed = mesh.geometry.vertices[first..].to_vec();
        scene.spatial_mut()[0].attention = 1;
        assert!(stage.draw(&mut mesh, &scene).1);
        assert_eq!(fixed, mesh.geometry.vertices[first..]);
        assert!(!stage.patches().is_empty());
        let mut fresh = Mesh::default();
        Stage::default().draw(&mut fresh, &scene);
        assert!(mesh == fresh);
    }
}

#[cfg(test)]
mod retained;
