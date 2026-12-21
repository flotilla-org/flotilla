"""A Rust crate's wasm-bindgen bindings, built by Buck rather than wasm-pack (#5004).

    wasm_bindgen_package(
        name = "web-core",
        crate = ":wheelhouse-wasm",
        out_name = "wheelhouse_wasm",
    )

gives `:web-core-wasm32`, the crate configured for toolchains//wasm32 (its
`[cdylib]` is the module rustc links), and `:web-core`, a directory with what
`wasm-pack build --target web --no-pack` wrote: <out_name>.js, its .d.ts and
<out_name>_bg.wasm.

wasm-pack also ran binaryen's wasm-opt on a --release build; this does not
(the module is a debug build, as the rest of the tree's are), so the module
is larger and slower but its bindings are the same.
"""

_BINDGEN = "toolchains//wasm-bindgen:dist[wasm-bindgen]"

def wasm32(name, actual):
    """`actual` configured for wasm32-unknown-unknown."""
    native.configured_alias(
        name = name,
        actual = actual,
        platform = "toolchains//wasm32:wasm32",
    )

def wasm_bindgen_package(name, crate, out_name, target = "web", visibility = None):
    wasm32(name = name + "-wasm32", actual = crate)
    native.genrule(
        name = name,
        srcs = {"module.wasm": ":{}-wasm32[cdylib]".format(name)},
        out = "pkg",
        cmd = "$(location {}) --target {} --out-dir $OUT --out-name {} $SRCDIR/module.wasm".format(_BINDGEN, target, out_name),
        target_compatible_with = ["prelude//os:linux", "prelude//cpu:x86_64"],
        visibility = visibility,
    )
