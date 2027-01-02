//! The picker `+` opens: its form (wheelhouse_core::picker) over the C ABI, and the `flotilla
//! convoy preview` it runs for one. docs/design/new-picker/README.md describes both.
use super::*;
use wheelhouse_core::picker::{Choice, Form, Kind, Memory, Request, Row, RowKind, Trouble, View, Word};
use wheelhouse_core::sidebar::{Intent, StartShown};

/// How a row is set: one of its choices, any number of them, or a text.
pub const WHEELHOUSE_PICKER_ONE: u32 = 0;
pub const WHEELHOUSE_PICKER_MANY: u32 = 1;
pub const WHEELHOUSE_PICKER_TEXT: u32 = 2;

/// A workflow a start can run.
#[repr(C)]
pub struct PickerKindView {
    pub workflow: Text,
    pub label: Text,
    pub help: Text,
    pub selected: u32,
}

/// A piece of a sentence: with a `key`, a row's value, which can be changed
/// (WHEELHOUSE_PICKER_OPEN_WORD), and `own` when the person chose it; with
/// none, the words between two.
#[repr(C)]
pub struct PickerWordView {
    pub key: Text,
    pub text: Text,
    pub own: u32,
    pub open: u32,
    /// It is typed among the options, and has no menu.
    pub typed: u32,
    /// No answer changes it.
    pub steady: u32,
    /// Why it is what it is.
    pub about: Text,
    /// The longest it can say.
    pub longest: Text,
}

#[repr(C)]
pub struct PickerChoiceView {
    pub value: Text,
    pub label: Text,
    pub note: Text,
    pub selected: u32,
    pub dimmed: u32,
    /// Nothing can choose it now.
    pub refused: u32,
}

#[repr(C)]
pub struct PickerRowView {
    pub key: Text,
    /// WHEELHOUSE_PICKER_*.
    pub kind: u32,
    pub label: Text,
    /// What a start would use; a text row's own text.
    pub value: Text,
    /// What an empty text row would use.
    pub placeholder: Text,
    pub source: Text,
    pub own: u32,
    pub open: u32,
    /// What undoing the person's choice goes back to; empty until known.
    pub back_to: Text,
    pub choices: *const PickerChoiceView,
    pub choice_count: usize,
}

/// Something a start would be refused for; with `undo` a row's key, undoing
/// that row mends it, as `fix` says. `why` is what stands behind it, by line,
/// for WHEELHOUSE_PICKER_TOGGLE_WHY to show and hide; empty when that is all.
#[repr(C)]
pub struct PickerTroubleView {
    pub text: Text,
    pub undo: Text,
    pub fix: Text,
    pub why: Text,
    pub why_open: u32,
}

/// What a picker shows: wheelhouse_core::picker::View. Borrowed until the
/// next picker call.
#[repr(C)]
pub struct PickerView {
    /// What the picked kind asks; empty until flotilla says what there is.
    pub question: Text,
    pub kinds: *const PickerKindView,
    pub kind_count: usize,
    pub others: *const PickerKindView,
    pub other_count: usize,
    pub more: u32,
    /// What a start would open, where and with what.
    pub sentence: *const PickerWordView,
    pub word_count: usize,
    /// The person's choices that the sentence has no place for.
    pub picked: *const PickerWordView,
    pub picked_count: usize,
    pub options: u32,
    pub rows: *const PickerRowView,
    pub row_count: usize,
    /// The row whose menu is open, at the word or the row that is `open`; NULL
    /// for none.
    pub menu: *const PickerRowView,
    pub changed: Text,
    pub troubles: *const PickerTroubleView,
    pub trouble_count: usize,
    pub unreachable: u32,
    /// Flotilla has yet to answer: a value the person did not choose may change.
    pub asking: u32,
    pub ready: u32,
    /// Changes when a text row's text did other than by its typing.
    pub texts: u64,
}

/// Something a person does in a picker, with `key` a row's key or a
/// workflow and `value` a choice's value or a text.
pub const WHEELHOUSE_PICKER_CHOOSE_WORKFLOW: u32 = 0;
pub const WHEELHOUSE_PICKER_TOGGLE_MORE: u32 = 1;
pub const WHEELHOUSE_PICKER_TOGGLE_OPTIONS: u32 = 2;
/// Open or close the menu of a word's row, at the word; or the options,
/// where it is typed.
pub const WHEELHOUSE_PICKER_OPEN_WORD: u32 = 3;
pub const WHEELHOUSE_PICKER_TOGGLE_ROW: u32 = 4;
pub const WHEELHOUSE_PICKER_CHOOSE: u32 = 5;
pub const WHEELHOUSE_PICKER_TYPE: u32 = 6;
pub const WHEELHOUSE_PICKER_UNDO: u32 = 7;
/// Put back the choices the last one replaced.
pub const WHEELHOUSE_PICKER_RESTORE: u32 = 8;
/// Ask flotilla again.
pub const WHEELHOUSE_PICKER_RETRY: u32 = 9;
/// Show or hide what stands behind the trouble whose text is `value`.
pub const WHEELHOUSE_PICKER_TOGGLE_WHY: u32 = 10;
/// Close the menu that is open.
pub const WHEELHOUSE_PICKER_CLOSE_MENU: u32 = 11;

/// Answers a picker's `flotilla convoy preview` in place of running it: 1
/// with the document in `answer`, 0 with why there is none, or 2 while it has
/// yet to answer, to be asked again. Borrowed until its next call.
pub type PickerPreviews = extern "C" fn(argv: *const Text, count: usize, answer: *mut Text) -> u32;

type Answer = (Request, Result<String, String>);

/// The core's open pickers.
#[derive(Default)]
pub(crate) struct Pickers {
    open: BTreeMap<WorkspaceId, Picker>,
    previews: Option<PickerPreviews>,
    command: String,
    unused_name: String,
    /// What wheelhouse_start_shown last read, and the revision it read at.
    start: Option<(WorkspaceId, u64, Option<StartShown>)>,
    /// The same for wheelhouse_picker_started_out_of_reach.
    out_of_reach: Option<(WorkspaceId, u64, Option<String>)>,
}

struct Picker {
    form: Form,
    /// The answer to the one request in flight, from the thread that waits for it.
    answer: Arc<Mutex<Option<Answer>>>,
    asking: bool,
    /// Its host's own `previews` has yet to answer.
    held: bool,
    /// Why no daemon can be asked, while there is a choice to make.
    unasked: Option<String>,
    /// The core's revision its daemon was found at.
    seen: Option<u64>,
    /// The form changed since `shown` was made of it.
    changed: bool,
    shown: Shown,
}

/// A view, and the arrays that lend it to C.
#[derive(Default)]
struct Shown {
    view: View,
    kinds: Vec<PickerKindView>,
    others: Vec<PickerKindView>,
    sentence: Vec<PickerWordView>,
    picked: Vec<PickerWordView>,
    choices: Vec<Vec<PickerChoiceView>>,
    rows: Vec<PickerRowView>,
    menu_choices: Vec<PickerChoiceView>,
    menu: Option<PickerRowView>,
    troubles: Vec<PickerTroubleView>,
}

impl Shown {
    fn of(view: View) -> Self {
        let kind = |kind: &Kind| PickerKindView {
            workflow: Text::borrowed(&kind.workflow),
            label: Text::borrowed(&kind.label),
            help: Text::borrowed(&kind.help),
            selected: kind.selected as u32,
        };
        let word = |word: &Word| PickerWordView {
            key: Text::borrowed(&word.key),
            text: Text::borrowed(&word.text),
            own: word.own as u32,
            open: word.open as u32,
            typed: word.typed as u32,
            steady: word.steady as u32,
            about: Text::borrowed(&word.about),
            longest: Text::borrowed(&word.longest),
        };
        let choice = |choice: &Choice| PickerChoiceView {
            value: Text::borrowed(&choice.value),
            label: Text::borrowed(&choice.label),
            note: Text::borrowed(&choice.note),
            selected: choice.selected as u32,
            dimmed: choice.dimmed as u32,
            refused: choice.refused as u32,
        };
        let trouble = |trouble: &Trouble| PickerTroubleView {
            text: Text::borrowed(&trouble.text),
            undo: Text::borrowed(&trouble.undo),
            fix: Text::borrowed(&trouble.fix),
            why: Text::borrowed(&trouble.why),
            why_open: trouble.why_open as u32,
        };
        let choices: Vec<Vec<_>> = view.rows.iter().map(|row| row.choices.iter().map(choice).collect()).collect();
        let row = |(row, choices): (&Row, &Vec<PickerChoiceView>)| PickerRowView {
            key: Text::borrowed(&row.key),
            kind: match row.kind {
                RowKind::One => WHEELHOUSE_PICKER_ONE,
                RowKind::Many => WHEELHOUSE_PICKER_MANY,
                RowKind::Text => WHEELHOUSE_PICKER_TEXT,
            },
            label: Text::borrowed(&row.label),
            value: Text::borrowed(&row.value),
            placeholder: Text::borrowed(&row.placeholder),
            source: Text::borrowed(&row.source),
            own: row.own as u32,
            open: row.open as u32,
            back_to: Text::borrowed(&row.back_to),
            choices: choices.as_ptr(),
            choice_count: choices.len(),
        };
        let menu_choices: Vec<_> = view.menu.iter().flat_map(|row| row.choices.iter().map(choice)).collect();
        Self {
            menu: view.menu.as_ref().map(|menu| row((menu, &menu_choices))),
            menu_choices,
            kinds: view.kinds.iter().map(kind).collect(),
            others: view.others.iter().map(kind).collect(),
            sentence: view.sentence.iter().map(word).collect(),
            picked: view.picked.iter().map(word).collect(),
            rows: view.rows.iter().zip(&choices).map(row).collect(),
            troubles: view.troubles.iter().map(trouble).collect(),
            choices,
            // Its texts stay where they are as it moves.
            view,
        }
    }

    fn lend(&self) -> PickerView {
        let view = &self.view;
        debug_assert_eq!(self.choices.len(), self.rows.len());
        debug_assert_eq!(self.menu_choices.len(), self.menu.as_ref().map_or(0, |menu| menu.choice_count));
        PickerView {
            question: Text::borrowed(&view.question),
            kinds: self.kinds.as_ptr(),
            kind_count: self.kinds.len(),
            others: self.others.as_ptr(),
            other_count: self.others.len(),
            more: view.more as u32,
            sentence: self.sentence.as_ptr(),
            word_count: self.sentence.len(),
            picked: self.picked.as_ptr(),
            picked_count: self.picked.len(),
            options: view.options as u32,
            rows: self.rows.as_ptr(),
            row_count: self.rows.len(),
            menu: self.menu.as_ref().map_or(ptr::null(), ptr::from_ref),
            changed: Text::borrowed(&view.changed),
            troubles: self.troubles.as_ptr(),
            trouble_count: self.troubles.len(),
            unreachable: view.unreachable as u32,
            asking: view.asking as u32,
            ready: view.ready as u32,
            texts: view.texts,
        }
    }
}

impl Picker {
    /// Takes the answer in, if it has come, and asks what the form wants next: one request at a
    /// time, so choices made while it runs are asked about together after it.
    fn follow(&mut self, previews: Option<PickerPreviews>, wake: Option<extern "C" fn()>, memory: &Memory) {
        if let Some((request, answer)) = self.answer.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.asking = false;
            self.changed = true;
            self.form.answered(request, answer.as_deref().map_err(|reason| first_line(reason)), memory);
        }
        self.changed |= std::mem::take(&mut self.held);
        while self.changed && !self.asking {
            let Some(request) = self.form.wants() else { break };
            if let Some(reason) = &self.unasked {
                self.form.answered(request, Err(reason.clone()), memory);
                continue;
            }
            if let Some(previews) = previews {
                let Some(answer) = ask(previews, &request) else {
                    self.held = true;
                    break;
                };
                self.form.answered(request, answer.as_deref().map_err(String::clone), memory);
                continue;
            }
            let (slot, asked) = (self.answer.clone(), request.clone());
            let done = move |answer| {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((asked, answer));
                if let Some(wake) = wake {
                    wake();
                }
            };
            match spawn_answering(&request, Stdio::piped(), done) {
                Ok(()) => self.asking = true,
                Err(reason) => self.form.answered(request, Err(reason), memory),
            }
        }
        if self.changed {
            self.shown = Shown::of(self.form.view());
            self.changed = false;
        }
    }
}

fn ask(previews: PickerPreviews, request: &Request) -> Option<Result<String, String>> {
    let argv: Vec<Text> = request.iter().map(|word| Text::borrowed(word)).collect();
    let mut answer = Text::borrowed("");
    let given = previews(argv.as_ptr(), argv.len(), &mut answer);
    let answer = unsafe { answer.read() };
    match given {
        0 => Some(answer.and_then(Err)),
        1 => Some(answer),
        _ => None,
    }
}

/// The rest of what a command says as it fails is usage hints.
fn first_line(reason: &str) -> String {
    let line = reason.lines().next().unwrap_or_default();
    line.strip_prefix("error: ").unwrap_or(line).to_owned()
}

fn picker(h: &mut WheelhouseCore, workspace: WorkspaceId) -> Result<&mut Picker, String> {
    // Looked up first: a shown picker's frame allocates nothing.
    if !h.pickers.open.contains_key(&workspace) {
        let origin = h.sidebar.picker_origin(workspace)?;
        let form = Form::new(&origin, h.sidebar.picker_memory());
        let picker = Picker {
            form,
            answer: Default::default(),
            asking: false,
            held: false,
            unasked: None,
            seen: None,
            changed: true,
            shown: Shown::default(),
        };
        h.pickers.open.insert(workspace, picker);
    }
    // What is published says which fleet the picker's commands go to.
    let revision = h.sidebar.revision();
    let picker = h.pickers.open.get_mut(&workspace).ok_or("no picker")?;
    if picker.seen != Some(revision) {
        picker.seen = Some(revision);
        let (daemon, unasked) = match h.sidebar.picker_daemon(workspace) {
            Ok(daemon) => (daemon, None),
            Err(reason) => (Vec::new(), Some(reason)),
        };
        let moved = picker.form.ask_at(daemon);
        if moved || picker.unasked != unasked {
            picker.form.retry();
            picker.changed = true;
        }
        picker.unasked = unasked;
    }
    Ok(picker)
}

/// The picker in `workspace` was opened from a row of `provider`'s (its
/// entity's), so it asks and starts in that row's fleet.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_opened_from(h: *mut WheelhouseCore, workspace: WorkspaceIdView, provider: Text) {
    run(h, ptr::null_mut(), |h| {
        let provider = provider.read()?;
        h.sidebar.picker_opened_from(workspace.into(), provider);
        Ok(())
    });
}

/// What the picker in `workspace`, which `stays` as in
/// wheelhouse_picker_start, shows, asking flotilla for a preview when
/// its choices changed; `wake` (if not NULL) is called from another thread
/// when an answer comes, so the host asks again. Asked each frame: one with
/// nothing new allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_show(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    stays: u32,
    wake: Option<extern "C" fn()>,
    out: *mut PickerView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let previews = h.pickers.previews;
        let workspace = workspace.into();
        picker(h, workspace)?;
        let picker = h.pickers.open.get_mut(&workspace).ok_or("no picker")?;
        picker.changed |= picker.form.set_stays(stays != 0);
        picker.follow(previews, wake, h.sidebar.picker_memory());
        if let Some(out) = out.as_mut() {
            *out = picker.shown.lend();
        }
        Ok(())
    })
    .is_some() as u32
}

/// Do WHEELHOUSE_PICKER_CHOOSE_WORKFLOW to _CLOSE_MENU in the picker in
/// `workspace`; 0, and why, when it can't be done.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_act(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    act: u32,
    key: Text,
    value: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        // Read before the next view replaces what they may be borrowed from.
        let (key, value) = (key.read()?, value.read()?);
        let workspace = workspace.into();
        picker(h, workspace)?;
        let memory = h.sidebar.picker_memory();
        let picker = h.pickers.open.get_mut(&workspace).ok_or("no picker")?;
        let form = &mut picker.form;
        match act {
            WHEELHOUSE_PICKER_CHOOSE_WORKFLOW => form.choose_workflow(&key, memory),
            WHEELHOUSE_PICKER_TOGGLE_MORE => form.toggle_more(),
            WHEELHOUSE_PICKER_TOGGLE_OPTIONS => form.toggle_options(),
            WHEELHOUSE_PICKER_OPEN_WORD => form.toggle_word(&key),
            WHEELHOUSE_PICKER_TOGGLE_ROW => form.toggle_row(&key),
            WHEELHOUSE_PICKER_CHOOSE => form.choose(&key, &value, memory)?,
            WHEELHOUSE_PICKER_TYPE => form.type_text(&key, &value),
            WHEELHOUSE_PICKER_UNDO => form.undo(&key, memory),
            WHEELHOUSE_PICKER_RESTORE => form.restore(),
            WHEELHOUSE_PICKER_RETRY => form.retry(),
            WHEELHOUSE_PICKER_TOGGLE_WHY => form.toggle_why(&value),
            WHEELHOUSE_PICKER_CLOSE_MENU => form.close_menu(),
            _ => return Err(format!("no picker act {act}")),
        }
        picker.changed = true;
        Ok(())
    })
    .is_some() as u32
}

/// Forget the picker in `workspace`, which closed or became what it made.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_close(h: *mut WheelhouseCore, workspace: WorkspaceIdView) {
    run(h, ptr::null_mut(), |h| Ok(h.pickers.open.remove(&workspace.into())));
}

/// Have `previews` answer every picker of `h` instead of flotilla, for a
/// host's own checks; NULL runs flotilla again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_answer_previews(
    h: *mut WheelhouseCore,
    previews: Option<extern "C" fn(argv: *const Text, count: usize, answer: *mut Text) -> u32>,
) {
    run(h, ptr::null_mut(), |h| {
        h.pickers.previews = previews;
        Ok(())
    });
}

/// The start the picker in `workspace` would make of `message`, as a
/// command; 0 with nothing chosen to start. Borrowed until the next picker
/// call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_command(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    message: Text,
    out: *mut Text,
) -> u32 {
    run(h, ptr::null_mut(), |h| {
        let command = picker(h, workspace.into())?.form.command(message.borrow()?);
        let Some(command) = command else { return Ok(false) };
        h.pickers.command = command;
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(&h.pickers.command);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// What a new workspace is called when nothing names it, for one a picker
/// made something in. Borrowed until the next picker call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_unused_name(h: *mut WheelhouseCore, out: *mut Text) -> u32 {
    run(h, ptr::null_mut(), |h| {
        h.pickers.unused_name = h.sidebar.unused_name();
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(&h.pickers.unused_name);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// Start a convoy from the picker in `workspace` (Intent::StartConvoy) with
/// `message` its crew's brief, running `flotilla convoy start`:
/// WHEELHOUSE_INTENT_ACCEPTED, _REFUSED (no message, flotilla would refuse
/// it, or has yet to say) or _INVALID. `wake` (if not NULL) is called from
/// another thread when flotilla refuses the start, so the host asks again.
/// With `stays` the workspace holds more than its picker, and keeps its name.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_start(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    message: Text,
    stays: u32,
    wake: Option<extern "C" fn()>,
    request_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    let result = run(h, error_out, |h| {
        let workspace = workspace.into();
        let start = match picker(h, workspace)?.form.start(message.borrow()?) {
            Ok(start) => start,
            Err(reason) => return Ok(Err(reason)),
        };
        let report = start_report(h, workspace, wake);
        Ok(stream::apply_reporting(h, Intent::StartConvoy { workspace, start, stays: stays != 0 }, request_out, report))
    });
    stream::receipt(result, error_out)
}

/// What keeps the answer to a start in `workspace` for
/// [`take_start_answers`], and wakes the host for it.
fn start_report(
    h: &WheelhouseCore,
    workspace: WorkspaceId,
    wake: Option<extern "C" fn()>,
) -> impl Fn(Result<(), String>) + Clone + Send + 'static {
    let answers = h.start_answers.clone();
    move |answer| {
        let answer = answer.map_err(|reason| first_line(&reason));
        answers.lock().unwrap_or_else(|e| e.into_inner()).push((workspace, answer));
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// Start again what was started in `workspace` and failed
/// (Intent::RetryStart), as wheelhouse_picker_start does.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_start_retry(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    wake: Option<extern "C" fn()>,
    error_out: *mut *mut c_char,
) -> u32 {
    let result = run(h, error_out, |h| {
        let workspace = workspace.into();
        let report = start_report(h, workspace, wake);
        Ok(stream::apply_reporting(h, Intent::RetryStart { workspace }, ptr::null_mut(), report))
    });
    stream::receipt(result, error_out)
}

/// Choose again what `workspace` starts, where that failed: its picker
/// shows, to be filled by wheelhouse_start_fill.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_start_change(h: *mut WheelhouseCore, workspace: WorkspaceIdView, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| h.sidebar.change_start(workspace.into())).is_some() as u32
}

/// Fill the picker in `workspace` with what was started there and is being
/// changed, and give its message, borrowed until the core next changes; 0
/// where nothing is.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_start_fill(h: *mut WheelhouseCore, workspace: WorkspaceIdView, message_out: *mut Text) -> u32 {
    run(h, ptr::null_mut(), |h| {
        let workspace = workspace.into();
        picker(h, workspace)?;
        let Some(start) = h.sidebar.changing_start(workspace) else { return Ok(false) };
        let picker = h.pickers.open.get_mut(&workspace).ok_or("no picker")?;
        picker.form.fill(start, h.sidebar.picker_memory());
        picker.changed = true;
        if let Some(out) = message_out.as_mut() {
            *out = Text::borrowed(&start.brief);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// How what was started in a workspace is going, until an agent is up.
#[repr(C)]
pub struct StartView {
    /// The convoy the workspace is now of.
    pub convoy: EntityView,
    /// What the person asked for.
    pub message: Text,
    pub heading: Text,
    /// What is happening and where, or why it is over.
    pub detail: Text,
    /// It is over with no agent up: wheelhouse_start_retry makes it again,
    /// and wheelhouse_start_change goes back to choosing.
    pub over: u32,
}

/// Whether something was started in `workspace` and no agent is up yet, so
/// that its picker shows that (wheelhouse_start_shown), or what to change of
/// it. Asked each frame a picker is open: it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_start_held(h: *mut WheelhouseCore, workspace: WorkspaceIdView) -> u32 {
    run(h, ptr::null_mut(), |h| {
        take_start_answers(h);
        Ok(h.sidebar.has_start(workspace.into()))
    })
    .unwrap_or(false) as u32
}

/// Read how what was started in `workspace` is going, borrowed until the
/// next call; 0 where nothing was, or it is being changed. Asked again with
/// nothing changed, it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_start_shown(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut StartView) -> u32 {
    run(h, ptr::null_mut(), |h| {
        take_start_answers(h);
        let (workspace, revision) = (workspace.into(), h.sidebar.revision());
        if h.pickers.start.as_ref().is_none_or(|(of, at, _)| (*of, *at) != (workspace, revision)) {
            h.pickers.start = Some((workspace, revision, h.sidebar.start_shown(workspace)));
        }
        let Some((.., Some(shown))) = &h.pickers.start else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = StartView {
                convoy: EntityView::of(&shown.convoy),
                message: Text::borrowed(&shown.message),
                heading: Text::borrowed(&shown.heading),
                detail: Text::borrowed(&shown.detail),
                over: shown.over as u32,
            };
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// 1 once flotilla publishes the convoy started by the picker that stays in
/// `workspace`, so WHEELHOUSE_INTENT_OPEN_STARTED_CONVOY would open it.
/// Cheap enough to ask each frame the picker waits.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_published(h: *mut WheelhouseCore, workspace: WorkspaceIdView) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.started_convoy_published(workspace.into()))).unwrap_or(false) as u32
}

/// The address of the convoy started by the picker that stays in
/// `workspace`, while it waits for it; 0 for none. Borrowed until the core next changes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_convoy(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut Text) -> u32 {
    // Asked each frame a picker shows: none started allocates no error.
    run(h, ptr::null_mut(), |h| {
        take_start_answers(h);
        let Some(address) = h.sidebar.started_convoy(workspace.into()) else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(address);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// That the fleet of the convoy wheelhouse_picker_started_convoy gives is
/// out of reach, in words; 0 while it isn't. Borrowed until the next call.
/// Asked again with nothing changed, it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_started_out_of_reach(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut Text) -> u32 {
    run(h, ptr::null_mut(), |h| {
        let (workspace, revision) = (workspace.into(), h.sidebar.revision());
        if h.pickers.out_of_reach.as_ref().is_none_or(|(of, at, _)| (*of, *at) != (workspace, revision)) {
            h.pickers.out_of_reach = Some((workspace, revision, h.sidebar.started_out_of_reach(workspace)));
        }
        let Some((.., Some(says))) = &h.pickers.out_of_reach else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(says);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// Hands the core what came of each start's command. With none, it
/// allocates nothing.
fn take_start_answers(h: &mut WheelhouseCore) {
    let answers = std::mem::take(&mut *h.start_answers.lock().unwrap_or_else(|e| e.into_inner()));
    for (workspace, answer) in answers {
        match answer {
            Ok(()) => h.sidebar.convoy_start_accepted(workspace),
            Err(reason) => h.sidebar.convoy_start_refused(workspace, reason),
        }
    }
}

/// Why flotilla refused the last start the picker in `workspace` made,
/// borrowed until the next call; 0 if it didn't. Asked each frame a picker
/// shows: it allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_picker_start_refusal(h: *mut WheelhouseCore, workspace: WorkspaceIdView, out: *mut Text) -> u32 {
    run(h, ptr::null_mut(), |h| {
        take_start_answers(h);
        let Some(reason) = h.sidebar.start_refusal(workspace.into()) else { return Ok(false) };
        if let Some(out) = out.as_mut() {
            *out = Text::borrowed(reason);
        }
        Ok(true)
    })
    .unwrap_or(false) as u32
}
