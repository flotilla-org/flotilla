use flotilla_client::endpoint::DaemonEndpoint;
use flotilla_protocol::{arg, arg::Arg, ResolvedAttachAction, ResolvedAttachPlan};
use std::{convert::Infallible, process::Command};

pub fn attach_argv(plan: &ResolvedAttachPlan) -> Result<(String, Vec<String>), String> {
    let [ResolvedAttachAction::Command(args)] = plan.0.as_slice() else {
        return Err("attach resolution must produce exactly one command".to_string());
    };
    let mut argv = args
        .iter()
        .map(|value| {
            Ok(match value {
                Arg::Literal(value) | Arg::Quoted(value) => value.clone(),
                Arg::NestedCommand(inner) => arg::flatten(inner, 1),
                Arg::EnvAssignment { key, value } => {
                    arg::validate_env_key(key)?;
                    format!("{key}={value}")
                }
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if argv.is_empty() {
        return Err("attach resolution produced an empty command".to_string());
    }
    let program = argv.remove(0);
    Ok((program, argv))
}

/// Resolve the viewer's first hop, rather than executing a daemon-local plan.
/// The destination comes from the viewer's hosts.toml; native OpenSSH inherits
/// the console handles and carries terminal resize through its allocated PTY.
pub fn remote_attach_plan(
    hosts: &flotilla_config::HostsConfig,
    host: &flotilla_protocol::HostName,
    reference: &str,
    mode: flotilla_protocol::commands::AttachMode,
) -> Result<ResolvedAttachPlan, String> {
    use flotilla_config::ssh_destination;
    use flotilla_protocol::commands::AttachMode;

    let mut routes = hosts.hosts.values().filter(|route| route.expected_host_name == host.as_str());
    let route = routes.next().ok_or_else(|| format!("host {host} has no configured SSH route from this viewer"))?;
    if routes.next().is_some() {
        return Err(format!("host {host} has ambiguous SSH routes from this viewer"));
    }
    // The foreground viewer prints phase and stamps its own PM pane. The
    // recursive hop traverses transport only; transient also accepts durable
    // session/convoy/role references without stamping a remote PM pane.
    let mut command = vec![
        Arg::Literal("flotilla".into()),
        Arg::Literal("attach".into()),
        Arg::Literal("--transient".into()),
        Arg::Literal("--host".into()),
        Arg::Quoted(host.to_string()),
    ];
    match mode {
        AttachMode::Default => command.push(Arg::Literal("--watch".into())),
        AttachMode::PreferTake => {}
        AttachMode::Strict => command.push(Arg::Literal("--strict".into())),
        AttachMode::Take => command.push(Arg::Literal("--take".into())),
    }
    command.push(Arg::Literal("--".into()));
    command.push(Arg::Quoted(reference.into()));
    Ok(ResolvedAttachPlan::command(vec![
        Arg::Literal("ssh".into()),
        Arg::Literal("-t".into()),
        Arg::Literal("-o".into()),
        Arg::Literal("BatchMode=yes".into()),
        Arg::Literal("--".into()),
        Arg::Quoted(ssh_destination(&route.hostname, route.user.as_deref())),
        Arg::NestedCommand(vec![
            Arg::Literal("${SHELL:-/bin/sh}".into()),
            Arg::Literal("-l".into()),
            Arg::Literal("-c".into()),
            Arg::NestedCommand(command),
        ]),
    ]))
}

/// Scope terminal state to the child lifetime, including spawn and wait errors.
#[cfg(any(windows, test))]
fn with_raw_terminal<T, S>(
    enter: impl FnOnce() -> Result<S, String>,
    restore: impl FnOnce(S),
    run: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    struct Restore<F: FnOnce()>(Option<F>);
    impl<F: FnOnce()> Drop for Restore<F> {
        fn drop(&mut self) {
            if let Some(restore) = self.0.take() {
                restore();
            }
        }
    }
    let state = enter()?;
    let _restore = Restore(Some(|| restore(state)));
    run()
}

// Windows ENABLE_PROCESSED_INPUT, ENABLE_LINE_INPUT and ENABLE_ECHO_INPUT
// occupy bits 0..2. Preserve window/VT input and every other console flag.
#[cfg(any(windows, test))]
fn raw_input_mode(mode: u32) -> u32 {
    #[cfg(windows)]
    let cooked_input = windows_console::COOKED_INPUT;
    // Portable tests exercise the documented Windows flag layout without
    // linking console APIs on Unix.
    #[cfg(all(test, not(windows)))]
    let cooked_input = 0x0007;
    mode & !cooked_input
}

#[cfg(windows)]
mod windows_console {
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
    };

    pub(super) const COOKED_INPUT: u32 = ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT;
    const _: () = assert!(COOKED_INPUT == 0x0007);

    pub(super) struct Modes {
        input: HANDLE,
        output: HANDLE,
        input_mode: u32,
        // Native SSH inherits this handle and may change its console mode;
        // restore the captured output state even though we only alter input.
        output_mode: u32,
    }

    pub(super) fn enter() -> Result<Modes, String> {
        // The foreground CLI has not entered dashboard mouse/raw modes.
        // Capture its console state before handing the terminal to the child.
        // SAFETY: standard handles are borrowed for the child lifetime; mode
        // pointers refer to live u32s. No handle is closed by this module.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if input.is_null() || output.is_null() || input == INVALID_HANDLE_VALUE || output == INVALID_HANDLE_VALUE {
                return Err("attach requires Windows console input and output; missing or invalid standard handle".into());
            }
            let mut input_mode = 0;
            let mut output_mode = 0;
            if GetConsoleMode(input, &mut input_mode) == 0 || GetConsoleMode(output, &mut output_mode) == 0 {
                return Err(format!(
                    "attach requires Windows console input and output (redirected handles are unsupported): {}",
                    std::io::Error::last_os_error()
                ));
            }
            let modes = Modes { input, output, input_mode, output_mode };
            let raw = super::raw_input_mode(input_mode);
            if SetConsoleMode(input, raw) == 0 {
                let error = std::io::Error::last_os_error();
                restore(modes);
                return Err(format!("could not enter raw terminal mode: {error}"));
            }
            Ok(modes)
        }
    }

    pub(super) fn restore(modes: Modes) {
        // SAFETY: these are the borrowed standard handles captured by enter.
        unsafe {
            if SetConsoleMode(modes.input, modes.input_mode) == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "failed to restore console input mode");
            }
            if SetConsoleMode(modes.output, modes.output_mode) == 0 {
                tracing::warn!(error = %std::io::Error::last_os_error(), "failed to restore console output mode");
            }
        }
    }
}

/// Replace this process with the single resolved attach command. The real TTY
/// chain then carries bytes, resize signals, stderr, and exit status natively.
#[cfg(unix)]
pub fn exec_attach_plan(plan: &ResolvedAttachPlan) -> Result<Infallible, String> {
    use std::os::unix::process::CommandExt;

    let (program, args) = attach_argv(plan)?;
    let error = Command::new(&program).args(args).exec();
    Err(format!("could not exec {program} attach hop: {error}"))
}

/// Run the single resolved attach command on platforms without process
/// replacement, then terminate with the command's exit status.
#[cfg(windows)]
pub fn exec_attach_plan(plan: &ResolvedAttachPlan) -> Result<Infallible, String> {
    let (program, args) = attach_argv(plan)?;
    let status = with_raw_terminal(windows_console::enter, windows_console::restore, || {
        Command::new(&program).args(args).status().map_err(|error| format!("could not start {program} attach hop: {error}"))
    })?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Preserve process-spawn attachment on platforms without Unix exec or a
/// Windows console adapter.
#[cfg(not(any(unix, windows)))]
pub fn exec_attach_plan(plan: &ResolvedAttachPlan) -> Result<Infallible, String> {
    let (program, args) = attach_argv(plan)?;
    let status = Command::new(&program).args(args).status().map_err(|error| format!("could not start {program} attach hop: {error}"))?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Run the attach command as a child and report how it ended (`None` when a
/// signal killed it), so the caller can tell a cleat reattach request from an
/// ordinary end. The child keeps the terminal; its status is the only signal.
/// Unlike exec, this process stays alive, so SIGTERM and SIGHUP sent to it
/// alone are forwarded to the child rather than orphaning it.
pub fn run_attach_plan_waiting(plan: &ResolvedAttachPlan) -> Result<Option<i32>, String> {
    let (program, args) = attach_argv(plan)?;
    // Installed before the spawn so no signal can take the default action in
    // between; until the child exists the handler only records them, and they are honoured once it does.
    #[cfg(unix)]
    let forward = signal_forward::install();
    let mut child = Command::new(&program).args(args).spawn().map_err(|error| format!("could not start {program} attach hop: {error}"))?;
    #[cfg(unix)]
    forward.child(child.id());
    let status = child.wait().map_err(|error| format!("could not wait for {program} attach hop: {error}"))?;
    // A termination request ends the attach, whatever status cleat then picks.
    #[cfg(unix)]
    if forward.terminated() {
        return Ok(None);
    }
    Ok(status.code())
}

#[cfg(unix)]
mod signal_forward {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static CHILD: AtomicI32 = AtomicI32::new(0);
    const SIGNALS: [libc::c_int; 2] = [libc::SIGTERM, libc::SIGHUP];

    static TERMINATED: AtomicBool = AtomicBool::new(false);

    extern "C" fn forward(signal: libc::c_int) {
        TERMINATED.store(true, Ordering::SeqCst);
        let pid = CHILD.load(Ordering::SeqCst);
        if pid > 0 {
            // SAFETY: kill is async-signal-safe; the pid is our live child's.
            unsafe { libc::kill(pid, signal) };
        }
    }

    /// The handler state is process-global, so only one attach child may be
    /// supervised at a time: a guard holds `SUPERVISING` until it is dropped.
    pub struct Guard([libc::sighandler_t; 2], #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    static SUPERVISING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Guard {
        pub fn terminated(&self) -> bool {
            TERMINATED.load(Ordering::SeqCst)
        }

        pub fn child(&self, pid: u32) {
            CHILD.store(pid as i32, Ordering::SeqCst);
            // A request that arrived before the child existed is honoured now.
            if TERMINATED.load(Ordering::SeqCst) {
                // SAFETY: the pid is our live child's.
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            }
        }
    }

    pub fn install() -> Guard {
        let supervising = SUPERVISING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        CHILD.store(0, Ordering::SeqCst);
        TERMINATED.store(false, Ordering::SeqCst);
        let mut previous = [libc::SIG_DFL; 2];
        for (slot, signal) in previous.iter_mut().zip(SIGNALS) {
            // SAFETY: installing a handler that only calls async-signal-safe kill.
            *slot = unsafe { libc::signal(signal, forward as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        }
        Guard(previous, supervising)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            CHILD.store(0, Ordering::SeqCst);
            for (previous, signal) in self.0.iter().zip(SIGNALS) {
                // SAFETY: restoring the handlers saved in `self.0`.
                unsafe { libc::signal(signal, *previous) };
            }
        }
    }
}

/// Translate a daemon-relative plan exactly once at the client endpoint seam.
pub fn client_attach_plan(
    endpoint: &DaemonEndpoint,
    plan: flotilla_protocol::ResolvedAttachPlan,
    binding: Option<&flotilla_protocol::AttachBinding>,
    reference: &str,
    mode: flotilla_protocol::commands::AttachMode,
    load_hosts: impl FnOnce() -> Result<flotilla_config::HostsConfig, String>,
) -> Result<flotilla_protocol::ResolvedAttachPlan, String> {
    match endpoint {
        DaemonEndpoint::Local(_) => Ok(plan),
        DaemonEndpoint::Ssh(_) => {
            let binding = binding.ok_or("remote attach response has no host binding")?;
            remote_attach_plan(&load_hosts()?, &binding.host, binding.session.as_deref().unwrap_or(reference), mode)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use flotilla_protocol::{arg::Arg, HostName, ResolvedAttachPlan};

    use super::{attach_argv, client_attach_plan};
    use crate::cli::args::Cli;

    // Raw input disables processing, line buffering and echo, while preserving
    // every unrelated flag (including window and VT input for native SSH).
    // Exhaust all ten documented input-mode bits and the u32 maximum boundary.
    #[test]
    fn raw_input_preserves_unrelated_console_flags() {
        for mode in (0..=0x03ff).chain([u32::MAX]) {
            let raw = super::raw_input_mode(mode);
            assert_eq!(raw & 0x0007, 0);
            assert_eq!(raw & !0x0007, mode & !0x0007);
        }
    }

    // Raw mode spans the child lifetime and is restored on success, spawn/wait
    // failure, and unwinding. These fakes replace only the console/process seam.
    #[test]
    fn raw_terminal_restores_after_child_exit_and_failure() {
        use std::cell::RefCell;
        for outcome in [Ok(()), Err("spawn failed".to_string()), Err("wait failed".to_string())] {
            let events = RefCell::new(Vec::new());
            let result = super::with_raw_terminal(
                || {
                    events.borrow_mut().push("enter");
                    Ok(())
                },
                |_| events.borrow_mut().push("restore"),
                || {
                    events.borrow_mut().push("child");
                    outcome.clone()
                },
            );
            assert_eq!(result, outcome);
            assert_eq!(*events.borrow(), ["enter", "child", "restore"]);
        }
        let events = RefCell::new(Vec::new());
        let result = super::with_raw_terminal(
            || Err::<(), _>("no console".to_string()),
            |_| events.borrow_mut().push("restore"),
            || {
                events.borrow_mut().push("child");
                Ok(())
            },
        );
        assert!(result.is_err());
        assert!(events.borrow().is_empty());
        let restored = std::cell::Cell::new(false);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = super::with_raw_terminal(|| Ok(()), |_| restored.set(true), || -> Result<(), String> { panic!("child panic") });
        }));
        assert!(panic.is_err());
        assert!(restored.get());
    }

    // The viewer must route to the binding host with its own SSH destination,
    // preserving all seat modes and refusing missing or duplicate routes.
    // Exhaustive finite cases cover every mode and route cardinality.
    #[test]
    fn remote_attach_uses_viewer_routes_and_preserves_seat_mode() {
        use flotilla_config::HostsConfig;
        use flotilla_protocol::{commands::AttachMode, HostName};
        let hosts: HostsConfig = serde_json::from_value(serde_json::json!({"hosts": {"kiwi": {
            "hostname": "kiwi-alias", "user": "crew", "expected_host_name": "kiwi"
        }}}))
        .expect("hosts");
        for (mode, flag) in [
            (AttachMode::Default, Some("--watch")),
            (AttachMode::PreferTake, None),
            (AttachMode::Strict, Some("--strict")),
            (AttachMode::Take, Some("--take")),
        ] {
            let plan = super::remote_attach_plan(&hosts, &HostName::new("kiwi"), "crew session", mode).expect("route");
            let (program, args) = attach_argv(&plan).expect("argv");
            assert_eq!(program, "ssh");
            assert_eq!(&args[..5], ["-t", "-o", "BatchMode=yes", "--", "crew@kiwi-alias"]);
            let [flotilla_protocol::ResolvedAttachAction::Command(argv)] = plan.0.as_slice() else { panic!("single command") };
            let Arg::NestedCommand(shell) = argv.last().expect("remote command") else { panic!("login shell") };
            assert_eq!(&shell[..3], [Arg::Literal("${SHELL:-/bin/sh}".into()), Arg::Literal("-l".into()), Arg::Literal("-c".into())]);
            let Arg::NestedCommand(command) = shell.last().expect("attach command") else { panic!("attach argv") };
            assert_eq!(
                &command[..5],
                [
                    Arg::Literal("flotilla".into()),
                    Arg::Literal("attach".into()),
                    Arg::Literal("--transient".into()),
                    Arg::Literal("--host".into()),
                    Arg::Quoted("kiwi".into())
                ]
            );
            assert_eq!(&command[command.len() - 2..], [Arg::Literal("--".into()), Arg::Quoted("crew session".into())]);
            let seat_args = &command[5..command.len() - 2];
            assert_eq!(seat_args, &flag.map(|flag| vec![Arg::Literal(flag.into())]).unwrap_or_default());
        }
        assert!(super::remote_attach_plan(&hosts, &HostName::new("missing"), "s", AttachMode::Default).is_err());
        let duplicate: HostsConfig = serde_json::from_value(serde_json::json!({"hosts": {
            "first": {"hostname": "one", "expected_host_name": "kiwi"},
            "second": {"hostname": "two", "expected_host_name": "kiwi"}
        }}))
        .expect("duplicate routes");
        assert!(super::remote_attach_plan(&duplicate, &HostName::new("kiwi"), "s", AttachMode::Default).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn termination_sent_to_the_parent_reaches_the_attach_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("terminated");
        let ready = dir.path().join("ready");
        let plan = ResolvedAttachPlan(vec![flotilla_protocol::ResolvedAttachAction::Command(
            [
                "sh",
                "-c",
                "trap 'touch \"$1\"; exit 7' TERM; touch \"$2\"; while :; do sleep 0.05; done",
                "sh",
                marker.to_str().expect("marker path"),
                ready.to_str().expect("ready path"),
            ]
            .into_iter()
            .map(|part| Arg::Literal(part.into()))
            .collect(),
        )]);
        let waiting_for = ready.clone();
        // The child is a real subprocess; poll its marker file on a real thread.
        std::thread::spawn(move || {
            // Signal only once the child has its trap in place.
            while !waiting_for.exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            // SAFETY: signalling our own process; the forwarding handler is installed.
            unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
        });
        // A termination request ends the attach even though the child chose a status.
        assert_eq!(super::run_attach_plan_waiting(&plan).expect("attach child runs"), None);
        assert!(marker.exists(), "the child received the forwarded SIGTERM");
    }

    // Glue: one mapping from the structured assignment to env's argv element.
    // Direct argv rejects the same invalid identifiers as shell flattening,
    // while reporting a recoverable error to the caller.
    #[test]
    fn env_assignment_rejects_invalid_argv_keys() {
        for key in ["", "A=B", "FOO-BAR", "9KEY", "A;cmd"] {
            let plan = ResolvedAttachPlan::command(vec![
                Arg::Literal("env".into()),
                Arg::EnvAssignment { key: key.into(), value: "value".into() },
            ]);
            assert!(attach_argv(&plan).is_err());
        }
    }

    // Direct argv has no shell boundary: assignment values retain their bytes.
    #[test]
    fn env_assignment_becomes_unquoted_argv() {
        let plan = ResolvedAttachPlan::command(vec![
            Arg::Literal("env".into()),
            Arg::EnvAssignment { key: "KEY".into(), value: "it's a $VALUE".into() },
            Arg::Literal("bash".into()),
        ]);
        let (program, args) = attach_argv(&plan).expect("attach argv");
        assert_eq!(program, "env");
        assert_eq!(args, ["KEY=it's a $VALUE", "bash"]);
    }

    #[test]
    fn attach_plan_becomes_direct_argv_without_a_shell_boundary() {
        let plan = ResolvedAttachPlan::command(vec![
            Arg::Literal("docker".into()),
            Arg::Literal("exec".into()),
            Arg::Literal("-it".into()),
            Arg::Quoted("crew box".into()),
            Arg::Literal("cleat".into()),
            Arg::Literal("attach".into()),
            Arg::Quoted("crew session".into()),
        ]);

        let (program, args) = attach_argv(&plan).expect("single attach command");

        assert_eq!(program, "docker");
        assert_eq!(args, ["exec", "-it", "crew box", "cleat", "attach", "crew session"]);
    }

    #[test]
    fn nested_remote_command_is_one_ssh_argv_element() {
        let plan = ResolvedAttachPlan::command(vec![
            Arg::Literal("ssh".into()),
            Arg::Literal("-t".into()),
            Arg::Quoted("udder".into()),
            Arg::NestedCommand(vec![Arg::Literal("flotilla".into()), Arg::Literal("attach".into()), Arg::Quoted("crew session".into())]),
        ]);

        let (program, args) = attach_argv(&plan).expect("single SSH command");

        assert_eq!(program, "ssh");
        assert_eq!(args, ["-t", "udder", "flotilla attach 'crew session'"]);
    }

    #[test]
    fn remote_attach_cli_endpoint_selects_viewer_route() {
        use flotilla_protocol::{arg::Arg, commands::AttachMode, AttachBinding, ResolvedAttachAction, ResolvedAttachPlan};
        let daemon_plan = ResolvedAttachPlan::shell_command("daemon-only-terminal-pool");
        let hosts = || {
            serde_json::from_value(serde_json::json!({"hosts": {"kiwi": {
                "hostname": "viewer-route", "expected_host_name": "kiwi"
            }}}))
            .map_err(|error| error.to_string())
        };
        let remote =
            Cli::try_parse_from(["flotilla", "--daemon", "ssh://kiwi", "attach", "--host", "kiwi", "role-ref"]).expect("remote CLI");
        let endpoint = remote.daemon_endpoint().expect("endpoint");
        for session in [None, Some("resolved-session".to_string())] {
            let binding = AttachBinding::builder().host(HostName::new("kiwi")).namespace("flotilla").maybe_session(session.clone()).build();
            let plan = client_attach_plan(&endpoint, daemon_plan.clone(), Some(&binding), "role-ref", AttachMode::Take, hosts)
                .expect("viewer plan");
            assert_ne!(plan, daemon_plan);
            let [ResolvedAttachAction::Command(args)] = plan.0.as_slice() else { panic!("one hop") };
            assert_eq!(args.first(), Some(&Arg::Literal("ssh".into())));
            assert!(args.contains(&Arg::Quoted("viewer-route".into())));
            let Arg::NestedCommand(shell) = args.last().expect("shell") else { panic!("shell command") };
            let Arg::NestedCommand(command) = shell.last().expect("command") else { panic!("attach command") };
            assert_eq!(command.last(), Some(&Arg::Quoted(session.unwrap_or_else(|| "role-ref".into()))));
        }
        assert!(client_attach_plan(&endpoint, daemon_plan.clone(), None, "ref", AttachMode::Default, hosts).is_err());
        assert!(client_attach_plan(
            &endpoint,
            daemon_plan.clone(),
            Some(&AttachBinding::builder().host(HostName::new("kiwi")).namespace("flotilla").build()),
            "ref",
            AttachMode::Default,
            || Err("config unavailable".into())
        )
        .is_err());
        let local = Cli::try_parse_from(["flotilla", "--socket", "local.sock", "attach", "ref"]).expect("local CLI");
        let result = client_attach_plan(
            &local.daemon_endpoint().expect("local endpoint"),
            daemon_plan.clone(),
            None,
            "ref",
            AttachMode::Default,
            || panic!("local attach must not load viewer routes"),
        )
        .expect("local plan");
        assert_eq!(result, daemon_plan);
    }

    // A checkout binding has no durable session. Remote clients must route
    // to the selected checkout host and retain its path and requested seat.
    // Glue cases cover all seat modes and paths requiring shell quoting.
    #[test]
    fn remote_attach_checkout_routes_host_only_binding() {
        use flotilla_protocol::{arg::Arg, commands::AttachMode, AttachBinding, ResolvedAttachAction, ResolvedAttachPlan};
        let cli = Cli::try_parse_from(["flotilla", "--daemon", "ssh://hub", "attach", "--transient", "--host", "kiwi", "/work/checkout"])
            .expect("checkout CLI");
        let binding = AttachBinding::builder().host(HostName::new("kiwi")).namespace("checkout-ns").build();
        for path in ["/work/checkout", "/work/space and 'quote'", "-checkout"] {
            for (mode, flag) in [
                (AttachMode::Default, Some("--watch")),
                (AttachMode::PreferTake, None),
                (AttachMode::Strict, Some("--strict")),
                (AttachMode::Take, Some("--take")),
            ] {
                let plan = client_attach_plan(
                    &cli.daemon_endpoint().expect("endpoint"),
                    ResolvedAttachPlan::shell_command("daemon-only"),
                    Some(&binding),
                    path,
                    mode,
                    || {
                        serde_json::from_value(serde_json::json!({"hosts": {"route": {
                            "hostname": "viewer-kiwi", "expected_host_name": "kiwi"
                        }}}))
                        .map_err(|error| error.to_string())
                    },
                )
                .expect("checkout viewer route");
                let [ResolvedAttachAction::Command(args)] = plan.0.as_slice() else { panic!("one SSH hop") };
                assert!(args.contains(&Arg::Quoted("viewer-kiwi".into())));
                let Arg::NestedCommand(shell) = args.last().expect("shell") else { panic!("shell") };
                let Arg::NestedCommand(command) = shell.last().expect("command") else { panic!("attach") };
                assert!(command.windows(2).any(|pair| pair == [Arg::Literal("--host".into()), Arg::Quoted("kiwi".into())]));
                assert!(command.contains(&Arg::Literal("--transient".into())));
                assert_eq!(command.last(), Some(&Arg::Quoted(path.into())));
                assert_eq!(command[command.len() - 2], Arg::Literal("--".into()));
                for seat in ["--watch", "--strict", "--take"] {
                    assert_eq!(command.contains(&Arg::Literal(seat.into())), flag == Some(seat));
                }
            }
        }
    }
}
