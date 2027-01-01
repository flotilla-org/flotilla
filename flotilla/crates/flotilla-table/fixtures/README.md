# Recorded `/tables` responses

`flotilla-table`'s tests (`src/tests.rs`) render these:

| File | Request |
|---|---|
| `convoys.ndjson` | `GET /tables/convoys/rows?namespace=flotilla&limit=10000` |
| `<table>.json` | `GET /tables/<table>` (the description a view file is checked against) |
| `listing.json` | `GET /tables` |

They were recorded on 2026-12-31 from the daemon's own router, in process, over six convoys seeded with fixed names, roles and phases (one unreadable, so without a phase). Each view file under `views/` needs its table's description here as `<table>.json`.

## Re-recording

Add this test to `crates/flotilla-daemon/src/server/http/table_tests.rs`, which already has the helpers it calls. Run it with `buck2 run //flotilla:flotilla-daemon-unittest -- record_table_fixtures`, then delete it. Re-recording changes the creation timestamps, which the tests do not pin.

```rust
#[tokio::test(start_paused = true)]
async fn record_table_fixtures() {
    use flotilla_engine_convoys::{admitting::Uniqueness, convoy_map};
    use flotilla_engine_convoys_testkit::{convoy, keep_all, single_agent};
    use flotilla_resources::{convoy_reads, ConvoyPhase};
    use flotilla_schema::{Frozen, Timestamp};
    use flotilla_state_machines::machines::convoy::AdmissionBytes;
    let (_dir, daemon) = empty_daemon().await;
    let path = daemon.convoy_engine_path();
    let mut launched = Vec::new();
    for (name, role, phase) in [
        ("convoy-0a1f", "table-pilot-4106", Some(ConvoyPhase::Active)),
        ("convoy-1b2e", "verbs-table-4197", Some(ConvoyPhase::Landing)),
        ("convoy-2c3d", "presentations-4207", Some(ConvoyPhase::Active)),
        ("convoy-3d4c", "roll-r912", Some(ConvoyPhase::Failed)),
        ("convoy-4e5b", "trial-fleet-4171", Some(ConvoyPhase::Active)),
        // Its admission does not decode, so it has no phase.
        ("convoy-5f6a", "unreadable", None),
    ] {
        // Distinct creation times, so the view's newest-first sort is the reverse of name order.
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        let spec = ConvoySpec::builder().workflow_ref("crew-pr".into()).project_ref("flotilla".into()).role(role.to_string()).build();
        let convoy = convoy(name, spec, single_agent("coder"));
        let Some(phase) = phase else {
            let mut request = convoy_map::request(&convoy).unwrap();
            request.admission = Some(Frozen::new(AdmissionBytes::new(vec![0xff, 0x00])).unwrap());
            let (rule, now) = (Uniqueness::of(&request), Timestamp::from_datetime(&flotilla_resources::clock::now()));
            let launch = daemon.engine_convoys().reserve(name, now).unwrap();
            daemon.engine_convoys().create_reserved(&launch, request, rule, now).unwrap();
            continue;
        };
        let launch = admit_convoy(&daemon, convoy).await;
        launched.push((convoy_reads::held(daemon.lifecycle_reads().as_ref(), &launch).unwrap().launch, phase));
    }
    // Only one ends, and last: the daemon soon retires an ended launch that nothing holds.
    for (launched, phase) in launched {
        match phase {
            ConvoyPhase::Landing => keep_all(&path, &launched).await,
            ConvoyPhase::Failed => path.fail(&launched, "the coder failed").await.unwrap(),
            _ => {}
        }
    }
    let router = served(&daemon);
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../flotilla-table/fixtures");
    for (path, file) in [
        ("/tables/convoys/rows?namespace=flotilla&limit=10000", "convoys.ndjson"),
        ("/tables", "listing.json"),
        ("/tables/agent_session", "agent_session.json"),
        ("/tables/change_request", "change_request.json"),
        ("/tables/checkout", "checkout.json"),
        ("/tables/checkout_row", "checkout_row.json"),
        ("/tables/convoys", "convoys.json"),
        ("/tables/host", "host.json"),
        ("/tables/independent_row", "independent_row.json"),
        ("/tables/issue", "issue.json"),
        ("/tables/issue_row", "issue_row.json"),
        ("/tables/projects", "projects.json"),
        ("/tables/terminal_session", "terminal_session.json"),
        ("/tables/vessels", "vessels.json"),
    ] {
        let bytes = to_bytes(call(&router, path, false).await.into_body(), 8 * 1024 * 1024).await.unwrap();
        std::fs::write(format!("{dir}/{file}"), &bytes).unwrap();
    }
}
```
