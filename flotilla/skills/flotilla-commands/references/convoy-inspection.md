# Convoy inspection

List fleet convoys, then explain the exact convoy whose progress you need to
understand. Inspect the listed vessel, role, selected skills and holding reason.

```sh
flotilla convoy list
flotilla convoy CONVOY explain
flotilla crew list
```

Inspect fleet-wide stalled obligations with full evidence or structured output:

```sh
flotilla crew stalls
flotilla crew stalls --full
flotilla crew stalls --json
```

Read [inspection rationale](#inspection-rationale) when interpreting these views;
use [stalls](stalls.md) to act on a named supervision obligation.

## Inspection rationale

In a crew's vessel, `flotilla convoy list` shows every project's convoys, the
same ones the `convoys` table lists to the `table_read` tool.

Convoy explanation reports why the convoy holds, while crew stalls lists the
individual obligations across namespaces. The stall listing is fleet-wide and
accepts no crew selectors. Both are answered by the convoy's home: the listing asks
each other home that has a stall known here for its own. A home that does not answer
leaves what replicated here, and the row names the host and says the rest is not known
here. A stall told to nobody yet (a crew still being nudged, or waiting for capacity),
or whose message a person has acknowledged, does not replicate: when a home has only
such stalls, only that home lists them.
