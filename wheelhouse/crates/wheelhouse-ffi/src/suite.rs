//! Wheelhouse.app as a person's Mac opens it (docs/mac-app.md): Tender's
//! setup, this machine's identity, and where terminals reach the fleet.
use super::*;
use std::env;
use std::path::{Path, PathBuf};
use wheelhouse_suite::{is_socket_path, link_tools, point, Bundle, TenderSetup, TenderState, Worker};
use wheelhouse_tables::{command_socket, route, Tender};

/// Being installed or registered.
pub const WHEELHOUSE_TENDER_PREPARING: u32 = 0;
/// The person has to turn it on in Login Items.
pub const WHEELHOUSE_TENDER_AWAITING_APPROVAL: u32 = 1;
/// Registered, or run by fleet-install.
pub const WHEELHOUSE_TENDER_READY: u32 = 2;
/// `trouble` says why.
pub const WHEELHOUSE_TENDER_FAILED: u32 = 3;

/// The daemon socket `flotilla` uses, and its own setting for one.
const DAEMON_SOCKET: &str = "FLOTILLA_DAEMON_SOCKET";
const DAEMON: &str = "FLOTILLA_DAEMON";

/// How setting up stands; its texts are good until the next call with the
/// handle.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseSuiteView {
    /// WHEELHOUSE_TENDER_*.
    pub tender: u32,
    /// Tender answers here.
    pub answering: u32,
    /// Why Tender isn't ready.
    pub trouble: Text,
    /// This machine's Tender identity: its public key, which a fleet's Tender
    /// trusts, and its fingerprint, which the fleet lists its people by.
    /// Empty until Tender first answers.
    pub key: Text,
    pub fingerprint: Text,
}

pub struct WheelhouseSuite {
    bundle: Bundle,
    home: PathBuf,
    worker: Worker,
    /// The account's Tender; none where it has no runtime directory.
    tender: Option<Tender>,
    /// The socket path `flotilla` was given, when Wheelhouse gave it one.
    command_link: Option<PathBuf>,
}

/// Starts setting up what Wheelhouse.app carries, when this executable is in
/// a bundle that carries it; NULL when it isn't. This process's PATH then
/// starts with the bundle's programs, and what else Finder leaves out of an
/// app's environment is filled in. With `command_link` (else empty), a
/// path beside the Dashboard, programs find the fleet's flotillad there
/// (wheelhouse_suite_route), unless the environment names one already.
/// Call it once, before any thread reads the environment and before a
/// terminal opens. `wake` is called from another thread whenever
/// wheelhouse_suite_show has something new.
///
/// # Safety
/// `command_link` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_start(command_link: Text, wake: Option<extern "C" fn()>) -> *mut WheelhouseSuite {
    let Some(bundle) = env::current_exe().ok().and_then(|executable| Bundle::of(&executable)) else {
        return ptr::null_mut();
    };
    for path in bundle.missing() {
        eprintln!("Wheelhouse.app is missing {}", path.display());
    }
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("Wheelhouse.app has no home directory to set up Tender in");
        return ptr::null_mut();
    };
    env::set_var("PATH", bundle.search_path(env::var_os("PATH"), &home));
    // Finder starts an app at / with no locale; a terminal starts neither way.
    if env::current_dir().is_ok_and(|dir| dir == Path::new("/")) {
        let _ = env::set_current_dir(&home);
    }
    if cfg!(target_os = "macos") && ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|name| env::var_os(name).is_none()) {
        env::set_var("LANG", "en_US.UTF-8");
    }
    // SAFETY: the caller's contract.
    let link = unsafe { command_link.read() }.unwrap_or_default();
    let command_link = Some(PathBuf::from(link)).filter(|link| !link.as_os_str().is_empty()).filter(|link| {
        let fits = is_socket_path(link);
        if !fits {
            eprintln!("{} is too long for a socket: terminals aren't told where the fleet is", link.display());
        }
        fits && env::var_os(DAEMON_SOCKET).is_none() && env::var_os(DAEMON).is_none()
    });
    if let Some(link) = &command_link {
        env::set_var(DAEMON_SOCKET, link);
    }
    let wake = move || wake.map_or((), |wake| wake());
    let worker = match Worker::start(TenderSetup::new(bundle.clone(), home.clone()), wake) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("Tender can't be set up: {error}");
            return ptr::null_mut();
        }
    };
    let tender = tender_types::paths::runtime_dir_from_env()
        .and_then(|runtime| Tender::follow(&runtime, Box::new(wake)).map_err(|error| error.to_string()))
        .map_err(|error| eprintln!("Tender's identity can't be read: {error}"))
        .ok();
    Box::into_raw(Box::new(WheelhouseSuite { bundle, home, worker, tender, command_link }))
}

/// Takes what came since the last call and says how things stand. Allocates
/// nothing while nothing came.
///
/// # Safety
/// `suite` is a live handle and `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_show(suite: *mut WheelhouseSuite, out: *mut WheelhouseSuiteView) {
    // SAFETY: the caller's contract.
    let suite = unsafe { &mut *suite };
    if let Some(tender) = &mut suite.tender {
        tender.poll();
    }
    let answering = suite.tender.as_ref().is_some_and(Tender::answering);
    let (tender, trouble) = match suite.worker.state() {
        TenderState::Preparing => (WHEELHOUSE_TENDER_PREPARING, ""),
        // launchd runs it once the person approves.
        TenderState::AwaitingApproval if answering => (WHEELHOUSE_TENDER_READY, ""),
        TenderState::AwaitingApproval => (WHEELHOUSE_TENDER_AWAITING_APPROVAL, ""),
        TenderState::Ready => (WHEELHOUSE_TENDER_READY, ""),
        TenderState::Failed(why) => (WHEELHOUSE_TENDER_FAILED, why.as_str()),
    };
    let identity = suite.tender.as_ref().and_then(Tender::identity);
    let view = WheelhouseSuiteView {
        tender,
        answering: answering as u32,
        trouble: Text::borrowed(trouble),
        key: Text::borrowed(identity.map_or("", |instance| &instance.key.0)),
        fingerprint: Text::borrowed(identity.map_or("", |instance| &instance.fingerprint.0)),
    };
    // SAFETY: the caller's contract.
    unsafe { *out = view };
}

/// Sets Tender up again after a failure, or shows the person where to approve
/// it again.
///
/// # Safety
/// `suite` is a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_retry(suite: *const WheelhouseSuite) {
    // SAFETY: the caller's contract.
    unsafe { &*suite }.worker.retry();
}

/// Programs that ask for the fleet's flotillad from now on, in terminals open
/// already too, reach the one of a subscription's `daemon` and `publication`
/// (as wheelhouse_tables_provider_start takes them), where its tables are read;
/// with `none`, none.
///
/// # Safety
/// `suite` is NULL or a live handle; `daemon` and `publication` are valid
/// text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_route(suite: *const WheelhouseSuite, daemon: Text, publication: Text, none: u32) {
    // SAFETY: the caller's contract.
    let Some(link) = unsafe { suite.as_ref() }.and_then(|suite| suite.command_link.as_deref()) else { return };
    // SAFETY: the caller's contract.
    let named = unsafe { daemon.read().and_then(|daemon| Ok((daemon, publication.read()?))) };
    // Flotilla's own is where it is without the socket given above.
    let env = |name: &str| if name == DAEMON_SOCKET { None } else { env::var_os(name) };
    let to = match named {
        Ok((daemon, publication)) if none == 0 => route(&daemon, &publication, env, tender_types::paths::runtime_dir_from_env).ok(),
        _ => None,
    };
    let target: Option<&Path> = to.as_ref().and_then(command_socket);
    if let Err(error) = point(link, target) {
        eprintln!("{} can't lead to the fleet ({error}): `flotilla` in terminals won't reach it", link.display());
    }
}

/// Links the command-line tools into ~/.local/bin, never replacing what
/// isn't Wheelhouse's. Returns what it did, for a person (free it with
/// wheelhouse_string_free), and in `linked_out` 1 if every one is linked.
///
/// # Safety
/// `suite` is a live handle; `linked_out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_link_tools(suite: *const WheelhouseSuite, linked_out: *mut u32) -> *mut c_char {
    // SAFETY: the caller's contract.
    let suite = unsafe { &*suite };
    let (all, said) = link_tools(&suite.bundle, &suite.home);
    if !linked_out.is_null() {
        // SAFETY: the caller's contract.
        unsafe { *linked_out = all as u32 };
    }
    string(said)
}

/// # Safety
/// `suite` is NULL or a live handle, never used again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_suite_stop(suite: *mut WheelhouseSuite) {
    if !suite.is_null() {
        // SAFETY: the caller's contract.
        drop(unsafe { Box::from_raw(suite) });
    }
}
