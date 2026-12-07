//! The lifecycle views name their home from the readings they serve, whichever kinds those
//! readings hold: here, environments alone, with no terminal sessions.

use std::sync::Arc;

use flotilla_provisioning_testkit::EnvironmentFixture;
use flotilla_resources::{engine_records::KindRecords, Environment, EnvironmentPhase, EnvironmentSpec, HostDirectEnvironmentSpec};
use flotilla_store::LifecycleViews;

#[tokio::test]
async fn views_of_readings_with_no_terminals_name_their_home() {
    let fixture = EnvironmentFixture::at("alpha");
    let views = Arc::new(LifecycleViews::new(fixture.reads.clone()));
    assert_eq!(KindRecords::<Environment>::home(&*views), "alpha");

    let spec = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "alpha".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    };
    fixture.request("workspace", &spec, None);
    let held = KindRecords::<Environment>::get(&*views, "workspace").await.expect("get").expect("the requested environment");
    assert_eq!(held.home, KindRecords::<Environment>::home(&*views), "this home's record is this home's");
}

// #4703: a vessel's environment whose launch failed is kept, live, until its vessel's end releases
// it; it is tried no more, so it shows as failed, not provisioning.
#[tokio::test]
async fn a_failed_launch_kept_for_its_release_shows_as_failed() {
    let fixture = EnvironmentFixture::at("alpha");
    let views = Arc::new(LifecycleViews::new(fixture.reads.clone()));
    let spec = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "alpha".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    };
    fixture.request("workspace", &spec, Some("vessel-a"));
    fixture.keep_failed("workspace", "guest platform unknown in recorded drydock environment");
    let held = KindRecords::<Environment>::get(&*views, "workspace").await.expect("get").expect("the kept environment");
    assert_eq!(held.status.expect("status").phase, EnvironmentPhase::Failed);
}
