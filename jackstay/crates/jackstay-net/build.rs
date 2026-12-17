//! With the `vp9` feature, builds the small libvpx shim against the libvpx
//! that pkg-config finds and links it.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "vp9")]
    vp9();
}

#[cfg(feature = "vp9")]
fn vp9() {
    println!("cargo:rerun-if-changed=src/vp9_shim.c");
    let vpx = pkg_config::Config::new()
        .atleast_version("1.8")
        .cargo_metadata(false)
        .probe("vpx")
        .unwrap_or_else(|e| panic!("the vp9 feature needs libvpx (pkg-config vpx): {e}"));
    let mut build = cc::Build::new();
    build.file("src/vp9_shim.c").warnings(true).extra_warnings(true);
    for path in &vpx.include_paths {
        build.include(path);
    }
    build.compile("jackstay_net_vp9");
    // The static shim references libvpx, so the library must follow it on the
    // link line: emit pkg-config's link metadata after the shim's.
    for path in &vpx.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for lib in &vpx.libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}
