{% import "builtin/partials.md" as say %}{{ brief }}

PR #{{ number }} is conflicting. Rebase onto the current base branch, rerun the gates, push, and continue shepherding the PR. {{ say.stage_resolved() }}
