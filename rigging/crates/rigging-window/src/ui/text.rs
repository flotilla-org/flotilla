//! What the on-screen keyboard, a hardware one's input methods, dictation and
//! autocorrection write to: UIKit's text input, over the program's.
use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::ops::Range;
use std::time::Instant;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{NSArray, NSAttributedStringKey, NSComparisonResult, NSDictionary, NSInteger, NSRange, NSString};
use objc2_ui_kit::{
    NSWritingDirection, UIEvent, UIKeyInput, UIKeyboardType, UITextAutocapitalizationType, UITextAutocorrectionType,
    UITextInlinePredictionType, UITextInput, UITextInputDelegate, UITextInputStringTokenizer, UITextInputTokenizer, UITextInputTraits,
    UITextLayoutDirection, UITextPosition, UITextRange, UITextSelectionRect, UITextSmartDashesType, UITextSmartInsertDeleteType,
    UITextSmartQuotesType, UITextSpellCheckingType, UITextStorageDirection, UIView,
};

use super::with;
use crate::core::Core;
use crate::{Key, KeyCode, Mods, Point, Rect, TextKind, TextState, What, WindowId, apple};

define_class!(
    // SAFETY: UITextPosition is there to be subclassed. It has no Drop.
    #[unsafe(super(UITextPosition))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowTextPosition"]
    #[ivars = u32]
    struct Position;
);

define_class!(
    // SAFETY: UITextRange is there to be subclassed. It has no Drop.
    #[unsafe(super(UITextRange))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowTextRange"]
    #[ivars = Range<u32>]
    struct Span;

    impl Span {
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().is_empty()
        }

        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            position(self.mtm(), self.ivars().start)
        }

        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            position(self.mtm(), self.ivars().end)
        }
    }
);

struct Line {
    rect: Rect,
    first: bool,
    last: bool,
}

define_class!(
    // SAFETY: UITextSelectionRect is there to be subclassed. It has no Drop.
    #[unsafe(super(UITextSelectionRect))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowSelectionRect"]
    #[ivars = Line]
    struct Selected;

    impl Selected {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect {
            apple::cg_rect(self.ivars().rect)
        }

        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection {
            NSWritingDirection::Natural
        }

        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().first
        }

        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().last
        }

        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool {
            false
        }
    }
);

fn position(mtm: MainThreadMarker, at: u32) -> Retained<UITextPosition> {
    let this = Position::alloc(mtm).set_ivars(at);
    // SAFETY: the superclass's own init.
    let this: Retained<Position> = unsafe { msg_send![super(this), init] };
    this.into_super()
}

fn span(mtm: MainThreadMarker, range: Range<u32>) -> Retained<UITextRange> {
    let this = Span::alloc(mtm).set_ivars(range.start.min(range.end)..range.start.max(range.end));
    // SAFETY: the superclass's own init.
    let this: Retained<Span> = unsafe { msg_send![super(this), init] };
    this.into_super()
}

/// UIKit only has positions that it was given.
fn at(position: &UITextPosition) -> u32 {
    position.downcast_ref::<Position>().map_or(0, |position| *position.ivars())
}

fn of(range: &UITextRange) -> Range<u32> {
    range.downcast_ref::<Span>().map_or(0..0, |range| range.ivars().clone())
}

pub(super) struct Ivars {
    window: WindowId,
    kind: Cell<TextKind>,
    told: RefCell<Weak<ProtocolObject<dyn UITextInputDelegate>>>,
    tokenizer: OnceCell<Retained<UITextInputStringTokenizer>>,
}

define_class!(
    // SAFETY: UIView's subclassing notes ask only that some overrides call
    // super, which `resignFirstResponder` does. It has no Drop.
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "RiggingWindowText"]
    #[ivars = Ivars]
    pub(super) struct Text;

    // SAFETY: it asks nothing more.
    unsafe impl NSObjectProtocol for Text {}

    impl Text {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            self.state().is_some()
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: the superclass's own method.
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned {
                with(|ui, core| {
                    if !ui.focusing.get() {
                        core.end_text(self.ivars().window);
                    }
                });
            }
            resigned
        }

        // The view below has the fingers.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, _: CGPoint, _: Option<&UIEvent>) -> bool {
            false
        }
    }

    // SAFETY: the signatures are UIKit's.
    unsafe impl UITextInputTraits for Text {
        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            match self.ivars().kind.get() {
                TextKind::Prose | TextKind::Secret => UIKeyboardType::Default,
                TextKind::Code => UIKeyboardType::ASCIICapable,
                TextKind::Address => UIKeyboardType::URL,
                TextKind::Number => UIKeyboardType::NumbersAndPunctuation,
            }
        }

        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization(&self) -> UITextAutocapitalizationType {
            if self.is_prose() { UITextAutocapitalizationType::Sentences } else { UITextAutocapitalizationType::None }
        }

        #[unsafe(method(autocorrectionType))]
        fn autocorrection(&self) -> UITextAutocorrectionType {
            if self.is_prose() { UITextAutocorrectionType::Default } else { UITextAutocorrectionType::No }
        }

        #[unsafe(method(spellCheckingType))]
        fn spell_checking(&self) -> UITextSpellCheckingType {
            if self.is_prose() { UITextSpellCheckingType::Default } else { UITextSpellCheckingType::No }
        }

        #[unsafe(method(smartQuotesType))]
        fn smart_quotes(&self) -> UITextSmartQuotesType {
            if self.is_prose() { UITextSmartQuotesType::Default } else { UITextSmartQuotesType::No }
        }

        #[unsafe(method(smartDashesType))]
        fn smart_dashes(&self) -> UITextSmartDashesType {
            if self.is_prose() { UITextSmartDashesType::Default } else { UITextSmartDashesType::No }
        }

        #[unsafe(method(smartInsertDeleteType))]
        fn smart_insert_delete(&self) -> UITextSmartInsertDeleteType {
            if self.is_prose() { UITextSmartInsertDeleteType::Default } else { UITextSmartInsertDeleteType::No }
        }

        #[unsafe(method(inlinePredictionType))]
        fn inline_prediction(&self) -> UITextInlinePredictionType {
            if self.is_prose() { UITextInlinePredictionType::Default } else { UITextInlinePredictionType::No }
        }

        #[unsafe(method(isSecureTextEntry))]
        fn is_secure(&self) -> bool {
            self.ivars().kind.get() == TextKind::Secret
        }
    }

    // SAFETY: the signatures are UIKit's.
    unsafe impl UIKeyInput for Text {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            self.len() > 0
        }

        // The on-screen keyboard has no keys, only text. These two mean what
        // the keys do, so the program gets them as it would from a real one.
        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let text = apple::text(text);
            match text.as_str() {
                "\n" => self.press(KeyCode::ENTER, Key::Enter),
                "\t" => self.press(KeyCode::TAB, Key::Tab),
                _ => self.edit(|core, id| core.edit_text(id, |input| input.insert(&text, None))),
            }
        }

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            self.edit(|core, id| core.edit_text(id, |input| input.delete_back()));
        }
    }

    // SAFETY: the signatures are UIKit's.
    unsafe impl UITextInput for Text {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            self.ask(|core, id| core.text_in(id, of(range))).map(|(text, _)| NSString::from_str(&text))
        }

        #[unsafe(method(replaceRange:withText:))]
        fn replace(&self, range: &UITextRange, text: &NSString) {
            let text = apple::text(text);
            self.edit(|core, id| core.edit_text(id, |input| input.insert(&text, Some(of(range)))));
        }

        #[unsafe(method_id(selectedTextRange))]
        fn selected_range(&self) -> Option<Retained<UITextRange>> {
            self.state().map(|state| span(self.mtm(), state.selected))
        }

        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_range(&self, range: Option<&UITextRange>) {
            if let Some(range) = range {
                self.edit(|core, id| core.edit_text(id, |input| input.select(of(range))));
            }
        }

        #[unsafe(method_id(markedTextRange))]
        fn marked_range(&self) -> Option<Retained<UITextRange>> {
            self.state().and_then(|state| state.marked).map(|marked| span(self.mtm(), marked))
        }

        // The program draws its own marked text.
        #[unsafe(method_id(markedTextStyle))]
        fn marked_style(&self) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            None
        }

        #[unsafe(method(setMarkedTextStyle:))]
        fn set_marked_style(&self, _: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>) {}

        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selected: NSRange) {
            let text = text.map(apple::text).unwrap_or_default();
            let selected = apple::text_range(selected).unwrap_or(0..0);
            self.edit(|core, id| core.edit_text(id, |input| input.mark(&text, selected, None, None)));
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.edit(|core, id| core.edit_text(id, |input| input.finish()));
        }

        #[unsafe(method_id(beginningOfDocument))]
        fn beginning(&self) -> Retained<UITextPosition> {
            position(self.mtm(), 0)
        }

        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            position(self.mtm(), self.len())
        }

        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn range_between(&self, from: &UITextPosition, to: &UITextPosition) -> Option<Retained<UITextRange>> {
            Some(span(self.mtm(), at(from)..at(to)))
        }

        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_from(&self, from: &UITextPosition, by: NSInteger) -> Option<Retained<UITextPosition>> {
            self.along(at(from), by).map(|to| position(self.mtm(), to))
        }

        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_towards(&self, from: &UITextPosition, towards: UITextLayoutDirection, by: NSInteger) -> Option<Retained<UITextPosition>> {
            let from = at(from);
            let to = match towards {
                UITextLayoutDirection::Left => self.along(from, by.saturating_neg()),
                UITextLayoutDirection::Right => self.along(from, by),
                UITextLayoutDirection::Up => Some(self.lines_down(from, by.saturating_neg())),
                _ => Some(self.lines_down(from, by)),
            };
            to.map(|to| position(self.mtm(), to))
        }

        #[unsafe(method(comparePosition:toPosition:))]
        fn compare(&self, a: &UITextPosition, b: &UITextPosition) -> NSComparisonResult {
            match at(a).cmp(&at(b)) {
                Ordering::Less => NSComparisonResult::Ascending,
                Ordering::Equal => NSComparisonResult::Same,
                Ordering::Greater => NSComparisonResult::Descending,
            }
        }

        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset(&self, from: &UITextPosition, to: &UITextPosition) -> NSInteger {
            at(to) as NSInteger - at(from) as NSInteger
        }

        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.ivars().told.borrow().load()
        }

        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            self.ivars().told.replace(delegate.map(Weak::new).unwrap_or_default());
        }

        #[unsafe(method_id(tokenizer))]
        fn tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            let tokenizer = self.ivars().tokenizer.get_or_init(|| {
                // SAFETY: a responder with a text input. It is not retained.
                unsafe { UITextInputStringTokenizer::initWithTextInput(UITextInputStringTokenizer::alloc(self.mtm()), self) }
            });
            ProtocolObject::from_retained(tokenizer.clone())
        }

        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest(&self, range: &UITextRange, towards: UITextLayoutDirection) -> Option<Retained<UITextPosition>> {
            let range = of(range);
            let back = matches!(towards, UITextLayoutDirection::Left | UITextLayoutDirection::Up);
            Some(position(self.mtm(), if back { range.start } else { range.end }))
        }

        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extending(&self, from: &UITextPosition, towards: UITextLayoutDirection) -> Option<Retained<UITextRange>> {
            let back = matches!(towards, UITextLayoutDirection::Left | UITextLayoutDirection::Up);
            Some(span(self.mtm(), if back { 0..at(from) } else { at(from)..self.len() }))
        }

        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_direction(&self, _: &UITextPosition, _: UITextStorageDirection) -> NSWritingDirection {
            NSWritingDirection::Natural
        }

        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_direction(&self, _: NSWritingDirection, _: &UITextRange) {}

        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: &UITextRange) -> CGRect {
            self.rect_of(of(range)).map_or(CGRect::ZERO, |(rect, _)| apple::cg_rect(rect))
        }

        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, position: &UITextPosition) -> CGRect {
            self.rect_of(at(position)..at(position)).map_or(CGRect::ZERO, |(rect, _)| apple::cg_rect(rect))
        }

        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            self.lines(of(range))
        }

        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest(&self, to: CGPoint) -> Option<Retained<UITextPosition>> {
            self.index_at(apple::point(to)).map(|at| position(self.mtm(), at))
        }

        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_within(&self, to: CGPoint, range: &UITextRange) -> Option<Retained<UITextPosition>> {
            let range = of(range);
            self.index_at(apple::point(to)).map(|at| position(self.mtm(), at.clamp(range.start, range.end)))
        }

        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_at(&self, to: CGPoint) -> Option<Retained<UITextRange>> {
            self.index_at(apple::point(to)).map(|start| span(self.mtm(), start..(start + 1).min(self.len())))
        }
    }
);

impl Text {
    pub fn new(mtm: MainThreadMarker, window: WindowId, frame: CGRect) -> Retained<Self> {
        let ivars = Ivars { window, kind: Cell::default(), told: RefCell::default(), tokenizer: OnceCell::new() };
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: UIView's own init.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    pub fn set_kind(&self, kind: TextKind) {
        self.ivars().kind.set(kind);
    }

    /// The program changed it, not the keyboard.
    pub fn changed(&self, text: bool) {
        let Some(told) = self.ivars().told.borrow().load() else { return };
        let this = Some(ProtocolObject::from_ref(self));
        if text {
            told.textWillChange(this);
            told.textDidChange(this);
        }
        told.selectionWillChange(this);
        told.selectionDidChange(this);
    }

    fn is_prose(&self) -> bool {
        self.ivars().kind.get() == TextKind::Prose
    }

    fn ask<R>(&self, ask: impl FnOnce(&Core, WindowId) -> Option<R>) -> Option<R> {
        let mut answer = None;
        with(|_, core| answer = ask(core, self.ivars().window));
        answer
    }

    fn edit(&self, edit: impl FnOnce(&Core, WindowId)) {
        with(|_, core| edit(core, self.ivars().window));
    }

    fn press(&self, code: KeyCode, key: Key) {
        self.edit(|core, id| {
            for down in [true, false] {
                core.push(Some(id), Instant::now(), What::Key { code, key, down, repeat: false, mods: Mods::empty() });
            }
            core.touch();
        });
    }

    fn state(&self) -> Option<TextState> {
        self.ask(|core, id| core.text_state(id))
    }

    fn len(&self) -> u32 {
        self.state().map_or(0, |state| state.len)
    }

    fn rect_of(&self, range: Range<u32>) -> Option<(Rect, Range<u32>)> {
        self.ask(|core, id| core.with_text(id, |input| input.rect(range)))
    }

    fn index_at(&self, at: Point) -> Option<u32> {
        self.ask(|core, id| core.with_text(id, |input| input.index_at(at)))
    }

    /// None past either end, as UIKit wants.
    fn along(&self, from: u32, by: NSInteger) -> Option<u32> {
        let to = u32::try_from((from as NSInteger).checked_add(by)?).ok()?;
        (to <= self.len()).then_some(to)
    }

    fn lines_down(&self, from: u32, lines: NSInteger) -> u32 {
        let Some((caret, _)) = self.rect_of(from..from) else { return from };
        let y = caret.y + caret.height * (lines as f32 + 0.5);
        self.index_at(Point::new(caret.x, y)).unwrap_or(from)
    }

    fn lines(&self, range: Range<u32>) -> Retained<NSArray<UITextSelectionRect>> {
        let mut lines = vec![];
        let mut from = range.start;
        while from < range.end {
            let Some((rect, found)) = self.rect_of(from..range.end) else { break };
            // The text may have changed since the range was made.
            let last = found.end >= range.end || found.end <= from;
            let line = Selected::alloc(self.mtm()).set_ivars(Line { rect, first: from == range.start, last });
            // SAFETY: the superclass's own init.
            let line: Retained<Selected> = unsafe { msg_send![super(line), init] };
            lines.push(line.into_super());
            if last {
                break;
            }
            from = found.end;
        }
        NSArray::from_retained_slice(&lines)
    }
}
