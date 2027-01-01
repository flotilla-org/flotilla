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

// Behaviour (#5274): a name `flotilla resource` gave up fails, naming the command to run now with
// what was typed, and asks no daemon: none runs here, and a script is stopped before it does
// anything. Deleting one replica is not answered with the command that deletes the record itself.
#[test]
fn a_retired_resource_name_is_refused_with_the_command_that_replaced_it() {
    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let refused = |arguments: &str| {
        let output = installed(directory.path(), &[&["resource"], &arguments.split(' ').collect::<Vec<_>>()[..]].concat());
        assert_eq!(output.status.code(), Some(1), "{arguments}");
        assert!(output.stdout.is_empty(), "{arguments}");
        String::from_utf8(output.stderr).expect("UTF-8")
    };
    for (old, new) in [
        ("apply --file a.json --host feta", "flotilla manifest apply --file a.json --host feta"),
        ("apply -f a.json", "flotilla manifest apply -f a.json"),
        ("sync projects app", "flotilla manifest sync projects app"),
        ("adopt projects app --namespace ops", "flotilla manifest adopt projects app --namespace ops"),
        ("explain projects app --json", "flotilla manifest explain projects app --json"),
        ("delete projects app", "flotilla manifest delete projects app"),
        ("delete hosts kiwi --replica gone", "flotilla fleet forget-home gone"),
        ("delete --replica=gone hosts kiwi", "flotilla fleet forget-home gone"),
        ("reconcile-now ConvoyEnsure governor", "flotilla reconcile ConvoyEnsure governor"),
        ("remove-remote key git@host:a/b", "flotilla repo remove-remote key git@host:a/b"),
        ("remove-remote key url --host feta", "flotilla host feta repo remove-remote key url"),
        ("remove-remote --host=feta key a;b", "flotilla host feta repo remove-remote key 'a;b'"),
        ("list repositories --include-replicas", "flotilla table"),
        ("get Host kiwi", "flotilla table"),
        ("watch ConvoyEnsure --from-cursor abc", "flotilla table"),
    ] {
        let said = refused(old);
        assert!(said.contains(&format!("`{new}`")), "{old}: {said}");
    }
    for dropped in ["patch-status hosts kiwi --file s.json", "dedup-sweep"] {
        assert!(refused(dropped).contains("nothing replaces it"), "{dropped}");
    }
    assert!(refused("frob").contains("unrecognized subcommand 'frob'"));
}

// Behaviour (#5274): each command a refusal names is one this binary takes, so none sends a person
// to another refusal. Help is asked of each, which needs no daemon.
#[test]
fn the_commands_that_replaced_the_resource_names_exist() {
    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    for replaced in [
        "manifest apply",
        "manifest sync",
        "manifest adopt",
        "manifest explain",
        "manifest delete",
        "reconcile",
        "repo remove-remote",
        "fleet forget-home",
    ] {
        let output = installed(directory.path(), &[&replaced.split(' ').collect::<Vec<_>>()[..], &["--help"]].concat());
        let help = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(output.status.success() && help.contains(&format!("flotilla {replaced}")), "{replaced}: {help}");
    }
}

// Behaviour (#5370): `flotilla people` runs the flotilla-people beside it on this machine's own
// directories and socket, with what followed it.
#[cfg(unix)]
#[test]
fn people_runs_the_flotilla_people_beside_it() {
    use std::os::unix::fs::PermissionsExt;

    let _alone = alone();
    let directory = tempfile::tempdir().expect("directory");
    let people = directory.path().join("flotilla-people");
    std::fs::write(&people, "#!/bin/sh\nprintf '%s\\n' \"$FLOTILLA_PARENT_BUILD\" \"$@\"\nexit 7\n").expect("flotilla-people");
    std::fs::set_permissions(&people, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let global = ["--config-dir", "/c", "--state-dir", "/s", "--socket", "/d", "--json", "--fleet", "lab"];
    let output = installed(directory.path(), &[&global[..], &["people", "remove", "sam"]].concat());
    assert_eq!(output.status.code(), Some(7), "{}", String::from_utf8_lossy(&output.stderr));
    let received = String::from_utf8(output.stdout).expect("UTF-8");
    let handed = ["--socket", "/d", "--config-dir", "/c", "--state-dir", "/s", "--json", "--fleet", "lab", "remove", "sam"];
    assert_eq!(received.lines().collect::<Vec<_>>(), [&[env!("FLOTILLA_BUILD_ID")], &handed[..]].concat());
}
