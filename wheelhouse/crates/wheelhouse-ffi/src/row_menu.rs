//! A sidebar row's menu (wheelhouse-tables' `RowMenu`), as C draws it.
use super::*;
use crate::acts::{ActViews, WheelhouseAct};
use crate::tables::nonnull;
use crate::tables_provider::WheelhouseTablesProvider;
use wheelhouse_core::item_actions::{MenuAction, MenuGroup, Opening};
use wheelhouse_tables::RowMenu;

/// The groups of a row's menu, in order, with a rule between them.
pub const WHEELHOUSE_ROW_MENU_OPENINGS: u32 = 0;
pub const WHEELHOUSE_ROW_MENU_VERBS: u32 = 1;
pub const WHEELHOUSE_ROW_MENU_LINK: u32 = 2;
/// Its owner's verbs that destroy something.
pub const WHEELHOUSE_ROW_MENU_DESTRUCTIVE: u32 = 3;
/// What only this Wheelhouse forgets.
pub const WHEELHOUSE_ROW_MENU_HERE: u32 = 4;

/// Something the menu offers: an intent on its entity, or one of its acts.
#[repr(C)]
pub struct WheelhouseRowMenuItem {
    pub label: Text,
    /// WHEELHOUSE_ROW_MENU_*.
    pub group: u32,
    /// It is `act`, an index into the menu's acts; else `intent`, a
    /// WHEELHOUSE_INTENT_*, of its entity.
    pub is_act: u32,
    pub act: usize,
    pub intent: u32,
    /// The act has a form to open: it asks for something, or whether to.
    pub asks: u32,
}

/// A row's menu, borrowed until the next wheelhouse_row_menu_read of it.
#[repr(C)]
pub struct WheelhouseRowMenuView {
    /// What it acts on: what the row stands for.
    pub entity: EntityView,
    pub items: *const WheelhouseRowMenuItem,
    pub items_len: usize,
    pub acts: *const WheelhouseAct,
    pub acts_len: usize,
    /// Why its owner's acts aren't known yet; empty once they are.
    pub wait: Text,
}

pub struct WheelhouseRowMenu {
    menu: RowMenu,
    acts: ActViews,
    items: Vec<WheelhouseRowMenuItem>,
}

impl WheelhouseRowMenu {
    fn read(&mut self, sidebar: &Sidebar, provider: Option<&WheelhouseTablesProvider>) {
        if !self.menu.read(sidebar, provider.map(|provider| &*provider.provider)) {
            return;
        }
        let acts = self.menu.acts();
        self.acts.fill(acts, &[]);
        self.items.clear();
        self.items.extend(self.menu.items().iter().map(|item| {
            let (act, intent) = match item.action {
                MenuAction::Open(Opening::Best) | MenuAction::OpenLink => (None, WHEELHOUSE_INTENT_ACTIVATE),
                MenuAction::Open(Opening::OwnWorkspace) => (None, WHEELHOUSE_INTENT_OPEN_OWN_WORKSPACE),
                MenuAction::Open(Opening::InSplit) => (None, WHEELHOUSE_INTENT_OPEN_IN_SPLIT),
                MenuAction::CopyLink => (None, WHEELHOUSE_INTENT_COPY_SUBJECT_URL),
                MenuAction::Remove => (None, WHEELHOUSE_INTENT_REMOVE_ENDED),
                MenuAction::Verb(act) => (Some(act), 0),
            };
            WheelhouseRowMenuItem {
                label: Text::borrowed(&item.label),
                group: match item.group {
                    MenuGroup::Openings => WHEELHOUSE_ROW_MENU_OPENINGS,
                    MenuGroup::Verbs => WHEELHOUSE_ROW_MENU_VERBS,
                    MenuGroup::Link => WHEELHOUSE_ROW_MENU_LINK,
                    MenuGroup::Destructive => WHEELHOUSE_ROW_MENU_DESTRUCTIVE,
                    MenuGroup::Here => WHEELHOUSE_ROW_MENU_HERE,
                },
                is_act: act.is_some() as u32,
                act: act.unwrap_or(0),
                intent,
                asks: act.is_some_and(|act| acts[act].asks()) as u32,
            }
        }));
    }
}

/// The menu of a row presenting `entity`, about to open. `provider`, NULL for
/// none, is the tables provider of the entity's subscription, which reads what
/// its fleet's verbs are if it hasn't. Release it with
/// wheelhouse_row_menu_close.
///
/// # Safety
/// `provider` is NULL or a live handle; `entity` is valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_open(
    h: *mut WheelhouseCore,
    provider: *mut WheelhouseTablesProvider,
    entity: EntityView,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseRowMenu {
    // SAFETY: the caller's contract.
    let menu = unsafe {
        run(h, error_out, |h| {
            let entity = entity.read()?;
            if let Some(provider) = provider.as_mut() {
                provider.provider.read_verbs();
            }
            Ok(WheelhouseRowMenu { menu: RowMenu::open(&h.sidebar, &entity), acts: ActViews::default(), items: Vec::new() })
        })
    };
    menu.map_or(ptr::null_mut(), |menu| Box::into_raw(Box::new(menu)))
}

/// What the menu holds now. Read each frame it is open: with nothing changed
/// it allocates nothing.
///
/// # Safety
/// The handles are NULL or live; `out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_read(
    menu: *mut WheelhouseRowMenu,
    h: *mut WheelhouseCore,
    provider: *const WheelhouseTablesProvider,
    out: *mut WheelhouseRowMenuView,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(menu), Some(out)) = (unsafe { (menu.as_mut(), out.as_mut()) }) else { return 0 };
    let read = unsafe {
        run(h, ptr::null_mut(), |h| {
            menu.read(&h.sidebar, provider.as_ref());
            Ok(())
        })
    };
    if read.is_none() {
        return 0;
    }
    let acts = menu.acts.acts();
    *out = WheelhouseRowMenuView {
        entity: EntityView::of(menu.menu.entity()),
        items: nonnull(&menu.items),
        items_len: menu.items.len(),
        acts: nonnull(acts),
        acts_len: acts.len(),
        wait: Text::borrowed(menu.menu.wait()),
    };
    1
}

/// Runs act `act` of the menu with a text for each of its fields, in order,
/// over the connection its provider's tables are read on. The row says how it
/// goes, and why it was refused if it was. Its answer comes with a later poll,
/// from wheelhouse_tables_provider_answer, with this `window` and its core's
/// request. `drafts` are the drafts dropped once it is done. 0, with
/// `error_out` set, when nothing ran: the error says what can't be sent as it
/// is.
///
/// # Safety
/// The handles are NULL or live; the texts are valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_run(
    menu: *const WheelhouseRowMenu,
    h: *mut WheelhouseCore,
    provider: *mut WheelhouseTablesProvider,
    act: usize,
    given: *const Text,
    given_len: usize,
    drafts: *const Text,
    drafts_len: usize,
    window: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    // SAFETY: the caller's contract.
    let ran = unsafe {
        run(h, error_out, |h| {
            let menu = menu.as_ref().ok_or("no menu")?;
            let provider = provider.as_mut().ok_or("it was read from no fleet this Dashboard is connected to")?;
            let texts =
                |texts: *const Text, len| slice(texts, len)?.iter().map(|text| text.read()).collect::<Result<Vec<String>, String>>();
            let asked = menu.menu.run(&mut h.sidebar, act, &texts(given, given_len)?, texts(drafts, drafts_len)?)?;
            provider.provider.run(window, asked);
            Ok(())
        })
    };
    ran.is_some() as u32
}

/// # Safety
/// `menu` is NULL or a live handle, not used again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_close(menu: *mut WheelhouseRowMenu) {
    if !menu.is_null() {
        // SAFETY: the caller's contract.
        drop(unsafe { Box::from_raw(menu) });
    }
}

/// The person has read why the last verb on the entity was refused: its row
/// says it no longer.
///
/// # Safety
/// `entity` is valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_clear_refusal(h: *mut WheelhouseCore, entity: EntityView, error_out: *mut *mut c_char) -> u32 {
    // SAFETY: the caller's contract.
    let cleared = unsafe {
        run(h, error_out, |h| {
            let entity = h.sidebar.presented_entity(&entity.read()?);
            h.sidebar.clear_refusal(&entity);
            Ok(())
        })
    };
    cleared.is_some() as u32
}
