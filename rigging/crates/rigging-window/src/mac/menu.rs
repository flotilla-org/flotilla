//! The menu bar and text menus, and who gets the keys while one is open.
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

use super::{Mac, keys};
use crate::{MenuItem, Mods, Point, WindowId};

pub(super) struct TextMenu {
    pub menu: Retained<NSMenu>,
    pub window: WindowId,
    pub at: Point,
}

impl Mac {
    pub(super) fn menu_bar(&self, items: &[MenuItem]) {
        let bar = self.menu(items, 0, "");
        if self.tracking.get() {
            // The one in use stays until it is let go; the newest replaces it.
            self.next_bar.replace(Some(bar));
        } else {
            self.app.setMainMenu(Some(&bar));
        }
    }

    /// The items at `level` from the front of `items`, with what is below them.
    pub(super) fn menu(&self, items: &[MenuItem], level: u8, title: &str) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(self.mtm), &NSString::from_str(title));
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*self.delegate)));
        for (index, item) in items.iter().enumerate() {
            if item.level != level {
                if item.level < level {
                    break;
                }
                continue;
            }
            let below = &items[index + 1..];
            let has_menu = level == 0 || below.first().is_some_and(|next| next.level > level);
            if item.title.is_empty() && !has_menu {
                menu.addItem(&NSMenuItem::separatorItem(self.mtm));
                continue;
            }
            let native = self.menu_item(item, has_menu);
            menu.addItem(&native);
            if has_menu {
                native.setSubmenu(Some(&self.menu(below, level + 1, item.title)));
            }
        }
        menu
    }

    fn menu_item(&self, item: &MenuItem, has_menu: bool) -> Retained<NSMenuItem> {
        let (mut equivalent, mut mods) = (None, Mods::empty());
        if let Some((key, with)) = item.key {
            (equivalent, mods) = (keys::equivalent(key), with);
        }
        // AppKit can show a small letter with Shift, but matches a queued key
        // press only with the capital.
        if let Some(letter) = equivalent.filter(|c| mods.contains(Mods::SHIFT) && c.is_ascii_lowercase()) {
            equivalent = Some(letter.to_ascii_uppercase());
            mods.remove(Mods::SHIFT);
        }
        let mut flags = NSEventModifierFlags::empty();
        flags.set(NSEventModifierFlags::Control, mods.contains(Mods::CTRL));
        flags.set(NSEventModifierFlags::Command, mods.contains(Mods::SUPER));
        flags.set(NSEventModifierFlags::Shift, mods.contains(Mods::SHIFT));
        flags.set(NSEventModifierFlags::Option, mods.contains(Mods::ALT));
        let equivalent = equivalent.map(String::from).unwrap_or_default();
        let action = (!has_menu).then_some(sel!(itemChosen:));
        let new: Allocated<NSMenuItem> = NSMenuItem::alloc(self.mtm);
        // SAFETY: the target below has the action, and takes a menu item.
        let native = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(new, &NSString::from_str(item.title), action, &NSString::from_str(&equivalent))
        };
        native.setKeyEquivalentModifierMask(flags);
        native.setEnabled(item.enabled);
        native.setState(if item.checked { NSControlStateValueOn } else { NSControlStateValueOff });
        native.setTag(item.command as isize);
        if !has_menu {
            let target: &AnyObject = &self.delegate;
            // SAFETY: as above. The delegate lives as long as the layer, which
            // takes its menus down with it.
            unsafe { native.setTarget(Some(target)) };
        }
        native
    }

    /// Opens the text menu asked for, and returns once it has closed.
    pub(super) fn open_text_menu(&self) {
        let Some(TextMenu { menu, window, at }) = self.text_menu.take() else { return };
        let Some(native) = self.get(window) else { return };
        self.menu_window.set(Some(window));
        self.open_text_menu.replace(Some(menu.clone()));
        let height = native.view.bounds().size.height;
        let at = objc2_foundation::NSPoint::new(at.x.into(), height - f64::from(at.y));
        menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&native.view));
        self.open_text_menu.take();
        self.cancel_press(window);
    }

    pub(super) fn is_ours(&self, menu: Option<&AnyObject>) -> bool {
        let Some(menu) = menu else { return false };
        let same = |ours: &NSMenu| std::ptr::eq(menu, <NSMenu as AsRef<AnyObject>>::as_ref(ours));
        self.app.mainMenu().is_some_and(|bar| same(&bar)) || self.open_text_menu.borrow().as_ref().is_some_and(|open| same(open))
    }

    pub(super) fn menu_opened(&self) {
        if self.menu_window.get().is_none() {
            self.menu_window.set(self.target());
        }
        if !self.menu_told.replace(true)
            && let Some(core) = self.core.upgrade()
        {
            core.tell(self.menu_window.get(), crate::What::MenuOpened);
        }
    }

    pub(super) fn tracking_ended(&self) {
        self.tracking.set(false);
        self.menu_window.set(None);
        if let Some(bar) = self.next_bar.take() {
            self.app.setMainMenu(Some(&bar));
        }
        self.wake();
    }
}

pub(super) fn use_our_keys(mtm: MainThreadMarker) {
    // The program's own keys are on its menus, not ones the user gave the
    // items in System Settings.
    NSMenuItem::setUsesUserKeyEquivalents(false, mtm);
}
