//! The view a window is drawn in, which is also what the system's text input
//! talks to, and where files are dropped.
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSMarkedClauseSegmentAttributeName, NSTextInputClient,
    NSUnderlineStyleAttributeName, NSView, NSWindow,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSNumber, NSPoint, NSRange, NSRangePointer, NSRect, NSSize, NSString,
    NSUInteger,
};

use super::{clipboard, delegate::Of};
use crate::core::Core;
use crate::{WindowId, apple};

define_class!(
    // SAFETY: NSView's subclassing notes ask nothing of one that overrides
    // only the methods below, and this one has no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowView"]
    #[ivars = Of]
    pub(super) struct View;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for View {}

    impl View {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.text(|core, id| core.with_text(id, |_| ())).is_some()
        }
    }

    // SAFETY: the signatures are AppKit's.
    unsafe impl NSDraggingDestination for View {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            would_take(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            would_take(info)
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let board = info.draggingPasteboard();
            let taken = clipboard::has_files(&board);
            if taken {
                let at = apple::point(self.flip(info.draggingLocation()));
                self.ivars().with(|mac, id| mac.dropped(id, at, &board));
            }
            taken
        }
    }

    // SAFETY: the signatures are AppKit's.
    unsafe impl NSTextInputClient for View {
        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            self.text(|core, id| core.text_state(id)?.marked).is_some()
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            apple::ns_range(self.text(|core, id| core.text_state(id)?.marked))
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            apple::ns_range(self.text(|core, id| Some(core.text_state(id)?.selected)))
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            // SAFETY: constants of AppKit's.
            let names = unsafe { [NSUnderlineStyleAttributeName, NSMarkedClauseSegmentAttributeName] };
            NSArray::from_slice(&names)
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, string: &AnyObject, selected: NSRange, replace: NSRange) {
            let (text, clause) = plain(string);
            let selected = apple::text_range(selected).unwrap_or(0..0);
            self.text(|core, id| {
                core.edit_text(id, |input| input.mark(&text, selected, clause, apple::text_range(replace)));
                Some(())
            });
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.text(|core, id| {
                core.edit_text(id, |input| input.finish());
                Some(())
            });
        }

        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, replace: NSRange) {
            let (text, _) = plain(string);
            self.text(|core, id| {
                core.edit_text(id, |input| input.insert(&text, apple::text_range(replace)));
                Some(())
            });
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring(&self, range: NSRange, actual: NSRangePointer) -> Option<Retained<NSAttributedString>> {
            self.substring(range, actual)
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, at: NSPoint) -> NSUInteger {
            let Some(window) = self.window() else { return NSNotFound as usize };
            let at = apple::point(self.flip(window.convertPointFromScreen(at)));
            self.text(|core, id| core.with_text(id, |input| input.index_at(at))).map_or(NSNotFound as usize, |index| index as usize)
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, range: NSRange, actual: NSRangePointer) -> NSRect {
            let asked = apple::text_range(range).unwrap_or(0..0);
            let found = self.text(|core, id| core.with_text(id, |input| input.rect(asked)));
            let (Some(window), Some((rect, found))) = (self.window(), found) else { return NSRect::ZERO };
            say(actual, apple::ns_range(Some(found)));
            window.convertRectToScreen(self.in_window(rect))
        }

        // The key goes on as an ordinary press, for whoever would have had it.
        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, command: Sel) {
            self.ivars().with(|mac, _| {
                // Dictation's shortcut, when it is a key, comes this way and
                // is AppKit's.
                if command == sel!(startDictation:) {
                    // SAFETY: it is an action, which takes its sender.
                    unsafe { mac.app.sendAction_to_from(command, None, Some(self)) };
                } else {
                    mac.text_command.set(true);
                }
            });
        }
    }
);

/// The text of a string with or without attributes, and the clause being
/// converted, which input methods underline thicker than the rest.
fn plain(string: &AnyObject) -> (String, Option<std::ops::Range<u32>>) {
    const STYLE: isize = 0xf;
    const THICK: isize = 2;
    if let Some(string) = string.downcast_ref::<NSString>() {
        return (apple::text(string), None);
    }
    let Some(string) = string.downcast_ref::<NSAttributedString>() else { return (String::new(), None) };
    let (mut clause, mut at) = (None, 0);
    while at < string.length() {
        let mut run = NSRange::new(at, 1);
        // SAFETY: `at` is within the text, and `run` is there to be written.
        let style = unsafe { string.attribute_atIndex_effectiveRange(NSUnderlineStyleAttributeName, at, &mut run) };
        let end = (run.location + run.length).max(at + 1);
        let style = style.and_then(|style| style.downcast::<NSNumber>().ok()).map_or(0, |style| style.integerValue());
        if style & STYLE == THICK {
            clause = Some(clause.map_or(at as u32, |clause: std::ops::Range<u32>| clause.start)..end as u32);
        }
        at = end;
    }
    (apple::text(&string.string()), clause)
}

fn would_take(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    if clipboard::has_files(&info.draggingPasteboard()) { NSDragOperation::Copy } else { NSDragOperation::None }
}

fn say(actual: NSRangePointer, range: NSRange) {
    // SAFETY: AppKit gives a place to write, or null.
    if let Some(actual) = unsafe { actual.as_mut() } {
        *actual = range;
    }
}

impl View {
    pub fn new(mtm: MainThreadMarker, of: Of, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(of);
        // SAFETY: NSView's own init.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Nothing reaches a window that has closed.
    pub fn close(&self) {
        self.ivars().window.set(None);
    }

    /// Between the view's own coordinates, which run up from the bottom, and
    /// the window's as the program sees it.
    pub fn flip(&self, at: NSPoint) -> NSPoint {
        NSPoint::new(at.x, self.bounds().size.height - at.y)
    }

    pub fn in_window(&self, rect: crate::Rect) -> NSRect {
        let origin = NSPoint::new(rect.x.into(), self.bounds().size.height - f64::from(rect.bottom()));
        NSRect::new(origin, NSSize::new(rect.width.into(), rect.height.into()))
    }

    fn substring(&self, range: NSRange, actual: NSRangePointer) -> Option<Retained<NSAttributedString>> {
        let range = apple::text_range(range)?;
        let (text, found) = self.text(|core, id| core.text_in(id, range))?;
        say(actual, apple::ns_range(Some(found)));
        (!text.is_empty()).then(|| NSAttributedString::from_nsstring(&NSString::from_str(&text)))
    }

    fn text<R>(&self, ask: impl FnOnce(&Core, WindowId) -> Option<R>) -> Option<R> {
        self.ivars().with(|mac, id| ask(&*mac.core.upgrade()?, id))?
    }
}

define_class!(
    // SAFETY: NSWindow's subclassing notes ask nothing of one that overrides
    // only the methods below, and this one has no Drop.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindow"]
    pub(super) struct Window;

    impl Window {
        // One without a frame can't, by default.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }

        // AppKit keeps keyboard focus on the window, so a tool asks it. The
        // view knows which element has focus, once AccessKit has it. It names
        // none when that is the window itself.
        #[unsafe(method_id(accessibilityFocusedUIElement))]
        fn accessibility_focus(&self) -> Option<Retained<AnyObject>> {
            let element = self.contentView().and_then(|view| {
                // SAFETY: every view answers this, with an element or nil.
                unsafe { msg_send![&view, accessibilityFocusedUIElement] }
            });
            element.or_else(|| Some(self.retain().into()))
        }
    }
);
