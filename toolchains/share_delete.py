#!/usr/bin/env python3
"""Runs a Python script whose reads don't stop a file being replaced.

  python.exe share_delete.py SCRIPT [ARG ...]

Buck runs the prelude's Python tools through this on Windows (the
`python_bootstrap` toolchain, toolchains/BUCK). Under content-based paths two
configurations of a target that write the same bytes write the same file: the
later one renames its copy over the earlier one's, which a tool of the earlier
one may be reading by then. Python opens files without FILE_SHARE_DELETE, so
the rename failed the build with "Binary being executed, please close the
process first ... Access is denied. (os error 5)" (#5156). Opened with it, the
file can be replaced: the reader keeps the bytes it opened, which are the same.

Only reads change. A write keeps Python's own open, and so does every open on
another OS, where a file in use can be renamed over anyway.
"""
import builtins
import io
import os
import runpy
import sys

if os.name == "nt":
    import ctypes
    import msvcrt
    from ctypes import wintypes

    GENERIC_READ = 0x80000000
    # Read, write and delete: what others may do while the file is open.
    SHARE_ALL = 0x1 | 0x2 | 0x4
    OPEN_EXISTING = 3
    FILE_ATTRIBUTE_NORMAL = 0x80
    INVALID_HANDLE_VALUE = wintypes.HANDLE(-1).value

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateFileW.argtypes = [
        wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
        wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    kernel32.CreateFileW.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]

    def open_shared(path, flags):
        """An `opener` for open(): a descriptor of `path`, open for reading."""
        name = os.fsdecode(path)
        handle = kernel32.CreateFileW(name, GENERIC_READ, SHARE_ALL, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None)
        if handle == INVALID_HANDLE_VALUE:
            code = ctypes.get_last_error()
            # OSError picks the subclass, such as FileNotFoundError, by code.
            raise OSError(None, ctypes.FormatError(code), name, code)
        try:
            return msvcrt.open_osfhandle(handle, flags)
        except BaseException:
            kernel32.CloseHandle(handle)
            raise
else:
    open_shared = None

python_open = io.open


def shared_open(file, mode="r", buffering=-1, encoding=None, errors=None, newline=None, closefd=True, opener=None):
    """open(), sharing deletion where it opens a path only to read it."""
    if opener is None and not isinstance(file, int) and not set(mode) & set("wax+"):
        opener = open_shared
    return python_open(file, mode, buffering, encoding, errors, newline, closefd, opener)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    # What `python SCRIPT ARG ...` gives the script.
    del sys.argv[0]
    sys.path[0] = os.path.dirname(os.path.abspath(sys.argv[0]))
    # open() and argparse.FileType use the builtin, pathlib the io module's.
    builtins.open = io.open = shared_open
    runpy.run_path(sys.argv[0], run_name="__main__")


if __name__ == "__main__":
    main()
