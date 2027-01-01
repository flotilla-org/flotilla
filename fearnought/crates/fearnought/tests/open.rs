//! `fearnought open`'s screen, driven by its keys against the real server.
mod common;

use std::sync::mpsc::Receiver;
use std::time::Instant;

use common::{test_feeder, waker, Served, WITHIN};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use fearnought_tui::{Next, Screen, State};
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::Terminal;
use rigging_alloc::{counted, CountingAllocator};
use serde_json::json;
use unicode_width::UnicodeWidthStr;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The component in a terminal of its own.
struct Viewer {
    screen: Screen,
    terminal: Terminal<TestBackend>,
    woken: Receiver<()>,
}

impl Viewer {
    fn open(served: &Served, width: u16, height: u16) -> Viewer {
        // A thread that was never read and isn't there yet is refused for good.
        declared(served);
        let (wake, woken) = waker();
        let screen = Screen::open(served.endpoint(), "t1", "", wake);
        Viewer { screen, terminal: Terminal::new(TestBackend::new(width, height)).unwrap(), woken }
    }

    fn draw(&mut self) -> String {
        // Not the backend's, which keeps what a terminal loses under the
        // second cell of a wide character.
        let buffer = self.terminal.draw(|frame| self.screen.draw(frame)).unwrap().buffer.clone();
        let width = usize::from(buffer.area.width);
        let row = |cells: &[Cell]| {
            let mut hidden = 0;
            let mut row = String::new();
            for cell in cells {
                if hidden == 0 {
                    row.push_str(cell.symbol());
                    hidden = cell.symbol().width();
                }
                hidden = hidden.saturating_sub(1);
            }
            row + "\n"
        };
        buffer.content.chunks(width).map(row).collect()
    }

    /// Draws as the program does, for each wake, until `done` of the screen.
    fn until(&mut self, what: &str, done: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + WITHIN;
        loop {
            self.screen.pump();
            let shown = self.draw();
            if done(&shown) {
                return shown;
            }
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("no {what}:\n{shown}"));
            let _ = self.woken.recv_timeout(left);
        }
    }

    fn shows(&mut self, text: &str) -> String {
        self.until(text, |shown| shown.contains(text))
    }

    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Next {
        let next = self.screen.handle(Event::Key(KeyEvent::new(code, modifiers)));
        self.draw();
        next
    }

    fn key(&mut self, code: KeyCode) {
        self.press(code, KeyModifiers::NONE);
    }

    fn control(&mut self, c: char) -> Next {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn types(&mut self, text: &str) {
        text.chars().for_each(|c| self.key(KeyCode::Char(c)));
    }

    fn sends(&mut self, text: &str) {
        self.types(text);
        self.key(KeyCode::Enter);
    }

    /// The composer's rows, without the frame.
    fn composer(&mut self) -> String {
        let shown = self.draw();
        let below = shown.lines().skip_while(|line| !line.contains('├')).skip(1).filter(|line| line.starts_with('│'));
        below.map(|line| line.trim_start_matches("│ ").trim_end_matches(['│', ' '])).collect::<Vec<_>>().join("\n")
    }

    fn row(&mut self, text: &str) -> Option<usize> {
        self.draw().lines().position(|line| line.contains(text))
    }
}

/// The rows without the right border, whose thumb goes by estimates of what
/// each client has yet to draw.
fn unbarred(shown: &str) -> Vec<String> {
    shown.lines().map(|line| line.trim_end_matches(['│', '┃']).to_owned()).collect()
}

fn served(feeder: &str) -> Served {
    Served::start(&[test_feeder(feeder)], &[])
}

fn declared(served: &Served) {
    served.until("/threads/t1/events?before=9000000000000000", "its status", |v| v.to_string().contains("\"status\""));
}

#[test]
fn a_turn_reads_as_blocks_that_fold_and_open() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 80, 50);
    viewer.shows("idle");
    viewer.sends("show");
    viewer.shows("Thread t1");
    let shown = viewer.shows("waiting for approval · checklist 2/5 · 1 task · 1 agent");
    for text in ["test-model-1", "› show", "▸ Ran 1 command · read 2 files", "1. read the 長さ first", "│ 行", "+1 −1", "250ms"]
    {
        assert!(shown.contains(text), "no {text}:\n{shown}");
    }
    assert!(shown.contains("▾ Run cargo test") && shown.contains("? waiting"), "the call that asks is open:\n{shown}");
    assert!(shown.contains("[ Approve ]  [ Approve for this session ]  [ Deny ]"), "{shown}");
    assert!(!shown.contains("let end = start;"), "the edit comes folded:\n{shown}");
    viewer.key(KeyCode::BackTab);
    while viewer.row("▌▸ Edit src/parser.rs").is_none() {
        viewer.key(KeyCode::Up);
    }
    viewer.key(KeyCode::Enter);
    let open = viewer.draw();
    assert!(open.contains("▾ Edit src/parser.rs") && open.contains("+    let end = start + len;"), "{open}");
    viewer.key(KeyCode::Down);
    viewer.key(KeyCode::Enter);
    assert!(!viewer.draw().contains("start + len;"), "a fold from inside folds what holds it");
}

#[test]
fn scrolling_back_pages_in_what_came_before_and_find_goes_to_it() {
    let served = Served::start(&[test_feeder("--thread t1 --history 300")], &["--page", "4000"]);
    let mut viewer = Viewer::open(&served, 60, 20);
    let shown = viewer.shows("answer 300");
    assert!(!shown.contains("answer 280"));
    let wheel = |kind| Event::Mouse(MouseEvent { kind, column: 5, row: 5, modifiers: KeyModifiers::NONE });
    viewer.screen.handle(wheel(MouseEventKind::ScrollUp));
    assert!(viewer.draw().contains(" ↓ "), "it no longer follows the end");
    let deadline = Instant::now() + WITHIN;
    while !viewer.draw().contains("question 1 ") {
        assert!(Instant::now() < deadline, "never the first:\n{}", viewer.draw());
        viewer.key(KeyCode::PageUp);
        viewer.screen.pump();
    }
    viewer.control('f');
    viewer.types("question 217");
    let found = viewer.shows("1 of 1");
    assert!(found.contains("› question 217"), "{found}");
    viewer.key(KeyCode::Esc);
    assert!(viewer.draw().contains("question 217"), "closing find stays there");
}

#[test]
fn the_composer_takes_several_lines_and_a_paste_and_recalls_prompts() {
    let served = served("--thread t1 --history 2");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("answer 2");
    viewer.types("one");
    viewer.press(KeyCode::Enter, KeyModifiers::SHIFT);
    viewer.types("two");
    viewer.control('j');
    viewer.screen.handle(Event::Paste("three\r\nfour\u{1b}[31m\u{7}".to_owned()));
    assert_eq!(viewer.composer(), "> one\n  two\n  three\n  four[31m");
    viewer.key(KeyCode::Enter);
    viewer.shows("echo: one");
    viewer.until("the prompt in the conversation", |shown| !shown.contains("sending"));
    assert_eq!(viewer.composer(), ">");
    viewer.key(KeyCode::Up);
    assert!(viewer.composer().starts_with("> one\n  two"));
    viewer.key(KeyCode::Up);
    assert_eq!(viewer.composer(), "> question 2");
    viewer.key(KeyCode::Down);
    viewer.key(KeyCode::Down);
    assert_eq!(viewer.composer(), ">");
    // From the end of a row to one that wraps before that column.
    viewer.types(&format!("{} {}", "a".repeat(30), "b".repeat(40)));
    viewer.key(KeyCode::Up);
    viewer.types("X");
    assert!(viewer.composer().starts_with(&format!("> {}X", "a".repeat(30))), "{}", viewer.composer());
    assert_eq!(viewer.control('c'), Next::Stay, "it clears the draft first");
    assert_eq!(viewer.control('d'), Next::Leave);
}

#[test]
fn a_prompt_steers_or_queues_and_a_queued_one_comes_back() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("hang");
    viewer.shows("working");
    viewer.types("later");
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    assert!(viewer.shows("queued").contains("› later"));
    viewer.control('r');
    let back = viewer.until("the prompt back", |shown| !shown.contains("queued"));
    assert!(!back.contains("› later"), "{back}");
    assert_eq!(viewer.composer(), "> later");
    // What a stop drops isn't lost.
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    viewer.shows("queued");
    served.until("/threads/t1/given", "the queued prompt", |given| given.to_string().contains("later"));
    viewer.key(KeyCode::Esc);
    viewer.shows("back in the com");
    assert_eq!(viewer.composer(), "> later");
    viewer.control('c');
    viewer.sends("hang");
    viewer.shows("working");
    viewer.sends("now");
    viewer.shows("echo: now");
}

#[test]
fn a_prompt_taken_back_before_the_thread_has_it_comes_back() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("hang");
    viewer.shows("working");
    // The feeder takes this one only once it is asked for something else.
    viewer.types("late");
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    served.until("/threads/t1/given", "the queued prompt", |given| given.to_string().contains("late"));
    viewer.control('r');
    assert_eq!(served.post("/threads/t1/tasks/k1/stop", json!({})).0, 200);
    viewer.until("the prompt back", |shown| !shown.contains("queued"));
    assert_eq!(viewer.composer(), "> late");
    assert_eq!(served.get("/threads/t1/given").1["messages"], json!([]));
    // One the thread refuses comes back by that alone, and says why.
    viewer.types(" no");
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    served.until("/threads/t1/given", "the prompt to refuse", |given| given.to_string().contains("late no"));
    viewer.control('r');
    assert_eq!(served.post("/threads/t1/tasks/k1/stop", json!({})).0, 200);
    viewer.shows("too late");
    assert_eq!(viewer.composer(), "> late no");
}

#[test]
fn only_what_the_thread_offers_can_be_asked_of_it() {
    let fixed = served("--thread t1 --no-withdraw");
    let mut viewer = Viewer::open(&fixed, 70, 24);
    viewer.shows("idle");
    viewer.sends("hang");
    viewer.shows("working");
    viewer.types("later");
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    viewer.shows("queued");
    viewer.control('r');
    assert!(viewer.draw().contains("gives no prompt back"));
    let watched = served("--thread t1 --watch-only");
    let mut viewer = Viewer::open(&watched, 70, 24);
    viewer.shows("takes no input here");
    viewer.sends("hello");
    assert!(!viewer.draw().contains("hello"));
}

#[test]
fn an_answer_given_by_one_client_shows_in_the_other() {
    let served = served("--thread t1");
    let (mut one, mut other) = (Viewer::open(&served, 70, 24), Viewer::open(&served, 70, 24));
    one.shows("idle");
    one.sends("ask");
    one.shows("[ Approve ]");
    other.shows("[ Approve ]");
    assert_eq!(other.screen.report().state, State::Permission);
    // Typing goes to the composer, and what is sent waits behind the question.
    one.key(KeyCode::Tab);
    one.sends("y");
    assert_eq!(one.composer(), ">");
    other.shows("[ Approve ]");
    one.key(KeyCode::Tab);
    one.key(KeyCode::Right);
    one.key(KeyCode::Enter);
    one.shows("✓ decision: Deny");
    let shown = other.shows("✓ decision: Deny");
    assert!(!shown.contains("[ Approve ]"), "{shown}");
    other.shows("answered: deny");
}

#[test]
fn a_form_is_filled_in_and_sent() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 70, 30);
    viewer.shows("idle");
    viewer.sends("form");
    let asked = viewer.shows("What shall it be?");
    assert!(asked.contains("( ) blue") && asked.contains("[ ] Say it loudly"), "{asked}");
    assert!(viewer.shows("waiting for an answer").contains("Name"));
    viewer.key(KeyCode::Tab);
    viewer.key(KeyCode::Down);
    viewer.key(KeyCode::Char(' '));
    assert!(viewer.draw().contains("(•) green"));
    (0..3).for_each(|_| viewer.key(KeyCode::Down));
    viewer.types("Åsa 長");
    viewer.key(KeyCode::Down);
    viewer.key(KeyCode::Char(' '));
    assert!(viewer.draw().contains("[x] Say it loudly"), "{}", viewer.draw());
    viewer.key(KeyCode::Down);
    viewer.key(KeyCode::Enter);
    viewer.shows(r#"answered: {"colour":"green","loud":true,"name":"Åsa 長"}"#);
}

#[test]
fn the_work_panel_goes_to_a_subagent_and_back() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 80, 40);
    viewer.shows("idle");
    viewer.sends("show");
    viewer.shows("1 agent");
    viewer.types("half");
    viewer.control('t');
    let panel = viewer.shows("Subagents");
    for text in ["☑ Step 1", "▸ Step 3", "☐ Step 5", "make watch running", "Look for callers running"] {
        assert!(panel.contains(text), "no {text}:\n{panel}");
    }
    viewer.key(KeyCode::Enter);
    viewer.shows("Thread t1 › Look for callers");
    viewer.shows("Two callers found");
    viewer.shows("takes no input here");
    viewer.key(KeyCode::Backspace);
    viewer.shows("waiting for approval");
    assert_eq!(viewer.composer(), "> half");
}

#[test]
fn commands_and_files_complete() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 80, 40);
    viewer.shows("idle");
    viewer.sends("show");
    viewer.shows("waiting for approval");
    viewer.types("/r");
    assert!(viewer.shows("Look over the change").contains("review"));
    viewer.key(KeyCode::Tab);
    assert_eq!(viewer.composer(), "> /review [branch]");
    viewer.types("@pars");
    viewer.shows("src/pars.rs");
    viewer.key(KeyCode::Enter);
    assert_eq!(viewer.composer(), "> /review @src/pars.rs");
}

#[test]
fn a_server_lost_and_back_leaves_the_reader_where_they_were() {
    lost_and_back(false);
}

// Where older turns are being asked for as it goes.
#[test]
fn a_server_lost_and_back_goes_on_to_older_turns() {
    lost_and_back(true);
}

/// `viewer` once it shows what the server now says, not what it kept: that
/// another client has started a turn. It is started only once the viewer has
/// its snapshot: one holding that turn as well would begin a turn later.
fn read_anew(served: &Served, viewer: &mut Viewer) -> String {
    viewer.until("its server back", |shown| !shown.contains("lost its server"));
    let mut other = Viewer::open(served, 60, 20);
    other.shows("idle");
    other.sends("hang");
    viewer.shows("working")
}

/// A viewer of a long thread, paged back to where `text` shows.
fn read_back_to(text: &str) -> (Served, Viewer) {
    // Its feeder is slower than the server, which refuses the thread until then.
    let served = Served::start(&[test_feeder("--thread t1 --history 200 --start-after 1000")], &["--page", "3000"]);
    // The viewer has seen more than the new server will hold, so it reads
    // anew. With that turn in its snapshot, its pages start a turn later than
    // the new server's will.
    let mut other = Viewer::open(&served, 60, 20);
    other.shows("answer 200");
    other.sends("hello");
    other.shows("echo: hello");
    other.shows("idle");
    let mut viewer = Viewer::open(&served, 60, 20);
    viewer.shows("echo: hello");
    let deadline = Instant::now() + WITHIN;
    while !viewer.draw().contains(text) {
        assert!(Instant::now() < deadline, "never {text}:\n{}", viewer.draw());
        viewer.key(KeyCode::PageUp);
        viewer.screen.pump();
    }
    (served, viewer)
}

fn body(shown: &str) -> Vec<String> {
    unbarred(shown).into_iter().skip(1).take(16).collect()
}

fn lost_and_back(at_start: bool) {
    let (mut served, mut viewer) = read_back_to("question 120");
    viewer.types("half a thought");
    let mut before = viewer.draw();
    served.kill();
    assert!(viewer.shows("lost its server").contains("half a thought"));
    if at_start {
        viewer.key(KeyCode::BackTab);
        viewer.key(KeyCode::Home);
        before = viewer.draw();
        viewer.key(KeyCode::Esc);
    }
    served.restart();
    assert_eq!(body(&read_anew(&served, &mut viewer)), body(&before));
    viewer.key(KeyCode::BackTab);
    let deadline = Instant::now() + WITHIN;
    while !viewer.draw().contains("question 1 ") {
        assert!(Instant::now() < deadline, "never the first question:\n{}", viewer.draw());
        viewer.key(KeyCode::Home);
        viewer.screen.pump();
    }
    viewer.key(KeyCode::Esc);
    viewer.key(KeyCode::Enter);
    viewer.shows("echo: half a thought");
}

#[test]
fn a_server_lost_and_back_keeps_the_line_read_in_a_long_block() {
    let mut served = Served::start(&[test_feeder("--thread t1 --prompt uneven --start-after 1000")], &[]);
    let mut viewer = Viewer::open(&served, 60, 20);
    viewer.shows("idle");
    viewer.shows("xxxx");
    viewer.sends("hello");
    viewer.shows("echo: hello");
    while viewer.row("line 38 ").is_none() {
        viewer.key(KeyCode::PageUp);
    }
    let before = viewer.draw();
    served.kill();
    viewer.shows("lost its server");
    served.restart();
    assert_eq!(body(&read_anew(&served, &mut viewer)), body(&before));
}

// The new pages reach back to question 122 exactly: until the next one nothing
// is above it, not even the blank row read here.
#[test]
fn a_server_lost_and_back_keeps_the_blank_row_read_above_a_pages_first_turn() {
    let (mut served, mut viewer) = read_back_to("question 122 ");
    while viewer.row("question 122 ") != Some(2) {
        if viewer.row("question 122 ").is_some_and(|row| row > 2) {
            viewer.key(KeyCode::PageDown);
        } else {
            // A page of a screen a row taller, less one of this: a row up.
            viewer.terminal.backend_mut().resize(60, 21);
            viewer.draw();
            viewer.key(KeyCode::PageUp);
            viewer.terminal.backend_mut().resize(60, 20);
            viewer.draw();
            viewer.key(KeyCode::PageDown);
        }
    }
    let before = viewer.draw();
    served.kill();
    viewer.shows("lost its server");
    served.restart();
    assert_eq!(body(&read_anew(&served, &mut viewer)), body(&before));
}

#[test]
fn a_command_the_harness_runs_itself_does_not_come_back() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("/compact");
    viewer.until("it settled", |shown| shown.contains("▸ /compact") && !shown.contains("sending") && shown.contains("idle"));
    assert_eq!(viewer.composer(), ">");
}

// As when the thread's idle from before the prompt is read after it: the
// prompt looks dropped until the command shows.
#[test]
fn a_command_given_back_before_the_harness_runs_it_goes_once_it_has() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("/compact later");
    viewer.shows("back in the com");
    assert_eq!(viewer.composer(), "> /compact later");
    // Another client's, of other arguments, isn't it.
    let other = json!({"messages": [{"id": "other", "role": "user", "content": "/compact docs"}]});
    assert_eq!(served.post("/threads/t1/run", other).0, 202);
    viewer.shows("▸ /compact");
    assert_eq!(viewer.composer(), "> /compact later");
    assert_eq!(served.post("/threads/t1/tasks/k1/stop", json!({})).0, 200);
    viewer.until("the second command", |shown| shown.matches("▸ /compact").count() == 2);
    assert_eq!(viewer.composer(), ">");
}

#[test]
fn a_command_shown_and_then_refused_comes_back_and_says_why() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("/compact refused");
    viewer.shows("▸ /compact");
    assert_eq!(served.post("/threads/t1/tasks/k1/stop", json!({})).0, 200);
    viewer.shows("too late");
    assert_eq!(viewer.composer(), "> /compact refused");
}

#[test]
fn a_prompt_queued_on_a_server_that_is_lost_comes_back() {
    let mut served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.sends("hang");
    viewer.shows("working");
    viewer.types("later");
    viewer.press(KeyCode::Enter, KeyModifiers::ALT);
    served.until("/threads/t1/given", "the queued prompt", |given| given.to_string().contains("later"));
    served.kill();
    served.restart();
    // Whether or not the server's answer got out before it went.
    viewer.shows("> later");
    let shown = viewer.until("the prompt back", |shown| !shown.contains("queued"));
    assert!(!shown.contains("› later"), "{shown}");
}

#[test]
fn a_form_taller_than_the_screen_shows_the_input_with_the_keyboard() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 11);
    viewer.shows("idle");
    viewer.sends("form");
    viewer.shows("waiting for an answer");
    viewer.key(KeyCode::Tab);
    let inputs = ["( ) red", "( ) green", "( ) blue", "( ) grey", "Name", "[ ] Say it loudly", "[ Submit ]"];
    for input in inputs {
        assert!(viewer.draw().contains(input), "no {input}:\n{}", viewer.draw());
        viewer.key(KeyCode::Down);
    }
}

#[test]
fn a_server_lost_and_back_leaves_what_was_opened_and_half_answered() {
    let mut served = Served::start(&[test_feeder("--thread t1 --prompt show --prompt form --start-after 1000")], &[]);
    let mut viewer = Viewer::open(&served, 80, 60);
    viewer.shows("What shall it be?");
    viewer.sends("hello");
    viewer.shows("echo: hello");
    viewer.key(KeyCode::BackTab);
    while viewer.row("▌▸ Edit src/parser.rs").is_none() {
        viewer.key(KeyCode::Up);
    }
    viewer.key(KeyCode::Enter);
    viewer.key(KeyCode::Tab);
    viewer.key(KeyCode::Tab);
    // Past the approval's three buttons, and red and green.
    (0..5).for_each(|_| viewer.key(KeyCode::Down));
    viewer.key(KeyCode::Char(' '));
    let before = viewer.draw();
    assert!(before.contains("start + len;") && before.contains("(•) blue"), "{before}");
    served.kill();
    viewer.shows("lost its server");
    served.restart();
    let after = viewer.until("it all again", |shown| shown.contains("waiting for an answer") && shown.contains("(•) blue"));
    assert!(after.contains("start + len;"), "{after}");
}

#[test]
fn wide_text_a_large_paste_and_resizes_while_it_streams_draw_as_if_drawn_afresh() {
    let served = served("--thread t1");
    let mut viewer = Viewer::open(&served, 60, 24);
    viewer.shows("idle");
    viewer.screen.handle(Event::Paste("漢字かな\tab\n".repeat(20_000)));
    assert!(viewer.composer().lines().next().unwrap().contains("漢字かな    ab"), "{}", viewer.draw());
    viewer.control('c');
    viewer.sends("stream");
    let mut sizes = [(33, 17), (90, 30), (12, 6), (61, 24)].into_iter().cycle();
    viewer.until("the start of it", |shown| shown.contains("piece"));
    loop {
        viewer.screen.pump();
        let shown = viewer.draw();
        let (width, height) = sizes.next().unwrap();
        viewer.terminal.backend_mut().resize(width, height);
        if shown.contains("piece 1999") && shown.contains("idle") {
            break;
        }
    }
    viewer.terminal.backend_mut().resize(47, 21);
    let mut fresh = Viewer::open(&served, 47, 21);
    // Each hears the title apart from the conversation.
    let all = |shown: &str| ["Thread t1", "piece 1999", "idle"].iter().all(|text| shown.contains(text));
    let afresh = fresh.until("the end of it", all);
    viewer.until("the end of it", all);
    assert_eq!(unbarred(&viewer.draw()), unbarred(&afresh));
    assert!(afresh.contains("piece 1999 漢字"), "{afresh}");
}

/// What drawing allocates after a key, over a few that change the screen.
fn drawing(history: u32) -> u64 {
    let served = Served::start(&[test_feeder(&format!("--thread t1 --history {history}"))], &["--page", "100000000"]);
    let mut viewer = Viewer::open(&served, 80, 40);
    viewer.shows(&format!("answer {history}"));
    let (_, counts) = counted(|| {
        for _ in 0..10 {
            viewer.key(KeyCode::PageUp);
        }
        for _ in 0..10 {
            viewer.key(KeyCode::Char('x'));
        }
    });
    counts.allocated_bytes
}

#[test]
fn drawing_costs_what_is_on_screen_however_long_the_conversation() {
    let (short, long) = (drawing(150), drawing(6_000));
    assert!(long < short * 5 / 4, "{long} bytes allocated over 6,000 turns, {short} over 150");
}
