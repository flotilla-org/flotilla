//! The Host Compute Service, through `computecore.dll`: loaded when first
//! used, so a host without it runs every other module and refuses this one
//! with the reason. Each call is an HCS operation, waited for on a blocking
//! thread with `HcsWaitForOperationResult` within the per-operation timeout
//! the caller names; a compute system's own events (its exit) arrive through
//! its callback. Nothing here polls.
use super::host::{failure, hresult::HCS_E_SYSTEM_NOT_FOUND};
use crate::module::Result;
use drydock_protocol::ProtocolError;
use std::{ffi::c_void, path::Path, ptr, sync::OnceLock, time::Duration};
use tokio::sync::mpsc;
use windows_sys::{
    Win32::{
        Foundation::{GENERIC_ALL, HCS_E_OPERATION_TIMEOUT, LocalFree},
        System::{
            HostComputeSystem::{HCS_EVENT, HCS_EVENT_CALLBACK, HCS_OPERATION, HCS_OPERATION_COMPLETION, HCS_SYSTEM, HcsEventOptionNone},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{HRESULT, PCWSTR, PWSTR},
};

pub use windows_sys::Win32::System::HostComputeSystem::HcsEventSystemExited as SYSTEM_EXITED;

type CreateOperation = unsafe extern "system" fn(*const c_void, HCS_OPERATION_COMPLETION) -> HCS_OPERATION;
type CloseOperation = unsafe extern "system" fn(HCS_OPERATION);
type WaitForResult = unsafe extern "system" fn(HCS_OPERATION, u32, *mut PWSTR) -> HRESULT;
type CreateSystem = unsafe extern "system" fn(PCWSTR, PCWSTR, HCS_OPERATION, *const c_void, *mut HCS_SYSTEM) -> HRESULT;
type OpenSystem = unsafe extern "system" fn(PCWSTR, u32, *mut HCS_SYSTEM) -> HRESULT;
type CloseSystem = unsafe extern "system" fn(HCS_SYSTEM);
/// Start, pause, resume, save, terminate and properties: a system, the
/// operation, and options (or a query) as JSON.
type SystemCall = unsafe extern "system" fn(HCS_SYSTEM, HCS_OPERATION, PCWSTR) -> HRESULT;
type Enumerate = unsafe extern "system" fn(PCWSTR, HCS_OPERATION) -> HRESULT;
type SetCallback = unsafe extern "system" fn(HCS_SYSTEM, i32, *const c_void, HCS_EVENT_CALLBACK) -> HRESULT;
type VmAccess = unsafe extern "system" fn(PCWSTR, PCWSTR) -> HRESULT;

struct Api {
    create_operation: CreateOperation,
    close_operation: CloseOperation,
    wait: WaitForResult,
    create: CreateSystem,
    open: OpenSystem,
    close: CloseSystem,
    start: SystemCall,
    pause: SystemCall,
    resume: SystemCall,
    save: SystemCall,
    terminate: SystemCall,
    properties: SystemCall,
    enumerate: Enumerate,
    set_callback: SetCallback,
    grant: VmAccess,
    revoke: VmAccess,
}

/// Ids, documents and paths drydock makes, which hold no NUL: one would cut
/// the string short at the boundary.
fn wide(text: &str) -> Vec<u16> {
    debug_assert!(!text.contains('\0'), "an HCS string holds a NUL: {text:?}");
    text.encode_utf16().chain(Some(0)).collect()
}
pub(super) fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    debug_assert!(!wide.contains(&0), "a Windows path holds a NUL: {}", path.display());
    wide.into_iter().chain(Some(0)).collect()
}
/// The text of a NUL-terminated UTF-16 string HCS owns.
///
/// # Safety
/// `text` is null or a valid NUL-terminated UTF-16 string.
unsafe fn read(text: PCWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let mut len = 0;
    // SAFETY: the caller's promise: the string ends at a NUL.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units were just read.
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) }))
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(|error| ProtocolError::Refused { reason: error.clone() })
}
/// Whether `computecore.dll` loads with every function the module calls.
pub fn loaded() -> std::result::Result<(), String> {
    api().map(drop).map_err(|e| e.to_string())
}

fn load() -> std::result::Result<Api, String> {
    let name = wide("computecore.dll");
    // SAFETY: a NUL-terminated name; only System32 is searched.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // The library stays loaded for the life of the process.
    macro_rules! function {
        ($name:literal, $type:ty) => {{
            // SAFETY: a NUL-terminated ASCII name in a loaded module.
            let found = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) };
            // SAFETY: computecore.dll exports the function with the
            // signature computecore.h gives, which the field's type is.
            unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $type>(found.ok_or(concat!("computecore.dll has no ", $name))?)
            }
        }};
    }
    Ok(Api {
        create_operation: function!("HcsCreateOperation", CreateOperation),
        close_operation: function!("HcsCloseOperation", CloseOperation),
        wait: function!("HcsWaitForOperationResult", WaitForResult),
        create: function!("HcsCreateComputeSystem", CreateSystem),
        open: function!("HcsOpenComputeSystem", OpenSystem),
        close: function!("HcsCloseComputeSystem", CloseSystem),
        start: function!("HcsStartComputeSystem", SystemCall),
        pause: function!("HcsPauseComputeSystem", SystemCall),
        resume: function!("HcsResumeComputeSystem", SystemCall),
        save: function!("HcsSaveComputeSystem", SystemCall),
        terminate: function!("HcsTerminateComputeSystem", SystemCall),
        properties: function!("HcsGetComputeSystemProperties", SystemCall),
        enumerate: function!("HcsEnumerateComputeSystems", Enumerate),
        set_callback: function!("HcsSetComputeSystemCallback", SetCallback),
        grant: function!("HcsGrantVmAccess", VmAccess),
        revoke: function!("HcsRevokeVmAccess", VmAccess),
    })
}

/// One HCS operation: `call` starts it, and its result document comes
/// back. `doing` names it in errors.
async fn run(doing: &str, timeout: Duration, call: impl FnOnce(&Api, HCS_OPERATION) -> HRESULT) -> Result<Option<String>> {
    match outcome(doing, timeout, call).await? {
        (hr, text) if hr < 0 => Err(failure(doing, hr, text.as_deref())),
        (_, text) => Ok(text),
    }
}

/// An operation, closed when dropped.
struct Operation(HCS_OPERATION);
// SAFETY: HCS operations may be used from any thread.
unsafe impl Send for Operation {}
impl Drop for Operation {
    fn drop(&mut self) {
        if let Ok(api) = api() {
            // SAFETY: the operation is ours, closed once.
            unsafe { (api.close_operation)(self.0) };
        }
    }
}

/// [`run`]'s HRESULT, whether it failed or not, and its result document;
/// an error only when the operation could not be made or did not end in time.
async fn outcome(doing: &str, timeout: Duration, call: impl FnOnce(&Api, HCS_OPERATION) -> HRESULT) -> Result<(HRESULT, Option<String>)> {
    let api = api()?;
    // SAFETY: no callback and no context: the operation is waited for.
    let operation = Operation(unsafe { (api.create_operation)(ptr::null(), None) });
    if operation.0.is_null() {
        return Err(failure(doing, super::host::hresult::E_OUTOFMEMORY, None));
    }
    let started = call(api, operation.0);
    if started < 0 {
        return Ok((started, None));
    }
    // INFINITE is u32::MAX: a longer timeout waits one millisecond less than forever.
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    let waited = tokio::task::spawn_blocking(move || {
        let operation = operation;
        let mut document: PWSTR = ptr::null_mut();
        // SAFETY: a started operation; HCS allocates the document.
        let hr = unsafe { (api.wait)(operation.0, millis, &mut document) };
        // SAFETY: null or a NUL-terminated string HCS allocated.
        let text = unsafe { read(document) };
        if !document.is_null() {
            // SAFETY: freed once, with LocalFree, as the caller must.
            unsafe { LocalFree(document.cast()) };
        }
        (hr, text)
    })
    .await
    .map_err(|e| ProtocolError::Internal { reason: format!("waiting for HCS {doing} stopped"), provider_error: e.to_string() })?;
    if waited.0 == HCS_E_OPERATION_TIMEOUT {
        return Err(ProtocolError::Unavailable {
            reason: format!("HCS {doing} did not complete within {timeout:?}"),
            retry_after: None,
            provider_error: None,
        });
    }
    Ok(waited)
}

/// One compute system's event, as its callback received it.
pub struct Event {
    pub id: String,
    /// Which handle of `id` it came through.
    pub generation: u64,
    pub kind: i32,
    /// HCS's event document.
    pub data: Option<String>,
}

/// Where a compute system's events go (unbounded: a VM has a handful in its
/// life, and the callback must not block); one per handle, kept for the life
/// of the process, since HCS gives no point after which it calls no more.
struct Sink {
    id: String,
    generation: u64,
    events: mpsc::UnboundedSender<Event>,
}

unsafe extern "system" fn event(event: *const HCS_EVENT, context: *const c_void) {
    // SAFETY: the context is a leaked `Sink`, and HCS passes a valid event.
    let (sink, event) = unsafe { (&*context.cast::<Sink>(), &*event) };
    // SAFETY: the event document is a string HCS owns for the call.
    let data = unsafe { read(event.EventData) };
    let _ = sink.events.send(Event { id: sink.id.clone(), generation: sink.generation, kind: event.Type, data });
}

/// A handle to one compute system, closed when dropped.
pub struct System(HCS_SYSTEM);
// SAFETY: HCS handles may be used from any thread.
unsafe impl Send for System {}
// SAFETY: as above; every call through the handle is HCS's to serialise.
unsafe impl Sync for System {}

impl Drop for System {
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        if let Ok(api) = api() {
            // SAFETY: the handle is ours and closed once.
            unsafe { (api.close)(self.0) };
        }
    }
}

impl System {
    /// Where HCS writes the handle it opens or creates.
    fn slot(&mut self) -> *mut HCS_SYSTEM {
        &mut self.0
    }
    /// Creates the compute system `id` from `document`; it does not start.
    pub async fn create(id: &str, document: &str, timeout: Duration) -> Result<Self> {
        let (id_w, document_w) = (wide(id), wide(document));
        let mut system = Self(ptr::null_mut());
        let created = run(&format!("create {id}"), timeout, |api, operation| {
            // SAFETY: NUL-terminated strings that outlive the call; the
            // default security descriptor.
            unsafe { (api.create)(id_w.as_ptr(), document_w.as_ptr(), operation, ptr::null(), system.slot()) }
        })
        .await;
        let system = (!system.0.is_null()).then_some(system);
        created?;
        system.ok_or_else(|| ProtocolError::Internal {
            reason: format!("HCS create {id} succeeded but returned no handle"),
            provider_error: "HcsCreateComputeSystem broke its contract".into(),
        })
    }
    /// The compute system `id`, or None when HCS has none.
    pub fn open(id: &str) -> Result<Option<Self>> {
        let api = api()?;
        let id_w = wide(id);
        let mut handle: HCS_SYSTEM = ptr::null_mut();
        // SAFETY: a NUL-terminated id; the handle is written on success.
        match unsafe { (api.open)(id_w.as_ptr(), GENERIC_ALL, &mut handle) } {
            hr if hr >= 0 => Ok(Some(Self(handle))),
            HCS_E_SYSTEM_NOT_FOUND => Ok(None),
            hr => Err(failure(&format!("open {id}"), hr, None)),
        }
    }
    async fn call(&self, doing: &str, timeout: Duration, which: fn(&Api) -> SystemCall, options: Option<&str>) -> Result<Option<String>> {
        let options = options.map(wide);
        run(doing, timeout, |api, operation| {
            let options = options.as_ref().map_or(ptr::null(), |o| o.as_ptr());
            // SAFETY: an open handle and options that outlive the call.
            unsafe { which(api)(self.0, operation, options) }
        })
        .await
    }
    pub async fn start(&self, timeout: Duration) -> Result<()> {
        self.call("start", timeout, |api| api.start, None).await.map(drop)
    }
    pub async fn pause(&self, timeout: Duration) -> Result<()> {
        self.call("pause", timeout, |api| api.pause, None).await.map(drop)
    }
    pub async fn resume(&self, timeout: Duration) -> Result<()> {
        self.call("resume", timeout, |api| api.resume, None).await.map(drop)
    }
    pub async fn save(&self, options: &str, timeout: Duration) -> Result<()> {
        self.call("save", timeout, |api| api.save, Some(options)).await.map(drop)
    }
    pub async fn terminate(&self, timeout: Duration) -> Result<()> {
        self.call("terminate", timeout, |api| api.terminate, None).await.map(drop)
    }
    /// The system's basic properties document.
    pub async fn properties(&self, timeout: Duration) -> Result<String> {
        Ok(self.call("properties", timeout, |api| api.properties, None).await?.unwrap_or_default())
    }
    /// Sends the system's events to `events`, marked `generation`.
    pub fn watch(&self, id: &str, generation: u64, events: mpsc::UnboundedSender<Event>) -> Result<()> {
        let api = api()?;
        let sink = Box::into_raw(Box::new(Sink { id: id.to_owned(), generation, events }));
        // SAFETY: an open handle; the sink is never freed.
        match unsafe { (api.set_callback)(self.0, HcsEventOptionNone, sink.cast(), Some(event)) } {
            hr if hr >= 0 => Ok(()),
            hr => Err(failure(&format!("watch {id}"), hr, None)),
        }
    }
}

/// The compute systems `query` (JSON) selects, as HCS's JSON array.
pub async fn enumerate(query: &str, timeout: Duration) -> Result<String> {
    let query = wide(query);
    // SAFETY: a NUL-terminated query that outlives the call.
    let listed = run("enumerate", timeout, |api, operation| unsafe { (api.enumerate)(query.as_ptr(), operation) }).await?;
    Ok(listed.unwrap_or_else(|| "[]".into()))
}

/// What listing the compute systems `query` selects answers: the HRESULT
/// that says whether HCS serves this account.
pub async fn probe(query: &str, timeout: Duration) -> std::result::Result<HRESULT, String> {
    let query = wide(query);
    // SAFETY: a NUL-terminated query that outlives the call.
    let listed = outcome("enumerate", timeout, |api, operation| unsafe { (api.enumerate)(query.as_ptr(), operation) }).await;
    listed.map(|(hr, _)| hr).map_err(|e| e.to_string())
}

/// Lets compute system `id`'s worker open `path`, as it must every file it
/// boots from or writes.
pub fn grant(id: &str, path: &Path) -> Result<()> {
    access(id, path, true)
}
/// Takes back what [`grant`] gave.
pub fn revoke(id: &str, path: &Path) -> Result<()> {
    access(id, path, false)
}
fn access(id: &str, path: &Path, grant: bool) -> Result<()> {
    let api = api()?;
    let (id_w, path_w) = (wide(id), wide_path(path));
    let call = if grant { api.grant } else { api.revoke };
    // SAFETY: NUL-terminated strings that outlive the call.
    match unsafe { call(id_w.as_ptr(), path_w.as_ptr()) } {
        hr if hr >= 0 => Ok(()),
        hr => Err(failure(&format!("{} {id} access to {}", if grant { "grant" } else { "revoke" }, path.display()), hr, None)),
    }
}
