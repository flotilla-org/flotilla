//! Return the first index to upload, respecting the actual GPU allocation.
//! Shadow can cover a longer prior draw when the new draw is its exact prefix.
pub(super) fn dirty_start(shadow: &mut Vec<u32>, indices: &[u32], capacity_bytes: u64) -> usize {
    let fits = std::mem::size_of_val(indices) as u64 <= capacity_bytes;
    if fits && shadow.starts_with(indices) {
        return indices.len();
    }
    // Bound the CPU mirror to 2 MiB per renderer.
    shadow.clear();
    if indices.len() <= 512 * 1024 {
        shadow.reserve_exact(indices.len());
        shadow.extend_from_slice(indices);
    }
    0
}

#[test]
fn growth_shrink_and_boundary_edits_reconstruct_exactly() {
    let mut shadow = Vec::new();
    let mut buffer = Vec::<u32>::new();
    let mut current = vec![1; 3072];
    let mut send = |v: &[u32]| {
        let first = dirty_start(&mut shadow, v, (4 * buffer.len()) as u64);
        if v.len() > buffer.len() {
            assert_eq!(first, 0);
            buffer = vec![0; v.len()];
        }
        buffer[first..v.len()].copy_from_slice(&v[first..]);
        assert_eq!(&buffer[..v.len()], v);
        first
    };
    assert_eq!(send(&current), 0);
    assert_eq!(send(&current[..1024]), 1024);
    assert_eq!(send(&current), 3072);
    current[1024] = 7;
    assert_eq!(send(&current), 0);
    current[1023] = 5;
    assert_eq!(send(&current), 0);
    current.resize(660_000, 2);
    send(&current);
    send(&current);
    send(&[]);
    send(&current[..3000]);
}
