use std::path::{Path, PathBuf};

/// Buck builds the helper with Xcode's swiftc (porthole/native_helpers.bzl).
pub const BUCK_TARGET: &str = "//porthole:PortholeHelper";

/// Where `bundle` has Buck put the helper: under Cargo's target directory,
/// beside the Rust binaries it bundles with.
pub fn built_helper_path(target_dir: &Path) -> PathBuf {
    target_dir.join("buck").join("PortholeHelper")
}

/// `buck2 build` of the helper, copied to `built_helper_path` (`--out`).
pub fn buck_build_args(target_dir: &Path) -> Vec<String> {
    vec![
        "build".to_owned(),
        BUCK_TARGET.to_owned(),
        "--out".to_owned(),
        built_helper_path(target_dir).to_string_lossy().into_owned(),
    ]
}
