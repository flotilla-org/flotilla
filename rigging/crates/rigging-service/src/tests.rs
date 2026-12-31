//! Nothing here reaches a service manager: [`Host`] stands in for all three,
//! holding what they would, and definitions are written to a temporary home.
//! Where the system has a tool that checks a definition without installing
//! it, the last tests hand it one.

use std::{
    process::{Command, Output},
    sync::Mutex,
};

use async_trait::async_trait;
use hegel::generators as gs;
use rigging_process::ChannelLabel;
use tempfile::TempDir;

use super::*;

const SID: &str = "S-1-5-21-1-2-3-1001";
const SERVICE: Service =
    Service { unit: "tender", label: "work.flotilla.tender", task: "Tender", description: "Tender daemon", command: "tender service" };

/// What a service manager holds under the service's name.
#[derive(Clone)]
struct Job {
    /// The file it was read from, or on Windows its XML.
    source: String,
    running: bool,
}

/// One machine: its service manager, and a home directory.
struct Host {
    home: TempDir,
    job: Mutex<Option<Job>>,
    /// The commands that change something, in order.
    changes: Mutex<Vec<String>>,
    /// An account variable, on Windows.
    variable: &'static str,
}

impl Host {
    fn new() -> Arc<Self> {
        let home = tempfile::tempdir().expect("home");
        Arc::new(Self { home, job: Mutex::default(), changes: Mutex::default(), variable: "" })
    }

    fn unit(&self) -> PathBuf {
        self.home.path().join("config/systemd/user/tender.service")
    }

    fn plist(&self) -> PathBuf {
        launchd::plist(&SERVICE, self.home.path())
    }

    fn managers(self: &Arc<Self>) -> [Manager; 3] {
        let home = self.home.path().to_owned();
        [Platform::Systemd, Platform::Launchd { home, uid: 501 }, Platform::TaskScheduler { sid: SID.into() }]
            .map(|platform| Manager { platform, runner: Arc::clone(self) as Arc<dyn CommandRunner> })
    }

    fn changes(&self) -> Vec<String> {
        std::mem::take(&mut *self.changes.lock().expect("changes"))
    }

    fn hold(&self, source: impl Into<String>, running: bool) {
        *self.job.lock().expect("job") = Some(Job { source: source.into(), running });
    }

    fn answer(&self, command: &str, args: &[&str]) -> (i32, String) {
        let mut job = self.job.lock().expect("job");
        let ok = (0, String::new());
        let reads = matches!((command, args), ("systemctl", [_, "show", ..]) | ("launchctl", ["print", ..]) | ("powershell.exe", _));
        if !reads {
            let home = self.home.path().to_string_lossy().into_owned();
            self.changes.lock().expect("changes").push(format!("{command} {}", args.join(" ")).replace(&home, "~"));
        }
        let run = |job: &mut Option<Job>, running| job.iter_mut().for_each(|job| job.running = running);
        match (command, args) {
            ("systemctl", ["--user", "show", "--property=UnitPath"]) => {
                let own = self.home.path().join("config/systemd");
                (0, format!("UnitPath={0}/user.control {0}/user /etc/systemd/user\n", own.display()))
            }
            ("systemctl", ["--user", "show", "tender.service", _]) => match &*job {
                None => (0, "MainPID=0\nLoadState=not-found\nActiveState=inactive\nSubState=dead\n".into()),
                Some(Job { source, running }) => {
                    let (pid, active, sub) = if *running { (42, "active", "running") } else { (0, "failed", "failed") };
                    let program =
                        read(Path::new(source)).expect("unit").and_then(|text| between(&text, "ExecStart=\"", "\"").map(String::from));
                    let program = program.unwrap_or_default();
                    let start = format!("{{ path={program} ; argv[]={program} serve ; ignore_errors=no ; pid=0 }}");
                    (
                        0,
                        format!(
                            "MainPID={pid}\nExecStart={start}\nLoadState=loaded\nActiveState={active}\nSubState={sub}\nFragmentPath={source}\n"
                        ),
                    )
                }
            },
            ("systemctl", ["--user", "daemon-reload"]) => {
                let unit = self.unit();
                match &*job {
                    None if unit.exists() => *job = Some(Job { source: unit.display().to_string(), running: false }),
                    Some(_) if !unit.exists() => *job = None,
                    _ => {}
                }
                ok
            }
            ("systemctl", ["--user", "enable", _]) => ok,
            ("systemctl", ["--user", verb @ ("start" | "stop"), _]) => {
                run(&mut job, *verb == "start");
                ok
            }
            ("systemctl", ["--user", "disable", "--now", _]) => {
                run(&mut job, false);
                ok
            }
            ("launchctl", ["print", "gui/501/work.flotilla.tender"]) => match &*job {
                None => (113, "Could not find service".into()),
                Some(Job { source, running }) => {
                    let (state, pid) = if *running { ("running", "\tpid = 42\n") } else { ("not running", "") };
                    let text = read(Path::new(source)).expect("plist").unwrap_or_default();
                    let program = between(&text, "<array>\n        <string>", "<").map(|path| format!("\tprogram = {path}\n"));
                    let program = program.unwrap_or_default();
                    // The endpoint's own state is not the job's.
                    (
                        0,
                        format!(
                            "gui/501/work.flotilla.tender = {{\n\tendpoints = {{\n\t\tstate = active\n\t\tpid = 7\n\t}}\n\tpath = \
                             {source}\n\tstate = {state}\n{program}{pid}}}\n"
                        ),
                    )
                }
            },
            ("launchctl", ["enable", _]) => ok,
            ("launchctl", ["bootstrap", "gui/501", file]) => {
                *job = Some(Job { source: (*file).into(), running: true });
                ok
            }
            ("launchctl", ["kickstart", _]) => {
                run(&mut job, true);
                ok
            }
            // It says so while the job is still ending.
            ("launchctl", ["bootout", _]) => {
                *job = None;
                (36, "Operation now in progress".into())
            }
            ("powershell.exe", [.., script]) if script.contains("GetEnvironmentVariable") => (0, format!("{}\r\n", self.variable)),
            ("powershell.exe", _) => match &*job {
                None => ok,
                Some(Job { source, running }) => (0, format!("{}\r\n{source}\r\n", if *running { "Running" } else { "Ready" })),
            },
            ("schtasks.exe", ["/Create", "/TN", _, "/XML", file, "/F"]) => {
                let bytes = fs::read(file).expect("the task's file");
                let units: Vec<u16> = bytes.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
                let xml = String::from_utf16(&units).expect("UTF-16");
                let xml = xml.strip_prefix('\u{feff}').expect("a byte order mark").to_owned();
                let running = job.as_ref().is_some_and(|job| job.running);
                *job = Some(Job { source: xml, running });
                ok
            }
            ("schtasks.exe", ["/Change", _, _, "/DISABLE"]) => ok,
            ("schtasks.exe", [verb @ ("/Run" | "/End"), "/TN", _]) => {
                run(&mut job, *verb == "/Run");
                ok
            }
            ("schtasks.exe", ["/Delete", "/TN", _, "/F"]) => {
                *job = None;
                ok
            }
            _ => panic!("unexpected: {command} {args:?}"),
        }
    }
}

#[async_trait]
impl CommandRunner for Host {
    async fn run(&self, command: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(command, args, cwd, label).await?.into_result(command)
    }

    async fn run_output(&self, command: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let (code, stdout) = self.answer(command, args);
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(code) })
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

fn program(path: &str) -> Program {
    // Absolute on the system the test runs on, as `install` requires.
    let path = if cfg!(windows) { format!("C:{path}") } else { path.to_owned() };
    Program { path: path.into(), args: vec!["serve".into()], environment: vec![] }
}

// Installed, running, stopped and removed, on every platform.
#[tokio::test(start_paused = true)]
async fn a_service_comes_and_goes() {
    for index in 0..3 {
        let host = Host::new();
        let manager = &host.managers()[index];
        assert_eq!(manager.status(&SERVICE).await, Ok(Status::absent()));
        assert_eq!(manager.uninstall(&SERVICE).await, Ok(false));
        assert_eq!(host.changes(), [""; 0]);

        let first = program("/opt/a b/tender");
        let status = manager.install(&SERVICE, &first).await.expect("install");
        assert_eq!((status.installed, status.running, &status.program), (Installed::Yes, true, &Some(first.path.clone())));
        assert_eq!(status, manager.status(&SERVICE).await.expect("status"));

        // The same again leaves it running; another binary restarts it.
        let stops = ["--user stop", "bootout", "/End"];
        host.changes();
        manager.install(&SERVICE, &first).await.expect("install again");
        let changes = host.changes();
        assert!(!changes.iter().any(|change| stops.iter().any(|stop| change.contains(stop))), "{changes:?}");
        let second = program("/opt/new/tender");
        let status = manager.install(&SERVICE, &second).await.expect("replace");
        assert_eq!((status.running, status.program), (true, Some(second.path.clone())));
        let changes = host.changes();
        assert!(changes.iter().any(|change| stops.iter().any(|stop| change.contains(stop))), "{changes:?}");

        // One that died is started again.
        host.job.lock().expect("job").as_mut().expect("job").running = false;
        let status = manager.status(&SERVICE).await.expect("status");
        assert_eq!((status.installed, status.running), (Installed::Yes, false));
        assert!(manager.install(&SERVICE, &second).await.expect("start").running);

        assert_eq!(manager.uninstall(&SERVICE).await, Ok(true));
        assert_eq!(manager.status(&SERVICE).await, Ok(Status::absent()));
        assert!(!host.unit().exists() && !host.plist().exists());
    }
}

/// Which manager, what is there already, and how it is named.
type Case = (usize, fn(&Host, &str), &'static str);

// The lab's unit (flotilla's fleet-install), an app's own agent, a mask, a
// dangling link, a task by hand: each is named, and nothing about it changes.
#[tokio::test]
async fn what_something_else_installed_is_left_alone() {
    let by_hand = "# managed by fleet-install\n[Service]\nExecStart=\"/fleet/tender\" serve\n";
    let cases: [Case; 6] = [
        (
            0,
            |host, text| {
                write(&host.unit(), text);
                host.hold(host.unit().display().to_string(), true);
            },
            "running: pid 42\nbinary: /fleet/tender",
        ),
        // Written, and not yet read by systemd.
        (0, |host, text| write(&host.unit(), text), "tender.service"),
        (0, |host, _| host.hold("/etc/systemd/user/tender.service", false), "/etc/systemd/user/tender.service"),
        (1, |host, text| write(&host.plist(), text), "work.flotilla.tender.plist"),
        (1, |host, _| host.hold("(submitted by smd.332)", true), "(submitted by smd.332)"),
        (
            2,
            |host, _| host.hold(r"<Task><Exec><Command>C:\tender.exe</Command><Arguments>serve</Arguments></Exec></Task>", true),
            r"binary: C:\tender.exe",
        ),
    ];
    for (index, set_up, named) in cases {
        let host = Host::new();
        set_up(&host, by_hand);
        let manager = &host.managers()[index];
        let before = [read(&host.unit()), read(&host.plist())];
        assert_eq!(manager.status(&SERVICE).await.expect("status").installed, Installed::ByAnother);
        for refused in [
            manager.install(&SERVICE, &program("/opt/tender")).await.expect_err("install"),
            manager.uninstall(&SERVICE).await.expect_err("uninstall"),
        ] {
            assert!(refused.contains("nothing was changed") && refused.contains(named), "{refused}");
        }
        assert_eq!(host.changes(), [""; 0]);
        assert_eq!([read(&host.unit()), read(&host.plist())], before);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_dangling_link_is_something_else() {
    let host = Host::new();
    fs::create_dir_all(host.unit().parent().expect("directory")).expect("directory");
    std::os::unix::fs::symlink("/nowhere", host.unit()).expect("link");
    assert_eq!(host.managers()[0].status(&SERVICE).await.expect("status").installed, Installed::ByAnother);
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("directory")).expect("directory");
    fs::write(path, text).expect("write");
}

// A task has no environment of its own, so one that would lack a variable is refused.
#[tokio::test]
async fn a_task_needs_the_account_to_hold_its_variables() {
    let mut host = Host::new();
    let mut program = program("/opt/tender");
    program.environment = vec![("TENDER_ROOT".into(), r"C:\root".into())];
    let refused = host.managers()[2].install(&SERVICE, &program).await.expect_err("only in this shell");
    assert!(refused.contains("setx TENDER_ROOT"), "{refused}");
    assert_eq!(host.changes(), [""; 0]);
    Arc::get_mut(&mut host).expect("one owner").variable = r"C:\root";
    assert!(host.managers()[2].install(&SERVICE, &program).await.expect("install").running);
    // What runs was started with the old value.
    Arc::get_mut(&mut host).expect("one owner").variable = r"D:\new";
    program.environment[0].1 = r"D:\new".into();
    host.changes();
    assert!(host.managers()[2].install(&SERVICE, &program).await.expect("install again").running);
    assert!(host.changes().iter().any(|change| change.contains("/End")));
}

#[tokio::test]
async fn a_program_that_cannot_be_written_down_is_refused() {
    let host = Host::new();
    for manager in host.managers() {
        let mut broken = program("/opt/tender");
        broken.environment = vec![("PATH".into(), "/bin\nExecStart=/bin/evil".into())];
        assert!(manager.install(&SERVICE, &broken).await.is_err());
        assert!(manager.install(&SERVICE, &Program { path: "tender".into(), ..broken }).await.is_err());
    }
    assert_eq!(host.changes(), [""; 0]);
}

#[test]
fn a_unit() {
    let program = Program {
        path: "/opt/100% $a \"b\"/tender".into(),
        args: vec!["serve".into(), "$HOME".into()],
        environment: vec![("PATH".into(), r"/a b:/c\d:/$x".into())],
    };
    assert_eq!(
        systemd::definition(&SERVICE, &program, "/opt/100% $a \"b\"/tender"),
        r#"# Written by `tender service install`, which replaces this file; `tender service uninstall`
# removes it. Your own settings belong in `systemctl --user edit tender`.
[Unit]
Description=Tender daemon

[Service]
ExecStart="/opt/100%% $a \"b\"/tender" "serve" "$$HOME"
Environment="PATH=/a b:/c\\d:/$x"
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
"#
    );
}

// What a definition says it runs is read back as it was given.
#[hegel::test]
fn xml_text_survives(tc: hegel::TestCase) {
    let text = tc.draw(gs::text());
    let escaped = xml_escape(&text);
    assert!(!escaped.contains(['<', '>', '"']));
    assert_eq!(xml_unescape(&escaped), text);
}

/// What `program`, a checker, says of `definition`, written to `name`.
fn check(command: &str, args: impl Fn(&str) -> Vec<String>, name: &str, definition: &[u8]) -> io::Result<Output> {
    let directory = tempfile::tempdir()?;
    let file = directory.path().join(name);
    fs::write(&file, definition)?;
    Command::new(command).args(args(&file.to_string_lossy())).output()
}

fn accepted(output: &Output) {
    let said = [&output.stdout, &output.stderr].map(|said| String::from_utf8_lossy(said).into_owned());
    assert!(output.status.success(), "{said:?}");
}

// Reads the unit alone: it asks nothing of a running systemd. A machine
// without systemd, such as a container, has nothing to ask.
#[cfg(target_os = "linux")]
#[test]
fn systemd_accepts_the_unit() {
    let program = Program { environment: vec![("PATH".into(), "/a b:/100%".into())], ..program("/bin/sh") };
    let unit = systemd::definition(&SERVICE, &program, "/bin/sh");
    let args = |file: &str| ["verify", "--user", "--man=no", file].map(String::from).to_vec();
    match check("systemd-analyze", args, "tender.service", unit.as_bytes()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => eprintln!("no systemd-analyze here: not checked"),
        output => accepted(&output.expect("systemd-analyze")),
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_accepts_the_agent() {
    let program = Program { environment: vec![("PATH".into(), "/a & b:/<c>".into())], ..program("/opt/a b/tender") };
    let agent = launchd::definition(&SERVICE, &program, "/opt/a b/tender", Path::new("/Users/p"));
    accepted(&check("plutil", |file| ["-lint", file].map(String::from).to_vec(), "agent.plist", agent.as_bytes()).expect("plutil"));
}

// TASK_VALIDATE_ONLY (1) checks a definition and registers nothing.
#[cfg(windows)]
#[test]
fn task_scheduler_accepts_the_task() {
    let sid = sid().expect("SID");
    let task = task_scheduler::definition(&SERVICE, &program(r"\a & b\tender.exe"), r"C:\a & b\tender.exe", &sid);
    let args = |file: &str| {
        let script = format!(
            "$ErrorActionPreference = 'Stop'; $service = New-Object -ComObject Schedule.Service; $service.Connect(); \
             $xml = [IO.File]::ReadAllText('{file}'); \
             $service.GetFolder('\\').RegisterTask('rigging-service-check', $xml, 1, $null, $null, 3) | Out-Null"
        );
        ["-NoProfile", "-NonInteractive", "-Command", &script].map(String::from).to_vec()
    };
    accepted(&check("powershell.exe", args, "task.xml", task.as_bytes()).expect("PowerShell"));
}
