# Crew lifecycle

Finish the assignment's checks and review handling, then submit a decision
ledger from a file the daemon can read. Keep it outside the repository. Head it
`## Decision ledger`; include numbered decisions with **Brief silence:**,
**Choice:**, **Alternative:** and **If asking were free:** fields, least-confident
first. Include at least one decision. Each field takes one line: keep its text on
that line, with no line but blank ones between fields or entries.

```sh
flotilla crew submit --kind pr --reference PR_URL
flotilla artifact put --kind decision-ledger /tmp/decision-ledger.md
flotilla convoy CONVOY explain
```

Submit PR references with `crew submit`; PR promises remain submitted until
merge. Continue remaining promises after each merge. Your part ends when every
promise is kept or retracted. `crew complete --force` is the operator's forced
settlement; crews do not run it.
If a submission is rejected, resubmit corrected evidence. To withdraw a
submitted promise, use `flotilla crew retract --promise ID --reason REASON`;
this opens a `retraction-proposed` stall for the supervisor's decision. Only an
unsent crew-declared promise can be retracted unilaterally.
A named PR submission also attaches its evidence to the deliverer's default PR
promise; use `--promise` to select between several named obligations.
Use [settlement order](pr-shepherding.md#settlement-order) for the rationale.

As the named supervisor, resume the exact stalled obligation with guidance:

```sh
flotilla crew supervise --convoy CONVOY --vessel VESSEL --role ROLE resume --message GUIDANCE
```

For an authorized follow-up to an existing convoy session, deliver a new brief:

```sh
flotilla convoy resume CONVOY --vessel VESSEL --role ROLE --prompt BRIEF
```

A convoy lands only after its crew has taken up every message people and agents
sent it, and finished the turn that took up any that came after its completion
claim. One that ends without taking a message up tells its sender, with the text.

To hand work to a reachable crew, use the addressing procedure in [messages](messages.md).
