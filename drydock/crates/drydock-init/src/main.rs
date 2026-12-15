//! PID 1 of a drydock Firecracker guest. It turns ctrl-alt-del into a signal,
//! assembles the root (the read-only base under the VM's writable drive),
//! mounts the kernel filesystems and the data drive, brings up `lo` and a
//! dummy device carrying the default routes the agent's capture needs, and
//! starts the agent as its child, restarting it when it exits. It reaps every
//! orphan, never exits, and shuts the VM down by syncing and rebooting, which
//! with `reboot=k` ends the VMM.
#[cfg(target_os = "linux")]
mod init;

#[cfg(target_os = "linux")]
fn main() {
    init::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("drydock-init is the PID 1 of a Linux guest");
    std::process::exit(2);
}
