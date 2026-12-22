//! A test-only transcription of the native tab rules the core's took over
//! (#441 step 4), so the core can be compared with them (tests.rs). Each
//! rule cites the C it transcribes, at `ba2b880af`. It goes once the
//! native callers have been on the core's rules for a release, as the
//! arrangement oracle did after #518.
use super::{Arrangement, Panel, PanelId};
use crate::suggested_layout::Axis;

/// Which tab close_tab selected after closing `closed`, its panel's
/// Selected View: the next one not filtered, else the nearest before it
/// (`shell_commands.c:950–972`). None when `closed` wasn't selected.
pub(crate) fn close_tab<T: PartialEq + Clone>(panel: &Panel<T>, closed: &T, hidden: &dyn Fn(&T) -> bool) -> Option<T> {
    if panel.selected.as_ref() != Some(closed) {
        return None;
    }
    let mut found_selected = false;
    let mut next_selected_tab = None;
    for n in &panel.tabs {
        if Some(n) == panel.selected.as_ref() {
            found_selected = true;
        } else if !hidden(n) {
            next_selected_tab = Some(n.clone());
            if found_selected {
                break;
            }
        }
    }
    next_selected_tab
}

/// Which tab closing a local section's View selected when it was selected:
/// the next, else the previous, filtered or not
/// (`uishell_local_groups.c:126–131`).
pub(crate) fn local_section_close<T: PartialEq + Clone>(panel: &Panel<T>, tab: &T) -> Option<T> {
    let i = panel.tabs.iter().position(|t| t == tab)?;
    if panel.selected.as_ref() != Some(tab) {
        return None;
    }
    panel.tabs.get(i + 1).or_else(|| i.checked_sub(1).map(|j| &panel.tabs[j])).cloned()
}

/// Which tab the workspace store selected when a Slot's previous instance
/// closed while selected: the previous, else the next, filtered or not
/// (`uishell_workspace_store.c:2078` and `:2365`).
pub(crate) fn store_close<T: PartialEq + Clone>(panel: &Panel<T>, tab: &T) -> Option<T> {
    let i = panel.tabs.iter().position(|t| t == tab)?;
    if panel.selected.as_ref() != Some(tab) {
        return None;
    }
    i.checked_sub(1).map(|j| &panel.tabs[j]).or_else(|| panel.tabs.get(i + 1)).cloned()
}

/// next_tab and prev_tab: the first tab not filtered going round from
/// `tab`, short of `tab` itself (`uishell_tab_neighbour`,
/// `shell_commands.c:743–753`).
pub(crate) fn tab_neighbour<T: PartialEq + Clone>(panel: &Panel<T>, tab: &T, next: bool, hidden: &dyn Fn(&T) -> bool) -> Option<T> {
    let selected = panel.tabs.iter().position(|t| t == tab)?;
    let n = panel.tabs.len();
    let mut t = selected;
    loop {
        t = if next { (t + 1) % n } else { (t + n - 1) % n };
        if t == selected {
            return None;
        }
        if !hidden(&panel.tabs[t]) {
            return Some(panel.tabs[t].clone());
        }
    }
}

/// move_tab_right and move_tab_left: the tab `tab` moved after (none:
/// first), or None when it stayed (`shell_commands.c:789–839`).
pub(crate) fn move_tab<T: PartialEq + Clone>(panel: &Panel<T>, tab: &T, right: bool, hidden: &dyn Fn(&T) -> bool) -> Option<Option<T>> {
    let filtered_tabs: Vec<&T> = panel.tabs.iter().filter(|t| !hidden(t)).collect();
    let (mut tab_prev2, mut tab_prev, mut tab_next) = (None, None, None);
    let (mut prev2, mut prev) = (None, None);
    for (i, n) in filtered_tabs.iter().enumerate() {
        let next = filtered_tabs.get(i + 1).copied();
        if *n == tab {
            (tab_prev2, tab_prev, tab_next) = (prev2, prev, next);
            break;
        }
        (prev2, prev) = (prev, Some(*n));
    }
    let mut new_prev = if right { tab_next } else { tab_prev2 };
    if new_prev == tab_prev && !filtered_tabs.is_empty() {
        new_prev = filtered_tabs.last().copied();
    }
    (new_prev != Some(tab)).then(|| new_prev.cloned())
}

/// rotate_panel_columns: the panel that moves after which, when the
/// nearest split above `panel` along X has more than one child
/// (`shell_commands.c:1234–1253`).
pub(crate) fn rotate_columns<T: PartialEq + Clone>(a: &Arrangement<T>, panel: PanelId) -> Option<(PanelId, PanelId)> {
    let path = a.path(panel.0)?;
    let mut parent = None;
    for depth in (0..path.len()).rev() {
        if a.axis_at(depth) == Axis::Row {
            parent = Some(a.at(&path[..depth]));
            break;
        }
    }
    let parent = parent?;
    (parent.children.len() > 1).then(|| (parent.children[0].id, parent.children[parent.children.len() - 1].id))
}
