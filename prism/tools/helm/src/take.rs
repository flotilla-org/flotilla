//! One recording drives a moving launch and a stationary inspection bench.
use super::*;
use prism_panels::MountedPanel;
use prism_world::Assembly;
use std::collections::BTreeMap;

pub(super) struct Recording(BTreeMap<u64, Sample>);

impl Recording {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        let mut samples = BTreeMap::new();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let tick = fields
                .next()
                .ok_or("missing tick")?
                .parse()
                .map_err(|_| "bad tick")?;
            let mut sample = Sample {
                faders: [0.; 6],
                pads: [0.; 15],
            };
            for value in sample.faders.iter_mut().chain(&mut sample.pads) {
                let raw = fields
                    .next()
                    .ok_or("missing port")?
                    .parse::<u8>()
                    .map_err(|_| "bad port")?;
                if raw > 127 {
                    return Err("port outside 0..127");
                }
                *value = f32::from(raw) / 127.;
            }
            if fields.next().is_some() || samples.insert(tick, sample).is_some() {
                return Err("extra port or duplicate tick");
            }
        }
        if ![114, 122, 138]
            .iter()
            .all(|tick| samples.contains_key(tick))
        {
            return Err("expected observations at ticks 114, 122 and 138");
        }
        Ok(Self(samples))
    }

    pub(super) fn sample(&self, tick: u64) -> Sample {
        *self.0.range(..=tick).next_back().unwrap().1
    }

    pub(super) fn frame(&self, tick: u64) -> Frame {
        self.sample(tick).playback()
    }
}

pub(super) fn bench() -> Sea {
    let mut scene = Sea {
        last: Some(114),
        ..Sea::default()
    };
    let mesh = &mut scene.world.output.mesh;
    for (x, z) in [(-2., -2.), (-2., 2.), (2., 2.), (2., -2.)] {
        mesh.vertex(vec3(x, -0.2, z), Vec3::Y, Vec3::splat(0.38), 0.8, 0., 0.);
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    scene
}

pub(super) fn verify(
    take: &Recording,
    shoot: &mut impl FnMut(&str, &Sea, &[Camera]) -> Vec<Vec<u8>>,
) {
    let mut sea = Sea::default();
    let mut desk = bench();
    let eye = [Camera {
        eye: vec3(0., 1., -0.02),
        target: Vec3::ZERO,
        fov_y: 0.84,
    }];
    let bare = shoot("bare", &desk, &eye);
    let start = sea.at(114);
    let stock = shoot("hull", &sea, &start.cameras());
    let live = signal(114).playback();
    let mut panel = MountedPanel::articulated(live.clone(), Vec3::ZERO, 360. * MM);
    let source = panel.source().clone();
    let id = desk
        .world
        .output
        .mesh
        .assemblies
        .mount(
            "console",
            Assembly {
                source: source.clone(),
                translation: Vec3::ZERO,
                palette: panel.poses().to_vec(),
                contacts: Default::default(),
            },
        )
        .unwrap();
    let mut update = |desk: &mut Sea, frame: &Frame| {
        assert!(panel.refresh(frame));
        let mesh = &mut desk.world.output.mesh;
        let instance = mesh.assemblies.get_mut(id).unwrap();
        assert!(std::sync::Arc::ptr_eq(&source, &instance.source));
        instance.palette.clone_from_slice(panel.poses());
        assert!(mesh.set_mounted_materials(id, Some(panel.materials())));
    };
    update(&mut desk, &live);
    let live_desk = shoot("bench-live", &desk, &eye);
    let mark = sea.world.output.mesh.geometry_mark();
    start.attach(&mut sea.world.output.mesh, &live);
    let live_ship = shoot("ship-live", &sea, &start.cameras());
    sea.world.output.mesh.rewind_geometry(mark);

    let first = take.frame(114);
    update(&mut desk, &first);
    let recorded = shoot("bench-recorded", &desk, &eye);
    assert!(recorded != live_desk);
    // At this lens the rightmost edge of the plate is left of x=880.
    // The receiver below it lies in shadow at x=930 and in sun at x=320.
    let pixel = |x: usize| (360 * SIZE[0] as usize + x) * 4;
    assert!(recorded[0][pixel(930)] < bare[0][pixel(930)]);
    assert_eq!(recorded[0][pixel(320)], bare[0][pixel(320)]);
    let mut rebuilt = bench();
    first.append(&mut rebuilt.world.output.mesh, Vec3::ZERO, 360. * MM);
    assert!(shoot("bench-rebuilt", &rebuilt, &eye) == recorded);
    start.attach(&mut sea.world.output.mesh, &first);
    let both = shoot("ship-recorded", &sea, &start.cameras());
    assert!(both.iter().zip(&live_ship).all(|(a, b)| a != b));

    // The observer still sees 114 while the primary and the bench advance.
    let later = sea.at(122);
    let next = take.frame(122);
    later.attach(&mut sea.world.output.mesh, &next);
    let primary = shoot("primary", &sea, &later.cameras()[..1]);
    update(&mut desk, &next);
    assert!(shoot("bench-next", &desk, &eye) != recorded);
    const LIVE: u64 = 1;
    const SHIP: u64 = 2;
    const BENCH: u64 = 3;
    const AFTER_SEEK: u64 = 4;
    let camera = start.cameras()[1];
    let cap = first.anchor("strip-2").unwrap();
    let point = start.point(cap.cap_mm(&first).unwrap());
    let matrix = camera.matrix(SIZE[0] as f32 / SIZE[1] as f32);
    let screen = matrix.project_point3(point);
    let ray = matrix
        .inverse()
        .project_point3(vec3(screen.x, screen.y, 0.5))
        - camera.eye;
    let hit = start.pick(&first, SHIP, camera.eye, ray).unwrap();
    assert!(start.pick(&next, SHIP, camera.eye, ray).is_none_or(|h| h
        .resolve(&SHIP, &next)
        .unwrap()
        .0
        != "strip-2"));
    let (name, mm) = hit.resolve(&SHIP, &next).unwrap();
    assert_eq!(name, "strip-2");
    assert_eq!(mm, cap.cap_mm(&next).unwrap());
    assert_ne!(mm, cap.cap_mm(&first).unwrap());
    let bench_eye = eye[0].eye;
    let desk_hit = next
        .pick_cap_mm(
            BENCH,
            (bench_eye / MM).to_array(),
            (Vec3::from(mm) - bench_eye / MM).to_array(),
        )
        .unwrap();
    assert_eq!(desk_hit.resolve(&BENCH, &next).unwrap(), (name, mm));
    assert!(hit.resolve(&LIVE, &live).is_none());
    assert!(hit.resolve(&BENCH, &next).is_none());

    let end = sea.at(138);
    let last = take.frame(138);
    end.attach(&mut sea.world.output.mesh, &last);
    let solo = shoot("end", &sea, &end.cameras()[..1]);
    let mut control = Sea::default();
    let other = control.at(114);
    other.attach(&mut control.world.output.mesh, &first);
    let middle = control.at(122);
    middle.attach(&mut control.world.output.mesh, &next);
    assert!(shoot("paired", &control, &middle.cameras())[0] == primary[0]);
    let final_mount = control.at(138);
    final_mount.attach(&mut control.world.output.mesh, &last);
    assert!(shoot("paired-end", &control, &final_mount.cameras())[0] == solo[0]);
    assert!(sea.world.fluid == control.world.fluid);

    let rewind = sea.at(114);
    let again = take.frame(114);
    assert!(hit.resolve(&AFTER_SEEK, &again).is_none());
    let mark = sea.world.output.mesh.geometry_mark();
    rewind.attach(&mut sea.world.output.mesh, &again);
    assert!(shoot("ship-seek", &sea, &rewind.cameras()) == both);
    update(&mut desk, &again);
    assert!(shoot("bench-seek", &desk, &eye) == recorded);
    update(&mut desk, &live);
    assert!(shoot("bench-reset", &desk, &eye) == live_desk);
    let mesh = &mut desk.world.output.mesh;
    assert!(mesh.set_mounted_materials(id, None));
    mesh.assemblies.remove(id).unwrap();
    assert!(shoot("bench-removed", &desk, &eye) == bare);
    sea.world.output.mesh.rewind_geometry(mark);
    rewind.attach(&mut sea.world.output.mesh, &live);
    assert!(shoot("ship-reset", &sea, &rewind.cameras()) == live_ship);
    sea.world.output.mesh.rewind_geometry(mark);
    assert!(shoot("ship-removed", &sea, &rewind.cameras()) == stock);
    println!("Recording, delayed pick, observer removal, seek and reset passed.");
}

#[test]
fn port_order_hold_and_seek() {
    let text = include_str!("../take.txt");
    let take = Recording::parse(text).unwrap();
    let strip = |tick| {
        let frame = take.frame(tick);
        let strip = frame.layout().ids().position(|id| id == "strip-2").unwrap();
        frame.readings()[strip].position.unwrap()
    };
    assert_eq!(strip(137), 96. / 127.);
    assert_eq!(strip(138), 111. / 127.);
    assert_eq!(strip(114), 24. / 127.);
    assert!(Recording::parse(&text.repeat(2)).is_err());
    assert!(Recording::parse(&text.replace("127", "128")).is_err());
    assert!(Recording::parse("114 2").is_err());
}
