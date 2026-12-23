//! Tender.app's install and the command-line tools, against real files in a
//! temporary home. A script stands in for `tenderctl`, which registers with
//! launchd: it writes down what it was asked and answers as the test says.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::Duration;

use tempfile::TempDir;
use wheelhouse_suite::{link_tool, link_tools, point, Bundle, Linked, TenderSetup, TenderState, Worker, PROGRAMS, TENDER_PAYLOAD};

const APPROVE: &str = "Tender agent: waiting for approval in Login Items";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn script(path: &Path, text: &str) {
    write(path, &format!("#!/bin/sh\n{text}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn plist(key: &str, version: &str) -> String {
    format!("<plist><dict>\n  <key>{key}</key>\n  <string>{version}</string>\n</dict></plist>\n")
}

/// The tests' payload is a directory, copied; ditto's is macOS's own test.
fn copy(archive: &Path, into: &Path) -> Result<(), String> {
    let from = PathBuf::from(fs::read_to_string(archive).unwrap());
    let copied = Command::new("cp").arg("-R").arg(from).arg(into).status().unwrap();
    copied.success().then_some(()).ok_or_else(|| "cp failed".into())
}

fn broken(_: &Path, into: &Path) -> Result<(), String> {
    write(&into.join("Tender.app/Contents/MacOS/tenderctl"), "half of it");
    Err("the archive ends early".into())
}

struct Mac {
    dir: TempDir,
}

impl Mac {
    /// Wheelhouse.app needing Tender `minimum`, carrying Tender `carried`.
    fn new(minimum: &str, carried: &str) -> Mac {
        let mac = Mac { dir: TempDir::new().unwrap() };
        let contents = mac.contents();
        write(&contents.join("Info.plist"), &plist("WheelhouseTenderMinimumVersion", minimum));
        for name in PROGRAMS {
            script(&contents.join("MacOS").join(name), "");
        }
        let payload = mac.dir.path().join("payload/Tender.app");
        mac.tender_at(&payload, carried);
        write(&contents.join(TENDER_PAYLOAD), payload.to_str().unwrap());
        mac.registering(0, "Tender agent: enabled");
        mac
    }

    fn contents(&self) -> PathBuf {
        self.dir.path().join("Wheelhouse.app/Contents")
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn installed(&self) -> PathBuf {
        self.home().join("Applications/Tender.app")
    }

    fn tender_at(&self, app: &Path, version: &str) {
        write(&app.join("Contents/Info.plist"), &plist("CFBundleVersion", version));
        let dir = self.dir.path().display();
        script(
            &app.join("Contents/MacOS/tenderctl"),
            &format!("echo \"$@\" >> '{dir}/asked'\ncat '{dir}/says'\nexit $(cat '{dir}/exits')"),
        );
    }

    fn registering(&self, exits: i32, says: &str) {
        write(&self.dir.path().join("exits"), &exits.to_string());
        write(&self.dir.path().join("says"), &format!("{says}\n"));
    }

    /// What tenderctl was asked since the last look.
    fn asked(&self) -> Vec<String> {
        let log = self.dir.path().join("asked");
        let asked = fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_owned).collect();
        let _ = fs::remove_file(log);
        asked
    }

    fn bundle(&self) -> Bundle {
        Bundle::of(&self.contents().join("MacOS/wheelhouse")).expect("a bundle with its parts")
    }

    fn setup(&self) -> TenderSetup {
        TenderSetup::unpacking_with(self.bundle(), self.home(), copy)
    }

    fn version(&self) -> String {
        fs::read_to_string(self.installed().join("Contents/Info.plist")).unwrap()
    }

    /// What is in ~/Applications.
    fn applications(&self) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(self.home().join("Applications")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

#[test]
fn a_mac_without_tender_gets_the_one_wheelhouse_carries_and_registers_it() {
    let mac = Mac::new("3", "4");
    assert_eq!(*mac.setup().step(), TenderState::Ready);
    assert_eq!(mac.version(), plist("CFBundleVersion", "4"));
    assert_eq!(mac.applications(), ["Tender.app"]);
    assert_eq!(mac.asked(), ["register"]);
}

#[test]
fn a_tender_older_than_the_minimum_is_replaced_and_registered_again() {
    let mac = Mac::new("3.1", "4");
    mac.tender_at(&mac.installed(), "3.0.9");
    assert_eq!(*mac.setup().step(), TenderState::Ready);
    assert_eq!(mac.version(), plist("CFBundleVersion", "4"));
    assert_eq!(mac.applications(), ["Tender.app"]);
    assert_eq!(mac.asked(), ["register --replace"]);
}

/// Numbers, not text: 10 is newer than 4. At the minimum is new enough, even
/// when Wheelhouse carries a newer one.
#[test]
fn a_tender_at_the_minimum_or_newer_is_left_as_it_is() {
    for version in ["3", "10"] {
        let mac = Mac::new("3", "4");
        mac.tender_at(&mac.installed(), version);
        write(&mac.installed().join("kept"), "");
        assert_eq!(*mac.setup().step(), TenderState::Ready);
        assert_eq!(mac.version(), plist("CFBundleVersion", version));
        assert!(mac.installed().join("kept").exists());
        assert_eq!(mac.asked(), ["register"]);
    }
}

#[test]
fn a_tender_whose_version_cant_be_read_is_left_alone_and_said() {
    let mac = Mac::new("3", "4");
    write(&mac.installed().join("Contents/Info.plist"), "bplist00");
    assert!(matches!(mac.setup().step(), TenderState::Failed(why) if why.contains("Tender.app gives no version")));
    assert_eq!(fs::read_to_string(mac.installed().join("Contents/Info.plist")).unwrap(), "bplist00");
    assert_eq!(mac.asked(), Vec::<String>::new());
}

#[test]
fn an_install_that_fails_leaves_the_old_tender_whole() {
    let mac = Mac::new("3", "4");
    mac.tender_at(&mac.installed(), "2");
    let mut setup = TenderSetup::unpacking_with(mac.bundle(), mac.home(), broken);
    assert_eq!(*setup.step(), TenderState::Failed("the archive ends early".into()));
    assert_eq!(mac.version(), plist("CFBundleVersion", "2"));
    assert_eq!(mac.applications(), ["Tender.app"]);

    let stale = Mac::new("3", "2");
    stale.tender_at(&stale.installed(), "1");
    assert!(matches!(stale.setup().step(), TenderState::Failed(why) if why.contains("older than the 3.0.0 it needs")));
    assert_eq!(stale.version(), plist("CFBundleVersion", "1"));
}

/// Wheelhouse ended, or launchd refused, after the bundle was swapped: the
/// next try still registers the new one in the old one's place.
#[test]
fn a_replaced_tender_that_wasnt_registered_yet_is_registered_as_replaced_next_time() {
    let mac = Mac::new("3", "4");
    mac.tender_at(&mac.installed(), "2");
    mac.registering(1, "unregister before registering again failed");
    let mut setup = mac.setup();
    assert!(matches!(setup.step(), TenderState::Failed(why) if why.contains("unregister before registering again failed")));
    mac.registering(0, "Tender agent: enabled");
    assert_eq!(*mac.setup().step(), TenderState::Ready);
    assert_eq!(mac.asked(), ["register --replace", "register --replace"]);
    assert_eq!(mac.applications(), ["Tender.app"]);
}

#[test]
fn approval_in_login_items_is_waited_for_and_carried_on_from() {
    let mac = Mac::new("3", "4");
    mac.registering(2, APPROVE);
    let mut setup = mac.setup();
    assert_eq!(*setup.step(), TenderState::AwaitingApproval);
    mac.registering(0, APPROVE);
    assert_eq!(*setup.step(), TenderState::AwaitingApproval);
    mac.registering(0, "Tender agent: enabled");
    assert_eq!(*setup.step(), TenderState::Ready);
    // `register` opens System Settings, so looking again must not ask for it.
    assert_eq!(mac.asked(), ["register", "status", "status"]);
}

#[test]
fn a_person_who_closed_login_items_can_have_it_opened_again() {
    let mac = Mac::new("3", "4");
    mac.registering(2, APPROVE);
    let mut setup = mac.setup();
    setup.step();
    setup.again();
    assert_eq!(*setup.step(), TenderState::AwaitingApproval);
    assert_eq!(mac.asked(), ["register", "register"]);
}

#[test]
fn a_fleet_hosts_own_tender_is_used_and_none_is_installed_beside_it() {
    let mac = Mac::new("3", "4");
    write(&mac.home().join("Library/LaunchAgents/work.flotilla.tender.plist"), "");
    assert_eq!(*mac.setup().step(), TenderState::Ready);
    assert!(!mac.home().join("Applications").exists());
}

#[test]
fn the_worker_wakes_its_host_with_each_state_and_tries_again_when_asked() {
    let mac = Mac::new("3", "4");
    mac.registering(1, "register failed: no launchd");
    let (wake, woken) = channel();
    let mut worker = Worker::start(mac.setup(), move || wake.send(()).unwrap()).unwrap();
    let until = |worker: &mut Worker, wanted: &TenderState| {
        while worker.state() != wanted {
            woken.recv_timeout(Duration::from_secs(30)).expect("a wake with the next state");
        }
    };
    until(&mut worker, &TenderState::Failed("Tender couldn't be registered: register failed: no launchd".into()));
    mac.registering(0, "Tender agent: enabled");
    worker.retry();
    until(&mut worker, &TenderState::Ready);
}

#[test]
fn a_bare_build_is_no_bundle_and_a_bundle_says_what_it_lacks() {
    let mac = Mac::new("3", "4");
    assert!(Bundle::of(&mac.dir.path().join("build/wheelhouse")).is_none());
    assert_eq!(mac.bundle().missing(), Vec::<PathBuf>::new());
    let cleat = mac.contents().join("MacOS/cleat");
    fs::remove_file(&cleat).unwrap();
    assert_eq!(mac.bundle().missing(), [cleat]);
    fs::remove_file(mac.contents().join(TENDER_PAYLOAD)).unwrap();
    assert!(Bundle::of(&mac.contents().join("MacOS/wheelhouse")).is_none());
}

#[test]
fn the_bundles_programs_come_first_on_the_path_once() {
    let mac = Mac::new("3", "4");
    let programs = mac.contents().join("MacOS").display().to_string();
    let ours = format!("{programs}:{}", mac.installed().join("Contents/MacOS").display());
    let path = mac.bundle().search_path(Some("/usr/bin:/bin".into()), &mac.home());
    assert_eq!(path.to_str().unwrap(), format!("{ours}:/usr/bin:/bin"));
    assert_eq!(mac.bundle().search_path(Some(path.clone()), &mac.home()), path);
    assert_eq!(mac.bundle().search_path(None, &mac.home()).to_str().unwrap(), ours);
}

#[test]
fn the_tools_are_linked_into_the_bundle_and_tender_links_its_own() {
    let mac = Mac::new("3", "4");
    mac.setup().step();
    mac.asked();
    mac.registering(0, "linked tender");
    let (all, said) = link_tools(&mac.bundle(), &mac.home());
    assert!(all && said.contains("linked tender"), "{said}");
    for name in ["flotilla", "cleat"] {
        assert_eq!(fs::read_link(mac.home().join(".local/bin").join(name)).unwrap(), mac.contents().join("MacOS").join(name));
    }
    assert_eq!(mac.asked(), ["install-command-line-tools"]);
    assert!(link_tools(&mac.bundle(), &mac.home()).0, "linking again changes nothing");
}

#[test]
fn only_a_link_into_an_app_bundle_is_repointed() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("Wheelhouse.app/Contents/MacOS/flotilla");
    let link = dir.path().join("bin/flotilla");
    assert_eq!(link_tool(&link, &target).unwrap(), Linked::Linked);
    assert_eq!(link_tool(&link, &target).unwrap(), Linked::Already);

    let moved = dir.path().join("Applications/Wheelhouse.app/Contents/MacOS/flotilla");
    assert_eq!(link_tool(&link, &moved).unwrap(), Linked::Linked);
    assert_eq!(fs::read_link(&link).unwrap(), moved);

    // fleet-install's, and another program of the bundle.
    for theirs in ["/opt/fleet/current/bin/flotilla", "/Applications/Wheelhouse.app/Contents/MacOS/cleat"] {
        fs::remove_file(&link).unwrap();
        symlink(theirs, &link).unwrap();
        assert!(matches!(link_tool(&link, &target).unwrap(), Linked::Refused(why) if why.contains(theirs)));
        assert_eq!(fs::read_link(&link).unwrap(), Path::new(theirs));
    }
    fs::remove_file(&link).unwrap();
    fs::write(&link, "mine").unwrap();
    assert!(matches!(link_tool(&link, &target).unwrap(), Linked::Refused(_)));
    assert_eq!(fs::read_to_string(&link).unwrap(), "mine");
}

/// Programs already running follow the fleet the person connects to next.
#[test]
fn the_command_socket_leads_to_the_fleet_last_pointed_at() {
    let dir = TempDir::new().unwrap();
    let link = dir.path().join("dashboard/flotilla.sock");
    let serve = |name: &str| (UnixListener::bind(dir.path().join(name)).unwrap(), dir.path().join(name));
    let ((first, first_at), (second, second_at)) = (serve("first"), serve("second"));
    for (listener, at) in [(&first, &first_at), (&second, &second_at)] {
        point(&link, Some(at)).unwrap();
        let _caller = UnixStream::connect(&link).unwrap();
        listener.set_nonblocking(true).unwrap();
        listener.accept().expect("the connection came here");
    }
    point(&link, None).unwrap();
    point(&link, None).unwrap();
    assert!(UnixStream::connect(&link).is_err());
}

/// macOS runs a download that wasn't moved from a path that goes away.
#[test]
fn nothing_links_into_a_translocated_app() {
    let mac = Mac::new("3", "4");
    let place = mac.dir.path().join("AppTranslocation/7C1F/d");
    fs::create_dir_all(&place).unwrap();
    fs::rename(mac.dir.path().join("Wheelhouse.app"), place.join("Wheelhouse.app")).unwrap();
    let bundle = Bundle::of(&place.join("Wheelhouse.app/Contents/MacOS/wheelhouse")).unwrap();
    let (all, said) = link_tools(&bundle, &mac.home());
    assert!(!all && said.contains("Applications folder"), "{said}");
    assert!(!mac.home().join(".local").exists());
}

/// The archive as the build makes it, quarantined as a download's contents
/// are.
#[cfg(target_os = "macos")]
#[test]
fn ditto_unpacks_the_payload_without_its_quarantine() {
    let mac = Mac::new("3", "4");
    let archive = mac.contents().join(TENDER_PAYLOAD);
    let app = mac.dir.path().join("payload/Tender.app");
    let run = |program: &str, args: &[&str]| Command::new(program).args(args).output().unwrap();
    assert!(run("/usr/bin/ditto", &["-c", "-k", "--keepParent", app.to_str().unwrap(), archive.to_str().unwrap()]).status.success());
    let mark = ["-w", "com.apple.quarantine", "0081;00000000;Safari;", archive.to_str().unwrap()];
    assert!(run("/usr/bin/xattr", &mark).status.success());
    assert_eq!(*TenderSetup::new(mac.bundle(), mac.home()).step(), TenderState::Ready);
    assert_eq!(mac.version(), plist("CFBundleVersion", "4"));
    let marks = run("/usr/bin/xattr", &["-r", mac.installed().to_str().unwrap()]);
    assert!(!String::from_utf8_lossy(&marks.stdout).contains("com.apple.quarantine"));
}
