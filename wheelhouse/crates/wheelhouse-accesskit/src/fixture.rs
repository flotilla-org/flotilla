//! Walks as the UI gives them, from a description of a window: the records
//! and everything they point at, owned here as the frame arena would own
//! them.
use hegel::generators as gs;
use hegel::TestCase;

use crate::records::*;

const VISIBLE: u32 = 1;

#[derive(Clone, Debug)]
pub struct Tab {
    pub key: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Panel {
    pub number: u64,
    pub tabs: Vec<Tab>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub name: String,
    pub depth: u32,
    pub expanded: Option<bool>,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub struct Palette {
    /// Keys and names; a key may repeat.
    pub items: Vec<(String, String)>,
    pub highlighted: Option<usize>,
}

/// One window: a workspace of panels, a sidebar region of rows, maybe the
/// palette, and the overview's tiles.
#[derive(Clone, Debug)]
pub struct Window {
    pub id: u8,
    pub title: String,
    pub active: bool,
    pub workspace: u8,
    pub panels: Vec<Panel>,
    /// The panel with the keyboard: its selected View is focused.
    pub focused: Option<usize>,
    pub rows: Vec<Row>,
    pub palette: Option<Palette>,
    pub tiles: Vec<(u8, String)>,
    pub card: bool,
    pub width: f32,
    pub scale: f32,
}

impl Window {
    pub fn id_string(&self) -> String {
        let mut s = String::new();
        Parts { id: [self.id; 16], ..Parts::default() }.write_id(WINDOW, &mut s).unwrap();
        s
    }
}

/// A window's records, parents first, and what they point at.
pub struct Walk {
    pub records: Vec<Record>,
    texts: Vec<Box<str>>,
    // Boxed: the records point into each one, which growing the Vec mustn't move.
    #[allow(clippy::vec_box)]
    props: Vec<Box<Props>>,
    lists: Vec<Box<[Text]>>,
}

fn props() -> Props {
    Props {
        durable: 1,
        has_role: 0,
        role: 0,
        has_depth: 0,
        depth: 0,
        entity_provider: Text::EMPTY,
        entity_kind: Text::EMPTY,
        entity_id: Text::EMPTY,
        has_workspace: 0,
        workspace: [0; 16],
        has_query: 0,
        query: Text::EMPTY,
        items: std::ptr::null(),
        item_count: 0,
        has_screen: 0,
        screen_x: 0.0,
        screen_y: 0.0,
        scale: 0.0,
        placeholder: Text::EMPTY,
        placeholder_color: 0,
        has_expanded: 0,
        expanded: 0,
        item_names: std::ptr::null(),
        item_highlighted: 0,
    }
}

impl Walk {
    fn text(&mut self, s: &str) -> Text {
        let owned: Box<str> = s.into();
        let t = Text::borrow(&owned);
        self.texts.push(owned);
        t
    }

    fn props(&mut self, p: Props) -> *const Props {
        let owned = Box::new(p);
        let at: *const Props = &*owned;
        self.props.push(owned);
        at
    }

    fn list(&mut self, items: Vec<Text>) -> *const Text {
        let owned = items.into_boxed_slice();
        let at = owned.as_ptr();
        self.lists.push(owned);
        at
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        kind: u32,
        owner: u32,
        id: u8,
        key: &str,
        number: u64,
        row: &str,
        name: &str,
        parent: usize,
        at: [f32; 4],
        state: u32,
        props: *const Props,
    ) -> usize {
        let key = self.text(key);
        let row = self.text(row);
        let name = self.text(name);
        self.records.push(Record {
            kind,
            id: IdParts { view: View { owner, id: [id; 16], key, previous: 0 }, number, row, other: [0; 16] },
            name,
            parent,
            x0: at[0],
            y0: at[1],
            x1: at[2],
            y1: at[3],
            state: state | VISIBLE,
            props,
        });
        self.records.len() - 1
    }

    pub fn of(w: &Window) -> Walk {
        let mut walk = Walk { records: Vec::new(), texts: Vec::new(), props: Vec::new(), lists: Vec::new() };
        let window_props = walk.props(Props { has_screen: 1, scale: w.scale, ..props() });
        let win = walk.push(
            WINDOW,
            0,
            w.id,
            "",
            0,
            "",
            &w.title,
            ROOT,
            [0.0, 0.0, w.width, 600.0],
            if w.active { ACTIVE } else { 0 },
            window_props,
        );
        let ws = walk.push(WORKSPACE, 0, w.workspace, "", 0, "", "work", win, [0.0, 0.0, w.width, 600.0], SELECTED, std::ptr::null());
        for (p, panel) in w.panels.iter().enumerate() {
            let x = 300.0 + p as f32 * 100.0;
            let focused = w.focused == Some(p);
            let pi = walk.push(
                PANEL,
                OWNER_WORKSPACE,
                w.workspace,
                "",
                panel.number,
                "",
                "",
                ws,
                [x, 30.0, x + 100.0, 600.0],
                if focused { ACTIVE } else { 0 },
                std::ptr::null(),
            );
            if let Some(tab) = panel.tabs.get(panel.selected) {
                let state = SELECTED | if focused { FOCUSED } else { 0 };
                walk.push(
                    VIEW,
                    OWNER_WORKSPACE,
                    w.workspace,
                    &tab.key,
                    0,
                    "",
                    "",
                    pi,
                    [x, 60.0, x + 100.0, 600.0],
                    state,
                    std::ptr::null(),
                );
            }
            let strip = walk.push(
                TAB_STRIP,
                OWNER_WORKSPACE,
                w.workspace,
                "",
                panel.number,
                "",
                "",
                ws,
                [x, 30.0, x + 100.0, 60.0],
                0,
                std::ptr::null(),
            );
            for (t, tab) in panel.tabs.iter().enumerate() {
                let tx = x + t as f32 * 10.0;
                let state = if t == panel.selected { SELECTED } else { 0 };
                walk.push(
                    TAB,
                    OWNER_WORKSPACE,
                    w.workspace,
                    &tab.key,
                    0,
                    "",
                    &tab.label,
                    strip,
                    [tx, 30.0, tx + 10.0, 60.0],
                    state,
                    std::ptr::null(),
                );
            }
        }
        // A region drawn in two pieces, its header and its body.
        walk.push(SECTION, 0, w.id, ".section:workspaces", 0, "", "Workspaces", win, [0.0, 30.0, 280.0, 50.0], 0, std::ptr::null());
        let body =
            walk.push(SECTION, 0, w.id, ".section:workspaces", 0, "", "Workspaces", win, [0.0, 50.0, 280.0, 500.0], 0, std::ptr::null());
        for (r, row) in w.rows.iter().enumerate() {
            let y = 50.0 + r as f32 * 20.0;
            let p = walk.props(Props {
                has_depth: 1,
                depth: row.depth,
                has_expanded: u32::from(row.expanded.is_some()),
                expanded: u32::from(row.expanded == Some(true)),
                ..props()
            });
            let state = if row.selected { SELECTED } else { 0 };
            walk.push(ROW, 0, w.id, ".section:workspaces", 0, &row.key, &row.name, body, [0.0, y, 280.0, y + 20.0], state, p);
        }
        if w.card {
            walk.push(CARD, 0, w.id, "card-1", 0, "", "", win, [10.0, 10.0, 50.0, 50.0], 0, std::ptr::null());
        }
        if let Some(palette) = &w.palette {
            let keys = palette.items.iter().map(|(k, _)| walk.text(k)).collect();
            let names = palette.items.iter().map(|(_, n)| walk.text(n)).collect();
            let (items, item_names) = (walk.list(keys), walk.list(names));
            let p = walk.props(Props {
                durable: 0,
                has_query: 1,
                items,
                item_names,
                item_count: palette.items.len(),
                item_highlighted: palette.highlighted.map_or(0, |h| h + 1),
                ..props()
            });
            walk.push(OVERLAY, 0, w.id, "query", 0, "", "", win, [400.0, 60.0, 700.0, 300.0], FOCUSED, p);
        }
        for (t, (workspace, name)) in w.tiles.iter().enumerate() {
            let x = t as f32 * 50.0;
            walk.push(TILE, 0, w.id, "", 0, "", name, win, [x, 0.0, x + 40.0, 40.0], 0, std::ptr::null());
            let last = walk.records.len() - 1;
            walk.records[last].id.other = [*workspace; 16];
        }
        walk
    }
}

/// A window with one of everything: two tabs, a group row and a row in
/// it, the palette with a repeated item, a card and a tile.
pub fn example() -> Window {
    Window {
        id: 1,
        title: "Wheelhouse".into(),
        active: true,
        workspace: 9,
        panels: vec![Panel {
            number: 1,
            tabs: vec![Tab { key: "u:1".into(), label: "build".into() }, Tab { key: "u:2".into(), label: "tests".into() }],
            selected: 1,
        }],
        focused: Some(0),
        rows: vec![
            Row { key: "1:a".into(), name: "group".into(), depth: 0, expanded: Some(true), selected: false },
            Row { key: "1:b".into(), name: "work".into(), depth: 1, expanded: None, selected: true },
        ],
        palette: Some(Palette {
            items: vec![
                ("command/split_panel".into(), "Split Panel".into()),
                ("command/close_tab".into(), "Close Tab".into()),
                ("command/split_panel".into(), "Split Panel".into()),
            ],
            highlighted: Some(1),
        }),
        tiles: vec![(10, "other".into())],
        card: true,
        width: 900.0,
        scale: 2.0,
    }
}

fn word(tc: &TestCase, words: &[&str]) -> String {
    words[tc.draw(gs::integers::<usize>().max_value(words.len() - 1))].to_owned()
}

/// A window of up to three panels of up to three tabs (none too), up to
/// five rows at depths 0 to 2 with and without disclosures, the palette or
/// not with up to five items whose keys collide, a card or not, up to three
/// tiles, and a scale of 1 or 2. Names come from a few words, so they
/// change between draws often enough to matter.
pub fn draw_window(tc: &TestCase, id: u8) -> Window {
    let names = ["a", "b", "build", "tests"];
    let panels = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|p| {
            let tabs: Vec<Tab> = (0..tc.draw(gs::integers::<usize>().max_value(3)))
                .map(|t| Tab { key: format!("u:{}", p * 3 + t + 1), label: word(tc, &names) })
                .collect();
            let selected = tc.draw(gs::integers::<usize>().max_value(tabs.len().saturating_sub(1)));
            Panel { number: p as u64 + 1, tabs, selected }
        })
        .collect::<Vec<_>>();
    let focused = if panels.is_empty() || tc.draw(gs::booleans()) {
        None
    } else {
        Some(tc.draw(gs::integers::<usize>().max_value(panels.len() - 1)))
    };
    let rows = (0..tc.draw(gs::integers::<usize>().max_value(5)))
        .map(|r| Row {
            key: format!("1:p{r}"),
            name: word(tc, &names),
            depth: tc.draw(gs::integers::<u32>().max_value(2)),
            expanded: if tc.draw(gs::booleans()) { Some(tc.draw(gs::booleans())) } else { None },
            selected: tc.draw(gs::booleans()),
        })
        .collect();
    let palette = tc.draw(gs::booleans()).then(|| {
        let items: Vec<(String, String)> = (0..tc.draw(gs::integers::<usize>().max_value(5)))
            .map(|_| {
                let command = word(tc, &["split_panel", "close_tab", "open"]);
                (format!("command/{command}"), word(tc, &names))
            })
            .collect();
        let highlighted = if items.is_empty() || tc.draw(gs::booleans()) {
            None
        } else {
            Some(tc.draw(gs::integers::<usize>().max_value(items.len() - 1)))
        };
        Palette { items, highlighted }
    });
    let tiles = (0..tc.draw(gs::integers::<u8>().max_value(3))).map(|t| (t + 10, word(tc, &names))).collect();
    Window {
        id,
        title: word(tc, &["Wheelhouse", "Wheelhouse — work"]),
        active: tc.draw(gs::booleans()),
        workspace: 9,
        panels,
        focused,
        rows,
        palette,
        tiles,
        card: tc.draw(gs::booleans()),
        width: if tc.draw(gs::booleans()) { 900.0 } else { 1200.0 },
        scale: if tc.draw(gs::booleans()) { 1.0 } else { 2.0 },
    }
}
