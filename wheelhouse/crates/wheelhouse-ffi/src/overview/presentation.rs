//! Per-window document editing and displayed choices. See docs/design/overview-rust.md.
use super::*;
use wheelhouse_core::overview::document::{Book, Caption, Field};

#[repr(C)]
pub struct WheelhousePresentationRow {
    pub title: Text,
    pub profile: Text,
    pub count: usize,
    pub edited: u32,
}
#[repr(C)]
pub struct WheelhouseCaption {
    pub parent: u64,
    pub children_layout: u32,
    pub id: u64,
    pub depth: usize,
    pub path: Text,
    pub text: Text,
    pub rect: WheelhouseOverviewRect,
    pub group: usize,
}

pub const WHEELHOUSE_PRESENTATION_WORKSPACES: u32 = 15;
pub const WHEELHOUSE_PRESENTATION_RESUME: u32 = 16;
pub const WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL: u32 = 18;
pub const WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE: u32 = 17;
pub const WHEELHOUSE_PRESENTATION_SELECT: u32 = 14;
pub const WHEELHOUSE_PRESENTATION_DEFAULTS: u32 = 19;
pub const WHEELHOUSE_PRESENTATION_LOAD: u32 = 1;
pub const WHEELHOUSE_PRESENTATION_NEXT: u32 = 2;
pub const WHEELHOUSE_PRESENTATION_PREV: u32 = 3;
pub const WHEELHOUSE_PRESENTATION_REVERT: u32 = 4;
pub const WHEELHOUSE_PRESENTATION_UPDATE: u32 = 5;
pub const WHEELHOUSE_PRESENTATION_COPY: u32 = 6;
pub const WHEELHOUSE_PRESENTATION_ADD: u32 = 7;
pub const WHEELHOUSE_PRESENTATION_REMOVE: u32 = 8;
pub const WHEELHOUSE_PRESENTATION_EARLIER: u32 = 9;
pub const WHEELHOUSE_PRESENTATION_FIELD: u32 = 10;
pub const WHEELHOUSE_PRESENTATION_PROFILE: u32 = 11;
pub const WHEELHOUSE_PRESENTATION_LOCAL: u32 = 12;
pub const WHEELHOUSE_PRESENTATION_INHERIT: u32 = 13;

/// Apply before borrowing the overview frame. Failed loads leave the previous book intact.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_edit(
    h: *mut WheelhouseCore,
    op: u32,
    row: usize,
    group: u64,
    json: Text,
    now: f64,
    error: *mut *mut c_char,
) -> u32 {
    run(h, error, |h| {
        if op == WHEELHOUSE_PRESENTATION_DEFAULTS {
            h.presentation_book = Some(Book::builtin()?);
        } else if op == WHEELHOUSE_PRESENTATION_LOAD {
            h.presentation_book = Some(Book::read(json.borrow()?)?);
        }
        let b = h.presentation_book.as_mut().ok_or("No presentation")?;
        match op {
            WHEELHOUSE_PRESENTATION_DEFAULTS | WHEELHOUSE_PRESENTATION_LOAD | WHEELHOUSE_PRESENTATION_RESUME => {}
            WHEELHOUSE_PRESENTATION_WORKSPACES => {
                h.overview.set_document(None, now);
                return Ok(1);
            }
            WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL => {
                if !h.overview.layout().groups.iter().any(|g| g.id == group) && !h.overview.captions().iter().any(|c| c.id == group) {
                    return Err("Group no longer visible".into());
                }
                let name = h.resolved_presentation.inner.get(row).ok_or("Unknown member profile")?;
                b.choose_local(group, name)?;
            }
            WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE => {
                let name = h.resolved_presentation.choices(row).get(group as usize).ok_or("Unknown profile")?;
                b.choose_profile(row, name)?;
            }
            WHEELHOUSE_PRESENTATION_SELECT => b.jump(row),
            WHEELHOUSE_PRESENTATION_NEXT => b.select(true),
            WHEELHOUSE_PRESENTATION_PREV => b.select(false),
            WHEELHOUSE_PRESENTATION_REVERT => b.revert(),
            WHEELHOUSE_PRESENTATION_UPDATE | WHEELHOUSE_PRESENTATION_COPY => {
                b.save_against(op == WHEELHOUSE_PRESENTATION_COPY, json.borrow()?)?;
            }
            WHEELHOUSE_PRESENTATION_ADD => b.add(),
            WHEELHOUSE_PRESENTATION_REMOVE => b.remove(row),
            WHEELHOUSE_PRESENTATION_EARLIER => b.earlier(row),
            WHEELHOUSE_PRESENTATION_FIELD => b.field(row),
            WHEELHOUSE_PRESENTATION_PROFILE => b.profile(row, None),
            WHEELHOUSE_PRESENTATION_LOCAL => b.profile(row, Some(group)),
            WHEELHOUSE_PRESENTATION_INHERIT => b.inherit(group),
            _ => return Err("Unknown presentation edit".into()),
        }
        // A layout edit can change all positions without changing the inspected placement.
        let focus = match (op, h.overview.mode()) {
            (
                WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE | WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL | WHEELHOUSE_PRESENTATION_INHERIT,
                OverviewMode::Group(key),
            ) => Some(key.clone()),
            _ => None,
        };
        h.resolved_presentation = ResolvedPresentation::new(b);
        h.overview.set_document(Some(b.draft().clone()), now);
        if let Some(key) = focus {
            if let Some(index) = h.overview.layout().groups.iter().position(|g| g.key == key) {
                h.overview.zoom_group(index, now);
            }
        }
        Ok(1)
    })
    .unwrap_or(0)
}

/// Borrowed until the next edit. SIZE_MAX reads the presentation, level count reads members.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_row(
    h: *mut WheelhouseCore,
    row: usize,
    group: u64,
    out: *mut WheelhousePresentationRow,
) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(b) = h.presentation_book.as_ref() else { return Ok(0) };
        let d = b.draft();
        let (title, profile) = if row == usize::MAX {
            (d.name.as_str(), d.instances.get(&group).map(String::as_str).unwrap_or(""))
        } else if let Some(l) = d.levels.get(row) {
            (
                match l.by {
                    Field::Project => "Project",
                    Field::Convoy => "Convoy",
                    Field::Status => "Status",
                    Field::Kind => "Kind",
                    Field::Attention => "Attention",
                    Field::Host => "Host",
                    Field::Spend => "Spend",
                },
                l.profile.as_str(),
            )
        } else {
            ("Items", d.members.as_str())
        };
        *out.as_mut().ok_or("null row")? = WheelhousePresentationRow {
            title: Text::borrowed(title),
            profile: Text::borrowed(profile),
            count: d.levels.len(),
            edited: b.changed() as u32,
        };
        Ok(1)
    })
    .unwrap_or(0)
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_json(h: *mut WheelhouseCore) -> Text {
    run(h, std::ptr::null_mut(), |h| Ok(Text::borrowed(h.presentation_book.as_ref().map(Book::encoded).unwrap_or(""))))
        .unwrap_or(Text::borrowed(""))
}
fn caption_view(c: &Caption) -> WheelhouseCaption {
    WheelhouseCaption {
        parent: c.parent,
        children_layout: child_layout(c.children_layout),
        id: c.id,
        depth: c.depth,
        path: Text::borrowed(&c.path),
        text: Text::borrowed(&c.text),
        rect: c.rect.into(),
        group: c.group,
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_find_caption(h: *mut WheelhouseCore, id: u64, out: *mut WheelhouseCaption) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let caption = if let Some(c) = h.overview.caption(id) {
            caption_view(c)
        } else if let Some((group, parent, _, label)) = h.overview.plain_branches().find(|&(_, _, child, _)| child == id) {
            WheelhouseCaption {
                group,
                parent,
                id,
                depth: 1,
                children_layout: 0,
                text: Text::borrowed(label),
                path: Text::borrowed(""),
                rect: SceneRect::default().into(),
            }
        } else {
            return Ok(0);
        };
        *out.as_mut().ok_or("null caption")? = caption;
        Ok(1)
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_caption(h: *mut WheelhouseCore, i: usize, out: *mut WheelhouseCaption) -> usize {
    run(h, std::ptr::null_mut(), |h| {
        let labels = h.overview.captions();
        if let (Some(c), Some(out)) = (labels.get(i), out.as_mut()) {
            *out = caption_view(c);
        }
        Ok(labels.len())
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_name(h: *mut WheelhouseCore, index: usize, selected: *mut u32) -> Text {
    run(h, std::ptr::null_mut(), |h| {
        let Some(b) = h.presentation_book.as_ref() else { return Ok(Text::borrowed("")) };
        if let Some(s) = selected.as_mut() {
            *s = (b.index() == index) as u32;
        }
        Ok(Text::borrowed(b.names().nth(index).unwrap_or("")))
    })
    .unwrap_or(Text::borrowed(""))
}

#[derive(Default)]
pub(crate) struct ResolvedPresentation {
    top: String,
    inside: String,
    overrides: std::collections::BTreeMap<u64, String>,
    axis_x: String,
    axis_y: String,
    axis_z: String,
    description: String,
    outer: Vec<String>,
    inner: Vec<String>,
}
/// Borrowed until the next presentation edit. Empty past the last choice.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_choice(h: *mut WheelhouseCore, level: usize, index: usize) -> Text {
    run(h, std::ptr::null_mut(), |h| {
        let names = h.resolved_presentation.choices(level);
        Ok(Text::borrowed(names.get(index).map_or("", String::as_str)))
    })
    .unwrap_or(Text::borrowed(""))
}

impl ResolvedPresentation {
    fn choices(&self, level: usize) -> &[String] {
        if level == 0 {
            &self.outer
        } else {
            &self.inner
        }
    }

    fn new(book: &Book) -> Self {
        let doc = book.draft();
        let groups = doc.resolution(0, None);
        let members = doc.resolution(1, None);
        let label = |s: &str| groups.text(s).unwrap_or("").to_string();
        Self {
            outer: doc.catalog.layout_names("groups"),
            inner: doc.catalog.layout_names("members"),
            top: groups.text("projection").unwrap_or_else(|| groups.text("layout").unwrap_or("")).into(),
            overrides: doc
                .instances
                .keys()
                .filter_map(|&id| {
                    let local = doc.resolution(1, Some(id));
                    Some((id, local.text("layout")?.to_owned()))
                })
                .collect(),
            inside: members.text("layout").unwrap_or("").into(),
            axis_x: label("bindings.x"),
            axis_y: label("bindings.y"),
            axis_z: label("bindings.z"),
            description: groups.from.get("layout").cloned().unwrap_or_default(),
        }
    }
}
#[repr(C)]
pub struct WheelhousePresentationStyle {
    pub top: Text,
    pub inside: Text,
    pub axis_x: Text,
    pub axis_y: Text,
    pub axis_z: Text,
    pub description: Text,
    pub selected: usize,
    pub count: usize,
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_style(h: *mut WheelhouseCore, out: *mut WheelhousePresentationStyle) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(book) = h.presentation_book.as_ref() else { return Ok(0) };
        let r = &h.resolved_presentation;
        if r.top.is_empty() {
            return Ok(0);
        }
        let inside = match h.overview.mode() {
            OverviewMode::Group(key) if !r.overrides.is_empty() => {
                h.overview.layout().groups.iter().find(|g| &g.key == key).and_then(|g| r.overrides.get(&g.id)).unwrap_or(&r.inside)
            }
            _ => &r.inside,
        };
        *out.as_mut().ok_or("null style")? = WheelhousePresentationStyle {
            top: Text::borrowed(&r.top),
            inside: Text::borrowed(inside),
            axis_x: Text::borrowed(&r.axis_x),
            axis_y: Text::borrowed(&r.axis_y),
            axis_z: Text::borrowed(&r.axis_z),
            description: Text::borrowed(&r.description),
            selected: book.index(),
            count: book.len(),
        };
        Ok(1)
    })
    .unwrap_or(0)
}
#[repr(C)]
pub struct WheelhousePlotPoint {
    pub children_layout: u32,
    pub z: f64,
    pub x: f64,
    pub y: f64,
    pub size: f64,
    pub spend: f64,
    pub prs: f64,
    pub revenue: f64,
}
impl From<&wheelhouse_core::overview::document::Metrics> for WheelhousePlotPoint {
    fn from(m: &wheelhouse_core::overview::document::Metrics) -> Self {
        WheelhousePlotPoint {
            children_layout: child_layout(m.children_layout),
            z: m.z.unwrap_or(f64::NAN),
            x: m.x.unwrap_or(f64::NAN),
            y: m.y.unwrap_or(f64::NAN),
            size: m.size,
            spend: m.spend.unwrap_or(f64::NAN),
            prs: m.prs.unwrap_or(f64::NAN),
            revenue: m.revenue.unwrap_or(f64::NAN),
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_point(h: *mut WheelhouseCore, i: usize, out: *mut WheelhousePlotPoint) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(m) = h.overview.metrics().get(i) else { return Ok(0) };
        *out.as_mut().ok_or("null point")? = m.into();
        Ok(1)
    })
    .unwrap_or(0)
}

/// Index rows use y and extent for top and height. Discs use centre and diameter.
#[repr(C)]
pub struct WheelhouseSummaryMark {
    pub point: WheelhousePlotPoint,
    pub x: f32,
    pub y: f32,
    pub extent: f32,
}

/// Fill one mark per displayed group, in frame order, and two axis maxima.
/// Refuse stale frames and mismatched storage without writing any output.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_summary(
    h: *mut WheelhouseCore,
    revision: u64,
    width: f32,
    height: f32,
    marks: *mut WheelhouseSummaryMark,
    count: usize,
    maximum: *mut f64,
) -> u32 {
    use wheelhouse_core::overview::summary::{Layout, Mark, Summary};
    run(h, ptr::null_mut(), |h| {
        let metrics = h.overview.metrics();
        if h.overview.content_version() != revision
            || metrics.len() != count
            || marks.is_null()
            || maximum.is_null()
            || !width.is_finite()
            || !height.is_finite()
            || width <= 0.
            || height <= 0.
        {
            return Ok(0);
        }
        let mode = match h.resolved_presentation.top.as_str() {
            "table" => Summary::Index,
            "scatter" => Summary::Scatter,
            "bubbles" => Summary::Bubbles,
            _ => return Ok(0),
        };
        let layout = Layout::new(metrics);
        maximum.cast::<[f64; 2]>().write(layout.maximum);
        for (i, (entry, mark)) in metrics.iter().zip(layout.marks(mode, [width, height])).enumerate() {
            let (x, y, extent) = match mark {
                Mark::Row { top, height } => (0., top, height),
                Mark::Disc { x, y, diameter } => (x, y, diameter),
            };
            marks.add(i).write(WheelhouseSummaryMark { point: entry.into(), x, y, extent });
        }
        Ok(1)
    })
    .unwrap_or(0)
}
