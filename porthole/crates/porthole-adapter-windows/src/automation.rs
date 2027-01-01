//! UI Automation that leaves the focus where it is.
//!
//! By default UI Automation focuses an element before it acts on it, which can bring its window to
//! the front. That is a setting of the client object, and xa11y makes its own and keeps it to
//! itself. So while xa11y makes it, COM is given a factory whose objects have the setting off.
use std::ffi::c_void;

use porthole_core::{ErrorCode, PortholeError};
use windows::Win32::{
    Foundation::{CLASS_E_NOAGGREGATION, E_POINTER},
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoGetClassObject, CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject,
        IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
    },
    UI::Accessibility::{CUIAutomation8, IUIAutomation2},
};
use windows_core::{BOOL, GUID, IUnknown, Interface, Ref, Result, implement};

/// Runs `make`; a `CUIAutomation8` created meanwhile in this process doesn't focus what it acts on.
pub fn leaving_focus_alone<T>(make: impl FnOnce() -> T) -> std::result::Result<T, PortholeError> {
    let _registered = Registered::new()
        .map_err(|error| PortholeError::new(ErrorCode::InternalError, format!("UI Automation could not be set up: {error}")))?;
    Ok(make())
}

struct Registered(u32);

impl Registered {
    fn new() -> Result<Self> {
        // SAFETY: plain COM calls. The thread stays in the multithreaded apartment, where xa11y
        // puts it too; the factory holds the system's own, found before it is registered.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let system: IClassFactory = CoGetClassObject(&CUIAutomation8, CLSCTX_INPROC_SERVER, None)?;
            let ours: IClassFactory = Factory(system).into();
            CoRegisterClassObject(&CUIAutomation8, &ours, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE).map(Self)
        }
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        // SAFETY: the registration this made, on the thread that made it.
        let _ = unsafe { CoRevokeClassObject(self.0) };
    }
}

#[implement(IClassFactory)]
struct Factory(IClassFactory);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if object.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        // SAFETY: both pointers are the caller's, for this call, and were checked.
        unsafe {
            *object = std::ptr::null_mut();
            let automation: IUIAutomation2 = self.0.CreateInstance(None)?;
            automation.SetAutoSetFocus(false)?;
            automation.query(iid, object).ok()
        }
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}
