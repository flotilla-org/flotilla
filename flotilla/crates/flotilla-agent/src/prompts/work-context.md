## Work context

{% if branch %}- Branch: `{{ branch }}`
{% endif %}- Island Project: `{{ project }}` — resolve current repositories and roles with `flotilla crew list` on each orientation sweep.
{% if repositories is not none %}- Repositories:
{% for repository in repositories %}  - `{{ repository.repo_ref }}` — {{ repository.url }} (target `{{ repository.target_ref }}`)
{% if repository.checkout %}    checkout `{{ repository.checkout }}`{% if branch %}, branch `{{ branch }}`{% endif %}, remote {{ repository.url }}
{% endif %}{% if repository.subpaths %}    Project subpath{% if repository.subpaths | length > 1 %}s{% endif %} {% for subpath in repository.subpaths %}{% if not loop.first %}, {% endif %}`{{ subpath.name }}` (`{{ subpath.path }}`){% endfor %}: the checkout holds the whole repository, and the Project lives in this part of it{% if not work_dir %}, each path from the work directory you start in{% endif %}.
{% endif %}{% endfor %}{% if common_parent %}  The work directory `{{ common_parent }}` is the common parent of these checkouts and is not itself a git repository; run git commands inside a checkout.
{% endif %}{% endif %}{% if credential_scopes %}- Minted credential repository scope:
{% for scope in credential_scopes %}{% if scope.issues_only %}  - `{{ scope.credential }}` (issues-only; permissions: issues: write, metadata: read): for the crew's own issue tracker. Commenting on and labelling the crew's issue with it is expected; it cannot push or open pull requests, and it does not count as a code scope for the access check above:
{% else %}  - `{{ scope.credential }}`:
{% endif %}{% for repository in scope.repositories %}    - `{{ repository.repo_ref }}`{% if repository.url %} — {{ repository.url }}{% endif %}
{% endfor %}{% endfor %}{% endif %}{% if change_request %}- Bound pull request: `#{{ change_request.id }}` — {{ change_request.title }} (`{{ change_request.repository_ref }}`)
{% endif %}{% if issues %}
## Issue snapshot{% if issues | length > 1 %}s{% endif %}

{% endif %}{% for issue in issues %}Source-qualified reference: `{{ issue.service }}` / `{{ issue.scope }}` / `{{ issue.id }}`

Snapshot as of `{{ issue.as_of }}`.

### {{ issue.title }}

state: `{{ issue.state }}`

Labels: {{ issue.labels }}

{% if issue.body is not none %}{{ issue.body }}
{% endif %}
{% endfor %}{% if instruction is not none %}
## Human instruction

{{ instruction }}
{% endif %}
