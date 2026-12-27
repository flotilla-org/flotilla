use std::{
    ffi::{c_void, OsStr, OsString},
    io,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{ReadFile, WriteFile},
    System::{
        Console::{GenerateConsoleCtrlEvent, CTRL_C_EVENT, HPCON},
        Pipes::CreatePipe,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
            EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

use super::conpty::{self, ConptyApi, ConptyPreference};
use cleat_protocol::protocol::{ConptyInfo, ConptyKind};

use crate::{
    platform::ipc::{handle_has_available_bytes, SessionListener, SessionStream},
    protocol::SignalTarget,
    runtime::{AmbientSessionCoordinates, SessionMetadata, SessionProgram, AMBIENT_COORDINATE_ENV_NAMES},
};

const POSIX_SIGINT: i32 = 2;
const POSIX_SIGKILL: i32 = 9;
const POSIX_SIGTERM: i32 = 15;

pub struct PtyChild {
    api: ConptyApi,
    conpty_info: ConptyInfo,
    conpty: HPCON,
    process: HANDLE,
    thread: HANDLE,
    process_id: u32,
    input_write: HANDLE,
    output_read: HANDLE,
}

impl PtyChild {
    pub fn spawn_with_ambient(session: &SessionMetadata, coordinates: Option<&AmbientSessionCoordinates>) -> Result<Self, String> {
        let (api, conpty_info) = conpty::select(ConptyPreference::from_env());
        if !conpty_info.graphics_passthrough {
            eprintln!("cleat: session {} ConPTY: {}; Kitty graphics and sixel will not pass through", session.id, conpty_info.summary());
        }
        let pipes = Pipes::new()?;
        let conpty = match api.create(session.initial_size.cols, session.initial_size.rows, pipes.input_read, pipes.output_write) {
            Ok(conpty) => conpty,
            Err(err) => {
                pipes.close_all();
                return Err(err);
            }
        };
        let process = match spawn_with_conpty(&windows_shell_command(session), conpty, session, coordinates) {
            Ok(process) => process,
            Err(err) => {
                unsafe {
                    api.close(conpty);
                }
                pipes.close_all();
                return Err(err);
            }
        };
        unsafe {
            CloseHandle(pipes.input_read);
            CloseHandle(pipes.output_write);
        }

        Ok(Self {
            api,
            conpty_info,
            conpty,
            process: process.hProcess,
            thread: process.hThread,
            process_id: process.dwProcessId,
            input_write: pipes.input_write,
            output_read: pipes.output_read,
        })
    }

    /// The ConPTY chosen when this session's program started.
    pub fn conpty(&self) -> Option<&ConptyInfo> {
        Some(&self.conpty_info)
    }

    /// The bundled ConPTY greets its host with `CSI 1 t` and a DA1 query and
    /// holds the program's console connection until the DA1 reply arrives
    /// (up to 3 s). The inbox ConPTY sends neither.
    pub fn sends_startup_queries(&self) -> bool {
        self.conpty_info.kind == ConptyKind::Bundled
    }

    pub fn master_fd(&self) -> i32 {
        -1
    }

    pub fn set_nonblocking(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn read_output(&self, buf: &mut [u8]) -> Result<usize, io::Error> {
        match self.output_available() {
            Ok(true) => {}
            Ok(false) => return Err(io::Error::new(io::ErrorKind::WouldBlock, "ConPTY output pipe would block")),
            Err(err) => return Err(io::Error::other(err)),
        }

        let mut read = 0;
        let ok = unsafe { ReadFile(self.output_read, buf.as_mut_ptr(), buf.len() as u32, &mut read, null_mut()) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(read as usize)
        }
    }

    pub fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
        write_handle_all(self.input_write, bytes)
    }

    // ConPTY sizing is character-cell only; the pixel dimensions (used for the
    // unix PTY winsize) have no ConPTY equivalent and are ignored here.
    pub fn resize(&self, cols: u16, rows: u16, _width_px: u32, _height_px: u32) -> Result<(), String> {
        self.api.resize(self.conpty, cols, rows)
    }

    pub fn exited(&self) -> Result<Option<WindowsExitStatus>, String> {
        match unsafe { WaitForSingleObject(self.process, 0) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                let ok = unsafe { GetExitCodeProcess(self.process, &mut code) };
                if ok == 0 {
                    Err(last_error("GetExitCodeProcess"))
                } else {
                    Ok(Some(WindowsExitStatus { code }))
                }
            }
            WAIT_TIMEOUT => Ok(None),
            status => Err(format!("unexpected WaitForSingleObject status {status}")),
        }
    }

    pub fn leader_pid(&self) -> u32 {
        self.process_id
    }

    pub fn foreground_pgid(&self) -> Option<u32> {
        None
    }

    pub fn leader_cwd(&self) -> Option<PathBuf> {
        None
    }

    pub fn foreground_cwd(&self) -> Option<PathBuf> {
        None
    }

    pub fn dispatch_signal(&self, signal: i32, _target: SignalTarget) -> Result<(), String> {
        match signal {
            POSIX_SIGINT => {
                let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, self.process_id) };
                if ok == 0 {
                    Err(last_error("GenerateConsoleCtrlEvent"))
                } else {
                    Ok(())
                }
            }
            POSIX_SIGKILL | POSIX_SIGTERM => {
                let ok = unsafe { TerminateProcess(self.process, signal as u32) };
                if ok == 0 {
                    Err(last_error("TerminateProcess"))
                } else {
                    Ok(())
                }
            }
            _ => Err(format!("signal {signal} is not supported on Windows")),
        }
    }

    pub(crate) fn output_available(&self) -> Result<bool, String> {
        handle_has_available_bytes(self.output_read)
    }
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.input_write);
            CloseHandle(self.output_read);
            CloseHandle(self.thread);
            CloseHandle(self.process);
            self.api.close(self.conpty);
        }
    }
}

pub struct WindowsExitStatus {
    code: u32,
}

pub struct PollResult {
    pub listener_readable: bool,
    pub client_readable: bool,
    pub client_writable: bool,
    pub pty_readable: bool,
}

pub fn poll_session_ready(
    _listener: &SessionListener,
    client: Option<&SessionStream>,
    client_needs_write: bool,
    pty_child: &PtyChild,
    timeout_ms: i32,
) -> Result<PollResult, String> {
    // Named-pipe byte availability is not a reliable readiness boundary for
    // the foreground client stream here. The session loop owns an overlapped
    // read and applies the idle timeout when it drains client input, so this
    // flag means "client connected" on Windows rather than "bytes available".
    let client_readable = client.is_some();
    let pty_readable = pty_child.output_available()?;
    let listener_readable = true;

    if !client_readable && !pty_readable && timeout_ms > 0 {
        thread::sleep(Duration::from_millis(timeout_ms as u64));
    }

    Ok(PollResult { listener_readable, client_readable, client_writable: client_needs_write, pty_readable })
}

pub fn exit_code_from_wait_status(status: &WindowsExitStatus) -> i32 {
    status.code as i32
}

struct Pipes {
    input_read: HANDLE,
    input_write: HANDLE,
    output_read: HANDLE,
    output_write: HANDLE,
}

impl Pipes {
    fn new() -> Result<Self, String> {
        let attrs =
            SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 0 };

        let mut input_read = null_mut();
        let mut input_write = null_mut();
        let mut output_read = null_mut();
        let mut output_write = null_mut();

        unsafe {
            if CreatePipe(&mut input_read, &mut input_write, &attrs, 0) == 0 {
                return Err(last_error("CreatePipe input"));
            }
            if CreatePipe(&mut output_read, &mut output_write, &attrs, 0) == 0 {
                CloseHandle(input_read);
                CloseHandle(input_write);
                return Err(last_error("CreatePipe output"));
            }
        }

        Ok(Self { input_read, input_write, output_read, output_write })
    }

    /// Release every pipe end when session startup fails before the child owns them.
    fn close_all(self) {
        unsafe {
            CloseHandle(self.input_read);
            CloseHandle(self.input_write);
            CloseHandle(self.output_read);
            CloseHandle(self.output_write);
        }
    }
}

fn spawn_with_conpty(
    command_line: &str,
    conpty: HPCON,
    session: &SessionMetadata,
    coordinates: Option<&AmbientSessionCoordinates>,
) -> Result<PROCESS_INFORMATION, String> {
    let mut attr_size = 0;
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_size);
    }

    let mut attr_storage = vec![0u8; attr_size];
    let attr_list = attr_storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

    let initialized = unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) };
    if initialized == 0 {
        return Err(last_error("InitializeProcThreadAttributeList"));
    }

    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            conpty as *const c_void,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        )
    };
    if updated == 0 {
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        return Err(last_error("UpdateProcThreadAttribute"));
    }

    let mut startup_info: STARTUPINFOEXW = unsafe { zeroed() };
    startup_info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup_info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup_info.StartupInfo.hStdInput = null_mut();
    startup_info.StartupInfo.hStdOutput = null_mut();
    startup_info.StartupInfo.hStdError = null_mut();
    startup_info.lpAttributeList = attr_list;

    let mut process_info: PROCESS_INFORMATION = unsafe { zeroed() };
    let mut command_line = wide_null(command_line);
    let cwd = session.cwd.as_ref().map(|path| wide_null(&path.to_string_lossy()));
    let cwd_ptr = cwd.as_ref().map(|value| value.as_ptr()).unwrap_or_else(null);
    let variables = child_environment(session, coordinates)?;
    let application = match session.program() {
        SessionProgram::Argv(argv) => resolve_argv_program(&argv[0], environment_path(&variables), session.cwd.as_deref())?,
        _ => None,
    };
    let application = application.map(|path| path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<u16>>());
    let application_ptr = application.as_ref().map(|value| value.as_ptr()).unwrap_or_else(null);
    let mut environment = environment_block(variables)?;
    let environment_ptr = environment.as_mut_ptr().cast::<c_void>();
    let creation_flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;

    let created = unsafe {
        CreateProcessW(
            application_ptr,
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            creation_flags,
            environment_ptr,
            cwd_ptr,
            &startup_info as *const STARTUPINFOEXW as *const _,
            &mut process_info,
        )
    };

    unsafe {
        DeleteProcThreadAttributeList(attr_list);
    }

    if created == 0 {
        Err(last_error("CreateProcessW"))
    } else {
        Ok(process_info)
    }
}

#[cfg(test)]
fn child_environment_block(session: &SessionMetadata, coordinates: Option<&AmbientSessionCoordinates>) -> Result<Vec<u16>, String> {
    environment_block(child_environment(session, coordinates)?)
}

fn child_environment(
    session: &SessionMetadata,
    coordinates: Option<&AmbientSessionCoordinates>,
) -> Result<Vec<(OsString, OsString)>, String> {
    let inherited = session.environment_policy.base_environment();
    let identity = crate::terminal_identity::defaults(session.vt_engine, &inherited, &session.environment, session.cwd.as_deref());
    let mut variables: Vec<(OsString, OsString)> = inherited
        .into_iter()
        .filter(|(key, _)| {
            !crate::terminal_identity::is_identity(key)
                && !session.environment.iter().any(|(name, _)| key.eq_ignore_ascii_case(OsStr::new(name)))
                && !coordinates.is_some_and(|_| AMBIENT_COORDINATE_ENV_NAMES.iter().any(|name| key.eq_ignore_ascii_case(OsStr::new(name))))
        })
        .collect();
    variables.extend(identity);
    for (index, (name, value)) in session.environment.iter().enumerate() {
        if name.is_empty() || name.contains('=') {
            return Err("environment name must be non-empty and contain no '='".to_string());
        }
        if session.environment[index + 1..].iter().any(|(later, _)| later.eq_ignore_ascii_case(name)) {
            continue;
        }
        variables.push((OsString::from(name), OsString::from(value)));
    }
    if let Some(coordinates) = coordinates {
        variables.extend(coordinates.child_environment().map(|(name, value)| (OsString::from(name), value.to_os_string())));
    }
    variables.sort_by_key(|(name, _)| name.to_string_lossy().to_ascii_lowercase());
    Ok(variables)
}

fn environment_block(variables: Vec<(OsString, OsString)>) -> Result<Vec<u16>, String> {
    let mut block = Vec::new();
    for (key, value) in variables {
        let mut entry: Vec<u16> = key.encode_wide().chain(std::iter::once('=' as u16)).chain(value.encode_wide()).collect();
        if entry.contains(&0) {
            return Err("environment contains interior nul".to_string());
        }
        block.append(&mut entry);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn windows_shell_command(session: &SessionMetadata) -> String {
    match session.program() {
        // Keep explicit commands in cmd.exe syntax for now. A PowerShell
        // command path would need separate quoting and -Command semantics.
        SessionProgram::ShellCommand(cmd) => format!("cmd.exe /D /C {}", quote_windows_arg(cmd)),
        // No shell: each argument is quoted for the program's own argv parser.
        SessionProgram::Argv(argv) => argv.iter().map(|arg| quote_windows_arg(arg)).collect::<Vec<_>>().join(" "),
        SessionProgram::Shell => "powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass".to_string(),
    }
}

/// The child's own `PATH`, which an argv launch searches instead of the
/// daemon's. `child_environment` holds each name once, compared
/// case-insensitively (a declaration replaces the inherited value); the
/// first entry is taken, as on Unix.
fn environment_path(variables: &[(OsString, OsString)]) -> Option<&OsStr> {
    variables.iter().find(|(name, _)| name.eq_ignore_ascii_case("PATH")).map(|(_, value)| value.as_os_str())
}

/// Search a bare argv program on the child's `PATH`, adding `.exe` when it
/// has no extension, and fail when that `PATH` has no match rather than let
/// CreateProcessW search the daemon's. `None` (a name with a path, or a child
/// without `PATH`) leaves the search to CreateProcessW, which then covers only
/// the application and system directories and the daemon's `PATH`. Batch
/// files are not programs: run them as `cmd /D /C file.cmd`.
fn resolve_argv_program(program: &str, path: Option<&OsStr>, cwd: Option<&Path>) -> Result<Option<PathBuf>, String> {
    if program.contains(['\\', '/', ':']) {
        return Ok(None);
    }
    let Some(path) = path else {
        return Ok(None);
    };
    let file = if Path::new(program).extension().is_some() { program.to_string() } else { format!("{program}.exe") };
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| {
            let candidate = match cwd {
                Some(cwd) if dir.is_relative() => cwd.join(dir).join(&file),
                _ => dir.join(&file),
            };
            candidate.is_file().then_some(candidate)
        })
        .map(Some)
        .ok_or_else(|| format!("{file}: program not found on the session PATH"))
}

fn quote_windows_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }

    let needs_quotes = arg.chars().any(|ch| ch.is_whitespace() || ch == '"');
    if !needs_quotes {
        return arg.to_string();
    }

    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(ch);
                backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

fn write_handle_all(handle: HANDLE, mut bytes: &[u8]) -> Result<(), String> {
    while !bytes.is_empty() {
        let mut written = 0;
        let ok = unsafe { WriteFile(handle, bytes.as_ptr(), bytes.len().min(u32::MAX as usize) as u32, &mut written, null_mut()) };
        if ok == 0 {
            return Err(last_error("WriteFile"));
        }
        if written == 0 {
            return Err("WriteFile wrote zero bytes".to_string());
        }
        bytes = &bytes[written as usize..];
    }
    Ok(())
}

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn last_error(operation: &str) -> String {
    let code = unsafe { GetLastError() };
    format!("{operation} failed with Windows error {code}")
}

#[cfg(test)]
mod tests {
    use super::{quote_windows_arg, windows_shell_command};
    use cleat_protocol::vt::VtEngineKind;

    use crate::runtime::{SessionMetadata, TerminalSize};

    // Declared mode's native CreateProcessW block contains only declarations,
    // engine defaults and fresh coordinates; names collide case-insensitively.
    #[test]
    fn declared_environment_block_preserves_empty_and_last_case_insensitive_entry() {
        let layout = crate::runtime::RuntimeLayout::new(std::env::temp_dir().join("cleat-env-test"));
        let coordinates = layout.session_coordinates("declared").unwrap();
        let mut session = layout.session_metadata("declared".into(), VtEngineKind::Ghostty, None, None);
        session.environment_policy = crate::runtime::ChildEnvironmentPolicy::Declared;
        session.environment = vec![("Empty".into(), "".into()), ("AGENT".into(), "first".into()), ("agent".into(), "last".into())];
        let block = super::child_environment_block(&session, Some(&coordinates)).unwrap();
        let entries: Vec<_> = block.split(|c| *c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf16(s).unwrap()).collect();
        assert!(block.ends_with(&[0, 0]));
        assert_eq!(entries.len(), 8); // two declarations, three identity defaults, three coordinates
        for entry in
            ["Empty=", "agent=last", "TERM=xterm-256color", "TERM_PROGRAM=ghostty", "COLORTERM=truecolor", "CLEAT_SESSION=declared"]
        {
            assert!(entries.iter().any(|e| e == entry), "{entries:?}");
        }
    }

    #[test]
    fn quotes_empty_argument() {
        assert_eq!(quote_windows_arg(""), "\"\"");
    }

    #[test]
    fn leaves_simple_argument_unquoted() {
        assert_eq!(quote_windows_arg("Write-Output"), "Write-Output");
    }

    #[test]
    fn quotes_script_as_single_argument() {
        assert_eq!(
            quote_windows_arg("Start-Sleep -Milliseconds 800; Write-Output ready"),
            "\"Start-Sleep -Milliseconds 800; Write-Output ready\""
        );
    }

    #[test]
    fn escapes_quotes_and_trailing_backslashes() {
        assert_eq!(quote_windows_arg("Write-Output \"C:\\tmp\\\""), "\"Write-Output \\\"C:\\tmp\\\\\\\"\"");
    }

    #[test]
    fn command_uses_cmd_shell_for_batch_commands() {
        let session = SessionMetadata {
            id: "test".into(),
            vt_engine: VtEngineKind::Passthrough,
            cwd: None,
            cmd: Some("echo ready".into()),
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize::default(),
            colors: cleat_protocol::vt::TerminalColors::default(),
        };

        let command = windows_shell_command(&session);

        assert_eq!(command, "cmd.exe /D /C \"echo ready\"");
    }

    // An argv session's command line parses back, through the Windows argv
    // parser, to exactly the argv given: nothing is added, dropped or altered.
    // Arguments draw from spaces, tabs, quotes, backslashes (including before
    // quotes and at the end), cmd.exe metacharacters, non-ASCII and the empty string.
    #[hegel::test(test_cases = 300)]
    fn argv_command_line_round_trips_through_windows_parser(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let program = tc.draw(gs::sampled_from(vec!["tool", "tool.exe", "C:\\Program Files\\tool.exe", "..\\bin\\tool"]));
        let alphabet = vec!['a', ' ', '\t', '"', '\\', '%', '^', '&', '|', '<', 'é'];
        let args: Vec<String> =
            tc.draw(gs::vecs(gs::vecs(gs::sampled_from(alphabet)).max_size(8)).max_size(5)).into_iter().map(String::from_iter).collect();
        let mut argv = vec![program.to_string()];
        argv.extend(args);
        let session = SessionMetadata {
            argv: Some(argv.clone()),
            ..crate::runtime::RuntimeLayout::new(std::env::temp_dir()).session_metadata(
                "argv".into(),
                VtEngineKind::Passthrough,
                None,
                None,
            )
        };
        assert_eq!(parse_windows_command_line(&windows_shell_command(&session)), argv);
    }

    fn parse_windows_command_line(command_line: &str) -> Vec<String> {
        use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
        let wide = super::wide_null(command_line);
        let mut count = 0;
        let parsed = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut count) };
        assert!(!parsed.is_null());
        let argv = (0..count as usize)
            .map(|index| unsafe {
                let arg = *parsed.add(index);
                let len = (0..).take_while(|&offset| *arg.add(offset) != 0).count();
                String::from_utf16(std::slice::from_raw_parts(arg, len)).unwrap()
            })
            .collect();
        unsafe { LocalFree(parsed.cast()) };
        argv
    }
}
