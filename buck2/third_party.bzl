"""The rules Reindeer emits in third-party/BUCK, made platform-aware (#4884).

With `platform_compatibility_on_all_targets`, Reindeer lists in each rule's
`platform` every platform the crate is used on. The prelude's rules use that
only to select attributes; these wrappers also make the rule incompatible with
any other platform, so `buck2 build //...` on Linux skips Windows- and
macOS-only crates instead of failing on them.
"""

load("@prelude//rust:cargo_package.bzl", "cargo", "get_reindeer_platforms")
load("@prelude//utils:selects.bzl", "selects")
load("//buck2:defs.bzl", _buildscript_run = "buildscript_run")
load("//third-party:opt_levels.bzl", "OPT_LEVELS")

def _compatible(platform):
    if not platform:
        return []
    return selects.apply(
        get_reindeer_platforms(),
        # An unknown platform (None) is not one Reindeer resolved for: keep it.
        lambda plat: [] if plat == None or plat in platform else ["prelude//:none"],
    )

def _opt_level(kwargs):
    # Cargo's per-package opt-level (third-party/opt_levels.bzl).
    level = OPT_LEVELS.get(kwargs.get("env", {}).get("CARGO_PKG_NAME"))
    if level != None:
        kwargs["rustc_flags"] = kwargs.get("rustc_flags", []) + ["-Copt-level=" + level]
    return kwargs

def _rust_library(platform = {}, **kwargs):
    cargo.rust_library(platform = platform, target_compatible_with = _compatible(platform), **_opt_level(kwargs))

def _rust_binary(platform = {}, **kwargs):
    cargo.rust_binary(platform = platform, target_compatible_with = _compatible(platform), **kwargs)

def _buildscript(platform = {}, **kwargs):
    _buildscript_run(platform = platform, target_compatible_with = _compatible(platform), **kwargs)

def _cxx_library(platform = {}, **kwargs):
    native.cxx_library(
        target_compatible_with = _compatible(platform),
        # The prelude strips only ELF and Mach-O objects (`.o`); MSVC's `.obj`
        # fails its check.
        supports_stripping = select({"DEFAULT": True, "prelude//os:windows": False}),
        **kwargs
    )

def _prebuilt_cxx_library(platform = {}, **kwargs):
    native.prebuilt_cxx_library(target_compatible_with = _compatible(platform), **kwargs)

third_party = struct(
    rust_library = _rust_library,
    rust_binary = _rust_binary,
    buildscript_run = _buildscript,
    cxx_library = _cxx_library,
    prebuilt_cxx_library = _prebuilt_cxx_library,
)
