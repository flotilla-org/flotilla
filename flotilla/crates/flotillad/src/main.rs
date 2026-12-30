/// Counts what each thread allocates, which `flotilla_tracing::allocations` gives to operations.
#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

#[cfg(not(unix))]
fn main() -> Result<(), String> {
    Err("flotillad is only supported on Unix".to_string())
}

#[cfg(unix)]
fn main() -> Result<(), String> {
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    if let Some(commit) = option_env!("FLOTILLA_TREE_COMMIT") {
        flotilla_resources::stdlib::initialize_tree_commit(commit);
    }
    unix::run()
}

#[cfg(unix)]
mod validate;

#[cfg(unix)]
mod unix {
    use std::{
        io::Write,
        path::{Path, PathBuf},
        time::Duration,
    };

    use clap::Parser;
    use flotilla_client::sibling::{check_parent_build, PARENT_BUILD_ENV};
    use flotilla_daemon::load_only::{self, LoadOnly};
    use flotilla_daemon::store_inspection::{rehearse_move, RecordName, StoreInspection};
    use flotilla_paths::path_policy::{daemon_socket_path, ensure_daemon_socket_belongs_to_config, PathPolicy};
    use rigging_alloc::held;
    use rigging_sqlite::file;

    use crate::validate::{self, ValidateArgs};

    const WORKER_STACK_SIZE: usize = 8 * 1024 * 1024;

    /// Flotilla daemon
    #[derive(Parser)]
    #[command(version, long_version = binary_version())]
    struct Cli {
        /// Config directory
        #[arg(long, global = true)]
        config_dir: Option<PathBuf>,

        /// State directory
        #[arg(long, global = true)]
        state_dir: Option<PathBuf>,

        /// Socket path (default: ${config_dir}/run/flotilla.sock)
        #[arg(long, global = true)]
        socket: Option<PathBuf>,

        /// Idle timeout in seconds (0 = no timeout)
        #[arg(long, default_value = "300")]
        timeout: u64,

        /// Loopback HTTP listen address (host:port), overriding daemon.toml's `[http] listen`
        #[arg(long)]
        http_listen: Option<String>,

        /// Check this host's configuration as a start would read it, and exit: 0 when a start
        /// would accept it, 1 with the start's error otherwise. Opens no store and binds no socket.
        #[arg(long)]
        check_config: bool,

        /// Record which code allocates from the start of the process, until `flotilla allocations
        /// stop`: a stack about once in this many bytes a thread allocates
        #[arg(long, value_name = "BYTES", num_args = 0..=1, require_equals = true,
            default_missing_value = flotilla_tracing::pprof::EVERY.to_string())]
        record_allocations: Option<u64>,

        /// Load a copy of a host's state directory and serve reads of it, to see what it holds in
        /// memory: starts nothing, runs no command, reaches no host and writes nothing there. It
        /// reads no configuration, and serves on a socket of its own unless --socket names one
        #[arg(long, value_name = "STATE_DIRECTORY", conflicts_with_all = ["config_dir", "state_dir", "http_listen", "check_config"])]
        load_only: Option<PathBuf>,

        /// The home (node id) whose state --load-only loads, where the store does not say
        #[arg(long, value_name = "NODE_ID", requires = "load_only")]
        home: Option<String>,

        #[command(subcommand)]
        command: Option<Command>,
    }

    #[derive(clap::Subcommand)]
    enum Command {
        /// Validate resource documents, or a daemon's stored records, against this binary's schema
        Validate(ValidateArgs),
        /// Read the records stored in --state-dir as JSON, one a line, or rehearse a store's move, without a daemon
        Store {
            #[command(subcommand)]
            command: StoreCommand,
        },
    }

    #[derive(clap::Subcommand)]
    enum StoreCommand {
        /// Print one record at each home it is held from, or every record
        Show {
            /// <kind>/<name>, or <kind>/<name>@<home> for one home's
            record: Option<RecordName>,
        },
        /// Print a record's history, oldest first
        Log {
            /// <kind>/<name>, or <kind>/<name>@<home> for one home's
            record: RecordName,
        },
        /// Write the engine log this build would make of an earlier build's store, and compare them:
        /// a rehearsal of the move a daemon makes on its first start, for a copy of a host's store
        RehearseMove {
            /// The earlier store's file (`decided.sqlite`), which is only read
            from: PathBuf,
            /// The log to write, which must not exist
            to: PathBuf,
        },
        /// Print what any store's file holds, whether or not a program has it open: its version, its
        /// size, each table's rows and what SQLite's checks find wrong. Exits 1 when they find anything
        File {
            /// A SQLite file: this host's engine log, Porthole's policy, or another's
            path: PathBuf,
            /// Also copy it to a file that must not exist: whole, as it was at one moment
            #[arg(long, value_name = "FILE")]
            copy_to: Option<PathBuf>,
        },
    }

    impl StoreCommand {
        fn run(self, state_dir: &std::path::Path) -> Result<(), String> {
            let mut out = std::io::BufWriter::new(std::io::stdout().lock());
            let ran = match self {
                StoreCommand::Show { record } => StoreInspection::open(state_dir)?.show(record.as_ref(), &mut out),
                StoreCommand::Log { record } => StoreInspection::open(state_dir)?.log(&record, &mut out),
                StoreCommand::RehearseMove { from, to } => rehearse_move(&from, &to, &mut out),
                StoreCommand::File { path, copy_to } => look_at(&path, copy_to.as_deref(), &mut out),
            };
            out.flush().map_err(|error| error.to_string())?;
            ran
        }
    }

    fn look_at(path: &Path, copy_to: Option<&Path>, out: &mut impl Write) -> Result<(), String> {
        let failed = |error: rigging_sqlite::Error| format!("{}: {error}", path.display());
        let look = file::look(path).map_err(failed)?;
        let tables: serde_json::Map<_, _> = look.tables.into_iter().map(|(table, rows)| (table, rows.into())).collect();
        let found = serde_json::json!({
            "version": look.version, "bytes": look.bytes, "log_bytes": look.log_bytes, "tables": tables, "problems": look.problems,
        });
        writeln!(out, "{found}").map_err(|error| error.to_string())?;
        if let Some(to) = copy_to {
            file::copy(path, to).map_err(failed)?;
        }
        match look.problems.is_empty() {
            true => Ok(()),
            false => Err(format!("{}: SQLite's checks found it damaged", path.display())),
        }
    }

    fn binary_version() -> &'static str {
        flotilla_client::binary_version(env!("CARGO_PKG_VERSION"))
    }

    impl Cli {
        fn config_dir(&self) -> PathBuf {
            self.config_dir.clone().unwrap_or_else(|| PathPolicy::from_process_env().config_dir.into_path_buf())
        }

        fn socket_path(&self) -> PathBuf {
            self.socket.clone().unwrap_or_else(|| daemon_socket_path(&self.config_dir()))
        }

        fn state_dir(&self) -> PathBuf {
            self.state_dir.clone().unwrap_or_else(|| PathPolicy::from_process_env().state_dir.into_path_buf())
        }
    }

    fn daemon_runtime() -> Result<tokio::runtime::Runtime, String> {
        tokio::runtime::Builder::new_multi_thread()
            // Debug builds retain large async frames during peer reconnect and resource
            // replication. Tokio's 2 MiB default worker stack overflows in the compose
            // transport-recovery suite; reserve 8 MiB (4x the default) for daemon
            // workers in every profile. The extra address space is committed as used.
            .thread_stack_size(WORKER_STACK_SIZE)
            .enable_all()
            .build()
            .map_err(|error| format!("build daemon runtime: {error}"))
    }

    pub(super) fn run() -> Result<(), String> {
        let cli = Cli::parse();
        // Before the runtime, so that nothing the daemon goes on to hold is missed.
        if let Some(every) = cli.record_allocations {
            flotilla_tracing::pprof::start(every, chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default());
        }
        // Its threads, timer and I/O driver; not its tasks.
        let (runtime, _held) = held::made("async runtime", daemon_runtime);
        runtime?.block_on(async_main(cli))
    }

    /// Reports a refusal as `flotilla` reports its errors, whole and over several lines: a roll's
    /// scripts and people read it.
    async fn run_validate(cli: &Cli, args: ValidateArgs) {
        let parent = std::env::var(PARENT_BUILD_ENV).ok();
        let result = async {
            color_eyre::install()?;
            check_parent_build("flotillad", parent.as_deref(), env!("FLOTILLA_BUILD_ID"))
                .map_err(|error| color_eyre::eyre::eyre!(error))?;
            // One alone would check another daemon's store.
            if cli.config_dir.is_some() != cli.state_dir.is_some() {
                return Err(color_eyre::eyre::eyre!("--config-dir and --state-dir name one daemon, so they must be supplied together"));
            }
            validate::run(&cli.config_dir(), &cli.state_dir(), &cli.socket_path(), args).await
        }
        .await;
        if let Err(error) = result {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
    }

    async fn async_main(mut cli: Cli) -> Result<(), String> {
        rigging_tls::install_default_provider();
        match cli.command.take() {
            Some(Command::Validate(args)) => {
                run_validate(&cli, args).await;
                return Ok(());
            }
            Some(Command::Store { command }) => {
                let parent = std::env::var(PARENT_BUILD_ENV).ok();
                let ran = check_parent_build("flotillad", parent.as_deref(), env!("FLOTILLA_BUILD_ID"))
                    .and_then(|()| command.run(&cli.state_dir()));
                if let Err(error) = ran {
                    eprintln!("Error: {error}");
                    std::process::exit(1);
                }
                return Ok(());
            }
            None => {}
        }
        if let Some(state_dir) = cli.load_only {
            // 0 is no timeout, as for a daemon that runs.
            let timeout = Duration::from_secs(if cli.timeout == 0 { u64::MAX } else { cli.timeout });
            return load_only::run(LoadOnly { state_dir, home: cli.home, socket: cli.socket, timeout }, |socket, home| {
                println!("Loaded as home {home}, and nothing started. Read it with `flotilla --socket {} memory`.", socket.display());
            })
            .await;
        }
        let config_dir = cli.config_dir();
        let state_dir = cli.state_dir();
        let socket_path = cli.socket_path();
        ensure_daemon_socket_belongs_to_config(&socket_path, &config_dir)?;
        if cli.check_config {
            return flotilla_daemon::cli::check_config(&config_dir, &state_dir, cli.http_listen.as_deref()).await;
        }
        flotilla_daemon::cli::run(&socket_path, &config_dir, &state_dir, cli.timeout, cli.http_listen.as_deref()).await
    }

    #[cfg(all(test, target_os = "linux"))]
    mod tests {
        use super::*;

        #[test]
        fn daemon_workers_have_room_for_debug_futures() {
            let runtime = daemon_runtime().expect("build daemon runtime");
            let stack_size = runtime.block_on(async {
                tokio::spawn(async {
                    let mut attributes = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
                    // SAFETY: pthread_getattr_np initializes attributes for the current thread, and
                    // pthread_attr_getstack only reads the initialized value. We destroy it below.
                    unsafe {
                        assert_eq!(libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()), 0);
                        let mut attributes = attributes.assume_init();
                        let mut stack_address = std::ptr::null_mut();
                        let mut stack_size = 0;
                        let stack_status = libc::pthread_attr_getstack(&attributes, &mut stack_address, &mut stack_size);
                        let destroy_status = libc::pthread_attr_destroy(&mut attributes);
                        assert_eq!(stack_status, 0);
                        assert_eq!(destroy_status, 0);
                        stack_size
                    }
                })
                .await
                .expect("worker should return its stack size")
            });
            assert!(stack_size >= WORKER_STACK_SIZE, "daemon worker stack is {stack_size} bytes; expected {WORKER_STACK_SIZE}");
        }
    }
}
