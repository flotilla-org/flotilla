use std::ffi::c_void;
use std::ptr;

use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, kCFRunLoopCommonModes};

/// A source on the main run loop that any thread can set off. `perform` runs
/// on the main thread soon after.
pub(crate) fn rouser(perform: extern "C-unwind" fn(*mut c_void)) -> Box<dyn Fn() + Send + Sync> {
    struct Source {
        source: CFRetained<CFRunLoopSource>,
        main: CFRetained<CFRunLoop>,
    }
    // SAFETY: only `signal` and `wake_up` are called from other threads, and
    // Core Foundation documents both, and its reference counts, as safe there.
    unsafe impl Send for Source {}
    // SAFETY: as above.
    unsafe impl Sync for Source {}
    impl Source {
        fn set_off(&self) {
            self.source.signal();
            self.main.wake_up();
        }
    }
    impl Drop for Source {
        fn drop(&mut self) {
            self.source.invalidate();
        }
    }

    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: Some(perform),
    };
    // SAFETY: the context is copied, and `perform` takes no info.
    let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }.expect("a run loop source");
    let main = CFRunLoop::main().expect("the main run loop");
    // SAFETY: a constant of Core Foundation's.
    main.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    let source = Source { source, main };
    Box::new(move || source.set_off())
}
