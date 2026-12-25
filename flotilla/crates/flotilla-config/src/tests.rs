use std::{
    path::Path,
    sync::{Arc, Barrier},
};

use flotilla_resources::{RepositoryGitSpec, RepositoryProviderPreference, RepositorySpec, RepositoryVcsSpec};
#[cfg(unix)]
use hegel::generators as gs;
use tempfile::tempdir;

use super::*;

fn make_dir(base: &Path, name: &str) -> PathBuf {
    let path = base.join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn ee(path: impl Into<PathBuf>) -> ExecutionEnvironmentPath {
    ExecutionEnvironmentPath::new(path.into())
}

#[test]
fn observation_roots_roundtrip_and_reject_configuration() {
    let dir = tempdir().expect("create config tempdir");
    let repo = make_dir(dir.path(), "repo");
    let store = ConfigStore::with_base(dir.path());

    store.add_observation_root(&ee(&repo)).expect("add observation root");
    store.add_observation_root(&ee(&repo)).expect("add duplicate observation root");
    assert_eq!(store.load_observation_roots().expect("load observation roots"), vec![ee(&repo)]);
    store.remove_observation_root(&ee(&repo)).expect("remove observation root");
    assert!(store.load_observation_roots().expect("load empty observation roots").is_empty());

    std::fs::write(dir.path().join("observation-roots.toml"), format!("paths = [\"{}\"]\nper_path = {{}}\n", repo.display()))
        .expect("write invalid roots");
    assert!(store.load_observation_roots().expect_err("per-path config must be rejected").contains("unknown field"));
}

// #2570: adding equivalent filesystem roots is idempotent and preserves the
// first configured spelling, including a suffix that does not exist yet.
// Generate insertion order, zero to three missing components, and repeated adds.
#[cfg(unix)]
#[hegel::test]
fn observation_root_alias_add_is_idempotent(tc: hegel::TestCase) {
    let alias_first = tc.draw(gs::booleans());
    let depth = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
    let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let dir = tempdir().expect("config fixture");
    let physical = make_dir(dir.path(), "physical");
    let mut physical = std::fs::canonicalize(physical).expect("physical root");
    let mut alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&physical, &alias).expect("alias root");
    for _ in 0..depth {
        physical.push("missing");
        alias.push("missing");
    }
    let (first, second) = if alias_first { (alias, physical) } else { (physical, alias) };
    let store = ConfigStore::with_base(dir.path().join("config"));
    store.add_observation_root(&ee(&first)).expect("first root");
    for _ in 0..repeats {
        for path in [&second, &first] {
            store.add_observation_root(&ee(path)).expect("equivalent root");
            assert_eq!(store.load_observation_roots().expect("roots"), vec![ee(&first)]);
        }
    }
}

#[test]
fn unavailable_observation_roots_remain_declared() {
    let dir = tempdir().expect("create config tempdir");
    let unavailable = ee(dir.path().join("temporarily-unavailable"));
    let store = ConfigStore::with_base(dir.path());

    store.add_observation_root(&unavailable).expect("add unavailable observation root");

    assert_eq!(store.load_observation_roots().expect("load observation roots"), vec![unavailable]);
}

#[test]
fn concurrent_observation_root_updates_preserve_every_root() {
    let dir = tempdir().expect("create config tempdir");
    let store = Arc::new(ConfigStore::with_base(dir.path()));
    let paths = (0..8).map(|index| make_dir(dir.path(), &format!("repo-{index}"))).collect::<Vec<_>>();
    let mut expected = paths.iter().cloned().map(ee).collect::<Vec<_>>();
    let barrier = Arc::new(Barrier::new(paths.len()));

    let threads = paths
        .into_iter()
        .map(|path| {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                store.add_observation_root(&ee(path)).expect("add observation root");
            })
        })
        .collect::<Vec<_>>();
    for thread in threads {
        thread.join().expect("observation root update thread");
    }

    expected.sort();
    assert_eq!(store.load_observation_roots().expect("load observation roots"), expected);
}

#[test]
fn open_views_roundtrip_and_parse_failures() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let store = ConfigStore::with_base(base);

    assert!(store.load_open_views().is_none());

    let views = vec![
        OpenViewEntry { address: "overview".to_string(), label: None, history: vec![] },
        OpenViewEntry { address: "repo/github.com/o/r".to_string(), label: Some("mine".to_string()), history: vec![] },
    ];
    store.save_open_views(&views);
    assert_eq!(store.load_open_views(), Some(views));

    std::fs::write(base.join("open-views.toml"), "not toml {{{").expect("write open-views fixture");
    assert!(store.load_open_views().is_none());
}

#[test]
fn save_open_views_creates_base_dir() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("new/config/dir");
    let store = ConfigStore::with_base(&base);

    store.save_open_views(&[OpenViewEntry { address: "overview".to_string(), label: None, history: vec![] }]);
    assert!(base.join("open-views.toml").exists());
}

#[test]
fn load_config_missing_or_invalid_returns_defaults() {
    let root = tempdir().unwrap();

    let missing_store = ConfigStore::with_base(root.path().join("missing"));
    assert_eq!(missing_store.load_config().vcs.git.checkout_path, default_checkout_path());

    let invalid_base = root.path().join("invalid");
    std::fs::create_dir_all(&invalid_base).unwrap();
    std::fs::write(invalid_base.join("config.toml"), "this is not valid {{toml").unwrap();
    let invalid_store = ConfigStore::with_base(&invalid_base);
    assert_eq!(invalid_store.load_config().vcs.git.checkout_path, default_checkout_path());
}

#[test]
fn load_config_parses_full_overrides() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[vcs.git]\ncheckout_path = \"/custom/{{ branch }}\"\n").unwrap();
    let store = ConfigStore::with_base(dir.path());
    let cfg = store.load_config();
    assert_eq!(cfg.vcs.git.checkout_path, "/custom/{{ branch }}");
}

#[test]
fn repository_provider_overrides_merge_with_global_defaults() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[vcs.git]\ncheckout_path = \"/global/{{ branch }}\"\n[change_request]\nbackend = \"github\"\n",
    )
    .unwrap();
    let store = ConfigStore::with_base(dir.path());
    let overridden = ee(dir.path().join("overridden"));
    let fallback = ee(dir.path().join("fallback"));
    let spec = RepositorySpec::remote("https://git.example/acme/widgets")
        .expect("repository spec")
        .with_vcs(RepositoryVcsSpec { git: RepositoryGitSpec { checkout_path: Some("/repo/{{ branch }}".into()) } })
        .with_change_request(RepositoryProviderPreference { backend: Some("forgejo".into()) });
    store.set_checkout_config(&overridden, spec.vcs().clone());

    assert_eq!(store.resolve_checkout_path(&overridden), "/repo/{{ branch }}");
    assert_eq!(store.resolve_checkout_path(&fallback), "/global/{{ branch }}");
}

// Setting the default fleet changes nothing else a person wrote, comments included, and refuses a
// file it cannot read rather than replacing it.
#[test]
fn save_fleet_keeps_the_rest_of_the_file() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let written = "# mine\n[convoy]\nauto_attach = false # quiet\n";
    std::fs::write(&path, written).expect("write config");
    for fleet in ["lab", "lab@kiwi"] {
        ConfigStore::with_base(dir.path()).save_fleet(fleet).expect("saved");
        assert_eq!(ConfigStore::with_base(dir.path()).load_config().fleet.as_deref(), Some(fleet));
        let now = std::fs::read_to_string(&path).expect("read config");
        assert!(written.lines().all(|line| now.contains(line)), "{now}");
    }
    std::fs::write(&path, "not toml [").expect("write config");
    ConfigStore::with_base(dir.path()).save_fleet("lab").expect_err("refused");
    assert_eq!(std::fs::read_to_string(&path).expect("read config"), "not toml [");
}

#[test]
fn load_config_parses_convoy_auto_attach_override() {
    let dir = tempdir().expect("create config tempdir");
    std::fs::write(dir.path().join("config.toml"), "[convoy]\nauto_attach = false\n").expect("write config");

    let store = ConfigStore::with_base(dir.path());

    assert_eq!(store.load_config().convoy.auto_attach, Some(false));
}

#[test]
fn load_config_partial_override_keeps_defaults() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[vcs.git]\n").unwrap();
    let store = ConfigStore::with_base(dir.path());
    let cfg = store.load_config();
    assert_eq!(cfg.vcs.git.checkout_path, default_checkout_path());
}

#[test]
fn load_config_parses_layout() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[ui.preview]\nlayout = \"zoom\"\n").unwrap();

    let store = ConfigStore::with_base(dir.path());
    let cfg = store.load_config();
    assert_eq!(cfg.ui.preview.layout, RepoViewLayoutConfig::Zoom);
}

#[test]
fn save_layout_writes_global_config() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[vcs.git]\ncheckout_path = \"/custom/{{ branch }}\"\n").unwrap();

    let store = ConfigStore::with_base(dir.path());
    store.save_layout(RepoViewLayoutConfig::Right);

    let reloaded = ConfigStore::with_base(dir.path());
    let cfg = reloaded.load_config();
    assert_eq!(cfg.vcs.git.checkout_path, "/custom/{{ branch }}");
    assert_eq!(cfg.ui.preview.layout, RepoViewLayoutConfig::Right);
}

#[test]
fn save_layout_updates_same_store_cache() {
    let dir = tempdir().unwrap();
    let store = ConfigStore::with_base(dir.path());

    assert_eq!(store.load_config().ui.preview.layout, RepoViewLayoutConfig::Auto);

    store.save_layout(RepoViewLayoutConfig::Below);

    let cfg = store.load_config();
    assert_eq!(cfg.ui.preview.layout, RepoViewLayoutConfig::Below);
}

#[test]
fn load_config_is_cached() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("config.toml"), "[vcs.git]\ncheckout_path = \"first\"\n").unwrap();

    let store = ConfigStore::with_base(base);
    assert_eq!(store.load_config().vcs.git.checkout_path, "first");

    std::fs::write(base.join("config.toml"), "[vcs.git]\ncheckout_path = \"second\"\n").unwrap();
    assert_eq!(store.load_config().vcs.git.checkout_path, "first");
}

#[test]
fn defaults_have_expected_values_and_base_path_roundtrips() {
    let git_config = GitConfig::default();
    assert_eq!(git_config.checkout_path, "{{ repo_path }}/../{{ repo }}.{{ branch | sanitize }}");

    let dir = tempdir().unwrap();
    let store = ConfigStore::with_base(dir.path());
    assert_eq!(store.base_path().as_path(), dir.path());
}

#[test]
fn parse_hosts_config() {
    let toml = r#"
[hosts.desktop]
hostname = "desktop.local"
expected_host_name = "desktop"
user = "robert"

[hosts.cloud]
hostname = "10.0.1.50"
expected_host_name = "cloud"
"#;
    let config: HostsConfig = toml::from_str(toml).unwrap();
    assert_eq!(config.hosts.len(), 2);
    assert_eq!(config.hosts["desktop"].hostname, "desktop.local");
    assert_eq!(config.hosts["desktop"].expected_host_name, "desktop");
    assert_eq!(config.hosts["desktop"].user, Some("robert".into()));
    assert_eq!(config.hosts["cloud"].expected_host_name, "cloud");
    assert_eq!(config.hosts["cloud"].user, None);
}

#[test]
fn parse_hosts_config_defaults_expected_host_name_to_table_key() {
    let toml = r#"
[hosts.desktop]
hostname = "desktop.local"
"#;
    let config: HostsConfig = toml::from_str(toml).unwrap();
    assert_eq!(config.hosts.len(), 1);
    assert_eq!(config.hosts["desktop"].hostname, "desktop.local");
    assert_eq!(config.hosts["desktop"].expected_host_name, "desktop");
    assert!(!config.hosts["desktop"].ssh_host);
}

#[test]
fn parse_ssh_host_reuses_peer_ssh_destination_fields() {
    let config: HostsConfig =
        toml::from_str("[hosts.beaufort]\nhostname = \"beaufort.example\"\nuser = \"crew\"\nssh_host = true\n").expect("SSH host config");
    let host = &config.hosts["beaufort"];
    assert!(host.ssh_host);
    assert_eq!(host.expected_host_name, "beaufort");
    assert_eq!(ssh_destination(&host.hostname, host.user.as_deref()), "crew@beaufort.example");
}

// #3722: the supplies format agreed with drydock#55, exactly as declared.
#[test]
fn parse_ssh_host_supplies_in_declaration_order() {
    let config: HostsConfig = toml::from_str(
        r#"
[hosts.b1]
hostname = "b1.example"
user = "flotilla"
ssh_host = true
supplies = [
  { name = "rust", path = ["~/.cargo/bin"], env = { RUSTUP_HOME = "~/.rustup", CARGO_HOME = "~/.cargo" } },
  { name = "gh",   path = ["~/.local/opt/gh/bin"] },
]
"#,
    )
    .expect("hosts config with supplies");
    assert_eq!(
        config.hosts["b1"].supplies,
        vec![
            HostSupply {
                name: "rust".into(),
                path: vec!["~/.cargo/bin".into()],
                env: BTreeMap::from([("CARGO_HOME".into(), "~/.cargo".into()), ("RUSTUP_HOME".into(), "~/.rustup".into())]),
            },
            HostSupply { name: "gh".into(), path: vec!["~/.local/opt/gh/bin".into()], env: BTreeMap::new() },
        ]
    );
}

// #3793, #4002: an SSH host may declare how many vessels it holds and
// that it is single-tenant; a daemon declares its own host's Docker cap.
// Each declaration is optional and absent means today's behaviour.
#[test]
fn parse_host_vessel_caps_and_tenancy() {
    let config: HostsConfig =
        toml::from_str("[hosts.b1]\nhostname = \"b1.example\"\nssh_host = true\nmax_vessels = 1\nsingle_tenant = true\n")
            .expect("hosts config with a vessel cap");
    assert_eq!((config.hosts["b1"].max_vessels, config.hosts["b1"].single_tenant), (Some(1), true));
    let uncapped: HostsConfig =
        toml::from_str("[hosts.b2]\nhostname = \"b2.example\"\nssh_host = true\n").expect("hosts config without a vessel cap");
    assert_eq!((uncapped.hosts["b2"].max_vessels, uncapped.hosts["b2"].single_tenant), (None, false));
    let daemon: DaemonConfig = toml::from_str("max_vessels = 6\n").expect("daemon config with a vessel cap");
    assert_eq!(daemon.max_vessels, Some(6));
    let daemon: DaemonConfig = toml::from_str("").expect("daemon config without a vessel cap");
    assert_eq!(daemon.max_vessels, None);
}

#[test]
fn hosts_without_supplies_parse_as_an_empty_list() {
    let config: HostsConfig =
        toml::from_str("[hosts.b1]\nhostname = \"b1.example\"\nssh_host = true\n").expect("hosts config without supplies");
    assert!(config.hosts["b1"].supplies.is_empty());
    let daemon: DaemonConfig = toml::from_str("[environments.box]\nhostname = \"box.example\"\n").expect("daemon config");
    assert!(daemon.environments["box"].supplies.is_empty());
}

// #3792: the vessel agent's SSH recipe is explicit, never ambient SSH config.
#[test]
fn parse_ssh_host_vessel_agent_reach() {
    let config: HostsConfig = toml::from_str(
        r#"
[hosts.b1]
hostname = "b1"
ssh_host = true
[hosts.b1.vessel_agent]
identity_file = "~/.ssh/flotilla-b1"
host_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleOnly"
address = "b1.example"
"#,
    )
    .expect("hosts config with a vessel agent reach");
    assert_eq!(
        config.hosts["b1"].vessel_agent,
        Some(VesselAgentReachConfig {
            identity_file: PathBuf::from("~/.ssh/flotilla-b1"),
            host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleOnly".into(),
            address: Some("b1.example".into()),
            port: 22,
        })
    );
    // Hosts written before #3792 still parse, and take no vessels.
    let previous: HostsConfig =
        toml::from_str("[hosts.b1]\nhostname = \"b1.example\"\nssh_host = true\n").expect("hosts config without an agent reach");
    assert_eq!(previous.hosts["b1"].vessel_agent, None);
    let error = toml::from_str::<HostsConfig>(
        "[hosts.b1]\nhostname = \"b1\"\n[hosts.b1.vessel_agent]\nidentity_file = \"k\"\nhost_key = \"ssh-ed25519 AAAA\"\nknown_hosts = \"x\"\n",
    )
    .expect_err("unknown reach field");
    assert!(error.to_string().contains("unknown field `known_hosts`"), "{error}");
}

// A supply holds directories and variables only; a script is refused.
#[test]
fn a_supply_with_anything_but_directories_and_variables_is_refused() {
    let error = toml::from_str::<HostsConfig>(
        "[hosts.b1]\nhostname = \"b1.example\"\nsupplies = [{ name = \"rust\", script = \"~/.cargo/env\" }]\n",
    )
    .expect_err("a supply script");
    assert!(error.to_string().contains("unknown field `script`"), "{error}");
}

#[test]
fn parse_daemon_config_identity_and_admission() {
    let toml = r#"
machine_id = "my-machine"
host_name = "my-desktop"

[admission]
free_space_floor_gib = 50
usage_query_token_file = "metrics-token"
"#;
    let config: DaemonConfig = toml::from_str(toml).unwrap();
    assert_eq!(config.machine_id, Some("my-machine".into()));
    assert_eq!(config.host_name, Some("my-desktop".into()));
    assert_eq!(config.admission.free_space_floor_gib, 50);
    assert_eq!(config.admission.usage_query_token_file, Some("metrics-token".into()));
    assert!(config.environments.is_empty());
}

// Behaviour (#4980): a host names its fleet; a missing key, or a name a front door's publication
// name cannot carry, is refused naming why.
#[test]
fn a_daemon_config_names_its_fleet() {
    let fleet = |toml: &str| toml::from_str::<DaemonConfig>(toml).unwrap().fleet().map(str::to_owned);
    assert_eq!(fleet("fleet = \"change-direction_2.0\"\n"), Ok("change-direction_2.0".to_owned()));
    assert!(fleet("").unwrap_err().contains("no `fleet` key"));
    for refused in ["", "a/b", "two words", "\u{e9}"] {
        assert!(fleet(&format!("fleet = {refused:?}\n")).unwrap_err().contains("a fleet's name is"), "{refused:?}");
    }
}

#[test]
fn parse_daemon_config_defaults() {
    let config: DaemonConfig = toml::from_str("").unwrap();
    assert_eq!(config.machine_id, None);
    assert_eq!(config.host_name, None);
    assert_eq!(config.admission.free_space_floor_gib, 20);
    assert!(config.environments.is_empty());
}

#[test]
fn parse_daemon_config_static_environments() {
    let toml = r#"
[environments.buildbox]
hostname = "buildbox.internal"
display_name = "Build Box"
flotilla_command = "/usr/local/bin/flotilla"

[environments.linux]
hostname = "linux.internal"
"#;
    let config: DaemonConfig = toml::from_str(toml).unwrap();

    assert_eq!(config.environments.len(), 2);
    assert_eq!(config.environments["buildbox"].hostname, "buildbox.internal");
    assert_eq!(config.environments["buildbox"].display_name.as_deref(), Some("Build Box"));
    assert_eq!(config.environments["buildbox"].flotilla_command.as_deref(), Some("/usr/local/bin/flotilla"));
    assert_eq!(config.environments["linux"].hostname, "linux.internal");
    assert_eq!(config.environments["linux"].display_name, None);
    assert_eq!(config.environments["linux"].flotilla_command, None);
}

#[test]
fn parse_daemon_config_rejects_malformed_environment_config() {
    let toml = r#"
environments = 123
"#;
    let err = toml::from_str::<DaemonConfig>(toml).expect_err("malformed environment config should fail");
    let err = err.to_string();
    assert!(err.contains("environments"), "unexpected error: {err}");
}

#[test]
fn load_hosts_missing_file_returns_default() {
    let dir = tempdir().unwrap();
    let store = ConfigStore::with_base(dir.path());
    let config = store.load_hosts().unwrap();
    assert!(config.hosts.is_empty());
}

#[test]
fn load_hosts_from_file() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("hosts.toml"), "[hosts.desktop]\nhostname = \"desktop.local\"\nexpected_host_name = \"desktop\"\n").unwrap();
    let store = ConfigStore::with_base(base);
    let config = store.load_hosts().unwrap();
    assert_eq!(config.hosts.len(), 1);
    assert_eq!(config.hosts["desktop"].hostname, "desktop.local");
    assert_eq!(config.hosts["desktop"].expected_host_name, "desktop");
}

#[test]
fn load_hosts_invalid_file_returns_error() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("hosts.toml"), "[hosts.desktop]\nhostname = \"desktop.local\"\nexpected_host_name = [\n").unwrap();
    let store = ConfigStore::with_base(base);
    let err = store.load_hosts().expect_err("invalid hosts config should error");
    assert!(err.contains("failed to parse"));
}

#[test]
fn load_daemon_config_missing_file_returns_default() {
    let dir = tempdir().unwrap();
    let store = ConfigStore::with_base(dir.path());
    let config = store.load_daemon_config().unwrap();
    assert_eq!(config.host_name, None);
    assert_eq!(config.manifests, None);
    assert_eq!(config.artifact_retention_days.get("brief"), Some(&3650));
    assert_eq!(config.artifact_retention_days.get("recording"), Some(&14));
    assert_eq!(config.artifact_retention_days.get("raw-test-output"), Some(&7));
}

#[test]
fn load_daemon_config_from_file() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("daemon.toml"), "machine_id = \"my-machine\"\nhost_name = \"my-host\"\n").unwrap();
    let store = ConfigStore::with_base(base);
    let config = store.load_daemon_config().unwrap();
    assert_eq!(config.machine_id, Some("my-machine".into()));
    let store = ConfigStore::with_base(base);
    let config = store.load_daemon_config().unwrap();
    assert_eq!(config.machine_id, Some("my-machine".into()));
    assert_eq!(config.host_name, Some("my-host".into()));

    // A running daemon reads each edit at its next read: a new value, one that does not parse, and
    // the file's removal.
    let host_name = |store: &ConfigStore| store.load_daemon_config().map(|config| config.host_name);
    std::fs::write(base.join("daemon.toml"), "host_name = \"renamed\"\n").unwrap();
    assert_eq!(host_name(&store), Ok(Some("renamed".into())));
    std::fs::write(base.join("daemon.toml"), "host_name = 1\n").unwrap();
    assert!(host_name(&store).is_err());
    std::fs::write(base.join("daemon.toml"), "host_name = \"renamed\"\n").unwrap();
    assert_eq!(host_name(&store), Ok(Some("renamed".into())));
    std::fs::remove_file(base.join("daemon.toml")).unwrap();
    assert_eq!(host_name(&store), Ok(None));
}
#[test]
fn checkout_removal_concurrency_defaults_to_two_and_accepts_positive_limits() {
    for (text, expected) in [("", 2), ("checkout_removal_concurrency = 1", 1), ("checkout_removal_concurrency = 3", 3)] {
        let config: DaemonConfig = toml::from_str(text).expect("valid daemon config");
        let stored = serde_json::to_value(config).expect("serialize config");
        assert_eq!(stored["checkout_removal_concurrency"], expected);
    }
    assert!(toml::from_str::<DaemonConfig>("checkout_removal_concurrency = 0").is_err(), "zero must not deadlock removals");
    assert!(
        toml::from_str::<DaemonConfig>(&format!("checkout_removal_concurrency = {}", tokio::sync::Semaphore::MAX_PERMITS + 1)).is_err(),
        "oversized limits must not panic at daemon startup"
    );
}

// Existing daemon.toml files predate [http]; they load with no TCP listener.
#[test]
fn http_listener_is_optional_and_off_by_default() {
    let config: DaemonConfig = toml::from_str("host_name = \"my-host\"").expect("pre-[http] daemon config");
    assert_eq!(config.http, HttpListenerConfig::default());
    assert_eq!(config.http.listen, None);
    assert!(!config.http.metrics);
    let enabled: DaemonConfig = toml::from_str("[http]\nlisten = \"127.0.0.1:7878\"\nmetrics = true").unwrap();
    assert!(enabled.http.metrics);
    let config: DaemonConfig = toml::from_str("[http]\nlisten = \"127.0.0.1:7878\"").expect("[http] daemon config");
    assert_eq!(config.http.listen.as_deref(), Some("127.0.0.1:7878"));
    let config: DaemonConfig = toml::from_str("[http]").expect("empty [http] table");
    assert_eq!(config.http.listen, None);
}

#[test]
fn load_daemon_manifest_directory() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("daemon.toml"),
        "[manifests]\ndir = \"/srv/flotilla/manifests\"\nsource = \"https://github.com/example/project-map\"\nreconciler_root = \"kiwi-id\"\n",
    )
    .unwrap();

    let config = ConfigStore::with_base(dir.path()).load_daemon_config().expect("daemon config");

    let manifests = config.manifests.expect("manifest config");
    assert_eq!(manifests.dir, std::path::PathBuf::from("/srv/flotilla/manifests"));
    assert_eq!(manifests.source, "https://github.com/example/project-map");
    assert_eq!(manifests.reconciler_root, "kiwi-id");
}

#[test]
fn load_daemon_config_invalid_file_returns_error() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("daemon.toml"), "environments = 123\n").unwrap();
    let store = ConfigStore::with_base(base);
    let err = store.load_daemon_config().expect_err("invalid daemon config should return error");
    assert!(err.contains("failed to parse"));
    assert!(err.contains("daemon.toml"));
}

#[test]
fn load_daemon_logging_config_with_target_directives_and_rotation_bounds() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("daemon.toml"),
        "[logging]\nfilter = \"info,flotilla_daemon::peer=debug\"\nmax_bytes = 4096\ngenerations = 7\n",
    )
    .unwrap();

    let config = ConfigStore::with_base(dir.path()).load_daemon_config().expect("daemon config");

    assert_eq!(config.logging.filter.as_deref(), Some("info,flotilla_daemon::peer=debug"));
    assert_eq!(config.logging.max_bytes, 4096);
    assert_eq!(config.logging.generations, 7);
}

#[test]
fn load_hosts_with_ssh_config() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(
        base.join("hosts.toml"),
        "\
[ssh]\nmultiplex = false\n\n\
[hosts.desktop]\nhostname = \"desktop.local\"\nexpected_host_name = \"desktop\"\n\n\
[hosts.feta]\nhostname = \"feta.local\"\nexpected_host_name = \"feta\"\nssh_multiplex = true\n",
    )
    .unwrap();
    let store = ConfigStore::with_base(base);
    let config = store.load_hosts().unwrap();
    // Global default is false
    assert!(!config.ssh.multiplex);
    // desktop inherits global (false)
    assert_eq!(config.hosts["desktop"].ssh_multiplex, None);
    assert!(!config.resolved_ssh_multiplex("desktop"));
    // feta overrides to true
    assert_eq!(config.hosts["feta"].ssh_multiplex, Some(true));
    assert!(config.resolved_ssh_multiplex("feta"));
}

#[test]
fn load_hosts_ssh_defaults_to_multiplex_true() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("hosts.toml"), "[hosts.desktop]\nhostname = \"desktop.local\"\nexpected_host_name = \"desktop\"\n").unwrap();
    let store = ConfigStore::with_base(base);
    let config = store.load_hosts().unwrap();
    // No [ssh] section — defaults to multiplex=true
    assert!(config.ssh.multiplex);
    assert!(config.resolved_ssh_multiplex("desktop"));
}

#[test]
fn keys_config_deserializes_from_toml() {
    let toml = r#"
[ui.keys.shared]
"ctrl-r" = "refresh"
"g" = "select_next"

[ui.keys.normal]
"x" = "quit"
"#;
    let config: FlotillaConfig = toml::from_str(toml).unwrap();
    assert_eq!(config.ui.keys.shared.get("ctrl-r"), Some(&"refresh".to_string()));
    assert_eq!(config.ui.keys.shared.get("g"), Some(&"select_next".to_string()));
    assert_eq!(config.ui.keys.normal.get("x"), Some(&"quit".to_string()));
}

#[test]
fn keys_config_defaults_to_empty() {
    let config: FlotillaConfig = toml::from_str("").unwrap();
    assert!(config.ui.keys.shared.is_empty());
    assert!(config.ui.keys.normal.is_empty());
}

#[test]
fn parse_config_with_provider_preferences() {
    let toml = r#"
[ai_utility]
backend = "claude"

[ai_utility.claude]
implementation = "api"

[vcs.git]
checkout_path = "/tmp/{{ branch }}"
"#;
    let config: FlotillaConfig = toml::from_str(toml).unwrap();
    assert_eq!(config.ai_utility.preference.backend.as_deref(), Some("claude"));
    assert_eq!(config.ai_utility.claude.unwrap().implementation.as_deref(), Some("api"));
    assert_eq!(config.vcs.git.checkout_path, "/tmp/{{ branch }}");
}

// Malformed or unreadable user config must preserve discovery's defaults.
#[tokio::test]
async fn probe_config_errors_use_cached_defaults() {
    for unreadable in [false, true] {
        let dir = tempdir().expect("config tempdir");
        let path = dir.path().join("config.toml");
        if unreadable {
            std::fs::create_dir(&path).expect("directory read error");
        } else {
            std::fs::write(&path, "[invalid").expect("malformed config");
        }
        let store = ConfigStore::with_base(dir.path());
        let config = store
            .load_config_offloaded(|read| async move { tokio::task::spawn_blocking(read).await.expect("config read task") })
            .await
            .expect("fallback defaults");
        assert_eq!(toml::to_string(&config).unwrap(), toml::to_string(&FlotillaConfig::default()).unwrap());
        assert!(store.global_config.get().is_some());
    }
}

// #2834: ordinary provider preferences preserve backend strings, including
// unknown or historical names; discovery decides whether a provider exists.
#[test]
fn provider_preferences_preserve_backend_strings() {
    for backend in ["", "cleat", "passthrough", "cmux", "zellij", "unknown", "shpool", "tmux"] {
        let config: FlotillaConfig = toml::from_str(&format!("[terminal_pool]\nbackend = '{backend}'\n")).expect("config loads");
        assert_eq!(config.terminal_pool.preference.backend.as_deref(), Some(backend));
    }
}

// ADR 0047: previous daemon config still decodes; an explicit naming model is preserved.
// Glue: cover absent section, old section, and the new stored field.
#[test]
fn naming_model_config_decodes_old_and_new_shapes() {
    for input in ["", "[ai_utility]\nbackend = 'claude'", "[ai_utility.claude]\nimplementation = 'api'"] {
        let config: super::FlotillaConfig = toml::from_str(input).expect("previous config");
        assert_eq!(config.ai_utility.model, "claude-haiku-5-5");
    }
    let config: super::FlotillaConfig = toml::from_str("[ai_utility]\nmodel = 'custom-model'").expect("new config");
    assert_eq!(config.ai_utility.model, "custom-model");
    let encoded = toml::to_string(&config).expect("encode config");
    let decoded: super::FlotillaConfig = toml::from_str(&encoded).expect("round trip");
    assert_eq!(decoded.ai_utility.model, "custom-model");
}

#[derive(Clone, Default)]
struct ConfigWarnings(Arc<Mutex<Vec<String>>>);

// In-memory tracing sink: inspect warnings without a process-wide subscriber.
impl tracing::Subscriber for ConfigWarnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Fields(String);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                write!(&mut self.0, "{}={value:?};", field.name()).expect("format event");
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        self.0.lock().expect("warnings mutex").push(fields.0);
    }
}

// #3165: both loaders decode identically, silently default for missing files,
// warn for other read/parse errors, and reuse the cache across entry points.
// Scenario table covers empty, partial, legacy, malformed, missing and unreadable
// files. Real local files exercise the filesystem seam; no live hosts are used.
#[tokio::test]
async fn config_loaders_share_read_parse_warning_and_cache_policy() {
    enum ConfigSource {
        Missing,
        Contents(&'static str),
        Directory,
    }
    use ConfigSource::{Contents, Directory, Missing};

    for (source, warning) in [
        (Missing, None),
        (Contents(""), None),
        (Contents("[vcs.git]\ncheckout_path = 'custom'\n[convoy]\nauto_attach = false"), None),
        (Contents("[invalid"), Some("failed to parse config; using defaults")),
        (Directory, Some("failed to read config; using defaults")),
    ] {
        let dir = tempdir().expect("config directory");
        let path = dir.path().join("config.toml");
        let expected: FlotillaConfig = match source {
            Missing => FlotillaConfig::default(),
            Directory => {
                std::fs::create_dir(&path).expect("unreadable config");
                FlotillaConfig::default()
            }
            Contents(source) => {
                std::fs::write(&path, source).expect("config contents");
                toml::from_str(source).unwrap_or_default()
            }
        };
        for offloaded_first in [false, true] {
            let store = ConfigStore::with_base(dir.path());
            let warnings = ConfigWarnings::default();
            let config = if offloaded_first {
                store
                    .load_config_offloaded(|read| std::future::ready(tracing::subscriber::with_default(warnings.clone(), read)))
                    .await
                    .expect("offloaded config")
            } else {
                tracing::subscriber::with_default(warnings.clone(), || store.load_config())
            };
            assert_eq!(toml::to_string(&config).expect("loaded config"), toml::to_string(&expected).expect("expected config"));
            {
                let events = warnings.0.lock().expect("warnings mutex");
                assert_eq!(events.len(), usize::from(warning.is_some()));
                if let Some(warning) = warning {
                    assert!(events[0].contains(warning), "{}", events[0]);
                    assert!(events[0].contains(&format!("path={}", path.display())), "{}", events[0]);
                    assert!(events[0].contains("err="));
                }
            }
            let cached = store.load_config();
            let offloaded = store
                .load_config_offloaded(|_| -> std::future::Ready<Result<FlotillaConfig, String>> {
                    panic!("warm cache must skip offloader")
                })
                .await
                .expect("cached config");
            assert_eq!(toml::to_string(&cached).expect("cached config"), toml::to_string(&config).expect("original config"));
            assert_eq!(toml::to_string(&offloaded).expect("offloaded cache"), toml::to_string(&config).expect("original config"));
        }
    }
}

// Unknown [http] keys must fail through the file-loading API and name the key.
// No [http] field has been retired; the existing default/listen tests cover N→N+1.
#[hegel::test]
fn http_listener_unknown_fields_fail_to_load(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Misspellings, unrelated keys, and short/long names, with or without a valid listen.
    let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(64));
    let typo = tc.draw(gs::booleans());
    let valid_listen = tc.draw(gs::booleans());
    let key = if typo { "listn".to_string() } else { "x".repeat(length) };
    let listen = if valid_listen { "listen = \"127.0.0.1:7878\"\n" } else { "" };
    let dir = tempdir().expect("config directory");
    std::fs::write(dir.path().join("daemon.toml"), format!("[http]\n{listen}{key} = \"127.0.0.1:7878\"\n")).expect("write config");
    let error = ConfigStore::with_base(dir.path()).load_daemon_config().expect_err("unknown key");
    assert!(error.contains("unknown field"), "{error}");
    assert!(error.contains(&key), "{error}");
}

// Issue #3712: previous daemon config leaves export off; opting in supplies
// endpoint, service name and sampling without changing stored resources.
#[test]
fn tracing_config_is_opt_in_with_defaults() {
    let old: DaemonConfig = toml::from_str("host_name = 'old-host'").expect("previous config");
    assert!(old.tracing.is_none());
    let enabled: DaemonConfig = toml::from_str("[tracing]\nendpoint = 'http://collector:4318/v1/traces'").expect("tracing config");
    let config = enabled.tracing.expect("enabled");
    assert_eq!(config.service_name, "flotilla-daemon");
    assert_eq!(config.sampling, 1.0);
    let custom: DaemonConfig =
        toml::from_str("[tracing]\nendpoint = 'https://collector/v1/traces'\nservice_name = 'test-daemon'\nsampling = 0.25")
            .expect("custom");
    let config = custom.tracing.expect("enabled");
    assert_eq!((config.service_name.as_str(), config.sampling), ("test-daemon", 0.25));
}

// Existing daemon.toml files predate [web]; they load with the default link prefix.
#[test]
fn web_link_prefix_is_optional() {
    let config: DaemonConfig = toml::from_str("host_name = \"my-host\"").expect("pre-[web] daemon config");
    assert_eq!(config.web, WebConfig::default());
    let config: DaemonConfig = toml::from_str("[web]\nlink_prefix = \"https://flotilla.work/flotilla\"").expect("[web] daemon config");
    assert_eq!(config.web.link_prefix.as_deref(), Some("https://flotilla.work/flotilla"));
}

// `[[notify.ntfy]]` is new: configs without it publish nothing, and a typo in it is refused, as
// host-local config is strict.
#[test]
fn notify_ntfy_is_optional_and_strict() {
    let config: DaemonConfig = toml::from_str("host_name = \"my-host\"").expect("pre-[notify] daemon config");
    assert!(config.notify.ntfy.is_empty());
    let config: DaemonConfig = toml::from_str(
        "[[notify.ntfy]]\nperson = \"person:robert\"\nurl = \"https://ntfy.lab.flotilla.work\"\ntopic = \"robert-attention\"\ntoken_file = \"~/.config/flotilla/ntfy-robert-token\"",
    )
    .expect("[[notify.ntfy]] daemon config");
    let [ntfy] = config.notify.ntfy.as_slice() else { panic!("one ntfy topic: {:?}", config.notify) };
    assert_eq!((ntfy.person_name(), ntfy.topic.as_str()), (Ok("robert"), "robert-attention"));
    let typo = toml::from_str::<DaemonConfig>(
        "[[notify.ntfy]]\nperson = \"person:robert\"\nurl = \"https://ntfy\"\ntopic = \"t\"\ntoken_file = \"t\"\ntitle = \"x\"",
    );
    assert!(typo.expect_err("unknown field refused").to_string().contains("title"));
    let unnamed = NtfyConfig { person: "robert".into(), url: "https://ntfy".into(), topic: "t".into(), token_file: "t".into() };
    assert!(unnamed.person_name().is_err());
}

// Behaviour (#5540): `[manifests] git_credential` names the one repository its token is for, and a
// setting that could not be followed is refused, without repeating a URL that holds a password.
#[test]
fn a_charter_is_fetched_with_a_token_only_where_that_can_be_done() {
    const RELAY: &str = "[relay]\nendpoint = \"https://r.example\"\ninstall_id = \"i\"\nconsumer_token_file = \"/t\"\n";
    let read = |relay: &str, setting: &str, binding: &str| {
        let manifests =
            format!("[manifests]\ndir = \"/d\"\nsource = \"s\"\nreconciler_root = \"h\"\n{setting}\n[manifests.binding]\n{binding}\n");
        toml::from_str::<DaemonConfig>(&format!("{relay}{manifests}")).expect("daemon.toml").charter_token_repository()
    };
    let at = |repo: &str| format!("kind = \"repository\"\nrepo = \"{repo}\"\nbranch = \"main\"");
    let set = "git_credential = \"flotilla-work\"";
    for repo in ["https://github.com/acme/fleet", "https://github.com/acme/fleet.git", "https://GitHub.com/acme/fleet/"] {
        assert_eq!(read(RELAY, set, &at(repo)), Ok(Some("acme/fleet".into())), "{repo}");
        assert_eq!(read(RELAY, "", &at(repo)), Ok(None), "{repo} without the setting");
    }
    for repo in [
        "git@github.com:acme/fleet.git",
        "ssh://git@github.com/acme/fleet",
        "http://github.com/acme/fleet",
        "https://me:hunter2@github.com/acme/fleet",
        "https://github.com.example/acme/fleet",
        "https://forge.example/acme/fleet",
        "https://github.com/acme",
        "https://github.com/acme/fleet/tree",
        "https://github.com/acme/..",
    ] {
        let refused = read(RELAY, set, &at(repo)).expect_err(repo);
        assert!(refused.contains("https://github.com/<owner>/<name>") && !refused.contains("hunter2"), "{refused}");
    }
    let refused = read("", set, &at("https://github.com/acme/fleet")).expect_err("no relay");
    assert!(refused.contains("needs [relay], which this host does not have"), "{refused}");
    let refused = read(RELAY, set, "kind = \"local_directory\"\ndirectory = \"/fleet\"").expect_err("a directory");
    assert!(refused.contains("[manifests.binding] of kind \"repository\""), "{refused}");
}
