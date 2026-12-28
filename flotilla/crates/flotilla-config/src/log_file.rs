use std::{
    borrow::Cow,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use chrono::{DateTime, Duration, Utc};
use flotilla_protocol::commands::DaemonLogQuery;
use serde::Deserialize;

pub const DEFAULT_MAX_LOG_BYTES: u64 = 50 * 1024 * 1024;
pub const DEFAULT_MAX_LOG_ARCHIVES: usize = 9;
pub const DAEMON_LOG_DIRECTORY: &str = "log";
pub const DAEMON_LOG_FILE: &str = "flotillad.jsonl";

pub type LockedSizeRotatingFile = Mutex<SizeRotatingFile>;

pub fn bounded_log_writer(directory: &Path, file_name: &str) -> io::Result<LockedSizeRotatingFile> {
    SizeRotatingFile::open(directory, file_name, DEFAULT_MAX_LOG_BYTES, DEFAULT_MAX_LOG_ARCHIVES).map(Mutex::new)
}

pub fn rotating_log_writer(directory: &Path, file_name: &str, max_bytes: u64, generations: usize) -> io::Result<LockedSizeRotatingFile> {
    SizeRotatingFile::open(directory, file_name, max_bytes, generations).map(Mutex::new)
}

/// Read retained daemon JSON-lines in chronological file order and apply
/// filters without copying them into any replicated store. With a `since`, a
/// file last written before it is not opened, and another is read from there.
pub fn read_daemon_logs(state_dir: &Path, generations: usize, query: &DaemonLogQuery) -> Result<Vec<String>, String> {
    read_daemon_logs_at(state_dir, generations, query, Utc::now())
}

fn read_daemon_logs_at(state_dir: &Path, generations: usize, query: &DaemonLogQuery, now: DateTime<Utc>) -> Result<Vec<String>, String> {
    let log_dir = state_dir.join(DAEMON_LOG_DIRECTORY);
    let current_path = log_dir.join(DAEMON_LOG_FILE);
    let minimum_level = query.level.as_deref().map(parse_level).transpose()?;
    let since = query
        .since_seconds
        .map(|seconds| {
            let duration = Duration::from_std(std::time::Duration::from_secs(seconds))
                .map_err(|_| format!("log duration is too large: {seconds}s"))?;
            now.checked_sub_signed(duration).ok_or_else(|| format!("log duration is too large: {seconds}s"))
        })
        .transpose()?;

    let mut paths = (1..=generations).rev().map(|index| archive_path(&current_path, index)).collect::<Vec<_>>();
    paths.push(current_path);

    let mut matches = Vec::new();
    for path in paths {
        match read_matching(&path, since, minimum_level, query.target.as_deref(), &mut matches) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(format!("read daemon log {}: {error}", path.display())),
            _ => {}
        }
    }
    Ok(matches)
}

fn read_matching(
    path: &Path,
    since: Option<DateTime<Utc>>,
    minimum_level: Option<u8>,
    target: Option<&str>,
    matches: &mut Vec<String>,
) -> io::Result<()> {
    if let Some(since) = since {
        if DateTime::<Utc>::from(fs::metadata(path)?.modified()?) < since {
            return Ok(());
        }
    }
    let mut log = BufReader::new(File::open(path)?);
    if let Some(since) = since {
        seek_before(&mut log, since)?;
    }
    let mut line = Vec::new();
    while log.read_until(b'\n', &mut line)? > 0 {
        let text = line.trim_ascii_end();
        if log_line_matches(text, since, minimum_level, target) {
            matches.push(String::from_utf8_lossy(text).into_owned());
        }
        line.clear();
    }
    Ok(())
}

/// Threads stamp a line before they take their turn to write it, so lines are
/// out of order by as long as one can wait for that turn.
const MOST_OUT_OF_ORDER: Duration = Duration::minutes(1);

/// The span worth reading through rather than halving again.
const SEARCH_SPAN: u64 = 64 * 1024;

/// Leaves `log` at the start of a line that every line since `since` is at or after.
fn seek_before(log: &mut (impl BufRead + Seek), since: DateTime<Utc>) -> io::Result<()> {
    let since = since.checked_sub_signed(MOST_OUT_OF_ORDER).unwrap_or(since);
    let mut line = Vec::new();
    // `early` is the start of a line, and any line starting at or after `late` is late enough.
    let (mut early, mut late) = (0, log.seek(SeekFrom::End(0))?);
    while late - early > SEARCH_SPAN {
        let middle = early + (late - early) / 2;
        log.seek(SeekFrom::Start(middle))?;
        log.skip_until(b'\n')?;
        // The first line from here that says when it was written; one that does not is passed over.
        let found = loop {
            let start = log.stream_position()?;
            line.clear();
            if start >= late || log.read_until(b'\n', &mut line)? == 0 {
                break None;
            }
            if let Some(at) = LogLine::parse(&line).and_then(|line| line.at()) {
                break Some((start, at));
            }
        };
        match found {
            Some((start, at)) if at < since => early = start,
            _ => late = middle,
        }
    }
    log.seek(SeekFrom::Start(early))?;
    Ok(())
}

/// What the filters read of a line.
#[derive(Deserialize)]
struct LogLine<'a> {
    #[serde(borrow)]
    timestamp: Option<Cow<'a, str>>,
    #[serde(borrow)]
    level: Option<Cow<'a, str>>,
    #[serde(borrow)]
    target: Option<Cow<'a, str>>,
}

impl<'a> LogLine<'a> {
    fn parse(line: &'a [u8]) -> Option<Self> {
        serde_json::from_slice(line).ok()
    }

    fn at(&self) -> Option<DateTime<Utc>> {
        Some(DateTime::parse_from_rfc3339(self.timestamp.as_deref()?).ok()?.with_timezone(&Utc))
    }
}

fn log_line_matches(line: &[u8], since: Option<DateTime<Utc>>, minimum_level: Option<u8>, target: Option<&str>) -> bool {
    let Some(record) = LogLine::parse(line) else {
        return false;
    };
    if since.is_some_and(|since| record.at().is_none_or(|at| at < since)) {
        return false;
    }
    if let Some(minimum_level) = minimum_level {
        let Some(level) = record.level.as_deref().and_then(level_rank) else {
            return false;
        };
        if level < minimum_level {
            return false;
        }
    }
    if let Some(target) = target {
        let Some(record_target) = record.target.as_deref() else {
            return false;
        };
        if record_target != target && !record_target.strip_prefix(target).is_some_and(|suffix| suffix.starts_with("::")) {
            return false;
        }
    }
    true
}

fn parse_level(level: &str) -> Result<u8, String> {
    level_rank(level).ok_or_else(|| format!("invalid log level {level:?}; expected trace, debug, info, warn, or error"))
}

fn level_rank(level: &str) -> Option<u8> {
    match level.to_ascii_lowercase().as_str() {
        "trace" => Some(0),
        "debug" => Some(1),
        "info" => Some(2),
        "warn" => Some(3),
        "error" => Some(4),
        _ => None,
    }
}

fn archive_path(path: &Path, index: usize) -> PathBuf {
    let mut archived_name = path.as_os_str().to_os_string();
    archived_name.push(format!(".{index}"));
    PathBuf::from(archived_name)
}

#[derive(Debug)]
pub struct SizeRotatingFile {
    path: PathBuf,
    max_bytes: u64,
    max_archives: usize,
    file: Option<File>,
    current_bytes: u64,
}

impl SizeRotatingFile {
    pub fn open(directory: &Path, file_name: &str, max_bytes: u64, max_archives: usize) -> io::Result<Self> {
        if max_bytes == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "rotating log max_bytes must be greater than zero"));
        }
        fs::create_dir_all(directory)?;
        let path = directory.join(file_name);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut current_bytes = file.metadata()?.len();
        if current_bytes > max_bytes {
            file.set_len(0)?;
            current_bytes = 0;
        }
        Ok(Self { path, max_bytes, max_archives, file: Some(file), current_bytes })
    }

    fn archive_path(&self, index: usize) -> PathBuf {
        archive_path(&self.path, index)
    }

    fn rotate_if_needed(&mut self, incoming_bytes: usize) -> io::Result<()> {
        if self.current_bytes == 0 || self.current_bytes.saturating_add(incoming_bytes as u64) <= self.max_bytes {
            return Ok(());
        }
        self.rotate()
    }

    fn rotate(&mut self) -> io::Result<()> {
        let fallback =
            self.file.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "rotating log file is unavailable"))?.try_clone()?;
        self.file.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "rotating log file is unavailable"))?.flush()?;
        drop(self.file.take());

        if let Err(err) = self.rotate_files() {
            self.restore_fallback(fallback);
            return Err(err);
        }

        match OpenOptions::new().create(true).write(true).truncate(true).open(&self.path) {
            Ok(file) => {
                self.file = Some(file);
                self.current_bytes = 0;
                Ok(())
            }
            Err(err) => {
                self.restore_fallback(fallback);
                Err(err)
            }
        }
    }

    fn rotate_files(&self) -> io::Result<()> {
        if self.max_archives == 0 {
            match fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        } else {
            let oldest = self.archive_path(self.max_archives);
            match fs::remove_file(oldest) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
            for index in (1..self.max_archives).rev() {
                let from = self.archive_path(index);
                if from.exists() {
                    fs::rename(from, self.archive_path(index + 1))?;
                }
            }
            if self.path.exists() {
                fs::rename(&self.path, self.archive_path(1))?;
            }
        }
        Ok(())
    }

    fn restore_fallback(&mut self, fallback: File) {
        self.current_bytes = fallback.metadata().map_or(0, |metadata| metadata.len());
        self.file = Some(fallback);
    }
}

impl Write for SizeRotatingFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.rotate_if_needed(buffer.len())?;
        let remaining = self.max_bytes.saturating_sub(self.current_bytes) as usize;
        let written = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "rotating log file is unavailable"))?
            .write(&buffer[..buffer.len().min(remaining)])?;
        self.current_bytes = self.current_bytes.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "rotating log file is unavailable"))?.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{Cursor, Write},
    };

    use chrono::{Duration, Utc};
    use flotilla_protocol::commands::DaemonLogQuery;
    use hegel::generators as gs;
    use tempfile::tempdir;

    use super::{read_daemon_logs, read_daemon_logs_at, SizeRotatingFile, DAEMON_LOG_DIRECTORY, DAEMON_LOG_FILE};

    #[test]
    fn rotates_by_size_and_removes_archives_beyond_limit() {
        let dir = tempdir().expect("tempdir");
        let mut writer = SizeRotatingFile::open(dir.path(), "daemon.log", 8, 2).expect("open rotating log");

        writer.write_all(b"123456").expect("first write");
        writer.write_all(b"abcdef").expect("second write rotates");
        writer.write_all(b"ghijkl").expect("third write rotates");
        writer.write_all(b"mnopqr").expect("fourth write rotates and evicts oldest archive");
        writer.flush().expect("flush");

        assert_eq!(fs::read(dir.path().join("daemon.log")).expect("current log"), b"mnopqr");
        assert_eq!(fs::read(dir.path().join("daemon.log.1")).expect("newest archive"), b"ghijkl");
        assert_eq!(fs::read(dir.path().join("daemon.log.2")).expect("oldest retained archive"), b"abcdef");
        assert!(!dir.path().join("daemon.log.3").exists());
    }

    #[test]
    fn splits_a_single_oversized_write_without_exceeding_file_limit() {
        let dir = tempdir().expect("tempdir");
        let mut writer = SizeRotatingFile::open(dir.path(), "daemon.log", 4, 2).expect("open rotating log");

        writer.write_all(b"abcdefghij").expect("oversized write");
        writer.flush().expect("flush");

        assert_eq!(fs::read(dir.path().join("daemon.log")).expect("current log"), b"ij");
        assert_eq!(fs::read(dir.path().join("daemon.log.1")).expect("newest archive"), b"efgh");
        assert_eq!(fs::read(dir.path().join("daemon.log.2")).expect("oldest archive"), b"abcd");
    }

    #[test]
    fn rotation_error_keeps_current_file_usable() {
        let dir = tempdir().expect("tempdir");
        let mut writer = SizeRotatingFile::open(dir.path(), "daemon.log", 4, 1).expect("open rotating log");
        writer.write_all(b"abcd").expect("fill current log");
        fs::create_dir(dir.path().join("daemon.log.1")).expect("block archive path with directory");

        writer.write_all(b"e").expect_err("rotation should report blocked archive path");
        writer.flush().expect("failed rotation must restore the current file handle");

        fs::remove_dir(dir.path().join("daemon.log.1")).expect("remove archive obstruction");
        writer.write_all(b"f").expect("writer should recover after obstruction is removed");
    }

    #[test]
    fn opening_an_oversized_existing_log_restores_the_size_bound() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("daemon.log");
        fs::write(&path, b"abcdefghij").expect("seed oversized log");

        let _writer = SizeRotatingFile::open(dir.path(), "daemon.log", 4, 1).expect("open rotating log");

        assert!(fs::metadata(path).expect("current log metadata").len() <= 4);
    }

    #[test]
    fn reads_generations_oldest_first_and_filters_structured_fields() {
        let state = tempdir().expect("tempdir");
        let log_dir = state.path().join(DAEMON_LOG_DIRECTORY);
        fs::create_dir_all(&log_dir).expect("log directory");
        let now = "2026-07-22T12:00:00Z".parse::<chrono::DateTime<Utc>>().expect("timestamp");
        let old = (now - Duration::hours(3)).to_rfc3339();
        let recent = (now - Duration::minutes(10)).to_rfc3339();
        fs::write(
            log_dir.join(format!("{DAEMON_LOG_FILE}.1")),
            format!(
                "{{\"timestamp\":\"{old}\",\"level\":\"ERROR\",\"target\":\"flotilla_daemon::peer\",\"fields\":{{\"message\":\"old\"}}}}\n\
                 {{\"timestamp\":\"{recent}\",\"level\":\"WARN\",\"target\":\"flotilla_daemon::peer\",\"fields\":{{\"message\":\"peer\"}}}}\n"
            ),
        )
        .expect("archive");
        fs::write(
            log_dir.join(DAEMON_LOG_FILE),
            format!(
                "{{\"timestamp\":\"{recent}\",\"level\":\"ERROR\",\"target\":\"flotilla_daemon::server\",\"fields\":{{\"message\":\"server\"}}}}\n"
            ),
        )
        .expect("current");

        let lines = read_daemon_logs_at(
            state.path(),
            4,
            &DaemonLogQuery { since_seconds: Some(2 * 60 * 60), level: Some("warn".into()), target: Some("flotilla_daemon::peer".into()) },
            now,
        )
        .expect("read logs");

        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("\"message\":\"peer\""));
    }

    // Behaviour: a read with `since` finds the lines that filtering the whole log does, though it
    // starts part way in, whatever of the log says no time and though lines are a little out of order.
    #[hegel::test(test_cases = 200)]
    fn a_read_since_finds_what_the_whole_log_holds(tc: hegel::TestCase) {
        let start = "2026-07-22T12:00:00Z".parse::<chrono::DateTime<Utc>>().expect("timestamp");
        let lines = tc.draw(gs::integers::<i64>().min_value(0).max_value(3_000));
        let odd = tc.draw(gs::integers::<i64>().min_value(2).max_value(50));
        let written = |line: i64| start + Duration::seconds(10 * line - (line * 37 % 45));
        let log: Vec<String> = (0..lines)
            .map(|line| match line % odd {
                0 => format!("line {line} says no time {}", "x".repeat(200)),
                _ => format!(r#"{{"timestamp":"{}","level":"INFO","fields":{{"message":"{line}"}}}}"#, written(line).to_rfc3339()),
            })
            .collect();
        let since = written(tc.draw(gs::integers::<i64>().min_value(-5).max_value(lines + 5)));
        let whole: Vec<&String> = log.iter().filter(|line| super::log_line_matches(line.as_bytes(), Some(since), None, None)).collect();
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join(DAEMON_LOG_FILE);
        fs::write(&path, log.join("\n")).expect("log");
        let mut found = Vec::new();
        super::read_matching(&path, Some(since), None, None, &mut found).expect("read");
        assert_eq!(found.iter().collect::<Vec<_>>(), whole);
    }

    // Behaviour: a read with `since` reads little of the log before it.
    #[test]
    fn a_read_since_starts_near_it() {
        let start = "2026-07-22T12:00:00Z".parse::<chrono::DateTime<Utc>>().expect("timestamp");
        let line = |second: i64| format!("{{\"timestamp\":\"{}\",\"level\":\"INFO\"}}\n", (start + Duration::seconds(second)).to_rfc3339());
        let log: String = (0..100_000).map(line).collect();
        let mut log = Cursor::new(log.into_bytes());
        super::seek_before(&mut log, start + Duration::seconds(90_000)).expect("seek");
        let (at, all) = (log.position(), log.get_ref().len() as u64);
        assert!(at > all * 85 / 100 && at < all * 90 / 100, "at {at} of {all}");
    }

    #[test]
    fn rejects_unknown_filter_level() {
        let state = tempdir().expect("tempdir");
        let error = read_daemon_logs(state.path(), 4, &DaemonLogQuery { since_seconds: None, level: Some("verbose".into()), target: None })
            .expect_err("unknown level");
        assert!(error.contains("invalid log level"));
    }

    #[test]
    fn rejects_since_duration_outside_datetime_range() {
        let state = tempdir().expect("tempdir");
        let error =
            read_daemon_logs(state.path(), 4, &DaemonLogQuery { since_seconds: Some(9_000_000_000_000), level: None, target: None })
                .expect_err("out-of-range duration");
        assert!(error.contains("log duration is too large"));
    }
}
