use std::collections::BTreeMap;

use flotilla_resources::{
    convoy::engine::{note, EngineConvoyPath},
    convoy_notes::NotePatch,
    convoy_reads::{self, ConvoyRead},
    lifecycle_reads::LifecycleReads,
};

/// Each standing role's open convoy among `convoys`, by its project and role. A role keeps one
/// convoy and relaunches its crew in it (#4957); where two homes each admitted one before either
/// read the other's (#4861), the later launch answers until the earlier retires it.
pub fn open_standing_convoys<'a>(convoys: impl IntoIterator<Item = &'a ConvoyRead>) -> BTreeMap<(String, String), &'a ConvoyRead> {
    let mut current = BTreeMap::<(String, String), &ConvoyRead>::new();
    for convoy in convoys {
        let Some((project, role)) = convoy.launch.standing_role().filter(|_| !convoy.is_over()) else { continue };
        let role = (project.to_owned(), role.to_owned());
        if current.get(&role).is_none_or(|held| held.launch.launch < convoy.launch.launch) {
            current.insert(role, convoy);
        }
    }
    current
}

/// What a convoy address names exactly (#4272): the convoy holding role `name` in `project`, or
/// in no project when `project` is `None`; failing that, the record `name`, which is how a convoy
/// row's own address names it. Nothing is completed: a role without a project names a convoy of
/// no project, and a record named like a role does not answer for the role while a convoy holds
/// it. A record name is its record's key in the namespace, so without a project it names that
/// record wherever it sits, and under a project only there.
///
/// This lookup exists because a standing convoy's address names its role while its record is
/// `convoy-<uuid>` or `ensure-<hash>` (#4267 ruling 3); it goes once the engine names a convoy by
/// its address (#3108).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvoyName<'a> {
    pub project: Option<&'a str>,
    pub name: &'a str,
}

impl<'a> ConvoyName<'a> {
    /// The convoy an ADR 0066 convoy address names: its leaf under its project, if any.
    pub fn of(address: &'a flotilla_address::Address) -> Self {
        Self { project: address.get(flotilla_address::Kind::Project), name: address.name() }
    }

    /// The convoy `<name>@<project>` names, or `<name>` (and `<name>@`) of no project.
    pub fn parse(text: &'a str) -> Self {
        match text.split_once('@') {
            Some((name, project)) => Self { project: (!project.is_empty()).then_some(project), name },
            None => Self { project: None, name: text },
        }
    }

    /// The record names this name may name by name: a launch `<role>#<n>` in a project is named
    /// by its role's address (`project:P/convoy:R#n`), so that record answers first, then the
    /// record of the name itself (#4861). Any other name is its one record.
    pub fn records(&self) -> Vec<String> {
        let standing = self.project.zip(flotilla_resources::convoy::engine::split_launch(self.name)).and_then(|(project, (of, n))| {
            // A launch of an address is already named by its record.
            (!of.contains(':'))
                .then(|| flotilla_resources::convoy::engine::standing_name(project, of).ok())
                .flatten()
                .map(|of| format!("{of}#{n}"))
        });
        standing.into_iter().chain([self.name.to_owned()]).collect()
    }

    /// Every copy of each record [`Self::records`] names, read by name, retired ones among them.
    /// Where none reads but one is held that cannot be read, `Err` says why.
    fn named_copies(&self, reads: &dyn LifecycleReads) -> Result<Vec<ConvoyRead>, String> {
        let (mut copies, mut unreadable) = (Vec::new(), Vec::new());
        for record in self.records() {
            let named = convoy_reads::named(reads, &record, None)?;
            copies.extend(named.convoys);
            unreadable.extend(named.unreadable);
        }
        match unreadable.first() {
            Some(launch) if copies.is_empty() => {
                Err(format!("convoy {} at {} cannot be read: {}", launch.name, launch.home, launch.reason))
            }
            _ => Ok(copies),
        }
    }

    /// Whether this name may name a role: a launch's name (`<launch_of>#<n>`) is the record
    /// admission named, never a role.
    pub fn may_name_role(&self) -> bool {
        flotilla_resources::convoy::launch_of(self.name) == self.name
    }

    /// The convoys [`Self::select`] chooses this name's from that hold its role in its project: the
    /// live ones, or where none is, the ended ones that have not retired. None where the name names
    /// no role, or no project to hold it in.
    pub fn holders(&self, reads: &dyn LifecycleReads) -> Result<Vec<ConvoyRead>, String> {
        let Some(project) = self.project.filter(|_| self.may_name_role()) else { return Ok(Vec::new()) };
        let live = convoy_reads::live_of_role(reads, project, self.name)?.convoys;
        if !live.is_empty() {
            return Ok(live);
        }
        let mut listing = reads.convoys()?.of_project(project)?;
        listing.records.retain(|launch| launch.role() == self.name);
        Ok(convoy_reads::of(reads, listing)?.convoys)
    }

    /// Whether `identity` is a live holder of this name's role in its project.
    pub fn holds_live(&self, identity: &ConvoyIdentity<'_>) -> bool {
        identity.project.filter(|project| !project.is_empty()) == self.project && identity.role == Some(self.name) && !identity.terminal
    }

    /// The convoy this name answers with among `convoys`: a live holder of the role is preferred to
    /// ended ones, and this home's launch to another's of the same name; `Err` when the role is
    /// held by several launches.
    pub fn select<'r>(&self, convoys: &'r [ConvoyRead]) -> Result<Option<&'r ConvoyRead>, String> {
        let identities: Vec<_> = convoys.iter().map(ConvoyIdentity::of).collect();
        let selected = self.select_indices(&identities)?;
        Ok(selected.into_iter().map(|index| &convoys[index]).max_by_key(|convoy| convoy.here))
    }

    /// The rows among `identities` holding the record this name answers with: every copy of
    /// it, for a caller that weighs them (local or replica, home host); `Err` when the role is
    /// held by several records. [`Self::select`] is this over stored rows.
    pub fn select_indices(&self, identities: &[ConvoyIdentity<'_>]) -> Result<Vec<usize>, String> {
        let in_project = |identity: &ConvoyIdentity<'_>| identity.project.filter(|project| !project.is_empty()) == self.project;
        let holders = || identities.iter().enumerate().filter(|(_, identity)| in_project(identity) && identity.role == Some(self.name));
        let live: Vec<usize> =
            identities.iter().enumerate().filter(|(_, identity)| self.holds_live(identity)).map(|(index, _)| index).collect();
        let candidates = if !live.is_empty() {
            live
        } else {
            let ended: Vec<usize> = holders().map(|(index, _)| index).collect();
            if !ended.is_empty() {
                ended
            } else {
                let records = self.records();
                let named = |identity: &ConvoyIdentity<'_>| {
                    records.iter().any(|record| record == identity.record) && (self.project.is_none() || in_project(identity))
                };
                identities.iter().enumerate().filter(|(_, identity)| named(identity)).map(|(index, _)| index).collect()
            }
        };
        let records: std::collections::BTreeSet<&str> = candidates.iter().map(|index| identities[*index].record).collect();
        if records.len() > 1 {
            let records = records.into_iter().collect::<Vec<_>>().join(", ");
            return Err(format!("convoy `{self}` is held by several records; name one by its record: {records}"));
        }
        Ok(candidates)
    }

    /// The convoy this plain name answers with: [`Self::lookup_address`]'s, else
    /// [`Self::newest_launch`], so a name whose launches have all retired still names its last.
    pub fn lookup(&self, reads: &dyn LifecycleReads) -> Result<Option<ConvoyRead>, String> {
        let project = self.placed(reads)?;
        let placed = ConvoyName { project: project.as_deref(), name: self.name };
        match placed.lookup_address(reads)? {
            Some(found) => Ok(Some(found)),
            None => placed.newest_launch(reads),
        }
    }

    /// The project this name names its role in (run 3 F6): its own, or for a plain name the one
    /// project whose convoys hold the role, live, ended or retired; `None` where none does, so it
    /// can name only a record. `Err` naming each `<name>@<project>` when several projects do.
    /// It reads every launch (no index names a launch by its role): plain names are typed reads.
    pub fn placed(&self, reads: &dyn LifecycleReads) -> Result<Option<String>, String> {
        if let Some(project) = self.project {
            return Ok(Some(project.to_owned()));
        }
        if self.may_name_role() {
            return Ok(reads.convoys()?.newest_holding(self.name, None)?.map(|launch| launch.project));
        }
        // A launch's name is placed by its record, read by name: no launch is read by its role.
        // One that does not read places it nowhere: reading it says why.
        let copies = reads.convoys()?.copies(self.name)?;
        let identities = copies.iter().filter_map(|copy| {
            let read = copy.read.as_ref()?;
            Some(ConvoyIdentity { record: &copy.name, role: None, project: Some(&read.project), terminal: !read.open })
        });
        self.placed_among(&identities.collect::<Vec<_>>())
    }

    /// [`Self::placed`] over rows already read: the project this name names its role in, from the
    /// `identities` that hold the role (or, for a launch's name, that are the record). `Err` naming
    /// each `<name>@<project>` when several projects do.
    pub fn placed_among(&self, identities: &[ConvoyIdentity<'_>]) -> Result<Option<String>, String> {
        if let Some(project) = self.project {
            return Ok(Some(project.to_owned()));
        }
        let names = |identity: &ConvoyIdentity<'_>| {
            if self.may_name_role() {
                identity.role == Some(self.name)
            } else {
                identity.record == self.name
            }
        };
        let mut projects: std::collections::BTreeSet<String> = identities
            .iter()
            .filter(|identity| names(identity))
            .filter_map(|identity| identity.project.filter(|project| !project.is_empty()).map(str::to_owned))
            .collect();
        if projects.len() > 1 {
            return Err(flotilla_resources::convoy_records::several_projects(self.name, &projects));
        }
        Ok(projects.pop_first())
    }

    /// The newest launch holding this name's role in its project, a retired one included: what a
    /// plain name names once no live or unretired launch answers for it.
    pub fn newest_launch(&self, reads: &dyn LifecycleReads) -> Result<Option<ConvoyRead>, String> {
        if !self.may_name_role() {
            return Ok(None);
        }
        reads.convoys()?.newest_holding(self.name, self.project)?.map(|launch| convoy_reads::of_launch(reads, launch)).transpose()
    }

    /// What a convoy address names: a live or unretired holder of the role, never a retired one;
    /// where there is none, the launch of the name, which gives a retired one too.
    pub fn lookup_address(&self, reads: &dyn LifecycleReads) -> Result<Option<ConvoyRead>, String> {
        let holders = self.holders(reads)?;
        if let Some(selected) = self.select(&holders)? {
            return Ok(Some(selected.clone()));
        }
        let copies = self.named_copies(reads)?;
        Ok(self.select(&copies)?.cloned())
    }
}

/// What [`ConvoyName::select_indices`] reads of a convoy, one read here or a projected
/// one (the routing table's aggregator rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvoyIdentity<'a> {
    pub record: &'a str,
    pub role: Option<&'a str>,
    /// The project label; empty for a convoy of no project.
    pub project: Option<&'a str>,
    pub terminal: bool,
}

impl<'a> ConvoyIdentity<'a> {
    pub fn of(convoy: &'a ConvoyRead) -> Self {
        Self {
            record: convoy.name(),
            role: Some(convoy.role()).filter(|role| !role.is_empty()),
            project: Some(&convoy.launch.project),
            terminal: convoy.is_over(),
        }
    }

    /// The convoy's canonical address, the one [`ConvoyName`] selects it by: a live convoy's role
    /// under its project, as the CLI prints it, and an ended convoy's record, since its role names
    /// any live holder ahead of it. A record named like a role in its project would name that
    /// role's holder; record names are `convoy-<uuid>` and `ensure-<hash>`, which no role is.
    pub fn address(&self) -> Option<flotilla_address::Address> {
        let name = self.role.filter(|role| !self.terminal && !role.is_empty()).unwrap_or(self.record);
        match self.project.filter(|project| !project.is_empty()) {
            Some(project) => {
                flotilla_address::Address::project(project).and_then(|project| project.child(flotilla_address::Kind::Convoy, name)).ok()
            }
            None => flotilla_address::Address::convoy(name).ok(),
        }
    }
}

impl std::fmt::Display for ConvoyName<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.project {
            Some(project) => write!(formatter, "{}@{project}", self.name),
            None => formatter.write_str(self.name),
        }
    }
}

/// The name of the launch `<name>[@<project>]` names, by [`ConvoyName`]: exact, so a crew command's
/// client completes the name from its context first (#4272).
pub fn resolve_convoy_record(reads: &dyn LifecycleReads, name: &str) -> Result<String, String> {
    let convoy = ConvoyName::parse(name);
    match convoy.lookup(reads)? {
        Some(convoy) => Ok(convoy.launch.name),
        None => Err(format!("no convoy matches `{convoy}`")),
    }
}

/// The convoy a roll of `<name>[@<project>]` is of, read whichever home it is at. A role's several
/// ended convoys do not make its name ambiguous here: it is the role's current one, as its
/// controller has it. Any other name is [`resolve_convoy_record`]'s.
pub fn resolve_rolled_convoy(reads: &dyn LifecycleReads, name: &str) -> Result<ConvoyRead, String> {
    let convoy = ConvoyName::parse(name);
    let project = convoy.placed(reads)?;
    let placed = ConvoyName { project: project.as_deref(), name: convoy.name };
    let holders = placed.holders(reads)?.into_iter().filter(|holder| holder.launch.standing());
    match holders.max_by(|a, b| a.launch.standing_order().cmp(&b.launch.standing_order())) {
        Some(current) => Ok(current),
        None => convoy.lookup(reads)?.ok_or_else(|| format!("no convoy matches `{convoy}`")),
    }
}

/// The table of the convoys, each launch that has not retired as its readers see it.
pub const CONVOYS: &str = "convoys";

/// The table of the vessels, each work's newest launch as its readers see it.
pub const VESSELS: &str = "vessels";

/// Registers the project, convoy and vessel subject tables (#4355): `projects` rows, each addressed
/// as `project:<name>` and captioned by its display name; `convoys` rows, each addressed as
/// [`ConvoyName`] selects it ([`ConvoyIdentity::address`]), so a row's address resolves to that
/// row's convoy; and `vessels` rows, each its work's vessel under its convoy's address, which its
/// `convoy` column carries (#4760), with no address while its convoy is not read here. None has
/// a way to open of its own (#4668): a convoy's agents are the `agent_session` rows it parents,
/// each opened through its own facets, and a project's are its convoys'.
pub fn register_subjects(registry: &mut flotilla_verbs::VerbRegistry) -> Result<(), flotilla_verbs::Duplicate> {
    use flotilla_resources::Resource;
    use flotilla_schema::Described;
    const PROJECTS: &str = flotilla_resources::Project::API_PATHS.plural;
    registry.register_subject(flotilla_verbs::SubjectTable {
        kind: flotilla_address::Kind::Project.token(),
        table: PROJECTS,
        address: |document| flotilla_address::Address::project(&document("metadata.name")?).ok(),
        described: &[
            Described::Titled { title: "Projects", holds: "The projects known here, each with the repositories it works in." },
            Described::Link { table: "project", fields: &[("metadata.name", "resource.name")] },
            Described::Role { column: "spec.display_name", role: "caption" },
            Described::Heading { column: "spec.display_name", title: "Title" },
            Described::Command { label: "Open", argv: &["flotilla", "view", "{address}"], presentation: Some("tui"), reach: None },
        ],
        parent: None,
    })?;
    registry.register_subject(flotilla_verbs::SubjectTable {
        kind: flotilla_address::Kind::Convoy.token(),
        table: CONVOYS,
        address: |row| row("address")?.parse().ok(),
        // The table's own description marks its columns.
        described: &[],
        parent: None,
    })?;
    registry.register_subject(flotilla_verbs::SubjectTable {
        kind: flotilla_address::Kind::Vessel.token(),
        table: VESSELS,
        address: |row| row("address")?.parse().ok(),
        // The table's own description marks its columns.
        described: &[],
        parent: Some("convoy"),
    })?;
    // The fleet's dispatch weights (#4783): its `fleet` record is the fleet's, edited by the
    // `fleet.*` verbs. Another record of the kind is no fleet's and has no address.
    registry.register_subject(flotilla_verbs::SubjectTable {
        kind: flotilla_address::Kind::Fleet.token(),
        table: flotilla_resources::DispatchWeights::API_PATHS.plural,
        address: |document| {
            if document("metadata.name")? != flotilla_resources::dispatch_weights::FLEET_WEIGHTS {
                return None;
            }
            flotilla_address::Address::fleet(&document("metadata.namespace")?).ok()
        },
        described: &[
            Described::Titled { title: "Dispatch weights", holds: "How strongly each agent is preferred when new work is given out." },
            Described::Link { table: "dispatch_weights", fields: &[("metadata.name", "resource.name")] },
        ],
        parent: None,
    })
}

/// The record name of the subject at `address` in `namespace`, or `None` when there is no such
/// subject: [`flotilla_address::record_name`], except for a convoy, whose address names its role
/// and is looked up by [`ConvoyName`] until #3108.
pub fn subject_record_name(
    reads: &dyn LifecycleReads,
    namespace: &str,
    address: &flotilla_address::Address,
) -> Result<Option<String>, String> {
    if address.kind() == flotilla_address::Kind::Convoy {
        return Ok(ConvoyName::of(address).lookup_address(reads)?.map(|convoy| convoy.launch.name));
    }
    if address.kind() == flotilla_address::Kind::Fleet {
        return Ok(fleet_subject_record(namespace, address));
    }
    Ok(flotilla_address::record_name(address))
}

/// The record a `fleet` subject is (#4783): the fleet `namespace`'s dispatch weights. A fleet
/// address naming another fleet is none here.
pub fn fleet_subject_record(namespace: &str, address: &flotilla_address::Address) -> Option<String> {
    (address.name() == namespace).then(|| flotilla_resources::dispatch_weights::FLEET_WEIGHTS.to_owned())
}

/// Writes `patch` to this home's notes on convoy `name` as its readers now see it (#3108 C3'), and
/// returns the convoy with the notes as they now stand. See [`flotilla_resources::convoy::engine::note`].
pub fn note_convoy(path: &EngineConvoyPath, reads: &dyn LifecycleReads, name: &str, patch: &NotePatch) -> Result<ConvoyRead, String> {
    note(path, &convoy_reads::held(reads, name)?, patch)
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    /// The record `address` names among `identities`, as `select_indices` chooses it.
    fn lookup(identities: &[ConvoyIdentity<'_>], address: &str) -> Result<Option<String>, String> {
        let address: flotilla_address::Address = address.parse().unwrap();
        let selected = ConvoyName::of(&address).select_indices(identities)?;
        Ok(selected.first().map(|index| identities[*index].record.to_owned()))
    }

    fn holder<'a>(record: &'a str, role: &'a str, project: &'a str, terminal: bool) -> ConvoyIdentity<'a> {
        ConvoyIdentity { record, role: Some(role), project: Some(project), terminal }
    }

    // Behaviour (#4234, #4272): a convoy address names, exactly, the convoy holding its role in its
    // project, or the record of that name, as a convoy row's own address names it. Nothing is
    // completed: the role under another project, or under none, names nothing, and so does the
    // record under another project. A record name alone is the record's key, so it names it.
    #[test]
    fn a_convoy_address_names_a_role_or_a_record_in_its_project() {
        let identities = [holder("convoy-0123", "reviewer", "flotilla", false), holder("convoy-0456", "lander", "other", false)];
        for (address, record) in [
            ("project:flotilla/convoy:reviewer", Some("convoy-0123")),
            ("project:flotilla/convoy:convoy-0123", Some("convoy-0123")),
            ("project:other/convoy:lander", Some("convoy-0456")),
            ("convoy:lander", None),
            ("convoy:convoy-0456", Some("convoy-0456")),
            ("convoy:reviewer", None),
            ("convoy:convoy-0123", Some("convoy-0123")),
            ("project:other/convoy:reviewer", None),
            ("project:other/convoy:convoy-0123", None),
            ("project:flotilla/convoy:lander", None),
        ] {
            assert_eq!(lookup(&identities, address), Ok(record.map(str::to_owned)), "{address}");
        }
    }

    // Behaviour (#4861): while two live launches hold one standing role, the role's address is
    // refused naming each launch's record, and each name the refusal or a row prints names its
    // launch back: the record as listed, the launch's canonical address (`R%23<n>` under its
    // project) and `R#<n>@P`, which that address is sent as.
    #[test]
    fn each_launch_of_a_role_held_twice_is_named_by_what_is_printed_of_it() {
        let (one, two) = ("project:wheelhouse/convoy:governor#26222", "project:wheelhouse/convoy:governor#6641");
        let identities = [holder(one, "governor", "wheelhouse", false), holder(two, "governor", "wheelhouse", false)];
        let refused = lookup(&identities, "project:wheelhouse/convoy:governor").unwrap_err();
        assert_eq!(refused, format!("convoy `governor@wheelhouse` is held by several records; name one by its record: {one}, {two}"));
        for (record, n) in [(one, "26222"), (two, "6641")] {
            let typed = [record.to_owned(), format!("governor#{n}@wheelhouse")];
            for name in &typed {
                let selected = ConvoyName::parse(name).select_indices(&identities).unwrap();
                assert_eq!(selected.iter().map(|index| identities[*index].record).collect::<Vec<_>>(), [record], "{name}");
            }
            assert_eq!(lookup(&identities, &format!("project:wheelhouse/convoy:governor%23{n}")), Ok(Some(record.to_owned())));
            // Under another project the launch names nothing.
            assert_eq!(lookup(&identities, &format!("project:other/convoy:governor%23{n}")), Ok(None));
        }
        assert_eq!(ConvoyName::parse("governor#6641@wheelhouse").records(), [two, "governor#6641"]);
        assert_eq!(ConvoyName::parse("governor@wheelhouse").records(), ["governor"]);
    }

    // Behaviour (#4272): a record named like a role does not answer for that role while a convoy
    // holds it. A live holder answers ahead of ended ones; ended holders answer when none is live,
    // and several ended records of the role are listed rather than one guessed.
    #[test]
    fn the_role_answers_ahead_of_a_record_named_like_it() {
        let mut identities = vec![
            holder("lander", "coder", "flotilla", false),
            holder("convoy-1", "lander", "flotilla", true),
            holder("convoy-2", "lander", "flotilla", false),
        ];
        assert_eq!(lookup(&identities, "project:flotilla/convoy:lander"), Ok(Some("convoy-2".into())));
        assert_eq!(lookup(&identities, "project:flotilla/convoy:coder"), Ok(Some("lander".into())));

        identities.push(holder("convoy-3", "reviewer", "flotilla", true));
        assert_eq!(lookup(&identities, "project:flotilla/convoy:reviewer"), Ok(Some("convoy-3".into())));
        identities.push(holder("convoy-4", "reviewer", "flotilla", true));
        let ambiguous = lookup(&identities, "project:flotilla/convoy:reviewer").unwrap_err();
        assert_eq!(ambiguous, "convoy `reviewer@flotilla` is held by several records; name one by its record: convoy-3, convoy-4");
    }

    // #2767, #4272: routing and the executor select through `select_indices`. Terminal history
    // never displaces a live holder, and a record name still names history. Exhaustive finite
    // generator: with and without a project, all six orders of two ended namesakes and a live
    // holder; a second live holder is refused, naming both live records and neither ended one.
    #[test]
    fn a_live_holder_answers_ahead_of_ended_namesakes_in_any_order() {
        for project in [None, Some("p")] {
            let role = ConvoyName { project, name: "governor" };
            for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
                let names = ["old-a", "old-b", "live"];
                let identities =
                    order.map(|index| ConvoyIdentity { record: names[index], role: Some("governor"), project, terminal: index < 2 });
                let records = |indices: Vec<usize>| indices.into_iter().map(|index| identities[index].record).collect::<Vec<_>>();
                assert_eq!(records(role.select_indices(&identities).unwrap()), ["live"]);
                assert_eq!(records(ConvoyName { project, name: "old-a" }.select_indices(&identities).unwrap()), ["old-a"]);

                let mut ambiguous = Vec::from(identities);
                ambiguous.push(ConvoyIdentity { record: "another-live", role: Some("governor"), project, terminal: false });
                let error = role.select_indices(&ambiguous).unwrap_err();
                let named = error.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').collect::<std::collections::BTreeSet<_>>();
                assert!(named.contains("another-live") && named.contains("live"), "{error}");
                assert!(!named.contains("old-a") && !named.contains("old-b"), "{error}");
            }
            assert_eq!(role.select_indices(&[]), Ok(vec![]));
        }
    }

    // Behaviour (#4199, #4272): a convoy's canonical address, a table row's own, names that
    // convoy and no other. Exhaustive finite generator, with and without a project: a live record
    // named `lander` holding `coder`, two holders of `lander`, a holder of `reviewer` and a convoy
    // of no role, over every live/ended assignment that leaves `lander` at most one live holder.
    #[test]
    fn a_convoys_canonical_address_selects_that_convoy() {
        for project in [None, Some("flotilla")] {
            for ended in 0..16u8 {
                let ended = |bit: u8| ended & (1 << bit) != 0;
                if !ended(0) && !ended(1) {
                    continue;
                }
                let identity = |record, role, terminal| ConvoyIdentity { record, role, project, terminal };
                let identities = [
                    identity("lander", Some("coder"), false),
                    identity("convoy-1", Some("lander"), ended(0)),
                    identity("convoy-2", Some("lander"), ended(1)),
                    identity("convoy-3", Some("reviewer"), ended(2)),
                    identity("convoy-4", None, ended(3)),
                ];
                for convoy in &identities {
                    let address = convoy.address().unwrap();
                    let selected = ConvoyName::of(&address).select_indices(&identities).unwrap();
                    assert_eq!(selected.iter().map(|index| identities[*index].record).collect::<Vec<_>>(), [convoy.record], "{address}");
                }
            }
        }
    }

    // The text spelling names the same convoy as the address: `<name>@<project>`, or `<name>` (and
    // `<name>@`) of no project.
    #[test]
    fn the_text_spelling_parses_as_name_and_project() {
        assert_eq!(ConvoyName::parse("lander@flotilla"), ConvoyName { project: Some("flotilla"), name: "lander" });
        assert_eq!(ConvoyName::parse("lander"), ConvoyName { project: None, name: "lander" });
        assert_eq!(ConvoyName::parse("lander@"), ConvoyName { project: None, name: "lander" });
        let address: flotilla_address::Address = "project:flotilla/convoy:lander".parse().unwrap();
        assert_eq!(ConvoyName::of(&address), ConvoyName::parse("lander@flotilla"));
    }
}
