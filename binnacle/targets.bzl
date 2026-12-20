"""Binnacle's hand-written Buck targets; the generated BUCK calls `targets()`."""

def targets():
    # binnacle.h, for C that links binnacle-ffi through another crate
    # (Wheelhouse's native app, through wheelhouse-ffi).
    native.cxx_library(
        name = "binnacle-c",
        exported_headers = {"binnacle.h": "crates/binnacle-ffi/include/binnacle.h"},
        header_namespace = "",
        exported_deps = [":binnacle-ffi"],
        visibility = ["PUBLIC"],
    )
