use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::asciicast::{encode_event, encode_header, CleatMeta, Event, EventCode, Header};

pub const CAST_FILE_NAME: &str = "session.cast";

/// Portable VT replay payload shared by recordings and transfer manifests.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplaySnapshot {
    pub engine: String,
    pub cols: u16,
    pub rows: u16,
    pub state: String,
}

const COALESCE_SIZE_THRESHOLD: usize = 4096;

/// Return the byte length of the longest prefix of `bytes` that is complete
/// UTF-8 (i.e. does not end with a partial multi-byte sequence).
fn utf8_complete_len(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let len = bytes.len();
    // Find the last leading byte (non-continuation).
    let mut i = len;
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if b & 0b1100_0000 != 0b1000_0000 {
            // Found a leading byte (or ASCII). Check if the sequence is complete.
            let expected_len = if b < 0x80 {
                1
            } else if b & 0b1110_0000 == 0b1100_0000 {
                2
            } else if b & 0b1111_0000 == 0b1110_0000 {
                3
            } else if b & 0b1111_1000 == 0b1111_0000 {
                4
            } else {
                // Invalid byte — treat as complete (lossy will handle it).
                return len;
            };
            let available = len - i;
            if available >= expected_len {
                return len;
            } else {
                return i;
            }
        }
    }
    // All bytes are continuation bytes — treat as complete (lossy will handle it).
    len
}

/// Internal coalescing buffer for consecutive same-type events.
struct CoalesceBuffer {
    bytes: Vec<u8>,
    /// Time of the first byte pushed into this buffer.
    first_time: Duration,
    is_input: bool,
}

impl CoalesceBuffer {
    fn new() -> Self {
        Self { bytes: Vec::new(), first_time: Duration::ZERO, is_input: false }
    }

    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Push bytes into the buffer, setting first_time if this is the first push.
    fn push(&mut self, bytes: &[u8], time: Duration, is_input: bool) {
        if self.bytes.is_empty() {
            self.first_time = time;
            self.is_input = is_input;
        }
        self.bytes.extend_from_slice(bytes);
    }

    fn exceeds_threshold(&self) -> bool {
        self.bytes.len() >= COALESCE_SIZE_THRESHOLD
    }

    /// Drain and return the pending event, resetting the buffer.
    /// Holds back any trailing incomplete UTF-8 sequence so it can be
    /// completed by the next push+drain cycle. Held-back bytes retain
    /// their original timestamp.
    fn drain(&mut self) -> Option<Event> {
        if self.bytes.is_empty() {
            return None;
        }
        let split = utf8_complete_len(&self.bytes);
        if split == 0 {
            // Only incomplete bytes in the buffer — hold everything back.
            return None;
        }
        let data = String::from_utf8_lossy(&self.bytes[..split]).into_owned();
        let code = if self.is_input { EventCode::Input } else { EventCode::Output };
        let event = Event { time: self.first_time, code, data };
        // Move any trailing incomplete bytes to the front.
        self.bytes.drain(..split);
        Some(event)
    }

    /// Drain all bytes unconditionally, using lossy conversion for any
    /// incomplete trailing sequence. Called on session exit when no more
    /// bytes will arrive.
    fn drain_final(&mut self) -> Option<Event> {
        if self.bytes.is_empty() {
            return None;
        }
        let data = String::from_utf8_lossy(&self.bytes).into_owned();
        let code = if self.is_input { EventCode::Input } else { EventCode::Output };
        let event = Event { time: self.first_time, code, data };
        self.bytes.clear();
        Some(event)
    }
}

/// Where a recorder's file comes from, so that tests can fail it.
pub(crate) trait CastStorage: Send {
    /// Put a new file that holds `header` at `path`, and return it open for
    /// writing. A file already there is emptied, so that its space is free
    /// although a reader may still have it open, and that reader finds it
    /// shorter than it was. Readers of `path` see either file, whole.
    fn replace(&self, path: &Path, header: &[u8]) -> io::Result<File>;

    /// Write `entries` at the end of `file`. An error may leave part of them there.
    fn append(&self, file: &mut File, entries: &[u8]) -> io::Result<()> {
        file.write_all(entries)
    }
}

struct DiskStorage;

impl CastStorage for DiskStorage {
    fn replace(&self, path: &Path, header: &[u8]) -> io::Result<File> {
        let old = match OpenOptions::new().write(true).open(path) {
            Ok(file) => Some(file),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        let fresh = path.with_extension("cast.new");
        let write = || -> io::Result<File> {
            let mut file = File::create(&fresh)?;
            file.write_all(header)?;
            std::fs::rename(&fresh, path)?;
            Ok(file)
        };
        let replaced = write();
        if replaced.is_err() {
            let _ = std::fs::remove_file(&fresh);
        }
        let Some(mut old) = old else { return replaced };
        match replaced {
            Ok(file) => {
                if let Err(err) = old.set_len(0) {
                    eprintln!("free replaced recording {}: {err}", path.display());
                }
                Ok(file)
            }
            // The old recording may be what fills the disk. Unless it is only a
            // header itself, its own space holds the new one.
            Err(err)
                if matches!(err.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
                    && old.metadata()?.len() > 2 * header.len() as u64 =>
            {
                old.set_len(0)?;
                old.write_all(header)?;
                Ok(old)
            }
            Err(err) => Err(err),
        }
    }
}

/// Cut the file at `path` back to its last whole line, and return how many bytes that took off. A
/// file without a whole line is left as it is.
fn cut_unfinished_line(path: &Path) -> io::Result<u64> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        // A transfer may have had no directory to move the recording into.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    let len = file.metadata()?.len();
    let mut start = len;
    let mut chunk = Vec::new();
    while start > 0 {
        // One byte tells of a whole last line, as nearly every recording has.
        let size = if start == len { 1 } else { start.min(64 * 1024) };
        start -= size;
        file.seek(SeekFrom::Start(start))?;
        chunk.resize(size as usize, 0);
        file.read_exact(&mut chunk)?;
        if let Some(newline) = chunk.iter().rposition(|byte| *byte == b'\n') {
            let whole = start + newline as u64 + 1;
            if whole < len {
                file.set_len(whole)?;
            }
            return Ok(len - whole);
        }
    }
    Ok(0)
}

/// Writes a session's recording.
///
/// Every entry in the file is whole. A write that fails, as on a full disk, is cut back to the
/// last whole entry, and so is what a crash left unfinished, before the next entry is written. A
/// `recording-write-failed` gap event says where entries began to be lost, if there is room for it,
/// and a `recording-lost` one, before the next entry, how many bytes were.
///
/// Offsets into a recording (marks, `--since`) count on across a discard: the
/// new file's header says at which offset it starts. So an offset from before
/// the discard is recognised for what it is and never names newer data.
pub struct SessionRecorder {
    session_dir: PathBuf,
    storage: Box<dyn CastStorage>,
    cast_file: File,
    /// The offset of the file's first byte.
    starts_at: u64,
    header_len: u64,
    bytes_written: u64,
    prev_time: Duration,
    coalesce: CoalesceBuffer,
    output_bytes_since_snapshot: u64,
    paused: bool,
    /// Whether the file may end in part of an entry, to be cut off before the next is written.
    unfinished: bool,
    /// The bytes of the entries lost since the last one written.
    lost: u64,
}

fn header_line(cols: u16, rows: u16, engine: &str, starts_at: u64) -> String {
    encode_header(&Header {
        cols,
        rows,
        timestamp: SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).ok(),
        term_type: std::env::var("TERM").ok(),
        title: None,
        cleat: Some(CleatMeta {
            version: env!("CARGO_PKG_VERSION").to_string(),
            build: option_env!("CLEAT_BUILD_HASH").map(|s| s.to_string()),
            engine: engine.to_string(),
            starts_at,
        }),
    }) + "\n"
}

impl SessionRecorder {
    /// Create a new `SessionRecorder`. Writes the asciicast v3 header to `session.cast`.
    pub fn new(session_dir: &Path, cols: u16, rows: u16, engine: &str) -> Result<Self, String> {
        Self::start(session_dir, cols, rows, engine, Duration::ZERO)
    }

    /// [`Self::new`] for a session that has run for `time`: the recording's
    /// first event does not wait that long.
    pub fn start(session_dir: &Path, cols: u16, rows: u16, engine: &str, time: Duration) -> Result<Self, String> {
        Self::start_in(Box::new(DiskStorage), session_dir, cols, rows, engine, time)
    }

    fn start_in(
        storage: Box<dyn CastStorage>,
        session_dir: &Path,
        cols: u16,
        rows: u16,
        engine: &str,
        time: Duration,
    ) -> Result<Self, String> {
        let cast_path = session_dir.join(CAST_FILE_NAME);
        let header = header_line(cols, rows, engine, 0);
        let cast_file =
            storage.replace(&cast_path, header.as_bytes()).map_err(|err| format!("open cast file {}: {err}", cast_path.display()))?;
        let header_len = header.len() as u64;
        Ok(Self { storage, header_len, bytes_written: header_len, unfinished: false, ..Self::over(session_dir, cast_file, time) })
    }

    fn over(session_dir: &Path, cast_file: File, time: Duration) -> Self {
        Self {
            session_dir: session_dir.to_path_buf(),
            storage: Box::new(DiskStorage),
            cast_file,
            starts_at: 0,
            header_len: 0,
            bytes_written: 0,
            prev_time: time,
            coalesce: CoalesceBuffer::new(),
            output_bytes_since_snapshot: 0,
            paused: false,
            // Whoever wrote it last may have been cut short.
            unfinished: true,
            lost: 0,
        }
    }

    /// Reopen an existing `session.cast` to append a new activation's events,
    /// without rewriting the header. Emits an activation-boundary gap marker
    /// ("session-recreated") so the stream records where recreation occurred,
    /// and the new activation's time deltas restart from zero after it.
    ///
    /// Use this instead of [`Self::new`] when recreating a session from its
    /// recording (recording appends across activations — see
    /// docs/adr/0002-recording-on-by-default.md). The boundary marker is also
    /// the natural safe cut point for future front-truncation.
    pub fn reopen_append(session_dir: &Path, time: Duration) -> Result<Self, String> {
        let mut recorder = Self::reopen_paused(session_dir, time)?;
        recorder.paused = false;
        recorder.emit_gap("session-recreated", time);
        Ok(recorder)
    }

    /// Hold the recording that `session_dir` already has, writing nothing to it.
    pub(crate) fn reopen_paused(session_dir: &Path, time: Duration) -> Result<Self, String> {
        let cast_path = session_dir.join(CAST_FILE_NAME);
        let cast_file = OpenOptions::new()
            .append(true)
            .open(&cast_path)
            .map_err(|err| format!("open cast file for append {}: {err}", cast_path.display()))?;
        let mut recorder = Self { paused: true, ..Self::over(session_dir, cast_file, time) };
        recorder.refresh_offset()?;
        Ok(recorder)
    }

    /// Continue a recording through a descriptor handed over by another host
    /// (the `recording` transfer role, opened with O_APPEND). Unlike
    /// [`Self::reopen_append`] this writes no boundary: the releasing host
    /// wrote the `transferred` marker. Call [`Self::refresh_offset`] before the
    /// first event, since the releasing host may append until it commits.
    pub fn adopt_append(session_dir: &Path, cast_file: File) -> Result<Self, String> {
        let mut recorder = Self::over(session_dir, cast_file, Duration::ZERO);
        recorder.refresh_offset()?;
        Ok(recorder)
    }

    /// Continue in this session directory's own cast file when the handed-over
    /// descriptor names a different file: a transfer across runtime roots copies
    /// the recording, and the adopter must append to the copy.
    #[cfg(unix)]
    pub fn rebind_to_session_dir(&mut self) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let cast_path = self.session_dir.join(CAST_FILE_NAME);
        let Ok(on_disk) = std::fs::metadata(&cast_path) else {
            return Ok(());
        };
        let held = self.cast_file.metadata().map_err(|err| format!("stat transferred cast file: {err}"))?;
        if (held.dev(), held.ino()) != (on_disk.dev(), on_disk.ino()) {
            self.cast_file = OpenOptions::new()
                .append(true)
                .open(&cast_path)
                .map_err(|err| format!("open copied cast file {}: {err}", cast_path.display()))?;
        }
        self.refresh_offset()
    }

    /// Resynchronize the offsets with the shared cast file.
    pub fn refresh_offset(&mut self) -> Result<(), String> {
        // By path: the descriptor only appends. A transfer may still be
        // copying the file, and asks again once it is there.
        if let Ok((starts_at, header_len)) = crate::cast_reader::header_extent(&self.session_dir.join(CAST_FILE_NAME)) {
            (self.starts_at, self.header_len) = (starts_at, header_len);
        }
        self.bytes_written = self.cast_file.metadata().map_err(|err| format!("stat transferred cast file: {err}"))?.len();
        Ok(())
    }

    /// An append-mode descriptor for this recording, for handing it to
    /// another host (the `recording` transfer role requires O_APPEND, so the
    /// adopter's writes always land after this host's last event).
    pub fn append_handle(&self) -> Result<File, String> {
        let cast_path = self.session_dir.join(CAST_FILE_NAME);
        OpenOptions::new()
            .append(true)
            .open(&cast_path)
            .map_err(|err| format!("open cast file for transfer {}: {err}", cast_path.display()))
    }

    /// Record a hosting change beside the session-recreated boundary event.
    /// This uses the standard asciicast marker code, with JSON string data.
    pub fn transferred(&mut self, epoch: u64, address: &str, time: Duration) {
        let data = serde_json::json!({"event": "transferred", "epoch": epoch, "address": address}).to_string();
        self.event(EventCode::Marker, &data, time);
    }

    /// Pause recording. Flushes the buffer first. Output/input calls become no-ops.
    pub fn pause(&mut self, time: Duration) {
        if !self.paused {
            self.flush_final();
            self.paused = true;
            // Gap event is emitted on resume, not on pause, so it appears
            // in the stream at the point where data resumes.
            let _ = time; // timestamp captured at resume
        }
    }

    /// Resume recording after a pause. Emits a gap event marking the discontinuity.
    /// A discarded recording starts again with [`Self::restart`] instead.
    pub fn resume(&mut self, time: Duration) {
        if self.paused && !self.is_discarded() {
            self.paused = false;
            self.emit_gap("recording-paused", time);
        }
    }

    /// Delete everything recorded so far and stop recording. Leaves a file that
    /// holds only a header, which says where offsets go on from. Returns how
    /// many bytes were deleted. On an error the recording goes on as it was,
    /// unless a full disk made deleting it the only way to free space.
    pub fn discard(&mut self, cols: u16, rows: u16, engine: &str) -> Result<u64, String> {
        if self.is_discarded() {
            return Ok(0);
        }
        self.flush_final();
        self.count_partial_writes();
        let discarded = self.bytes_written;
        // Past the old end, so that a mark made there is an old one too.
        let starts_at = self.offset() + 1;
        let mut result = Ok(discarded);
        if let Err(err) = self.replace(cols, rows, engine, starts_at) {
            if !self.cast_file.metadata().is_ok_and(|file| file.len() < discarded) {
                return Err(err);
            }
            (self.starts_at, self.header_len, self.bytes_written) = (starts_at, 0, 0);
            self.lost = 0;
            result = Err(format!("the recording was deleted and has stopped, but its new file could not be written: {err}"));
        }
        self.output_bytes_since_snapshot = 0;
        self.paused = true;
        result
    }

    /// A write that failed may have left part of a line in the file, if it could not be cut off.
    fn count_partial_writes(&mut self) {
        if let Ok(file) = self.cast_file.metadata() {
            self.unfinished |= file.len() > self.bytes_written;
            self.bytes_written = self.bytes_written.max(file.len());
        }
    }

    /// Start recording again after [`Self::discard`], with a header for the
    /// terminal as it is now. The caller writes a snapshot next.
    pub fn restart(&mut self, cols: u16, rows: u16, engine: &str, time: Duration) -> Result<(), String> {
        if self.is_discarded() {
            self.replace(cols, rows, engine, self.starts_at)?;
            self.paused = false;
            self.prev_time = time;
            self.emit_gap("recording-discarded", time);
        }
        Ok(())
    }

    fn replace(&mut self, cols: u16, rows: u16, engine: &str, starts_at: u64) -> Result<(), String> {
        let cast_path = self.session_dir.join(CAST_FILE_NAME);
        let header = header_line(cols, rows, engine, starts_at);
        self.cast_file = self
            .storage
            .replace(&cast_path, header.as_bytes())
            .map_err(|err| format!("replace cast file {}: {err}", cast_path.display()))?;
        self.starts_at = starts_at;
        self.header_len = header.len() as u64;
        self.bytes_written = self.header_len;
        (self.unfinished, self.lost) = (false, 0);
        Ok(())
    }

    /// Whether recording is currently paused, or stopped by a discard.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Whether the recording was discarded and has not started again. The file
    /// alone says so, which carries it to the next host of the session.
    pub fn is_discarded(&self) -> bool {
        self.paused && self.starts_at > 0 && self.bytes_written == self.header_len
    }

    /// The first offset the recording still holds.
    pub fn starts_at(&self) -> u64 {
        self.starts_at
    }

    /// The offset of the recording's end.
    pub fn offset(&self) -> u64 {
        self.starts_at + self.bytes_written
    }

    /// Buffer output bytes for coalescing. Flushes on type change or size threshold.
    /// No-op when paused.
    pub fn output(&mut self, bytes: &[u8], time: Duration) {
        if self.paused {
            return;
        }
        // Flush if switching from input to output. If drain() held back
        // incomplete UTF-8 bytes, force them out to avoid type contamination.
        if !self.coalesce.is_empty() && self.coalesce.is_input {
            self.flush();
            if !self.coalesce.is_empty() {
                self.flush_final();
            }
        }
        self.coalesce.push(bytes, time, false);
        self.output_bytes_since_snapshot += bytes.len() as u64;
        if self.coalesce.exceeds_threshold() {
            self.flush();
        }
    }

    /// Buffer input bytes for coalescing. Flushes on type change or size threshold.
    /// No-op when paused.
    pub fn input(&mut self, bytes: &[u8], time: Duration) {
        if self.paused {
            return;
        }
        // Flush if switching from output to input. If drain() held back
        // incomplete UTF-8 bytes, force them out to avoid type contamination.
        if !self.coalesce.is_empty() && !self.coalesce.is_input {
            self.flush();
            if !self.coalesce.is_empty() {
                self.flush_final();
            }
        }
        self.coalesce.push(bytes, time, true);
        if self.coalesce.exceeds_threshold() {
            self.flush();
        }
    }

    /// Flush buffer, then write a one-off event immediately.
    pub fn event(&mut self, code: EventCode, data: &str, time: Duration) {
        self.flush();
        let event = Event { time, code, data: data.to_string() };
        self.write_event(&event);
    }

    /// Flush buffer, then write a gap event with code 'g'.
    pub fn emit_gap(&mut self, reason: &str, time: Duration) {
        self.flush();
        self.write_event(&gap(serde_json::json!({"reason": reason}), time));
    }

    /// Flush buffer, write a snapshot event with code 'S', reset output_bytes_since_snapshot.
    pub fn write_snapshot(&mut self, vt_state: &str, engine: &str, cols: u16, rows: u16, time: Duration) {
        self.flush();
        let data = serde_json::to_string(&ReplaySnapshot { engine: engine.into(), cols, rows, state: vt_state.into() })
            .expect("snapshot strings serialize");
        let event = Event { time, code: EventCode::Custom('S'), data };
        self.write_event(&event);
        self.output_bytes_since_snapshot = 0;
    }

    /// Flush the coalescing buffer — write accumulated bytes as a single event.
    pub fn flush(&mut self) {
        if let Some(event) = self.coalesce.drain() {
            self.write_event(&event);
        }
    }

    /// Final flush — emits all remaining bytes, including incomplete UTF-8
    /// sequences (using lossy conversion). Call once when the session is
    /// ending and no more bytes will arrive.
    pub fn flush_final(&mut self) {
        if let Some(event) = self.coalesce.drain_final() {
            self.write_event(&event);
        }
    }

    /// Size of the .cast file. Its place in the recording is [`Self::offset`].
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Output bytes accumulated since last snapshot.
    pub fn output_bytes_since_snapshot(&self) -> u64 {
        self.output_bytes_since_snapshot
    }

    /// Reset the output bytes counter without writing a snapshot (e.g. when no
    /// snapshot payload is available).
    pub fn reset_output_bytes_since_snapshot(&mut self) {
        self.output_bytes_since_snapshot = 0;
    }

    /// The session directory this recorder is writing into.
    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    /// Write a single event to the cast file, after the gap event that says what was lost before it.
    /// A discarded recording holds nothing until it starts again.
    fn write_event(&mut self, event: &Event) {
        if self.is_discarded() {
            return;
        }
        let first = self.lost == 0;
        let written = self.cut_unfinished().and_then(|cut| {
            // What this recorder itself failed to write is counted already.
            if self.lost == 0 {
                self.lost = cut;
            }
            let lost = (self.lost > 0).then(|| gap(serde_json::json!({"reason": "recording-lost", "bytes": self.lost}), event.time));
            self.append(lost.iter().chain([event]))
        });
        let Err(err) = written else {
            self.lost = 0;
            return;
        };
        self.lost += event.data.len() as u64;
        // At once, so that the file is whole although no later write may come.
        let cut = self.cut_unfinished();
        if first {
            eprintln!("recording write error: {err}; entries are lost until a write succeeds");
            // The entry cut off may have freed the room this takes.
            let failed = gap(serde_json::json!({"reason": "recording-write-failed", "error": err.to_string()}), event.time);
            if cut.is_ok() && self.append([&failed]).is_err() {
                let _ = self.cut_unfinished();
            }
        }
    }

    /// Append `events` in one write. On failure the file may end in part of them, and prev_time is
    /// not advanced, so later events keep correct deltas.
    fn append<'a>(&mut self, events: impl IntoIterator<Item = &'a Event>) -> io::Result<()> {
        let mut prev_time = self.prev_time;
        let mut entries = String::new();
        for event in events {
            entries += &encode_event(event, &mut prev_time);
            entries.push('\n');
        }
        if let Err(err) = self.storage.append(&mut self.cast_file, entries.as_bytes()) {
            self.unfinished = true;
            return Err(err);
        }
        self.prev_time = prev_time;
        self.bytes_written += entries.len() as u64;
        Ok(())
    }

    /// Cut off the entry the file may end in the middle of. Returns how many bytes that took off.
    fn cut_unfinished(&mut self) -> io::Result<u64> {
        if !self.unfinished {
            return Ok(0);
        }
        // By path: a descriptor that only appends can neither read nor, on Windows, cut.
        let cut = cut_unfinished_line(&self.session_dir.join(CAST_FILE_NAME))?;
        self.bytes_written = self.cast_file.seek(SeekFrom::End(0))?;
        self.unfinished = false;
        Ok(cut)
    }
}

fn gap(data: serde_json::Value, time: Duration) -> Event {
    Event { time, code: EventCode::Custom('g'), data: data.to_string() }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CastStorage, CoalesceBuffer, DiskStorage, SessionRecorder, CAST_FILE_NAME};
    use crate::{
        asciicast::{decode_header, EventCode},
        cast_reader::{bounds, iter_output_between, read_all_events_since, read_output_between, read_output_since, CastError},
    };

    const SECOND: Duration = Duration::from_secs(1);

    fn text(path: &std::path::Path, since: u64) -> Result<String, CastError> {
        Ok(read_output_since(path, since)?.into_iter().map(|event| event.data).collect())
    }

    #[test]
    fn offsets_from_before_a_discard_are_refused_and_later_ones_count_on() {
        for paused in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let cast = dir.path().join(CAST_FILE_NAME);
            let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
            rec.output(b"old ", SECOND);
            rec.flush();
            let old_mark = rec.offset();
            rec.output(b"older", SECOND);
            rec.flush();
            let old_end = rec.offset();
            if paused {
                rec.pause(SECOND);
            }

            assert_eq!(rec.discard(80, 24, "ghostty"), Ok(old_end));
            assert!(rec.is_discarded() && rec.is_paused());
            assert_eq!(rec.discard(80, 24, "ghostty"), Ok(0), "nothing is left to discard");
            rec.output(b"unrecorded", 2 * SECOND);
            rec.event(EventCode::Resize, "100x30", 2 * SECOND);
            rec.resume(2 * SECOND);
            assert!(rec.is_discarded(), "only a restart leaves the state, with a header of its own");
            assert_eq!(std::fs::metadata(&cast).unwrap().len(), rec.bytes_written());

            rec.restart(100, 30, "ghostty", 3600 * SECOND).expect("restart");
            rec.write_snapshot("screen", "ghostty", 100, 30, 3600 * SECOND);
            let new_mark = rec.offset();
            rec.output(b"new", 3601 * SECOND);
            rec.flush();

            for stale in [1, old_mark, old_end] {
                assert!(matches!(text(&cast, stale), Err(CastError::Discarded(_))), "offset {stale}");
                assert!(matches!(iter_output_between(&cast, stale, u64::MAX), Err(CastError::Discarded(_))));
                assert!(matches!(read_output_between(&cast, 0, stale), Err(CastError::Discarded(_))));
            }
            assert_eq!(text(&cast, 0).unwrap(), "new");
            assert_eq!(text(&cast, new_mark).unwrap(), "new");
            assert_eq!(bounds(&cast).unwrap().end, rec.offset());

            let raw = std::fs::read_to_string(&cast).unwrap();
            let header = decode_header(raw.lines().next().unwrap()).expect("header");
            assert_eq!((header.cols, header.rows), (100, 30), "the terminal as it is now");
            let events = read_all_events_since(&cast, 0).unwrap();
            assert!(events[0].data.contains("recording-discarded"), "{events:?}");
            assert_eq!(events[1].code, EventCode::Custom('S'));
            assert_eq!(events[0].time, Duration::ZERO, "the session's age is no pause");
            assert_eq!(events[2].time, SECOND);
        }
    }

    #[test]
    fn a_reader_that_holds_a_discarded_recording_is_told() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cast = dir.path().join(CAST_FILE_NAME);
        let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
        for _ in 0..100 {
            rec.output(&[b'a'; 4096], SECOND);
        }
        let mut reader = iter_output_between(&cast, 0, u64::MAX).expect("reader");
        assert!(reader.next().expect("event").is_ok());
        let held = std::fs::File::open(&cast).expect("open");

        rec.discard(80, 24, "ghostty").expect("discard");
        rec.restart(80, 24, "ghostty", SECOND).expect("restart");
        for _ in 0..200 {
            rec.output(&[b'b'; 4096], SECOND);
        }

        assert_eq!(held.metadata().unwrap().len(), 0, "a reader does not keep the space in use");
        let rest: Vec<_> = reader.collect();
        assert!(rest.last().unwrap().as_ref().is_err_and(|err| err.contains("discarded")), "{:?}", rest.last());
        assert!(rest.iter().flatten().all(|event| !event.data.contains('b')), "nothing of the new recording");
    }

    #[test]
    fn a_discarded_recording_stays_so_with_the_next_host() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
        rec.output(b"old", SECOND);
        rec.discard(80, 24, "ghostty").expect("discard");
        let mut adopted = SessionRecorder::adopt_append(dir.path(), rec.append_handle().unwrap()).expect("adopt");
        adopted.pause(Duration::ZERO);
        assert!(adopted.is_discarded());
        assert_eq!((adopted.starts_at(), adopted.offset()), (rec.starts_at(), rec.offset()));
    }

    #[test]
    fn a_partial_write_is_part_of_what_a_discard_ends() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
        rec.append_handle().unwrap().write_all(&[b'x'; 500]).expect("part of a line");
        let end = std::fs::metadata(dir.path().join(CAST_FILE_NAME)).unwrap().len();
        assert_eq!(rec.discard(80, 24, "ghostty"), Ok(end));
        assert_eq!(rec.starts_at(), end + 1);
    }

    /// Fails to replace a recording, after emptying the old file or before.
    struct FailingStorage {
        emptied: bool,
        failures: std::sync::atomic::AtomicUsize,
    }

    impl CastStorage for FailingStorage {
        fn replace(&self, path: &std::path::Path, header: &[u8]) -> std::io::Result<std::fs::File> {
            use std::sync::atomic::Ordering;
            // The first call starts the recording.
            if self.failures.fetch_add(1, Ordering::Relaxed) != 1 {
                return DiskStorage.replace(path, header);
            }
            if self.emptied {
                std::fs::File::create(path)?;
            }
            Err(std::io::ErrorKind::StorageFull.into())
        }
    }

    fn failing_recorder(dir: &std::path::Path, emptied: bool) -> SessionRecorder {
        let storage = Box::new(FailingStorage { emptied, failures: Default::default() });
        let mut rec = SessionRecorder::start_in(storage, dir, 80, 24, "ghostty", Duration::ZERO).expect("recorder");
        rec.output(b"old", SECOND);
        rec
    }

    #[test]
    fn a_discard_that_fails_leaves_the_recording_going() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut rec = failing_recorder(dir.path(), false);
        assert!(rec.discard(80, 24, "ghostty").is_err());
        assert!(!rec.is_paused());
        rec.output(b" and new", SECOND);
        rec.flush();
        assert_eq!(text(&dir.path().join(CAST_FILE_NAME), 0).unwrap(), "old and new");
    }

    #[test]
    fn a_discard_cut_off_by_a_full_disk_can_still_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cast = dir.path().join(CAST_FILE_NAME);
        let mut rec = failing_recorder(dir.path(), true);
        assert!(rec.discard(80, 24, "ghostty").unwrap_err().contains("was deleted"));
        let old_end = rec.starts_at() - 1;
        assert!(matches!(text(&cast, old_end), Err(CastError::Discarded(_))), "an empty file is no recording");
        assert!(rec.is_discarded(), "the history is gone all the same");
        rec.output(b"unrecorded", SECOND);
        rec.restart(80, 24, "ghostty", SECOND).expect("restart");
        rec.output(b"new", SECOND);
        rec.flush();
        assert_eq!(text(&cast, 0).unwrap(), "new");
        assert!(matches!(text(&cast, old_end), Err(CastError::Discarded(_))));
    }

    /// A disk with room for `room` bytes of recording, which takes what fits of a write.
    struct SmallDisk {
        room: std::sync::Arc<std::sync::atomic::AtomicU64>,
    }

    impl CastStorage for SmallDisk {
        fn replace(&self, path: &std::path::Path, header: &[u8]) -> std::io::Result<std::fs::File> {
            DiskStorage.replace(path, header)
        }

        fn append(&self, file: &mut std::fs::File, entries: &[u8]) -> std::io::Result<()> {
            use std::io::Write;
            let room = self.room.load(std::sync::atomic::Ordering::Relaxed).saturating_sub(file.metadata()?.len());
            let fits = entries.len().min(room as usize);
            file.write_all(&entries[..fits])?;
            if fits < entries.len() {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            Ok(())
        }
    }

    /// The events of `path`, every line of which must be one.
    fn whole_events(path: &std::path::Path) -> Vec<crate::asciicast::Event> {
        let raw = String::from_utf8(std::fs::read(path).unwrap()).expect("whole characters");
        assert!(raw.ends_with('\n'), "whole lines");
        let mut time = Duration::ZERO;
        raw.lines().skip(1).map(|line| crate::asciicast::decode_event(line, &mut time).expect("a whole entry")).collect()
    }

    fn lost_bytes(events: &[crate::asciicast::Event]) -> u64 {
        let gaps = events.iter().filter(|event| event.code == EventCode::Custom('g'));
        gaps.filter_map(|gap| serde_json::from_str::<serde_json::Value>(&gap.data).unwrap()["bytes"].as_u64()).sum()
    }

    #[test]
    fn a_disk_that_fills_at_any_byte_leaves_whole_entries_and_says_what_was_lost() {
        use std::sync::atomic::{AtomicU64, Ordering};
        const PIECE: &str = "né日🙂\n";
        let mut fewest = u64::MAX;
        for room in 0..600 {
            let dir = tempfile::tempdir().expect("tempdir");
            let cast = dir.path().join(CAST_FILE_NAME);
            let limit = std::sync::Arc::new(AtomicU64::new(0));
            let storage = Box::new(SmallDisk { room: std::sync::Arc::clone(&limit) });
            let mut rec = SessionRecorder::start_in(storage, dir.path(), 80, 24, "ghostty", Duration::ZERO).expect("recorder");
            limit.store(rec.offset() + room, Ordering::Relaxed);
            for piece in 0..20 {
                rec.output(PIECE.as_bytes(), piece * SECOND);
                rec.flush();
                assert_eq!(std::fs::metadata(&cast).unwrap().len(), rec.offset(), "{room}: cut at once");
            }
            let held = whole_events(&cast).iter().filter(|event| event.code == EventCode::Output).count() as u64;
            fewest = fewest.min(held);

            limit.store(u64::MAX, Ordering::Relaxed);
            rec.output(b"room again", 20 * SECOND);
            rec.flush();
            let events = whole_events(&cast);
            assert_eq!(bounds(&cast).unwrap().end, rec.offset());
            assert_eq!(events.last().unwrap().data, "room again");
            assert_eq!(events.last().unwrap().time, 20 * SECOND);
            let held = events.iter().filter(|event| event.data == PIECE).count() as u64;
            assert_eq!(held * PIECE.len() as u64 + lost_bytes(&events), 20 * PIECE.len() as u64, "{room}");
        }
        assert_eq!(fewest, 0);
    }

    #[test]
    fn a_recording_cut_short_anywhere_in_its_last_entry_goes_on_after_the_one_before() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cast = dir.path().join(CAST_FILE_NAME);
        let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
        rec.output(b"kept", SECOND);
        rec.flush();
        let whole = rec.offset() as usize;
        rec.output("né日🙂".as_bytes(), 2 * SECOND);
        rec.flush();
        let recorded = std::fs::read(&cast).unwrap();
        for end in whole..recorded.len() {
            std::fs::write(&cast, &recorded[..end]).unwrap();
            // Without its newline alone, the entry can still be read.
            let held = if end + 1 == recorded.len() { "keptné日🙂" } else { "kept" };
            assert_eq!(text(&cast, 0).unwrap(), held, "read as it is, cut at {end}");
            let mut rec = SessionRecorder::reopen_append(dir.path(), Duration::ZERO).expect("reopen");
            rec.output(b" and new", SECOND);
            rec.flush();
            assert_eq!(text(&cast, 0).unwrap(), "kept and new", "cut at {end}");
            assert_eq!(lost_bytes(&whole_events(&cast)), (end - whole) as u64);
            assert_eq!(bounds(&cast).unwrap().end, rec.offset());
        }
    }

    #[test]
    fn a_reader_at_work_while_an_unfinished_entry_is_cut_off_is_not_told_of_a_discard() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let cast = dir.path().join(CAST_FILE_NAME);
        let mut rec = SessionRecorder::new(dir.path(), 80, 24, "ghostty").expect("recorder");
        for _ in 0..100 {
            rec.output(&[b'a'; 4096], SECOND);
        }
        rec.append_handle().unwrap().write_all(br#"[1.0, "o", "aa"#).expect("part of an entry");
        let mut reader = iter_output_between(&cast, 0, u64::MAX).expect("reader");
        assert!(reader.next().expect("event").is_ok());
        SessionRecorder::reopen_append(dir.path(), Duration::ZERO).expect("reopen");
        assert_eq!(reader.collect::<Result<Vec<_>, _>>().expect("no error").len(), 99);
    }

    #[test]
    fn reopen_append_preserves_prior_events_and_marks_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        {
            let mut rec = SessionRecorder::new(dir.path(), 80, 24, "passthrough").expect("new recorder");
            rec.output(b"first", Duration::from_millis(5));
            rec.flush();
        }
        {
            let mut rec = SessionRecorder::reopen_append(dir.path(), Duration::ZERO).expect("reopen append");
            rec.output(b"second", Duration::from_millis(5));
            rec.flush();
        }

        let cast_path = dir.path().join(CAST_FILE_NAME);
        let raw = std::fs::read_to_string(&cast_path).expect("read cast");

        // The header (a JSON object line) is written exactly once; events are
        // JSON arrays, so only the header starts with '{'.
        assert_eq!(raw.lines().filter(|l| l.trim_start().starts_with('{')).count(), 1, "header written once");
        assert!(raw.contains("session-recreated"), "activation boundary marker present");

        let outputs: Vec<String> =
            crate::cast_reader::iter_output_between(&cast_path, 0, u64::MAX).expect("iter").map(|e| e.expect("event").data).collect();
        assert_eq!(outputs, vec!["first".to_string(), "second".to_string()], "both activations' output preserved in order");
    }

    #[test]
    fn drain_complete_utf8_emits_all_bytes() {
        let mut buf = CoalesceBuffer::new();
        buf.push("hello café".as_bytes(), Duration::ZERO, false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "hello café");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_split_2byte_char_holds_back_incomplete() {
        let mut buf = CoalesceBuffer::new();
        // é is U+00E9, encoded as [0xC3, 0xA9]
        let bytes = "café".as_bytes(); // [99, 97, 102, 195, 169]
                                       // Push everything except the last byte
        buf.push(&bytes[..4], Duration::ZERO, false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "caf");
        // The leading byte 0xC3 should be held back
        assert!(!buf.is_empty());

        // Now push the continuation byte
        buf.push(&bytes[4..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "é");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_split_3byte_char_at_first_boundary() {
        let mut buf = CoalesceBuffer::new();
        // € is U+20AC, encoded as [0xE2, 0x82, 0xAC]
        let euro = "€".as_bytes();
        // Push only the lead byte
        buf.push(&euro[..1], Duration::ZERO, false);
        let event = buf.drain();
        assert!(event.is_none(), "single lead byte with no complete chars should produce no event");
        assert!(!buf.is_empty());

        // Push remaining two bytes
        buf.push(&euro[1..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "€");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_split_3byte_char_at_second_boundary() {
        let mut buf = CoalesceBuffer::new();
        // "A€" = [0x41, 0xE2, 0x82, 0xAC]
        let bytes = "A€".as_bytes();
        // Push "A" + lead byte + first continuation
        buf.push(&bytes[..3], Duration::ZERO, false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "A");
        assert!(!buf.is_empty());

        // Push final continuation byte
        buf.push(&bytes[3..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "€");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_split_4byte_char_at_each_boundary() {
        let mut buf = CoalesceBuffer::new();
        // 😀 is U+1F600, encoded as [0xF0, 0x9F, 0x98, 0x80]
        let emoji = "😀".as_bytes();

        // Split after 1 byte
        buf.push(&emoji[..1], Duration::ZERO, false);
        assert!(buf.drain().is_none());

        buf.push(&emoji[1..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "😀");
        assert!(buf.is_empty());

        // Split after 2 bytes
        buf.push(&emoji[..2], Duration::ZERO, false);
        assert!(buf.drain().is_none());

        buf.push(&emoji[2..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "😀");
        assert!(buf.is_empty());

        // Split after 3 bytes
        buf.push(&emoji[..3], Duration::ZERO, false);
        assert!(buf.drain().is_none());

        buf.push(&emoji[3..], Duration::from_secs(1), false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "😀");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_final_flush_with_incomplete_bytes_emits_replacement() {
        let mut buf = CoalesceBuffer::new();
        // Push just a 3-byte lead + one continuation (incomplete €)
        buf.push(&[0xE2, 0x82], Duration::ZERO, false);
        // drain holds them back:
        assert!(buf.drain().is_none());
        assert!(!buf.is_empty());
        // drain_final emits them with lossy conversion:
        let event = buf.drain_final().expect("drain_final should produce event");
        assert!(event.data.contains('\u{FFFD}'), "incomplete bytes should become replacement char");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_ascii_only_emits_everything() {
        let mut buf = CoalesceBuffer::new();
        buf.push(b"hello world 123", Duration::ZERO, false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "hello world 123");
        assert!(buf.is_empty());
    }

    #[test]
    fn drain_mixed_complete_multibyte_emits_all() {
        let mut buf = CoalesceBuffer::new();
        buf.push("hello 日本語 café 😀".as_bytes(), Duration::ZERO, false);
        let event = buf.drain().expect("should produce event");
        assert_eq!(event.data, "hello 日本語 café 😀");
        assert!(buf.is_empty());
    }
}
