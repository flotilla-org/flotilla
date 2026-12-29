//! A store of numbers whose writer adds each one sent.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
};

use rigging_sqlite::{
    Error, Store, Write,
    file::{Jobs, Shared, SharedOptions},
    params,
};

pub const NUMBERS: Store = Store {
    name: "numbers",
    version: 1,
    prepare: |write, _| write.script("CREATE TABLE number (n INTEGER PRIMARY KEY, text TEXT NOT NULL) STRICT;"),
    unmarked: None,
};

/// Adds each number sent, refuses a negative one after writing it, and keeps their sum as its state.
#[derive(Default)]
pub struct Adding {
    published: Arc<Mutex<i64>>,
}

pub type Reply = mpsc::Sender<Result<i64, String>>;

impl Jobs for Adding {
    type State = i64;
    type Job = (i64, Reply);
    type Answer = (Reply, Result<i64, String>);

    fn run(&self, sum: &mut i64, write: &Write<'_>, (n, reply): Self::Job) -> Result<Self::Answer, Self::Answer> {
        *sum += n;
        let added = write.execute("INSERT INTO number VALUES (?1, 'x')", params![n]);
        match added {
            Ok(_) if n >= 0 => Ok((reply, Ok(*sum))),
            Ok(_) => Err((reply, Err("negative".into()))),
            Err(error) => Err((reply, Err(error.to_string()))),
        }
    }

    fn refused(&self, (_, reply): Self::Job, error: &Error) -> Self::Answer {
        (reply, Err(error.to_string()))
    }

    fn committed(&self, sum: &i64, answers: Vec<Self::Answer>) {
        *self.published.lock().expect("sum") = *sum;
        for (reply, answer) in answers {
            let _ = reply.send(answer);
        }
    }

    fn undone(&self, answers: Vec<Self::Answer>, error: &Error) {
        for (reply, _) in answers {
            let _ = reply.send(Err(error.to_string()));
        }
    }
}

pub fn open(path: &Path, options: SharedOptions) -> (Shared<Adding>, Arc<Mutex<i64>>) {
    let published = Arc::default();
    let jobs = Adding { published: Arc::clone(&published) };
    let store = Shared::open(path, &NUMBERS, options, |read| {
        let sum = read.first("SELECT ifnull(sum(n), 0) FROM number", &[], |row| row.get(0))?;
        Ok::<_, Error>((jobs, sum.unwrap_or_default()))
    });
    (store.expect("open"), published)
}

pub fn send(store: &Shared<Adding>, n: i64) -> mpsc::Receiver<Result<i64, String>> {
    let (reply, answer) = mpsc::channel();
    store.send((n, reply)).expect("send");
    answer
}
