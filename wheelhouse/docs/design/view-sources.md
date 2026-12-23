# View sources

A View's `expression` says what it shows. It names one thing and is never
evaluated:

| Saved text | Source |
|---|---|
| `query:output` | the app's own log |
| `query:<name>` | a list, by name ([lists](lists.md)) |
| `file:"<path>".data` | a file's content |
| `folder:"<path>"` | a folder |

A path is escaped as C writes a string. `.data` may be missing. Any other text
names nothing: the View opens empty, and the text stays as it was saved. A list
View may name several lists, which only that View reads.

`crates/wheelhouse-core/src/source.rs` is the one reader and writer. In C,
`rd_source_from_expr` reads an expression, `rd_expr_from_file_path` writes a
file's, and `rd_key_from_source_range` finds the content. A Renderer gets its
own View's with `wh_view_source`.

Reading allocates nothing, so a View reads its source each frame rather than
keep a copy.
