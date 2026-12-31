//! What AppKit calls on the program's and the windows' behalf.
use std::cell::Cell;
use std::rc::Weak;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplicationDelegate, NSApplicationDidChangeScreenParametersNotification, NSApplicationDidResignActiveNotification,
    NSApplicationTerminateReply, NSMenu, NSMenuDelegate, NSMenuDidBeginTrackingNotification, NSMenuDidEndTrackingNotification, NSMenuItem,
    NSPreferredScrollerStyleDidChangeNotification, NSWindowDelegate, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSAppleEventManagerSuspensionID, NSNotification, NSNotificationCenter, NSNotificationName,
};
use objc2_quartz_core::CADisplayLink;

use super::Mac;
use crate::{What, WindowId, apple};

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowAppDelegate"]
    #[ivars = Weak<Mac>]
    pub(super) struct AppDelegate;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: the signatures are AppKit's.
    unsafe impl NSApplicationDelegate for AppDelegate {
        /// Anything that ends a program asks here, but for the system's own
        /// quit event (`quit`).
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSObject) -> NSApplicationTerminateReply {
            self.with(|mac| mac.tell(mac.target(), What::QuitAsked));
            NSApplicationTerminateReply::TerminateCancel
        }
    }

    // SAFETY: as above.
    unsafe impl NSMenuDelegate for AppDelegate {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _: &NSMenu) {
            self.with(Mac::menu_opened);
        }
    }

    impl AppDelegate {
        #[unsafe(method(tracking:))]
        fn tracking(&self, note: &NSNotification) {
            self.with(|mac| {
                if mac.is_ours(note.object().as_deref()) {
                    mac.tracking.set(true);
                    mac.menu_opened();
                }
            });
        }

        // AppKit posts this for the root menu even when nothing was chosen.
        #[unsafe(method(tracked:))]
        fn tracked(&self, note: &NSNotification) {
            self.with(|mac| {
                if mac.is_ours(note.object().as_deref()) {
                    mac.tracking_ended();
                }
            });
        }

        #[unsafe(method(itemChosen:))]
        fn item_chosen(&self, item: &NSMenuItem) {
            self.with(|mac| mac.chosen(item));
        }

        #[unsafe(method(resigned:))]
        fn resigned(&self, _: &NSNotification) {
            self.with(|mac| {
                mac.tracking_ended();
                mac.menu_keys.set(Default::default());
                if let Some(core) = mac.core.upgrade() {
                    core.forget_modifiers();
                }
            });
        }

        #[unsafe(method(systemChanged:))]
        fn system_changed(&self, _: &NSNotification) {
            self.with(|mac| {
                if let Some(core) = mac.core.upgrade() {
                    core.touch_system();
                }
            });
        }

        // Quit from the Dock, logout and shutdown send this. AppKit's own
        // handler ends the process without the program's say. Cancelling that
        // tells the system the program refused, and putting it off waits in a
        // loop that never turns. So the event is left unanswered until the
        // program has stopped or refused (`answer`), and the system waits.
        #[unsafe(method(quit:reply:))]
        fn quit(&self, _: &NSAppleEventDescriptor, _: &NSAppleEventDescriptor) {
            self.with(|mac| {
                if mac.quitting.get().is_none() {
                    mac.quitting.set(Some(NSAppleEventManager::sharedAppleEventManager().suspendCurrentAppleEvent()));
                }
                mac.tell(mac.target(), What::QuitAsked);
            });
        }
    }
);

const QUIT: (u32, u32) = (u32::from_be_bytes(*b"aevt"), u32::from_be_bytes(*b"quit"));

/// Answers the quit event that was put off.
pub(super) fn answer(event: NSAppleEventManagerSuspensionID, agreed: bool) {
    // What AppKit's own handler says for a program that cancels.
    const CANCELLED: i32 = -128;
    let manager = NSAppleEventManager::sharedAppleEventManager();
    // SAFETY: `event` is waiting, and is answered once. By name for the key,
    // as below.
    unsafe {
        if !agreed {
            let reply = manager.replyAppleEventForSuspensionID(event);
            let error = NSAppleEventDescriptor::descriptorWithInt32(CANCELLED);
            let _: () = msg_send![&reply, setParamDescriptor: &*error, forKeyword: u32::from_be_bytes(*b"errn")];
        }
        manager.resumeWithSuspensionID(event);
    }
}

impl AppDelegate {
    pub fn new(mtm: MainThreadMarker, mac: Weak<Mac>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(mac);
        // SAFETY: NSObject's own init.
        unsafe { msg_send![super(this), init] }
    }

    fn with(&self, act: impl FnOnce(&Mac)) {
        if let Some(mac) = self.ivars().upgrade() {
            act(&mac);
        }
    }

    pub fn observe(&self) {
        // SAFETY: constants of AppKit's.
        let (ours, workspace): ([(&NSNotificationName, _); 5], &NSNotificationName) = unsafe {
            (
                [
                    (NSMenuDidBeginTrackingNotification, sel!(tracking:)),
                    (NSMenuDidEndTrackingNotification, sel!(tracked:)),
                    (NSApplicationDidResignActiveNotification, sel!(resigned:)),
                    (NSApplicationDidChangeScreenParametersNotification, sel!(systemChanged:)),
                    (NSPreferredScrollerStyleDidChangeNotification, sel!(systemChanged:)),
                ],
                NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
            )
        };
        let center = NSNotificationCenter::defaultCenter();
        for (name, action) in ours {
            // SAFETY: each action is above and takes a notification.
            unsafe { center.addObserver_selector_name_object(self, action, Some(name), None) };
        }
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: as above.
        unsafe { center.addObserver_selector_name_object(self, sel!(systemChanged:), Some(workspace), None) };
    }

    /// After `finishLaunching`, which installs AppKit's own handler.
    pub fn take_quit(&self) {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // By name: the bindings want Core Services' crate for two numbers' types.
        // SAFETY: the action is above and takes the two descriptors.
        unsafe {
            let _: () =
                msg_send![&manager, setEventHandler: self, andSelector: sel!(quit:reply:), forEventClass: QUIT.0, andEventID: QUIT.1];
        }
    }

    pub fn leave(&self) {
        // SAFETY: it was added above.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self);
            NSWorkspace::sharedWorkspace().notificationCenter().removeObserver(self);
        }
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: as above.
        unsafe {
            let _: () = msg_send![&manager, removeEventHandlerForEventClass: QUIT.0, andEventID: QUIT.1];
        }
    }
}

pub(super) struct Of {
    pub mac: Weak<Mac>,
    /// None once the window has closed.
    pub window: Cell<Option<WindowId>>,
}

impl Of {
    pub fn with<R>(&self, act: impl FnOnce(&Mac, WindowId) -> R) -> Option<R> {
        Some(act(&*self.mac.upgrade()?, self.window.get()?))
    }
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowDelegate"]
    #[ivars = Of]
    pub(super) struct WindowDelegate;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for WindowDelegate {}

    // SAFETY: the signatures are AppKit's.
    unsafe impl NSWindowDelegate for WindowDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _: &NSObject) -> bool {
            self.ivars().with(|mac, id| mac.tell(Some(id), What::CloseAsked));
            false
        }

        #[unsafe(method(windowWillStartLiveResize:))]
        fn will_start_live_resize(&self, _: &NSNotification) {
            self.ivars().with(|mac, id| mac.live_resize(id, true));
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn did_end_live_resize(&self, _: &NSNotification) {
            self.ivars().with(|mac, id| mac.live_resize(id, false));
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, _: &NSNotification) {
            self.ivars().with(|mac, id| {
                mac.focused.set(Some(id));
                mac.touch();
            });
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _: &NSNotification) {
            self.ivars().with(|mac, id| {
                mac.finish_text(id);
                mac.touch();
            });
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidMove:))]
        fn did_move(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn did_change_occlusion(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn did_minimize(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn did_restore(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidChangeScreen:))]
        fn did_change_screen(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn did_change_backing(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn did_enter_full_screen(&self, _: &NSNotification) {
            self.changed();
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn did_exit_full_screen(&self, _: &NSNotification) {
            self.changed();
        }
    }

    impl WindowDelegate {
        #[unsafe(method(refresh:))]
        fn refresh(&self, link: &CADisplayLink) {
            self.ivars().with(|mac, id| mac.refreshed(id, apple::show_at(link)));
        }
    }
);

impl WindowDelegate {
    pub fn new(mtm: MainThreadMarker, of: Of) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(of);
        // SAFETY: NSObject's own init.
        unsafe { msg_send![super(this), init] }
    }

    fn changed(&self) {
        self.ivars().with(|mac, _| mac.touch());
    }
}
