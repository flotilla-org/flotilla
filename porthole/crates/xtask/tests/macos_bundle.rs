use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use xtask::{
    macos_bundle::{
        MetadataPackage, build_command_args, own_packages, parse_apple_development_identity, profile_name, validate_sign_identity,
    },
    macos_helper::{swift_build_args, swift_build_configuration},
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("xtask crate should live under crates/xtask")
        .to_path_buf()
}

#[test]
fn refresh_requires_bridge_before_replacing_existing_bundle() {
    let root = tempfile::tempdir().unwrap();
    let target_dir = root.path().join("custom artifacts");
    fs::write(root.path().join("Cargo.toml"), "[workspace]\nresolver = \"3\"\n").unwrap();
    let existing_bundle = target_dir.join("debug/Porthole.app/keep-existing-bundle");
    for path in [
        target_dir.join("debug/portholed"),
        target_dir.join("debug/porthole"),
        target_dir.join("swift/PortholeHelper/debug/PortholeHelper"),
        existing_bundle.clone(),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "existing").unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["bundle", "--platform", "macos", "--refresh", "--sign", "test identity"])
        .env_remove("JACKSTAY_BRIDGE_BIN")
        .env("CARGO_TARGET_DIR", &target_dir)
        .env_remove("PORTHOLE_SWIFT_SCRATCH_PATH")
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing binary:") && stderr.contains("jackstay-bridge"), "{stderr}");
    // A missing required executable leaves the existing bundle intact.
    assert_eq!(fs::read_to_string(existing_bundle).unwrap(), "existing");
}

#[test]
fn helper_info_plist_uses_helper_executable() {
    let plist = fs::read_to_string(workspace_root().join("apps/macos/bundle/Info.plist")).unwrap();
    assert!(plist.contains("<key>CFBundleIdentifier</key>"));
    assert!(plist.contains("<string>work.flotilla.porthole.dev</string>"));
    assert!(plist.contains("<key>CFBundleExecutable</key>"));
    assert!(plist.contains("<string>PortholeHelper</string>"));
    assert!(plist.contains("<key>LSUIElement</key>"));
    assert!(plist.contains("<true/>"));
    assert!(!plist.contains("<key>LSBackgroundOnly</key>"));
}

#[test]
fn macos_bundle_icon_input_exists() {
    assert!(workspace_root().join("apps/macos/bundle/Resources/icon.png").is_file());
}

#[test]
fn profile_name_defaults_to_debug() {
    assert_eq!(profile_name(false), "debug");
    assert_eq!(profile_name(true), "release");
}

#[test]
fn build_command_for_debug_packages() {
    let packages = ["porthole".to_owned(), "portholed".to_owned()];
    assert_eq!(
        build_command_args(false, &packages),
        vec!["build", "-p", "porthole", "-p", "portholed", "--locked"]
    );
}

#[test]
fn build_command_for_release_packages() {
    let packages = ["porthole".to_owned()];
    assert_eq!(
        build_command_args(true, &packages),
        vec!["build", "-p", "porthole", "--locked", "--release"]
    );
}

// In the monorepo tree the workspace holds every project; only Porthole's are built.
#[test]
fn own_packages_are_those_beneath_porthole() {
    let tree = PathBuf::from("/tree");
    let package = |name: &str, path: &str| MetadataPackage {
        name: name.to_owned(),
        manifest_path: tree.join(path),
    };
    let packages = [
        package("portholed", "porthole/crates/portholed/Cargo.toml"),
        package("jackstay", "jackstay/crates/jackstay/Cargo.toml"),
        package("porthole", "porthole/crates/porthole/Cargo.toml"),
        package("porthole-extra", "porthole-extra/crates/porthole-extra/Cargo.toml"),
    ];
    assert_eq!(own_packages(&packages, &tree.join("porthole")), vec!["porthole", "portholed"]);
}

// This checkout's own workspace: every package of Porthole's, and nothing else. The packages
// come from the tree's dependency graph, which buck2/regenerate.sh writes from `cargo metadata`
// and checks is current: Buck names it in FLOTILLA_WORKSPACE_GRAPH, and under Cargo it is in
// buck2/ at the tree's root. Their directories are tree-relative, so they are placed under a
// tree that does not exist, as `own_packages_are_those_beneath_porthole` does.
#[test]
fn own_packages_of_this_checkout() {
    let graph = std::env::var_os("FLOTILLA_WORKSPACE_GRAPH")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("../buck2/workspace-graph.json"));
    let graph: serde_json::Value = serde_json::from_str(&fs::read_to_string(graph).unwrap()).unwrap();
    let tree = PathBuf::from("/tree");
    let packages: Vec<MetadataPackage> = graph
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(key, package)| {
            Some(MetadataPackage {
                name: key.split(' ').next().unwrap().to_owned(),
                manifest_path: tree.join(package["directory"].as_str()?).join("Cargo.toml"),
            })
        })
        .collect();
    let own = own_packages(&packages, &tree.join("porthole"));
    for name in ["jackstay-bridge", "porthole", "portholed", "xtask"] {
        assert!(own.iter().any(|package| package == name), "{name} missing from {own:?}");
    }
    assert!(
        !own.iter()
            .any(|package| package.starts_with("jackstay") && package != "jackstay-bridge"),
        "{own:?}"
    );
}

#[test]
fn parses_first_apple_development_identity() {
    let output = r#"
  1) ABCDEF1234567890 "Developer ID Application: Example Corp (1234567890)"
  2) FEDCBA0987654321 "Apple Development: Alice Example (ABCDE12345)"
  3) 1111111111111111 "Apple Development: Bob Example (ABCDE12345)"
     3 valid identities found
"#;

    assert_eq!(
        parse_apple_development_identity(output).as_deref(),
        Some("Apple Development: Alice Example (ABCDE12345)")
    );
}

#[test]
fn ignores_adhoc_and_non_apple_development_identities() {
    let output = r#"
  1) 0000000000000000 "-"
  2) ABCDEF1234567890 "Developer ID Application: Example Corp (1234567890)"
"#;

    assert_eq!(parse_apple_development_identity(output), None);
}

#[test]
fn rejects_adhoc_explicit_signing_identity() {
    assert!(validate_sign_identity(Some("-")).is_err());
    assert!(validate_sign_identity(Some("")).is_err());
    assert!(validate_sign_identity(Some("Apple Development: Alice Example (ABCDE12345)")).is_ok());
}

#[test]
fn unsigned_candidate_rejects_a_signing_identity_before_building() {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["bundle", "--platform", "macos", "--unsigned", "--sign", "Example"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cannot be used with"));
}

#[test]
fn library_rejects_conflicting_signing_options_before_building() {
    let result = xtask::macos_bundle::run(xtask::macos_bundle::BundleOptions {
        release: false,
        refresh: false,
        sign: Some("Example".to_owned()),
        unsigned: true,
    });
    assert!(matches!(result, Err(xtask::macos_bundle::BundleError::InvalidSigningIdentity(_))));
}

#[test]
fn unsigned_refresh_assembles_without_security_or_codesign() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(root.join(".cargo/config.toml"), "[build]\ntarget-dir = \"custom artifacts\"\n").unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\nresolver = \"3\"\n").unwrap();
    for relative in [
        "apps/macos/bundle/Info.plist",
        "apps/macos/bundle/Resources/icon.png",
        "apps/macos/bundle/LaunchAgents/work.flotilla.porthole.daemon.plist",
        "custom artifacts/debug/porthole",
        "custom artifacts/debug/portholed",
        "custom artifacts/debug/jackstay-bridge",
        "custom artifacts/swift/PortholeHelper/debug/PortholeHelper",
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("JACKSTAY_BRIDGE_BIN")
        .env_remove("PORTHOLE_SWIFT_SCRATCH_PATH")
        .args(["bundle", "--platform", "macos", "--refresh", "--unsigned"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(stdout.contains("Central signing and promotion are required"));
    assert!(!stdout.contains("install/restart:"));
    // Refresh assembles from the target directory set in Cargo configuration.
    for name in ["PortholeHelper", "porthole", "portholed", "jackstay-bridge"] {
        assert_eq!(
            fs::read_to_string(root.join("custom artifacts/debug/Porthole.app/Contents/MacOS").join(name)).unwrap(),
            "fixture"
        );
    }
}

#[test]
fn swift_build_configuration_tracks_rust_profile() {
    assert_eq!(swift_build_configuration(false), "debug");
    assert_eq!(swift_build_configuration(true), "release");
}

#[test]
fn swift_build_uses_package_path_and_scratch_path() {
    assert_eq!(
        swift_build_args(Path::new("build-output"), false),
        vec![
            "build",
            "--package-path",
            "apps/macos/PortholeHelper",
            "--product",
            "PortholeHelper",
            "--scratch-path",
            &Path::new("build-output").join("swift").join("PortholeHelper").to_string_lossy(),
            "-c",
            "debug",
        ]
    );
}

#[test]
fn swift_build_release_uses_release_configuration() {
    assert_eq!(
        swift_build_args(Path::new("build-output"), true),
        vec![
            "build",
            "--package-path",
            "apps/macos/PortholeHelper",
            "--product",
            "PortholeHelper",
            "--scratch-path",
            &Path::new("build-output").join("swift").join("PortholeHelper").to_string_lossy(),
            "-c",
            "release",
        ]
    );
}
