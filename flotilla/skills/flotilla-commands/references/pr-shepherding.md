# PR shepherding

Deliver to the repository and target ref in the brief. Open a ready PR with the
closing-issue line, then use the forge's authenticated checks and review surface
(or its available shepherding skill) to inspect the current head. Handle every
finding, including nits and trailing sections, with a fix, concrete reasoning or
follow-up issue; reply to each finding you answer.

After each push, inspect checks and new reviews. Fix failures caused by the PR.
While checks are pending, report the PR URL and current state and yield at the
turn boundary. On the next delivered turn, inspect again. Rebase when the forge
reports a conflict or a required check fails because of a target-branch change.
If a test your change does not touch fails, rerun its job once and say so in the
PR; it blocks you only if it fails again. Put review fixes in new commits, and
rewrite history only when asked.
Bring the target branch into a stack of linked pull requests with `gh stack
rebase`, then `gh stack push`; never merge it into a layer, which can make GitHub
refuse to merge the stack.
Take a final snapshot with green settled checks, all review items answered and
no conflict. Read [settlement order](#settlement-order) for the rationale.

## On GitHub

Use the `pr-shepherd` skill for reviews, checks and conflicts. Its replies to a
finding carry the marker `<!-- pr-shepherd-addresses:COMMENT_ID -->`, which flotilla
reads to know that the finding was answered. A reply without it leaves the finding
counted as unanswered, so add it to any you write by hand.

When a reviewer in your own crew reviews the change, pass `--label in-vessel-review`
to `gh pr create` itself: the label keeps the repository's review bot from
reviewing it a second time, and one added later comes too late.

## From a conversation

Nothing wakes a conversation when its pull request's checks settle or a review
comes. Look when the person asks, and tell them so when you open it.

## Evidence

Inspect the convoy's work and claim evidence:

```sh
flotilla convoy CONVOY explain
flotilla artifact list --convoy CONVOY --kind review-bundle
flotilla artifact get ARTIFACT_REFERENCE --output /tmp/review-bundle.md
```

Use the `crew-review` skill when assembling claim review evidence. Review the
claim's complete base-to-head pair and bind evidence to its current head digest.
Submit settlement evidence using [crew lifecycle](crew-lifecycle.md). Follow the
brief's merge authority; a delivery-only crew leaves merging to its supervisor.

## Settlement order

The final snapshot establishes readiness for the current head. Submit the ledger
only after that snapshot is clean, and submit the PR against its promise. Your
part ends when every promise is kept or retracted; merge settles the PR promise
automatically. If new feedback or failed checks arrive, handle them and take a
new clean snapshot before resubmitting the ledger. The convoy lands after its
exit table fires and every promise is kept or retracted.
