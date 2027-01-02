"""WebAssembly components."""

def wasip3(name, actual):
    """`actual` built for wasm32-wasip3 (BUCK here). A crate's `[cdylib]` is the component."""
    native.configured_alias(
        name = name,
        actual = actual,
        platform = "toolchains//wasip3:wasip3",
        visibility = ["PUBLIC"],
    )
