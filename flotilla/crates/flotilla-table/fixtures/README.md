# Recorded `/tables` responses

`flotilla-table`'s tests (`src/tests.rs`) render these:

| File | Request |
|---|---|
| `convoys.ndjson` | `GET /tables/convoys/rows?namespace=flotilla&limit=10000` |
| `convoys.json` | `GET /tables/convoys` (the description a view file is checked against) |
| `listing.json` | `GET /tables` |

They were recorded on 2026-11-01 from the daemon's own router, in process, over six convoys seeded with fixed names, roles and phases (one without a status). Each view file under `views/` needs its table's description here as `<table>.json`.

## Re-recording

Add this test to `crates/flotilla-daemon/src/server/http/table_tests.rs`, which already has the `router` and `call` helpers. Run it with `cargo test -p flotilla-daemon --lib record_table_fixtures`, then delete it. Re-recording changes the creation timestamps, which the tests do not pin. The engine admits every convoy with a status, so the recipe seeds five launches, one in each phase a test can bring a launch to, rather than the six recorded here.

```rust
#[tokio::test]
async fn record_table_fixtures() {
    use flotilla_engine_convoys_testkit::{keep_all, land, single_agent, EngineHome};
    use flotilla_resources::{ConvoyPhase, ConvoySpec};
    let home = EngineHome::open_in("home", "flotilla");
    let path = home.convoys.path();
    for (name, role, phase) in [
        ("convoy-0a1f", "table-pilot-4106", ConvoyPhase::Active),
        ("convoy-1b2e", "verbs-table-4197", ConvoyPhase::Landed),
        ("convoy-2c3d", "presentations-4207", ConvoyPhase::Landing),
        ("convoy-3d4c", "roll-r912", ConvoyPhase::Failed),
        ("convoy-4e5b", "trial-fleet-4171", ConvoyPhase::Abandoned),
    ] {
        let spec = ConvoySpec::builder().workflow_ref("crew-pr".into()).project_ref("flotilla".into()).build();
        let mut convoy = flotilla_engine_convoys_testkit::convoy("flotilla", name, spec, single_agent("coder"));
        convoy.metadata.labels =
            BTreeMap::from([("flotilla.work/project".into(), "flotilla".into()), ("flotilla.work/role".into(), role.into())]);
        convoy.status.as_mut().unwrap().phase = phase;
        let launch = home.convoys.launch(convoy).await;
        match phase {
            ConvoyPhase::Landing => keep_all(&path, &home.convoy(&launch).await).await,
            ConvoyPhase::Landed => land(&path, &home.convoy(&launch).await).await,
            _ => {}
        }
        // Distinct creation times, so the view's newest-first sort is the reverse of name order.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let store = EngineStore { service: Arc::clone(home.service()), _directory: tempfile::tempdir().unwrap() };
    let router = router(home.reads().clone(), &store);
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../flotilla-table/fixtures");
    for (path, file) in [
        ("/tables/convoys/rows?namespace=flotilla&limit=10000", "convoys.ndjson"),
        ("/tables/convoys", "convoys.json"),
        ("/tables", "listing.json"),
    ] {
        let bytes = to_bytes(call(&router, path, false).await.into_body(), 8 * 1024 * 1024).await.unwrap();
        std::fs::write(format!("{dir}/{file}"), &bytes).unwrap();
    }
}
```
