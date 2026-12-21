//! The access layer's per-access status (#3964): AccessDelivery through the schema codec. Its DDL,
//! view and statement plans are `stored_schemas`'; its code is pinned in `stored_kinds`.


use flotilla_resources::{access_delivery, AccessDeliverySpec};

// Behaviour (#3964, ADR 0047): an access delivery reads back as written, through the resource
// store's serde form and through the generated tables' codec. The generator spans every
// mechanism, no needs through several, a retry or none, and timestamps across the epoch.
#[hegel::test]
fn access_delivery_round_trips(tc: hegel::TestCase) {
    use access_delivery::{DeliveredNeed, DeliveryMechanism, DeliveryRetry};
    use flotilla_schema::{Decoder, Encoder, Timestamp};
    use hegel::generators as gs;
    const MECHANISMS: [DeliveryMechanism; 6] = [
        DeliveryMechanism::HostPathReadOnlyLive,
        DeliveryMechanism::HostPathReadOnlySnapshot,
        DeliveryMechanism::HostPathReadWriteLive,
        DeliveryMechanism::HostPathReadWriteSnapshot,
        DeliveryMechanism::AgentFetchUrl,
        DeliveryMechanism::AgentPush,
    ];
    let text = || gs::text().max_size(12);
    let at = || Timestamp::from_micros(tc.draw(gs::integers::<i64>().min_value(-1 << 40).max_value(1 << 40)));
    let needs = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|_| {
            let mechanism = MECHANISMS[tc.draw(gs::integers::<usize>().max_value(MECHANISMS.len() - 1))];
            (tc.draw(text()).into(), DeliveredNeed { mechanism, digest: tc.draw(text()).into(), at: at() })
        })
        .collect();
    let retry = tc.draw(gs::booleans()).then(|| DeliveryRetry {
        need: tc.draw(text()).into(),
        attempts: tc.draw(gs::integers::<u32>()),
        error: tc.draw(text()).into(),
        next_at: at(),
    });
    let spec = AccessDeliverySpec {
        access: tc.draw(text()).into(),
        place: tc.draw(text()).into(),
        harness: tc.draw(text()).into(),
        home: tc.draw(text()).into(),
        needs,
        retry,
    };
    let json = serde_json::to_value(&spec).expect("serialize");
    assert_eq!(serde_json::from_value::<AccessDeliverySpec>(json).expect("deserialize"), spec);
    assert_eq!(Decoder::decode::<AccessDeliverySpec>(Encoder::encode(&spec).expect("encode")).expect("decode"), spec);
}
