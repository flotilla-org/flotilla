"""The rules Reindeer emits in third-party/BUCK, made platform-aware (#4884).

With `platform_compatibility_on_all_targets`, Reindeer lists in each rule's
`platform` every platform the crate is used on. The prelude's rules use that
only to select attributes; these wrappers also make the rule incompatible with
any other platform, so `buck2 build //...` on Linux skips Windows- and
macOS-only crates instead of failing on them.
"""

load("@prelude//rust:cargo_package.bzl", "cargo", "get_reindeer_platforms")
load("@prelude//utils:selects.bzl", "selects")
load("//buck2:defs.bzl", "dev_opt_level", "release_opt_level", _buildscript_run = "buildscript_run")
load("//third-party:opt_levels.bzl", "OPT_LEVELS")

def _compatible(platform):
    if not platform:
        return []
    return selects.apply(
        get_reindeer_platforms(),
        # An unknown platform (None) is not one Reindeer resolved for: keep it.
        lambda plat: [] if plat == None or plat in platform else ["prelude//:none"],
    )

# The static programs are built for size (RELEASE_MUSL_RUSTC_FLAGS in toolchains/BUCK), but for
# the crates that do work on every byte of a file: those are small, and slower that way.
STATIC_SPEED = ["crc32fast", "memchr", "miniz_oxide", "sha2"]

def _opt_level(kwargs):
    if kwargs.get("env", {}).get("CARGO_PKG_NAME") in STATIC_SPEED:
        kwargs["rustc_flags"] = kwargs.get("rustc_flags", []) + select({"DEFAULT": [], "prelude//abi:musl": release_opt_level(3)})
    # The dev profile's per-package opt-level (third-party/opt_levels.bzl).
    level = OPT_LEVELS.get(kwargs.get("env", {}).get("CARGO_PKG_NAME"))
    if level != None:
        kwargs["rustc_flags"] = kwargs.get("rustc_flags", []) + dev_opt_level(level)
    return kwargs

def _rust_library(platform = {}, **kwargs):
    cargo.rust_library(platform = platform, target_compatible_with = _compatible(platform), **_opt_level(kwargs))

def _rust_binary(platform = {}, **kwargs):
    cargo.rust_binary(platform = platform, target_compatible_with = _compatible(platform), **kwargs)

# Crates whose build script only names a system library or framework to link
# (`cargo:rustc-link-lib`), which the prelude drops unless asked: macOS's
# SystemConfiguration, which hyper-util's proxy lookup calls, and winapi's
# Windows import libraries (user32 for crossterm) (#5004).
LINK_LIB_FROM_BUILDSCRIPT = ["system-configuration-sys", "winapi"]

def _buildscript(platform = {}, **kwargs):
    if kwargs.get("package_name") in LINK_LIB_FROM_BUILDSCRIPT:
        kwargs["rustc_link_lib"] = True
    _buildscript_run(platform = platform, target_compatible_with = _compatible(platform), **kwargs)

# Fixups' preprocessor flags that only POSIX C libraries provide, dropped on
# Windows as the crates' build scripts drop them there (libsqlite3-sys's
# bundled SQLite: MSVC has no localtime_r or usleep).
POSIX_ONLY_DEFINES = ["-DHAVE_LOCALTIME_R", "-DHAVE_USLEEP=1", "-D_POSIX_THREAD_SAFE_FUNCTIONS"]

def _cxx_library(platform = {}, **kwargs):
    flags = kwargs.pop("preprocessor_flags", [])
    kwargs["preprocessor_flags"] = select({
        "DEFAULT": flags,
        "prelude//os:windows": [f for f in flags if f not in POSIX_ONLY_DEFINES],
    })
    native.cxx_library(
        target_compatible_with = _compatible(platform),
        # The prelude stores a C compile in the action cache only when asked.
        # The sources and headers are the crate's, and the cache's salt names
        # the compiler and C library (buck2/cache.sh).
        allow_cache_upload = True,
        # The prelude strips only ELF and Mach-O objects (`.o`); MSVC's `.obj`
        # fails its check.
        supports_stripping = select({"DEFAULT": True, "prelude//os:windows": False}),
        **kwargs
    )

def _prebuilt_cxx_library(platform = {}, **kwargs):
    # Prebuilt objects (ring's pregenerated Windows assembly) link statically:
    # the prelude would otherwise link a shared library from each.
    kwargs.setdefault("preferred_linkage", "static")
    native.prebuilt_cxx_library(target_compatible_with = _compatible(platform), **kwargs)

third_party = struct(
    rust_library = _rust_library,
    rust_binary = _rust_binary,
    buildscript_run = _buildscript,
    cxx_library = _cxx_library,
    prebuilt_cxx_library = _prebuilt_cxx_library,
)
