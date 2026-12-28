//! The scripts that keep a crew's Rust builds within its share of the machine. Every published
//! version of the tools holds them ([`crate::tools`]).

/// Cargo invokes this with the rustc path as its first argument. Keeping the
/// linker option in a wrapper leaves repository Cargo config and RUSTFLAGS to
/// Cargo's own resolution rules instead of replacing either source. The cap is
/// limited to x86_64 Linux, where rustc's default lld path is known here.
/// Bash, because dash drops variables whose names are not identifiers, such as
/// Cargo's `CARGO_BIN_EXE_<bin-name>` for a hyphenated binary.
pub const RUSTC_WRAPPER: &str = include_str!("scripts/rustc-wrapper");
/// Builds dependencies without debug information.
pub const CARGO_SHIM: &str = include_str!("scripts/cargo");

/// Where a version of the tools holds them. The shim's directory is for `PATH`.
pub const DIRECTORY: &str = "rust-build-limits";
pub const SCRIPTS: [(&str, &str); 2] = [("cargo", CARGO_SHIM), ("rustc-wrapper", RUSTC_WRAPPER)];
