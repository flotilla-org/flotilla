//! Offline matched cameras. A stalled pose producer fails the capture rather than
//! silently falling back to the in-process signal.
use super::*;
use crate::{relationship, transport::Poses};
use prism_core::instances::InstanceId;

pub(super) fn run(
    take: &take::Recording,
    sky: &mut dawn::Dawn,
    mut film: dawn::Film,
    render: &mut impl FnMut(&str, Scene, &[Camera], &mut [&mut dyn Layer]) -> Vec<Vec<u8>>,
) {
    let mut recipes =
        relationship::recipes().map(|s| relationship::Relationship::compile(&s).unwrap());
    let mut poses = Poses::new().unwrap();
    let mut world = World::default();
    let names = ["published", "orbiting"];
    let reference = Snapshot::new(signal(114).playback());
    let mut views = [reference.clone(), reference];
    let mut ids = names.map(|name| world.mounts.mount(name, views[0].assembly()).unwrap());
    let mut pending: Vec<([InstanceId; 2], [CapHit<InstanceId>; 2])> = Vec::new();
    let mut original: Option<Vec<Vec<u8>>> = None;
    let mut last = None;
    let mut epoch = 0;
    for (label, tick, choice, recording) in [
        ("first", 114, 0, false),
        ("alternate", 114, 1, false),
        ("replaced", 114, 1, true),
        ("motion", 122, 1, true),
        ("returned", 138, 1, false),
        ("replay", 114, 0, false),
    ] {
        let recipe = &mut recipes[choice];
        let target = names
            .iter()
            .position(|&name| name == recipe.occurrence())
            .unwrap();
        let mut retire = [false; 2];
        if let Some((old_tick, old_target, old_choice, old_recording)) = last {
            if tick < old_tick {
                retire.fill(true);
                epoch += 1;
            } else if old_choice != choice || old_recording != recording {
                retire[old_target] = true;
                retire[target] = true;
                epoch += 1;
            }
        }
        last = Some((tick, target, choice, recording));
        let generated = crate::transport::wait_for_export(&mut poses, epoch, tick).unwrap();
        assert!(generated == signal(tick));
        let mut sources = [generated; 2];
        if recording {
            sources[target] = take.sample(tick);
        }
        let moving = console(tick);
        let mounts = [
            Mount {
                at: vec3(-0.82, 0.48, 5.65),
                axes: Mat3::IDENTITY,
            },
            moving,
        ];
        for i in 0..2 {
            let sample = recipe.apply(names[i], sources[i]);
            if i != target {
                assert!(sample == generated);
            }
            views[i].refresh(sample.playback());
            if retire[i] {
                ids[i] = world.mounts.replace(ids[i], views[i].assembly()).unwrap();
            }
            views[i].pose(world.mounts.get_mut(ids[i]).unwrap(), mounts[i].parent());
        }
        for (old_ids, previous) in &pending {
            for i in 0..2 {
                let hit = &previous[i];
                assert_eq!(
                    hit.resolve(&ids[i], &views[i].frame).is_some(),
                    ids[i] == old_ids[i]
                );
            }
        }
        world.extract(&POOL, &input(tick));
        let mesh = &mut world.output.mesh;
        for i in 0..2 {
            assert!(mesh.set_mounted_materials(ids[i], Some(views[i].panel.materials())));
            mounts[i].guard(mesh, &views[i].frame);
            recipe.append(names[i], sources[i], mounts[i], mesh);
        }
        let cameras = [
            Camera {
                eye: vec3(-0.41, 1.46, 4.76),
                target: vec3(-0.41, 0.51, 5.65),
                fov_y: 0.82,
            },
            mounts[target].cameras()[1],
        ];
        let sun = Sun {
            direction: vec3(-0.65, 0.5, -0.32).normalize(),
            time: tick as f32 / 60.,
            speed: POOL.speed,
            shaft: [0.; 4],
            bend: Default::default(),
        };
        let images = render(label, (mesh, sun), &cameras, &mut [sky, &mut film]);
        match label {
            "first" => original = Some(images),
            "replay" => assert!(Some(images) == original, "replay mismatch"),
            _ => {}
        }
        // Retain a hit on each occurrence. Bindings can change before delivery.
        pending.push((
            ids,
            [0, 1].map(|i| {
                let frame = &views[i].frame;
                let point =
                    mounts[i].point(frame.anchor("strip-1").unwrap().cap_mm(frame).unwrap());
                let eye = cameras[0].eye;
                mounts[i].pick(frame, ids[i], eye, point - eye).unwrap()
            }),
        ));
        println!("{label} tick={tick} epoch={epoch} recipe={choice} target={} recording={recording} retired={retire:?}", names[target]);
    }
}

#[test]
fn observer_sees_entire_fold_across_the_scored_interval() {
    let mount = Mount {
        at: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let lens = mount.cameras()[1].matrix(16. / 9.);
    for document in [
        include_str!("../../../recipes/a.json"),
        include_str!("../../../recipes/b.json"),
    ] {
        let mut relation = relationship::Relationship::compile(document).unwrap();
        let mut mesh = Mesh::default();
        let mark = mesh.geometry_mark();
        for tick in 114..474 {
            mesh.rewind_geometry(mark);
            relation.append("orbiting", signal(tick), mount, &mut mesh);
            for vertex in &mesh.geometry.vertices {
                let p = lens.project_point3(Vec3::from_slice(&vertex.position));
                assert!(p.x.abs().max(p.y.abs()) < 1., "clipping at {tick}: {p}");
            }
        }
    }
}
