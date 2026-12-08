//! Processes started for a caller. The agent may hold `CAP_NET_ADMIN` to
//! install its egress table; a caller's process never does, whatever user it
//! runs as, so it cannot change the vessel's network rules.
use drydock_protocol::User;
use tokio::process::Command;

/// Run `command` as `user`, if named, without `CAP_NET_ADMIN`. Where the
/// agent neither holds the capability nor could drop it, this only sets the
/// user. Refused where the agent holds it but cannot drop it.
pub(crate) fn confine(command: &mut Command, user: Option<User>) -> std::io::Result<()> {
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
