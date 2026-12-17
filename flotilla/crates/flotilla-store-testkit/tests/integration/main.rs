// Keep integration coverage in one executable to avoid linking the crate graph per module.
// Tests share a process: isolate state and keep process-wide mutations in separate targets.
mod change_request_tests;
mod convoy_status_patch;
mod convoy_views;
mod crew_defaults_tests;
mod forge_identity;
mod fulfilment_kind;
mod host_status_coalescing;
mod image_layers;
mod lifecycle_hygiene;
mod lifecycle_status_patch;
mod manifest_root;
mod object_index;
mod platform_vocabulary;
mod prepared_snapshot_gc;
mod project_hierarchy;
mod provisioning_resources;
mod provisioning_status_patch;
mod repository;
mod resource_projection;
mod role_cascade_tests;
mod status_patch;
#[path = "../../../../tests/support/integration_modules.rs"]
mod test_module_registration;
mod watch_view;
mod workflow_template_validation;
