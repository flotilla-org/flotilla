//! What `flotilla` alone does: its build identity, and the command it hands to `flotillad`.

use std::{
    path::Path,
    process::{Command, Output},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// One test at a time installs and runs binaries: a child forked while another thread writes an
/// executable holds that file open, and running it then fails as busy.
fn alone() -> MutexGuard<'static, ()> {
    static RUNNING: Mutex<()> = Mutex::new(());
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `flotilla` installed alone in a directory, run with `arguments`.
fn installed(directory: &Path, arguments: &[&str]) -> Output {
    let binary = directory.join("flotilla");
    if !binary.exists() {
        let built = env!("CARGO_BIN_EXE_flotilla");
        std::fs::hard_link(built, &binary).or_else(|_| std::fs::copy(built, &binary).map(|_| ())).expect("install flotilla");
    }
    Command::new(binary)
        .args(arguments)
        .env("HOME", directory)
        .env_remove("FLOTILLA_DAEMON")
        .env_remove("FLOTILLA_DAEMON_SOCKET")
        .env_remove("FLOTILLA_CONTAINED_HOST_DAEMON")
        .output()
        .expect("flotilla runs")
}

#[test]
fn flotilla_reports_its_build_and_interface_version_ranges() {
    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let output = installed(directory.path(), &["--version"]);
    let version = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(output.status.success());
    assert!(version.contains(&format!("wire={}", env!("FLOTILLA_BUILD_ID"))), "{version}");
    assert!(version.contains(&flotilla_protocol::versions::ranges()), "{version}");
}

// Shim `resource-validate-handoff`: scripts from before `flotillad validate` run a new
// generation's `flotilla resource validate`. The flotillad beside it gets the directories, the
// socket, the arguments and the build, and its status is the command's. A machine that holds only
// `flotilla` says what is missing.
#[cfg(unix)]
#[test]
fn resource_validate_runs_the_flotillad_beside_it() {
    use std::os::unix::fs::PermissionsExt;

    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let arguments = ["--socket", "/run/fleet.sock", "resource", "validate", "--from-daemon", "--skill-sources", "skills"];
    let alone = installed(directory.path(), &arguments);
    assert_eq!(alone.status.code(), Some(1));
    let refusal = String::from_utf8(alone.stderr).expect("UTF-8");
    assert!(refusal.contains("flotillad") && refusal.contains("holds only the client"), "{refusal}");

    // Stands in for the daemon's binary, at the process boundary.
    let flotillad = directory.path().join("flotillad");
    std::fs::write(&flotillad, "#!/bin/sh\necho \"$FLOTILLA_PARENT_BUILD\"\nprintf '%s\\n' \"$@\"\nexit 7\n").expect("flotillad");
    std::fs::set_permissions(&flotillad, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let handed = |arguments: &[&str]| {
        let output = installed(directory.path(), arguments);
        assert_eq!(output.status.code(), Some(7), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("UTF-8").lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let received = handed(&arguments);
    assert_eq!(received[0], env!("FLOTILLA_BUILD_ID"));
    let position = |argument: &str| received.iter().position(|each| each == argument).unwrap_or_else(|| panic!("{argument}: {received:?}"));
    assert_eq!(received[1], "validate");
    assert_eq!(received[position("--socket") + 1], "/run/fleet.sock");
    assert_eq!(received[received.len() - 3..], ["--from-daemon", "--skill-sources", "skills"]);

    let stopped = handed(&["--config-dir", "/c", "--state-dir", "/s", "resource", "validate", "--from-store"]);
    let after = |flag: &str| stopped.iter().skip_while(|each| *each != flag).nth(1).cloned();
    assert_eq!((after("--config-dir").as_deref(), after("--state-dir").as_deref()), (Some("/c"), Some("/s")));
    assert_eq!(stopped.last().map(String::as_str), Some("--from-store"));
}

// Behaviour: `flotilla store` is answered by the flotillad beside it, over this host's state directory,
// with what was asked, its help included, and its status is the command's.
#[cfg(unix)]
#[test]
fn store_runs_the_flotillad_beside_it() {
    use std::os::unix::fs::PermissionsExt;

    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let flotillad = directory.path().join("flotillad");
    std::fs::write(&flotillad, "#!/bin/sh\nprintf '%s\\n' \"$FLOTILLA_PARENT_BUILD\" \"$@\"\nexit 7\n").expect("flotillad");
    std::fs::set_permissions(&flotillad, std::fs::Permissions::from_mode(0o755)).expect("executable");
    for asked in [&["log", "convoy/fleet-coder#1"][..], &["show"], &["--help"]] {
        let output = installed(directory.path(), &[&["--config-dir", "/c", "--state-dir", "/s", "store"], asked].concat());
        assert_eq!(output.status.code(), Some(7), "{}", String::from_utf8_lossy(&output.stderr));
        let received = String::from_utf8(output.stdout).expect("UTF-8");
        assert_eq!(received.lines().collect::<Vec<_>>(), [&[env!("FLOTILLA_BUILD_ID"), "--state-dir", "/s", "store"], asked].concat());
    }
}

// Behaviour: a command that fails before it reaches the daemon says why on its first line, as every
// other refusal does, and says nothing else.
#[cfg(unix)]
#[test]
fn a_command_refused_its_socket_says_why_in_one_line() {
    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let refused = installed(directory.path(), &["--socket", "/nonexistent/none.sock", "convoy", "preview", "--json"]);
    assert_eq!(refused.status.code(), Some(1));
    let said = String::from_utf8(refused.stderr).expect("UTF-8");
    let [reason] = said.lines().collect::<Vec<_>>()[..] else { panic!("one line: {said}") };
    assert!(reason.starts_with("error: ") && reason.contains("nothing listens at /nonexistent/none.sock"), "{reason}");
    assert!(!said.contains('\u{1b}'), "{said:?}");
}
