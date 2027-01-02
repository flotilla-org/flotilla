//! A sidebar row's menu (wheelhouse-tables' `RowMenu`), as C draws it.
use super::*;
use crate::acts::{ActViews, WheelhouseAct};
use crate::tables::{nonnull, table_and_grid, WheelhouseTable};
use crate::tables_provider::WheelhouseTablesProvider;
use wheelhouse_core::item_actions::{MenuAction, MenuGroup};
use wheelhouse_tables::{Owner, RowMenu, Subject};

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
    /// WHEELHOUSE_INTENT_*, of its entity, or of `workspace` if it has one.
    pub is_act: u32,
    pub act: usize,
    /// 0 for an item that shows the terminal `slot` of `workspace`.
    pub intent: u32,
    /// The act has a form to open: it asks for something, or whether to.
    pub asks: u32,
    /// The workspace it is about; zero for none.
    pub workspace: WorkspaceIdView,
    pub slot: Text,
    /// What to ask before its intent; empty to go ahead.
    pub question: Text,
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
    fn new(menu: RowMenu) -> WheelhouseRowMenu {
        WheelhouseRowMenu { menu, acts: ActViews::default(), items: Vec::new() }
    }

    fn read(&mut self, sidebar: &Sidebar, owner: Owner) {
        if !self.menu.read(sidebar, owner) {
            return;
        }
        let acts = self.menu.acts();
        self.acts.fill(acts, &[]);
        self.items.clear();
        self.items.extend(self.menu.items().iter().map(|item| {
            let (mut workspace, mut slot) = (None, "");
            let (act, intent) = match &item.action {
                MenuAction::Open | MenuAction::OpenLink => (None, WHEELHOUSE_INTENT_ACTIVATE),
                MenuAction::OpenInSplit => (None, WHEELHOUSE_INTENT_OPEN_IN_SPLIT),
                MenuAction::CopyLink => (None, WHEELHOUSE_INTENT_COPY_SUBJECT_URL),
                MenuAction::Remove => (None, WHEELHOUSE_INTENT_REMOVE_ENDED),
                MenuAction::Verb(act) => (Some(*act), 0),
                MenuAction::GoTo { workspace: of, slot: key } => {
                    (workspace, slot) = (Some(*of), key);
                    (None, 0)
                }
                MenuAction::CloseAnyway(of) => {
                    workspace = Some(*of);
                    (None, WHEELHOUSE_INTENT_CLOSE_WORKSPACE)
                }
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
                workspace: workspace_view(workspace),
                slot: Text::borrowed(slot),
                question: Text::borrowed(item.question.as_deref().unwrap_or_default()),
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
            Ok(WheelhouseRowMenu::new(RowMenu::open(&h.sidebar, &entity)))
        })
    };
    menu.map_or(ptr::null_mut(), |menu| Box::into_raw(Box::new(menu)))
}

/// As wheelhouse_row_menu_open, of a table's row, whose subject is `address`,
/// a `kind`. `opens` is 1 when a click on the row opens something.
///
/// # Safety
/// The texts are valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_open_in_table(
    kind: Text,
    address: Text,
    opens: u32,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseRowMenu {
    // SAFETY: the caller's contract.
    let subject = unsafe { pure(error_out, || Ok(Subject { kind: kind.read()?, address: address.read()? })) };
    let menu = subject.map(|subject| WheelhouseRowMenu::new(RowMenu::open_in_table(subject, opens != 0)));
    menu.map_or(ptr::null_mut(), |menu| Box::into_raw(Box::new(menu)))
}

/// What the menu holds now. Read each frame it is open: with nothing changed
/// it allocates nothing. `table` is that of a table's row, NULL while nothing
/// reads it, and `in_table` says whether it is one's: `provider` is then not
/// asked.
///
/// # Safety
/// The handles are NULL or live; `out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_row_menu_read(
    menu: *mut WheelhouseRowMenu,
    h: *mut WheelhouseCore,
    provider: *const WheelhouseTablesProvider,
    in_table: u32,
    table: *mut WheelhouseTable,
    out: *mut WheelhouseRowMenuView,
) -> u32 {
    // SAFETY: the caller's contract.
    let (Some(menu), Some(out)) = (unsafe { (menu.as_mut(), out.as_mut()) }) else { return 0 };
    let read = unsafe {
        run(h, ptr::null_mut(), |h| {
            let owner = match in_table {
                0 => Owner::Fleet(provider.as_ref().map(|provider| &*provider.provider)),
                _ => Owner::Table(table.as_ref().map(|table| &*table.table)),
            };
            menu.read(&h.sidebar, owner);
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
/// over the connection its provider's tables are read on, or for a table's row
/// `table`'s. The row says how it
/// goes, and why it was refused if it was. Its answer comes with a later poll,
/// from wheelhouse_tables_provider_answer, with this `window` and its core's
/// request; a table's, with a later wheelhouse_table_settle for this `window`. `drafts` are the drafts dropped once it is done. 0, with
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
    in_table: u32,
    table: *mut WheelhouseTable,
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
            let texts =
                |texts: *const Text, len| slice(texts, len)?.iter().map(|text| text.read()).collect::<Result<Vec<String>, String>>();
            let (given, drafts) = (texts(given, given_len)?, texts(drafts, drafts_len)?);
            let unread = "it was read from no fleet this Dashboard is connected to";
            if in_table != 0 {
                let (t, grid) = table_and_grid(table).ok_or(unread)?;
                return menu.menu.run_in_table(&mut t.table, grid, window, act, &given, drafts);
            }
            let provider = provider.as_mut().ok_or(unread)?;
            let asked = menu.menu.run(&mut h.sidebar, act, &given, drafts)?;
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
