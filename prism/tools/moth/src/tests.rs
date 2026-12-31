use super::*;
use crate::layout::*;
use glam::{vec2, vec3};

#[test]
fn projected_picks() {
    let s = Instrument::new(1);
    for aspect in [1., 1.6, 2.] {
        for yaw in [-0.8, 0., 1.4] {
            let v = View {
                yaw,
                ..Default::default()
            };
            let m = clip().matrix(v.camera(aspect), aspect, 0., false);
            for (&k, p) in &s.layout {
                let q = m.project_point3(vec3(p.centre.x, 0.19, p.centre.y));
                let uv = vec2(q.x, -q.y) * 0.5 + 0.5;
                assert_eq!(s.pick(v.point(uv, aspect, 0.19)), Some(k));
            }
        }
    }
}

#[test]
fn editable_from_blank() {
    let mut s = Instrument::new(0);
    assert!(s.layout.is_empty());
    s.begin(vec2(-5., 2.), 1.7, false);
    s.extend(vec2(5., 2.));
    assert!(!s.layout.is_empty());
    let k = *s.layout.keys().next().unwrap();
    let p = s.layout[&k].centre;
    s.play(k, p);
    s.bind(1);
    let setting = s.value(k);
    s.begin(p, 1., true);
    assert!(!s.layout.contains_key(&k));
    s.undo();
    assert_eq!(s.channel(1), setting);
    assert_eq!(s.routes[1], Some(k));
    s.undo();
    assert!(s.layout.is_empty());
}

#[test]
fn stress_local_fit() {
    let mut s = Instrument::new(1);
    let k = s
        .layout
        .keys()
        .copied()
        .find(|k| k.0 < 0 && s.layout[k].kind == Kind::Vertical)
        .unwrap();
    s.play(k, s.layout[&k].centre + vec2(0., 0.17));
    s.bind(0);
    let initial = s.layout.clone();
    let value = s.channel(0);
    let mut changes = 0;
    let mut total = 0;
    let mut peak = 0;
    for i in 0..512 {
        let t = i as f32 * 0.103;
        let p = vec2(4.15 + 1.9 * t.sin(), 2.3 * (t * 1.41).cos());
        let before = s.layout.clone();
        if i % 16 == 0 {
            s.begin(p, 0.84, i % 32 == 0);
        } else {
            s.extend(p);
        }
        assert_eq!(s.layout, fit(&s.wax));
        let lost = before.keys().filter(|k| !s.layout.contains_key(k)).count();
        let new = s.layout.keys().filter(|k| !before.contains_key(k)).count();
        changes += lost + new;
        peak = peak.max(lost + new);
        total += before.len();
        for (id, part) in &initial {
            if id.0 < 0 {
                assert_eq!(Some(part), s.layout.get(id));
            }
        }
        assert_eq!(s.routes[0], Some(k));
        assert_eq!(s.channel(0), value);
    }
    eprintln!(
        "512 samples, {changes} adds+removes, peak {peak}, {total} prior control observations"
    );
}

#[test]
fn repeatable() {
    let mut a = Instrument::new(1);
    let mut b = Instrument::new(1);
    let start = a.layout.clone();
    for f in 0..180 {
        a.demo(f);
        b.demo(f);
        assert_eq!(a.layout, b.layout);
        assert_eq!(a.phase, b.phase);
        if [51, 81, 96, 140, 159].contains(&f) {
            eprintln!(
                "frame {f}: {} controls, {} original IDs, speed {}",
                a.layout.len(),
                a.layout.keys().filter(|k| start.contains_key(k)).count(),
                a.channel(0)
            );
        }
    }
    assert_eq!(a.layout, start);
    assert_eq!(a.wax.0, crate::shape::preset(1).0);
}

#[test]
fn pulse_keeps_the_authored_board_playable() {
    let mut s = Instrument::new(1);
    let k = s.routes[0].unwrap();
    let part = s.layout[&k];
    let v = View {
        pulse: true,
        ..Default::default()
    };
    let m = clip().matrix(v.camera(1.6), 1.6, 0., false);
    let q = m.project_point3(vec3(part.centre.x, 0.19, part.centre.y));
    let uv = vec2(q.x, -q.y) * 0.5 + 0.5;
    let p = v.point(uv, 1.6, 0.19);
    assert_eq!(s.pick(p), Some(k));
    s.play(k, p);
    let value = s.channel(0);
    let board = s.layout.clone();
    let mut mesh = vec![];
    crate::rotor::rotor(&mut mesh, &s);
    let rest = mesh.clone();
    s.bands = pulse::fixture(0.08);
    crate::rotor::rotor(&mut mesh, &s);
    assert_ne!(mesh, rest);
    s.begin(vec2(-5., 2.), 1., true);
    s.undo();
    assert_eq!(s.channel(0), value);
    assert_eq!(s.layout, board);
    s.bands = glam::Vec3::ZERO;
    crate::rotor::rotor(&mut mesh, &s);
    assert_eq!(mesh, rest);
}

#[test]
fn travelling_seats_and_return_to_drawing() {
    for bank in [0, 1] {
        let mut s = Instrument::new(1);
        let k = s.routes[0].unwrap();
        s.play(k, s.layout[&k].centre + vec2(0., 0.13));
        let value = s.channel(0);
        let layout = s.layout.clone();
        let flight = flight::Flight::new(&s, bank);
        for f in 0..=96 {
            let t = f as f32 / 8.;
            let pose = flight.sample(&mut s, t, pulse::fixture(t));
            if f == 0 || f >= 94 {
                assert_eq!(s.layout, layout);
            }
            let v = View {
                pose,
                pulse: true,
                ..View::default()
            };
            let m = clip().matrix(v.camera(1.6), 1.6, 0., false);
            for (&id, part) in &s.layout {
                let p = pose.offset + pose.axis * part.centre.x + pose.axis.perp() * part.centre.y;
                let q = m.project_point3(vec3(p.x, 0.19 * pose.scale(), p.y));
                let uv = vec2(q.x, -q.y) * 0.5 + 0.5;
                assert_eq!(s.pick(v.point(uv, 1.6, 0.19)), Some(id));
            }
        }
        flight.restore(&mut s);
        assert_eq!(s.layout, layout);
        assert_eq!(s.channel(0), value);
        assert_eq!(s.routes[0], Some(k));
        assert_eq!(s.wax.0, crate::shape::preset(1).0);
    }
}

#[test]
fn symbols_are_editable() {
    for preset in 3..=8 {
        let mut s = Instrument::new(preset);
        let initial = s.layout.clone();
        assert!(!initial.is_empty());
        let p = initial.values().next().unwrap().centre;
        s.begin(p, 0.65, true);
        assert_ne!(s.layout, initial);
        s.undo();
        assert_eq!(s.layout, initial);
    }
}

#[test]
fn only_the_edge_changes_the_instrument() {
    for bank in [0, 1] {
        let mut s = Instrument::new(1);
        let home = s.layout.clone();
        let trip = flight::Flight::new(&s, bank);
        let mut seen = Layout::new();
        let mut occupied = std::collections::BTreeMap::new();
        let mut peak = 0;
        let mut minimum = usize::MAX;
        let mut emerging = 0;
        let mut returning = 0;
        for frame in 0..=288 {
            let t = frame as f32 / 24.;
            let before = s.layout.clone();
            let pose = trip.sample(&mut s, t, pulse::fixture(t));
            peak = peak.max(s.layout.len());
            minimum = minimum.min(s.layout.len());
            for &id in before.keys() {
                // No already seated part can disappear while its corners still fit.
                if clearance(&s.wax, pose.extent, id) > 0.18 {
                    assert!(s.layout.contains_key(&id));
                }
            }
            for (&id, &part) in &s.layout {
                let Id(x, y, w, h) = id;
                if let Some(old) = seen.insert(id, part) {
                    assert_eq!(old, part);
                    if !before.contains_key(&id) {
                        returning += 1;
                    }
                }
                for i in x..x + w {
                    for j in y..y + h {
                        if let Some(old) = occupied.insert((i, j), id) {
                            assert_eq!(old, id);
                        }
                    }
                }
                let g = s.size(id);
                assert!(g > 0. && g <= 1.);
                if g < 1. {
                    emerging += 1;
                    assert!(clearance(&s.wax, pose.extent, id) < 0.461);
                }
            }
        }
        assert_eq!(s.layout, home);
        assert!(peak > 120 && minimum < 12 && returning > 0 && emerging > 0);
        eprintln!("bank {bank}: {minimum}..{peak} seats, {returning} returns, {emerging} partial observations");
    }
}

#[test]
fn bass_exposes_more_board_without_replacing_controls() {
    let mut s = Instrument::new(1);
    let trip = flight::Flight::new(&s, 0);
    let rest = trip.sample(&mut s, 3., glam::Vec3::ZERO);
    let old = s.layout.clone();
    let old_growth = s.growth.clone();
    let accent = trip.sample(&mut s, 3., glam::Vec3::X);
    assert_eq!(accent.extent, rest.extent);
    assert_eq!(accent.zoom, rest.zoom);
    assert!(s.layout.len() > old.len());
    for (id, part) in old {
        assert_eq!(s.layout[&id], part);
        assert!(s.size(id) >= old_growth[&id]);
    }
}

#[test]
fn orrery_clears_the_dial_and_fits_the_stream() {
    let mut instrument = Instrument::new(1);
    let mut mesh = Vec::new();
    for i in 0..64 {
        instrument.phase = i as f32 * std::f32::consts::TAU / (64. * 0.6);
        instrument.bands = glam::Vec3::ONE;
        let anchors = crate::rotor::rotor(&mut mesh, &instrument);
        assert!(std::mem::size_of_val(mesh.as_slice()) <= crate::rotor::STREAM_BYTES as usize);
        assert!(((anchors.red_bead - anchors.hub).length() - 0.55).abs() < 1e-5);
        let lowest = mesh.iter().map(|v| v[0][1]).fold(f32::INFINITY, f32::min);
        assert!(lowest > 0.22, "dial penetration at step {i}, y={lowest}");
    }
}

#[test]
fn edits_lift_only_new_controls_and_pick_at_their_visible_size() {
    let mut s = Instrument::new(0);
    s.begin(vec2(-5., 2.), 1.7, false);
    let (&id, &part) = s.layout.iter().next().unwrap();
    let edge = part.centre + part.half * 0.72;
    assert_ne!(s.pick(edge), Some(id));
    s.tick(0.1);
    let half = s.size(id);
    assert!((0.45..0.6).contains(&half));
    s.extend(vec2(-5., 2.));
    assert_eq!(s.size(id), half);
    s.tick(0.1);
    assert_eq!(s.pick(edge), Some(id));
    s.undo();
    assert!(s.layout.is_empty());
}

#[test]
fn replay_retracts_without_changing_unrelated_edits_or_refitting_transient_seats() {
    let mut s = Instrument::new(1);
    let start = s.layout.clone();
    let wax = s.wax.clone();
    for f in 0..180 {
        let before = s.layout.clone();
        s.demo(f);
        if matches!(f,82..=96 | 141..=159) {
            for &key in s.layout.keys() {
                assert!(before.contains_key(&key) || start.contains_key(&key));
                assert!(clearance(&s.wax, 1., key) > 0.14);
                assert_eq!(s.pick(s.layout[&key].centre), Some(key));
            }
        }
        if matches!(f, 96 | 159) {
            assert_eq!(s.layout, start);
            assert!(s.wax.0 == wax.0);
        }
    }
}

#[test]
fn interrupting_either_return_keeps_visible_geometry_as_one_undoable_stroke() {
    for frame in [55, 81, 90, 93, 112, 140, 151, 157] {
        let mut s = Instrument::new(1);
        let original = s.wax.clone();
        for f in 0..=frame {
            s.demo(f);
        }
        let partial = s.wax.clone();
        s.begin(vec2(-5., 1.), 0.47, true);
        s.undo();
        assert!(s.wax.0 == partial.0, "interruption at {frame}");
        s.undo();
        assert!(s.wax.0 == original.0, "undo at {frame}");
    }
}

#[test]
fn replay_edits_keep_the_played_fader_bound_and_pickable() {
    let mut s = Instrument::new(1);
    for f in 0..52 {
        s.demo(f);
    }
    let key = s.routes[0].unwrap();
    let speed = s.channel(0);
    for f in 52..180 {
        s.demo(f);
        assert_eq!(s.routes[0], Some(key), "frame {f}");
        assert_eq!(s.channel(0), speed, "frame {f}");
        assert_eq!(s.pick(s.layout[&key].centre), Some(key), "frame {f}");
    }
}
