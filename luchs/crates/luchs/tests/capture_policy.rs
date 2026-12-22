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

/// Closer together than two draws of an idle page are, however late the machine makes the second.
const WOKEN: f64 = 0.35;

fn time(event: &serde_json::Value) -> f64 {
    event["time"].as_f64().unwrap()
}

fn draws(events: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let draws = events.iter().filter(|v| v["type"] == "draw");
    draws.cloned().collect()
}

/// Whether the page's last two draws in the log at `path` were an idle page's.
fn idle(path: &std::path::Path) -> bool {
    let draws = draws(&events(path));
    draws
        .windows(2)
        .last()
        .is_some_and(|pair| time(&pair[1]) - time(&pair[0]) >= 0.45)
}

/// Does `trigger` to an idle page until the draws after its `event`, `count` of them, each follow
/// the draw before sooner than an idle page's would, and returns those draws. A trigger that wakes
/// nothing never manages it; one that does can miss it on a loaded machine, or by coming late in
/// the idle interval, and is done again.
fn woken(
    log: &std::path::Path,
    event: &str,
    count: usize,
    mut trigger: impl FnMut(),
) -> Vec<serde_json::Value> {
    let began = Instant::now();
    loop {
        wait(|| idle(log));
        let seen = events(log).len();
        trigger();
        let mut drawn = Vec::new();
        wait(|| {
            let log = events(log);
            let Some(at) = log[seen..].iter().position(|v| v["type"] == event) else {
                return false;
            };
            let (before, after) = log.split_at(seen + at);
            drawn = draws(before).split_off(draws(before).len() - 1);
            drawn.extend(draws(after).into_iter().take(count));
            drawn.len() == count + 1
        });
        if drawn
            .windows(2)
            .all(|pair| time(&pair[1]) - time(&pair[0]) < WOKEN)
        {
            return drawn.split_off(1);
        }
        assert!(
            began.elapsed() < HANG,
            "{event} did not wake capture: {drawn:?}"
        );
    }
}

fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !check() {
        assert!(Instant::now() < deadline, "capture policy timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn events(path: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn socketpair_fake_checks_idle_wakes_scale_visibility_and_unchanged_publications() {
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
    else: ack(cmd, 'unsupported')
"#,
    );
    let mut process = Process(
        Command::new(env!("CARGO_BIN_EXE_luchs"))
            .args(["--size=1x1", "--watch", "--stats"])
            .arg("--helper")
            .arg(&script)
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
    let mut saved = std::time::SystemTime::now();
    woken(&log, "reload", 1, || {
        saved += Duration::from_secs(2);
        let page = std::fs::File::options().write(true).open(&page).unwrap();
        page.set_modified(saved).unwrap();
    });
    // A page signal also wakes the same scheduler without a host command, and each discarded
    // capture's ack does, rather than leaving the next to the 500 ms idle interval.
    let captures = woken(&log, "page-change", 3, || {
        std::fs::write(dir.path().join("wake"), "changed").unwrap();
    });
    assert_eq!(captures[0]["retry_discard"], true);
    assert_eq!(captures[1]["retry_discard"], true);
    assert!(captures[2]["retry_discard"].is_null());
    wait(|| idle(&log));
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
    // Showing the page draws it at once, sooner than the loop's 250 ms ceiling would come round to
    // it. Shown again when the machine was too slow to tell.
    let began = Instant::now();
    loop {
        let log_now = events(&log);
        let shown = log_now
            .iter()
            .rposition(|v| v["type"] == "presentation" && v["visible"] == true)
            .unwrap();
        let draw = draws(&log_now[shown..]).into_iter().next().unwrap();
        if time(&draw) - time(&log_now[shown]) < 0.2 {
            break;
        }
        assert!(began.elapsed() < HANG, "showing did not wake capture");
        for visible in [false, true] {
            let seen = events(&log).len();
            hints
                .publish(Presentation {
                    visible,
                    scale: 2.,
                    ..Default::default()
                })
                .unwrap();
            wait(|| {
                let log = events(&log);
                log[seen..]
                    .iter()
                    .position(|v| v["type"] == "presentation" && v["visible"] == visible)
                    .is_some_and(|at| !visible || !draws(&log[seen + at..]).is_empty())
            });
        }
    }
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
    let changed = draws(&events(&log))
        .iter()
        .filter(|draw| draw["published"] == true)
        .count();
    assert!(changed >= 4);
    assert!(
        stderr.contains(&format!("published={changed} ")),
        "{changed} changed: {stderr}"
    );
}
