//! Processes started for a caller. The agent may hold `CAP_NET_ADMIN` to
//! install its egress table; a caller's process never does, whatever user it
//! runs as, so it cannot change the vessel's network rules.
//!
//! A process started as a named user gets that user's login identity, not the
//! agent's: `HOME`, `USER` and `LOGNAME` from the user's passwd entry, and none
//! of the agent's own per-user directories. The rest of the agent's
//! environment is kept. In a container that is the image's declared
//! environment (`PATH`, `LANG`, tool settings), which every user of the image
//! is meant to run with; a login shell's reset would lose it.
use drydock_protocol::User;
use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use tokio::process::Command;

/// The environment a caller's process starts from: the agent's own, unless a
/// stand-in vessel names another ([`crate::Agent::with_environment`]).
pub(crate) type Inherited = Option<Arc<[(OsString, OsString)]>>;

/// What names the user a process runs as, set from its passwd entry.
const IDENTITY: [&str; 3] = ["HOME", "USER", "LOGNAME"];
/// The agent's own per-user locations, which belong to no other user. Not
/// derived from passwd, so a process started as another user goes without.
const AGENTS_OWN: [&str; 6] = ["MAIL", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"];

/// Run `command` as `user`, if named, without `CAP_NET_ADMIN`. Where the
/// agent neither holds the capability nor could drop it, this only sets the
/// user. Refused where the agent holds it but cannot drop it.
///
/// A named user's process gets that user's login identity in place of the
/// agent's (see the module comment). A variable the command already sets,
/// from the agent's configuration or the request, is the caller's choice and
/// stays. A user with no passwd entry has no name to give, and its `HOME` is
/// `/`, as a container engine's own exec gives it (runc's rule), never the
/// agent's: tools that need a home then find one, though not a writable one.
///
/// `entry` is the user's passwd entry from [`lookup`], made before the spawn
/// so that a slow NSS backend never stalls the thread that spawns.
pub(crate) fn confine(command: &mut Command, user: Option<User>, entry: Option<Login>, inherited: &Inherited) -> std::io::Result<()> {
    debug_assert!(user.is_some() || entry.is_none(), "an entry belongs to a named user");
    let explicit: Vec<(OsString, Option<OsString>)> =
        command.as_std().get_envs().map(|(name, value)| (name.to_owned(), value.map(OsStr::to_owned))).collect();
    if let Some(inherited) = inherited {
        command.env_clear().envs(inherited.iter().cloned());
        for (name, value) in &explicit {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    if user.is_some() {
        let chosen: Vec<OsString> = explicit.into_iter().map(|(name, _)| name).collect();
        login_environment(command, entry, &chosen);
    }
    #[cfg(target_os = "linux")]
    if needs_drop()? {
        // SAFETY: the closure makes only raw syscalls, through rustix and
        // libc, and allocates nothing, so it is safe between fork and exec.
        // Any change to it must keep it that way.
        unsafe {
            command.pre_exec(move || {
                drop_net_admin()?;
                if let Some(user) = user {
                    become_user(user)?;
                }
                Ok(())
            })
        };
        return Ok(());
    }
    if let Some(user) = user {
        command.uid(user.uid).gid(user.gid);
    }
    Ok(())
}

/// A user's passwd entry: its name and home directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Login {
    pub(crate) name: OsString,
    pub(crate) home: OsString,
}

/// The passwd entry of the named `user`, looked up on a blocking thread: on a
/// host vessel NSS may reach sssd or LDAP, and must not stall the runtime. A
/// real lookup error fails; no user, or none in passwd, is `None`.
pub(crate) async fn lookup(user: Option<User>) -> std::io::Result<Option<Login>> {
    let Some(user) = user else { return Ok(None) };
    tokio::task::spawn_blocking(move || login(user.uid)).await.map_err(std::io::Error::other)?
}

/// The passwd entry for `uid`, through the system's own lookup (NSS where the
/// C library has it). `None` where there is none.
pub(crate) fn login(uid: u32) -> std::io::Result<Option<Login>> {
    let mut buffer = vec![0u8; 1024];
    loop {
        // SAFETY: an all-zero passwd is a valid value for the call to fill.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call, and the buffer's length
        // is its own. The entry's strings point into `buffer`, read below
        // while it lives.
        let code = unsafe { libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr().cast(), buffer.len(), &mut found) };
        match code {
            0 if found.is_null() => return Ok(None),
            0 => {
                // SAFETY: a found entry's fields are NUL-terminated strings in `buffer`.
                let field = |pointer: *const libc::c_char| OsStr::from_bytes(unsafe { CStr::from_ptr(pointer) }.to_bytes()).to_owned();
                return Ok(Some(Login { name: field(entry.pw_name), home: field(entry.pw_dir) }));
            }
            libc::ERANGE if buffer.len() < 1 << 20 => buffer.resize(buffer.len() * 2, 0),
            // Some C libraries report a missing entry as an error.
            libc::ENOENT | libc::ESRCH | libc::EBADF | libc::EPERM => return Ok(None),
            code => return Err(std::io::Error::from_raw_os_error(code)),
        }
    }
}

/// Give `command` the login identity `entry` describes, in place of the
/// agent's, leaving each variable the caller chose (`explicit`).
fn login_environment(command: &mut Command, entry: Option<Login>, explicit: &[OsString]) {
    let chosen = |name: &str| explicit.iter().any(|set| set == name);
    for name in IDENTITY.iter().chain(&AGENTS_OWN).filter(|name| !chosen(name)) {
        command.env_remove(name);
    }
    let identity = match &entry {
        Some(entry) => vec![("HOME", entry.home.as_os_str()), ("USER", entry.name.as_os_str()), ("LOGNAME", entry.name.as_os_str())],
        None => vec![("HOME", OsStr::new("/"))],
    };
    for (name, value) in identity {
        if !chosen(name) {
            command.env(name, value);
        }
    }
}

#[cfg(target_os = "linux")]
fn needs_drop() -> std::io::Result<bool> {
    use rustix::thread::{CapabilitySet, capabilities, capability_is_in_bounding_set};
    let sets = capabilities(None)?;
    let bounded = capability_is_in_bounding_set(CapabilitySet::NET_ADMIN)?;
    let can_drop = sets.effective.contains(CapabilitySet::SETPCAP);
    match drop_needed(sets.permitted.contains(CapabilitySet::NET_ADMIN), bounded, can_drop) {
        Some(needed) => Ok(needed),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the agent holds CAP_NET_ADMIN but lacks CAP_SETPCAP to remove it from the processes it starts",
        )),
    }
}

/// Whether a child must have `CAP_NET_ADMIN` dropped, given whether the agent
/// holds it, whether it is in the bounding set (from which a root child
/// regains it on exec), and whether the agent can drop from there. `None`
/// where the agent holds it but cannot keep it from a child. An agent that
/// neither holds it nor can drop it has nothing to take away.
#[cfg(target_os = "linux")]
fn drop_needed(held: bool, bounded: bool, can_drop: bool) -> Option<bool> {
    match (held, bounded, can_drop) {
        (true, true, false) => None,
        (held, bounded, can_drop) => Some(held || (bounded && can_drop)),
    }
}

/// Removed from the bounding set as well, so a root process cannot regain it
/// on exec.
#[cfg(target_os = "linux")]
fn drop_net_admin() -> std::io::Result<()> {
    use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
    // Dropping needs CAP_SETPCAP even where the capability is already gone.
    if rustix::thread::capability_is_in_bounding_set(CapabilitySet::NET_ADMIN)? {
        rustix::thread::remove_capability_from_bounding_set(CapabilitySet::NET_ADMIN)?;
    }
    match rustix::thread::configure_capability_in_ambient_set(CapabilitySet::NET_ADMIN, false) {
        // A kernel before 4.3, which has no ambient set, refuses with EINVAL.
        Err(rustix::io::Errno::INVAL) | Ok(()) => {}
        Err(error) => return Err(error.into()),
    }
    let mut sets = capabilities(None)?;
    sets.effective.remove(CapabilitySet::NET_ADMIN);
    sets.permitted.remove(CapabilitySet::NET_ADMIN);
    sets.inheritable.remove(CapabilitySet::NET_ADMIN);
    set_capabilities(None, sets)?;
    Ok(())
}

/// What `Command::uid` and `gid` do. They take effect before `pre_exec`
/// closures run, and a process no longer root cannot drop from the bounding
/// set.
#[cfg(target_os = "linux")]
fn become_user(user: User) -> std::io::Result<()> {
    let check = |result: libc::c_int| if result == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    // SAFETY: plain syscalls on integers and a null list.
    unsafe {
        check(libc::setgid(user.gid))?;
        // Supplementary groups would otherwise outlive the switch from root.
        if let Err(error) = check(libc::setgroups(0, std::ptr::null()))
            && error.raw_os_error() != Some(libc::EPERM)
        {
            return Err(error);
        }
        check(libc::setuid(user.uid))
    }
}

#[cfg(test)]
mod login_tests {
    use super::{Login, confine, login, login_environment};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use tokio::process::Command;

    fn environment(command: &Command) -> BTreeMap<String, Option<String>> {
        command
            .as_std()
            .get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|value| value.to_string_lossy().into_owned())))
            .collect()
    }

    // The agent's own identity never reaches a named user's process: the
    // user's passwd entry names it, and the agent's per-user directories are
    // removed, while what the caller set stays.
    #[test]
    fn a_named_user_gets_its_own_login_identity() {
        let entry = Login { name: "crew".into(), home: "/home/crew".into() };
        let mut command = Command::new("true");
        command.env("XDG_CONFIG_HOME", "/chosen/config");
        login_environment(&mut command, Some(entry), &["XDG_CONFIG_HOME".into()]);
        let set = environment(&command);
        assert_eq!(set["HOME"].as_deref(), Some("/home/crew"));
        assert_eq!(set["USER"].as_deref(), Some("crew"));
        assert_eq!(set["LOGNAME"].as_deref(), Some("crew"));
        assert_eq!(set["XDG_CONFIG_HOME"].as_deref(), Some("/chosen/config"));
        for removed in ["MAIL", "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
            assert_eq!(set[removed], None, "{removed}");
        }
    }

    // A caller's own HOME wins over the passwd entry's.
    #[test]
    fn a_callers_home_stays() {
        let mut command = Command::new("true");
        command.env("HOME", "/caller/home");
        login_environment(&mut command, Some(Login { name: "crew".into(), home: "/home/crew".into() }), &["HOME".into()]);
        assert_eq!(environment(&command)["HOME"].as_deref(), Some("/caller/home"));
    }

    // A user without a passwd entry has no name, and the engine's home for
    // it, `/`; never the agent's.
    #[test]
    fn a_user_without_an_entry_gets_the_root_directory_as_home() {
        let mut command = Command::new("true");
        login_environment(&mut command, None, &[]);
        let set = environment(&command);
        assert_eq!(set["HOME"].as_deref(), Some("/"));
        for removed in ["USER", "LOGNAME"] {
            assert_eq!(set[removed], None, "{removed}");
        }
    }

    // A stand-in's environment replaces the agent's own as the base; what the
    // caller set still stands over it, and the user's identity over the base.
    #[test]
    fn an_inherited_environment_is_the_base_the_caller_and_login_override() {
        let inherited: super::Inherited =
            Some([("HOME", "/agents/home"), ("KEPT", "base"), ("CHOSEN", "base")].map(|(k, v)| (k.into(), v.into())).into());
        let mut command = Command::new("true");
        command.env("CHOSEN", "caller").env_remove("KEPT");
        let uid = rustix::process::geteuid().as_raw();
        let user = Some(drydock_protocol::User { uid, gid: rustix::process::getegid().as_raw() });
        confine(&mut command, user, login(uid).unwrap(), &inherited).unwrap();
        let set = environment(&command);
        assert_eq!(set["CHOSEN"].as_deref(), Some("caller"));
        // Removed after the clear, it is simply absent.
        assert_eq!(set.get("KEPT").cloned().flatten(), None);
        let home = login(uid).unwrap().map(|entry| entry.home.to_string_lossy().into_owned());
        assert_eq!(set.get("HOME").cloned().flatten(), home);
    }

    // A removal the caller made holds against an inherited base that has the
    // variable, and the identity variables still apply.
    #[test]
    fn a_removed_variable_stays_removed_for_a_named_user() {
        let inherited: super::Inherited =
            Some([("SECRET", "base"), ("HOME", "/agents/home"), ("USER", "agent")].map(|(k, v)| (k.into(), v.into())).into());
        let mut command = Command::new("true");
        command.env_remove("SECRET");
        let uid = rustix::process::geteuid().as_raw();
        let user = Some(drydock_protocol::User { uid, gid: rustix::process::getegid().as_raw() });
        let entry = Some(Login { name: "crew".into(), home: "/home/crew".into() });
        confine(&mut command, user, entry, &inherited).unwrap();
        let set = environment(&command);
        assert_eq!(set.get("SECRET").cloned().flatten(), None);
        assert_eq!(set["HOME"].as_deref(), Some("/home/crew"));
        assert_eq!(set["USER"].as_deref(), Some("crew"));
        assert_eq!(set["LOGNAME"].as_deref(), Some("crew"));
    }

    #[tokio::test]
    async fn the_blocking_lookup_matches_the_direct_one() {
        assert_eq!(super::lookup(None).await.unwrap(), None);
        let user = drydock_protocol::User { uid: 0, gid: 0 };
        assert_eq!(super::lookup(Some(user)).await.unwrap(), login(0).unwrap());
    }

    #[test]
    fn the_lookup_reads_the_passwd_entry() {
        let root = login(0).unwrap().expect("uid 0 has a passwd entry");
        assert_eq!(root.name, OsString::from("root"));
        // A uid no system allocates.
        assert_eq!(login(2_147_483_000).unwrap(), None);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    // The decision runs without privileges here, though the drop it leads to
    // needs them.
    #[test]
    fn drop_is_needed_wherever_a_child_could_hold_net_admin() {
        use super::drop_needed;
        // (held, bounded, can_drop)
        assert_eq!(drop_needed(true, true, true), Some(true));
        assert_eq!(drop_needed(true, true, false), None);
        assert_eq!(drop_needed(true, false, false), Some(true));
        assert_eq!(drop_needed(false, true, true), Some(true));
        assert_eq!(drop_needed(false, true, false), Some(false));
        assert_eq!(drop_needed(false, false, true), Some(false));
    }
}
