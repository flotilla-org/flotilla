use super::*;

fn replay(name: &str) -> Replay {
    Replay {
        tape: replay::read(&format!("{}/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap(),
        ..Replay::default()
    }
}

#[test]
fn input_tape_repeats_across_cadences_and_backward_seeks() {
    let mut voyage = replay("voyage");
    let end = voyage.tape.len() as u32;
    let expected = voyage.seek(end).clone();
    assert_eq!(expected.invited, [1, 0, 2]);
    assert_eq!(expected.notes.count_ones(), 7);
    assert_eq!(expected.song, Some(3219));
    assert_eq!(expected.answer.unwrap().0, 3773);
    for fps in [24, 30, 59, 60, 144] {
        for frame in 0..(end * fps).div_ceil(game::HZ) {
            voyage.seek(frame * game::HZ / fps);
        }
        assert_eq!(voyage.seek(end), &expected);
    }
    // Without the final bell at home the same jump stays below four metres.
    for k in &mut voyage.tape[3200..] {
        k.ring = false;
    }
    voyage.seek(0);
    assert!(voyage.seek(3750).height < 4.);
    assert!(voyage.game.song.is_none());
}
#[test]
fn native_detour_can_miss_revisit_and_recover() {
    let mut trip = replay("detour");
    let at = trip.seek(663);
    assert_eq!(at.notes.count_ones(), 4);
    assert_eq!(at.invited, [1]);
    assert!(!at.chat.unwrap().2);
    let again = trip.seek(1435);
    assert!(again.chat.unwrap().2);
    assert_eq!(again.invited, [1]);
    assert_eq!(trip.seek(2000).notes.count_ones(), 6);
    assert!((trip.seek(4100).pos.length() - game::RIM).abs() < 0.01);
    assert!(trip.seek(5200).pos.length() < 72.);
    assert!(trip.game.song.is_none());
}

#[test]
#[ignore = "Metal or Vulkan"]
fn held_camera_seek_and_fresh_renderer() -> Result<()> {
    let mut r = replay("voyage");
    let size = [640, 360];
    let mut one = Studio::new(size)?;
    let mut two = Studio::new(size)?;
    for tick in [0, 800, 3750, 3890] {
        let g = r.seek(tick);
        let view = tiller(g);
        let reference = one.shot(g, view)?;
        let shifted = Camera {
            eye: view.eye + glam::vec3(3., 2., 0.),
            ..view
        };
        let aside = one.shot(g, shifted)?;
        let diff = |other: &[u8]| reference.iter().zip(other).filter(|(a, b)| a != b).count();
        assert!(diff(&aside) > reference.len() / 5);
        assert_eq!(diff(&one.shot(g, view)?), 0, "held {tick}");
        let earlier = r.seek(360);
        one.draw(earlier, tiller(earlier));
        let held = r.seek(tick);
        let seek = diff(&one.shot(held, tiller(held))?);
        let fresh = replay("voyage");
        let fresh = fresh
            .tape
            .iter()
            .take(tick as usize)
            .fold(Game::default(), |mut g, k| {
                g.step(*k);
                g
            });
        let separate = diff(&two.shot(&fresh, tiller(&fresh))?);
        println!(
            "tick {tick}: changed bytes, alternate {} / seek {seek} / fresh {separate}",
            diff(&aside)
        );
        assert_eq!((seek, separate), (0, 0));
    }
    Ok(())
}
