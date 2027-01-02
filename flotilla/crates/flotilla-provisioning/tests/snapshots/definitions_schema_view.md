# Definition store schema view

Kind tables only; the shared tables are in `definitions.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `credential_spec` | root | 29 | 25: `consumer` 18, `source` 7 | `credential_spec_binaries` (child) | – |
| `credential_spec_binaries` | child | 2 | – | – | – |
| `crew_defaults` | root | 6 | – | `crew_defaults_roles` (child) | – |
| `crew_defaults_roles` | child | 10 | – | – | – |
| `dispatch_weights` | root | 3 | – | – | – |
| `fleet_designation` | root | 9 | – | `fleet_designation_homes` (child), `fleet_designation_people` (child), `fleet_designation_names_before` (child) | – |
| `fleet_designation_homes` | child | 2 | – | – | – |
| `fleet_designation_people` | child | 2 | – | `fleet_designation_people_instances` (child) | – |
| `fleet_designation_people_instances` | child | 3 | – | – | – |
| `fleet_designation_names_before` | child | 3 | – | – | – |
| `forge` | root | 6 | – | `forge_hosts` (child) | – |
| `forge_hosts` | child | 2 | – | – | – |
| `credential_grant` | root | 6 | – | `credential_grant_host_action_hosts` (child), `credential_grant_projects` (child), `credential_grant_repositories` (child), `credential_grant_roles` (child), `credential_grant_credentials` (child), `credential_grant_landing_credentials` (child) | – |
| `credential_grant_host_action_hosts` | child | 2 | – | – | – |
| `credential_grant_projects` | child | 2 | – | – | – |
| `credential_grant_repositories` | child | 2 | – | – | – |
| `credential_grant_roles` | child | 2 | – | – | – |
| `credential_grant_credentials` | child | 2 | – | – | – |
| `credential_grant_landing_credentials` | child | 5 | 3: `tag` 3 | – | – |
| `image_layer` | root | 8 | – | `image_layer_provides` (child) | – |
| `image_layer_provides` | child | 2 | – | – | – |
| `workflow_template` | root | 4 | – | `workflow_template_roles` (child) | – |
| `workflow_template_roles` | child | 2 | – | – | – |

Tables wider than 30 columns:
- none
