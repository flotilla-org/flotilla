# Clang and friends at absolute nix store paths (#4863), with the linker type
# stated rather than guessed from the host.
load("@prelude//cxx:cxx_toolchain_types.bzl", "LinkerType")
load("@prelude//toolchains:cxx.bzl", "CxxToolsInfo")

def _impl(ctx):
    return [DefaultInfo(), CxxToolsInfo(
        compiler = ctx.attrs.compiler,
        compiler_type = "clang",
        cxx_compiler = ctx.attrs.cxx_compiler,
        asm_compiler = ctx.attrs.compiler,
        asm_compiler_type = "clang",
        rc_compiler = None,
        cvtres_compiler = None,
        archiver = ctx.attrs.archiver,
        archiver_type = "gnu",
        linker = ctx.attrs.linker,
        linker_type = LinkerType(ctx.attrs.linker_type),
    )]

nix_cxx_tools = rule(impl = _impl, attrs = {
    "archiver": attrs.string(),
    "compiler": attrs.string(),
    "cxx_compiler": attrs.string(),
    "linker": attrs.string(),
    "linker_type": attrs.string(),
})
