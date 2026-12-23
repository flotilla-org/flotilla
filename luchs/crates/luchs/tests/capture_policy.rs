mod common;

use common::{Want, connect_tracks};
use jackstay::{
    acquisition::{arena::AcquireOutcome, socket::CpuSetupClient},
    affordances::Presentation,
    input::Mode,
};
use luchs::capture::{CapturePolicy, IDLE_AFTER, IDLE_INTERVAL};
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn capture_work_does_not_add_another_interval() {
    let start = Instant::now();
    let mut policy = CapturePolicy::new(30, start);
    policy.started(start);
    policy.completed(true, start + Duration::from_millis(20));
    assert!(
        policy.due(start + Duration::from_millis(34)),
        "20 ms of capture work must fit inside the 33.3 ms period"
    );
}

#[test]
fn activity_coalesces_without_bypassing_the_frame_limit() {
    let start = Instant::now();
    let mut policy = CapturePolicy::new(30, start);
    policy.started(start);
    for ms in [5, 10, 20] {
        policy.wake(start + Duration::from_millis(ms));
        assert!(!policy.due(start + Duration::from_millis(ms)));
    }
    policy.completed(true, start + Duration::from_millis(25));
    assert!(policy.due(start + Duration::from_millis(34)));
}

#[test]
fn small_timer_delays_do_not_accumulate_into_a_lower_frame_rate() {
    let start = Instant::now();
    let mut policy = CapturePolicy::new(30, start);
    policy.started(start);
    policy.completed(true, start + Duration::from_millis(20));
    // A slightly late wake must retain the cadence's phase.
    policy.started(start + Duration::from_millis(36));
    policy.completed(true, start + Duration::from_millis(56));
    assert!(policy.due(start + Duration::from_millis(67)));
}

#[test]
fn overrun_starts_one_fresh_capture_without_a_catch_up_burst() {
    let start = Instant::now();
    let mut policy = CapturePolicy::new(30, start);
    policy.started(start);
    let finished = start + Duration::from_millis(90);
    policy.completed(true, finished);
    assert!(policy.due(finished));
    policy.started(finished);
    policy.completed(true, finished + Duration::from_millis(1));
    assert!(!policy.due(finished + Duration::from_millis(2)));
    assert!(policy.due(finished + Duration::from_millis(34)));
}

#[test]
fn exact_idle_threshold_and_command_wake() {
    let now = Instant::now();
    let mut policy = CapturePolicy::new(30, now);
    policy.completed(false, now + IDLE_AFTER);
    assert!(!policy.due(now + IDLE_AFTER + IDLE_INTERVAL - Duration::from_nanos(1)));
    assert_eq!(policy.wait(now + IDLE_AFTER), IDLE_INTERVAL);
    assert!(policy.due(now + IDLE_AFTER + IDLE_INTERVAL));
    policy.wake(now + IDLE_AFTER);
    assert!(policy.due(now + IDLE_AFTER));
    policy.presentation(false, 2., now);
    assert!(!policy.due(now + Duration::from_secs(10)));
    policy.presentation(true, 2., now);
    assert!(policy.due(now));
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Only ends a test that hangs.
const HANG: Duration = Duration::from_secs(60);

/// An interval that never passes in a test.
const NEVER: &str = "86400000";

/// Does `trigger` once capture has gone quiet, and returns the first `count` draws after its
/// `event`. They come only if the event wakes capture: the page's next idle draw never does.
fn woken(
    log: &std::path::Path,
    event: impl Fn(&serde_json::Value) -> bool,
    count: usize,
    trigger: impl FnOnce(),
) -> Vec<serde_json::Value> {
    let mut last = (events(log).len(), Instant::now());
    wait(|| {
        let len = events(log).len();
        if len != last.0 {
            last = (len, Instant::now());
        }
        len > 0 && last.1.elapsed() >= Duration::from_millis(500)
    });
    trigger();
    let mut drawn = Vec::new();
    wait(|| {
        let events = events(log).split_off(last.0);
        let after = events.into_iter().skip_while(|v| !event(v));
        drawn = after.filter(|v| v["type"] == "draw").take(count).collect();
        drawn.len() == count
    });
    drawn
}

fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !check() {
        assert!(Instant::now() < deadline, "capture policy timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn events(path: &std::path::Path) -> Vec<serde_json::Value> {
    // The helper may be part way through a line.
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// luchs over a scripted renderer that logs the commands it gets.
struct Fixture {
    process: Process,
    path: String,
    dir: tempfile::TempDir,
    log: std::path::PathBuf,
    page: std::path::PathBuf,
}

fn start(options: &[&str]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("commands");
    let page = dir.path().join("page.html");
    std::fs::write(&page, "fixture").unwrap();
    let script = common::helper_script(
        dir.path(),
        r#"
scale, visible, fresh, revision, retries = 1, True, True, 1, 0
while True:
    if os.path.exists(os.environ['CAPTURE_WAKE']):
        os.unlink(os.environ['CAPTURE_WAKE'])
        with open(os.environ['CAPTURE_LOG'], 'a') as log:
            log.write(json.dumps({'type':'page-change','time':time.monotonic()}) + '\n')
        control(3, {'capture_changed':True})
        revision += 1
        fresh = True
        retries = 2
    if not readable(.01): continue
    try: cmd = raw_command()
    except EOFError: break
    if cmd['type'] == 'draw' and retries: cmd['retry_discard'] = True
    if cmd['type'] == 'draw': cmd['published'] = fresh and not retries
    with open(os.environ['CAPTURE_LOG'], 'a') as log:
        log.write(json.dumps({'type':cmd['type'], 'time':time.monotonic(), **cmd}) + '\n')
    if cmd['type'] == 'draw':
        if retries:
            retries -= 1
            # Match Swift's discarded-snapshot ack: no report and no pixels.
            # Ack alone must reschedule; the earlier page wake was at idle.
            ack(cmd)
            continue
        assert visible
        size = round(scale)
        pixels = bytes([revision, 0, 0, 255]) * size * size
        ack(cmd, capture={'published':fresh,'snapshot_ns':1000,'publish_ns':100 if fresh else 0}, pixels=pixels)
        fresh = False
    elif cmd['type'] == 'resize':
        scale, fresh = cmd['scale'], True
        ack(cmd)
    elif cmd['type'] == 'presentation':
        scale, visible, fresh = cmd['scale'], cmd['visible'], True
        ack(cmd)
    elif cmd['type'] == 'reload':
        revision += 1
        fresh = True
        ack(cmd)
    elif cmd['type'] == 'ping':
        ack(cmd)
        control(3, {'capture_changed': True})
    elif cmd['type'] == 'cleanup': ack(cmd)
    else: ack(cmd, 'unsupported')
"#,
    );
    let mut process = Process(
        Command::new(env!("CARGO_BIN_EXE_luchs"))
            .args(["--size=1x1", "--watch", "--stats"])
            .arg("--helper")
            .arg(&script)
            .args(options)
            .arg(&page)
            .env("CAPTURE_LOG", &log)
            .env("CAPTURE_WAKE", dir.path().join("wake"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut path = String::new();
    BufReader::new(process.0.stdout.take().unwrap())
        .read_line(&mut path)
        .unwrap();
    Fixture {
        process,
        path,
        dir,
        log,
        page,
    }
}

// Every kind of event reaches an idle page at once. The intervals that would come round to a
// draw anyway never pass here, so each draw is its event's.
#[test]
fn a_saved_page_wakes_idle_capture() {
    let source = start(&["--idle-interval", NEVER]);
    woken(
        &source.log,
        |v| v["type"] == "reload",
        1,
        || {
            let page = std::fs::File::options()
                .write(true)
                .open(&source.page)
                .unwrap();
            page.set_modified(std::time::SystemTime::now() + Duration::from_secs(2))
                .unwrap();
        },
    );
}

#[test]
fn page_activity_acks_and_showing_wake_idle_capture() {
    let source = start(&["--idle-interval", NEVER, "--poll-interval", NEVER]);
    // A page signal wakes the scheduler without a host command, and each discarded capture's ack
    // does, rather than leaving the next to the idle interval.
    let captures = woken(
        &source.log,
        |v| v["type"] == "page-change",
        3,
        || std::fs::write(source.dir.path().join("wake"), "changed").unwrap(),
    );
    assert_eq!(captures[0]["retry_discard"], true);
    assert_eq!(captures[1]["retry_discard"], true);
    assert!(captures[2]["retry_discard"].is_null());
    let connected = connect_tracks(
        common::connect(source.path.trim()),
        Want::No,
        Mode::Cooperative,
        Want::Required,
    );
    let hints = connected.affordances.unwrap();
    let show = |visible| {
        let hint = Presentation {
            visible,
            scale: 1.,
            ..Default::default()
        };
        hints.publish(hint).unwrap();
    };
    let shown = |visible| {
        move |v: &serde_json::Value| v["type"] == "presentation" && v["visible"] == visible
    };
    show(false);
    wait(|| events(&source.log).iter().any(shown(false)));
    woken(&source.log, shown(true), 1, || show(true));
}

#[test]
fn socketpair_fake_checks_idle_cadence_scale_visibility_and_unchanged_publications() {
    let source = start(&[]);
    let (mut process, path, log) = (source.process, source.path, source.log);
    let connected = connect_tracks(
        common::connect(path.trim()),
        Want::Optional,
        Mode::Cooperative,
        Want::Required,
    );
    let hints = connected.affordances.unwrap();
    let input = connected.input.unwrap();
    let mut setup = unsafe { CpuSetupClient::from_stream(connected.media) };
    let mut consumer = setup.attach(1).unwrap();
    let mut sequence = 0;
    wait(|| {
        if let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() {
            sequence = frame.descriptor().sequence;
            true
        } else {
            false
        }
    });
    wait(|| {
        let captures: Vec<_> = events(&log)
            .into_iter()
            .filter(|v| v["type"] == "draw")
            .collect();
        captures
            .windows(2)
            .filter(|pair| {
                pair[1]["time"].as_f64().unwrap() - pair[0]["time"].as_f64().unwrap() >= 0.45
            })
            .count()
            >= 2
    });
    if let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() {
        assert_eq!(
            frame.descriptor().sequence,
            sequence,
            "unchanged frames were republished"
        );
    }
    // This traverses the toolkit's real affordance callback, not a helper-only command.
    hints
        .publish(Presentation {
            visible: false,
            scale: 1e9,
            ..Default::default()
        })
        .unwrap();
    wait(|| {
        events(&log)
            .iter()
            .any(|v| v["type"] == "presentation" && v["visible"] == false)
    });
    let hint = events(&log)
        .into_iter()
        .find(|v| v["type"] == "presentation" && v["visible"] == false)
        .unwrap();
    assert_eq!(
        hint["scale"], 1.,
        "invalid scale must preserve previous scale while hiding"
    );
    // The helper logs commands in the order they are sent, so every one before the hiding is here.
    let count = events(&log).len();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(events(&log).len(), count, "hidden page kept snapshotting");
    hints
        .publish(Presentation {
            visible: true,
            scale: 2.,
            ..Default::default()
        })
        .unwrap();
    wait(|| {
        matches!(
            consumer.acquire_latest(0).unwrap(),
            AcquireOutcome::Reconfiguration
        )
    });
    setup.install_configuration(&mut consumer).unwrap();
    wait(
        || matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Frame(f) if f.descriptor().width == 2 && f.descriptor().height == 2),
    );
    assert_eq!(input.welcome().config.geometry.width, 1.);
    assert_eq!(input.welcome().config.geometry.height, 1.);
    // Release media before shutdown, but keep presentation attached: its closure
    // restores scale=1 and may publish another frame before SIGTERM arrives.
    drop((consumer, setup, input));
    common::stop(&mut process.0);
    wait(|| process.0.try_wait().unwrap().is_some());
    drop(hints);
    // Only an orderly stop reports statistics (Windows terminates, see common::stop).
    if cfg!(windows) {
        return;
    }
    let mut stderr = String::new();
    process
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(stderr.contains("stats snapshots="), "{stderr}");
    let changed = events(&log)
        .iter()
        .filter(|v| v["type"] == "draw" && v["published"] == true)
        .count();
    assert!(
        changed >= 2,
        "the first frame and the one shown at a new scale"
    );
    assert!(
        stderr.contains(&format!("published={changed} ")),
        "{changed} changed: {stderr}"
    );
}
