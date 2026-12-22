{%- macro failing_checks(checks) %}{% if checks %}- Failing checks:
{% for check in checks %}  - `{{ check.name }}`{% if check.url %}: {{ check.url }}{% else %} (the forge gives no link){% endif %}
{% endfor %}{% endif %}{% endmacro -%}
{{ brief }}

## Turn firing context

- Condition source: `{{ source }}`
{% if probe %}- Head SHA: `{{ probe.head_sha }}`
- Checks: {{ probe.checks }}
{{ failing_checks(probe.failing_checks) }}- Review actionable at head: {{ probe.actionable_review }}
{% else %}{% set seen = fired.observation %}- Fired leaf: `{{ fired.leaf }}`
{% if seen.kind == "change_request" %}- Head SHA: `{{ seen.head_sha }}`
- Review actionable at head: {{ seen.actionable_review }}
{% if seen.review_link %}- Review feedback: {{ seen.review_link }}
{% endif %}- Checks: {{ seen.checks }}
{{ failing_checks(seen.failing_checks) }}- Mergeability: {{ seen.mergeability }}
{% elif seen.kind == "issue" %}- Issue updated at: `{{ seen.updated_at }}`
- Issue state: {{ seen.state }}
- Issue labels: {{ seen.labels }}
{% elif seen.kind == "artifact" %}- Artifact: `{{ seen.name }}`
- Subject: `{{ seen.subject }}`
- Digest: `{{ seen.digest }}`
- Summary: `{{ seen.summary }}`
{% endif %}- Claim durability fence: `{{ fired.claim_fence }}`
- Decision ledger: {% if fired.decision_ledger is not none %}{{ fired.decision_ledger }}{% else %}MISSING (crew completed without a decision ledger){% endif %}
{% endif %}- Durable convoy record: `{{ convoy }}`
- Target crew: `{{ crew }}`
{% if not probe %}
## Repositories and branches

{% for repository in fired.repositories %}{% if not loop.first %}
{% endif %}- {{ repository.url }}: branch `{{ repository.source_ref }}` → `{{ repository.target_ref }}`{% endfor %}
{% endif %}
