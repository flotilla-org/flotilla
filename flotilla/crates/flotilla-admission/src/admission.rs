const BYTES_PER_GIB: u64 = 1024 * 1024 * 1024;

pub fn free_space_floor_bytes(floor_gib: u64) -> Result<u64, String> {
    floor_gib.checked_mul(BYTES_PER_GIB).ok_or_else(|| format!("free-space floor is too large: {floor_gib} GiB"))
}
