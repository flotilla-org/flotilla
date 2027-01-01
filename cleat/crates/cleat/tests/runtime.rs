use std::path::PathBuf;

use cleat::runtime::RuntimeLayout;
use cleat_protocol::vt::VtEngineKind;

#[test]
fn named_sessions_use_supplied_name_as_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let layout = RuntimeLayout::new(temp.path().join("runtime"));

    let session = layout
        .create_session(Some("demo".into()), VtEngineKind::Passthrough, Some(PathBuf::from("/repo")), Some("bash".into()))
        .expect("create session");

    assert_eq!(session.id, "demo");
    assert_eq!(session.vt_engine, VtEngineKind::Passthrough);
    assert!(layout.session_dir("demo").exists());
}

#[test]
fn unnamed_sessions_get_generated_ids() {
    let temp = tempfile::tempdir().expect("tempdir");
    let layout = RuntimeLayout::new(temp.path().join("runtime"));

    let a = layout.create_session(None, VtEngineKind::Passthrough, None, None).expect("create session a");
    let b = layout.create_session(None, VtEngineKind::Passthrough, None, None).expect("create session b");

    assert_ne!(a.id, b.id);
    assert!(a.id.starts_with("session-"));
    assert!(b.id.starts_with("session-"));
}

// A daemon has one name; the number a release before #439 gave each process is not part of it.
#[test]
fn a_numbered_name_is_not_a_daemon() {
    for name in ["default@1", "default@0", "default@legacy", "../default"] {
        assert!(RuntimeLayout::new(PathBuf::from("unused")).with_daemon(name.into()).is_err(), "{name}");
    }
    assert!(cleat::runtime::validate_runtime_name("session@1").is_err());
}

#[test]
fn hosting_epoch_is_created_once_and_rejects_corruption() {
    let temp = tempfile::tempdir().unwrap();
    let layout = RuntimeLayout::new(temp.path().to_path_buf());
    layout.create_session(Some("a".into()), VtEngineKind::Passthrough, None, None).unwrap();
    let epoch = layout.session_dir("a").join("epoch");
    assert_eq!(std::fs::read_to_string(&epoch).unwrap().trim(), "1");
    std::fs::write(&epoch, "7\n").unwrap();
    layout.create_session(Some("a".into()), VtEngineKind::Passthrough, None, None).unwrap();
    assert_eq!(cleat::runtime::hosting_epoch(&layout.session_dir("a")).unwrap(), 7);
    // A full disk left the file without its content.
    std::fs::write(&epoch, "").unwrap();
    assert_eq!(cleat::runtime::hosting_epoch(&layout.session_dir("a")).unwrap(), 1);
    layout.create_session(Some("a".into()), VtEngineKind::Passthrough, None, None).unwrap();
    assert_eq!(std::fs::read_to_string(&epoch).unwrap(), "1\n");
    std::fs::write(epoch, "0").unwrap();
    assert!(cleat::runtime::hosting_epoch(&layout.session_dir("a")).is_err());
}
