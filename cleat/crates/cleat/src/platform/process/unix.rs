use std::{fs, path::Path};

pub(crate) fn executable_name() -> &'static str {
    "cleat"
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.is_file() && fs::metadata(path).map(|metadata| metadata.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

pub(crate) fn terminate_process(pid: i32) {
    // SAFETY: the pid was verified to belong to a cleat daemon before signaling it.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

pub(crate) fn process_name(pid: i32) -> Option<String> {
    let pid = sysinfo::Pid::from(usize::try_from(pid).ok()?);
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[pid]), true, sysinfo::ProcessRefreshKind::nothing());
    system.process(pid).map(|process| process.name().to_string_lossy().into_owned())
}
