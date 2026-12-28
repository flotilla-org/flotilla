// Temporary source adapter. Compile Orbit's actual transport and selector,
// without linking a second, incompatible copy of prism-world.
#[allow(dead_code)]
#[path = "orbit/tools/prism/games/nightbloom/src/motion.rs"]
mod motion;

use motion::journal::Feed;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, deck, options @ ..] = args.as_slice() else {
        return Err("JOURNAL a|b [probe|smoke|film OUTPUT|replay OFFSET OUTPUT]".into());
    };
    let lane = match deck.as_str() {
        "a" => 0,
        "b" => 1,
        _ => return Err("pick deck a or b".into()),
    };
    if let [action, offset, output] = options {
        if action == "replay" {
            return replay(path, lane, offset.parse()?, output);
        }
    }
    let feed = Feed::follow(path, lane)?;
    if let [action, output] = options {
        if action == "film" {
            return film(&feed, output);
        }
    }
    if options == ["probe"] {
        let start = Instant::now();
        let mut valid = 0;
        let mut max = [0f32; 4];
        while start.elapsed() < Duration::from_secs(5) {
            let m = feed.read();
            valid += usize::from(m.rate > 0.);
            for (peak, value) in max.iter_mut().zip([m.rate, m.pulse, m.phrase, m.entry]) {
                *peak = peak.max(value);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        eprintln!(
            "deck {deck}: {valid} samples with grid · peak rate, pulse, phrase, entry {max:?}"
        );
        return Ok(());
    }
    if !options.is_empty() && options != ["smoke"] {
        return Err("expected probe, smoke, film OUTPUT or replay OFFSET OUTPUT".into());
    }
    moth::follow(lane, options == ["smoke"], move || observation(&feed))
}

fn observation(feed: &Feed) -> moth::Music {
    map(feed.read())
}
fn map(m: motion::Music) -> moth::Music {
    moth::Music {
        rate: m.rate,
        pulse: m.pulse,
        phrase: m.phrase,
        entry: m.entry,
    }
}

// Keep the encoder and readback off the observation clock. Only four anonymous
// values per sample survive until the end of the export, entirely in memory.
fn film(feed: &Feed, path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut events = Vec::with_capacity(480);
    let start = Instant::now();
    for i in 0..480 {
        std::thread::sleep(
            (start + Duration::from_secs_f64(i as f64 / 60.))
                .saturating_duration_since(Instant::now()),
        );
        events.push(observation(feed));
    }
    render(&events, path)
}
fn render(events: &[moth::Music], path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let valid = events.iter().filter(|m| m.rate > 0.).count();
    let beats = events
        .windows(2)
        .filter(|w| w[1].pulse - w[0].pulse > 0.45)
        .count();
    eprintln!("{valid}/480 moving grid samples, {beats} pulse rises");
    if valid == 0 {
        return Err("no active beat grid during observation".into());
    }
    let adapter =
        pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut viewer = moth::PlayerView::new(&d, prism_capture::FORMAT);
    let capture = prism_capture::Capture::new(&d, 960, 600);
    let mut pixels = Vec::new();
    capture.movie(path, 30, "17", None, |sink| {
        for pair in events.chunks_exact(2) {
            for &m in pair {
                viewer.advance(Duration::from_secs_f64(1. / 60.), m);
            }
            viewer.draw(&d, &q, &capture.view(), [960, 600]);
            capture.collect(&d, &q, &mut pixels)?;
            sink.write_all(&pixels)?;
        }
        Ok(())
    })
}

// Replay a bounded interval on the producer's session clock. The offset
// must be a row boundary (e.g. the previous size of this active file).
fn replay(
    path: &str,
    lane: usize,
    offset: u64,
    output: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use orbit_events::selection::{Event, Selector, Subscription};
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut selector = Selector::default();
    let mut reader = selector.subscribe(
        Subscription {
            latest_decks: true,
            ..Default::default()
        },
        8,
    );
    let mut clock = motion::journal::Transport::default();
    let mut events = Vec::with_capacity(480);
    let mut start = None;
    for line in BufReader::new(f.take(4 * 1024 * 1024)).lines() {
        selector.publish(serde_json::from_str(&line?)?, &mut [&mut reader]);
        while let Some(item) = reader.pop() {
            let origin = *start.get_or_insert(item.session_us);
            while events.len() < 480 {
                let t = origin + events.len() as u64 * 1_000_000 / 60;
                if t >= item.session_us {
                    break;
                }
                events.push(map(clock.at(t)));
            }
            if events.len() == 480 {
                return render(&events, output);
            }
            match item.event {
                Event::Decks { decks } => clock.observe(item.session_us, decks[lane]),
                Event::Gap { .. } => clock = Default::default(),
                _ => {}
            }
        }
    }
    Err("need eight seconds of complete deck observations".into())
}
