//! What a helper writes: every line to its owner's log, and the last of them kept.

use std::{collections::VecDeque, future::Future, mem::take, pin::Pin};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::{ChildStderr, ChildStdout},
    select,
};

use super::Log;
use crate::lines::line_text;

/// How much of a run's output its end keeps: whole lines, and always the last, so that an owner
/// that masks secrets never meets half of one.
const LAST: usize = 2048;
/// A line longer than this is logged in pieces, so one without an end is not held for ever.
const MAX_LINE: usize = 64 << 10;

pub(super) struct Output<L> {
    pub log: L,
    last: VecDeque<String>,
    kept: usize,
}

impl<L: Log> Output<L> {
    pub fn new(log: L) -> Self {
        Self { log, last: VecDeque::new(), kept: 0 }
    }

    /// Reads a run's pipes to their ends as the returned future is polled.
    pub fn read(&mut self, stderr: Option<ChildStderr>, stdout: Option<ChildStdout>) -> Reading<'_> {
        let read = async move {
            let (mut stderr, mut stdout) = (Lines::new(stderr), Lines::new(stdout));
            loop {
                let line = select! {
                    Some(line) = stderr.next() => line,
                    Some(line) = stdout.next() => line,
                    else => return,
                };
                self.log.output(&line);
                self.keep(line);
            }
        };
        Reading { read: Box::pin(read), done: false }
    }

    fn keep(&mut self, line: String) {
        self.kept += line.len() + 1;
        self.last.push_back(line);
        while self.kept > LAST && self.last.len() > 1 {
            self.kept -= self.last.pop_front().map_or(0, |line| line.len() + 1);
        }
    }

    /// The last lines read since this was last asked.
    pub fn take_last(&mut self) -> String {
        self.kept = 0;
        take(&mut self.last).make_contiguous().join("\n").trim_end().to_owned()
    }
}

pub(super) struct Reading<'a> {
    read: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
    /// Every pipe has closed: nothing that holds one is left.
    pub done: bool,
}

impl Reading<'_> {
    /// Returns once every pipe has closed. Dropping this future loses nothing.
    pub async fn finish(&mut self) {
        if !self.done {
            self.read.as_mut().await;
            self.done = true;
        }
    }
}

/// A pipe's lines as they come; None once it has closed.
struct Lines<R> {
    pipe: Option<BufReader<R>>,
    /// A line begun: it outlives a dropped `next`.
    begun: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    fn new(pipe: Option<R>) -> Self {
        Self { pipe: pipe.map(BufReader::new), begun: Vec::new() }
    }

    async fn next(&mut self) -> Option<String> {
        let pipe = self.pipe.as_mut()?;
        let room = (MAX_LINE - self.begun.len()) as u64;
        let read = pipe.take(room).read_until(b'\n', &mut self.begun).await;
        if !matches!(read, Ok(1..)) {
            self.pipe = None;
        }
        (!self.begun.is_empty()).then(|| line_text(take(&mut self.begun)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lost;
    impl Log for Lost {
        fn output(&mut self, _: &str) {}
        fn note(&mut self, _: &str) {}
    }

    // Behaviour: a run's end keeps the last whole lines within the limit, and the last line however
    // long it is; the next run starts with none.
    #[test]
    fn the_last_lines_are_kept_whole() {
        let mut output = Output::new(Lost);
        for line in ["dropped".to_owned(), "a".repeat(LAST - 6), "last".to_owned()] {
            output.keep(line);
        }
        assert_eq!(output.take_last(), format!("{}\nlast", "a".repeat(LAST - 6)));
        output.keep("before".into());
        output.keep("b".repeat(LAST + 1));
        assert_eq!(output.take_last(), "b".repeat(LAST + 1));
        assert_eq!(output.take_last(), "");
    }
}
