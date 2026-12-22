{#- Sentences the built-in brief templates share. Each macro renders its sentence exactly, with no
    surrounding whitespace, so a template reads as the prose it renders. -#}
{% macro stall_command() %}`flotilla crew stall --reason <infra|scope|decision|access|other> --message '...'`{% endmacro %}
{% macro propose_flag() %}`--propose <resume|reduce-scope|fail>`{% endmacro %}
{% macro pr_submit() %}`flotilla crew submit --kind pr --reference '<PR URL>'`{% endmacro %}
{% macro ledger_put() %}`flotilla artifact put --kind decision-ledger <path>`{% endmacro %}
{% macro finding_reply() %}a fix and commit, concrete reasoning, or a filed follow-up issue number{% endmacro %}
{% macro check_after(push) %}After {{ push }} push, check CI and new reviews.{% endmacro %}
{% macro pending_checks() %}While checks are pending, report the PR URL and current state, then yield at the turn boundary. Flotilla delivers a new turn when checks at head settle (pass or fail), or actionable review feedback arrives. On that turn, inspect checks and reviews, fix failures caused by this PR, and continue shepherding.{% endmacro %}
{% macro real_blockers() %}Use `flotilla crew stall` for real blockers such as CI failures outside this PR, unavailable credentials, missing access, or unresolved scope or decisions.{% endmacro %}
{% macro stage_resolved() %}Stage only the files you resolved (`git add <path>`), never `git add -A` or `git add .` during a rebase.{% endmacro %}
{% macro rebase_rules() %}Rebase only when the forge reports a conflict with the target branch, or a required check fails because of a change that landed there; a pull request that is merely behind the target branch is ready as it is. {{ stage_resolved() }} After a rebase, repeat the checks and review handling.{% endmacro %}
{% macro pending_at_settlement() %}If checks are still pending when you reach settlement, report the PR state and yield at the turn boundary; flotilla wakes you when checks settle, and you then take the clean final snapshot.{% endmacro %}
{% macro review_items(noun) %}including non-blocking, nit, minor, style, test-gap, and trailing-section {{ noun }}{% endmacro %}
{% macro part_ends() %}Your part ends when every promise is kept or retracted.{% endmacro %}
{#- The header legend, generated from the vocabulary the turn framer writes headers in
    (`flotilla_resources::turn_header`). -#}
{% macro header_legend() %}{% set h = turn_header %}Crew messages begin with a sender header, `{{ h.open }}<sender> (<relation>){{ h.fact_separator }}<facts>]`, then the message. `<sender>` is `{{ h.system_sender }}` for an automated substrate message about obligations or world state, whose first fact names the rule that sent it; `{{ h.operator_sender }}` or `{{ h.named_operator_prefix }}<name>` for an operator; otherwise the sending crew's address, shortened to `<vessel>/<role>` within your own convoy. `<relation>` is {% for relation in h.relations %}{% if loop.last %} or {% elif not loop.first %}, {% endif %}`{{ relation }}`{% endfor %}: a `{{ h.relations[0] }}` message from an operator or supervising role carries guidance, for example to resume your stalled work. The facts, when present, are separated by `{{ h.fact_separator | trim }}`: `{{ h.subject_prefix }}<subject>` names what the message is about, and `{{ h.reply_expected }}` or `{{ h.outcome_expected }}` names the action expected of you. A supervision request names the stalled crew, its convoy and resource ref, and the exact supervision commands.{% endmacro %}
