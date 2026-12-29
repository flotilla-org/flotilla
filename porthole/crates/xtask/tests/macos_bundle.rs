use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use xtask::{
    build::{BINARIES, buck_args},
    macos_bundle::{parse_apple_development_identity, profile_name, validate_sign_identity},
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
    let target_dir = root.path().join("target");
    let existing_bundle = target_dir.join("debug/Porthole.app/keep-existing-bundle");
    for path in [
        target_dir.join("debug/portholed"),
        target_dir.join("debug/porthole"),
        target_dir.join("debug/PortholeHelper"),
        existing_bundle.clone(),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "existing").unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["bundle", "--platform", "macos", "--refresh", "--sign", "test identity"])
        .env_remove("JACKSTAY_BRIDGE_BIN")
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
fn each_binary_is_built_by_buck_to_its_place() {
    let out = Path::new("target").join("debug").join("porthole");
    let place = out.to_string_lossy();
    assert_eq!(
        buck_args(false, "//porthole:porthole-bin-porthole", &out),
        [
            "build",
            "--materializations",
            "all",
            "//porthole:porthole-bin-porthole",
            "--out",
            &place
        ]
    );
    assert_eq!(
        buck_args(true, "//porthole:porthole-bin-porthole", &out),
        [
            "build",
            "--materializations",
            "all",
            "-c",
            "flotilla.release=true",
            "//porthole:porthole-bin-porthole",
            "--out",
            &place
        ]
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
    for relative in [
        "apps/macos/bundle/Info.plist",
        "apps/macos/bundle/Resources/icon.png",
        "apps/macos/bundle/LaunchAgents/work.flotilla.porthole.daemon.plist",
        "target/debug/porthole",
        "target/debug/portholed",
        "target/debug/jackstay-bridge",
        "target/debug/PortholeHelper",
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(root)
        .env_remove("JACKSTAY_BRIDGE_BIN")
        .args(["bundle", "--platform", "macos", "--refresh", "--unsigned"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(stdout.contains("Central signing and promotion are required"));
    assert!(!stdout.contains("install/restart:"));
    for (name, _) in BINARIES {
        assert_eq!(
            fs::read_to_string(root.join("target/debug/Porthole.app/Contents/MacOS").join(name)).unwrap(),
            "fixture"
        );
    }
}
