//! What UIKit calls as the program starts, and as its scenes come and go.
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{ClassType, MainThreadOnly, define_class, sel};
use objc2_foundation::{NSDictionary, NSNotification, NSNotificationCenter, NSNotificationName, NSValue};
use objc2_ui_kit::{
    NSValueUIGeometryExtensions, UIAccessibilityDarkerSystemColorsStatusDidChangeNotification,
    UIAccessibilityReduceMotionStatusDidChangeNotification, UIAccessibilityReduceTransparencyStatusDidChangeNotification, UIApplication,
    UIApplicationDelegate, UIKeyboardFrameEndUserInfoKey, UIKeyboardWillChangeFrameNotification, UIScene, UISceneConfiguration,
    UISceneConnectionOptions, UISceneDelegate, UISceneSession, UIWindowScene, UIWindowSceneDelegate,
};

use super::{START, launch, with};
use crate::What;

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowAppDelegate"]
    pub(super) struct AppDelegate;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: the signatures are UIKit's.
    unsafe impl UIApplicationDelegate for AppDelegate {
        #[unsafe(method(application:didFinishLaunchingWithOptions:))]
        fn did_finish_launching(&self, _: &UIApplication, _: Option<&NSDictionary>) -> bool {
            self.observe();
            true
        }

        // Given here, so that a program's Info.plist needs no class of ours.
        #[unsafe(method_id(application:configurationForConnectingSceneSession:options:))]
        fn configuration(&self, _: &UIApplication, session: &UISceneSession, _: &UISceneConnectionOptions) -> Retained<UISceneConfiguration> {
            let configuration = UISceneConfiguration::configurationWithName_sessionRole(None, &session.role(), self.mtm());
            // SAFETY: the class is a scene delegate.
            unsafe { configuration.setDelegateClass(Some(SceneDelegate::class())) };
            configuration
        }

        #[unsafe(method(applicationDidReceiveMemoryWarning:))]
        fn memory_warning(&self, _: &UIApplication) {
            with(|_, core| core.tell(None, What::LowMemory));
        }
    }

    impl AppDelegate {
        #[unsafe(method(keyboard:))]
        fn keyboard(&self, note: &NSNotification) {
            // SAFETY: a constant of UIKit's.
            let key = unsafe { UIKeyboardFrameEndUserInfoKey };
            let frame = note.userInfo().and_then(|info| info.objectForKey(key)).and_then(|frame| frame.downcast::<NSValue>().ok());
            if let Some(frame) = frame {
                // SAFETY: UIKit has a rect there.
                let frame = unsafe { frame.CGRectValue() };
                with(|ui, core| {
                    ui.keyboard.set(frame);
                    core.touch();
                });
            }
        }

        #[unsafe(method(systemChanged:))]
        fn system_changed(&self, _: &NSNotification) {
            with(|_, core| core.touch_system());
        }
    }
);

impl AppDelegate {
    fn observe(&self) {
        // SAFETY: constants of UIKit's.
        let all: [(&NSNotificationName, _); 4] = unsafe {
            [
                (UIKeyboardWillChangeFrameNotification, sel!(keyboard:)),
                (UIAccessibilityReduceMotionStatusDidChangeNotification, sel!(systemChanged:)),
                (UIAccessibilityReduceTransparencyStatusDidChangeNotification, sel!(systemChanged:)),
                (UIAccessibilityDarkerSystemColorsStatusDidChangeNotification, sel!(systemChanged:)),
            ]
        };
        for (name, action) in all {
            // SAFETY: each action is above and takes a notification.
            unsafe { NSNotificationCenter::defaultCenter().addObserver_selector_name_object(self, action, Some(name), None) };
        }
    }
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowSceneDelegate"]
    pub(super) struct SceneDelegate;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for SceneDelegate {}

    // SAFETY: it asks nothing more.
    unsafe impl UIWindowSceneDelegate for SceneDelegate {}

    // SAFETY: the signatures are UIKit's.
    unsafe impl UISceneDelegate for SceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn will_connect(&self, scene: &UIScene, _: &UISceneSession, _: &UISceneConnectionOptions) {
            let Some(scene) = scene.downcast_ref::<UIWindowScene>() else { return };
            let scene = objc2::Message::retain(scene);
            match START.with(|start| start.take()) {
                Some(start) => launch(self.mtm(), scene, start),
                None => with(|ui, _| drop(ui.connecting.replace(Some(scene)))),
            }
            // One the program didn't open a window on is its to answer for.
            with(|ui, core| {
                if let Some(scene) = ui.connecting.take() {
                    core.adopt(|id| ui.make_window(id, scene));
                }
            });
        }

        #[unsafe(method(sceneDidDisconnect:))]
        fn did_disconnect(&self, scene: &UIScene) {
            with(|ui, core| {
                if let Some(native) = ui.of(scene) {
                    ui.drop_window(&native);
                    core.touch();
                }
            });
        }

        #[unsafe(method(sceneDidBecomeActive:))]
        fn did_become_active(&self, scene: &UIScene) {
            with(|ui, core| {
                let Some(native) = ui.of(scene) else { return };
                if native.paused.replace(false) {
                    core.tell(Some(native.id), What::Resume);
                }
                core.touch();
            });
        }

        #[unsafe(method(sceneWillResignActive:))]
        fn will_resign_active(&self, scene: &UIScene) {
            with(|ui, core| {
                let Some(native) = ui.of(scene) else { return };
                core.forget_modifiers();
                if !native.paused.replace(true) {
                    core.tell(Some(native.id), What::Pause);
                }
                core.touch();
            });
        }

        #[unsafe(method(sceneWillEnterForeground:))]
        fn will_enter_foreground(&self, scene: &UIScene) {
            with(|ui, core| {
                if let Some(native) = ui.of(scene) {
                    native.background.set(false);
                }
                core.resume();
                core.touch();
            });
        }

        // The system may stop the program as soon as the last one returns.
        #[unsafe(method(sceneDidEnterBackground:))]
        fn did_enter_background(&self, scene: &UIScene) {
            with(|ui, core| {
                if let Some(native) = ui.of(scene) {
                    native.background.set(true);
                }
                core.touch();
                let all = ui.windows.borrow().iter().all(|native| native.background.get());
                if all {
                    core.suspend();
                }
            });
        }
    }
);
