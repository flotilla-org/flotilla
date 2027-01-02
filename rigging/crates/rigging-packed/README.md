# rigging-packed

A program made small to send. `pack` puts a Linux program, compressed, behind a small static one, the
unpacker, as one executable file. The first time that file is run, the unpacker puts the program in the
file's own place and runs it: the same path, process, arguments and environment. From then on the file is
the program, so later starts cost nothing and processes running it share its pages.

The machine it is copied to needs no tool and no C library. Drydock sends its vessel agent this way.

```sh
buck2 build //rigging:rigging-unpacker --out unpacker     # static, for this host's processor
buck2 run //rigging:rigging-packed-bin-rigging-pack -- unpacker PROGRAM PACKED
buck2 run //rigging:rigging-packed-bin-rigging-pack -- --sha256 PACKED   # of the program in it
```

A packed file has two digests: its own, by which it is sent and checked, and the program's, which is the
file's once it has run. The last 80 bytes give the second (`Packed::of_end`; the layout is in `src/format.rs`).

## What it needs, and what it does without it

It writes the program as `<file>.unpacking` beside its own file, checks its length and CRC-32, gives it the
file's mode, flushes it to the disk and renames it into place. Nothing is written anywhere else. Until the
rename the name holds the packed file, whole; after it, the program, whole.

| Where it runs | What happens |
|---|---|
| No shell, no tools, no C library | It runs |
| `/tmp` small, `noexec` or missing | It runs: `/tmp` is not used |
| A user that isn't root, who may write to the file's directory | It runs; the program is then that user's file |
| A read-only root, with the file on a writable volume | It runs |
| A directory it can't write to: a read-only root, or another user's | Refused, naming the reason |
| No room for the program | Refused; what was written is removed |
| The file is damaged, or was cut off after the unpacker | Refused as damaged or incomplete |
| Killed partway | The next start removes what was written and unpacks again |
| Several starts at once | One unpacks, the others wait for it, and all run the program |
| A mount with `noexec`, or a file cut off inside the unpacker | The kernel refuses to run it, as any program |
| No `/proc` | Refused: it finds its own file there |

Refused means one line on stderr (`<file>: cannot unpack: <what>: <reason>`), exit status 126, and the
packed file as it was. It does not fall back to running the program from memory: a program that is asked
what it is, or is to be replaced later, needs a file.

`tests/unpacking.rs` covers these on the host, and `drydock/ci/test_packed_agent.py` in containers.
