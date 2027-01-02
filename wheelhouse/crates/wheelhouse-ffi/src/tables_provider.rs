//! Flotilla's Content Provider (wheelhouse-tables' `Provider`): the
//! Dashboard's entities read from a flotillad's described tables. The host
//! gives each patch to its cores as it gives a subscription's.
use super::*;
use crate::tables::{handle, WheelhouseTable};
use std::ffi::c_void;
use wheelhouse_core::lists::Item;
use wheelhouse_tables::{Answer, Link, Metrics, Offer, Standing, StateRead, Subject, Ticket};
use wheelhouse_tables_http::{route, ServedProvider, ServedTable};

/// Nothing stands in the way; the tables may still be coming.
pub const WHEELHOUSE_STANDING_CLEAR: u32 = 0;
/// Waiting for Tender here, or for the flotillad there.
pub const WHEELHOUSE_STANDING_WAITING: u32 = 1;
/// This machine's Tender has no route to the publication's host.
pub const WHEELHOUSE_STANDING_NO_ROUTE: u32 = 2;
/// The host is reached, and hasn't let this machine in.
pub const WHEELHOUSE_STANDING_NOT_ADMITTED: u32 = 3;
/// The host's flotillad refuses a table, or lists them in a form this can't
/// read: the fleet isn't followed.
pub const WHEELHOUSE_STANDING_REFUSED: u32 = 4;
/// The host is reached, and offers this machine another front door than the
/// publication, which the status names.
pub const WHEELHOUSE_STANDING_MISNAMED: u32 = 5;
/// As WHEELHOUSE_STANDING_NOT_ADMITTED, of a machine the fleet had let in.
pub const WHEELHOUSE_STANDING_TAKEN_OUT: u32 = 6;

/// A host's patch callback: one MetadataPatch as JSON, for `context`.
/// Returns what the host's ingress apply returns.
pub type WheelhouseTablesProviderApply = Option<unsafe extern "C" fn(context: *mut c_void, json: *const u8, len: usize) -> u32>;

pub struct WheelhouseTablesProvider {
    pub(crate) provider: ServedProvider,
    answers: std::vec::IntoIter<Answer>,
    /// What the last answer given out borrows.
    answer: Option<Answer>,
    states: std::vec::IntoIter<StateRead>,
    /// What the last state given out borrows.
    state: Option<StateRead>,
}

/// What came of a verb wheelhouse_row_menu_run ran.
#[repr(C)]
pub struct VerbAnswerView {
    /// The window it was given, and its core's request.
    pub window: u64,
    pub request: u64,
    /// The fleet says it did it.
    pub done: u32,
    /// Why not, when not `done`.
    pub why: Text,
}

/// The state wheelhouse_tables_provider_read_state read.
#[repr(C)]
pub struct StateReadView {
    /// As given to wheelhouse_tables_provider_read_state.
    pub window: u64,
    pub request: u64,
    /// Whether the fleet answered: if not, it couldn't be asked.
    pub answered: u32,
    /// Empty where the fleet has no row of the entity.
    pub state: Text,
    /// What its row says of that, such as why it failed; empty for nothing.
    pub why: Text,
}

/// Starts the provider on the tables of a subscription's flotillad: the
/// Tender publication `publication` (`<scope>:<name>`), read through its
/// Binding, or with none Flotilla's own on this machine. A `daemon` (an
/// ssh endpoint a saved subscription may still name) is never read. It
/// calls wake (if not NULL) from another thread whenever something comes.
/// Returns NULL where the tables can't be read from here, writing what the
/// subscription shows instead to `status_out` (if not NULL; free it with
/// wheelhouse_string_free). Free the provider with
/// wheelhouse_tables_provider_stop.
///
/// # Safety
/// `daemon` and `publication` are valid text for the call; `status_out` is
/// NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_start(
    daemon: Text,
    publication: Text,
    wake: Option<extern "C" fn()>,
    status_out: *mut *mut c_char,
) -> *mut WheelhouseTablesProvider {
    // SAFETY: the caller's contract.
    let started = unsafe { daemon.read().and_then(|daemon| Ok((daemon, publication.read()?))) }.and_then(|(daemon, publication)| {
        let route = route(&daemon, &publication, |name| std::env::var_os(name), tender_types::paths::runtime_dir_from_env)?;
        ServedProvider::on(route, Box::new(move || wake.map_or((), |wake| wake()))).map_err(|e| format!("flotillad's tables: {e}"))
    });
    match started {
        Ok(provider) => Box::into_raw(Box::new(WheelhouseTablesProvider {
            provider,
            answers: Vec::new().into_iter(),
            answer: None,
            states: Vec::new().into_iter(),
            state: None,
        })),
        Err(status) => {
            if !status_out.is_null() {
                // SAFETY: the caller's contract.
                unsafe { *status_out = string(status) };
            }
            ptr::null_mut()
        }
    }
}

/// Takes what came since the last poll and gives `apply` each patch that
/// brings a core up to date with it, in order. Returns how many `apply`
/// accepted (returned 1).
///
/// # Safety
/// `provider` is NULL or a live handle; `apply` and `context` stay valid
/// for the call.
#[cfg(feature = "json")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_poll(
    provider: *mut WheelhouseTablesProvider,
    apply: WheelhouseTablesProviderApply,
    context: *mut c_void,
) -> usize {
    // SAFETY: the caller's contract.
    let Some(provider) = (unsafe { provider.as_mut() }) else {
        return 0;
    };
    let patches = provider.provider.poll();
    // SAFETY: the caller's contract.
    unsafe { give(&patches, apply, context) }
}

/// Gives `apply` everything the provider has given so far, as patches,
/// for a core that has none of it: a new window's. Returns how many `apply`
/// accepted (returned 1).
///
/// # Safety
/// As wheelhouse_tables_provider_poll.
#[cfg(feature = "json")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_snapshot(
    provider: *const WheelhouseTablesProvider,
    apply: WheelhouseTablesProviderApply,
    context: *mut c_void,
) -> usize {
    // SAFETY: the caller's contract.
    let Some(provider) = (unsafe { provider.as_ref() }) else {
        return 0;
    };
    // SAFETY: the caller's contract.
    unsafe { give(&provider.provider.snapshot(), apply, context) }
}

#[cfg(feature = "json")]
unsafe fn give(patches: &[MetadataPatch], apply: WheelhouseTablesProviderApply, context: *mut c_void) -> usize {
    let Some(apply) = apply else {
        return 0;
    };
    let mut accepted = 0;
    for patch in patches {
        let json = match serde_json::to_vec(patch) {
            Ok(json) => json,
            Err(error) => {
                eprintln!("tables provider: a patch for {:?} isn't JSON ({error}); the core misses it", patch.target);
                continue;
            }
        };
        // SAFETY: the caller's contract.
        if unsafe { apply(context, json.as_ptr(), json.len()) } == 1 {
            accepted += 1;
        }
    }
    accepted
}

/// 1 once the listing and every listed table's rows have come, else 0
/// (wheelhouse-tables' `Provider::connected`): until then the fleet it
/// gives isn't whole.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_connected(provider: *const WheelhouseTablesProvider) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { provider.as_ref() }.is_some_and(|p| p.provider.connected()) as u32
}

/// What the subscription shows, if anything needs saying (wheelhouse-tables'
/// `Provider::status`): how its Binding stands while it isn't following,
/// or a table flotillad refused. NULL when nothing does; free it with
/// wheelhouse_string_free.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_status(provider: *const WheelhouseTablesProvider) -> *mut c_char {
    // SAFETY: the caller's contract.
    match unsafe { provider.as_ref() }.and_then(|p| p.provider.status()) {
        Some(status) => string(status),
        None => ptr::null_mut(),
    }
}

/// 1 for a table link that names no server, which
/// wheelhouse_tables_provider_open_table opens.
///
/// # Safety
/// `link` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_link_is_subscribed(link: Text) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { link.borrow() }.is_ok_and(Link::names_subscribed) as u32
}

/// Which subscription a link that names no server names: its ID, empty for
/// the first, borrowed from `link`.
///
/// # Safety
/// `link` is valid text for the call, and for as long as the answer is read.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_table_link_source(link: Text) -> Text {
    // SAFETY: the caller's contract.
    Text::borrowed(unsafe { link.borrow() }.ok().and_then(Link::source).unwrap_or_default())
}

/// Adds the tables the provider's server lists to `list` as
/// WHEELHOUSE_LIST_TABLE rows of `owner`: those linked to one of the `count`
/// links `open` first (wheelhouse-tables' `Provider::offers`). `source` is
/// what links name the provider by. Returns 0 until it has read its listing.
///
/// # Safety
/// `provider` is NULL or a live handle, `list` a live one, and the texts are
/// valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_offer(
    provider: *const WheelhouseTablesProvider,
    source: Text,
    owner: u64,
    open: *const Text,
    count: usize,
    list: *mut WheelhouseList,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(provider), Ok(source), Some(list), Ok(open)) =
        (unsafe { (provider.as_ref(), source.borrow(), list.as_mut(), slice(open, count)) })
    else {
        return 0;
    };
    // SAFETY: the caller's contract.
    let open: Vec<&str> = open.iter().filter_map(|link| unsafe { link.borrow() }.ok()).collect();
    for Offer { link, title, about } in provider.provider.offers(source, &open) {
        list.0.table(Item { owner, id: &link, label: &title, about: &about });
    }
    provider.provider.listing().is_some() as u32
}

/// Moves whenever what wheelhouse_tables_provider_offer adds may be other
/// tables. 0 for NULL, and until the listing has come.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_listings(provider: *const WheelhouseTablesProvider) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { provider.as_ref() }.map_or(0, |p| p.provider.listings())
}

/// The title of the table `link` names, borrowed until the next poll: empty
/// where its server gives none.
///
/// # Safety
/// `provider` is NULL or a live handle; `link` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_title(provider: *const WheelhouseTablesProvider, link: Text) -> Text {
    // SAFETY: the caller's contract.
    let (Some(provider), Ok(link)) = (unsafe { (provider.as_ref(), link.borrow()) }) else {
        return Text::borrowed("");
    };
    Text::borrowed(provider.provider.title(link).unwrap_or_default())
}

/// As wheelhouse_table_open, for a link that names no server: the table is
/// read where the provider reads. NULL until its flotillad has said who is
/// reading and what it lists, which wakes the host, and for any other link.
///
/// # Safety
/// `provider` is NULL or a live handle; `link` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_open_table(
    provider: *const WheelhouseTablesProvider,
    link: Text,
    line: f32,
    digit: f32,
    utc_offset: i32,
    wake: Option<extern "C" fn()>,
) -> *mut WheelhouseTable {
    // SAFETY: the caller's contract.
    let (Some(provider), Ok(link)) = (unsafe { provider.as_ref() }, unsafe { link.borrow() }) else {
        return ptr::null_mut();
    };
    let wake = Box::new(move || wake.map_or((), |wake| wake()));
    let link = provider.provider.link(link);
    handle(link.and_then(|link| ServedTable::open(&link, Metrics { line, digit }, utc_offset, wake)))
}

/// How the subscription stands (WHEELHOUSE_STANDING_*), for a host that
/// says what to do about what wheelhouse_tables_provider_status says.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_standing(provider: *const WheelhouseTablesProvider) -> u32 {
    // SAFETY: the caller's contract.
    match unsafe { provider.as_ref() }.map_or(Standing::Clear, |p| p.provider.standing().0) {
        Standing::Clear => WHEELHOUSE_STANDING_CLEAR,
        Standing::Waiting => WHEELHOUSE_STANDING_WAITING,
        Standing::NoRoute => WHEELHOUSE_STANDING_NO_ROUTE,
        Standing::NotAdmitted => WHEELHOUSE_STANDING_NOT_ADMITTED,
        Standing::TakenOut => WHEELHOUSE_STANDING_TAKEN_OUT,
        Standing::Refused => WHEELHOUSE_STANDING_REFUSED,
        Standing::Misnamed => WHEELHOUSE_STANDING_MISNAMED,
    }
}

/// The machine the subscription is read through, where its standing is
/// WHEELHOUSE_STANDING_NO_ROUTE and its publication names one; else 0.
/// Borrowed until the provider is next polled.
///
/// # Safety
/// `provider` is NULL or a live handle; `out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_unrouted_host(provider: *const WheelhouseTablesProvider, out: *mut Text) -> u32 {
    // SAFETY: the caller's contract.
    let (provider, out) = unsafe { (provider.as_ref(), out.as_mut()) };
    let Some(host) = provider.and_then(|p| p.provider.unrouted_host()) else { return 0 };
    if let Some(out) = out {
        *out = Text::borrowed(host);
    }
    1
}

/// Tells it that the fleet let this machine in before, which makes being
/// refused being taken out. Once it has read the fleet it knows.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_was_let_in(provider: *mut WheelhouseTablesProvider) {
    // SAFETY: the caller's contract.
    if let Some(provider) = unsafe { provider.as_mut() } {
        provider.provider.was_let_in();
    }
}

/// Opens again every table flotillad refused, and reads its listing again
/// (wheelhouse-tables' `Provider::retry`), without starting the provider
/// again.
///
/// # Safety
/// `provider` is NULL or a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_retry(provider: *mut WheelhouseTablesProvider) {
    // SAFETY: the caller's contract.
    if let Some(provider) = unsafe { provider.as_mut() } {
        provider.provider.retry();
    }
}

/// The next verb that ended, borrowed until the next call: 0 for none. With
/// `closing`, as the provider is about to stop, those still running end too.
/// Asked with none ended, it allocates nothing.
///
/// # Safety
/// `provider` is NULL or a live handle; `out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_answer(
    provider: *mut WheelhouseTablesProvider,
    closing: u32,
    out: *mut VerbAnswerView,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(provider), Some(out)) = (unsafe { (provider.as_mut(), out.as_mut()) }) else {
        return 0;
    };
    if closing != 0 {
        provider.provider.end_runs();
    }
    if provider.answers.len() == 0 {
        provider.answers = provider.provider.answers().into_iter();
    }
    provider.answer = provider.answers.next();
    let Some(answer) = &provider.answer else { return 0 };
    *out = VerbAnswerView {
        window: answer.ticket.window,
        request: answer.ticket.request,
        done: answer.outcome.is_ok() as u32,
        why: Text::borrowed(answer.outcome.as_ref().err().map_or("", String::as_str)),
    };
    1
}

/// Reads the state of `entity`, one of the provider's, from its own row, by
/// its address, which finds one that has retired (wheelhouse-tables'
/// `Provider::read_state`). It comes with a later poll, from
/// wheelhouse_tables_provider_state, with this `window` and `request`.
/// Returns 0, and reads nothing, for a NULL provider or malformed text.
///
/// # Safety
/// `provider` is NULL or a live handle; `entity` is valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_read_state(
    provider: *mut WheelhouseTablesProvider,
    entity: EntityView,
    window: u64,
    request: u64,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(provider), Ok(entity)) = (unsafe { (provider.as_mut(), entity.read()) }) else {
        return 0;
    };
    let subject = Subject { kind: entity.kind.to_string(), address: entity.id.to_string() };
    provider.provider.read_state(Ticket { window, request }, &subject);
    1
}

/// The next state read, borrowed until the next call: 0 for none. With
/// `closing`, as the provider is about to stop, those still out come
/// unanswered. Asked with none read, it allocates nothing.
///
/// # Safety
/// `provider` is NULL or a live handle; `out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_state(
    provider: *mut WheelhouseTablesProvider,
    closing: u32,
    out: *mut StateReadView,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(provider), Some(out)) = (unsafe { (provider.as_mut(), out.as_mut()) }) else {
        return 0;
    };
    if closing != 0 {
        provider.provider.end_states();
    }
    if provider.states.len() == 0 {
        provider.states = provider.provider.states().into_iter();
    }
    provider.state = provider.states.next();
    let Some(read) = &provider.state else { return 0 };
    *out = StateReadView {
        window: read.ticket.window,
        request: read.ticket.request,
        answered: read.answered as u32,
        state: Text::borrowed(read.state.as_deref().unwrap_or_default()),
        why: Text::borrowed(read.message.as_deref().unwrap_or_default()),
    };
    1
}

/// # Safety
/// `provider` is NULL or a live handle, never used again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_tables_provider_stop(provider: *mut WheelhouseTablesProvider) {
    if !provider.is_null() {
        // SAFETY: the caller's contract.
        drop(unsafe { Box::from_raw(provider) });
    }
}
