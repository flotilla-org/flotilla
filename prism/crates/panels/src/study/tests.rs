use super::*;

const REVISION: &str = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
  {"id":"key-15","part":"key","x":50,"z":30,"tint":"amber"},
  {"id":"strip-6","part":"strip","x":-10,"tint":"cyan"}]}"#;

#[test]
fn partial_revision_preserves_addresses_and_held_frame() {
    let mut faders = [0.; 6];
    let mut pads = [0.; 15];
    faders[5] = 0.25;
    pads[14] = 0.75;
    let held = Prepared::parse(include_str!("../study.json"))
        .unwrap()
        .sample(faders, pads);
    let expected = [held.readings()[20], held.readings()[5]];
    assert_eq!(
        expected,
        [Reading::linked(Some(0.75)), Reading::linked(Some(0.25))]
    );
    let revised = Prepared::parse(REVISION).unwrap().sample(faders, pads);
    assert_eq!(revised.readings(), expected);
    assert_eq!(held.layout().ids().count(), 21);

    let renamed = REVISION.replace("key-15", "alerts");
    assert!(Prepared::parse(&renamed).is_err());
    let layout = Layout::parse(&renamed).unwrap();
    let bound = Prepared::bind(layout.into(), |id| match id {
        "alerts" => Some(Port::Pad(14)),
        _ => Port::named(id),
    })
    .unwrap();
    assert_eq!(bound.sample(faders, pads).readings(), expected);
}

#[test]
fn reject_incompatible_ambiguous_or_out_of_range_ports() {
    for bad in ["strip-1", "key-16", "key-0", "key-01", "key-+1"] {
        assert!(Prepared::parse(&REVISION.replace("key-15", bad)).is_err());
    }
    let layout = Layout::parse(REVISION).unwrap();
    assert!(Prepared::bind(layout.into(), |id| match id {
        "strip-6" => Some(Port::Fader(6)),
        _ => Port::named(id),
    })
    .is_err());
    let two_keys = REVISION
        .replace("strip-6", "alerts")
        .replace(r#""strip""#, r#""key","z":0"#);
    let layout = Layout::parse(&two_keys).unwrap();
    assert!(Prepared::bind(layout.into(), |_| Some(Port::Pad(0))).is_err());
}
