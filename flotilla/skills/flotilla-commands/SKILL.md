---
name: flotilla-commands
description: Operate Flotilla crew lifecycle, messages, stalls, PR settlement and convoy inspection as a crew member or governor.
---

# Flotilla commands

Use the calling crew's identity and repository charter. Run crew and convoy
operations from the top-level crew session, whether as commands or as the
`flotilla_crew` MCP tools, which are the same verbs: `convoy_start` is
`flotilla convoy start`. Sub-agents may inherit those tools and must not call
them. Follow the assignment's delivery
contract and use its named forge and target branch.

Start orientation with:

```sh
flotilla crew list
flotilla crew capabilities
flotilla message contacts
```

Replace uppercase example values with the actual identity, address, message or
path; shell-quote values containing spaces. Read only the area needed now:

- To submit a ledger, complete work, resume or hand off, read [crew lifecycle](references/crew-lifecycle.md).
- To start another agent, or to ask the crew that started you, read [child crews](references/child-crews.md).
- To address another crew or carry evidence, read [messages](references/messages.md).
- To report a blocker or supervise stalled work, read [stalls](references/stalls.md).
- To settle PR checks, reviews and claims, read [PR shepherding](references/pr-shepherding.md).
- To inspect convoy state or fleet stalls, read [convoy inspection](references/convoy-inspection.md).

## Promises

Declare separately checkable deliverables before starting multi-part work:

```sh
flotilla crew promise --promise implementation --kind pr
flotilla crew submit --promise implementation --kind pr --reference PR_URL
flotilla convoy CONVOY explain
```

Attach submission evidence with optional JSON metadata, for example
`--metadata '{"commit":"HEAD_SHA"}'`.

The workflow template and the dispatcher (`convoy start --promise
kind:label[@vessel/role]`) may already have promised deliverables for you; they
are open from the start. A dispatch-sourced promise's identifier is its label,
for example `flotilla crew submit --promise api-split --kind pr --reference PR_URL`.

Supported kinds are `pr` (kept when merged) and `decision-ledger` (kept when its
artifact exists). Submission without a matching promise creates a crew-sourced
promise; discovered produced PRs participate too. A closed, unmerged PR rejects
its submission, retains the verdict in history, and reopens the promise. Submit
the next attempt against the same promise.

The deliverer’s default PR promise attaches to named PR submissions too.
When several named PR promises are open, branch discovery creates a separate
crew-sourced promise instead of guessing which declaration it fulfills. Use
explicit `--promise` submissions to bind that PR to the intended declarations;
all promises for the merged PR become kept.

Retract your own crew-sourced promise with
`flotilla crew retract --promise IDENTIFIER --reason REASON` while it has no
submissions. Once anything has been submitted, or for a template or dispatch
promise, retraction proposes a stall for the supplier to decide.

Deliverers receive a template `pr` promise at admission, and an agent role the
workflow and dispatcher promise nothing for receives a template
`decision-ledger` promise. Submit your PR and ledger; your part ends when every
promise is kept or retracted. Report a PR with `crew submit`;
`crew complete --force` is the operator's forced settlement, and crews do not
run it.
