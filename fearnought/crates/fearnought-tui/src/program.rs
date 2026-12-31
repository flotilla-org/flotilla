//! The program round the component: the terminal, its events, and choosing a
//! conversation.
use std::io::{self, stdout, IsTerminal, Stdout, Write};
use std::panic::{set_hook, take_hook};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Once};
use std::thread;

use crossterm::cursor::Show;
use crossterm::event::{
    read, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::style::Print;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use fearnought_client::Endpoint;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::{Block, Widget};
use ratatui::Terminal;
#[cfg(unix)]
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    iterator::Signals,
};

use crate::cells::{cut, Canvas};
use crate::report::CLEAR;
use crate::screen::{Next, Screen};
use crate::style::{CHOSEN, DIM, PLAIN};

pub struct Opened {
    pub endpoint: Endpoint,
    pub thread: String,
    /// What to call it; empty for its own title.
    pub name: String,
}

/// A conversation to pick: what it is, and what it is doing.
pub struct Choice {
    pub name: String,
    pub detail: String,
}

pub enum Source {
    Conversation(Opened),
    Pick(Vec<Choice>, Box<dyn FnOnce(usize) -> Result<Opened, String>>),
}

enum Came {
    Event(Event),
    /// Something waits in the component.
    Woken,
    /// Told to end, or the terminal is gone.
    Closed,
}

/// The terminal is ours. Whoever clears it puts the terminal back.
static HELD: AtomicBool = AtomicBool::new(false);

struct Held;

impl Held {
    fn hold() -> io::Result<Held> {
        static HOOKED: Once = Once::new();
        HOOKED.call_once(|| {
            let ui = thread::current().id();
            let before = take_hook();
            set_hook(Box::new(move |panic| {
                // A panic elsewhere doesn't end the program.
                if thread::current().id() == ui {
                    release();
                }
                before(panic);
            }));
        });
        enable_raw_mode()?;
        HELD.store(true, Ordering::Release);
        let held = Held;
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste, EnableMouseCapture)?;
        // For Shift+Enter; a terminal without the protocol ignores it, and
        // Windows' console refuses it.
        let _ = execute!(stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
        Ok(held)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        release();
    }
}

fn release() {
    if !HELD.swap(false, Ordering::AcqRel) {
        return;
    }
    let mut out = stdout();
    let _ = execute!(out, Print(CLEAR), PopKeyboardEnhancementFlags);
    let _ = execute!(out, DisableMouseCapture, DisableBracketedPaste, LeaveAlternateScreen, Show);
    let _ = disable_raw_mode();
}

fn listen(came: Sender<Came>) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut signals = Signals::new([SIGTERM, SIGHUP, SIGINT])?;
        let came = came.clone();
        thread::spawn(move || {
            signals.forever().next();
            let _ = came.send(Came::Closed);
        });
    }
    thread::spawn(move || loop {
        let next = match read() {
            // The pointer moves far more often than anything here is drawn for.
            Ok(Event::Mouse(mouse)) if !matches!(mouse.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) => continue,
            Ok(event) => Came::Event(event),
            Err(_) => Came::Closed,
        };
        let closed = matches!(next, Came::Closed);
        if came.send(next).is_err() || closed {
            return;
        }
    });
    Ok(())
}

type Screened = Terminal<CrosstermBackend<Stdout>>;

/// Opens `source` on this terminal until the user leaves.
pub fn run(source: Source) -> Result<(), String> {
    let failed = |error: io::Error| error.to_string();
    if !stdout().is_terminal() {
        return Err("open needs a terminal; `fearnought follow` writes a conversation as text".to_owned());
    }
    let _held = Held::hold().map_err(failed)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout())).map_err(failed)?;
    let (sender, came) = channel();
    listen(sender.clone()).map_err(failed)?;
    let opened = match source {
        Source::Conversation(opened) => opened,
        Source::Pick(choices, open) => match pick(&mut terminal, &came, &choices).map_err(failed)? {
            Some(chosen) => open(chosen)?,
            None => return Ok(()),
        },
    };
    let wake = Arc::new(move || drop(sender.send(Came::Woken)));
    let screen = Screen::open(opened.endpoint, &opened.thread, &opened.name, wake);
    converse(&mut terminal, &came, screen).map_err(failed)
}

fn converse(terminal: &mut Screened, came: &Receiver<Came>, mut screen: Screen) -> io::Result<()> {
    let mut reported = None;
    loop {
        terminal.draw(|frame| screen.draw(frame))?;
        let report = screen.report();
        if reported.as_ref() != Some(&report) {
            let mut out = stdout();
            out.write_all(report.sequence().as_bytes())?;
            out.flush()?;
            reported = Some(report);
        }
        let first = match screen.due() {
            Some(within) => came.recv_timeout(within),
            None => came.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let mut next = match first {
            Ok(first) => Some(first),
            Err(RecvTimeoutError::Timeout) => {
                screen.go_on();
                None
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // All that waits is taken before drawing once for it.
        let mut woken = false;
        while let Some(event) = next {
            match event {
                Came::Event(event) => {
                    if screen.handle(event) == Next::Leave {
                        return Ok(());
                    }
                }
                Came::Woken => woken = true,
                Came::Closed => return Ok(()),
            }
            next = came.try_recv().ok();
        }
        if woken {
            screen.pump();
        }
    }
}

fn pick(terminal: &mut Screened, came: &Receiver<Came>, choices: &[Choice]) -> io::Result<Option<usize>> {
    let mut at = 0usize;
    loop {
        terminal.draw(|frame| {
            let area = frame.area();
            let buffer = frame.buffer_mut();
            Block::bordered().border_style(DIM).title(" Open a conversation ").render(area, buffer);
            let mut canvas = Canvas { buffer, area: area.inner(ratatui::layout::Margin::new(2, 1)) };
            // Two rows each: a name, and what it is doing.
            let first = (at + 1).saturating_sub(usize::from(canvas.area.height / 2).max(1));
            for (n, choice) in choices.iter().enumerate().skip(first) {
                let row = 2 * (n - first) as i64;
                let room = canvas.width();
                canvas.text(row, 0, &cut(&choice.name, room), if n == at { CHOSEN } else { PLAIN });
                canvas.text(row + 1, 2, &cut(&choice.detail, room.saturating_sub(2)), DIM);
            }
            if choices.is_empty() {
                canvas.text(0, 0, "No conversation is running", DIM);
            }
        })?;
        match came.recv() {
            Ok(Came::Event(Event::Key(key))) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Up => at = at.saturating_sub(1),
                KeyCode::Down => at = (at + 1).min(choices.len().saturating_sub(1)),
                KeyCode::Enter if !choices.is_empty() => return Ok(Some(at)),
                KeyCode::Esc | KeyCode::Char('q') => return Ok(None),
                KeyCode::Char('c' | 'd') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
                _ => {}
            },
            Ok(Came::Closed) | Err(_) => return Ok(None),
            Ok(_) => {}
        }
    }
}
