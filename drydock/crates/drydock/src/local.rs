//! Local daemon startup and private directories shared by CLI and daemon.
use crate::api::ProviderApi;
use crate::client::Client;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

pub fn companion(name: &str, override_var: &str) -> Result<PathBuf, String> {
    companion_beside(name, override_var, std::env::current_exe)
}

/// [`companion`] for a process whose executable `current_exe` names.
pub fn companion_beside(name: &str, override_var: &str, current_exe: impl FnOnce() -> std::io::Result<PathBuf>) -> Result<PathBuf, String> {
    // The file's name carries the platform's suffix: `drydock-host.exe` on Windows.
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    rigging_process::resolve_sibling_binary(&file, override_var, &rigging_process::ProcessEnvVars, current_exe, |p| p.is_file())
}
/// Puts this process in a job that ends every process in it when its last
/// handle closes, which is when this process ends, however it ends. The
/// processes it starts join the job, so drydockd's hosts end with it, as
/// Linux's parent-death signal ends them there; a new drydockd then finds
/// their pipes free. Hyper-V VMs run in HCS's worker processes, not in the
/// job, so they outlive the host and the next one adopts them.
#[cfg(windows)]
pub fn children_end_with_this_process() -> std::io::Result<()> {
    use windows_sys::Win32::System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Threading::GetCurrentProcess,
    };
    // SAFETY: an unnamed job with default security; its handle is never
    // closed, so the job lasts exactly as long as this process.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a zeroed limit structure is valid; only the flag is set.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    // SAFETY: `limits` is the structure this information class names, of its own size.
    if unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the pseudo-handle of this process, and the job made above.
    if unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
/// Create `path`, and refuse one that is not private to this user. Windows
/// has no mode bits or owner uid to check: there the directory is only
/// created, and the API's pipe, which only this account can open, protects it.
pub fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).map_err(|e| e.to_string())?;
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir() || !private(&meta) {
        return Err("directory must be private and owned by this user".into());
    }
    Ok(())
}
/// Whether this user owns the entry and nobody else may use it. Always so on
/// Windows, which has neither to check; see [`private_dir`].
#[cfg(unix)]
pub(crate) fn private(meta: &std::fs::Metadata) -> bool {
    meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw()
}
#[cfg(not(unix))]
pub(crate) fn private(_: &std::fs::Metadata) -> bool {
    true
}
/// The Windows named pipe for `directory`, with `suffix` after its digest:
/// `\\.\pipe\drydock-<first 16 hex digits of the path's SHA-256><suffix>`,
/// so two drydockd instances' pipes never collide.
pub fn pipe_name(directory: &Path, suffix: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(directory.as_os_str().as_encoded_bytes()));
    PathBuf::from(format!(r"\\.\pipe\drydock-{}{suffix}", &digest[..16]))
}
/// The Local Endpoint `name` in `directory`: the socket `<name>.sock` there,
/// or on Windows the pipe [`pipe_name`] gives it.
pub fn endpoint(directory: &Path, name: &str) -> PathBuf {
    if cfg!(unix) { directory.join(format!("{name}.sock")) } else { pipe_name(directory, &format!("-{name}")) }
}
/// Where drydockd serves its API for `socket`: the socket itself, or on
/// Windows the pipe [`pipe_name`] gives its run directory.
pub fn api_endpoint(socket: &Path) -> PathBuf {
    if cfg!(unix) { socket.to_owned() } else { pipe_name(socket.parent().unwrap_or(Path::new("")), "") }
}
/// drydockd's own lock. It doesn't end in `.lock`, so no socket's server lock
/// (`<socket>.lock`, taken by the server at bind) can be the same file.
pub const DAEMON_LOCK: &str = ".daemon-lock";
/// Append lock suffixes: replacing an extension aliases distinct socket overrides.
pub fn socket_lock_path(socket: &Path, suffix: &str) -> PathBuf {
    let mut path = socket.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}
/// Options for a file of this user's alone, never opened through a link:
/// on Unix, mode 0600 if made, `O_NOFOLLOW`, and `O_NONBLOCK` against a
/// FIFO (a regular file's reads and writes ignore it). On Windows,
/// `FILE_FLAG_OPEN_REPARSE_POINT` opens a symlink or junction itself, which
/// is no regular file, rather than its target; the file is private by its
/// directory (see [`private_dir`]).
pub(crate) fn private_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}
pub fn lock(path: &Path) -> Result<std::fs::File, String> {
    let f = private_file().read(true).write(true).create(true).truncate(false).open(path).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || !private(&meta) {
        return Err("unsafe lock file".into());
    }
    Ok(f)
}
/// Keep the previous run's diagnostics, replacing any older backup. Called
/// under the startup lock only after refusing a live endpoint.
fn rotate_log(path: &Path) -> Result<std::fs::File, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || !private(&meta) {
                return Err("unsafe daemon log".into());
            }
            let mut previous = path.as_os_str().to_os_string();
            previous.push(".1");
            std::fs::rename(path, PathBuf::from(previous)).map_err(|e| e.to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    private_file().write(true).create_new(true).open(path).map_err(|e| e.to_string())
}
/// Serialize startup, recheck under the lock, and detach only a ready daemon.
/// Reusing an existing daemon never reads the client-side config file.
pub async fn connect(config: &Path, socket: &Path) -> Result<Client, String> {
    let endpoint = api_endpoint(socket);
    let client = Client::local(&endpoint).map_err(|e| e.to_string())?;
    if client.hello().await.is_ok() {
        return Ok(client);
    }
    let parent = socket.parent().ok_or("socket needs a parent")?;
    private_dir(parent)?;
    let startup = lock(&socket_lock_path(socket, ".startup.lock"))?;
    // Nonblocking lock attempts keep other Tokio tasks and concurrent clients live.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        match startup.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err("daemon startup lock timed out".into());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if client.hello().await.is_ok() {
        return Ok(client);
    }
    // Never replace a live but incompatible/unhealthy endpoint.
    if rigging_stream::local::connect(&endpoint).await.is_ok() {
        return Err("daemon socket is live but does not serve a compatible API".into());
    }
    let log = rotate_log(&parent.join("drydock.log"))?;
    let daemon = companion("drydockd", "DRYDOCK_DAEMON_BIN")?;
    let arguments = [OsStr::new("--config"), config.as_os_str(), OsStr::new("--socket"), socket.as_os_str()];
    let mut child = detached::spawn(&daemon, &arguments, log).map_err(|e| e.to_string())?;
    loop {
        if client.hello().await.is_ok() {
            // Child drop must leave the daemon alive after the client exits.
            return Ok(client);
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("daemon exited ({status}); see {}", parent.join("drydock.log").display()));
        }
        if tokio::time::Instant::now() >= deadline {
            child.kill().await;
            return Err("daemon startup timed out; see drydock.log".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Starting drydockd so that it holds nothing of this process's but its
/// log: standard input and output are the null device, and no other handle
/// or descriptor this process has is open in it. A caller reading this
/// process's output through a pipe sees the end of it when this process
/// exits, not when the daemon does.
mod detached {
    use std::{ffi::OsStr, fs::File, io, path::Path};

    /// A daemon started by [`spawn`].
    pub struct Daemon {
        #[cfg(unix)]
        child: tokio::process::Child,
        #[cfg(windows)]
        process: std::os::windows::io::OwnedHandle,
    }

    /// Starts `program` with `arguments`, its standard error `log`, in a
    /// process group of its own: on Windows also a hidden console of its own
    /// (its hosts share it), and no Ctrl-C from the client's.
    #[cfg(unix)]
    pub fn spawn(program: &Path, arguments: &[&OsStr], log: File) -> io::Result<Daemon> {
        use std::process::Stdio;
        let mut command = tokio::process::Command::new(program);
        command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).process_group(0);
        // Descriptors this process inherited without close-on-exec would
        // otherwise pass on; marked, not closed, so the standard library's
        // own report of a failed exec still reaches this process.
        // SAFETY: the closure makes only async-signal-safe calls.
        unsafe {
            command.pre_exec(|| {
                close_on_exec_from(3);
                Ok(())
            });
        }
        Ok(Daemon { child: command.spawn()? })
    }

    /// Marks every descriptor from `first` on close-on-exec.
    #[cfg(unix)]
    fn close_on_exec_from(first: libc::c_int) {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: close_range(2) takes no pointers.
            if unsafe { libc::syscall(libc::SYS_close_range, first as libc::c_uint, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC) } == 0 {
                return;
            }
        }
        // SAFETY: sysconf and fcntl take no pointers; fcntl on a descriptor
        // that is not open fails with EBADF and changes nothing.
        let last = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        for fd in first..libc::c_int::try_from(last).unwrap_or(libc::c_int::MAX) {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }

    #[cfg(unix)]
    impl Daemon {
        /// How it ended, if it has.
        pub fn try_wait(&mut self) -> io::Result<Option<String>> {
            Ok(self.child.try_wait()?.map(|status| status.to_string()))
        }
        pub async fn kill(&mut self) {
            let _ = self.child.kill().await;
        }
        #[cfg(test)]
        pub async fn wait(&mut self) -> std::process::ExitStatus {
            self.child.wait().await.unwrap()
        }
    }

    /// Starts `program` with `arguments`, its standard error `log`. Only the
    /// handles named in an explicit list (PROC_THREAD_ATTRIBUTE_HANDLE_LIST)
    /// are inherited: the standard library's spawn passes every inheritable
    /// handle this process has, a piped standard output among them.
    #[cfg(windows)]
    pub fn spawn(program: &Path, arguments: &[&OsStr], log: File) -> io::Result<Daemon> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{
            Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation},
            System::Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
            },
        };
        let null_in = File::open("NUL")?;
        let null_out = std::fs::OpenOptions::new().write(true).open("NUL")?;
        let handles: [HANDLE; 3] = [null_in.as_raw_handle(), null_out.as_raw_handle(), log.as_raw_handle()];
        for handle in handles {
            // SAFETY: a handle this function owns; a listed handle must be inheritable.
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut size = 0;
        // SAFETY: a null list asks only for the size one attribute needs; that call fails by design.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = buffer.as_mut_ptr().cast();
        // SAFETY: `buffer` holds at least `size` bytes, aligned for the list.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        struct List(LPPROC_THREAD_ATTRIBUTE_LIST);
        impl Drop for List {
            fn drop(&mut self) {
                // SAFETY: an initialized list, deleted once, before its buffer goes.
                unsafe { DeleteProcThreadAttributeList(self.0) };
            }
        }
        let list = List(list);
        // SAFETY: `handles` outlives CreateProcessW below, as the list requires.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                list.0,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(&handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: STARTUPINFOEXW is plain data; zero is its empty value.
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        (startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError) =
            (handles[0], handles[1], handles[2]);
        startup.lpAttributeList = list.0;
        let application = super::wide(program.as_os_str());
        let mut command_line = command_line(program.as_os_str(), arguments);
        // SAFETY: PROCESS_INFORMATION is plain data, written on success.
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        // SAFETY: NUL-terminated strings and a startup structure that outlive
        // the call; the environment and directory are this process's.
        let created = unsafe {
            CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                std::ptr::null(),
                std::ptr::null(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateProcessW gave this process both handles; the thread's is not needed.
        unsafe {
            drop(OwnedHandle::from_raw_handle(info.hThread));
            Ok(Daemon { process: OwnedHandle::from_raw_handle(info.hProcess) })
        }
    }

    #[cfg(windows)]
    impl Daemon {
        /// How it ended, if it has.
        pub fn try_wait(&mut self) -> io::Result<Option<String>> {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::{
                Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
                System::Threading::{GetExitCodeProcess, WaitForSingleObject},
            };
            let process = self.process.as_raw_handle();
            // SAFETY: an open process handle; a zero timeout only asks.
            match unsafe { WaitForSingleObject(process, 0) } {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    // SAFETY: an open process handle that has ended.
                    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(Some(format!("exit code: {code:#x}")))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
        pub async fn kill(&mut self) {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: an open process handle.
            unsafe { windows_sys::Win32::System::Threading::TerminateProcess(self.process.as_raw_handle(), 1) };
        }
    }

    /// The program and its arguments as one command line, NUL-terminated,
    /// quoted so that the C runtime's parser gives each back whole.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn command_line(program: &OsStr, arguments: &[&OsStr]) -> Vec<u16> {
        let mut line = Vec::new();
        for (n, argument) in std::iter::once(program).chain(arguments.iter().copied()).enumerate() {
            if n > 0 {
                line.push(u16::from(b' '));
            }
            quote(&super::units(argument), n == 0, &mut line);
        }
        line.push(0);
        line
    }

    /// One argument as the C runtime parses it back: the program in quotes,
    /// taken as it is up to the closing one; any other in quotes when it is
    /// empty or holds a space, tab or quote, each quote escaped and the
    /// backslashes before a quote doubled.
    fn quote(argument: &[u16], program: bool, line: &mut Vec<u16>) {
        let [backslash, quote, space, tab] = (*b"\\\" \t").map(u16::from);
        if program {
            line.push(quote);
            line.extend_from_slice(argument);
            line.push(quote);
            return;
        }
        if !argument.is_empty() && !argument.iter().any(|c| [space, tab, quote].contains(c)) {
            line.extend_from_slice(argument);
            return;
        }
        line.push(quote);
        let mut backslashes = 0;
        for &unit in argument {
            if unit == backslash {
                backslashes += 1;
            } else {
                if unit == quote {
                    line.extend(std::iter::repeat_n(backslash, backslashes + 1));
                }
                backslashes = 0;
            }
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(backslash, backslashes));
        line.push(quote);
    }
}

/// `text` as UTF-16 code units.
fn units(text: &OsStr) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        text.encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        text.to_string_lossy().encode_utf16().collect()
    }
}
/// `text` as a NUL-terminated UTF-16 string.
#[cfg(windows)]
fn wide(text: &OsStr) -> Vec<u16> {
    units(text).into_iter().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // A daemon started by `detached::spawn` holds none of this process's
    // descriptors but its log: a pipe this process inherited without
    // close-on-exec is not open in it, so a reader of that pipe sees its
    // end when this process lets go of it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_daemon_inherits_only_its_log() {
        let mut fds = [0; 2];
        // SAFETY: pipe(2) writes two descriptors into `fds`; no close-on-exec.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let script = format!("for fd in {} {}; do if [ -e /dev/fd/$fd ]; then echo open $fd >&2; fi; done; echo done >&2", fds[0], fds[1]);
        let arguments = [OsStr::new("-c"), OsStr::new(&script)];
        let mut daemon = detached::spawn(Path::new("/bin/sh"), &arguments, std::fs::File::create(&log).unwrap()).unwrap();
        assert!(daemon.wait().await.success());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "done\n");
        // SAFETY: the pipe's descriptors, closed once.
        unsafe { (libc::close(fds[0]), libc::close(fds[1])) };
    }

    // The daemon's command line gives back each argument whole as the C
    // runtime parses it (spaces, tabs, quotes and backslashes in any place),
    // and the program, which Windows paths never put a quote in.
    #[hegel::test]
    fn command_lines_give_back_each_argument(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let text = |tc: &hegel::TestCase, alphabet: &[char], min: usize| -> String {
            let length = tc.draw(gs::integers::<usize>().min_value(min).max_value(8));
            (0..length).map(|_| alphabet[tc.draw(gs::integers::<usize>().min_value(0).max_value(alphabet.len() - 1))]).collect()
        };
        let program = text(&tc, &['a', ' ', '\\'], 1);
        let arguments: Vec<String> =
            (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(4))).map(|_| text(&tc, &['a', ' ', '\t', '"', '\\'], 0)).collect();
        let os: Vec<&OsStr> = arguments.iter().map(OsStr::new).collect();
        let line = detached::command_line(OsStr::new(&program), &os);
        assert_eq!(line.last(), Some(&0));
        let line: Vec<char> = String::from_utf16(&line[..line.len() - 1]).unwrap().chars().collect();
        assert_eq!(parse(&line), (program, arguments));
    }

    /// A command line as the Microsoft C runtime splits it: the program up
    /// to its closing quote, then arguments split on unquoted spaces and
    /// tabs, where 2n backslashes before a quote are n and the quote opens
    /// or closes, 2n+1 are n and a literal quote, and others are literal.
    fn parse(line: &[char]) -> (String, Vec<String>) {
        assert_eq!(line[0], '"');
        let end = 1 + line[1..].iter().position(|c| *c == '"').unwrap();
        let program = line[1..end].iter().collect();
        let (mut arguments, mut at) = (Vec::new(), end + 1);
        loop {
            while at < line.len() && (line[at] == ' ' || line[at] == '\t') {
                at += 1;
            }
            if at == line.len() {
                return (program, arguments);
            }
            let (mut argument, mut quoted) = (String::new(), false);
            while at < line.len() && (quoted || (line[at] != ' ' && line[at] != '\t')) {
                let backslashes = line[at..].iter().take_while(|c| **c == '\\').count();
                at += backslashes;
                if line.get(at) == Some(&'"') {
                    argument.extend(std::iter::repeat_n('\\', backslashes / 2));
                    if backslashes % 2 == 1 {
                        argument.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    at += 1;
                } else {
                    argument.extend(std::iter::repeat_n('\\', backslashes));
                    if backslashes == 0 {
                        argument.push(line[at]);
                        at += 1;
                    }
                }
            }
            arguments.push(argument);
        }
    }

    // Each run directory has pipes of its own; a suffix names one of them.
    #[test]
    fn pipe_names_follow_the_run_directory() {
        let first = pipe_name(Path::new("/run/a"), "");
        assert!(
            first
                .to_str()
                .unwrap()
                .strip_prefix(r"\\.\pipe\drydock-")
                .is_some_and(|d| d.len() == 16 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        );
        assert_ne!(first, pipe_name(Path::new("/run/b"), ""));
        assert_eq!(pipe_name(Path::new("/run/a"), "-host-rust"), PathBuf::from(format!("{}-host-rust", first.display())));
    }
    // Distinct socket overrides must be independently ownable, even when only
    // their extensions differ. Check real OS lock admission, not a path string.
    #[test]
    fn socket_overrides_do_not_alias_lifecycle_locks() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(&socket_lock_path(&dir.path().join("daemon.sock"), DAEMON_LOCK)).unwrap();
        first.try_lock().unwrap();
        // The server's lock is `<socket>.lock`, so these sockets' servers must lock other files.
        for name in ["daemon.other", "daemon.lock", "daemon.sock.daemon", "daemon.sock.daemon-"] {
            let other = lock(&socket_lock_path(&dir.path().join(name), ".lock")).unwrap();
            assert!(other.try_lock().is_ok(), "socket {name} aliases another daemon's lock");
        }
    }
    // A competing startup lease must time out without spawning or changing the
    // incumbent's ownership. A paused clock exercises the real 30-second policy.
    #[tokio::test(start_paused = true)]
    async fn startup_lock_timeout_preserves_incumbent() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        private_dir(&run).unwrap();
        let socket = run.join("drydock.sock");
        let incumbent = lock(&socket_lock_path(&socket, ".startup.lock")).unwrap();
        incumbent.try_lock().unwrap();
        let started = tokio::time::Instant::now();
        let error = connect(&dir.path().join("not-read.toml"), &socket).await.err().unwrap();
        assert_eq!(error, "daemon startup lock timed out");
        assert!(started.elapsed() >= Duration::from_secs(30));
        assert!(!run.join("drydock.log").exists());
        let contender = lock(&socket_lock_path(&socket, ".startup.lock")).unwrap();
        assert!(matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        // Not a drop: a process another test is starting holds a copy of the
        // incumbent's file until it execs, and the lock with it.
        incumbent.unlock().unwrap();
        contender.try_lock().unwrap();
    }
    // Restart rotation preserves the previous run, starts a fresh log and
    // replaces the older backup; unsafe symlinks never cause target truncation.
    #[test]
    fn daemon_logs_rotate_on_restart_and_refuse_symlinks() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drydock.log");
        for text in ["first run", "second run"] {
            let mut log = rotate_log(&path).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
            log.write_all(text.as_bytes()).unwrap();
        }
        let _log = rotate_log(&path).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("drydock.log.1")).unwrap(), "second run");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        // A symlinked log is refused. Making one takes a privilege on Windows.
        #[cfg(unix)]
        {
            let target = dir.path().join("target");
            std::fs::write(&target, "preserve").unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(rotate_log(&path).is_err());
            assert_eq!(std::fs::read_to_string(target).unwrap(), "preserve");
        }
    }
}
