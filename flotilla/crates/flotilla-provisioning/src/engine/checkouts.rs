//! Checkouts on the engine (#3108): the request a checkout spec makes, the spec a stored request
//! shows its readers, and the [`CheckoutRecords`] port over the decided store.
//!
//! Each launch of a checkout is a resource of its own (`<checkout>#<n>`). A request while the
//! latest launch has not ended is served by that launch; a request once it has ended starts the
//! next launch. The Checkout controller writes every lifecycle edge after the request, and the
//! launch's facts with its Realise. Its integration is a plain record of the same name, written by
//! its home's inspection only when an inspected value changes.
//!
//! A launch held for a convoy is created under a change whose one item is that engine Convoy at
//! the version its requester read (#4024 ruling 1). The Checkout controller judges the holder
//! ended from the first entry after that version that ends the Convoy (Delivered or Abandoned),
//! read from the log rather than from the Convoy's current state.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use flotilla_engine_store::store::StoreHandle;
use flotilla_engine_store::{
    plain::{PendingChange, PlainLog},
    views::Found,
};
use flotilla_resources::{
    checkout_records::{
        branch_name, launched, CheckoutHolder, CheckoutLaunch, CheckoutRecord, CheckoutRecords, CheckoutsFound, Inspection, Integration,
        Landed, Launches, HOLDER_ENDED, HOLDER_NOT_OPEN,
    },
    host_direct_environment_name,
    lifecycle_reads::{RecordChange, RequestError},
    CheckoutSpec, CheckoutWorktreeSpec, FreshCloneCheckoutSpec, ObservedCheckoutSpec, RepositoryKey, HOST_DIRECT_NAME_PREFIX,
};
use flotilla_schema::{read::EngineRead, ChangeItem, Identity, IndexQuery, Kind, NewChange, Ref, Text, Timestamp};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy as EngineConvoy, ConvoyLabel, ConvoySpec},
        lifecycle::LifecycleState,
    },
    Resource,
};

use super::{
    checkout_actuator,
    launch_log::StagedFacts,
    not_requested,
    reads::{indexed, keyed, latest, scan, unreadable_record, view, ReadError, Reading, Scan, StoreReads, View},
    record_feed::{RecordFeed, EACH_CREW},
    EngineError, Lifecycles, LiveKind,
};
use crate::stored::{
    checkout::{Checkout, CheckoutFacts, CheckoutIntegration, CheckoutKind, CheckoutRequest, LandedEvidence, Source},
    Holder,
};

/// The writer recorded for a home's inspection writes.
const INSPECTION: &str = "checkout-inspection";

/// The branches a repository's main checkout is on.
fn is_main_branch(branch: &str) -> bool {
    matches!(branch, "main" | "master" | "trunk")
}

/// The stored holder of `holder`.
pub fn holder_of(holder: &CheckoutHolder) -> Holder {
    match holder {
        CheckoutHolder::Convoy { name, .. } => Holder::convoy(name),
    }
}

/// The engine Convoy `name`, `home`'s where it is known, a checkout held for it is requested under:
/// the one that is open, with the version read. A convoy not held here, or one that has ended,
/// holds no new checkout.
fn open_convoy(read: &Reading, name: &str, home: Option<&str>) -> Result<Result<(Identity, u64), String>, ReadError> {
    let code = <Resource<EngineConvoy> as Kind>::CODE;
    let mut ended = false;
    for convoy in read.views().in_place().named::<ConvoySpec>(name)? {
        let convoy = convoy?;
        if home.is_some_and(|home| convoy.home() != home) {
            continue;
        }
        if convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open {
            return Ok(Ok((Identity { kind: code, name: name.to_owned(), home: convoy.home().to_owned() }, convoy.version()?)));
        }
        ended = true;
    }
    Ok(Err(if ended { format!("convoy {name} {HOLDER_ENDED}") } else { format!("convoy {name} {HOLDER_NOT_OPEN}") }))
}

/// Who `request` is held for, as it names them.
pub(crate) fn checkout_holder(request: &CheckoutRequest) -> Option<CheckoutHolder> {
    let (kind, name) = request.holder.as_ref()?.0.split_once(':')?;
    match kind {
        "convoy" => Some(CheckoutHolder::Convoy { name: name.to_owned(), home: request.convoy_home.as_deref().map(str::to_owned) }),
        _ => None,
    }
}

/// The request `spec` makes at `home` for a launch of checkout `checkout`, held for `holder`. An
/// observed spec is a checkout adopted where it is found, in its host's direct environment.
pub fn request_of(checkout: &str, spec: &CheckoutSpec, holder: Option<&CheckoutHolder>, home: &str) -> Result<CheckoutRequest, String> {
    fn local<K>(name: &str, home: &str) -> Ref<K> {
        Ref::new(name.to_owned(), home)
    }
    let convoy_home = holder.and_then(|CheckoutHolder::Convoy { home, .. }| home.as_deref()).map(Text::from);
    let holder = holder.map(holder_of);
    let request = match spec {
        CheckoutSpec::Worktree(spec) => CheckoutRequest {
            launch_of: checkout.into(),
            launch: 0,
            repository: spec.repo_ref.to_string().into(),
            environment: local(&spec.env_ref, home),
            branch: spec.r#ref.as_str().into(),
            base: spec.base_ref.as_deref().map(Text::from),
            path: spec.target_path.as_str().into(),
            source: Source::Worktree,
            clone: Some(local(&spec.clone_ref, home)),
            holder,
            convoy_home,
        },
        CheckoutSpec::FreshClone(spec) => CheckoutRequest {
            launch_of: checkout.into(),
            launch: 0,
            repository: spec.repo_ref.to_string().into(),
            environment: local(&spec.env_ref, home),
            branch: spec.r#ref.as_str().into(),
            base: spec.base_ref.as_deref().map(Text::from),
            path: spec.target_path.as_str().into(),
            source: Source::FreshClone { url: spec.url.as_str().into() },
            clone: spec.source_clone_ref.as_deref().map(|name| local(name, home)),
            holder,
            convoy_home,
        },
        CheckoutSpec::Observed(spec) => CheckoutRequest {
            launch_of: checkout.into(),
            launch: 0,
            repository: spec.repo_ref.to_string().into(),
            environment: local(&host_direct_environment_name(&spec.host_ref), home),
            branch: spec.r#ref.as_str().into(),
            base: None,
            path: spec.path.as_str().into(),
            source: Source::Adopted,
            clone: None,
            holder,
            convoy_home,
        },
    };
    request.validate()?;
    Ok(request)
}

/// The spec `request` shows its readers.
pub fn spec_of(request: &CheckoutRequest) -> CheckoutSpec {
    let repo_ref = RepositoryKey(request.repository.to_string());
    match &request.source {
        Source::Worktree => CheckoutSpec::Worktree(CheckoutWorktreeSpec {
            repo_ref,
            env_ref: request.environment.name.to_string(),
            r#ref: request.branch.to_string(),
            base_ref: request.base.as_deref().map(String::from),
            target_path: request.path.to_string(),
            clone_ref: request.clone.as_ref().map(|clone| clone.name.to_string()).unwrap_or_default(),
        }),
        Source::FreshClone { url } => CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
            source_clone_ref: request.clone.as_ref().map(|clone| clone.name.to_string()),
            repo_ref,
            env_ref: request.environment.name.to_string(),
            r#ref: request.branch.to_string(),
            base_ref: request.base.as_deref().map(String::from),
            target_path: request.path.to_string(),
            url: url.to_string(),
        }),
        Source::Adopted => CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: request.branch.to_string(),
            path: request.path.to_string(),
            repo_ref,
            host_ref: request.environment.name.strip_prefix(HOST_DIRECT_NAME_PREFIX).unwrap_or(&request.environment.name).to_owned(),
            is_main: is_main_branch(&request.branch),
        }),
    }
}

fn time(at: Timestamp) -> Option<DateTime<Utc>> {
    at.to_datetime()
}

/// The stored inspection `inspection` makes, failing since `failing_since`.
pub(crate) fn stored_integration(inspection: Inspection, failing_since: Option<Timestamp>) -> CheckoutIntegration {
    let details = |details: Vec<String>| (!details.is_empty()).then_some(details);
    CheckoutIntegration {
        failing_since,
        head_revision: inspection.head_revision.map(Text::from),
        clean: inspection.clean,
        pushed: inspection.pushed,
        landed: inspection.landed,
        clean_details: details(inspection.clean_details),
        pushed_details: details(inspection.pushed_details),
        landed_details: details(inspection.landed_details),
        change_request: inspection.change_request,
        landed_evidence: inspection.landed_evidence.map(|landed| LandedEvidence {
            change_request: landed.change_request,
            merged_at: landed.merged_at.as_ref().map(Timestamp::from_datetime),
            target_ref: landed.target_ref.map(Text::from),
            head_in_merged_head: landed.head_in_merged_head,
        }),
        remote_digest: inspection.remote_digest.map(Text::from),
    }
}

/// The inspection a stored `integration` holds.
fn inspection_of(integration: &CheckoutIntegration) -> Inspection {
    Inspection {
        head_revision: integration.head_revision.as_deref().map(String::from),
        clean: integration.clean,
        pushed: integration.pushed,
        landed: integration.landed,
        clean_details: integration.clean_details.clone().unwrap_or_default(),
        pushed_details: integration.pushed_details.clone().unwrap_or_default(),
        landed_details: integration.landed_details.clone().unwrap_or_default(),
        change_request: integration.change_request,
        landed_evidence: integration.landed_evidence.as_ref().map(|landed| Landed {
            change_request: landed.change_request,
            merged_at: landed.merged_at.and_then(time),
            target_ref: landed.target_ref.as_deref().map(String::from),
            head_in_merged_head: landed.head_in_merged_head,
        }),
        remote_digest: integration.remote_digest.as_deref().map(String::from),
    }
}

/// The [`CheckoutRecords`] port over one decided store: this home's checkouts through its
/// Checkout home, and every home's through keyed and indexed reads.
pub struct EngineCheckouts {
    lifecycles: Arc<dyn Lifecycles<CheckoutKind>>,
    reads: StoreReads,
    log: PlainLog,
    /// What each launch is created under, staged here for the launch log that creates it.
    inputs: StagedFacts<Vec<ChangeItem>>,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    feed: RecordFeed,
    /// When this home last inspected each launch successfully, by launch: an inspection that
    /// changes nothing writes nothing, so its time is kept here, in memory only. One entry per
    /// launch this daemon inspected; a restart forgets them and readers fall back on the record's
    /// last write.
    inspections: std::sync::Mutex<std::collections::HashMap<String, Timestamp>>,
}

/// How often a request that loses a race to another requester of the same checkout reads again.
const REQUEST_ATTEMPTS: usize = 3;

impl EngineCheckouts {
    /// The port over `lifecycles`, whose launch log creates each launch under the items staged
    /// in `inputs` ([`super::launch_log::LaunchLog::with_inputs`]), reading the homes `homes` names.
    pub fn new(
        lifecycles: Arc<dyn Lifecycles<CheckoutKind>>,
        store: Arc<StoreHandle>,
        inputs: StagedFacts<Vec<ChangeItem>>,
        homes: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lifecycles,
            log: PlainLog::new(Arc::clone(&store)),
            reads: StoreReads::new(store),
            inputs,
            homes: Arc::new(homes),
            feed: RecordFeed::new([<Resource<Checkout> as Kind>::CODE, CheckoutFacts::CODE, CheckoutIntegration::CODE], EACH_CREW),
            inspections: Default::default(),
        }
    }

    /// Follows the checkouts' records in `service`'s log, at every home, telling
    /// [`CheckoutRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self, service: Arc<flotilla_engine_store::stream::Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        self.feed.follow(service)
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
    }

    fn change() -> PendingChange {
        PendingChange::new(NewChange::new(INSPECTION, Self::now()))
    }

    /// `view` as a reader sees it, with its launch's facts and its home's inspection.
    fn record(&self, read: &Reading, view: View<CheckoutKind>) -> Result<CheckoutRecord, ReadError> {
        let integration = match read.get::<CheckoutIntegration>(&view.name, &view.home)? {
            Some(found) => Some(self.integration(read, &view.name, &view.home, &found)?),
            None => None,
        };
        Ok(self.launch(read, view)?.with_integration(integration))
    }

    /// `view` as a reader sees it, with its launch's facts; its inspection is not read.
    fn launch(&self, read: &Reading, view: View<CheckoutKind>) -> Result<CheckoutLaunch, ReadError> {
        let degraded = read.get::<CheckoutFacts>(&view.name, &view.home)?.and_then(|found| found.value.degraded.clone());
        // An uncounted try's cause stands on a launch with no counted failure: what it waits on.
        let waiting = match &view.state {
            LifecycleState::Requested { failures: 0, last_failure: Some(last) } => Some(last.cause.detail.to_string()),
            _ => None,
        };
        Ok(CheckoutLaunch {
            waiting,
            requested_at: view.created,
            reading: view.judgement.reading(),
            spec: spec_of(&view.request),
            holder: checkout_holder(&view.request),
            name: view.name,
            home: view.home,
            degraded: degraded.map(String::from),
            integration: (),
        })
    }

    /// Launch `name`'s `found` integration homed at `home`, with when its values were last
    /// confirmed (since its home's inspections started failing, else when its home was last
    /// heard, which for this home is now) and when they were last inspected (this home's last
    /// successful inspection, else since they started failing, else the record's last write).
    fn integration(&self, read: &Reading, name: &str, home: &str, found: &Found<CheckoutIntegration>) -> Result<Integration, ReadError> {
        let integration = &*found.value;
        let confirmed = match integration.failing_since {
            Some(since) => since,
            None if home == self.home() => Self::now(),
            None => self.reads.heard(home)?,
        };
        let inspected_here = (home == self.home()).then(|| self.inspections.lock().expect("inspections lock").get(name).copied()).flatten();
        let inspected = match inspected_here.or(integration.failing_since) {
            Some(at) => at,
            None => read.views().cause(CheckoutIntegration::CODE, name, home).map_or(confirmed, |change| change.at),
        };
        Ok(Integration {
            inspection: inspection_of(integration),
            confirmed_at: time(confirmed).unwrap_or(DateTime::UNIX_EPOCH),
            inspected_at: time(inspected).unwrap_or(DateTime::UNIX_EPOCH),
            failing_since: integration.failing_since.and_then(time),
        })
    }

    /// Adds `view`, read by `each`, to `into`: to the unreadable where it, or a record it is read
    /// with, does not decode.
    fn add<T>(
        &self,
        read: &Reading,
        into: &mut CheckoutsFound<T>,
        view: Result<View<CheckoutKind>, ReadError>,
        each: fn(&Self, &Reading, View<CheckoutKind>) -> Result<T, ReadError>,
    ) -> Result<(), ReadError> {
        let error = match view.and_then(|view| each(self, read, view)) {
            Ok(record) => {
                into.found.push(record);
                return Ok(());
            }
            Err(error) => error,
        };
        let held = error.unreadable.as_ref().and_then(|record| read.views().unreadable(record.kind, &record.name, &record.home));
        into.unreadable.push(unreadable_record(held.ok_or(error)?));
        Ok(())
    }

    /// The launches `query` selects, across homes.
    fn records(&self, what: &str, query: &IndexQuery<CheckoutRequest>) -> Result<CheckoutsFound<CheckoutRecord>, String> {
        self.reads
            .read(|read| {
                let selected = read.views().select::<_, Resource<Checkout>>(query)?;
                let unreadable = selected.unreadable.iter().map(|held| unreadable_record(held)).collect();
                let mut records = CheckoutsFound { found: Vec::with_capacity(selected.found.len()), unreadable };
                for found in selected.found {
                    self.add(read, &mut records, view(read, found), Self::record)?;
                }
                Ok(records)
            })
            .map_err(|error| format!("engine checkouts {what}: {error}"))
    }

    /// The launches `which` selects, each read by `each`.
    fn selected<T>(
        &self,
        which: Launches<'_>,
        each: fn(&Self, &Reading, View<CheckoutKind>) -> Result<T, ReadError>,
    ) -> Result<Vec<T>, String> {
        let (what, homes) = match which {
            Launches::Named { name, home } => (format!("engine Checkout/{name}"), vec![home.unwrap_or(self.home()).to_owned()]),
            Launches::Held(holder) => (format!("engine checkouts held for {}", holder_of(holder).0), Vec::new()),
            Launches::Live => (format!("engine live checkouts at {}", self.home()), Vec::new()),
            Launches::Every => ("engine checkouts at every home".to_owned(), (self.homes)()),
        };
        self.reads
            .read(|read| {
                let views = match which {
                    Launches::Named { name, .. } if launched(name) != name => {
                        keyed::<CheckoutKind>(read, name, &homes[0])?.into_iter().collect()
                    }
                    Launches::Named { name, .. } => latest::<CheckoutKind>(read, name, &homes[0])?.into_iter().collect(),
                    Launches::Held(holder) => {
                        let mut views = indexed(read, &CheckoutRequest::by_holder(&holder_of(holder)))?;
                        views.retain(|view: &View<CheckoutKind>| checkout_holder(&view.request).is_some_and(|held| held.may_be(holder)));
                        views
                    }
                    Launches::Live => {
                        let live = read.views().select_at::<_, Resource<Checkout>>(&CheckoutKind::live(), self.home())?;
                        let mut records = Vec::with_capacity(live.found.len());
                        for found in live.found {
                            match view(read, found).and_then(|view| each(self, read, view)) {
                                Ok(record) => records.push(record),
                                // Its facts do not read.
                                Err(error) if error.unreadable.is_some() => {}
                                Err(error) => return Err(error),
                            }
                        }
                        return Ok(records);
                    }
                    Launches::Every => return self.scanned(read, &homes, each),
                };
                views.into_iter().map(|view| each(self, read, view)).collect()
            })
            .map_err(|error| format!("{what}: {error}"))
    }

    /// Every launch at `homes` that can be read, each read by `each`.
    fn scanned<T>(
        &self,
        read: &Reading,
        homes: &[String],
        each: fn(&Self, &Reading, View<CheckoutKind>) -> Result<T, ReadError>,
    ) -> Result<Vec<T>, ReadError> {
        let mut records = Vec::new();
        for home in homes {
            records.extend(scan(read, home, Scan::Listing, |view| each(self, read, view))?);
        }
        Ok(records)
    }

    /// One try at the launch that serves `request` for `checkout`; a launch it creates is created
    /// under `items`.
    fn serve(&self, checkout: &str, request: &CheckoutRequest, items: &[ChangeItem]) -> Result<String, EngineError> {
        // The items are staged under the checkout's name, which the create carries until its log
        // numbers the launch.
        let created = |create: &dyn Fn() -> Result<String, EngineError>| {
            if !items.is_empty() {
                self.inputs.stage(checkout, items.to_vec());
            }
            let created = create();
            // Taken by the create that ran; a create that did not run leaves nothing behind.
            self.inputs.take(checkout);
            created
        };
        match self.lifecycles.newest_launch(checkout)? {
            Some(held) if held.state().live() && !self.serves(held.name(), held.spec(), request)? => {
                Err(EngineError::Failed(format!("checkout {checkout} is held for another request ({})", held.name())))
            }
            Some(held) if held.state().accepting() => Ok(held.name().to_owned()),
            Some(held) if held.state().releasing() => Err(super::releasing("checkout", checkout, held.name())),
            Some(held) => created(&|| self.lifecycles.replace_launch(checkout, held.name(), request.clone(), Self::now())),
            None => created(&|| self.lifecycles.request(checkout, request.clone(), Self::now()).map(|launch| launch.name().to_owned())),
        }
    }

    /// Whether live launch `name`, requested as `held`, is what `request` asks for.
    fn serves(&self, name: &str, held: &CheckoutRequest, request: &CheckoutRequest) -> Result<bool, EngineError> {
        let convoy_home = self
            .reads
            .read(|read| checkout_actuator::convoy_home(read, name, self.home(), held))
            .map_err(|error| EngineError::Failed(format!("read checkout {name}: {error}")))?;
        let same_convoy = convoy_home.zip(request.convoy_home.as_deref()).is_none_or(|(held, asked)| held == asked);
        let asked = CheckoutRequest { launch: held.launch, convoy_home: held.convoy_home.clone(), ..request.clone() };
        Ok(same_convoy && asked == *held)
    }

    /// What a launch held for `holder` is created under: a convoy's open engine Convoy at the
    /// version read now. A launch held for no one carries no item.
    fn holder_items(&self, holder: Option<&CheckoutHolder>) -> Result<Vec<ChangeItem>, String> {
        let Some(CheckoutHolder::Convoy { name, home }) = holder else { return Ok(Vec::new()) };
        let (record, version) =
            self.reads.read(|read| open_convoy(read, name, home.as_deref())).map_err(|error| format!("read convoy {name}: {error}"))??;
        Ok(vec![ChangeItem::new(record, Some(version.to_string()))])
    }

    /// This home's held inspection of `launch`, at its version.
    fn held_integration(&self, launch: &str) -> Result<Option<(u64, CheckoutIntegration)>, String> {
        if self.lifecycles.get(launch).map_err(|error| error.to_string())?.is_none() {
            return Err(format!("checkout {launch} is not held at {}", self.home()));
        }
        let held = self.log.get::<CheckoutIntegration>(launch, self.home()).map_err(|error| error.to_string())?;
        Ok(held.map(|held| (held.version, held.spec)))
    }
}

impl CheckoutRecords for EngineCheckouts {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        self.feed.codes()
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<RecordChange>>> {
        self.feed.cursor(&self.reads)
    }

    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.feed.changes()
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<CheckoutRecord>, String> {
        Ok(self.selected(Launches::Named { name, home }, Self::record)?.pop())
    }

    fn held(&self, holder: &CheckoutHolder) -> Result<Vec<CheckoutRecord>, String> {
        self.selected(Launches::Held(holder), Self::record)
    }

    fn of_repository(&self, repository: &RepositoryKey) -> Result<CheckoutsFound<CheckoutRecord>, String> {
        self.records(&format!("of repository {repository}"), &CheckoutRequest::by_repository(repository.to_string().as_str()))
    }

    fn live_of(&self, repository: &RepositoryKey, branch: Option<&str>) -> Result<CheckoutsFound<CheckoutLaunch>, String> {
        let key = repository.to_string();
        let wanted = |held: &str| branch.is_none_or(|branch| branch_name(held) == branch);
        self.reads
            .read(|read| {
                let mut launches = CheckoutsFound { found: Vec::new(), unreadable: Vec::new() };
                for checkout_actuator::Live { checkout: launch, .. } in checkout_actuator::live_of(&read.in_place(), &key, wanted)? {
                    if let Some(view) = keyed(read, &launch.name, &launch.home).transpose() {
                        self.add(read, &mut launches, view, Self::launch)?;
                    }
                }
                Ok(launches)
            })
            .map_err(|error| format!("engine live checkouts of repository {repository}: {error}"))
    }

    fn in_environment(&self, environment: &str, home: Option<&str>) -> Result<CheckoutsFound<CheckoutRecord>, String> {
        let environment = Ref::new(environment.to_owned(), home.unwrap_or(self.home()));
        self.records(&format!("in environment {}", environment.name), &CheckoutRequest::by_environment(&environment))
    }

    fn here(&self) -> Result<Vec<CheckoutRecord>, String> {
        let home = [self.home().to_owned()];
        self.reads.read(|read| self.scanned(read, &home, Self::record)).map_err(|error| format!("engine checkouts at {}: {error}", home[0]))
    }

    fn every(&self) -> Result<Vec<CheckoutRecord>, String> {
        self.selected(Launches::Every, Self::record)
    }

    fn launches(&self, which: Launches<'_>) -> Result<Vec<CheckoutLaunch>, String> {
        self.selected(which, Self::launch)
    }

    fn request(&self, name: &str, spec: &CheckoutSpec, holder: Option<&CheckoutHolder>) -> Result<String, RequestError> {
        if launched(name) != name {
            return Err(format!("checkout {name} is a launch's name, not a checkout's").into());
        }
        let request = request_of(name, spec, holder, self.home())?;
        let items = self.holder_items(holder).map_err(|error| format!("request checkout {name}: {error}"))?;
        let mut last = None;
        for _ in 0..REQUEST_ATTEMPTS {
            match self.serve(name, &request, &items) {
                Ok(launch) => return Ok(launch),
                // Another requester launched it first: read again.
                Err(error @ (EngineError::Refused(_) | EngineError::Unknown | EngineError::Raced { .. })) => last = Some(error),
                Err(error) => return Err(not_requested(&format!("checkout {name}"), &error)),
            }
        }
        Err(format!("request checkout {name}: {}", last.map(|error| error.to_string()).unwrap_or_default()).into())
    }

    fn inspected(&self, launch: &str, inspection: Inspection) -> Result<bool, String> {
        let inspected_at = Self::now();
        let written = match self.held_integration(launch)? {
            Some((version, held)) => {
                let next = stored_integration(inspection.latched(&inspection_of(&held)), None);
                if next == held {
                    self.inspections.lock().expect("inspections lock").insert(launch.to_owned(), inspected_at);
                    return Ok(false);
                }
                self.log.edit(launch, version, &next, &Self::change())
            }
            None => self.log.create(launch, &stored_integration(inspection, None), &Self::change()),
        };
        written.map_err(|error| format!("write the inspection of checkout {launch}: {error}"))?;
        self.inspections.lock().expect("inspections lock").insert(launch.to_owned(), inspected_at);
        Ok(true)
    }

    fn inspection_failed(&self, launch: &str) -> Result<(), String> {
        let written = match self.held_integration(launch)? {
            Some((_, held)) if held.failing_since.is_some() => return Ok(()),
            Some((version, held)) => {
                self.log.edit(launch, version, &CheckoutIntegration { failing_since: Some(Self::now()), ..held }, &Self::change())
            }
            // Nothing was ever confirmed: the record says only since when it has failed.
            None => self.log.create(launch, &stored_integration(Inspection::default(), Some(Self::now())), &Self::change()),
        };
        written.map(|_| ()).map_err(|error| format!("record the failed inspection of checkout {launch}: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use flotilla_resources::RepositoryKey;

    use super::*;

    fn observed(branch: &str) -> CheckoutSpec {
        CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: branch.into(),
            path: "/work/repo".into(),
            repo_ref: RepositoryKey("github.com/o/r".into()),
            host_ref: "kiwi".into(),
            is_main: is_main_branch(branch),
        })
    }

    #[test]
    fn an_adopted_checkout_is_its_hosts_and_derives_is_main() {
        for branch in ["main", "feature"] {
            let request = request_of(branch, &observed(branch), Some(&CheckoutHolder::convoy("c", "strawberry")), "kiwi").expect("request");
            assert_eq!(request.source, Source::Adopted);
            assert_eq!(request.environment.name, "host-direct-kiwi");
            assert_eq!(request.holder, Some(Holder::convoy("c")));
            assert_eq!(spec_of(&request), observed(branch));
        }
    }

    #[test]
    fn a_holder_reads_back_as_it_was_given() {
        for holder in [CheckoutHolder::convoy("a:b", "kiwi"), CheckoutHolder::named("a:b")] {
            let request = request_of("found", &observed("feature"), Some(&holder), "kiwi").expect("request");
            assert_eq!(checkout_holder(&request), Some(holder));
            assert_eq!(checkout_holder(&CheckoutRequest { holder: Some(Holder::vessel("v")), ..request }), None);
        }
    }
}
