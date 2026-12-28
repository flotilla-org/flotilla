//! Two occurrences of one publication over the Studio Pool terrace.
use super::*;
mod rehearsal;
use feed::Source;
use prism_world::{Recipe, STUDIO_POOL, TOUCH};

pub(super) static POOL: Recipe = Recipe {
    modules: &[&TOUCH],
    ..STUDIO_POOL
};

pub(super) fn input(tick: u64) -> Input<'static> {
    let mut state = [0.; 8];
    state[0] = tick as f32 / 60.;
    Input {
        state,
        ground: Ground::basin(),
        fingers: [(tick == 114).then_some([0., 3.]), None],
    }
}

fn console(tick: u64) -> Mount {
    let angle = (tick - 114) as f32 * 0.003;
    let axes = Mat3::from_rotation_y(angle);
    Mount {
        at: axes * vec3(0., 0.48, 5.65),
        axes,
    }
}

// A released touch must not be held until the next camera request.
fn release(world: &mut World) {
    world.advance_hidden(&POOL, &input(115), &[], &[], false);
}

pub(crate) fn verify(
    take: &take::Recording,
    device: &Device,
    sky: &mut dawn::Dawn,
    film: dawn::Film,
    render: &mut impl FnMut(&str, Scene, &[Camera], &mut [&mut dyn Layer]) -> Vec<Vec<u8>>,
) {
    if std::env::var_os("HELM_RELATIONSHIPS").is_some() {
        return rehearsal::run(take, sky, film, render);
    }
    feed::run(take, |feed| replay(feed, device, sky, film, render));
    println!("Pool replay, source switches, delayed picks, cancellation, observer return and worker shutdown passed.");
}

fn replay(
    feed: &mut feed::Feed,
    device: &Device,
    sky: &mut dawn::Dawn,
    mut film: dawn::Film,
    render: &mut impl FnMut(&str, Scene, &[Camera], &mut [&mut dyn Layer]) -> Vec<Vec<u8>>,
) {
    #[cfg(feature = "window")]
    stack::check_conflicts(device, sky, &mut film);
    let live = feed.sample(114);
    let mut world = World::default();
    // The stationary reference keeps its original sample and the old host name.
    let fixed = world.mounts.mount("published", live.assembly()).unwrap();
    live.pose(
        world.mounts.get_mut(fixed).unwrap(),
        Mat4::from_translation(vec3(-0.82, 0.48, 5.65)),
    );
    let mut draw = |name: &str,
                    world: &mut World,
                    tick: u64,
                    snap: Option<&Snapshot>,
                    cameras: &[Camera],
                    layers: &mut [&mut dyn Layer]| {
        let mount = console(tick);
        let posed = snap.map(|sample| {
            let id = world.mounts.resolve("orbiting").unwrap();
            sample.pose(world.mounts.get_mut(id).unwrap(), mount.parent());
            (id, sample)
        });
        world.extract(&POOL, &input(tick));
        let mesh = &mut world.output.mesh;
        assert!(mesh.set_mounted_materials(fixed, Some(live.panel.materials())));
        if let Some((id, sample)) = posed {
            assert!(mesh.set_mounted_materials(id, Some(sample.panel.materials())));
            mount.guard(mesh, &sample.frame);
        }
        let sun = Sun {
            direction: vec3(-0.65, 0.5, -0.32).normalize(),
            time: tick as f32 / 60.,
            speed: POOL.speed,
            shaft: [0.; 4],
            bend: Default::default(),
        };
        render(name, (mesh, sun), cameras, layers)
    };

    let mount = console(114);
    let cameras = mount.cameras();
    let cap = live.frame.anchor("strip-2").unwrap();

    let baseline = draw(
        "baseline",
        &mut world,
        114,
        None,
        &cameras,
        &mut [sky, &mut film],
    );
    let top = [Camera {
        eye: mount.at + vec3(0., 1., -0.02),
        target: mount.at,
        fov_y: 0.84,
    }];
    let bare = draw(
        "terrace",
        &mut world,
        114,
        None,
        &top,
        &mut [sky, &mut film],
    );
    let moving = world.mounts.mount("orbiting", live.assembly()).unwrap();
    let generated = draw(
        "live",
        &mut world,
        114,
        Some(&live),
        &cameras,
        &mut [sky, &mut film],
    );
    let eye = cameras[1].eye;
    let live_point = mount.point(cap.cap_mm(&live.frame).unwrap());
    let pending = mount
        .pick(
            &live.frame,
            (moving, feed.generation()),
            eye,
            live_point - eye,
        )
        .unwrap();
    feed.select(Source::Recording);
    let first = feed.sample(114);
    let generation = feed.generation();
    assert!(pending
        .resolve(&(moving, generation), &first.frame)
        .is_none());
    let point = mount.point(cap.cap_mm(&first.frame).unwrap());
    let shaded = draw(
        "shadow",
        &mut world,
        114,
        Some(&first),
        &top,
        &mut [sky, &mut film],
    );
    let pixel = |x: usize| (360 * SIZE[0] as usize + x) * 4;
    // At 1 m the plate ends before x=880. The shadow extends to its right.
    assert!(shaded[0][pixel(930)] < bare[0][pixel(930)]);
    assert_eq!(shaded[0][pixel(320)], bare[0][pixel(320)]);
    let mut probe = depth::Probe::new(device, film, point);
    let recorded = draw(
        "recorded",
        &mut world,
        114,
        Some(&first),
        &cameras,
        &mut [sky, &mut probe],
    );
    assert!(generated.iter().zip(&recorded).all(|(a, b)| a != b));
    let mut cover = depth::Cover::new(device, point, cameras[1].eye);
    draw(
        "covered",
        &mut world,
        114,
        Some(&first),
        &cameras,
        &mut [sky, &mut cover, &mut probe],
    );
    assert_eq!(
        probe.contacts(device, mount, &first.frame),
        [true, true, true, false]
    );
    let mut film = probe.into_film();

    // A click belongs to the retained close-up, even after it stops drawing.
    let delayed = |m: Mount, frame: &Frame| m.pick(frame, (moving, generation), eye, point - eye);
    let hit = delayed(mount, &first.frame).unwrap();
    assert!(hit.resolve(&(fixed, generation), &first.frame).is_none());
    release(&mut world);
    let mut solo = vec![];
    for tick in [122, 138] {
        let snap = feed.sample(tick);
        let later = console(tick);
        assert!(delayed(later, &snap.frame).is_none_or(|stale| stale
            .resolve(&(moving, generation), &snap.frame)
            .unwrap()
            .0
            != "strip-2"));
        let (id, pos) = hit
            .resolve(&(moving, feed.generation()), &snap.frame)
            .unwrap();
        assert_eq!(id, "strip-2");
        assert_eq!(pos, cap.cap_mm(&snap.frame).unwrap());
        assert!(point.distance(later.point(pos)) > 0.1);
        solo.push(draw(
            &format!("solo-{tick}"),
            &mut world,
            tick,
            Some(&snap),
            &later.cameras()[..1],
            &mut [sky, &mut film],
        ));
    }
    // An in-flight recording reply and both old picks must be refused even though
    // the mount and geometry survive. Return the observer on the current tick.
    feed.issue(138);
    feed.select(Source::Generated);
    assert!(feed.receive().is_none());
    let resumed = feed.sample(138);
    let key = (moving, feed.generation());
    assert!(hit.resolve(&key, &resumed.frame).is_none());
    assert!(pending.resolve(&key, &resumed.frame).is_none());
    assert!(resumed.frame.readings() == signal(138).playback().readings());
    let returned = draw(
        "resumed",
        &mut world,
        138,
        Some(&resumed),
        &console(138).cameras(),
        &mut [sky, &mut film],
    );
    assert!(returned[0] != solo[1][0]);
    let returned_mount = console(138);
    let eye = returned_mount.cameras()[1].eye;
    let target = returned_mount.point(cap.cap_mm(&resumed.frame).unwrap());
    let fresh = returned_mount
        .pick(&resumed.frame, key, eye, target - eye)
        .unwrap();
    let again = feed.sample(138);
    assert_eq!(
        fresh
            .resolve(&(moving, feed.generation()), &again.frame)
            .unwrap()
            .0,
        "strip-2"
    );
    assert!(
        draw(
            "resumed-solo",
            &mut world,
            138,
            Some(&again),
            &console(138).cameras()[..1],
            &mut [sky, &mut film]
        )[0] == returned[0]
    );
    let fluid = std::mem::take(&mut world.fluid);
    assert_eq!(fluid.strikes.len(), 1, "{:?}", fluid.strikes);
    feed.select(Source::Recording);
    let seek = feed.sample(114);
    assert!(fresh
        .resolve(&(moving, feed.generation()), &seek.frame)
        .is_none());
    assert!(hit
        .resolve(&(moving, feed.generation()), &seek.frame)
        .is_none());
    assert!(
        draw(
            "seek",
            &mut world,
            114,
            Some(&seek),
            &cameras,
            &mut [sky, &mut film]
        ) == recorded
    );
    release(&mut world);
    for (tick, single) in [122, 138].into_iter().zip(solo) {
        let snap = feed.sample(tick);
        let both = draw(
            &format!("pair-{tick}"),
            &mut world,
            tick,
            Some(&snap),
            &console(tick).cameras(),
            &mut [sky, &mut film],
        );
        assert!(both[0] == single[0]);
        if tick == 138 {
            assert!(both.iter().zip(&returned).all(|(old, new)| old != new));
        }
    }
    assert!(world.fluid == fluid);
    let low = [Camera {
        eye: vec3(0., 0.32, 2.1),
        target: vec3(0., 0., 5.65),
        fov_y: 0.7,
    }];
    let [dark, bright] = [("dark", 0.), ("bright", 1.)].map(|(name, value)| {
        let mut sample = feed.sample(114);
        sample.refresh(
            first
                .frame
                .map_lights(|id, _, v| if id == "strip-2" { value } else { v }),
        );
        draw(
            name,
            &mut world,
            114,
            Some(&sample),
            &low,
            &mut [sky, &mut film],
        )
        .pop()
        .unwrap()
    });
    // The terrace ends above row 460 in this lens. Only water lies below it.
    let water = (SIZE[0] * 460 * 4) as usize;
    assert!(dark[water..] != bright[water..]);
    assert!(sky.reflections.get() > 0);
    // Close with a reply blocked in send. Detachment must not depend on reading it.
    feed.issue(122);
    assert!(world.output.mesh.set_mounted_materials(moving, None));
    world.mounts.remove(moving).unwrap();
    assert!(
        draw(
            "removed",
            &mut world,
            114,
            None,
            &cameras,
            &mut [sky, &mut film]
        ) == baseline
    );
    assert!(world.output.mesh.assemblies.get(moving).is_none());
    assert!(world.output.mesh.assemblies.get(fixed).is_some());
}

#[test]
fn release_between_views_prevents_a_second_strike() {
    let [held, released] = [false, true].map(|send_release| {
        let mut world = World::default();
        world.advance_hidden(&POOL, &input(114), &[], &[], false);
        if send_release {
            release(&mut world);
        }
        world.advance_hidden(&POOL, &input(122), &[], &[], true);
        world.fluid.strikes.len()
    });
    assert_eq!((held, released), (2, 1));
}

#[test]
fn a_second_occurrence_cannot_move_or_retire_the_first() {
    let snap = Snapshot::new(signal(114).playback());
    let mut world = World::default();
    let fixed = world.mounts.mount("published", snap.assembly()).unwrap();
    let original = world.mounts.get(fixed).unwrap().palette[0].transform;
    let moving = world.mounts.mount("orbiting", snap.assembly()).unwrap();
    snap.pose(world.mounts.get_mut(moving).unwrap(), console(138).parent());
    assert_ne!(
        world.mounts.get(moving).unwrap().palette[0].transform,
        original
    );
    world.mounts.remove(moving).unwrap();
    assert_eq!(
        world.mounts.get(fixed).unwrap().palette[0].transform,
        original
    );
    assert_eq!(world.mounts.resolve("published"), Some(fixed));
}
