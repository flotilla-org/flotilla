use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypeString};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::{Board, Unsupported};

fn board(board: Board) -> Retained<NSPasteboard> {
    match board {
        Board::Clipboard => NSPasteboard::generalPasteboard(),
        Board::Selection => NSPasteboard::pasteboardWithName(&NSString::from_str("com.mitchellh.ghostty.selection")),
    }
}

pub(super) fn copy(to: Board, text: &str, html: &str) -> Result<(), Unsupported> {
    let board = board(to);
    board.clearContents();
    // SAFETY: constants of AppKit's.
    let (plain, rich) = unsafe { (NSPasteboardTypeString, NSPasteboardTypeHTML) };
    if !text.is_empty() {
        board.setString_forType(&NSString::from_str(text), plain);
    }
    if !html.is_empty() {
        board.setString_forType(&NSString::from_str(html), rich);
    }
    Ok(())
}

pub(super) fn paste(from: Board, into: &mut String) -> bool {
    // SAFETY: a constant of AppKit's.
    let text = board(from).stringForType(unsafe { NSPasteboardTypeString });
    if let Some(text) = &text {
        into.push_str(&text.to_string());
    }
    text.is_some()
}

pub(super) fn has_text(from: Board) -> bool {
    // SAFETY: a constant of AppKit's.
    board(from).availableTypeFromArray(&NSArray::from_slice(&[unsafe { NSPasteboardTypeString }])).is_some()
}

pub(super) fn has_files(board: &NSPasteboard) -> bool {
    // SAFETY: a constant of AppKit's.
    board.availableTypeFromArray(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }])).is_some()
}

/// Each file's path, with a zero byte after it.
pub(super) fn files(board: &NSPasteboard, into: &mut String) {
    let Some(items) = board.pasteboardItems() else { return };
    for item in items {
        // SAFETY: a constant of AppKit's.
        let Some(url) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) else { continue };
        let Some(path) = NSURL::URLWithString(&url).filter(|url| url.isFileURL()).and_then(|url| url.path()) else { continue };
        into.push_str(&path.to_string());
        into.push('\0');
    }
}
