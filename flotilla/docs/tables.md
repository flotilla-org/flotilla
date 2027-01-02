# Tables

flotillad serves its resource kinds and engine kinds as self-describing tables. A client reads a table's description, then a stream of row messages.

A daemon's tables serve every row it holds: its own home's records and those it holds from other homes' logs, which replication brings it. One connection to one daemon reads the fleet, and a watch carries other homes' changes as they replicate here. Every stored kind replicates whole; what a home only observes in memory (a terminal launch's attention, occupancy and screen, an environment's runtime) is not stored, so another home's rows carry none of it. Nothing is read from another daemon on request.

Fenced blocks tagged `list <name>` below (routes, messages, column types, `where` operators) are checked against the code by a test.

## Routes

```list routes
/tables
/tables/{table}
/tables/{table}/rows
```

All are `GET`. The caller is a user (socket, bearer or session), another host of the fleet, or a crew. Anonymous callers get `401` and hook tokens `403`, code `unauthorized`.

A crew in a vessel reads every table, with the rows a user sees, other projects' included; it changes nothing (#4345). It is known by its vessel's socket and the claims it states, as for the verb routes: a caller in a vessel that names no crew there, or could be any of several, gets `403`. One function decides it (`reads_tables` in the daemon's `http/auth.rs`).

No caller is served the login of a URL: `https://user:token@host/path`, as a Git remote may be stored, reads `https://host/path` in a cell, in a document's text and in any text that quotes it. Conditions, sorts, cursors and distinct values read the same text, so none of them tells what was left out. A lone user goes too, as it may be a token, but not from an `ssh` URL.

- `/tables` lists the kinds, one entry each: `{"kinds":[{"kind","root","tables":[...],"subjects":[...],"facets":[...]}]}`. `tables` are every table of the kind, the names usable in the other two routes; `root` is the kind's root table, its resource table where it has one, else its engine root table. Engine kinds are listed only when the daemon has its store. `subjects` and `facets`, present only where a kind has some, name the tables a surface builds its tree and opens from ([Subjects, parents and facets](#subjects-parents-and-facets)). Beside `kinds`, `tables` has one entry per table, `{"name","title","description","kind","link","foreignKeys"}`: what a picker lists, and what it needs to find the tables that link to one. `title`, `description` and `foreignKeys` are the table's own ([Description](#description)); `link` is its path. The table `tables` serves the same entries as rows.
- `/tables/{table}` describes one table (below).
- `/tables/{table}/rows` streams row messages.

An agent session's [conversation](conversations.md) is a route of its own.

## Formats

A format comes from `?format=` or, when that is absent, from `Accept` (media ranges with `q` values; the first listed type below wins a tie, and an empty `Accept` selects the first).

| Route | `?format=` | `Accept` / response type |
|---|---|---|
| `/tables` | ignored; use `Accept` | `application/json`, `application/cbor` |
| `/tables/{table}` | `json`, `jsonl`, `cbor`, `markdown`, `mermaid`, `observed` | `application/json`, `application/cbor`, `text/markdown`, `text/vnd.mermaid` |
| `/tables/{table}/rows` | `json`, `jsonl`, `cbor` | `application/x-ndjson`, `application/json`, `application/jsonl`, `application/cbor-seq` |

- Rows are one message per line (JSON Lines; `\n`-terminated) or a CBOR sequence of independently encoded messages. `format=json` and `format=jsonl` both give `application/x-ndjson` on the rows route.
- In JSON, integers beyond ±2^53 are written as `{"u64":"…"}` or `{"i64":"…"}`. CBOR carries them natively.
- `?format=markdown` on a table describes its own columns. `mermaid` is the kind's declared state machine; `observed` is the transitions seen so far (`namespace` and `name` select the scope and a record). Both exist only for engine kinds; others answer `no_machine`.
- Responses carry `Cache-Control: no-store`.

## Errors

An error is an object `{"code","message"}`, JSON or CBOR to match the request.

| Status | Codes |
|---|---|
| 401, 403 | `unauthorized` |
| 404 | `not_found`, `no_machine` |
| 406 | `unsupported_format` |
| 500 | `table_source` |
| 400 | `invalid_filter`, `unsupported_filter`, `unknown_column`, `type_mismatch`, `unsupported_sort`, `invalid_sort`, `invalid_paging`, `invalid_count`, `unsupported_watch`, `unsupported_log_paging`, `invalid_request` |

Errors found while a stream is already open arrive as a `resync` message instead.

## Query parameters

Parameters apply to the rows route. Each is validated against the table's description before any row is read.

- `where=<condition>`, repeatable; every condition must hold. A condition is an expression in the condition language ([Conditions](#conditions)), URL-encoded, such as `where=inbox.under("project:flotilla/convoy:fix-3774")`.
- `scope=<condition>`, repeatable: conditions as `where`, which the rows must also match, but which name the set a `count`'s `total` counts and every field's distinct values are drawn from. A client puts the view's fixed bounds in `scope` and the user's filters in `where`.
- `bind.<variable>=<value>`: binds a variable that `where` and `scope` may read on the right of a comparison, for this read only. The one variable is `row.subject`, an `address`: the canonical ADR 0066 address of the row a subject picker was opened from, so a parameter's `pick_where` such as `convoy == row.subject` reads that row's children (`bind.row.subject=project%3Aflotilla%2Fconvoy%3Afix`). A condition naming `row.subject` without its binding is `invalid_filter`; a `bind.` name no table declares, or one given twice, is `invalid_request`; a value that is not canonical address text is `type_mismatch`. A watch binds as a read does.
- `values=a,b`, repeatable: filterable fields whose distinct values the read sends, one `values` message each. A field's values are counted over the rows matching every `scope` and every `where` except those that mention only that field, so a filtered column's own values stay listed. A clause mentioning the field and another field still applies. A field that cannot be filtered is refused as `where` refuses it. A client asks for every field it offers a checklist for when it opens a watch, and keeps the lists from the deltas.
- `sort=a,-b`: comma-separated column names, `-` for descending. Columns must be `sortable`. The table's key columns are appended in ascending order, so the order is total. Null sorts before every value ascending, and after every value descending.
- `columns=a,b`: the columns to return. Key columns and the [subject](#subject-and-address-cells) field are always included, and a `reference` column brings its `.kind` and `.home` companions.
- `limit`: rows per page; 200 when absent, otherwise 1 to 10000.
- `offset`: rows to skip (default 0).
- `cursor`: the `cursor` of the previous `rows` message when it was not null. It is opaque, and bound to the table, `namespace`, `sort`, the canonical text of `scope` and `where`, conjoined, and the `bind.` values of the query that produced it, so another spelling of the same conditions continues it; a cursor used with a different query, or one issued before conditions took this language, yields a `resync` message instead of rows. Paging is keyset: rows strictly after the cursor's sort values are returned, so inserts and deletes between pages do not shift it.
- `count=exact|estimate`: adds a `count` message, carrying the rows matching every condition and the `total` matching the `scope` alone.
- `namespace`: absent, a rows read filters by no namespace, so a resource kind's table lists, queries and watches every namespace; present, it reads that one. Engine kinds have no namespace: their tables read every home's rows whatever `namespace` says, and `where=resource.home == "<home>"` reads one home's.
- `watch` (bare, or `true`): keep the stream open and send changes.
- `query`: on a named query's tables only, the query to read, as the JSON of its framed-protocol query id (`{"convoys":{"scope":{"namespace":"flotilla","name":"demo"}}}`). It must be of the table's family. Absent, a table reads its family's fleet-wide query; `issue_row` tables need one, and answer `invalid_request` without it.

**Columns that were renamed or removed.** A column asked for, filtered, sorted or counted by a name it had before answers, under the name it was asked for by; one the table had and has no longer is left out, with any condition that names it, and the rest is served. Either way the `table` message's `schema` says so in `oldNames`, a list of `{"name", "now"}` with no `now` for a column that is gone. So a client that comes back to a daemon that was updated keeps its table. Old names are in no description or listing, and `flotilla fleet old-names` says who still needs them. A name the table never had is `unknown_column`.

A `.log` table is a kind's history, which can be long, so it is read a page at a time:

- It has two orders: `home, sequence`, a read's when it names no `sort`, and `sort=-at`, a watch's when it names none, which goes back from the newest entry: each home's entries from its last, the homes' merged by `at`. From the newest, only the kind's own entries are read; `home, sequence` passes over other kinds' entries to find them. Any other `sort`, and an `offset`, is `unsupported_log_paging`.
- `cursor` continues a page in either order. A `where` is checked entry by entry, so one that few entries match reads on until the page is full.
- `count` and `values` are accepted and not answered: counting a log would read all of it.
- A watch sends each entry written since as an `upsert`. The entries of a record that has been archived are not read, and a watch sends a `delete` for each as the record is archived. A home first followed during the watch brings a `resync`, with the rows again.

## Conditions

`where` speaks one condition language, a strict subset of [CEL](https://github.com/google/cel-spec) implemented by `rigging-condition`. Its grammar, canonical text, three-valued evaluation and SQL translation are defined there: see the crate's [README](https://github.com/flotilla-org/rigging/blob/main/crates/rigging-condition/README.md) and its conformance corpus, [`corpus/corpus.json`](https://github.com/flotilla-org/rigging/blob/main/crates/rigging-condition/corpus/corpus.json), which every implementation runs. The design is [the condition language note](research/2026-10-31-condition-expression-language.md).

```text
inbox.under("project:flotilla/convoy:fix-3774")
phase in ["Running", "Landing"] && !has(`closed-at`)
`admitted_seq` > 10 || state == "Settled"
"kind:bug" in metadata.labels
```

- **Fields** are the table's columns. A column's field path is its name: `metadata.name`, with a segment that is not an identifier backticked (`` `closed-at` ``). Where another filterable column's name is a dotted prefix of it, the whole name is one backticked segment: a reference's `` `reference.home` `` beside `reference`.
- **Literals** are typed by the column: strings are double-quoted (`"Landed"`, never a bare word), integers and floats are plain, booleans are `true`/`false`, and timestamps are `timestamp("2026-10-01T00:00:00Z")` with at most six fractional digits. An enum column takes one of its `constraints.enum` names; an address column takes canonical ADR 0066 address text.
- **A missing value** (a null cell) makes every comparison that reads it unknown, so `!=` does not keep it; test presence with `has(field)`. `&&`, `||` and `!` are three-valued, and a row is kept only when its condition is true.
- **`under`** holds when the address equals the literal or lies below it at a segment boundary: `…/convoy:demo2` is not under `…/convoy:demo`, and an encoded `/` (`repo:org%2Frepo`) is no boundary. On a stored address the store searches its interned strings by range.
- Any CEL spelling of a condition is accepted (whitespace, single quotes, comments); the canonical print is what a cursor binds. The former spelling, `.field op literal`, is refused.

Each field's `whereOperators` lists what its type allows; an empty array means the column cannot be filtered (`cbor`, `frozen` and `blob` columns).

```list where-operators
integer, number, string, datetime: == != < <= > >= in has
boolean: == != has
enum: == != in has
address: == != in under has
map: in
```

- `in` takes a non-empty list of up to 32 literals: `state in ["Pending", "Awaiting"]`. On a map it is `"key" in field`.
- A bare boolean field is a condition: `done`, `!done`.
- On resource kinds, `metadata.labels` is a map: `"k" in metadata.labels` tests a label's presence and `metadata.labels["k"] == "v"` its value; its `additionalProperties` carry the string operators. Label and indexed field equalities are read through the store's indexes, and the rest of the condition is evaluated over the rows the store returns.

Errors, for `scope` as for `where`: a condition that does not parse, exceeds a limit (32 terms in one `&&` or `||` run, 32 list elements, 12 nested parentheses or `!`, 4,096 bytes), or names a bare word where a literal belongs, is `invalid_filter`; a field the table does not have is `unknown_column`, and one it cannot filter is `unsupported_filter`; a literal of the wrong type, an enum name outside the set, a non-canonical address, or ordering (`<`, `>`, …) on a boolean, enum or address is `type_mismatch`.

## Messages

```list messages
table
rows
synced
upsert
delete
progress
resync
count
values
```

Every message is an object with a `type` field holding one of the names above. `sequence` is the source position the message describes.

| `type` | Other fields | Meaning |
|---|---|---|
| `table` | `table`, `schema`, `incarnation`, `sequence` | The description (below), limited to the requested `columns`. |
| `count` | `count`, `total`, `estimate`, `sequence` | Only when `count` was requested. `count` rows match every `scope` and `where`; `total` match the `scope` alone (every row when there is none). A watch sends it again when either changes. |
| `values` | `field`, `values`, `more`, `sequence`, `whole` | One per `values` field. `values` lists `{"value","count"}`: a distinct value of the field, `null` for an absent one (apart from `""`), and the rows holding it, the 100 most frequent, ties in value order, most frequent first. `more` is true when the field has more distinct values. A watch sends only the changed entries, when any changes: a value's new count, a value entering the 100 with its count, and a value gone or leaving the 100 with count 0. `whole` is true (and absent otherwise) when the list takes the place of the one a client that came back holds. |
| `rows` | `rows`, `sequence`, `partial`, `cursor` | A batch of rows keyed by column name. `partial` is true when this response is not the whole table: more rows follow, or the request gave `offset` or `cursor`. A client pages on `cursor`, not `partial`: a non-null `cursor` on the last batch of a page means more pages, and null means there are none. |
| `synced` | `sequence`, `position` | The snapshot is complete, or, for a client that came back, everything since it left has been told. |
| `upsert` | `key`, `row`, `sequence` | A row appeared or changed. `key` is the values of the primary key columns. |
| `delete` | `key`, `sequence` | A row disappeared. |
| `progress` | `sequence`, `position` | Everything up to `sequence` has been told; sent at least every 15 seconds on a watch. |
| `resync` | `reason` | Discard what you hold. Sent for a bad cursor (followed by a fresh page), a changed `incarnation` or a watch whose changes can no longer be told one by one (followed by a fresh snapshot), or a source failure. |

Order: `[resync]` (bad cursor only), `table`, `[count]`, `[values]`…, one or more `rows`, `synced`. With `watch`, afterwards any number of `upsert`, `delete`, `count`, `values` and `progress` messages; a change that alters no projected row produces `progress` (what an engine table's watch tells is under [What a watch tells](#what-a-watch-tells)), except that a watch of a resource table sends each record written since as an `upsert`, whether or not a served column changed, or as a `delete` if it is gone or outside the filter. After a `resync` for a changed `incarnation`, a fresh `table`, `rows`, `synced` sequence follows. So it does where the log cannot say what an engine table's watch missed (below). A watch may send a `delete` for a key its client never had. After a source failure the server retries, up to three times, and then ends the stream.

### What a watch tells

A watch of an engine table says when a row that matches the filter changes in a column it was asked for, or starts or stops matching. A client may be told of a row more than once, or of one whose cells are as they were; it is never left without a change. A row that changed and changed back is told.

What changed is read from the fields each log entry sets: a column is told when an entry set the field it is read from, a joined column when an entry set the joined field of the record it is read from, or moved the reference that names it, and a computed one when an entry set any field it reads.

**Coming back.** `synced` and `progress` on a watch of an engine or resource table carry a `position`, which only the server reads: how far into each home's log everything has been told. A client keeps the last one and gives it in its `cursor` when it subscribes again. It is then sent `count` and `values` in full where it asks for them, an `upsert` or `delete` for each row that changed since, and `synced`; the rows it holds stay good. The position outlives a restart of the daemon, and names the filter and columns it was given for. Older clients send no `position`, and resume only where the `sequence` has not moved; older servers send none.

A client is sent the whole table again (`resync`, then `table`, `rows`, `synced`) when its position is of another subscription or store, or where the log cannot say which rows went:

- a home's log was copied whole past the position;
- a record archived since had rows in a table within a record, or in a log, that nothing now names.

A record of the table's own kind archived since is told as a `delete`.

## Description

`/tables/{table}` returns the same document as the `schema` of the `table` message, a Frictionless-style table schema:

```json
{
  "title": "…", "description": "…",
  "fields": [ { "name": "…", "type": "…", "constraints": {"required": true}, … } ],
  "primaryKey": ["…"],
  "foreignKeys": [ { "fields": ["…"], "reference": {"resource": "…", "fields": ["…"]}, "relation": "parent" } ],
  "subject": {"kind": "convoy", "field": "address"},
  "facets": [ {"recipe": "command", "label": "Attach", "argv": ["flotilla", "attach", "{address}"]} ]
}
```

It is built from `TableSet` (one kind's tables) and `Table`/`ColumnDef` in `crates/flotilla-schema/src/descriptor.rs`. Key columns come first in `fields`, in `primaryKey` order.

`title` is what the table is called and `description`, in a line, what it holds, both for a person choosing one. A main table declares them beside its definition (`Described::Titled`); one that does not is titled by its name's words and has no `description`. A child table is called after its parent and a log after its kind, unless they declare their own.

Each field has:

- `name`: dotted for nested values, for example `metadata.name`.
- `type`: the wire type, from the column type (below).
- `constraints`: the Frictionless constraints below.
- `format`: `binary` for `blob` columns (base64 strings in rows).
- every `properties` entry of the column, merged into the field.

### Subject and address cells

`subject`, when present, says what each row is about: `kind` is the ADR 0066 address kind of the row's subject, and `field` names the field holding its canonical address. A client opens a row (Enter) by opening that address. A table whose rows are subjects of mixed kinds names no `kind`: each row's kind is the kind of its address's last segment (binnacle#422). A table whose rows are no subjects has no `subject`.

Tables about the same thing share its address as their subject key. Each such table declares a `subject` whose field holds that thing's canonical address, never a table's own encoding of it. A client then joins rows from several tables into one entity by that field alone.

- A stored table's subject is registered by the crate owning its kind, through the same `VerbRegistry` as its verbs (`flotilla_verbs::SubjectTable`): the kind, the table serving it, and how a row finds its canonical address, the one the kind's lookup selects. The table carries that address in a derived `address` field. The daemon names no kind.
- `convoys` rows are convoys (registered by `flotilla-store`): a live standing convoy's address names its role, `project:<project>/convoy:<role>`, and any other convoy's names its record, `project:<project>/convoy:<record name>`, in the project the launch was admitted to. This is the address `ConvoyName` selects by, so each row's address names that row's convoy wherever a convoy address is taken.
- An engine table's subject is registered the same way. Its `address` is derived as rows are read, so a `where` reading it is evaluated after the store's read. A subject's row is read at the daemon's own home, by the record name its address names (`flotilla_address::record_name`), and is that subject's only when the row's own address is the one given.
- `agent_session` rows are sessions (registered by `flotilla-engine-messages`), addressed `host:<convoy home>/convoy:<convoy>/role:<role>/session:<name>`. One flotilla did not start has no convoy or role and is addressed `host:<home>/session:<name>` ([who is calling](mcp.md#who-is-calling)). A session an earlier build created names no convoy and has no address. Messages to its crew member are sent to another address, the column with the role `inbox` (`project:<project>/convoy:<convoy>/role:<role>`): the `to` of its rows in [the inbox](#the-inbox); that column is empty for a session flotilla did not start, whose own address is its inbox.
- `convoy_subjects` rows are a convoy's issues and change requests, those it was started on and those linked to it later, declared by the convoy machine (`Machine::SUBJECT_CHILDREN`) with no `kind`: the field is the link's `subject` address, such as `forge:github/repo:org%2Frepo/cr:5` or `…/issue:7`. A subject linked to two convoys is two rows with the same subject, one under each convoy; a client unions their parents. An unlinked link is history, not a subject, and is not served (`Described::Withdrawn`). The issues a convoy was started on, and a change request it was started to continue or adopt, are rows worked out as the table is read from the convoy's frozen admission document, and stored nowhere else (`Described::Started`): their `source` is `Started`, which no link has (`Operator`, `Claim`, `Relay` or `Branch`), and their `pos` counts down from -1, where a link's counts up from 0. A subject that is both is the `Started` row alone, whether its link is kept or unlinked. A subject off GitHub whose tracker no Forge is declared for has no address, and no row until one is; a watch of the table is sent its rows again when a Forge changes. A row's caption is the computed `reference`, the subject as its forge writes it (`Part::Reference`): `org/repo!5` for a change request, `org/repo#7` for an issue. No `address` is derived, and no attach facet is described.
- `change_request` and `issue` rows are a forge's change requests and issues, each named by its address, `forge:<id>/repo:<owner>%2F<repo>/cr:<n>` or `…/issue:<n>`. Their kinds declare it (`#[store(named_by_address = ChangeRequest)]`), so their tables need no registration: the store reads the record's name as the `address` field and declares it the subject. A `where` on that `address` reads the record name's index, `==` and `in` as a lookup and `under` as one range of it, so `under` a repository does not reach a sibling whose name it prefixes. Their rows and `convoy_subjects` rows with the same address are one entity. A `change_request` row's `web_url` is derived on read, never observed (#4707): the `forge` its address names, joined to that Forge record (`forge_kind`, `forge_root` from `https_url`), then `<forge_root>/<scope>/pull/<number>` for a GitHub forge and `…/pulls/<number>` for a Forgejo one. It is absent when no Forge of that id is declared, public GitHub's `github` included. Its marks are `Part::TrimEnd` (the root without a trailing `/`) and `Part::Case` (the kind's path), given to the plain kind by `KindRegistry::describe`.
- A kind whose records retire declares its retired state on its root table (`Described::Retired`): Convoy and AgentSession. A read serves none of a retired record's rows, neither its root row nor its rows in the kind's other tables (`convoy_subjects`, `convoy_seats`, …), and a watch removes them as the record retires. Retirement deletes nothing: a subject's row, read by its address, and `flotilla convoy explain` still read a retired record, and the kind's log keeps its entries.
- A described table declares its subject with `Layout::subject`, naming one of its address fields, `Layout::named_by_address`, or `Table::declare_subject` with no kind.
- The subject field is always returned, as key columns are, whatever `columns` asks for.

Every field of type `address` can be opened: a client opens the cell's address, by the handler it has for the address's kind, so a message row's `sender` and `inbox` open those roles. An agent session's address is `…/role:<role>/session:<id>`; a terminal client opens it by attaching.

### Field types

```list field-types
integer
number
boolean
string
datetime
object
address
```

All but `address` are Frictionless types. `address` is a flotilla extension: the column holds canonical ADR 0066 addresses (`crates/flotilla-address`, over the shared format in `rigging/crates/rigging-address`), as text. Address columns are the `interned` columns whose values are addresses; a condition shares their storage but is a `string`.

### Constraints

```list constraints
required
enum
```

- `required`: false when the column is nullable.
- `enum`: on an enum (`code`) column, the closed set of values a cell may hold: the readable names (`Pending`, `Landed`), in code order. A null cell is allowed only when `required` is false. Rows never carry the short codes that storage and SQL use (ADR 0047: the spelling is wire only).

### Column types

```list column-types
integer
number
bool
text
blob
timestamp
code
interned
ref
frozen
cbor
```

| `ColumnType` | Field `type` | Cell in a row |
|---|---|---|
| `integer` | `integer` | number |
| `number` | `number` | number |
| `bool` | `boolean` | boolean |
| `text` | `string` | string |
| `blob` | `string`, `format: binary` | base64 string |
| `timestamp` | `datetime` | RFC 3339 string |
| `code` | `string` plus `constraints.enum` | one of the enum's names |
| `interned` | `string`, or `address` for an address | string |
| `ref` | `string` | string, a resource name |
| `frozen` | `object` | decoded value |
| `cbor` | `object` | decoded value |

Cells are absent-as-`null` for nullable columns.

### References and keys

A column with a `reference` produces a `foreignKeys` entry naming the target table. The table lists extra text columns for the target's natural key: `<column>.home`, and `<column>.kind` when the target is any resource (`resource_identity`). Cells never carry store-local ids. Tables of engine kinds are keyed by `resource.home` and `resource.name` ahead of their own key, so each home's rows keep their own keys. A column that holds another record's key as plain text is declared a link (`Described::Link`): a vessel's `host` is the `resource.name` of a `host`. Only a column whose every value is one is declared: an address, whose kind says what it names, is opened instead, and a value that may be a name or something else is not. A `foreignKeys` entry with no `relation` says only that the row names the other; `parent` and `facet-of` say how a surface builds its tree. An engine table's `sequence` is the sum of every home's last sequence this daemon holds.

### Properties in use

```text
roles
title
sortable
whereOperators
categories
```

- `roles`: an array of strings. In use: `key` (part of the primary key), `ref` (identifies a resource), `state` (a state label), `since` (when a state was entered), `sequence` (log position), `time` (an event time), `past` (a `time` that has come when the row is served, which a surface never shows as ahead of its own clock), `transition-from` and `transition-to` (the states an event moved between); `identity` (an id or a version only programs read, which no surface shows a person unasked: a home, a launch's shared name, a Repository key), `path` (a file path); `caption` and `badge`, a card's ([Subjects, parents and facets](#subjects-parents-and-facets)).
- `title`: what the column is headed. A `Described::Heading` mark, or `#[shape(title = "..")]` on a described row's field, gives it; otherwise it is made from the field's name.
- `categories`: a field whose values are a closed set and have levels, each as `{"value": "NeedsInput", "label": "Needs input", "level": "warn"}`. `level` is `ok`, `warn`, `critical` or `neutral` (over, or not begun), and is absent for an ordinary value. The crate that owns the state gives it beside the state's declaration, as `#[store(level = "warn")]` on the variant (`#[shape(level = "warn")]` where the enum is only described). A surface draws it by its own theme and maps no state to a colour.
- `sortable`: whether `sort` accepts the column.
- `whereOperators`: the operators `where` accepts on the column, by its type ([Conditions](#conditions)); an empty array means it cannot be filtered.

## Subjects, parents and facets

A surface builds its tree, cards and opens from the descriptions alone, in binnacle-described's vocabulary (#4438). An engine kind declares what its root table means in `Machine::DESCRIBED` (`flotilla_schema::Described`); a resource kind's subject registration (`flotilla_verbs::SubjectTable`) declares it for its resource table, and each column a mark names is read from the resource document at its dotted path. Storage reads none of it.

- **Subjects** are the tables whose description names a `subject`: `projects`, `convoys`, `vessels`, `convoy_subjects`, `change_request`, `issue`, `agent_session`, `session_logs` and `inbox`. The listing leaves `inbox` out of `subjects`, as it can't be read whole ([The inbox](#the-inbox)). Rows with the same subject, from one table or several, are one entity, and its parents are the union of theirs. A project's address is `project:<name>`. A project's command facet `flotilla view {address}` opens its view in a terminal. A convoy describes no way to open of its own: its agents are the `agent_session` rows whose parent key names it, and a client opens each through that session's own facets, exactly as it opens the session directly; a project's agents are its convoys'. An agent session's command facet `flotilla attach {address}` opens its terminal, the presentation its terminal launch's `Terminal` facet also opens; `flotilla attach` takes a session address, attaching the terminal launch declaring that session at the address's home while that launch runs. The facet is reachable exactly then (`attachable`, from the launch's Cleat session name `identity`, which the read joins from the `terminal_session` record named and homed as the session, as `terminal`). Otherwise `unattachable` gives the reason: why the launch failed (`terminal_ended`, its `ending_reason`), that its terminal is not running, or, for a session with no terminal launch, such as a feeder's, that it has none. A feeder's session opens instead by its `process` row's `Conversation` facet.
- **Parents.** A foreign key with `relation: parent` names the row's parent on the table serving the parent's subject: an agent session's `convoy` reaches the `convoys` row whose `metadata.name` is the launch, a convoy's `spec.project_ref` reaches the `projects` row whose `metadata.name` is that project, and a `convoy_subjects` row's `resource.name` reaches its convoy's `convoys` row. A project is a root. Nothing links back; a surface finds children by their keys. A session's `vessel` is a plain key, for routing and badges. A key may be a field the read joins rather than a stored column: a terminal launch's `convoy` is its holder vessel's (`holder` `vessel:<name>` → the `vessel` record of that name → its `convoy`), so a tool's launch, which no AgentSession has, reaches its convoy's `convoys` row. A launch in no vessel has none. The join is a `Described::Joined` mark with `on`: the record of `table` named by the row's earlier field `on`, this home's when it holds one, else the one other home's, and absent when several others do; a reference column reads as the name of the record it references, and an enum column as its readable name.
- **About.** `about` lists what else each row is about, each a `kind` and the `field` holding its canonical address (`flotilla_schema::Described::About`). A surface offers that kind's verbs on the row beside its own subject's, and runs them on that address; it leaves their `when` to the daemon, which answers `not_applicable`, since the row need not hold the fields they read. `fills` gives those verbs parameters from the row: `{"role": {"field": "subject", "segment": "role"}}` gives `role` the name of the `role` segment of the address in `subject`, where that lies within the address the row is about. A surface does not ask for a parameter the row gives, nor offer a verb that requires one the row lacks.
- **Who a verb is for.** In the `verbs` table, `crew_only` marks a verb that acts as the crew calling it, such as a promise or a handoff, or as the agent session calling it (`own_session`: `session.wait`), which the daemon refuses anyone else; a surface offers it to no person. `outside` names the verb a session flotilla did not start runs instead, as `session.wait` for `convoy.wait`; it is refused the one that says so. `unlisted` marks one that a surface leaves out of what it offers a person, who has another way to the same end, as `convoy.resume` is to `message.send`; the daemon still runs it for whoever calls it. `order` places a verb after those of a lower number in what a surface lists, 0 unless given and by name where equal: ending a convoy is 1 and abandoning it 2, so the milder comes first. `person_when` holds conditions, written as `when`'s, of the rows a person runs the verb on: the message verbs take a message from the inbox it is in, so a person has them on their own messages (`.to_person == true`) and not on an agent's, and has `message.answer` only where someone reads the answer (`.answerable == true`). A convoy's verbs use it for a phase in which they would be refused with a reason worth reading, such as how the convoy ended: the daemon still answers a caller who runs one with that reason, where `when` would answer only `not_applicable`. A row that lacks the column still offers the verb. Neither authorises anything: the daemon checks the caller.
- **Facets** are ways to open a row, described where their facts live: a `recipe`, a `label`, and an `endpoint` map from recipe field to table field, or a command `argv` of templates (`{field}`, `{address}`). A row's facet opens the row its `facet-of` key names, else its own subject. A terminal launch's `agent_session`, set for an agent's launch only, makes its `cleat-session` (`session` = `identity`, `host` = `resource.home`, `runtime_root`, `daemon`, and its Tender publication's `scope`, `name` and `label`: a vessel's `vessel/<vessel>` and `cleat/<daemon>`, or for a session in no vessel only the name `cleat/<home>/<daemon>`) open its agent session; it is reachable while `state` is `Realised`, and an ended one gives its `ending` as the reason. A command facet is reachable the same way when it names a `state`, `reachable` values and a `reason` (`flotilla_schema::Reach`), and always otherwise. A feeder's `process` row opens its session's conversation (`agent-session`) while it runs and its thread is observed; its reason is its `ending` once it has ended, else that no thread is observed yet, and none once one is.
- **Cards** show `caption`, `state`, `since` and the `badge` fields of the row and of the rows its keys name. A host's caption is its `display_name`. A project's caption is its `spec.display_name`, a convoy's its `spec.title`, else its `spec.role` (a card takes the first caption with a value), a convoy subject's its `reference` and a session's its `role`; a convoy row holds no time its phase was entered, so it has no `since`. Badges are a session's `activity`, a convoy subject's `source`, a launch's `source_adapter` and `source_model`, an environment's `provider`, a vessel's `host` and `class`. An engine kind's root table that declares no caption and is no subject's takes `resource.name`.

## Which tables exist

`GET /tables` is the authority. The tables are:

- Resource kinds a subject registration reads (`projects`): one table each, named by the kind's plural, with the shared columns `metadata.*`, `status.phase`, `status.conditions`, `spec` and `status`, `address`, and the columns the registration's marks name. Every other kind is read as its engine tables alone. A row is keyed by its name, so where homes hold records of one name the table shows one: this home's where it holds one, else the copy of the least origin. A record homed elsewhere names its home's root in `metadata.annotations["flotilla.work/origin-root"]`.
- Named queries: a root table per query family (`convoy_row`, `independent_row`, `issue_row`, `checkout_row`, `awareness_node`, `project_repositories_row`) and a child table per nested list, described by the row type. A child row carries its parent's key ahead of its own (`pos` for a list, `key` for a map). The listing entry names the family in `query`. The rows are the aggregator's result set, the same content the framed protocol's `SubscribeQueries` delivers, and `sequence` is the result set's sequence. A result set's sequence restarts with the daemon, and an issues query's also restarts each time it is materialised again: when its last subscriber has left and another subscribes. `awareness_node` sequences follow the ready-issue materialisations they read. So `incarnation` names the daemon run and, for `issue_row` and `awareness_node` tables, those materialisations. Listed only when the daemon serves them. An `issue_row`'s `web_url` is the issue's page under the forge root (`https_url`) of the Forge declared at its source, and is absent when no Forge is declared there; a forge's own report of the URL is not read (#4707).
- Tables a host serves from its memory, neither stored nor replicated, empty again when its daemon restarts; `incarnation` names the daemon run. `session_logs` has one row per stream the host ships ([Session logs](configuration.md#session-logs)): keyed by the agent session's `address` (so it joins that session's `agent_session` rows) and the `store`, with `harness`, `thread`, the store's newest `generation` and its last chunk's `seq`, `bytes` (where in the transcript that chunk ends), `flushed_at`, `error` (absent when none) and `closed`. A stream that did not open is a row with its `error`. A row leaves once the stream's shipping ends, or, where it did not open, once its session does. `unadopted_environment` has one row per running cloud environment the host has not taken back since its daemon started, keyed by its name, `environment`, with the `reason`: why its last adoption failed, or that none has finished yet. `flotilla attach` shows it while such an environment's session waits to open.
- `convoys`: each launch at every home that has not retired, read from the engine's records as `vessels` is, below. Keyed by the launch's `metadata.name`, with its `address`, project (`spec.project_ref`), role, title, workflow, `spec.ref` and `spec.issues` (each `{service, scope, id}`), the judged `status.phase` and the `status.message` that explains it, how it ended (`status.disposition`, `status.finished_at`), its `home`, the `host` its placement chose, whether a crew member of it has stopped and waits for a ruling (`crew.stalled`; a stall that no agent declared is noted at the convoy's home only, so elsewhere the row can miss one), how many of its promises are neither kept nor retracted (`promises.open`), both worked out as it is read, its workflow's first seat (`entry.vessel`, `entry.role`, and `entry.due` until an agent there has finished), the number of its `launch`, and for a standing convoy: whether its crew has `standing.started`, the `standing.changes` git has declared since, its `standing.failures` in a row, whether it is `standing.held` after them, and `standing.next_start`, when a failed one is tried next. How it stands is worked out as it is read too: `readiness`, that of its least ready vessel while it runs; `vessels.progress`, how many of its vessels have done their work (`1/2`); `change_requests`, those it is linked to (`!6081`, with the repository where they are in several); and `attention`, `needs you` while it waits for a person, with `attention.reason` saying why. The attentions flotilla sends only as messages, such as a teardown that keeps failing, are in [the inbox](#the-inbox) alone. One whose crew has not started has no workflow (`spec.workflow_ref` is null) and its `status.message` is `not started`. A launch whose records cannot be read is a row with `unreadable` saying why and no phase. Where homes hold launches of one name the table shows one, as `vessels` does. A row read by its address (`where=address == "…"`, not watched) also finds a retired launch. What each vessel, seat and promise of a convoy holds is in `flotilla convoy <name> explain`; the launches themselves, retired ones included, are the engine's `convoy` table.
- `vessels`: each work's newest vessel launch at every home until it is released, read from the engine's records as it is asked for, so nothing is kept and it is as current as they are. Keyed by the vessel's `metadata.name`, with its `address`, its convoy (`convoy`, `spec.convoy_ref`, and the role a person calls it by, `convoy_name`), its work (`spec.vessel_name`), the judged `status.phase`, the `message` saying what it waits for or why it ended, its `home`, the `host` it is placed on and what that host is called (`host_name`), its `environment`, whether it is `suspended` and when its launch was requested. Where homes hold vessels of one name the table shows one: this home's where it holds one, else another's. A change to any record a vessel is read from moves its `sequence`. The launches themselves, ended ones included, are the engine's `vessel` table, and a terminal session is read as the engine's `terminal_session` table alone.
- `crew`: each crew member of the open convoys at every home, read as `vessels` is, so nothing is kept. Keyed by its inbox (`address`, the `to` of [the inbox](#the-inbox)'s rows and `agent_session`'s `inbox`), with its `convoy`, its `role`, its work's `phase` and `message_verb`: the verb that sends it a message, empty while it can take none, by the rule that refuses one. A surface finds that column by its role `message`, and runs the verb on what the row is [about](#subjects-parents-and-facets) with what it gives. It names no subject, so a surface that reads the subject tables whole does not read it. An ended convoy's crew has no rows.
- `inbox`: every message the host holds, kept up by change and read by its indexes ([The inbox](#the-inbox)).
- `fleet_people` and `fleet_devices`: the people in the fleet's Muster roster and their devices, as this host holds them ([People in Muster](configuration.md#people-in-muster)); empty until the charter names a roster.
- `tables`: the `tables` entries of `GET /tables` as rows, keyed by `name`, with itself among them. It is fixed once the daemon has started.
- `unreadable`: every stored record this host holds, of any kind and home, that its build cannot decode: its `resource.home`, `resource.name` and `kind`, the stored `column` and `value` that do not decode where one is why, the `reason`, and `created_at`. A record's own kind's table omits it, and the logs name it once. It is kept as stored, and leaves this table when an entry its build can read rewrites or deletes it, or when a build that reads it starts. Until then a reader that needs it, or that decides on what is absent, is refused with its name.
- Engine kinds: a root table per kind, a table per nested collection, and `<root>.log`, the kind's event log projection with the columns `home`, `sequence`, `name`, `cause`, `edge`, `from`, `to`, `at`. `cause` (`Create`, `Edit`, `Edge`, `Delete`, `Expunge`), `edge` (the kind's edge names) and `from` and `to` (its state's labels) are enum columns.

The columns are not listed here; `?format=markdown` on a table describes its own.

## The inbox

`inbox` has a row per message, in this home's store or another's, and says whether it still waits on its receiver. A participant is a parameter: `from` and `to` name a person by their name and any other party by its role's address, so one table is a person's inbox, an agent's, and what two of them said to each other. The root document (`GET /`) names the person the caller acts as, `person`.

| View | `where` |
|---|---|
| A person's or an agent's inbox | `to == "operator"`, `to == "project:flotilla/convoy:fix/role:coder"` |
| What waits on them | `to == "operator" && state == "waiting"` |
| An exchange between two | `from == "a" && to == "b" \|\| from == "b" && to == "a"` |
| Everything about a convoy or a crew | `convoy == "project:flotilla/convoy:fix"`, `subject == "…/role:coder"` |

`state` is one of:

- `waiting`: open. A message that expects a reply waits until it is answered, withdrawn or superseded, whoever has received it.
- `set aside`: a person acknowledged a message that expects nothing, and the stall it tells of still holds, as the convoy's home reads it now. Where the convoy is homed elsewhere its stalls are not read, so an acknowledged stop is `over`.
- `over`: every other message.

`kind` is `question` (expects a reply), `stopped` (a crew's or convoy's stall), `approval` (waits for a condition a person meets), `fault` (something flotilla could not do, such as deliver a message) or `message`. `expects` says what settles it, `waits_on` who it waits on while it does, `ended` why it waits no more (`answered`, `acknowledged`, `received`, `replaced` by a newer message, `withdrawn` or `undelivered`), and `in_reply_to` the message it answers. `body` is Markdown. `title` is the line to list it by: what is asked, or why the crew stopped, in its own words where it left any. For an undelivered message it says to whom and what the message was. What flotilla writes to a person opens with a line saying what happened and to which crew, by what people call its convoy (its title, else the role it was started as), and the reason follows it: `body` has both, its `title` is that line, a colon and the reason's first line, and a stop's `title` is the reason alone. Who escalated a stop, and why it came to a person, are only in `body`. `place` is what people call the convoy it is about, or the name of what else it is. `to_person` says whether it is in a person's inbox, so that a person can take it. `answerable` says whether someone reads an answer to it: its sender, where that is a person, a crew or a session, or the crew a `stopped` row is about; the fleet's own roles read none, and nothing reads one to a message that was withdrawn. `relaunches` names the standing role that `message.relaunch` relaunches, such as `the porthole governor`, on a message that the role runs with old settings, and is empty on any other. Their roles say which is which to a surface that lays rows out by role: `caption`, `body`, `place`, `time` (as every time is) with `past`, and `links` for `evidence`, whose addresses are what to look at, the best first. A `stopped` row's `evidence` lists `{rel, address}` links: its crew's `session`, its `convoy`, and each `subject` the convoy works on.

The row's own subject is the message, so `message.acknowledge`, `message.answer` and `message.relaunch` apply to it. `message.relaunch` does what `flotilla convoy roll` does, for a person; the message is withdrawn once the role runs with its new settings, and acknowledging it leaves the role as it is. A confirmation may name columns of this table, as a verb's own subject table does not hold them all. It is also [about](#subjects-parents-and-facets) the convoy in `convoy`, whose verbs a client offers on it too: `convoy.resolve_stall`, its `role` given by `subject`, where that is a crew member, and `convoy.settle_promise`.

Without a `sort` the rows come waiting first, then set aside, then over, each newest first. A read must be keyed: its `where` and `scope` must fix one of `address`, `in_reply_to`, `subject`, `convoy`, `to` or `from`, unless it is in the table's own order with no other condition than `state`. Any other read is refused with `unsupported_filter`. With `count=exact` a watch streams the count as it changes, such as how many wait on a person.

## Reading a table from the CLI

`flotilla table <name>` renders a table through [binnacle](https://github.com/flotilla-org/binnacle), reading `/tables/<name>/rows?watch&namespace=flotilla` over the socket of [the daemon the command names](configuration.md#the-daemon-a-client-uses); `--namespace` (default `flotilla`) reads another. `flotilla table` with no name lists the tables.

The rendering is the `flotilla-table` sibling binary (#4249), which ships beside `flotilla`; the core CLI has no renderer. `flotilla table` reaches the daemon first, saying what to do when it cannot, then runs `flotilla-table` from its own directory (never `PATH`), passing its arguments through after the daemon it resolved (`--socket` or `--daemon`) and `--json`. It execs it on Unix and waits for it elsewhere, and sets `FLOTILLA_PARENT_BUILD`, so a `flotilla-table` of another build refuses to run. `flotilla table --help` shows `flotilla-table`'s flags.

- Piped, or with `--no-interactive`, it prints aligned text (`--format aligned`, the default), `tsv`, `json` or `jsonl`; `--json` asks for `json`.
- In a terminal it opens binnacle's grid inline below the prompt, live: sort, filter, find and column choice are binnacle's. `q` or Esc leaves; Enter leaves and prints the chosen row's key. The rows shown stay in the scrollback.
- Columns open as wide as their header and the values in view, a state is drawn at the level its description gives it ([Properties in use](#properties-in-use)), and a path is cut in its middle, your home directory as `~`. An empty cell is blank. `--theme` picks the theme (`catppuccin-mocha`, the default, `classic` or `mono`); without it `NO_COLOR` gives `mono`, which has no colour. `COLORTERM` (`truecolor` or `24bit`) says that the terminal shows full colour; otherwise 16 colours are used.
- `--columns`, `--sort`, `--where`, `--wide` and `--view` adjust the view (binnacle's `FlagArgs`). `--where` filters the rows already read, not the server's read.

A table's built-in view is a binnacle Layout document (`version: 2`) under the presenting crate's `views/`, named `<table>.<name>.json` (`crates/flotilla-table/views/convoys.default.json`); `log.default.json` presents every `.log` table, newest entry first. `flotilla-table`'s build script bakes these files into the binary (a malformed one fails the build), and a table without one shows binnacle's default view: its caption and state columns first, and its nested columns, its addresses and, where a caption names the row, its key hidden. Under either, the columns with role `identity` are hidden, so a view file does not list them; prefer fixing a description to patching over it in a view, since every surface reads the description. `tsv`, `json` and `jsonl` leave out only the nested columns, whatever a view hides from a person.

## WebSocket

`GET /v1/surface` upgrades to a WebSocket on every listener. It carries the messages above, in the same order and with the same fields, for any number of subscriptions on one ordered channel, so a change never overtakes the snapshot it applies to. Users and other hosts are admitted; anonymous callers get `401`, environment and hook tokens `403`, before the upgrade. A crew is refused here, where commands and waits are followed too, and watches a table with `rows?watch`.

The client offers a subprotocol: `flotilla.surface.v1+cbor` (binary frames, chosen when both are offered) or `flotilla.surface.v1+json` (text frames, for debugging). A client offering neither gets `406` `unsupported_format` and no upgrade. One message travels per frame, a map with a `type` field: decoded as a request body is: CBOR through the profile's safe reader, which refuses duplicate keys, tags and trailing bytes, or JSON, which writes integers beyond ±2^53 as `{"u64":"…"}` or `{"i64":"…"}`. A client frame is at most 64 KiB; the reader refuses a larger one before reading it and closes the connection with code 1009. Readers ignore unknown keys. A frame that does not decode gets an `error`, and so does an unknown `type`, naming it; the connection stays open.

```list surface-messages
hello
subscribe
unsubscribe
cancel
fetch_more
wait_subscribe
command
ended
error
command_step
command_outcome
wait_fired
```

| `type` | From | Fields |
|---|---|---|
| `hello` | server, first frame | `build`, `versions` (each interface's `oldest` and `current`), `incarnation` (this daemon run) |
| `subscribe` | client | `id`, `table` or `query` (or both, to pick a named query's child table), the row parameters `scope`, `where`, `sort`, `columns` and `values` (each a list), `bind` (a map from each variable to its value, as `bind.<variable>` gives it), `namespace`, `count`, and `cursor` `{incarnation, sequence, position}` to resume (`position` as last given, if any) |
| `unsubscribe` | client | `id` of the subscribe |
| `cancel` | client | `id` of any open request |
| `fetch_more` | client | `id`, `query`: extend a demand-backed query this connection subscribes to; the rows arrive on its subscriptions |
| `wait_subscribe` | client | `id`, `subscription` (namespace, leaves, freshness demand, as the framed `SubscribeWait`) |
| `command` | client | `id`, `command`: the id `POST /v1/commands` returned |
| `ended` | server | `id` of a subscribe whose watch ended for good, after its last message; subscribe again |
| `error` | server | `code`, `message`, and `id` when it answers a request |
| `command_step` | server | `id`, `step`: one element of the record's `steps` |
| `command_outcome` | server | `id`, `state`, `outcome`, `progress_truncated`, `observation_error`, as the record has them once it finishes |
| `wait_fired` | server | `id`, `subscription_id`, `leaf`, `value` |

Every message about a subscription is a message above plus the subscription's `id`. A subscription is a watch of its whole table (up to 10,000 rows in the snapshot), with `progress` at least every 15 seconds. A subscription's `incarnation` names its source's lifetime (the store's generation, the daemon run, or a named query's materialisations, above) and its parameters (`table`, `query`, `namespace`, `scope` and `where`, `bind`, `sort`, `columns`). A `cursor` with a `position` resumes from it ([What a watch tells](#what-a-watch-tells)). One without resumes with `synced` alone (after `count` and `values`, in full, when requested) if its `incarnation` and `sequence` are those of the current snapshot. Any other cursor gets `resync`, then `table`, `rows`, `synced`. That includes a cursor from another lifetime whose sequence looks current, and one from a subscription with other parameters.

`unsubscribe` and `cancel` end a request; nothing more is sent for it, and an id that names no open request gets `error` `not_found`. An id may be reused once its request has ended; while it is open, reuse gets `duplicate_id`. A connection holds at most 256 open requests; one more gets `too_many_requests`. Wait subscriptions and the named queries a connection reads are its own: a wait's request ends after its one `wait_fired`, a wait ends with its request, and all of them end when the connection closes. A wait whose fires may have been missed ends with `error` `wait_lagged`; subscribe again. A subscription whose source fails for good gets a `resync` saying why, then `ended`; its rows no longer follow the table until the client subscribes again. A wait whose leaves cannot be read ends with `error` `wait`, whose message says why. Commands are started over `/v1/commands`; `command` follows one under the same owner rule as `GET /v1/commands/{id}`.

The server pings every 20 seconds and closes a connection silent for 60. At each ping it also closes a connection whose browser session has ended or expired (code 1008), so a revoked session stays connected for at most 20 seconds. It queues at most 1,024 frames for a connection; a consumer that falls further behind is closed with code 1013 and resumes by cursor. One that takes more than 10 seconds to accept a frame is dropped.

Errors carry the table codes above, plus `invalid_message`, `unknown_type`, `duplicate_id`, `too_many_requests`, `wait_lagged`, `not_found`, `unavailable` (a request that needs the daemon), and `command`, `fetch_more` and `wait` when the daemon refuses that request.

## Not built yet

View subscriptions (#3447).
