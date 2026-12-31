//! What an in-app terminal costs, measured through the C interface an app
//! uses: typing round trip, a large output burst, and an idle terminal.
//! Allocations are the process's own (Rust's allocator, not Ghostty's).
//!
//!   inapp_terminal [inprocess|daemon] [samples] [burst MiB] [idle seconds]
//!
//! `daemon` needs CARGO_BIN_EXE_cleat to name a built cleat.
#[cfg(unix)]
mod measure {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        ffi::c_void,
        sync::{
            atomic::{AtomicU64, Ordering::Relaxed},
            Condvar, Mutex,
        },
        time::{Duration, Instant},
    };

    use cleat::host_ffi::*;

    struct Counting;
    static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
    static ALLOCATED: AtomicU64 = AtomicU64::new(0);
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Relaxed);
            ALLOCATED.fetch_add(layout.size() as u64, Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            ALLOCATIONS.fetch_add(1, Relaxed);
            ALLOCATED.fetch_add(size as u64, Relaxed);
            unsafe { System.realloc(ptr, layout, size) }
        }
    }
    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// The caller's side of the wake callback: an app's frame loop.
    struct Frames {
        woken: Mutex<bool>,
        wake: Condvar,
        wakes: AtomicU64,
    }
    static FRAMES: Frames = Frames { woken: Mutex::new(false), wake: Condvar::new(), wakes: AtomicU64::new(0) };
    unsafe extern "C" fn on_wake(_: *mut c_void) {
        FRAMES.wakes.fetch_add(1, Relaxed);
        *FRAMES.woken.lock().unwrap() = true;
        FRAMES.wake.notify_one();
    }
    fn wait_wake(limit: Duration) {
        let woken = FRAMES.woken.lock().unwrap();
        let (mut woken, _) = FRAMES.wake.wait_timeout_while(woken, limit, |woken| !*woken).unwrap();
        *woken = false;
    }

    struct Usage {
        cpu: Duration,
        switches: i64,
        allocations: u64,
        allocated: u64,
        wakes: u64,
        at: Instant,
    }
    fn usage() -> Usage {
        let mut raw: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut raw) };
        let time = |t: libc::timeval| Duration::from_micros(t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64);
        Usage {
            cpu: time(raw.ru_utime) + time(raw.ru_stime),
            switches: raw.ru_nvcsw as i64,
            allocations: ALLOCATIONS.load(Relaxed),
            allocated: ALLOCATED.load(Relaxed),
            wakes: FRAMES.wakes.load(Relaxed),
            at: Instant::now(),
        }
    }
    fn report(what: &str, before: &Usage, per: f64) {
        let after = usage();
        println!(
            "{what}: wall_ms={:.1} cpu_ms={:.1} voluntary_switches={} wakes={} allocations={} allocated_kib={} per_unit_allocations={:.1} per_unit_cpu_us={:.1}",
            (after.at - before.at).as_secs_f64() * 1e3,
            (after.cpu - before.cpu).as_secs_f64() * 1e3,
            after.switches - before.switches,
            after.wakes - before.wakes,
            after.allocations - before.allocations,
            (after.allocated - before.allocated) / 1024,
            (after.allocations - before.allocations) as f64 / per,
            (after.cpu - before.cpu).as_secs_f64() * 1e6 / per,
        );
    }

    struct Terminal {
        provider: *mut CleatProvider,
        session: *mut CleatSession,
        updates: u64,
    }
    impl Terminal {
        /// Take a frame as Wheelhouse does. True if it holds `text`'s cells in
        /// a row; an empty `text` matches any frame.
        fn frame(&mut self, text: &str) -> bool {
            unsafe {
                if matches!(cleat_session_poll(self.session), CleatDirtyState::Clean) {
                    return false;
                }
                let mut update = CleatRenderUpdate::default();
                if !cleat_session_render_update(self.session, &mut update) {
                    return false;
                }
                self.updates += 1;
                let mut found = text.is_empty();
                if !found && update.op_count > 0 {
                    for op in std::slice::from_raw_parts(update.ops, update.op_count) {
                        if op.cell_count < text.len() {
                            continue;
                        }
                        let cells = std::slice::from_raw_parts(op.cells, op.cell_count);
                        let holds = |cell: &CleatRenderCell, byte: u8| cell.grapheme_count == 1 && *cell.graphemes == u32::from(byte);
                        found |= cells.windows(text.len()).any(|run| run.iter().zip(text.bytes()).all(|(cell, byte)| holds(cell, byte)));
                    }
                }
                cleat_session_mark_observed(self.session, update.render_generation);
                cleat_session_release_render_update(self.session, &mut update);
                found
            }
        }
        fn until(&mut self, text: &str) {
            let end = Instant::now() + Duration::from_secs(120);
            while !self.frame(text) {
                assert!(Instant::now() < end, "never showed {text:?}");
                wait_wake(Duration::from_millis(500));
            }
        }
        fn write(&self, bytes: &[u8]) {
            assert!(unsafe { cleat_session_write_bytes(self.session, bytes.as_ptr(), bytes.len()) });
        }
        fn settle(&mut self) {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(25));
                self.frame("");
            }
        }
    }

    pub fn main() {
        let mut args = std::env::args().skip(1);
        let daemon = args.next().is_some_and(|mode| mode == "daemon");
        let mut number = |default: usize| args.next().map_or(default, |value| value.parse().unwrap());
        let (samples, burst_mib, idle) = (number(2000), number(64), number(20));
        let temp = tempfile::Builder::new().prefix("cleat-inapp-").tempdir_in("/tmp").unwrap();
        let root = temp.path().to_str().unwrap();
        let mut child = daemon.then(|| {
            std::process::Command::new(std::env::var("CARGO_BIN_EXE_cleat").expect("CARGO_BIN_EXE_cleat"))
                .args(["--runtime-root", root, "--server", "default", "serve"])
                .spawn()
                .unwrap()
        });
        while daemon && !temp.path().join("default/socket").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let line = "The quick brown fox jumps over the lazy dog 0123456789 \x1b[31mred\x1b[0m \x1b[1;44mbold on blue\x1b[0m\n";
        let burst = temp.path().join("burst");
        std::fs::write(&burst, line.repeat(burst_mib * 1024 * 1024 / line.len())).unwrap();
        // Typed bytes echo until ESC; then the burst; then nothing.
        let script = format!(
            "stty raw -echo; printf READY; dd bs=1 count={} 2>/dev/null; stty cooked; printf TYPED; read go; cat {}; printf BURSTDONE; sleep 600",
            samples + 200,
            burst.display()
        );
        let command = format!("sh -c '{script}'");
        let mut terminal = unsafe {
            let provider = cleat_provider_open(&CleatProviderDesc {
                abi_version: CLEAT_PROVIDER_ABI_VERSION,
                requested_features: cleat_protocol::provider::ProviderFeatures::RENDER_UPDATES.bits(),
                backend: if daemon { CLEAT_PROVIDER_BACKEND_DAEMON } else { CLEAT_PROVIDER_BACKEND_IN_PROCESS },
                runtime_root: root.as_ptr(),
                runtime_root_len: root.len(),
                ..Default::default()
            });
            assert!(!provider.is_null());
            cleat_provider_set_wake_callback(provider, Some(on_wake), std::ptr::null_mut());
            let session = cleat_session_create(
                provider,
                &CleatSessionDesc {
                    cols: 120,
                    rows: 40,
                    cell_width_px: 8.0,
                    cell_height_px: 16.0,
                    vt_engine: CLEAT_PROVIDER_VT_GHOSTTY,
                    command: command.as_ptr(),
                    command_len: command.len(),
                    ..Default::default()
                },
            );
            assert!(!session.is_null());
            Terminal { provider, session, updates: 0 }
        };
        terminal.until("READY");
        while unsafe { cleat_session_role(terminal.session) } != CLEAT_ROLE_CONTROLLER {
            wait_wake(Duration::from_millis(10));
        }

        // Every key redraws one cell in place with a byte the last frame lacked.
        let mut times = Vec::with_capacity(samples);
        let mut before = usage();
        for n in 0..samples + 200 {
            if n == 200 {
                before = usage();
            }
            let key = [b'0' + (n % 10) as u8];
            let start = Instant::now();
            terminal.write(&key);
            while !terminal.frame(std::str::from_utf8(&key).unwrap()) {
                assert!(start.elapsed() < Duration::from_secs(5), "key {n} never showed");
                wait_wake(Duration::from_millis(100));
            }
            if n >= 200 {
                times.push(start.elapsed());
            }
        }
        report("typing", &before, samples as f64);
        times.sort_unstable();
        let at = |per_mille: usize| times[(times.len() * per_mille / 1000).min(times.len() - 1)].as_micros();
        println!("typing round trip: n={samples} p50_us={} p95_us={} p99_us={} max_us={}", at(500), at(950), at(990), at(1000));

        terminal.until("TYPED");
        terminal.settle();
        let updates = terminal.updates;
        let before = usage();
        terminal.write(b"\n");
        terminal.until("BURSTDONE");
        report("burst", &before, burst_mib as f64);
        let seconds = before.at.elapsed().as_secs_f64();
        println!("burst: mib={burst_mib} mib_per_s={:.1} frames={}", burst_mib as f64 / seconds, terminal.updates - updates);

        terminal.settle();
        let before = usage();
        std::thread::sleep(Duration::from_secs(idle as u64));
        report("idle", &before, idle as f64);

        unsafe {
            cleat_session_destroy(terminal.session);
            cleat_provider_close(terminal.provider);
        }
        if let Some(child) = &mut child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn main() {
    measure::main();
}

#[cfg(not(unix))]
fn main() {
    eprintln!("This measurement needs a Unix shell.");
}
