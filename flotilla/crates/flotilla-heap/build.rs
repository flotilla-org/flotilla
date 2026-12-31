//! Builds the part of gperftools that is its `libtcmalloc_minimal` (`gperftools/README.md`), and
//! links it and the C++ library it needs into whatever uses this crate. Buck does the same with a
//! library of its own (`tcmalloc-minimal` in `flotilla/targets.bzl`), and does not run this.
use std::{env, fs, path::PathBuf};

const SOURCES: [&str; 23] = [
    "base/dynamic_annotations.cc",
    "base/generic_writer.cc",
    "base/logging.cc",
    "base/proc_maps_iterator.cc",
    "base/spinlock.cc",
    "base/spinlock_internal.cc",
    "base/sysinfo.cc",
    "central_freelist.cc",
    "common.cc",
    "internal_logging.cc",
    "malloc_extension.cc",
    "malloc_hook.cc",
    "memfs_malloc.cc",
    "page_heap.cc",
    "safe_strerror.cc",
    "sampler.cc",
    "span.cc",
    "stack_trace_table.cc",
    "static_vars.cc",
    "system-alloc.cc",
    "tcmalloc.cc",
    "thread_cache.cc",
    "thread_cache_ptr.cc",
];

/// Gcc knows these functions, and would write calls of them its own way inside their definitions.
const REPLACED: [&str; 9] = ["malloc", "free", "realloc", "calloc", "cfree", "memalign", "posix_memalign", "valloc", "pvalloc"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=gperftools");
    let target = |key: &str| env::var(format!("CARGO_CFG_TARGET_{key}")).unwrap_or_default();
    if target("OS") != "linux" || target("ENV") != "gnu" {
        return;
    }
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .cpp_link_stdlib(None)
        .std("c++17")
        // An allocator is worth its speed in a debug build too.
        .opt_level(2)
        .define("NDEBUG", None)
        .define("NO_TCMALLOC_SAMPLES", None)
        // Gives pages back to the system as they are freed. By default it does so too slowly for a
        // daemon that frees much of what it took to start: 240 MB held in a load run, and not 143.
        .define("ENABLE_AGGRESSIVE_DECOMMIT_BY_DEFAULT", None)
        .include("gperftools/generic-config")
        .include("gperftools/src")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        .warnings(false)
        .files(SOURCES.map(|source| format!("gperftools/src/{source}")));
    for function in REPLACED {
        build.flag(format!("-fno-builtin-{function}"));
    }
    build.compile("tcmalloc_minimal");

    // The C++ library is linked in too, as a host need not have it. It comes after tcmalloc, whose
    // `operator new` is the one to take.
    let found = build.get_compiler().to_command().arg("-print-file-name=libstdc++.a").output().expect("run the C++ compiler");
    let library = PathBuf::from(String::from_utf8(found.stdout).expect("a path").trim());
    assert!(library.is_absolute(), "the C++ compiler has no static libstdc++");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::copy(&library, out.join("libstdc++.a")).expect("copy libstdc++.a");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=stdc++");
}
