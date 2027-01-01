use cleat_protocol::provider::{DirtyState, TerminalRenderUpdate};

use super::*;
use crate::host::actor::ObservationState;

#[test]
fn observation_generation_advances_until_latest_generation_is_observed() {
    let mut observation = ObservationState::new(24);
    assert_eq!(observation.render_generation, 1);
    assert_eq!(observation.dirty(), DirtyState::Full);

    assert!(observation.mark_observed(1));
    assert_eq!(observation.dirty(), DirtyState::Clean);

    assert!(observation.mark_partial_unknown());
    assert_eq!(observation.render_generation, 2);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    assert!(!observation.mark_partial_unknown());
    assert_eq!(observation.render_generation, 3);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    assert!(observation.mark_observed(2));
    assert_eq!(observation.dirty(), DirtyState::Partial);
    assert!(observation.mark_observed(3));
    assert_eq!(observation.dirty(), DirtyState::Clean);
    assert!(!observation.mark_observed(4));
}

#[test]
fn observation_generation_advances_for_terminal_mode_changes() {
    let mut observation = ObservationState::new(24);
    assert_eq!(observation.render_generation, 1);
    assert!(!observation.sync_terminal_modes(cleat_protocol::vt::TerminalModeState::default()));
    assert_eq!(observation.render_generation, 1);
    assert!(observation.mark_observed(1));
    assert_eq!(observation.dirty(), DirtyState::Clean);

    let modes = cleat_protocol::vt::TerminalModeState {
        mouse_tracking: true,
        mouse_tracking_mode: cleat_protocol::vt::MouseTrackingMode::Any,
        mouse_report_format: cleat_protocol::vt::MouseReportFormat::Sgr,
        mouse_sgr: true,
        ..cleat_protocol::vt::TerminalModeState::default()
    };
    assert!(observation.sync_terminal_modes(modes));
    assert_eq!(observation.render_generation, 2);
    assert_eq!(observation.dirty(), DirtyState::Partial);

    let mut update = TerminalRenderUpdate { dirty: DirtyState::Clean, ..TerminalRenderUpdate::default() };
    observation.annotate_render_update(&mut update);
    assert_eq!(update.render_generation, 2);
    assert_eq!(update.dirty, DirtyState::Partial);
    assert!(update.ops.is_empty());
}

#[test]
fn session_desc_colors_convert_to_terminal_defaults() {
    let colors = CleatSessionColors {
        size: std::mem::size_of::<CleatSessionColors>(),
        has_foreground: true,
        foreground: CleatRgb { r: 1, g: 2, b: 3 },
        has_background: true,
        background: CleatRgb { r: 4, g: 5, b: 6 },
        has_cursor: false,
        cursor: CleatRgb { r: 7, g: 8, b: 9 },
    };
    let converted = session_colors_from_desc(CleatSessionDesc { colors: &colors, ..CleatSessionDesc::default() });

    assert_eq!(converted.default_foreground, Some(Rgb { r: 1, g: 2, b: 3 }));
    assert_eq!(converted.default_background, Some(Rgb { r: 4, g: 5, b: 6 }));
    assert_eq!(converted.default_cursor, None);
}

#[test]
fn undersized_session_colors_are_ignored() {
    let colors =
        CleatSessionColors { size: 0, has_foreground: true, foreground: CleatRgb { r: 1, g: 2, b: 3 }, ..CleatSessionColors::default() };
    let converted = session_colors_from_desc(CleatSessionDesc { colors: &colors, ..CleatSessionDesc::default() });

    assert_eq!(converted, TerminalColors::default());
}

#[test]
fn session_creation_rejects_invalid_attachment_identity() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().to_str().expect("UTF-8 path");
    unsafe {
        let provider = cleat_provider_open(&CleatProviderDesc {
            abi_version: CLEAT_PROVIDER_ABI_VERSION,
            backend: CLEAT_PROVIDER_BACKEND_IN_PROCESS,
            runtime_root: root.as_ptr(),
            runtime_root_len: root.len(),
            ..CleatProviderDesc::default()
        });
        assert!(!provider.is_null());
        let session = cleat_session_create(provider, &CleatSessionDesc { attachment_kind: u32::MAX, ..CleatSessionDesc::default() });
        assert!(session.is_null());
        cleat_provider_close(provider);
    }
}

#[test]
fn a_provider_needs_a_description_and_a_known_backend() {
    unsafe {
        assert!(cleat_provider_open(ptr::null()).is_null());
        let unknown = CleatProviderDesc { abi_version: CLEAT_PROVIDER_ABI_VERSION, ..CleatProviderDesc::default() };
        assert!(cleat_provider_open(&unknown).is_null());
    }
}
