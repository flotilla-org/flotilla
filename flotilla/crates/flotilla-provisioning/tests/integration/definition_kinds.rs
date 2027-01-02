//! The declared definition kinds' stored shape (#3824 layer 2b): Forge, FleetDesignation,
//! CredentialSpec, CredentialGrant, CrewDefaults, ImageLayer and WorkflowTemplate, through the
//! generated tables' codec. Their DDL, view and statement plans are `stored_schemas`'.

// Behaviour (#4981): a FleetDesignation's homes and people, each person with the Tender instances
// that act for them, read back through the generated tables' codec as they were written: the same
// homes, the same people with the same instances, in the tables' order. The generator spans no people and
// several, a person with no instance and with several, one home or several, and a fleet whose people
// moved to a Muster roster, with the names they had (#5370). It may have a place on a hub.
#[hegel::test(test_cases = 20)]
fn a_designations_homes_and_people_read_back_as_applied(tc: hegel::TestCase) {
    use flotilla_provisioning::stored::definition::FleetDesignationDefinition;
    use flotilla_resources::{FleetDesignationSpec, FleetPerson};
    use flotilla_schema::{Decoder, Encoder};
    use hegel::generators as gs;
    let mut next = 0_u64;
    let mut fingerprint = || {
        next += 1 + tc.draw(gs::integers::<u64>().max_value(1 << 20));
        format!("{next:064x}")
    };
    let homes: Vec<String> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3))).map(|_| fingerprint()).collect();
    let people: Vec<FleetPerson> = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|person| FleetPerson {
            name: format!("person-{person}"),
            instances: (0..tc.draw(gs::integers::<usize>().max_value(2))).map(|_| fingerprint()).collect(),
        })
        .collect();
    let moved = tc.draw(gs::booleans());
    let before = people.iter().map(|person| (person.name.clone(), fingerprint())).collect();
    let (people, roster, names_before) = if moved { (Vec::new(), Some(fingerprint()), before) } else { (people, None, Default::default()) };
    let hub = tc.draw(gs::booleans()).then(|| format!("https://hub.example/{}", fingerprint()));
    let spec = FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        image_cache: None,
        homes,
        people,
        roster,
        names_before,
        hub,
    };
    let stored = FleetDesignationDefinition::new(&spec);
    let read = Decoder::decode::<FleetDesignationDefinition>(Encoder::encode(&stored).expect("encode")).expect("decode").spec();
    // The generated fingerprints and names ascend, as the tables hold them.
    assert_eq!(read, spec);
}
