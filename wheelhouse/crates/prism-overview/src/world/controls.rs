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
    use crate::testing::ALLOCS;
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
    let first = mesh.vertices.len() - standalone.vertices.len();
    assert_eq!(mesh.vertices[first..], standalone.vertices);
    for vertex in &mesh.vertices[first..] {
        assert!(view::project(&frame.camera, 1.5, Vec3::from_slice(&vertex.position)).is_some());
    }
    drop(frame);
    let initial = mesh.vertices[first..].to_vec();
    ALLOCS.set(0);
    assert!(!stage.draw(&mut mesh, &scene).1);
    let idle = ALLOCS.get();
    scene.spatial_mut()[0].status = 1;
    ALLOCS.set(0);
    assert!(stage.draw(&mut mesh, &scene).1);
    let busy = ALLOCS.get();
    eprintln!("Control deck allocations idle={idle} status={busy}");
    assert_eq!(idle, 0);
    assert!(initial != mesh.vertices[first..]);
    assert!(stage.patches().is_empty());
    let mut reference = Mesh::default();
    Stage::default().draw(&mut reference, &scene);
    assert!(mesh == reference);
    if env::var("WH_CONTROL_STUDY").as_deref() == Ok("lights") {
        let fixed = mesh.vertices[first..].to_vec();
        scene.spatial_mut()[0].attention = 1;
        assert!(stage.draw(&mut mesh, &scene).1);
        assert_eq!(fixed, mesh.vertices[first..]);
        assert!(!stage.patches().is_empty());
        let mut fresh = Mesh::default();
        Stage::default().draw(&mut fresh, &scene);
        assert!(mesh == fresh);
    }
}

#[test]
fn replace_one_panel_while_an_observer_holds_the_old_layout() {
    use prism_core::instances::Instances;
    use prism_panels::{Binding, Frame, Layout, Part, Reading};
    use std::sync::Arc;

    let original = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
      {"id":"load","part":"strip","x":-40,"tint":"cyan"},
      {"id":"bell","part":"key","x":40,"z":0,"tint":"amber"}]}"#;
    let shared = Arc::new(Layout::parse(original).unwrap());
    let bind = |layout, bank: usize| {
        Binding::new(layout, |id, part| match (id, part) {
            ("load", Part::Strip) => Some(bank),
            ("bell", Part::Key) => Some(bank + 1),
            _ => None,
        })
    };
    let mut scene = Instances::default();
    let left = scene.mount("left", bind(shared.clone(), 0).unwrap()).unwrap();
    let right = scene.mount("right", bind(shared, 2).unwrap()).unwrap();
    let mut signals =
        [Reading::linked(Some(0.25)), Reading::default(), Reading::linked(Some(0.75)), Reading { position: None, light: Some(0.) }];
    let draw = |frame: &Frame| {
        let mut mesh = Mesh::default();
        frame.append(&mut mesh, Vec3::ZERO, 0.36);
        mesh
    };
    let mut displayed = Instances::default();
    let mut pending = Instances::default();
    pending.project_from(&scene, |_, binding| binding.sample(|&i| signals[i]));
    displayed.project_from(&scene, |_, binding| binding.sample(|&i| signals[i]));
    let held = displayed.get(left).unwrap();
    let other = displayed.get(right).unwrap();
    assert!(std::ptr::eq(held.layout(), other.layout()));
    let frozen = draw(held);
    let before = draw(other);
    assert_ne!(frozen, before);

    let incompatible = original.replace("strip", "key").replace("-40", "-40,\"z\":0");
    assert!(bind(Layout::parse(&incompatible).unwrap().into(), 0).is_err());
    assert_eq!(scene.resolve("left"), Some(left));
    let next = Layout::parse(
        r#"{"format":"prism.panel/1","plate":"360x216","controls":[
      {"id":"bell","part":"key","x":0,"z":10,"tint":"cyan"}]}"#,
    )
    .unwrap();
    let fresh = scene.replace(left, bind(next.into(), 0).unwrap()).unwrap();
    assert!(scene.get(left).is_none());
    assert_eq!(scene.resolve("left"), Some(fresh));
    assert_eq!(scene.resolve("right"), Some(right));
    signals[1] = Reading::linked(Some(0.45));
    use crate::testing::ALLOCS;
    ALLOCS.set(0);
    pending.project_from(&scene, |_, binding| binding.sample(|&i| signals[i]));
    assert_eq!(ALLOCS.get(), 0);
    let pick = displayed.resolve("left").unwrap();
    assert!(displayed.get(pick).is_some() && scene.get(pick).is_none());
    assert_eq!(pending.resolve("left"), Some(fresh));
    assert_eq!(pending.resolve("right"), displayed.resolve("right"));
    let changed = pending.get(fresh).unwrap();
    assert_eq!(changed.readings(), &[signals[1]]);
    assert!(draw(changed).vertices.len() < frozen.vertices.len());
    assert_eq!(draw(held), frozen);
    assert_eq!(draw(pending.get(right).unwrap()), before);

    signals[3].light = Some(1.);
    let mut samples = 0;
    ALLOCS.set(0);
    pending.project_from(&scene, |_, binding| {
        samples += 1;
        binding.sample(|&i| signals[i])
    });
    assert_eq!(ALLOCS.get(), 0);
    assert_eq!(samples, 2);
    let lit = pending.get(right).unwrap();
    assert_eq!(other.readings()[1].light, Some(0.));
    assert_eq!(lit.readings()[1].position, None);
    let after = draw(lit);
    assert_ne!(after, before);
    assert_eq!(before.indices, after.indices);
    assert!(before.vertices.iter().zip(&after.vertices).all(|(a, b)| a.position == b.position));
}

#[cfg(test)]
mod retained;
