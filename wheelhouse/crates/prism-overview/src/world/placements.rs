//! Retained occurrence checks against cold frames.
use super::*;
use rigging_alloc::allocations;

fn model_stage(gpu: bool) -> Stage {
    let mut stage = Stage::default();
    stage.enable_models();
    if gpu {
        stage.enable_gpu_motion();
    } else {
        stage.enable_motion();
    }
    stage
}

#[test]
fn status_update_on_first_root_member_with_shared_platform() {
    let mut scene = Scene::new();
    scene.pose.mode = 2;
    scene.update(&[Tile { group: 1, cluster: 1, item: 8, ..Default::default() }], 1200, 900, &mut []);
    scene.branches = Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }]);
    let mut stage = model_stage(false);
    let mut mesh = Mesh::default();
    stage.draw(&mut mesh, &scene);
    scene.spatial_mut()[0].status = 1;
    let shown = stage.draw(&mut mesh, &scene).0;
    let mut cold = Mesh::default();
    let other = model_stage(false).draw(&mut cold, &scene).0;
    assert_eq!(shown.boxes, other.boxes);
    assert!(mesh.geometry.vertices == cold.geometry.vertices);
    drop(shown);
    let allocated = allocations(|| {
        for n in 0..24 {
            scene.spatial_mut()[0].status = n % 3;
            stage.draw(&mut mesh, &scene);
        }
    });
    assert_eq!(allocated, 0);
}

#[test]
fn regrouping_matches_fresh_poses_and_keeps_only_surviving_platforms() {
    for gpu in [false, true] {
        for mode in [1, 2] {
            let mut stage = model_stage(gpu);
            let mut mesh = Mesh::default();
            let mut scene = Scene::new();
            scene.pose = LensState { mode, target: 6, branch: 63, blend: 0.67, pitch: 0.7, zoom: 1., focus: 0.95, ..Default::default() };
            let mut keep = None;
            let mut removed = None;
            let mut held = None;
            for step in 0..8 {
                // The same subject occurs twice in group 6 and again under another root.
                let mut tiles = vec![
                    Tile { group: 6, cluster: 63, item: 8, ..Default::default() },
                    Tile { group: 6, cluster: 62, item: 8, ..Default::default() },
                ];
                let mut branches = vec![
                    Branch { group: 6, id: 6, parent: 0, layout: 3 },
                    Branch { group: 6, id: 61, parent: 6, layout: 4 },
                    Branch { group: 6, id: 62, parent: 6, layout: 1 },
                    Branch { group: 6, id: 63, parent: if step < 2 { 61 } else { 62 }, layout: 0 },
                ];
                if step != 3 {
                    tiles.push(Tile { group: 11, cluster: 11, item: 8, ..Default::default() });
                    branches.push(Branch { group: 11, id: 11, parent: 0, layout: 0 });
                }
                if step > 0 && step < 6 {
                    tiles.push(Tile { group: 1, cluster: 1, item: 8, ..Default::default() });
                    branches.push(Branch { group: 1, id: 1, parent: 0, layout: 1 });
                }
                if step >= 5 {
                    tiles[1].status = 2;
                    tiles[0].current = 1;
                }
                if step >= 6 {
                    tiles.swap(0, 1);
                }
                scene.update(&tiles, 1200, 900, &mut []);
                scene.branches = branches.into();
                scene.source_revision += 1;
                scene.pose.yaw = step as f32 * 0.24;
                let shown = stage.draw(&mut mesh, &scene).0;
                let id = mesh.assemblies.resolve("platform/6").unwrap();
                assert_eq!(id, *keep.get_or_insert(id));
                let other = mesh.assemblies.resolve("platform/11");
                if step == 0 {
                    removed = other;
                }
                if step == 3 {
                    assert!(other.is_none());
                }
                if step >= 3 {
                    assert!(mesh.assemblies.get(removed.unwrap()).is_none());
                }
                if step > 3 {
                    assert_ne!(removed, other);
                }
                let mut clean = model_stage(gpu);
                let mut cold = Mesh::default();
                let expected = clean.draw(&mut cold, &scene).0;
                assert_eq!(shown.boxes, expected.boxes);
                assert_eq!(shown.camera.matrix(shown.aspect), expected.camera.matrix(expected.aspect));
                let actual = stage.submission(&mesh);
                let reference = clean.submission(&cold);
                assert!(actual.geometry.vertices == reference.geometry.vertices && actual.geometry.indices == reference.geometry.indices);
                assert!(actual.assemblies.iter().eq(reference.assemblies.iter()));
                let mut landed = false;
                for (i, b) in shown.boxes.iter().enumerate() {
                    let p = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y);
                    if let Some(xy) = view::project(&shown.camera, shown.aspect, p) {
                        let hit = view::pick(&shown.camera, shown.aspect, xy.truncate(), &shown.boxes);
                        landed |= b.item == 8 && b.group == 6 && b.cluster == 63 && hit == Some(i);
                        assert_eq!(hit, view::pick(&expected.camera, expected.aspect, xy.truncate(), &expected.boxes));
                    }
                }
                assert!(landed, "target occurrence missed at step {step}, mode {mode}, gpu {gpu}");
                if step == 0 {
                    held = Some((shown.boxes.to_vec(), shown));
                }
            }
            let (boxes, first) = held.unwrap();
            assert_eq!(boxes.as_slice(), first.boxes.as_ref());
            assert!(!first.compatible(&scene));
            let builds = stage.builds;
            let allocated = allocations(|| {
                for i in 0..48 {
                    scene.pose.yaw = (i / 2) as f32 * 0.01;
                    assert!(!stage.draw(&mut mesh, &scene).1);
                }
            });
            assert_eq!(allocated, 0);
            assert_eq!(stage.builds, builds);
        }
    }
}

#[test]
fn backdrop_matches_inline_geometry_and_retains_the_source_over_edits() {
    for mode in [1, 2] {
        let mut scene = Scene::new();
        scene.pose.mode = mode;
        scene.update(&[Tile { group: 1, cluster: 1, item: 8, ..Default::default() }], 1200, 900, &mut []);
        scene.branches = Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }]);
        let mut stage = Stage::default();
        stage.enable_resident_backdrop();
        let mut mesh = Mesh::default();
        let frame = stage.draw(&mut mesh, &scene).0;
        let id = mesh.assemblies.resolve("background").unwrap();
        let bg = mesh.assemblies.get(id).unwrap().source.clone();
        let mut inline = Mesh::default();
        let mut ordinary = Stage::default();
        ordinary.enable_models();
        let expected = ordinary.draw(&mut inline, &scene).0;
        assert_eq!(frame.boxes, expected.boxes);
        let panel = Mesh::default();
        #[cfg(feature = "control-study")]
        let panel = if controls::enabled(mode) {
            let mut panel = panel;
            controls::mount(&mut panel, controls::sample(scene.spatial()));
            panel
        } else {
            panel
        };
        let offset = mesh.geometry.vertices.len() - panel.geometry.vertices.len();
        assert_eq!(inline.geometry.vertices[offset..offset + bg.geometry.vertices.len()], bg.geometry.vertices);
        let start = mesh.geometry.indices.len() - panel.geometry.indices.len();
        assert!(inline.geometry.indices[start..start + bg.geometry.indices.len()].iter().copied().eq(bg
            .geometry
            .indices
            .iter()
            .map(|i| i + offset as u32)));
        drop(frame);
        scene.spatial_mut()[0].item = 9;
        assert!(stage.draw(&mut mesh, &scene).1);
        assert_eq!(allocations(|| assert!(!stage.draw(&mut mesh, &scene).1)), 0);
        assert!(Arc::ptr_eq(&mesh.assemblies.get(id).unwrap().source, &bg));
        assert_eq!(stage.terrain_builds, u64::from(mode == 2));
    }
}
