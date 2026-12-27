//! Reads one thread's session log back from an S3 store, checks it, and prints each generation.
//! For the end-to-end run of #3796 on a host with a store:
//!
//! ```text
//! AWS_ENDPOINT=https://rustfs.lab AWS_BUCKET_NAME=flotilla-artifacts AWS_REGION=us-east-1 \
//! AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=… \
//! buck2 run //flotilla:flotilla-session-log-shipper-example-read_stream -- <prefix> <harness> <thread> [out-dir]
//! ```
//!
//! `<prefix>` is the `[[blob_stores]]` entry's `prefix` (`""` for none). With `out-dir`, each
//! generation's bytes are written to `<out-dir>/<generation>.jsonl`.

use std::{process::ExitCode, sync::Arc};

use flotilla_agent_connector::{StreamKey, ThreadId};
use flotilla_session_log_shipper::read;
use object_store::{aws::AmazonS3Builder, path::Path, prefix::PrefixStore, ObjectStore};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [prefix, harness, thread, rest @ ..] = args.as_slice() else {
        eprintln!("usage: read_stream <prefix> <harness> <thread> [out-dir]");
        return ExitCode::from(2);
    };
    let store = match AmazonS3Builder::from_env().with_allow_http(true).build() {
        Ok(store) => Arc::new(store) as Arc<dyn ObjectStore>,
        Err(error) => {
            eprintln!("S3 store: {error}");
            return ExitCode::FAILURE;
        }
    };
    let prefix = prefix.trim_matches('/');
    let store: Arc<dyn ObjectStore> =
        if prefix.is_empty() { store } else { Arc::new(PrefixStore::new(store, Path::from_iter(prefix.split('/')))) };
    let key = match ThreadId::new(thread.as_str()).and_then(|thread| StreamKey::new(harness, thread)) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let generations = match read(store.as_ref(), &key).await {
        Ok(generations) => generations,
        Err(error) => {
            eprintln!("{}: {error}", key.prefix());
            return ExitCode::FAILURE;
        }
    };
    println!("{}: {} generation(s), checked", key.prefix(), generations.len());
    for generation in &generations {
        println!(
            "  {:>3}  launch={}  file={}  bytes=[{}, {})  lines={}  {}",
            generation.number,
            generation.launch,
            generation.file,
            generation.start,
            generation.start + generation.bytes.len() as u64,
            generation.bytes.iter().filter(|byte| **byte == b'\n').count(),
            if generation.closed { "closed" } else { "open" },
        );
        if let Some(out) = rest.first() {
            let path = std::path::Path::new(out).join(format!("{}.jsonl", generation.number));
            if let Err(error) = std::fs::create_dir_all(out).and_then(|()| std::fs::write(&path, &generation.bytes)) {
                eprintln!("{}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
