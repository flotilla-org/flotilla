"""Rigging's hand-written Buck targets; the generated BUCK calls `targets()`."""

def targets():
    # Tender's client library as a browser and an iPhone client build it: the
    # interface, without the sockets of a Tender beside it. The iOS one is a
    # library only, so any host can build it.
    native.configured_alias(
        name = "tender-client-wasm32",
        actual = ":tender-client--no-local[static]",
        platform = "toolchains//wasm32:wasm32",
    )
    native.configured_alias(
        name = "tender-client-ios",
        actual = ":tender-client--no-local[static]",
        platform = "toolchains//ios:ios",
    )
    # A person's devices use Muster too, and a browser can be one.
    native.configured_alias(
        name = "muster-wasm32",
        actual = ":muster[static]",
        platform = "toolchains//wasm32:wasm32",
    )
