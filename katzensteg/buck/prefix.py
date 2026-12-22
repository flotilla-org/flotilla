#!/usr/bin/env python3
"""Lay out a prefix (include/, lib/, bin/) from Buck-built files.

  prefix.py OUT [DEST=SRC]... [--soname DEST]... [--symlink DEST=TARGET]...
            [--strip-runpaths]

Each DEST=SRC copies a file or directory to OUT/DEST. `--soname DEST` sets the
ELF SONAME of the shared library at OUT/DEST to its file name. `--symlink`
adds a relative link. `--strip-runpaths` drops absolute RUNPATH entries from
every ELF file under OUT (used on zig-out; see strip_runpaths).

The SONAME: Katzensteg's build.zig links lib/libjackstay.so and lib/libcleat.so
by path, and the linker records the library's SONAME in DT_NEEDED, which the
installed binaries then look up beside themselves. The prelude names a Rust
cdylib's SONAME after its Buck target (libjackstay_jackstay.so) unless the
rust_library sets `soname`, and those rules are generated
(buck2/gen_first_party.py), so the name is rewritten here instead. The new name
is shorter, so it is written in place over the old one in .dynstr.
"""
import os
from pathlib import Path
import shutil
import struct
import sys

PT_LOAD, PT_DYNAMIC = 1, 2
DT_NULL, DT_STRTAB, DT_SONAME, DT_RPATH, DT_RUNPATH = 0, 5, 14, 15, 29


def dynamic_strings(data):
    """List the string-valued dynamic entries (SONAME, RPATH, RUNPATH) as
    (tag, entry offset, string offset), with the offset of the DT_NULL that
    ends the table; None for a file that is not a dynamic little-endian ELF64."""
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        return None
    phoff, = struct.unpack_from("<Q", data, 0x20)
    phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
    loads, dynamic = [], None
    for i in range(phnum):
        p_type, _, p_offset, p_vaddr, _, p_filesz = struct.unpack_from("<IIQQQQ", data, phoff + i * phentsize)
        if p_type == PT_LOAD:
            loads.append((p_vaddr, p_offset, p_filesz))
        elif p_type == PT_DYNAMIC:
            dynamic = (p_offset, p_filesz)
    if dynamic is None:
        return None
    strtab, entries, end = None, [], None
    for offset in range(dynamic[0], dynamic[0] + dynamic[1], 16):
        tag, value = struct.unpack_from("<qQ", data, offset)
        if tag == DT_NULL:
            end = offset
            break
        if tag == DT_STRTAB:
            strtab = value
        elif tag in (DT_SONAME, DT_RPATH, DT_RUNPATH):
            entries.append((tag, offset, value))
    if strtab is None or end is None:
        return None
    base = next(off + strtab - vaddr for vaddr, off, size in loads if vaddr <= strtab < vaddr + size)
    return [(tag, offset, base + value) for tag, offset, value in entries], end


def rewrite(data, start, new):
    """Overwrite the NUL-terminated string at start with a no longer one."""
    end = data.index(0, start)
    if len(new) > end - start:
        return False
    data[start:end] = new + b"\0" * (end - start - len(new))
    return True


def set_soname(path, name):
    data = bytearray(path.read_bytes())
    entries, _ = dynamic_strings(data) or ([], None)
    starts = [start for tag, _, start in entries if tag == DT_SONAME]
    if not starts:
        sys.exit(f"{path}: no SONAME")
    if not rewrite(data, starts[0], name.encode()):
        sys.exit(f"{path}: SONAME {name} is longer than the old one")
    path.write_bytes(data)


def strip_runpaths(root):
    """Drop absolute entries from every ELF's RUNPATH/RPATH under root, keeping
    $ORIGIN ones. Zig records each linked library's directory, which here is a
    buck-out path (the SDL 3 prefix); the installed tree must not refer back to
    the build tree (test_jackstay.py checks this), and its users find SDL 3 the
    way they would a system one, as test_env.py arranges. An entry left with
    no paths is removed from the dynamic table, since ld.so reads an empty
    RUNPATH as the working directory."""
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        data = bytearray(path.read_bytes())
        found = dynamic_strings(data)
        if not found:
            continue
        entries, end = found
        changed = False
        # Last entry first, so removing one leaves the earlier offsets valid.
        for tag, entry, start in reversed(entries):
            if tag not in (DT_RPATH, DT_RUNPATH):
                continue
            old = bytes(data[start:data.index(0, start)])
            kept = b":".join(p for p in old.split(b":") if p.startswith(b"$ORIGIN"))
            if kept == old:
                continue
            if kept:
                rewrite(data, start, kept)
            else:
                data[entry:end] = data[entry + 16:end + 16]
                end -= 16
            changed = True
        if changed:
            mode = path.stat().st_mode
            path.chmod(mode | 0o200)
            path.write_bytes(data)
            path.chmod(mode)


def main(argv):
    out = Path(argv[0])
    out.mkdir(parents=True, exist_ok=True)
    args = iter(argv[1:])
    for arg in args:
        if arg == "--strip-runpaths":
            strip_runpaths(out)
        elif arg == "--soname":
            dest = out / next(args)
            set_soname(dest, dest.name)
        elif arg == "--symlink":
            dest, _, target = next(args).partition("=")
            (out / dest).parent.mkdir(parents=True, exist_ok=True)
            os.symlink(target, out / dest)
        else:
            dest, _, src = arg.partition("=")
            dest, src = out / dest, Path(src)
            dest.parent.mkdir(parents=True, exist_ok=True)
            if src.is_dir():
                shutil.copytree(src, dest, dirs_exist_ok=True)
            else:
                shutil.copy(src, dest)
            for path in [dest, *dest.rglob("*")] if dest.is_dir() else [dest]:
                path.chmod(path.stat().st_mode | 0o200)


if __name__ == "__main__":
    main(sys.argv[1:])
