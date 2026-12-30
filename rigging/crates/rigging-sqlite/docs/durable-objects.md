# What SQLite does in a Cloudflare Durable Object

Found on 2026-12-29 with a small Durable Object written in Rust (`worker` 0.9.0) and run under
Cloudflare's local runtime (`workerd` 1.20261225.1, storage on disk). These answers settled the
interface of this crate (flotilla-org/rigging#117).

## The four questions

**1. Does it accept `STRICT`, `WITHOUT ROWID`, partial indexes and `RETURNING`?** Yes, all four,
and together. Triggers, `WITH`, foreign keys (on by default) and table-valued pragmas work too.

**2. Is a statement a plain blocking call from Rust, and does the transaction function take one?**
Yes to both. `sql.exec` returns its rows with no `await`. `transactionSync` calls a blocking
function and rolls back when it throws. `worker` binds `transactionSync` only from 0.10.0, so this
crate binds it itself.

**3. Is a reply held back until earlier writes are durable, or must the store ask?** Held back. A
write has *not* reached the disk when `exec` returns, but the runtime sends nothing out of the
object until it has. 25 times, the object wrote 100 kB and answered at once, and the runtime was
killed with `SIGKILL` as the answer arrived: every write answered for was there afterwards. A store
that wants to know for itself awaits `storage.sync()`, which took 32 to 78 ms.

**4. What comes back for an integer above 2^53?** A rounded one, silently: `9007199254740993` reads
as `9007199254740992`, and the largest 64-bit integer as `9223372036854775808`. Going in, an
integer is bound as a floating-point number, and a `BigInt` is refused. Text works both ways:
`CAST(?1 AS INTEGER)` stores, and `CAST(column AS TEXT)` reads, every 64-bit integer exactly.

## What that means for the interface

One blocking interface suits both drivers, and a local file gives nothing up for it. The Durable
Object driver does the extra work.

## Its other limits, and what this driver does about each

| In a Durable Object | This crate's driver |
|---|---|
| `PRAGMA user_version` is refused | Keeps the store's name and version in a table of its own |
| `BEGIN` and `SAVEPOINT` are refused | Runs each function in one `transactionSync` |
| A value or row over 2 MB is refused | Splits a value over 256 KiB into rows of its own |
| An integer past 2^53 is rounded | Carries it as text, and reads the rows again to get it exactly; a statement that writes and returns one is refused, and can return `CAST(column AS TEXT)` |
| JavaScript cannot tell `REAL` 1.0 from `INTEGER` 1 | Read it as `f64` and it is right |
| Every integer is bound as `REAL` | Casts each one back to `INTEGER` |
| Rows left unread by a statement that writes break the whole object's commit | Always reads every row |
| 100 parameters, 100 columns, 100 kB of SQL | An error naming the limit |
| No value is read or written in pieces | `Read::bytes` and `Write::fill` are errors naming the limit |
