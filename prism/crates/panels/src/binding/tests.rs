use super::*;

const SOURCE: &str = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
    {"id":"level","part":"strip","x":-40,"tint":"cyan"},
    {"id":"alert","part":"key","x":50,"z":30,"tint":"amber"},
    {"id":"mute","part":"key","x":50,"z":-30,"tint":"cyan"}]}"#;
const ALTERNATE: &str = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
    {"id":"alert","part":"key","x":-120,"z":0,"tint":"cyan"},
    {"id":"level","part":"strip","x":105,"tint":"amber"}]}"#;

fn layout(text: &str) -> Arc<Layout> {
    Layout::parse(text).unwrap().into()
}

fn bind(layout: Arc<Layout>) -> Binding<usize> {
    Binding::new(layout, |id, _| {
        ["mute", "level", "alert"]
            .iter()
            .position(|&port| port == id)
    })
    .unwrap()
}

#[test]
fn change_appearance_and_source_without_resampling() {
    let original = layout(SOURCE);
    let live = bind(original.clone());
    let recorded = [
        Reading::linked(Some(1.)),
        Reading {
            position: Some(0.25),
            light: None,
        },
        Reading {
            position: None,
            light: Some(0.75),
        },
    ];
    let mut reads = 0;
    let held = live.sample(|&i| {
        reads += 1;
        recorded[i]
    });
    drop(live);
    let alternate = layout(ALTERNATE);
    let projection = held.projection(alternate.clone()).unwrap();
    let delayed = projection.apply(&held).unwrap();
    assert_eq!(reads, 3);
    assert_eq!(delayed.readings(), [recorded[2], recorded[1]]);
    assert_eq!(held.readings(), [recorded[1], recorded[2], recorded[0]]);
    for incompatible in ["missing", "mute"] {
        let wrong_strip = layout(&ALTERNATE.replace("level", incompatible));
        assert!(held.projection(wrong_strip).is_err());
    }
    let reparsed = bind(layout(SOURCE)).sample(|&i| recorded[i]);
    assert!(projection.apply(&reparsed).is_none());
    drop(projection);

    // Replay advances through a gap while no alternate view is mounted.
    let playback = Binding::new(original, |id, _| Some(id.to_owned())).unwrap();
    let gap = playback.sample(|_| Reading::linked(Some(f32::NAN)));
    let resumed = gap.projection(alternate.clone()).unwrap();
    assert_eq!(
        resumed.apply(&gap).unwrap().readings(),
        [Reading::default(); 2]
    );
    let replay = playback.sample(|id| match id.as_str() {
        "alert" => recorded[2],
        "level" => recorded[1],
        "mute" => recorded[0],
        _ => unreachable!(),
    });
    let restored = resumed.apply(&replay).unwrap();
    assert_eq!(restored.readings(), delayed.readings());
    assert_eq!(held.readings(), replay.readings());

    #[cfg(feature = "render")]
    {
        let mesh = |f: &Frame| {
            let mut mesh = prism_world::Mesh::default();
            f.append(&mut mesh, glam::Vec3::ZERO, 0.36);
            mesh
        };
        let direct = bind(alternate).sample(|&i| recorded[i]);
        assert_ne!(mesh(&held), mesh(&delayed));
        assert_eq!(mesh(&delayed), mesh(&direct));
        assert_eq!(mesh(&restored), mesh(&direct));
        assert_eq!(mesh(&held), mesh(&replay));
    }
}

#[test]
fn feedback_changes_only_known_lights_and_leaves_source_untouched() {
    let captured = bind(layout(SOURCE)).sample(|&port| Reading {
        position: Some(0.25),
        light: (port != 1).then_some(0.8),
    });
    let mut calls = 0;
    let mapped = captured.map_lights(|id, part, _| {
        calls += 1;
        assert_eq!(part, Part::Key);
        if id == "alert" {
            2.
        } else {
            f32::NAN
        }
    });
    assert_eq!(calls, 2);
    assert_eq!(
        mapped
            .readings()
            .iter()
            .map(|v| v.light)
            .collect::<Vec<_>>(),
        [None, Some(1.), None]
    );
    assert!(mapped.readings().iter().all(|r| r.position == Some(0.25)));
    assert_eq!(captured.readings()[1].light, Some(0.8));
    assert_eq!(captured.readings()[2].light, Some(0.8));
}

#[cfg(feature = "render")]
#[test]
fn a_rejected_replacement_cannot_partially_recolour_a_held_panel() {
    use glam::Vec3;
    use prism_world::Mesh;
    let tick = bind(layout(SOURCE)).sample(|_| Reading::linked(Some(0.25)));
    let make = |doc: &str| tick.projection(layout(doc)).unwrap().apply(&tick).unwrap();
    let mut mesh = Mesh::default();
    let mut retained = tick.clone().retain(&mut mesh, Vec3::ZERO, 1.);
    let mut original = Mesh::default();
    tick.clone().retain(&mut original, Vec3::ZERO, 1.);
    let changed = SOURCE.replace("cyan", "amber");
    for incompatible in [
        changed.replace("-30", "-55"),
        changed.replace(r#""controls":"#, r#""divider":10,"controls":"#),
        ALTERNATE.to_string(),
    ] {
        assert!(!retained.refresh(&mut mesh, &make(&incompatible)));
        assert_eq!(mesh, original);
    }
    let warm = make(&changed);
    assert!(retained.refresh(&mut mesh, &warm));
    let mut fresh = Mesh::default();
    warm.retain(&mut fresh, Vec3::ZERO, 1.);
    assert_eq!(mesh, fresh);
    assert_ne!(mesh, original);
    assert!(retained.refresh(&mut mesh, &tick));
    assert_eq!(mesh, original);
}

#[test]
fn cap_follows_observed_motion_in_the_selected_layout() {
    let source = bind(layout(SOURCE));
    let sample = |level| {
        source.sample(|&i| Reading {
            position: [None, level, Some(1.)][i],
            light: Some(1.),
        })
    };
    let held = sample(Some(0.25));
    let level = held.anchor("level").unwrap();
    let alert = held.anchor("alert").unwrap();
    assert_eq!(level.cap_mm(&held), Some([-40., 11., -36.]));
    assert_eq!(alert.cap_mm(&held), Some([50., 5.5, 30.]));
    assert_eq!(level.cap_mm(&sample(None)), None);
    assert_eq!(level.cap_mm(&sample(Some(0.75))), Some([-40., 11., 36.]));
    let view = held.projection(layout(ALTERNATE)).unwrap();
    let swapped = view.apply(&held).unwrap();
    assert!(swapped.anchor("mute").is_none());
    assert_eq!(level.cap_mm(&swapped), None);
    let moved = swapped.anchor("level").unwrap();
    assert_eq!(moved.cap_mm(&swapped), Some([105., 11., -36.]));
    drop(view);
    assert_eq!(level.cap_mm(&held), Some([-40., 11., -36.]));
    #[cfg(feature = "render")]
    {
        for (frame, anchor) in [(&held, level), (&swapped, moved)] {
            let origin = glam::vec3(1., 2., 3.);
            let mut mesh = prism_world::Mesh::default();
            frame.append(&mut mesh, origin, 3.6);
            let p = origin + glam::Vec3::from(anchor.cap_mm(frame).unwrap()) * 0.01;
            // Four corners of the illuminated stripe are centred above the cap.
            let corners = mesh
                .geometry
                .vertices
                .iter()
                .filter(|v| {
                    let v = glam::Vec3::from_slice(&v.position) - p;
                    (v.x.abs() - 0.095).abs() < 1e-5
                        && (v.z.abs() - 0.012).abs() < 1e-5
                        && (v.y - 0.0015).abs() < 1e-5
                })
                .count();
            assert_eq!(corners, 4);
        }
    }
}

#[test]
fn held_pick_follows_the_named_occurrence_only() {
    let source = bind(layout(SOURCE));
    let held = source.sample(|_| Reading::linked(Some(0.25)));
    let down = [0., -1., 0.];
    // Oblique ray into the level cap from above the control to its left.
    let origin = [-60., 31., -46.];
    let direction = [2., -2., 1.];
    let hit = held.pick_cap_mm((3, 7), origin, direction).unwrap();
    assert_eq!(hit.relief_mm(), 0.7);
    assert_eq!(hit.t(), 10.);
    let live = source.sample(|_| Reading::linked(Some(1.)));
    assert!(live.pick_cap_mm((3, 7), origin, direction).is_none());
    assert_eq!(
        hit.resolve(&(3, 7), &live),
        Some(("level", [-40., 11., 72.]))
    );
    assert_eq!(
        hit.resolve(&(3, 7), &held),
        Some(("level", [-40., 11., -36.]))
    );
    // Neighbour uses the same layout. Reusing the slot after removal is also stale.
    assert!(hit.resolve(&(4, 7), &live).is_none());
    assert!(hit.resolve(&(3, 8), &live).is_none());
    let lost = source.sample(|_| Reading::default());
    assert!(hit.resolve(&(3, 7), &lost).is_none());
    let alternate = held
        .projection(layout(ALTERNATE))
        .unwrap()
        .apply(&held)
        .unwrap();
    assert!(hit.resolve(&(3, 7), &alternate).is_none());
    let new = alternate
        .pick_cap_mm((3, 8), [105., 100., -36.], down)
        .unwrap();
    assert_eq!(
        new.resolve(&(3, 8), &alternate),
        Some(("level", [105., 11., -36.]))
    );
    let same = bind(layout(SOURCE)).sample(|_| Reading::linked(Some(0.25)));
    assert!(hit.resolve(&(3, 7), &same).is_none());
}

#[test]
fn contacts_are_front_facing_and_ambiguous_or_unobserved_caps_block_picks() {
    let down = [0., -1., 0.];
    let eye = [50., 20., 30.];
    let key = bind(layout(SOURCE)).sample(|_| Reading::linked(Some(1.)));
    let hit = key.pick_cap_mm(1, eye, down).unwrap();
    assert_eq!(hit.t(), 14.5);
    assert_eq!(hit.relief_mm(), 0.2);
    assert!(key.pick_cap_mm(1, [67., 20., 45.], down).is_some());
    assert!(key.pick_cap_mm(1, [67.1, 20., 45.], down).is_none());
    for dir in [
        [0.; 3],
        [0., 1., 0.],
        [0., -1., f32::NAN],
        [0., f32::NEG_INFINITY, 0.],
    ] {
        assert!(key.pick_cap_mm(1, eye, dir).is_none());
    }
    assert!(key.pick_cap_mm(1, [50., 4., 30.], down).is_none());
    let overlap = bind(layout(&SOURCE.replace("-30,", "30,")));
    assert!(overlap
        .sample(|_| Reading::linked(Some(1.)))
        .pick_cap_mm(1, eye, down)
        .is_none());
    let observe = |mute| overlap.sample(|&i| Reading::linked(if i == 0 { mute } else { Some(1.) }));
    assert!(observe(None).pick_cap_mm(1, eye, down).is_none());
    let raised = observe(Some(0.));
    let hit = raised.pick_cap_mm(1, eye, down).unwrap();
    assert_eq!(hit.resolve(&1, &raised).unwrap().0, "mute");
}
