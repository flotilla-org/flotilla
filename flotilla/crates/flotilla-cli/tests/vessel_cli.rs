//! The pushed executable parses help and refuses host-only surfaces without a daemon.
use std::process::Command;

#[test]
fn help_hooks_and_host_surface_refusal_are_standalone() {
    let binary = env!("CARGO_BIN_EXE_flotilla-vessel");
    for args in [vec!["--help"], vec!["hook", "--help"]] {
        let result = Command::new(binary).args(args).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    }
    let result = Command::new(binary).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("host CLI"));
    let result = Command::new(binary).args(["vessel-agent"]).output().unwrap();
    assert!(!result.status.success(), "drydock owns the sole agent");
}

// Behaviour (#6198): a crew's messages are typed to it, so the vessel CLI refuses to wait for them and
// says so.
#[test]
fn a_crew_does_not_wait_for_its_messages() {
    let result = Command::new(env!("CARGO_BIN_EXE_flotilla-vessel")).args(["wait", "--timeout", "0"]).output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("a crew's messages are typed to it"), "{result:?}");
}

// Behaviour (#5116): `flotilla table` in a vessel hands its sibling the vessel CLI's build id,
// the one `flotilla` and its siblings are built with, so the sibling's check that it is its
// parent's build passes. A stand-in sibling beside a copy of the binary reports what it was given.
#[cfg(unix)]
#[test]
fn table_hands_its_sibling_the_shared_build_id() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("flotilla");
    std::fs::copy(env!("CARGO_BIN_EXE_flotilla-vessel"), &binary).unwrap();
    let sibling = dir.path().join("flotilla-table");
    std::fs::write(&sibling, "#!/bin/sh\nprintf '%s' \"$FLOTILLA_PARENT_BUILD\"\n").unwrap();
    std::fs::set_permissions(&sibling, std::fs::Permissions::from_mode(0o755)).unwrap();
    let result = Command::new(&binary)
        .args(["table", "--version"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.path())
        .env("FLOTILLA_DAEMON_SOCKET", dir.path().join("flotilla.sock"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let handed = String::from_utf8_lossy(&result.stdout);
    assert_eq!(handed, env!("FLOTILLA_BUILD_ID"), "the sibling is handed the shared build id");
    assert_ne!(handed, env!("CARGO_PKG_VERSION"), "not the package version");
}
