//! The threads a flotillad runs on.

use tokio::runtime::{Builder, Runtime};

/// Threads for async work. The daemon averages well under one core, and each thread keeps memory
/// of its own freed for itself; tokio's default is one for each core of the host (#5997).
const WORKERS: usize = 4;

/// Threads for work that blocks, such as reading the store or a file, started as they are needed.
/// What may hold one for long runs elsewhere, on a thread of its own
/// ([`rigging_process::own_thread`]): what finds none free here waits for one.
const BLOCKING: usize = 32;

/// Debug builds retain large async frames during peer reconnect and resource replication. Tokio's
/// 2 MiB default overflows in the compose transport-recovery suite; reserve 8 MiB (4x the default)
/// for daemon threads in every profile. The extra address space is committed as used.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// The runtime a daemon runs on: flotillad's, and a load run's, which measures the same threads.
pub fn runtime() -> std::io::Result<Runtime> {
    Builder::new_multi_thread().worker_threads(WORKERS).max_blocking_threads(BLOCKING).thread_stack_size(STACK_BYTES).enable_all().build()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn daemon_workers_have_room_for_debug_futures() {
        let runtime = runtime().expect("build daemon runtime");
        let stack_size = runtime.block_on(async {
            tokio::spawn(async {
                let mut attributes = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
                // SAFETY: pthread_getattr_np initializes attributes for the current thread, and
                // pthread_attr_getstack only reads the initialized value. We destroy it below.
                unsafe {
                    assert_eq!(libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()), 0);
                    let mut attributes = attributes.assume_init();
                    let mut stack_address = std::ptr::null_mut();
                    let mut stack_size = 0;
                    let stack_status = libc::pthread_attr_getstack(&attributes, &mut stack_address, &mut stack_size);
                    let destroy_status = libc::pthread_attr_destroy(&mut attributes);
                    assert_eq!(stack_status, 0);
                    assert_eq!(destroy_status, 0);
                    stack_size
                }
            })
            .await
            .expect("worker should return its stack size")
        });
        assert!(stack_size >= STACK_BYTES, "daemon worker stack is {stack_size} bytes; expected {STACK_BYTES}");
    }
}
