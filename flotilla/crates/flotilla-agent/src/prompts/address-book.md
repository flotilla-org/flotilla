## Address book

Own address: `{{ own_address }}`

Supervision path:
{% for contact in supervision %}- `{{ contact.address }}` (supervisor, project `{{ contact.project }}`)
{% endfor %}{% if routing_issue %}- Routing configuration: {{ routing_issue }}
{% elif not supervision %}- No current subscriber; inspect the charter's subscriptions and holder declarations.
{% endif %}{% for contact in contacts %}- `{{ contact.address }}` ({{ contact.relation | capitalize }}, project `{{ contact.project }}`)
{% endfor %}{% if titled %}
## Title `{{ titled.title }}`

{% set levels = {"started_by_you": "started by you", "own_convoy": "your own convoy", "project": "in your project", "fleet": "in the fleet"} %}{% if not titled.level %}No convoy has this title.
{% elif titled.candidates | length > 1 %}{{ titled.candidates | length }} convoys {{ levels[titled.level] }} have this title; name one by its address:
{% else %}One convoy {{ levels[titled.level] }} has this title:
{% endif %}{% if titled.level %}{% for candidate in titled.candidates %}- `{{ candidate.address }}` (convoy `{{ candidate.name }}`, project `{{ candidate.project }}`)
{% endfor %}{% endif %}{% endif %}
Refresh with `flotilla message contacts`.
