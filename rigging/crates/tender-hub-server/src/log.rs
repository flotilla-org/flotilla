use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use tender_hub::Event;
use tender_types::Fingerprint;
use time::{Date, Duration, OffsetDateTime, format_description::well_known::Rfc3339, macros::format_description};

/// How long a line is kept.
const KEPT: Duration = Duration::days(7);
const ENDING: &str = ".jsonl";

/// The hub's log, a file for each day. Every line goes through [`Log::write`],
/// where a second destination would be added.
pub(crate) struct Log {
    directory: PathBuf,
    today: Mutex<Option<(Date, File)>>,
}

impl Log {
    pub fn open(directory: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        Ok(Self { directory, today: Mutex::default() })
    }

    /// A line that can't be written is told of and lost: the hub goes on.
    pub fn write(&self, place: &Fingerprint, event: &Event, now: OffsetDateTime) {
        let at = now.replace_nanosecond(0).unwrap_or(now).format(&Rfc3339).ok();
        if let Err(error) = self.append(&event.line(place, at.as_deref()), now.date()) {
            tracing::error!(%error, "a line for the log was lost");
        }
    }

    fn append(&self, line: &str, date: Date) -> io::Result<()> {
        let mut today = self.today.lock().unwrap_or_else(PoisonError::into_inner);
        if today.as_ref().is_none_or(|(day, _)| *day != date) {
            forget_before(&self.directory, date - KEPT)?;
            let file = OpenOptions::new().append(true).create(true).open(self.directory.join(format!("{date}{ENDING}")))?;
            *today = Some((date, file));
        }
        let Some((_, file)) = today.as_mut() else { return Ok(()) };
        file.write_all(format!("{line}\n").as_bytes())
    }
}

/// Removes the files of days before `first`, and no other file.
fn forget_before(directory: &Path, first: Date) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let day = name.to_str().and_then(|name| name.strip_suffix(ENDING));
        let day = day.and_then(|day| Date::parse(day, format_description!("[year]-[month]-[day]")).ok());
        if day.is_some_and(|day| day < first) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tender_hub::Role;
    use time::macros::datetime;

    use super::*;

    #[test]
    fn a_line_is_kept_a_week() {
        let directory = tempfile::tempdir().expect("a directory");
        let log = Log::open(directory.path().join("log")).expect("a log");
        let (place, key) = (Fingerprint("5e".repeat(32)), Fingerprint("db".repeat(32)));
        fs::write(directory.path().join("log/notes"), "").expect("another's file");
        let first = datetime!(2027-01-04 10:01:00.5 UTC);
        for day in 0..9 {
            log.write(&place, &Event::Connected { key: (&key).into(), role: Role::Home }, first + Duration::days(day));
        }
        let mut files: Vec<String> = fs::read_dir(directory.path().join("log"))
            .expect("read")
            .map(|entry| entry.expect("an entry").file_name().into_string().expect("a name"))
            .collect();
        files.sort();
        let days = (5..=12).map(|day| format!("2027-01-{day:02}.jsonl"));
        assert_eq!(files, days.chain(["notes".into()]).collect::<Vec<_>>());
        assert_eq!(
            fs::read_to_string(directory.path().join("log/2027-01-05.jsonl")).expect("read"),
            "{\"at\":\"2027-01-05T10:01:00Z\",\"place\":\"5e5e5e5e5e5e\",\"event\":\"connected\",\"key\":\"dbdbdbdbdbdb\",\"as\":\"home\"}\n"
        );
    }
}
