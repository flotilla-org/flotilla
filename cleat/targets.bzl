"""Cleat's hand-written Buck targets; the generated BUCK calls `targets()`."""

CONPTY_PACKAGE = "Microsoft.Windows.Console.ConPTY"
CONPTY_VERSION = "1.24.260710001"
CONPTY_SHA256 = "175640566a3b59c4b132070ee96c2c77e5ab7edd2e92732a5eb3610bbf63d90e"

def targets():
    # The C ABI Wheelhouse's native app links: the header beside the library.
    native.cxx_library(
        name = "cleat-c",
        exported_headers = {"cleat_provider.h": "crates/cleat/include/cleat_provider.h"},
        header_namespace = "",
        exported_deps = [":cleat"],
        visibility = ["PUBLIC"],
    )

    # The bundled ConPTY tools/conpty.toml pins (ADR 0006): Microsoft's NuGet
    # package, checked. buck2/gen_first_party.py refuses a pin here that
    # differs from conpty.toml's.
    native.http_archive(
        name = "conpty",
        urls = ["https://www.nuget.org/api/v2/package/{}/{}".format(CONPTY_PACKAGE, CONPTY_VERSION)],
        sha256 = CONPTY_SHA256,
        type = "zip",
        visibility = ["PUBLIC"],
    )

    native.export_file(
        name = "conpty-licence",
        src = "tools/conpty-LICENSE.txt",
        visibility = ["PUBLIC"],
    )
