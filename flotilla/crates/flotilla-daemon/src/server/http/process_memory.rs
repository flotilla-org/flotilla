//! What this process's memory is: in use, held free by the allocator, resident and swapped.

/// Each figure is absent where the platform does not give it.
#[derive(Clone, Copy, Default)]
pub(super) struct ProcessMemory {
    pub heap_in_use: Option<u64>,
    pub heap_free: Option<u64>,
    pub resident: Option<u64>,
    pub swapped: Option<u64>,
}

impl ProcessMemory {
    pub fn read() -> Self {
        let heap = heap();
        // Linux only; elsewhere there is no such file, and no figure.
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        Self {
            heap_in_use: heap.map(|(in_use, _)| in_use),
            heap_free: heap.map(|(_, free)| free),
            resident: status_bytes(&status, "VmRSS:"),
            swapped: status_bytes(&status, "VmSwap:"),
        }
    }
}

fn status_bytes(status: &str, field: &str) -> Option<u64> {
    let kilobytes = status.lines().find_map(|line| line.strip_prefix(field))?.trim().strip_suffix("kB")?;
    kilobytes.trim().parse::<u64>().ok()?.checked_mul(1024)
}

/// Heap bytes in use and free, over all of glibc's arenas.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn heap() -> Option<(u64, u64)> {
    // Looked up rather than linked: a glibc older than 2.33 lacks it, and must still run flotillad.
    // Safety: the name is a C string, and the symbol, where found, is glibc's own function.
    let info = unsafe {
        let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"mallinfo2".as_ptr());
        if symbol.is_null() {
            return None;
        }
        std::mem::transmute::<*mut libc::c_void, extern "C" fn() -> libc::mallinfo2>(symbol)()
    };
    // Large blocks are mapped on their own, outside the arenas, and are always in use.
    Some(((info.uordblks + info.hblkhd) as u64, info.fordblks as u64))
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn heap() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // A figure the kernel does not give is absent, never zero; one it gives as zero is zero.
    #[test]
    fn a_missing_status_figure_is_absent() {
        let status = "Name:\tflotillad\nVmRSS:\t    2048 kB\nVmSwap:\t       0 kB\nVmPTE:\t lots\n";
        assert_eq!(status_bytes(status, "VmRSS:"), Some(2 * 1024 * 1024));
        assert_eq!(status_bytes(status, "VmSwap:"), Some(0));
        assert_eq!(status_bytes(status, "VmPTE:"), None);
        assert_eq!(status_bytes("", "VmRSS:"), None);
    }

    // The heap figures follow the heap: a block held is in use, whichever way glibc got it.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_held_block_is_heap_in_use() {
        const BLOCK: usize = 64 * 1024 * 1024;
        let held = std::hint::black_box(vec![1_u8; BLOCK]);
        let memory = ProcessMemory::read();
        assert!(memory.heap_in_use.expect("glibc reports its heap") >= BLOCK as u64);
        assert!(memory.heap_free.is_some());
        assert!(memory.resident.expect("Linux reports resident memory") >= BLOCK as u64);
        drop(held);
    }
}
