//! Trusted local recipe rehearsal. See prism/docs/live-contributions.md.
//! A producer publishes whole revisions. Consumers sample at their own boundary.
use std::{
    fs::File,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

struct Exchange<T> {
    ready: Option<T>,
    retired: Option<T>,
}

pub struct Rehearsal<T>(Arc<Mutex<Exchange<T>>>);

impl<T: Send + 'static> Rehearsal<T> {
    /// Opt in with a private regular file. Publish by atomic rename. Read and
    /// compile off the draw path. A failed update leaves the active value alone.
    pub fn watch(
        path: PathBuf,
        mut compile: impl FnMut(&str) -> Result<T, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let host = Self::new();
        let worker = Arc::downgrade(&host.0);
        thread::Builder::new()
            .name("Prism recipe".into())
            .spawn(move || {
                let mut previous = String::new();
                let mut text = String::new();
                let mut last_error = None;
                while let Some(slot) = worker.upgrade() {
                    text.clear();
                    let mut read = || -> Result<(), String> {
                        let file = File::open(&path).map_err(|e| e.to_string())?;
                        if !file.metadata().is_ok_and(|m| m.is_file()) {
                            return Err("expected a regular file".into());
                        }
                        file.take(65537)
                            .read_to_string(&mut text)
                            .map_err(|e| e.to_string())?;
                        if text.is_empty() || text.len() > 65536 {
                            return Err("expected 1 to 65536 bytes".into());
                        }
                        Ok(())
                    };
                    let result = read().and_then(|_| {
                        if text == previous {
                            return Ok(());
                        }
                        let result = compile(&text);
                        std::mem::swap(&mut previous, &mut text);
                        result.map(|next| {
                            let old = slot.lock().unwrap().ready.replace(next);
                            drop(old);
                        })
                    });
                    if let Err(reason) = result {
                        if last_error.as_ref() != Some(&reason) {
                            eprintln!("Prism recipe rejected: {reason}");
                        }
                        last_error = Some(reason);
                    } else {
                        last_error = None;
                    }
                    let old = slot.lock().unwrap().retired.take();
                    drop(old);
                    drop(slot);
                    thread::sleep(Duration::from_millis(250));
                }
            })?;
        Ok(host)
    }

    fn new() -> Self {
        Self(Arc::new(Mutex::new(Exchange {
            ready: None,
            retired: None,
        })))
    }

    /// A busy producer costs a single missed opportunity. Leave destruction
    /// of even a large previous graph to the worker.
    pub fn adopt(&self, current: &mut Option<T>) -> bool {
        let Ok(mut slot) = self.0.try_lock() else {
            return false;
        };
        if slot.retired.is_some() {
            return false;
        }
        let Some(next) = slot.ready.take() else {
            return false;
        };
        slot.retired = current.replace(next);
        true
    }
}

#[test]
fn busy_or_empty_preserves_active_and_retirement_is_deferred() {
    let source = Rehearsal::new();
    let mut current = Some(1);
    assert!(!source.adopt(&mut current));
    let mut producer = source.0.lock().unwrap();
    producer.ready = Some(2);
    assert!(!source.adopt(&mut current));
    producer.ready = Some(3);
    drop(producer);
    assert_eq!(current, Some(1));
    assert!(source.adopt(&mut current));
    assert_eq!(current, Some(3));
    assert_eq!(source.0.lock().unwrap().retired.take(), Some(1));
    assert!(!source.adopt(&mut current));
}
