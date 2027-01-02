//! The component: a conversation on a whole screen, and its keys.
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use conversation_events::{AgentTask, ChecklistItem, ChecklistStatus, TaskStatus};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use fearnought_client::{Connection, Endpoint, Key as PopupKey, Moment, RowKind, Subject, Thread, Wake};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Clear, Widget};
use ratatui::Frame;
use rich_text::Typed;

use crate::cells::{cut, width, Canvas};
use crate::editor::Editor;
use crate::report::{Report, State};
use crate::style::{ADDED, ASKS, CHOSEN, DIM, FOCUS, PLAIN, PROMPT, STRONG, WRONG};
use crate::talk::{refusal, Settled, Settling, Talk, What};

/// The most rows the composer grows to.
const COMPOSER_ROWS: usize = 10;
const WHEEL_ROWS: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    Composer,
    Question,
    Conversation,
}

enum Over {
    Find(Editor),
    /// What the thread works through and has started: the row selected.
    Work(usize),
}

/// A row of the Ctrl+T panel, and the thread it opens.
struct WorkRow {
    text: String,
    style: Style,
    thread: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Stay,
    Leave,
}

/// A conversation and those under it, drawn into any ratatui frame. The host
/// passes it terminal events, calls [`Screen::pump`] when `wake` was called,
/// and draws after either.
pub struct Screen {
    name: String,
    /// The conversation opened, then each subagent's gone into.
    talks: Vec<Talk>,
    /// Subagents left with text that has yet to arrive.
    left: Vec<Talk>,
    settling: Settling,
    settled: Receiver<Settled>,
    threads: Vec<Thread>,
    /// The list of threads is on its way.
    listing: bool,
    area: Area,
    over: Option<Over>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn finished(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled)
}

fn counted(n: usize, one: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {one}{}", if n == 1 { "" } else { "s" }))
}

fn elapsed(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

impl Screen {
    /// `name` is what the caller knows the conversation by; without one it
    /// goes by its title. `wake` is called from other threads.
    pub fn open(endpoint: Endpoint, subject: impl Into<Subject>, name: &str, wake: Wake) -> Screen {
        let (queue, settled) = channel();
        let settling = Settling { queue, wake };
        let talk = Talk::open(endpoint, subject.into(), settling.clone());
        Screen {
            name: name.to_owned(),
            talks: vec![talk],
            left: vec![],
            settling,
            settled,
            threads: vec![],
            listing: false,
            area: Area::Composer,
            over: None,
        }
    }

    fn talk(&mut self) -> &mut Talk {
        self.talks.last_mut().expect("the conversation opened stays")
    }

    fn shown(&self) -> &Talk {
        self.talks.last().expect("the conversation opened stays")
    }

    /// Takes in what came for the conversation and of what was asked.
    pub fn pump(&mut self) {
        while let Ok(Settled { thread, what }) = self.settled.try_recv() {
            if let What::Threads(threads) = what {
                self.listing = false;
                // Asked again once its server is back, or as tasks change.
                self.threads = threads.unwrap_or(std::mem::take(&mut self.threads));
            } else if let Some(talk) = self.talks.iter_mut().chain(&mut self.left).find(|talk| talk.thread == thread) {
                talk.settled(what);
            }
        }
        self.talks.iter_mut().chain(&mut self.left).for_each(Talk::pump);
        self.left.retain(Talk::unsent);
        self.list_threads();
        if self.area == Area::Question && self.shown().control.is_none() {
            self.area = Area::Composer;
        }
        if self.area == Area::Composer && self.shown().rich().conversation_capabilities().is_some() && !self.shown().takes_input() {
            self.go(Area::Conversation);
        }
    }

    fn list_threads(&mut self) {
        let talk = self.talk();
        if !talk.wants_threads() {
            return;
        }
        let (endpoint, thread) = (talk.endpoint.clone(), talk.thread.clone());
        if !self.listing {
            (self.listing, self.talk().threads_stale) = (true, false);
            self.settling.run(&thread, move || What::Threads(endpoint.threads()));
        }
    }

    /// When to draw again with nothing having come: at once while find has
    /// more to look through, or as the running time shown changes.
    pub fn due(&self) -> Option<Duration> {
        if self.shown().finding() {
            return Some(Duration::ZERO);
        }
        self.shown().next_second(now())
    }

    /// Goes on with what [`Screen::due`] was for.
    pub fn go_on(&mut self) {
        if self.shown().finding() {
            self.talk().find_step();
        }
    }

    fn title(&self) -> String {
        let titled = |id: &str| {
            let thread = self.threads.iter().find(|thread| thread.thread_id == id);
            thread.and_then(|thread| thread.title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(|| id.to_owned())
        };
        let first = if self.name.is_empty() { titled(&self.talks[0].thread) } else { self.name.clone() };
        self.talks[1..].iter().fold(first, |name, talk| format!("{name} › {}", titled(&talk.thread)))
    }

    /// What a terminal is told the program does.
    pub fn report(&self) -> Report {
        let talk = &self.talks[0];
        let state = match (talk.moment(), &talk.connection) {
            (_, Some(Connection::Failed(_))) => State::Error,
            (_, Some(Connection::Finished { .. })) => State::Idle,
            (Moment::Failed, _) => State::Error,
            (Moment::Running, _) => State::Working,
            (Moment::Idle, _) => State::Idle,
            (Moment::NeedsInput, _) => match talk.asks().map(|asks| asks.reason.as_str()) {
                Some("approval") | None => State::Permission,
                Some(_) => State::Question,
            },
        };
        let first = Screen::title(self).split(" › ").next().unwrap_or_default().to_owned();
        Report { state, title: first }
    }

    // ---- keys

    pub fn handle(&mut self, event: Event) -> Next {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => return self.key(key),
            Event::Paste(text) => self.paste(&text),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.talk().scroll(-WHEEL_ROWS),
                MouseEventKind::ScrollDown => self.talk().scroll(WHEEL_ROWS),
                _ => {}
            },
            _ => {}
        }
        Next::Stay
    }

    fn paste(&mut self, text: &str) {
        if let Some(Over::Find(query)) = &mut self.over {
            query.paste(text.lines().next().unwrap_or_default());
            let query = query.text().to_owned();
            return self.talk().find(&query);
        }
        if self.area == Area::Question && self.talk().field().is_some() {
            self.talk().field().into_iter().for_each(|field| field.paste(text));
            return self.talk().typed();
        }
        if self.shown().takes_input() {
            self.area = Area::Composer;
            self.talk().draft.paste(text);
            self.talk().complete();
        }
    }

    fn go(&mut self, area: Area) {
        self.area = area;
        if area == Area::Conversation {
            self.talk().select_visible();
        }
    }

    /// The composer, then the open question, then the conversation.
    fn turn(&mut self, forward: bool) {
        let all = [Area::Composer, Area::Question, Area::Conversation];
        let at = all.iter().position(|area| *area == self.area).unwrap_or(0);
        for step in 1..=all.len() {
            let to = all[if forward { at + step } else { at + all.len() - step } % all.len()];
            let there = match to {
                Area::Composer => self.shown().takes_input(),
                Area::Question => self.talk().enter_question(),
                Area::Conversation => true,
            };
            if there {
                return self.go(to);
            }
        }
    }

    fn key(&mut self, key: KeyEvent) -> Next {
        self.talk().notice = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
        let page = (self.shown().window().viewport - 1.0).max(1.0);
        match key.code {
            KeyCode::Char('c' | 'd') if control => {
                if self.shown().draft.is_empty() {
                    return Next::Leave;
                }
                self.talk().draft.set("");
                self.talk().complete();
            }
            KeyCode::Char('f') if control => {
                self.over = Some(Over::Find(Editor::default()));
            }
            KeyCode::Char('t') if control && matches!(self.over, Some(Over::Work(_))) => self.close(),
            KeyCode::Char('t') if control => {
                self.close();
                self.talk().threads_stale = true;
                self.list_threads();
                let first = self.work().iter().position(|row| row.thread.is_some()).unwrap_or(0);
                self.over = Some(Over::Work(first));
            }
            KeyCode::Char('r') if control => self.talk().take_back(),
            KeyCode::PageUp => self.talk().scroll(-page),
            KeyCode::PageDown => self.talk().scroll(page),
            _ if self.over.is_some() => self.over_key(key),
            KeyCode::Esc => self.escape(),
            KeyCode::Tab if self.area == Area::Composer && self.talk().complete_key(PopupKey::Accept) => {}
            KeyCode::Tab => self.turn(true),
            KeyCode::BackTab => self.turn(false),
            _ => match self.area {
                Area::Composer => self.composer_key(key),
                Area::Question => self.question_key(key),
                Area::Conversation => self.conversation_key(key),
            },
        }
        Next::Stay
    }

    fn close(&mut self) {
        if let Some(Over::Find(_)) = self.over.take() {
            self.talk().find("");
        }
    }

    fn escape(&mut self) {
        if self.area != Area::Composer && self.shown().takes_input() {
            self.area = Area::Composer;
        } else if !self.talk().complete_key(PopupKey::Escape) {
            self.talk().stop();
        }
    }

    /// Back from a subagent's conversation. False in the one opened.
    fn back(&mut self) -> bool {
        if self.talks.len() == 1 {
            return false;
        }
        self.close();
        self.left.extend(self.talks.pop().filter(Talk::unsent));
        self.go(if self.shown().takes_input() { Area::Composer } else { Area::Conversation });
        true
    }

    fn over_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            return self.close();
        }
        match &mut self.over {
            Some(Over::Find(query)) => {
                let backwards = key.modifiers.contains(KeyModifiers::SHIFT);
                match key.code {
                    KeyCode::Enter | KeyCode::Down | KeyCode::Up => {
                        // The newest match is found first, so on is back.
                        self.talk().find_next(key.code == KeyCode::Down || (key.code == KeyCode::Enter && backwards));
                    }
                    _ => {
                        let before = query.text().to_owned();
                        query.key(key);
                        let query = query.text().to_owned();
                        if query != before {
                            self.talk().find(&query);
                        }
                    }
                }
            }
            Some(Over::Work(at)) => {
                let at = *at;
                let rows = self.work();
                match key.code {
                    KeyCode::Up => self.over = Some(Over::Work(at.saturating_sub(1))),
                    KeyCode::Down => self.over = Some(Over::Work((at + 1).min(rows.len().saturating_sub(1)))),
                    KeyCode::Enter => {
                        if let Some(thread) = rows.get(at).and_then(|row| row.thread.clone()) {
                            self.open_thread(thread);
                        }
                    }
                    KeyCode::Backspace => drop(self.back()),
                    _ => {}
                }
            }
            None => {}
        }
    }

    fn open_thread(&mut self, thread: String) {
        self.close();
        if self.shown().saved {
            self.talk().notice = Some("a subagent's own conversation isn't kept".to_owned());
            return;
        }
        let left = self.left.iter().position(|talk| talk.thread == thread).map(|at| self.left.remove(at));
        let mut talk = left.unwrap_or_else(|| Talk::open(self.shown().endpoint.clone(), Subject::Thread(thread), self.settling.clone()));
        talk.threads_stale = true;
        self.talks.push(talk);
        self.area = Area::Composer;
    }

    fn composer_key(&mut self, key: KeyEvent) {
        let (alt, shift) = (key.modifiers.contains(KeyModifiers::ALT), key.modifiers.contains(KeyModifiers::SHIFT));
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Backspace && self.shown().draft.is_empty() && self.back() {
            return;
        }
        if !self.shown().takes_input() {
            return;
        }
        let popup = match key.code {
            KeyCode::Up => Some(PopupKey::Up),
            KeyCode::Down => Some(PopupKey::Down),
            KeyCode::Enter if !alt && !shift => Some(PopupKey::Accept),
            _ => None,
        };
        if popup.is_some_and(|key| self.talk().complete_key(key)) {
            return;
        }
        match key.code {
            KeyCode::Enter if shift => self.talk().draft.newline(),
            // How a terminal without the keyboard protocol sends Ctrl+J.
            KeyCode::Char('j') if control => self.talk().draft.newline(),
            KeyCode::Enter => return self.talk().send(alt),
            KeyCode::Up if self.talk().recall(true) => {}
            KeyCode::Down if self.talk().recall(false) => {}
            _ => drop(self.talk().draft.key(key)),
        }
        self.talk().complete();
    }

    /// A key that types goes to the composer, wherever the keyboard is.
    fn types(&mut self, key: KeyEvent) {
        let typed = matches!(key.code, KeyCode::Char(_)) && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if typed && self.shown().takes_input() {
            self.area = Area::Composer;
            self.composer_key(key);
        }
    }

    fn question_key(&mut self, key: KeyEvent) {
        let field = self.talk().field().is_some();
        match key.code {
            KeyCode::Up => self.talk().next_control(false),
            KeyCode::Down => self.talk().next_control(true),
            KeyCode::Left if !field => self.talk().next_control(false),
            KeyCode::Right if !field => self.talk().next_control(true),
            KeyCode::Enter if !field || key.modifiers.is_empty() => drop(self.talk().press(true)),
            _ if field => {
                let newline =
                    key.code == KeyCode::Enter || (key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL));
                if let Some(field) = self.talk().field() {
                    if newline {
                        field.newline();
                    } else {
                        field.key(key);
                    }
                }
                self.talk().typed();
            }
            KeyCode::Char(' ') if self.talk().press(false) => {}
            _ => self.types(key),
        }
    }

    fn conversation_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.talk().step(false),
            KeyCode::Down => self.talk().step(true),
            KeyCode::Home => self.talk().go_to_start(),
            KeyCode::End => self.talk().go_to_end(),
            KeyCode::Enter => {
                let selected = self.shown().selected.map(|(key, _)| key);
                if selected.is_some_and(|key| crate::page::items(self.shown().doc(), key).is_some()) && self.talk().enter_question() {
                    self.area = Area::Question;
                } else {
                    self.talk().toggle();
                }
            }
            KeyCode::Backspace => drop(self.back()),
            _ => self.types(key),
        }
    }

    // ---- what the thread works on

    fn documents(&self) -> (&[ChecklistItem], &[AgentTask], Option<String>) {
        let (mut checklist, mut tasks, mut model): (&[_], &[_], _) = (&[], &[], None);
        for document in self.shown().rich().conversation_documents() {
            match document.typed() {
                Typed::Checklist(items) => checklist = items,
                Typed::Tasks(items) => tasks = items,
                _ if document.key == "model" => model = document.value.as_str().map(str::to_owned),
                _ => {}
            }
        }
        (checklist, tasks, model)
    }

    /// The shown thread's subagents: each thread it started, its title and
    /// the status of the task it is, if it says.
    fn subagents(&self) -> Vec<(String, String, Option<TaskStatus>)> {
        let (_, tasks, _) = self.documents();
        let task_of = |id: &str| tasks.iter().find(|task| task.child_thread_id.as_deref() == Some(id));
        let parent = &self.shown().thread;
        let listed = self.threads.iter().filter(|thread| thread.parent.as_ref().is_some_and(|p| p.thread_id == *parent));
        let mut out: Vec<_> = listed
            .map(|thread| {
                let task = task_of(&thread.thread_id);
                let title = thread.title.clone().or_else(|| task.map(|task| task.title.clone())).filter(|title| !title.is_empty());
                (thread.thread_id.clone(), title.unwrap_or_else(|| thread.thread_id.clone()), task.map(|task| task.status))
            })
            .collect();
        for task in tasks {
            if let Some(child) = task.child_thread_id.as_ref().filter(|child| !out.iter().any(|(id, ..)| id == *child)) {
                out.push((child.clone(), task.title.clone(), Some(task.status)));
            }
        }
        out
    }

    fn work(&self) -> Vec<WorkRow> {
        let (checklist, tasks, _) = self.documents();
        let head = |text: &str| WorkRow { text: text.to_owned(), style: STRONG, thread: None };
        let status = |status: TaskStatus| match status {
            TaskStatus::Running => ("running", PLAIN),
            TaskStatus::Completed => ("done", DIM),
            TaskStatus::Failed => ("failed", WRONG),
            TaskStatus::Cancelled => ("cancelled", DIM),
            TaskStatus::Unknown => ("", PLAIN),
        };
        let mut rows = vec![];
        if !checklist.is_empty() {
            rows.push(head("Checklist"));
            rows.extend(checklist.iter().map(|item| {
                let (mark, style) = match item.status {
                    ChecklistStatus::Completed => ("☑", DIM),
                    ChecklistStatus::InProgress => ("▸", ADDED),
                    _ => ("☐", PLAIN),
                };
                let active = item.active_form.as_ref().filter(|_| item.status == ChecklistStatus::InProgress);
                WorkRow { text: format!("  {mark} {}", active.unwrap_or(&item.content)), style, thread: None }
            }));
        }
        let own: Vec<_> = tasks.iter().filter(|task| task.child_thread_id.is_none()).collect();
        if !own.is_empty() {
            rows.push(head("Background tasks"));
            rows.extend(own.into_iter().map(|task| {
                let (word, style) = status(task.status);
                WorkRow { text: format!("  {} {word}", task.title), style, thread: None }
            }));
        }
        let subagents = self.subagents();
        if !subagents.is_empty() {
            rows.push(head("Subagents"));
            rows.extend(subagents.into_iter().map(|(thread, title, task)| {
                let (word, style) = task.map(status).unwrap_or_default();
                WorkRow { text: format!("  {title} {word}"), style, thread: Some(thread) }
            }));
        }
        rows
    }

    // ---- drawing

    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        if area.width < 12 || area.height < 6 {
            return;
        }
        let (across, down) = (usize::from(area.width), usize::from(area.height));
        let inside = across - 4;
        let finding = matches!(self.over, Some(Over::Find(_)));
        let caret = {
            let draft = &mut self.talk().draft;
            draft.rows(inside - 2);
            draft.caret()
        };
        let rows = self.talk().draft.rows(inside - 2).len();
        let most = COMPOSER_ROWS.min((down / 3).max(1));
        let composer = if finding { 1 } else { rows.min(most) };
        let body = down - 3 - composer;

        let buffer = frame.buffer_mut();
        Block::bordered().border_style(DIM).render(area, buffer);
        let at =
            |x: usize, y: usize, width: usize, height: usize| Rect::new(area.x + x as u16, area.y + y as u16, width as u16, height as u16);
        let divider = 1 + body;
        let mut whole = Canvas { buffer: &mut *buffer, area };
        whole.text(divider as i64, 0, &format!("├{}┤", "─".repeat(across - 2)), DIM);
        self.draw_title(&mut whole);
        let (editing, reading) = (self.area == Area::Question, self.area == Area::Conversation);
        let mut cursor = {
            let mut canvas = Canvas { buffer: &mut *buffer, area: at(1, 1, across - 3, body) };
            let caret = self.talk().draw(&mut canvas, editing, reading);
            caret.filter(|&(row, column)| canvas.shows(row) && column < canvas.width()).map(|(row, column)| (1 + column, 1 + row as usize))
        };
        let mut whole = Canvas { buffer: &mut *buffer, area };
        self.draw_place(&mut whole, body, divider);
        self.draw_status(&mut whole);
        let mut canvas = Canvas { buffer: &mut *buffer, area: at(2, divider + 1, inside, composer) };
        if finding {
            cursor = Some(self.draw_find(&mut canvas, divider + 1));
        } else if let Some(caret) = self.draw_composer(&mut canvas, caret, composer) {
            if self.area == Area::Composer && self.over.is_none() {
                cursor = Some((2 + caret.1, divider + 1 + caret.0));
            }
            self.draw_popup(buffer, at(2, 1, inside, body));
        }
        if let Some(Over::Work(selected)) = self.over {
            cursor = None;
            self.draw_work(buffer, at(2, 1, inside, body), selected);
        }
        if let Some((x, y)) = cursor {
            frame.set_cursor_position((area.x + x.min(across - 2) as u16, area.y + y as u16));
        }
        self.talk().page_back();
    }

    fn draw_title(&self, whole: &mut Canvas) {
        let model = self.documents().2.map(|model| format!(" {} ", cut(&model, whole.width() / 2))).unwrap_or_default();
        let right = whole.width().saturating_sub(2 + width(&model));
        whole.text(0, right, &model, DIM);
        let room = right.saturating_sub(4);
        whole.text(0, 1, &format!(" {} ", cut(&self.title(), room)), STRONG);
    }

    /// Where the reader is: a thumb on the right border, and what is new
    /// below.
    fn draw_place(&self, whole: &mut Canvas, body: usize, divider: usize) {
        let window = self.shown().window();
        if window.total > window.viewport {
            let share = |rows: f64| (rows / window.total * body as f64) as usize;
            let (from, tall) = (share(window.top), share(window.viewport).max(1));
            let from = if window.at_end { body - tall } else { from.min(body - tall) };
            for row in from..from + tall {
                whole.text(1 + row as i64, whole.width() - 1, "┃", DIM);
            }
        }
        if !window.at_end && window.total - window.top - window.viewport > 0.5 {
            let new = if window.new > 0 { format!(" ↓ {} new ", window.new) } else { " ↓ ".to_owned() };
            whole.text(divider as i64, whole.width().saturating_sub(2 + width(&new)), &new, FOCUS);
        }
    }

    fn status(&self) -> (String, Style) {
        let (standing, style) = self.standing();
        match &self.shown().notice {
            Some(notice) => (format!("{notice} · {standing}"), ASKS),
            None => (standing, style),
        }
    }

    fn standing(&self) -> (String, Style) {
        let talk = self.shown();
        match &talk.connection {
            None => return ("connecting…".to_owned(), DIM),
            Some(Connection::Retrying { why, .. }) => return (format!("lost its server, trying again: {}", refusal(why.clone())), WRONG),
            Some(Connection::Failed(why)) => return (format!("can't read it: {}", refusal(why.clone())), WRONG),
            Some(Connection::Finished { cut_short: true }) => return ("finished · its end wasn't kept".to_owned(), DIM),
            Some(Connection::Finished { cut_short: false }) => return ("finished".to_owned(), DIM),
            Some(Connection::Open) => {}
        }
        let (checklist, tasks, _) = self.documents();
        let moment = match talk.moment() {
            Moment::Running => {
                let tool = talk.rich().conversation_activity().1.unwrap_or_default();
                let ran = talk.running_since().map(|since| elapsed(now().saturating_sub(since)));
                ["working"]
                    .into_iter()
                    .map(str::to_owned)
                    .chain(ran)
                    .chain((!tool.is_empty()).then(|| cut(tool, 30)))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            Moment::Idle => "idle".to_owned(),
            Moment::NeedsInput if talk.asks().is_some_and(|asks| asks.reason != "approval") => "waiting for an answer".to_owned(),
            Moment::NeedsInput => "waiting for approval".to_owned(),
            Moment::Failed => format!("failed: {}", talk.failure().unwrap_or_default()),
        };
        let style = match talk.moment() {
            Moment::NeedsInput => ASKS,
            Moment::Failed => WRONG,
            _ => PLAIN,
        };
        let done = checklist.iter().filter(|item| item.status == ChecklistStatus::Completed).count();
        let tasks = tasks.iter().filter(|task| task.child_thread_id.is_none() && !finished(task.status)).count();
        let agents = self.subagents().iter().filter(|(.., status)| status.is_some_and(|status| !finished(status))).count();
        let parts = [
            Some(moment),
            (!checklist.is_empty()).then(|| format!("checklist {done}/{}", checklist.len())),
            counted(tasks, "task"),
            counted(agents, "agent"),
        ];
        (parts.into_iter().flatten().collect::<Vec<_>>().join(" · "), style)
    }

    fn draw_status(&self, whole: &mut Canvas) {
        let row = i64::from(whole.area.height) - 1;
        let hint = match (&self.over, self.area) {
            (Some(Over::Find(_)), _) => " Enter next · Esc close ",
            (Some(Over::Work(_)), _) => " Enter open · Esc close ",
            (None, Area::Composer) if self.shown().has_question() => " Tab to answer ",
            (None, Area::Question) => " Enter choose · Esc back ",
            (None, Area::Conversation) if self.talks.len() > 1 => " Enter fold · Backspace back ",
            (None, Area::Conversation) => " Enter fold ",
            _ if self.talks.len() > 1 => " Backspace back ",
            _ => "",
        };
        let (status, style) = self.status();
        let room = whole.width().saturating_sub(4);
        let status = cut(&status, room);
        whole.text(row, 1, &format!(" {status} "), style);
        if width(&status) + width(hint) + 4 < room {
            whole.text(row, whole.width() - 2 - width(hint), hint, DIM);
        }
    }

    fn draw_find(&mut self, canvas: &mut Canvas, row: usize) -> (usize, usize) {
        let found = self.shown().found();
        let Some(Over::Find(query)) = &mut self.over else { return (0, row) };
        let at = canvas.text(0, 0, "Find: ", PROMPT);
        let end = canvas.right(0, &found, DIM);
        let room = end.saturating_sub(at + 2).max(1);
        // The end typed at is what shows of a long query.
        query.rows(room);
        let (line, column) = query.caret();
        canvas.text(0, at, &query.text()[query.laid()[line].clone()], PLAIN);
        (2 + at + column, row)
    }

    /// Returns the caret's row and column, where it takes text.
    fn draw_composer(&mut self, canvas: &mut Canvas, (line, column): (usize, usize), shown: usize) -> Option<(usize, usize)> {
        let focused = self.area == Area::Composer;
        if !self.shown().takes_input() {
            if self.shown().rich().conversation_capabilities().is_some() {
                canvas.text(0, 0, "This conversation takes no input here", DIM);
            }
            return None;
        }
        canvas.text(0, 0, "> ", if focused { PROMPT } else { DIM });
        let hint = self.shown().completion().hint().map(|(at, hint)| (at, hint.to_owned()));
        let draft = &mut self.talk().draft;
        draft.rows(canvas.width() - 2);
        let first = line.saturating_sub(shown - 1);
        for (n, range) in draft.laid().iter().skip(first).take(shown).enumerate() {
            canvas.text(n as i64, 2, &draft.text()[range.clone()], PLAIN);
        }
        if let Some((_, hint)) = hint.filter(|(at, _)| *at == draft.cursor()) {
            canvas.text((line - first) as i64, 2 + column, &hint, DIM);
        }
        Some((line - first, 2 + column))
    }

    fn draw_popup(&self, buffer: &mut ratatui::buffer::Buffer, body: Rect) {
        let completion = self.shown().completion();
        let (first, rows) = completion.visible();
        if rows.is_empty() || self.area != Area::Composer {
            return;
        }
        let height = (rows.len() as u16).min(body.height);
        let area = Rect { y: body.bottom() - height, height, ..body };
        Clear.render(area, buffer);
        let mut canvas = Canvas { buffer, area };
        for (n, row) in rows.iter().enumerate() {
            let style = if completion.selected() == Some(first + n) { CHOSEN } else { PLAIN };
            let slash = if row.kind == RowKind::Dir { "/" } else { "" };
            let mut end = canvas.width();
            if let Some(group) = &row.group {
                end = canvas.right(n as i64, group, DIM);
            }
            let at = canvas.text(n as i64, 0, &cut(&format!(" {}{slash} ", row.name), end), style);
            canvas.text(n as i64, at + 1, &cut(&row.description, end.saturating_sub(at + 2)), DIM);
        }
    }

    fn draw_work(&self, buffer: &mut ratatui::buffer::Buffer, body: Rect, selected: usize) {
        let mut rows = self.work();
        if rows.is_empty() {
            rows.push(WorkRow { text: "No checklist, tasks or subagents".to_owned(), style: DIM, thread: None });
        }
        let height = (rows.len() as u16 + 2).min(body.height);
        let area = Rect { y: body.bottom() - height, height, ..body };
        Clear.render(area, buffer);
        Block::bordered().border_style(FOCUS).render(area, buffer);
        let inner = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), height.saturating_sub(2));
        let first = (selected + 1).saturating_sub(usize::from(inner.height));
        let mut canvas = Canvas { buffer, area: inner };
        for (n, row) in rows.iter().enumerate().skip(first).take(usize::from(inner.height)) {
            let style = if n == selected { row.style.patch(CHOSEN) } else { row.style };
            canvas.text((n - first) as i64, 0, &cut(&row.text, canvas.width()), style);
        }
    }
}
