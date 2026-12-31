# gperftools 2.19.3, in part

The sources of `libtcmalloc_minimal` from
<https://github.com/gperftools/gperftools/releases/tag/gperftools-2.19.3>
(`gperftools-2.19.3.tar.gz`, SHA-256
`7c8112efa6f7afb51d3ef0f4d5f307f16e8acd670bc63a88abf8260775d3eead`), unchanged: what `../build.rs`
(and under Buck `flotilla/targets.bzl`) compiles and the headers that includes. `COPYING` is its licence.

`generic-config/config.h` is upstream's own configuration for a build without its `configure`.

To update, copy the same files out of a later release. A file it has added shows as one the compiler
or the linker does not find.
