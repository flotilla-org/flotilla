//! What each host holds against its vessel cap, read from every live convoy and vessel this home
//! sees: admission's capacity judgement, a convoy's capacity wait and the fulfilment listing's
//! free slots share it.
use std::collections::{BTreeMap, BTreeSet};

use flotilla_resources::{convoy_reads, convoy_records::PlacementListing, lifecycle_reads::LifecycleReads, vessel_reads, HostOccupancy};

/// What each of `hosts` holds against its cap, read from every live convoy
/// and vessel this home sees, and each convoy a vessel names, read once for
/// all of them. The owning daemon is
/// the only placer on its SSH hosts, so its records hold every convoy
/// admitted there.
pub fn host_occupancies(reads: &dyn LifecycleReads, hosts: &BTreeSet<String>) -> Result<BTreeMap<String, HostOccupancy>, String> {
    if hosts.is_empty() {
        return Ok(BTreeMap::new());
    }
    // Only live convoys hold admissions, and an ended convoy counts only through a vessel it still
    // has, so ended convoys are read by name: the reads grow with live work, not history.
    let live = convoy_reads::placements(reads, None)?;
    let vessels = vessel_reads::holding_launches(reads, &live)?;
    let PlacementListing { mut placements, mut unreadable } = live;
    let live = placements.iter().map(|convoy| convoy.name.clone()).collect::<BTreeSet<_>>();
    let ended = vessels.iter().map(|vessel| vessel.convoy.as_str()).filter(|name| !live.contains(*name)).collect::<BTreeSet<_>>();
    for name in ended {
        let named = convoy_reads::placements(reads, Some(name))?;
        placements.extend(named.placements);
        unreadable.extend(named.unreadable);
    }
    // The first launch of a name counts: this home's before another's.
    let here = reads.convoys()?.home();
    placements.sort_by_key(|convoy| convoy.home != here);
    Ok(hosts.iter().map(|host| (host.clone(), HostOccupancy::count(host, &placements, &unreadable, &vessels))).collect())
}

pub fn host_occupancy(reads: &dyn LifecycleReads, host: &str) -> Result<HostOccupancy, String> {
    Ok(host_occupancies(reads, &BTreeSet::from([host.to_string()]))?.remove(host).unwrap_or_default())
}
