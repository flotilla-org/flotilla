use flotilla_resources::{Host, HostDirectEnvironmentSpec};

#[test]
fn host_direct_environment_spec_is_constructible() {
    let _ = Host;
    let _ = HostDirectEnvironmentSpec { host_ref: "01HXYZ".to_string(), repo_default_dir: "/Users/alice/dev/flotilla-repos".to_string() };
}
