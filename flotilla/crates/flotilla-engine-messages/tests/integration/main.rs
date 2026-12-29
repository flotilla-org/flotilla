#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

mod admission;
mod attentions_contract;
mod awaiting_bench;
mod charter_notices;
mod command_reads;
mod concurrent_sessions;
mod condition_freshness;
mod creation_time;
mod earlier_thread;
mod home_order;
mod in_place;
mod inbox_table;
mod person_inboxes;
mod placeholder_identity;
mod primitives_awaiting;
mod primitives_roles;
mod primitives_services;
mod read_costs;
mod receipts;
mod receivers;
mod registration;
mod seat_starters;
mod subject_supersession;
#[path = "../../../../tests/support/integration_modules.rs"]
mod test_module_registration;
mod unconfirmed;
