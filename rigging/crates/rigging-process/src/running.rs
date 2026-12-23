//! What the system says about another running process: its executable, arguments
//! and environment. Linux reads `/proc`; macOS asks the kernel (`proc_pidpath` and
//! `KERN_PROCARGS2`); elsewhere every answer is `None`. `None` means the process has
//! exited, belongs to another account, or its answer was malformed.

use std::collections::HashMap;

/// The path of the process's executable.
pub fn executable(pid: u32) -> Option<String> {
    system::executable(pid)
}

/// The process's arguments, its name first.
pub fn arguments(pid: u32) -> Option<Vec<String>> {
    system::arguments(pid)
}

/// The environment the process started with.
pub fn environment(pid: u32) -> Option<HashMap<String, String>> {
    system::environment(pid)
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
    };

    pub(super) fn executable(pid: u32) -> Option<String> {
        fs::read_link(entry(pid, "exe")).ok().map(|path| path.to_string_lossy().into_owned())
    }

    pub(super) fn arguments(pid: u32) -> Option<Vec<String>> {
        fs::read(entry(pid, "cmdline")).ok().map(|bytes| split_nul(&bytes))
    }

    pub(super) fn environment(pid: u32) -> Option<HashMap<String, String>> {
        let bytes = fs::read(entry(pid, "environ")).ok()?;
        Some(
            split_nul(&bytes)
                .into_iter()
                .filter_map(|entry| entry.split_once('=').map(|(key, value)| (key.to_string(), value.to_string())))
                .collect(),
        )
    }

    fn entry(pid: u32, name: &str) -> PathBuf {
        Path::new("/proc").join(pid.to_string()).join(name)
    }

    fn split_nul(bytes: &[u8]) -> Vec<String> {
        bytes.split(|byte| *byte == 0).filter(|part| !part.is_empty()).map(|part| String::from_utf8_lossy(part).into_owned()).collect()
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::collections::HashMap;

    use tracing::debug;

    pub(super) fn executable(pid: u32) -> Option<String> {
        let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: proc_pidpath writes at most path.len() bytes to the valid buffer.
        let path_len = unsafe { libc::proc_pidpath(pid as libc::c_int, path.as_mut_ptr().cast(), path.len() as u32) };
        if path_len > 0 {
            Some(String::from_utf8_lossy(path[..path_len as usize].split(|byte| *byte == 0).next().unwrap_or_default()).into_owned())
        } else {
            debug!(%pid, error = %std::io::Error::last_os_error(), "macOS process executable path unavailable");
            None
        }
    }

    pub(super) fn arguments(pid: u32) -> Option<Vec<String>> {
        proc_args(pid).map(|(argv, _)| argv)
    }

    pub(super) fn environment(pid: u32) -> Option<HashMap<String, String>> {
        proc_args(pid).map(|(_, environment)| environment)
    }

    fn proc_args(pid: u32) -> Option<(Vec<String>, HashMap<String, String>)> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, libc::c_int::try_from(pid).ok()?];
        for attempt in 0..2 {
            let mut size = 0;
            // SAFETY: sysctl writes the required buffer size through the valid size pointer.
            if unsafe { libc::sysctl(mib.as_mut_ptr(), mib.len() as _, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 {
                debug!(%pid, error = %std::io::Error::last_os_error(), "macOS process argument size unavailable");
                return None;
            }
            let mut bytes = vec![0_u8; size];
            // SAFETY: bytes is initialized and sysctl receives its capacity and valid pointer.
            if unsafe { libc::sysctl(mib.as_mut_ptr(), mib.len() as _, bytes.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } == 0
            {
                bytes.truncate(size);
                let parsed = parse_proc_args(&bytes);
                if parsed.is_none() {
                    debug!(%pid, "macOS process arguments malformed");
                }
                return parsed;
            }
            let error = std::io::Error::last_os_error();
            if attempt == 0 && error.raw_os_error() == Some(libc::ENOMEM) {
                continue;
            }
            debug!(%pid, %error, "macOS process arguments unavailable");
            return None;
        }
        None
    }

    fn parse_proc_args(bytes: &[u8]) -> Option<(Vec<String>, HashMap<String, String>)> {
        let argc = i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?);
        if argc < 0 {
            return None;
        }
        let mut cursor = 4;
        read_nul(bytes, &mut cursor)?; // Executable path precedes argv.
        skip_nul(bytes, &mut cursor);
        let mut argv = Vec::new();
        for _ in 0..argc {
            argv.push(read_nul(bytes, &mut cursor)?);
        }
        skip_nul(bytes, &mut cursor);
        let mut environment = HashMap::new();
        while cursor < bytes.len() {
            let entry = read_nul(bytes, &mut cursor)?;
            if entry.is_empty() {
                break;
            }
            if let Some((key, value)) = entry.split_once('=') {
                environment.insert(key.to_string(), value.to_string());
            }
        }
        Some((argv, environment))
    }

    fn read_nul(bytes: &[u8], cursor: &mut usize) -> Option<String> {
        let end = bytes.get(*cursor..)?.iter().position(|byte| *byte == 0)? + *cursor;
        let value = String::from_utf8_lossy(&bytes[*cursor..end]).into_owned();
        *cursor = end + 1;
        Some(value)
    }

    fn skip_nul(bytes: &[u8], cursor: &mut usize) {
        while bytes.get(*cursor) == Some(&0) {
            *cursor += 1;
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod system {
    use std::collections::HashMap;

    pub(super) fn executable(_pid: u32) -> Option<String> {
        None
    }

    pub(super) fn arguments(_pid: u32) -> Option<Vec<String>> {
        None
    }

    pub(super) fn environment(_pid: u32) -> Option<HashMap<String, String>> {
        None
    }
}
