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
        let heap = flotilla_heap::heap();
        // Linux only; elsewhere there is no such file, and no figure.
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        Self {
            heap_in_use: heap.map(|heap| heap.in_use),
            heap_free: heap.map(|heap| heap.free),
            resident: status_bytes(&status, "VmRSS:"),
            swapped: status_bytes(&status, "VmSwap:"),
        }
    }
}

fn status_bytes(status: &str, field: &str) -> Option<u64> {
    let kilobytes = status.lines().find_map(|line| line.strip_prefix(field))?.trim().strip_suffix("kB")?;
    kilobytes.trim().parse::<u64>().ok()?.checked_mul(1024)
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

    // The heap figures follow the heap: a block held is in use, whichever way the allocator got it.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_held_block_is_heap_in_use() {
        const BLOCK: usize = 64 * 1024 * 1024;
        let held = std::hint::black_box(vec![1_u8; BLOCK]);
        let memory = ProcessMemory::read();
        assert!(memory.heap_in_use.expect("the allocator reports its heap") >= BLOCK as u64);
        assert!(memory.heap_free.is_some());
        assert!(memory.resident.expect("Linux reports resident memory") >= BLOCK as u64);
        drop(held);
    }
}
