//! Reader for `.cast` (asciicast v3 NDJSON) files.
//!
//! Provides helpers for reading events from an arbitrary offset within a
//! recording, and for locating snapshot events.
//!
//! Offsets are positions in the recording, not in the file: they count on when
//! a recording is discarded, and the header of the new file says at which one
//! it starts. For a recording that was never discarded the two are the same.
//! Offset 0 always means the start of what is held. Any other offset from
//! before the file's start is refused with [`CastError::Discarded`], as is a
//! read under way when the file is discarded.

use std::{
    fmt,
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use crate::asciicast::{decode_event, Event, EventCode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastError {
    /// What was asked for was deleted on purpose.
    Discarded(String),
    Read(String),
}

impl fmt::Display for CastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Discarded(message) | Self::Read(message) => f.write_str(message),
        }
    }
}

impl CastError {
    fn discarded_while_read() -> Self {
        Self::Discarded("the recording was discarded while it was being read".to_string())
    }
}

impl From<CastError> for String {
    fn from(err: CastError) -> Self {
        err.to_string()
    }
}

/// The offsets that a cast file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub start: u64,
    pub end: u64,
}

impl Bounds {
    /// `offset` with 0 as the start of what is held, unless it was discarded.
    pub fn held(&self, offset: u64) -> Result<u64, CastError> {
        match offset {
            0 => Ok(self.start),
            offset if offset < self.start => Err(CastError::Discarded(format!(
                "offset {offset} is in a part of the recording that was discarded; what is held starts at {}",
                self.start
            ))),
            offset => Ok(offset),
        }
    }

    /// [`Self::held`] for a reader that comes back: once this recording is
    /// discarded, the offset is refused. 0 would mean the start of the next.
    pub(crate) fn pin(&self, offset: u64) -> Result<u64, CastError> {
        self.held(offset).map(|offset| offset.max(1))
    }
}

pub fn bounds(path: &Path) -> Result<Bounds, CastError> {
    CastFile::open(path).map(|file| file.bounds)
}

/// The offset at which `path` starts, and the length of its header line.
pub(crate) fn header_extent(path: &Path) -> Result<(u64, u64), CastError> {
    CastFile::open(path).map(|file| (file.bounds.start, file.pos - file.bounds.start))
}

/// An open cast file, read line by line.
struct CastFile {
    reader: BufReader<File>,
    /// Its first line.
    header: Vec<u8>,
    /// As it was opened. It only grows, unless it is discarded.
    bounds: Bounds,
    /// The offset of the next line.
    pos: u64,
    line: Vec<u8>,
}

impl CastFile {
    /// Open `path` after its header.
    fn open(path: &Path) -> Result<Self, CastError> {
        let file = File::open(path).map_err(|e| CastError::Read(format!("open {path:?}: {e}")))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).map_err(|e| CastError::Read(format!("read header: {e}")))?;
        let len = reader.get_ref().metadata().map_err(|e| CastError::Read(format!("metadata {path:?}: {e}")))?.len();
        // Only a discard empties a recording.
        if line.is_empty() || len < line.len() as u64 {
            return Err(CastError::discarded_while_read());
        }
        let header = std::str::from_utf8(&line).ok().and_then(|line| crate::asciicast::decode_header(line.trim()).ok());
        let start = header.and_then(|header| header.cleat).map_or(0, |cleat| cleat.starts_at);
        let bounds = Bounds { start, end: start + len };
        Ok(Self { reader, bounds, pos: start + line.len() as u64, header: line, line: Vec::new() })
    }

    fn open_at(path: &Path, offset: u64) -> Result<Self, CastError> {
        let mut file = Self::open(path)?;
        let offset = file.bounds.held(offset)?;
        if offset > file.bounds.start {
            file.reader.seek(SeekFrom::Start(offset - file.bounds.start)).map_err(|e| CastError::Read(format!("seek: {e}")))?;
            file.pos = offset;
        }
        Ok(file)
    }

    /// Read the next line and return the offset it starts at.
    fn next_line(&mut self) -> Result<Option<u64>, CastError> {
        self.line.clear();
        let read = self.reader.read_until(b'\n', &mut self.line).map_err(|e| CastError::Read(format!("read line: {e}")))?;
        if !self.line.ends_with(b"\n") {
            let len = self.reader.get_ref().metadata().map_err(|e| CastError::Read(format!("read line: {e}")))?.len();
            if self.bounds.start + len < self.bounds.end && !self.keeps_its_header()? {
                return Err(CastError::discarded_while_read());
            }
        }
        let start = self.pos;
        self.pos += read as u64;
        Ok((read > 0).then_some(start))
    }

    /// Whether a file that grew shorter still starts with the header it was opened with: then only
    /// an entry that was not finished has been cut off its end. A discard writes another header.
    fn keeps_its_header(&mut self) -> Result<bool, CastError> {
        let failed = |e| CastError::Read(format!("read header again: {e}"));
        let at = self.reader.stream_position().map_err(failed)?;
        self.reader.seek(SeekFrom::Start(0)).map_err(failed)?;
        let mut header = Vec::new();
        self.reader.read_until(b'\n', &mut header).map_err(failed)?;
        self.reader.seek(SeekFrom::Start(at)).map_err(failed)?;
        Ok(header == self.header)
    }

    /// Read the next event whose line starts before `end`. Malformed lines, such
    /// as a full disk or a crash leaves, are skipped, whatever bytes they hold.
    fn next_event(&mut self, end: u64, prev_time: &mut Duration) -> Result<Option<(u64, Event)>, CastError> {
        while self.pos < end {
            let Some(start) = self.next_line()? else { break };
            let event = std::str::from_utf8(&self.line).ok().and_then(|line| decode_event(line.trim_end(), prev_time).ok());
            if let Some(event) = event {
                return Ok(Some((start, event)));
            }
        }
        Ok(None)
    }
}

/// Read all output (`"o"`) events starting from `offset`.
///
/// Returns an empty vec if `offset` is at or beyond the end of the recording.
///
/// **Note:** When `offset` is nonzero, `Event.time` values are relative to the
/// seek point (not absolute from recording start), since delta accumulation
/// restarts at zero. Use `data` and `code` fields; do not rely on `time`.
pub fn read_output_since(path: &Path, offset: u64) -> Result<Vec<Event>, CastError> {
    read_events_between(path, offset, u64::MAX, Some(EventCode::Output))
}

/// Read all events (any code) starting from `offset`. See [`read_output_since`].
pub fn read_all_events_since(path: &Path, offset: u64) -> Result<Vec<Event>, CastError> {
    read_events_between(path, offset, u64::MAX, None)
}

/// Scan the file from the beginning and return the last snapshot (`"S"` custom
/// event) whose line *starts* before `offset`.
///
/// Returns `None` if no snapshot event is found before `offset`.
pub fn find_nearest_snapshot(path: &Path, offset: u64) -> Result<Option<(u64, String)>, CastError> {
    let mut file = CastFile::open(path)?;
    let offset = file.bounds.held(offset)?;
    let mut prev_time = Duration::ZERO;
    let mut last_snapshot = None;
    while let Some((start, event)) = file.next_event(offset, &mut prev_time)? {
        if event.code == EventCode::Custom('S') {
            last_snapshot = Some((start, event.data));
        }
    }
    Ok(last_snapshot)
}

/// Read all output (`"o"`) events whose starting offset is in `[start, end)`.
///
/// Returns an empty vec if `start >= end` or `start` is at/beyond EOF.
pub fn read_output_between(path: &Path, start: u64, end: u64) -> Result<Vec<Event>, CastError> {
    read_events_between(path, start, end, Some(EventCode::Output))
}

fn read_events_between(path: &Path, start: u64, end: u64, filter: Option<EventCode>) -> Result<Vec<Event>, CastError> {
    let mut file = CastFile::open_at(path, start)?;
    let end = file.bounds.held(end)?;
    let mut prev_time = Duration::ZERO;
    let mut events = Vec::new();
    while let Some((_, event)) = file.next_event(end, &mut prev_time)? {
        if filter.as_ref().is_none_or(|code| &event.code == code) {
            events.push(event);
        }
    }
    Ok(events)
}

/// Scan output events starting at `start` and return the offset of the
/// first byte *after* the last output event before the first inter-event gap
/// whose duration is ≥ `threshold`.
///
/// Returns `Ok(None)` if no such gap is found before EOF.
///
/// Only output (`"o"`) events participate in gap detection. Non-output events
/// (markers, snapshots, etc.) are skipped.
pub fn find_idle_gap_after(path: &Path, start: u64, threshold: Duration) -> Result<Option<u64>, CastError> {
    let mut file = CastFile::open_at(path, start)?;
    let mut prev_time = Duration::ZERO;
    let mut last_output: Option<(u64, Duration)> = None;
    while let Some((_, event)) = file.next_event(u64::MAX, &mut prev_time)? {
        if event.code != EventCode::Output {
            continue;
        }
        if let Some((end, time)) = last_output {
            if event.time.saturating_sub(time) >= threshold {
                return Ok(Some(end));
            }
        }
        last_output = Some((file.pos, event.time));
    }
    Ok(None)
}

/// Streaming counterpart to [`read_output_between`]. Yields Output-coded
/// events whose line starts in `[start, end)` without loading them all into
/// memory. Malformed lines and non-Output events are silently skipped to
/// match `read_output_between`.
///
/// Returns `Err` when the file cannot be opened or no longer holds the range.
/// Read errors, and a discard under way, surface as `Err` items.
pub fn iter_output_between(path: &Path, start: u64, end: u64) -> Result<OutputEventIter, CastError> {
    let file = CastFile::open_at(path, start)?;
    let end = file.bounds.held(end)?;
    Ok(OutputEventIter { file, end, prev_time: Duration::ZERO, exhausted: false })
}

pub struct OutputEventIter {
    file: CastFile,
    end: u64,
    prev_time: Duration,
    exhausted: bool,
}

impl Iterator for OutputEventIter {
    type Item = Result<Event, String>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.exhausted {
            match self.file.next_event(self.end, &mut self.prev_time) {
                Ok(Some((_, event))) if event.code == EventCode::Output => return Some(Ok(event)),
                Ok(Some(_)) => {}
                Ok(None) => self.exhausted = true,
                Err(err) => {
                    self.exhausted = true;
                    return Some(Err(err.into()));
                }
            }
        }
        None
    }
}

/// Read the asciicast header, including the recorded terminal geometry.
pub fn read_header(path: &Path) -> Result<crate::asciicast::Header, String> {
    let mut header = String::new();
    BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?).read_line(&mut header).map_err(|e| e.to_string())?;
    crate::asciicast::decode_header(header.trim())
}

#[cfg(test)]
mod tests_between_and_idle {
    use std::io::Write;

    use tempfile::NamedTempFile;

    use super::*;

    fn write_cast(lines: &[&str]) -> NamedTempFile {
        let mut f = NamedTempFile::new().expect("tempfile");
        for line in lines {
            writeln!(f, "{line}").expect("write line");
        }
        f.flush().expect("flush");
        f
    }

    // Minimal asciicast v3 header + three output events.
    // EVT_A at delta 0.0s (cumulative 0.0s)
    // EVT_B at delta 0.1s (cumulative 0.1s)
    // EVT_C at delta 0.3s (cumulative 0.4s)
    // Gaps: A->B = 0.1s, B->C = 0.3s.
    const HEADER: &str = r#"{"version":3,"term":{"cols":80,"rows":24}}"#;
    const EVT_A: &str = r#"[0.0,"o","a"]"#;
    const EVT_B: &str = r#"[0.1,"o","b"]"#;
    const EVT_C: &str = r#"[0.3,"o","c"]"#;

    #[test]
    fn read_between_returns_events_in_range() {
        let f = write_cast(&[HEADER, EVT_A, EVT_B, EVT_C]);
        let header_len = (HEADER.len() + 1) as u64;
        let a_len = (EVT_A.len() + 1) as u64;
        let b_len = (EVT_B.len() + 1) as u64;

        // Range covers A and B only (ends just before C).
        let events = read_output_between(f.path(), header_len, header_len + a_len + b_len).expect("read range");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].data, "a");
        assert_eq!(events[1].data, "b");
    }

    #[test]
    fn read_between_empty_when_start_equals_end() {
        let f = write_cast(&[HEADER, EVT_A]);
        let header_len = (HEADER.len() + 1) as u64;
        let events = read_output_between(f.path(), header_len, header_len).expect("read");
        assert!(events.is_empty());
    }

    #[test]
    fn find_idle_gap_detects_gap_above_threshold() {
        let f = write_cast(&[HEADER, EVT_A, EVT_B, EVT_C]);
        // B->C gap is 0.3s which exceeds threshold 0.2s.
        // Result should be byte offset after B.
        let header_len = (HEADER.len() + 1) as u64;
        let a_len = (EVT_A.len() + 1) as u64;
        let b_len = (EVT_B.len() + 1) as u64;
        let end = find_idle_gap_after(f.path(), header_len, Duration::from_millis(200)).expect("find gap");
        assert_eq!(end, Some(header_len + a_len + b_len));
    }

    #[test]
    fn find_idle_gap_returns_none_when_no_gap_big_enough() {
        let f = write_cast(&[HEADER, EVT_A, EVT_B, EVT_C]);
        let header_len = (HEADER.len() + 1) as u64;
        // Threshold 1s; no gap in fixture is that large.
        let end = find_idle_gap_after(f.path(), header_len, Duration::from_secs(1)).expect("find gap");
        assert_eq!(end, None);
    }

    #[test]
    fn find_idle_gap_returns_none_on_empty_range() {
        let f = write_cast(&[HEADER]);
        let header_len = (HEADER.len() + 1) as u64;
        let end = find_idle_gap_after(f.path(), header_len, Duration::from_millis(100)).expect("find gap");
        assert_eq!(end, None);
    }

    #[test]
    fn iter_output_between_yields_same_events_as_read_output_between() {
        let f = write_cast(&[HEADER, EVT_A, EVT_B, EVT_C]);
        let header_len = (HEADER.len() + 1) as u64;
        let file_size = std::fs::metadata(f.path()).unwrap().len();

        let vec_events = read_output_between(f.path(), header_len, file_size).expect("vec read");
        let iter_events: Vec<Event> =
            iter_output_between(f.path(), header_len, file_size).expect("iter open").collect::<Result<Vec<_>, _>>().expect("iter items");

        assert_eq!(vec_events.len(), iter_events.len());
        for (a, b) in vec_events.iter().zip(iter_events.iter()) {
            assert_eq!(a.data, b.data, "data mismatch");
            assert_eq!(a.code, b.code, "code mismatch");
            assert_eq!(a.time, b.time, "time mismatch");
        }
    }

    #[test]
    fn iter_output_between_skips_non_output_events() {
        let f = write_cast(&[HEADER, r#"[0.1,"o","a"]"#, r#"[0.05,"m","mark-1"]"#, r#"[0.05,"o","b"]"#]);
        let header_len = (HEADER.len() + 1) as u64;
        let file_size = std::fs::metadata(f.path()).unwrap().len();

        let events: Vec<Event> =
            iter_output_between(f.path(), header_len, file_size).expect("iter open").collect::<Result<Vec<_>, _>>().expect("iter items");

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].data, "a");
        assert_eq!(events[1].data, "b");
    }

    #[test]
    fn iter_output_between_empty_when_start_equals_end() {
        let f = write_cast(&[HEADER, EVT_A]);
        let header_len = (HEADER.len() + 1) as u64;
        let events: Vec<Event> =
            iter_output_between(f.path(), header_len, header_len).expect("iter").collect::<Result<Vec<_>, _>>().unwrap();
        assert!(events.is_empty());
    }
}
