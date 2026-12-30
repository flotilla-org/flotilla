GitHub's published example webhook payloads, copied without editing from the ones the relay tests with
(`relay/fixtures/github` in flotilla-org/flotilla.work). They are the public examples archived by
[Octokit](https://github.com/octokit/webhooks/tree/7dd7fa56498a827a08b71919fae89428f5e8e283/payload-examples/api.github.com),
MIT licensed, at commit `7dd7fa56498a827a08b71919fae89428f5e8e283`.

`src/github/webhook.rs` puts what the stand-in GitHub holds in place of each example's values:

| Event sent | Actions | Example | Archived as |
| --- | --- | --- | --- |
| `pull_request` | `opened`, `synchronize`, `closed` | `pull_request.json` | `pull_request/synchronize.payload.json` |
| `pull_request_review` | `submitted` | `pull_request_review.json` | `pull_request_review/submitted.payload.json` |
| `check_run` | `created`, `completed` | `check_run.json` | `check_run/completed.payload.json` |
| `check_suite` | `completed` | `check_suite.json` | `check_suite/completed.payload.json` |
| `issue_comment` | `created` | `issue_comment.json` | `issue_comment/created.payload.json` |
| `issues` | `edited`, `labeled`, `closed` | `issues.json` | `issues/edited.payload.json` |

The archive has no comment on a pull request. GitHub marks one by the link `issue.pull_request`, which
the stand-in adds. `labeled` also carries the `label` that was added.
