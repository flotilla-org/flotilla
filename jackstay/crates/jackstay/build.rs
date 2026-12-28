fn main() {
    // The macOS native backend shim: compiled only when the feature is on
    // AND the target is macOS (the feature may be enabled by a dependent on
    // any platform; it must be a no-op elsewhere).
    println!("cargo:rerun-if-changed=include/jackstay_affordances.h");
    // The playback contract test, compiled with each platform's header smoke.
    println!("cargo:rerun-if-changed=include/jackstay_audio.h");
    println!("cargo:rerun-if-changed=src/native/c_playback_contract.c");
    // The linked source in C, which needs POSIX threads.
    println!("cargo:rerun-if-changed=include/jackstay_linked.h");
    println!("cargo:rerun-if-changed=src/native/c_linked_source.c");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let backend_macos = std::env::var_os("CARGO_FEATURE_BACKEND_MACOS").is_some();
    let backend_linux = std::env::var_os("CARGO_FEATURE_BACKEND_LINUX").is_some();
    if target_os == "macos" {
        // Consumers can install the dylib beside their executable and supply
        // an @executable_path rpath, independent of this checkout's build path.
        println!("cargo:rustc-link-arg-cdylib=-Wl,-install_name,@rpath/libjackstay.dylib");
    }
    if target_os == "macos" && backend_macos {
        build_macos_shim();
    }
    if target_os == "linux" && backend_linux {
        build_linux_shim();
    }
    if target_os == "windows" {
        build_windows_smoke();
    }
}

// Windows always compiles the public C header smoke with the platform C
// compiler (MSVC), so the Windows C ABI is checked by real C, not only Rust.
#[cfg(windows)]
fn build_windows_smoke() {
    println!("cargo:rerun-if-changed=include/capture_transfer.h");
    println!("cargo:rerun-if-changed=include/jackstay_input.h");
    println!("cargo:rerun-if-changed=include/jackstay_handshake.h");
    println!("cargo:rerun-if-changed=src/native/c_abi_header_smoke.c");
    let mut build = cc::Build::new();
    build
        .include("include")
        .file("src/native/c_abi_header_smoke.c")
        .file("src/native/c_playback_contract.c");
    // The D3D11 entry points exist only in a backend-windows library.
    if std::env::var_os("CARGO_FEATURE_BACKEND_WINDOWS").is_some() {
        build.define("JACKSTAY_BACKEND_WINDOWS", None);
    }
    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c11");
    } else {
        build.flag("-std=c11");
    }
    build.compile("jackstay_c_abi_header_smoke");
}

#[cfg(not(windows))]
fn build_windows_smoke() {
    println!("cargo:warning=skipping the Windows C header smoke when cross-compiling");
}

#[cfg(feature = "backend-macos")]
fn build_macos_shim() {
    println!("cargo:rerun-if-changed=src/native/macos_shim.m");
    println!("cargo:rerun-if-changed=src/native/macos_xpc_shim.m");
    println!("cargo:rerun-if-changed=src/native/macos_acquisition_xpc_shim.m");
    println!("cargo:rerun-if-changed=include/capture_transfer.h");
    println!("cargo:rerun-if-changed=src/native/c_abi_header_smoke.c");
    cc::Build::new()
        .include("include")
        .file("src/native/c_abi_header_smoke.c")
        .file("src/native/c_playback_contract.c")
        .file("src/native/c_linked_source.c")
        .compile("porthole_capture_transfer_c_abi_header_smoke");
    cc::Build::new()
        .include("include")
        .file("src/native/macos_shim.m")
        .file("src/native/macos_xpc_shim.m")
        .file("src/native/macos_acquisition_xpc_shim.m")
        .flag("-fobjc-arc")
        .flag("-mmacosx-version-min=13.0")
        .compile("porthole_native_macos");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=IOSurface");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}

#[cfg(not(feature = "backend-macos"))]
fn build_macos_shim() {
    unreachable!("CARGO_FEATURE_BACKEND_MACOS implies the feature is enabled");
}

#[cfg(feature = "backend-linux")]
fn build_linux_shim() {
    println!("cargo:rerun-if-changed=src/native/linux_drm_shim.c");
    println!("cargo:rerun-if-changed=src/native/linux_vulkan_shim.c");
    println!("cargo:rerun-if-changed=src/native/linux_pipewire_shim.c");
    println!("cargo:rerun-if-changed=include/capture_transfer.h");
    println!("cargo:rerun-if-changed=src/native/c_abi_header_smoke.c");
    let mut build = cc::Build::new();
    build
        .include("include")
        .file("src/native/c_abi_header_smoke.c")
        .file("src/native/c_playback_contract.c")
        .file("src/native/c_linked_source.c")
        .file("src/native/linux_drm_shim.c")
        .file("src/native/linux_vulkan_shim.c")
        .file("src/native/linux_pipewire_shim.c");
    add_pkg_config_to_cc(&mut build, "libpipewire-0.3");
    build.compile("porthole_native_linux");
    println!("cargo:rustc-link-lib=dylib=dl");
}

#[cfg(not(feature = "backend-linux"))]
fn build_linux_shim() {
    unreachable!("CARGO_FEATURE_BACKEND_LINUX implies the feature is enabled");
}

#[cfg(feature = "backend-linux")]
fn add_pkg_config_to_cc(build: &mut cc::Build, package: &str) {
    let library = pkg_config::Config::new()
        .probe(package)
        .unwrap_or_else(|error| panic!("pkg-config failed for {package}: {error}"));
    for path in library.include_paths {
        build.include(path);
    }
    for (name, value) in library.defines {
        build.define(&name, value.as_deref());
    }
}
