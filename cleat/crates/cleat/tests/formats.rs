//! A recording played through both message formats: whoever reads either has
//! the same screens. `CLEAT_TEST_RECORDING` names another asciicast to play;
//! run with `--nocapture` for the sizes.
#![cfg(feature = "ghostty-vt")]

use cleat::vt::{ghostty::GhosttyVtEngine, VtEngine};
use cleat_protocol::{
    codec,
    compact::{self, DaemonCodec},
    image_delivery::RenderBundle,
    message::{ClientMessage, DaemonMessage},
    packet::{ChannelRole, OpenChannel, PacketFrame},
    protocol::AttachmentIdentity,
    provider::{DirtyState, TerminalCursor, TerminalRenderRow, TerminalRenderUpdate},
    render_cache::{PacketRenderCache, Shown},
};

const CHANNEL: u32 = 1;
const FRAME: f64 = 1.0 / 60.0;

/// What a reader has to draw.
#[derive(Default)]
struct Screen(PacketRenderCache);

impl Screen {
    fn show(&mut self, message: DaemonMessage) -> (Vec<TerminalRenderRow>, TerminalCursor) {
        let DaemonMessage::Render { packet, .. } = message else { panic!("not a frame: {message:?}") };
        assert_ne!(packet.update.dirty, DirtyState::Clean);
        self.0.store(RenderBundle { packet, images: Vec::new() });
        let mut update = self.0.since(0).unwrap().packet.update;
        let mut rows = update.ops.remove(0).rows;
        for row in &mut rows {
            // Which rows the engine drew again, and the numbers it gives
            // styles, are its own business.
            row.dirty = false;
            row.cells = row
                .cells
                .iter()
                .cloned()
                .map(|mut cell| {
                    cell.style.style_id = 0;
                    cell
                })
                .collect::<Vec<_>>()
                .into();
        }
        (rows, update.cursor)
    }
}

#[derive(Debug, Default)]
struct Sizes {
    frames: u64,
    terminal: usize,
    packets: usize,
    compact: usize,
}

fn play(name: &str, text: &str) -> Sizes {
    let mut lines =
        text.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
    let terminal = lines.next().unwrap()["term"].clone();
    let size = |name: &str| terminal[name].as_u64().unwrap() as u16;
    let mut engine = GhosttyVtEngine::new(size("cols"), size("rows"));

    let mut cache = PacketRenderCache::default();
    let (mut daemon, mut shown) = (DaemonCodec::default(), Shown::default());
    let (mut speaker, mut hearer) = compact::client();
    let open = OpenChannel {
        channel: CHANNEL,
        session_id: "played".into(),
        role: ChannelRole::Watcher,
        take: false,
        identity: AttachmentIdentity::default(),
        size_vote: false,
    };
    speaker.encode(&ClientMessage::OpenChannel(open)).unwrap();
    let (mut by_packets, mut by_compact) = (Screen::default(), Screen::default());
    let mut sizes = Sizes::default();

    let mut draw = |engine: &mut GhosttyVtEngine, sizes: &mut Sizes| {
        let before = sizes.frames;
        sizes.frames += 1;
        let update = TerminalRenderUpdate { render_generation: sizes.frames, ..engine.render_update(DirtyState::Partial).unwrap() };
        cache.store(RenderBundle::live(update, Vec::new()));

        let packet = cache.since(before).unwrap().packet;
        let mut bytes = Vec::new();
        codec::encode_daemon(&DaemonMessage::Render { channel: CHANNEL, packet }, true, true).unwrap().write(&mut bytes).unwrap();
        sizes.packets += bytes.len();
        let frame = PacketFrame::read_from_buffer(&mut bytes).unwrap().unwrap();
        let packets = by_packets.show(codec::decode(frame).unwrap().unwrap());

        let mut packet = cache.since(0).unwrap().packet;
        shown.bring_to(&mut packet.update);
        let mut bytes = daemon.encode(&DaemonMessage::Render { channel: CHANNEL, packet }).unwrap();
        sizes.compact += bytes.len();
        let compact = by_compact.show(hearer.take(&mut bytes).unwrap().unwrap().unwrap());

        assert!(packets == compact, "frame {} of {name}", sizes.frames);
    };

    let (mut now, mut due, mut waiting) = (0.0, FRAME, false);
    for event in lines {
        now += event[0].as_f64().unwrap();
        if now >= due && waiting && !engine.synchronized_output_active().unwrap() {
            draw(&mut engine, &mut sizes);
            waiting = false;
        }
        if now >= due {
            due = now + FRAME;
        }
        if let ("o", Some(output)) = (event[1].as_str().unwrap(), event[2].as_str()) {
            sizes.terminal += output.len();
            engine.feed(output.as_bytes()).unwrap();
            waiting = true;
        }
    }
    draw(&mut engine, &mut sizes);
    sizes
}

#[test]
fn a_recording_makes_the_same_screens_in_both_formats() {
    let mut recordings = vec![
        ("claude-code", include_str!("../../../recognizers/fixtures/claude-code/crew-120x40.cast").to_owned()),
        ("codex", include_str!("../../../recognizers/fixtures/codex/codex-120x40.cast").to_owned()),
    ];
    if let Some(path) = std::env::var_os("CLEAT_TEST_RECORDING") {
        recordings.push(("CLEAT_TEST_RECORDING", std::fs::read_to_string(path).unwrap()));
    }
    for (name, recording) in recordings {
        let sizes = play(name, &recording);
        println!("{name}: {sizes:?}");
        assert!(sizes.frames > 1);
        assert!(sizes.compact * 4 < sizes.packets, "{name}: {sizes:?}");
    }
}
