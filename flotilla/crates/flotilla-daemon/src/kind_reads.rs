//! The typed port groups the daemon's readers share, taken from the read surface.

use std::sync::Arc;

use flotilla_credentials::CredentialReads;
use flotilla_crew::crew_capabilities::CardRecords;
use flotilla_messaging::ReceiverCatalog;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_store::{occupancy::OccupancyReads, CascadeCatalog};

pub(crate) fn receiver_catalog(reads: &ResourceReads, sessions: Arc<dyn LifecycleReads>) -> ReceiverCatalog {
    ReceiverCatalog { convoys: reads.listed(), sessions }
}

pub(crate) fn cascade_catalog(reads: &ResourceReads) -> CascadeCatalog {
    CascadeCatalog { projects: reads.listed(), designations: reads.keyed(), crew_defaults: reads.listed() }
}

pub(crate) fn occupancy_reads(reads: &ResourceReads) -> OccupancyReads {
    OccupancyReads { convoys: reads.listed(), templates: reads.listed() }
}

pub(crate) fn credential_reads(reads: &ResourceReads) -> CredentialReads {
    CredentialReads {
        credential_specs: reads.listed(),
        credential_grants: reads.listed(),
        hosts: reads.keyed(),
        projects: reads.keyed(),
        forges: reads.listed(),
        repositories: reads.listed(),
    }
}

pub(crate) fn card_records(reads: &ResourceReads) -> CardRecords {
    CardRecords { convoys: reads.keyed(), fulfilment_kinds: reads.keyed() }
}
