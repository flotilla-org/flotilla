"""Jackstay's hand-written Buck targets; the generated BUCK calls `targets()`."""

def targets():
    # The C ABI Wheelhouse's native app links: the headers beside the library.
    native.cxx_library(
        name = "jackstay-c",
        exported_headers = {h.removeprefix("crates/jackstay/include/"): h for h in native.glob(["crates/jackstay/include/*.h"])},
        header_namespace = "",
        exported_deps = [":jackstay"],
        visibility = ["PUBLIC"],
    )
