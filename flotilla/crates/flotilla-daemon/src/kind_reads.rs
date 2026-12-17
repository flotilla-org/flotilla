//! The typed port groups the daemon's readers share, taken from the read surface.

use flotilla_admission::reconcilers::convoy_ensure::EnsureReads;
use flotilla_credentials::CredentialReads;
use flotilla_crew::crew_capabilities::CardRecords;
use flotilla_messaging::ReceiverCatalog;
use flotilla_read_surface::ResourceReads;
use flotilla_store::{occupancy::OccupancyReads, CascadeCatalog, CascadeSources};

pub(crate) fn cascade_sources(reads: &ResourceReads) -> CascadeSources {
    CascadeSources { projects: reads.keyed(), designations: reads.keyed(), crew_defaults: reads.queried() }
}

pub(crate) fn receiver_catalog(reads: &ResourceReads) -> ReceiverCatalog {
    ReceiverCatalog { convoys: reads.listed(), terminals: reads.listed() }
}

pub(crate) fn cascade_catalog(reads: &ResourceReads) -> CascadeCatalog {
    CascadeCatalog { projects: reads.listed(), designations: reads.keyed(), crew_defaults: reads.listed() }
}

pub(crate) fn occupancy_reads(reads: &ResourceReads) -> OccupancyReads {
    OccupancyReads { convoys: reads.listed(), vessels: reads.listed(), templates: reads.listed() }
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

pub(crate) fn ensure_reads(reads: &ResourceReads) -> EnsureReads {
    EnsureReads {
        ensures: reads.queried(),
        declared: flotilla_store::Followed::new(reads.listed()),
        projects: reads.queried(),
        repositories: reads.keyed(),
        workflows: reads.keyed(),
        fulfilment_kinds: reads.keyed(),
        hosts: reads.queried(),
        convoys: reads.queried(),
        cascade: cascade_sources(reads),
        reached: reads.reached(),
    }
}

pub(crate) fn card_records(reads: &ResourceReads) -> CardRecords {
    CardRecords { convoys: reads.keyed(), vessels: reads.keyed(), fulfilment_kinds: reads.keyed(), terminals: reads.keyed() }
}
