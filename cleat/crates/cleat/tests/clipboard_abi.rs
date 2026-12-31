use cleat::host_ffi::*;

#[test]
fn older_abi_is_rejected() {
    // A program built against another version must not get a handle.
    unsafe {
        let old = CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION - 1,
            backend: CLEAT_PROVIDER_BACKEND_IN_PROCESS,
            ..Default::default()
        };
        assert!(cleat_provider_open(&old).is_null());
        cleat_clipboard_event_release(std::ptr::null());
    }
}

#[test]
fn passthrough_vt_reports_unsupported_without_effects() {
    use cleat::vt::{passthrough::PassthroughVtEngine, VtEngine};
    // The placeholder engine must work without Ghostty and honestly report
    // that it cannot turn child bytes into clipboard effects.
    let mut vt = PassthroughVtEngine::new(80, 24);
    assert!(!vt.clipboard_supported());
    vt.feed(b"\x1b]52;c;aGVsbG8=\x07").unwrap();
    assert!(vt.drain_clipboard().0.is_empty());
}
