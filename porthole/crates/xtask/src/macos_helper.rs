use std::path::{Path, PathBuf};

pub const PACKAGE_PATH: &str = "apps/macos/PortholeHelper";

pub fn swift_build_configuration(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

pub fn scratch_path(target_dir: &Path) -> PathBuf {
    std::env::var_os("PORTHOLE_SWIFT_SCRATCH_PATH")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| target_dir.join("swift").join("PortholeHelper"))
}

pub fn swift_build_args(target_dir: &Path, release: bool) -> Vec<String> {
    vec![
        "build".to_owned(),
        "--package-path".to_owned(),
        PACKAGE_PATH.to_owned(),
        "--product".to_owned(),
        "PortholeHelper".to_owned(),
        "--scratch-path".to_owned(),
        scratch_path(target_dir).to_string_lossy().into_owned(),
        "-c".to_owned(),
        swift_build_configuration(release).to_owned(),
    ]
}

pub fn built_helper_path(target_dir: &Path, release: bool) -> PathBuf {
    scratch_path(target_dir)
        .join(swift_build_configuration(release))
        .join("PortholeHelper")
}
