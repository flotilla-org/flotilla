//! Trusted local recipe rehearsal. See prism/docs/live-contributions.md.
//! A producer publishes whole revisions. Consumers sample at their own boundary.
use crate::handoff::Handoff;
use notify::{RecursiveMode, Watcher};
#[cfg(test)]
use std::time::Duration;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    sync::mpsc::{sync_channel, SyncSender},
    sync::Arc,
    thread,
};

/// A held proposal may commit only while its source revision remains current.
/// Once committed, the host owns the value independently of this guard.
pub struct Revision(Arc<AtomicBool>);

impl Revision {
    pub fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

fn read(path: &Path, text: &mut String) -> Result<(), String> {
    text.clear();
    let file = File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("expected a regular file".into());
    }
    file.take(65537)
        .read_to_string(text)
        .map_err(|e| e.to_string())?;
    if text.is_empty() || text.len() > 65536 {
        return Err("expected 1 to 65536 bytes".into());
    }
    Ok(())
}

pub struct Rehearsal<T>(Arc<Handoff<T>>, Arc<SyncSender<()>>);

impl<T: Send + 'static> Rehearsal<T> {
    /// Opt in with a private regular file. Publish by atomic rename. Read and
    /// compile off the draw path. A failed update leaves the active value alone.
    pub fn watch(
        path: PathBuf,
        mut compile: impl FnMut(&str) -> Result<T, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::watch_versioned(path, move |text, _| compile(text))
    }

    /// Give hosts which defer adoption to a cue the same supersession
    /// semantics as those which consume the next ready value.
    pub fn watch_versioned(
        path: PathBuf,
        mut compile: impl FnMut(&str, Revision) -> Result<T, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (host, events) = Self::new();
        let slot = host.0.clone();
        // Watch the directory because an atomic replacement changes the inode.
        // A weak sender lets dropping the host disconnect a sleeping worker.
        let sender = Arc::downgrade(&host.1);
        // File and retirement notifications can coalesce in either order.
        let changed = Arc::new(AtomicBool::new(true));
        let dirty = changed.clone();
        let path = std::path::absolute(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("missing parent"))?;
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if matches!(event, Ok(e) if e.kind.is_access()) {
                    return;
                }
                if let Some(sender) = sender.upgrade() {
                    dirty.store(true, Ordering::Release);
                    let _ = sender.try_send(());
                }
            })
            .map_err(std::io::Error::other)?;
        watcher
            .watch(parent, RecursiveMode::NonRecursive)
            .map_err(std::io::Error::other)?;
        let _ = host.1.try_send(());
        thread::Builder::new()
            .name("Prism recipe".into())
            .spawn(move || {
                let mut previous = String::new();
                let mut text = String::new();
                let mut last_error = None;
                let mut current = None::<Arc<AtomicBool>>;
                let mut confirm = String::new();
                let _watcher = watcher;
                while events.recv().is_ok() {
                    drop(slot.collect());
                    if !changed.swap(false, Ordering::AcqRel) {
                        continue;
                    }
                    let result = (|| {
                        let input = read(&path, &mut text);
                        if input.is_ok() && text == previous {
                            return Ok(());
                        }
                        // Invalidate a queued value before starting expensive work, even
                        // when the replacement is invalid. Never retire the active one here.
                        let stale = slot.publish(None);
                        if let Some(valid) = current.take() {
                            valid.store(false, Ordering::Release);
                        }
                        drop(stale);
                        previous.clear();
                        input?;
                        let valid = Arc::new(AtomicBool::new(true));
                        let result = compile(&text, Revision(valid.clone()));
                        // The author may have replaced the file during GPU rehearsal.
                        // On a race leave previous empty so even a rollback is retried.
                        if read(&path, &mut confirm).is_err() || confirm != text {
                            valid.store(false, Ordering::Release);
                            return Err("superseded during rehearsal".to_owned());
                        }
                        std::mem::swap(&mut previous, &mut text);
                        let next = result?;
                        current = Some(valid);
                        slot.publish(Some(next));
                        Ok(())
                    })();
                    if let Err(reason) = result {
                        if last_error.as_ref() != Some(&reason) {
                            eprintln!("Prism recipe rejected: {reason}");
                        }
                        last_error = Some(reason);
                    } else {
                        last_error = None;
                    }
                }
            })?;
        Ok(host)
    }

    fn new() -> (Self, std::sync::mpsc::Receiver<()>) {
        let (wake, events) = sync_channel(1);
        (Self(Arc::default(), Arc::new(wake)), events)
    }

    /// A busy producer costs a single missed opportunity. Leave destruction
    /// of even a large previous graph to the worker.
    pub fn adopt(&self, current: &mut Option<T>) -> bool {
        let replacing = current.is_some();
        let applied = self.0.try_apply(|_| true, |next| current.replace(next));
        if applied && replacing {
            let _ = self.1.try_send(());
        }
        applied
    }
}

#[test]
fn a_replaced_file_cancels_ready_and_held_work_even_if_its_successor_fails() {
    use std::sync::mpsc;
    let dir = std::env::temp_dir().join(format!("prism-revision-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("input");
    let publish = |text: &str| {
        let tmp = dir.join("next");
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(tmp, &file).unwrap();
    };
    let (entered, observed) = mpsc::channel();
    let (proceed, pause) = mpsc::channel();
    let wait = || observed.recv_timeout(Duration::from_secs(5)).unwrap();
    publish("held");
    let worker = Rehearsal::watch_versioned(file.clone(), move |text, revision| {
        entered.send(text.to_owned()).unwrap();
        if text == "slow" {
            pause.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        if text == "invalid" {
            return Err("invalid".into());
        }
        Ok((text.to_owned(), revision))
    })
    .unwrap();
    let adopt = || {
        let start = std::time::Instant::now();
        let mut value = None;
        while !worker.adopt(&mut value) {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        }
        value.unwrap()
    };
    assert_eq!(wait(), "held");
    let (_, held) = adopt();
    assert!(held.is_current());
    publish("slow");
    assert_eq!(wait(), "slow");
    assert!(!held.is_current());
    publish("invalid");
    proceed.send(()).unwrap();
    assert_eq!(wait(), "invalid");
    assert!(!worker.adopt(&mut None));
    publish("queued");
    assert_eq!(wait(), "queued");
    let start = std::time::Instant::now();
    while !worker.0.pending() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }
    publish("invalid");
    assert_eq!(wait(), "invalid");
    assert!(!worker.adopt(&mut None));
    publish("held");
    assert_eq!(wait(), "held");
    assert!(adopt().1.is_current());
    drop(worker);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn replacing_reclaims_without_another_edit() {
    let dir = std::env::temp_dir().join(format!("prism-collect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("input");
    std::fs::write(&file, "new").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    struct Witness(Option<std::sync::mpsc::Sender<thread::ThreadId>>);
    impl Drop for Witness {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(thread::current().id());
            }
        }
    }
    let source = Rehearsal::watch(file, |_| Ok(Witness(None))).unwrap();
    let mut current = Some(Witness(Some(tx)));
    let start = std::time::Instant::now();
    while !source.adopt(&mut current) {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }
    assert_ne!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        thread::current().id()
    );
    drop(source);
    std::fs::remove_dir_all(dir).unwrap();
}
