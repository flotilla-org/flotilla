//! Records what a daemon sends to show a session, for a page to play without
//! one (`cleat/web/recordings`). It watches until the session ends or it is
//! killed:
//!
//!     record_view <cleat> <session> <file> <pace>
//!
//! `pace` is the least time between frames, in milliseconds. The file holds a
//! chunk for each packet frame: when it came in milliseconds, its length, both
//! as little-endian u32, and its bytes.
use std::{
    env,
    error::Error,
    fs::File,
    io::{Read, Write},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use cleat_client::{
    client::{Action, Client, Retry},
    handshake::{HandshakeError, REMOTE_OUTPUT_CONTEXT},
    wire::{Received, Wire},
};
use cleat_protocol::{
    codec,
    message::DaemonMessage,
    packet::{ChannelRole, PacketFrame, PacketSubscribeRequest},
    protocol::AttachmentIdentity,
    provider::{DirtyState, TerminalResizeEvent},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [cleat, session, file, pace] = &args[..] else { return Err("usage: record_view <cleat> <session> <file> <pace>".into()) };
    let pace = Duration::from_millis(pace.parse()?);
    let mut proxy = Command::new(cleat).arg("proxy").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let (mut to, mut from) = (proxy.stdin.take().expect("piped"), proxy.stdout.take().expect("piped"));
    let mut out = File::create(file)?;

    let subscribe = PacketSubscribeRequest::default();
    let (mut wire, hello) = Wire::open(&subscribe, REMOTE_OUTPUT_CONTEXT);
    to.write_all(&hello)?;
    let mut client = Client::new(Retry::UntilFailure);
    // A watcher's size does not matter: the session keeps its own.
    let size = TerminalResizeEvent { cols: 80, rows: 24, cell_width_px: 8.0, cell_height_px: 17.0 };
    let channel = client.attach(session.clone(), AttachmentIdentity::default(), Some((size, ChannelRole::Watcher)))?;

    let mut buffer = vec![0; 1 << 16];
    let mut opened = false;
    let mut frames = Vec::new();
    let mut started = None;
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let mut messages = Vec::new();
        if opened {
            frames.extend_from_slice(&buffer[..read]);
        } else {
            for received in wire.receive(&buffer[..read]).map_err(HandshakeError::into_reason)? {
                match received {
                    Received::Connected(connected) => {
                        client.connected(Duration::ZERO, connected);
                        opened = true;
                    }
                    Received::Message(message) => messages.push(message),
                    Received::InvalidImage(invalid) => return Err(invalid.reason.into()),
                }
            }
        }
        while let Some(frame) = PacketFrame::read_from_buffer(&mut frames)? {
            let Some(message) = codec::decode(frame.clone()).map_err(|invalid| invalid.reason)? else { continue };
            if matches!(message, DaemonMessage::Image { .. } | DaemonMessage::Render { .. } | DaemonMessage::ViewRender { .. }) {
                let at = started.get_or_insert_with(Instant::now).elapsed();
                let mut chunk = Vec::new();
                chunk.extend_from_slice(&u32::try_from(at.as_millis())?.to_le_bytes());
                chunk.extend_from_slice(&u32::try_from(frame.encoded_len())?.to_le_bytes());
                frame.write(&mut chunk)?;
                // At once, so that a kill leaves whole chunks.
                out.write_all(&chunk)?;
            }
            messages.push(message);
        }
        for message in messages {
            client.received(message);
        }
        if client.dirty(channel, 0) != DirtyState::Clean {
            sleep(pace);
            // Taking it asks for the next.
            client.take_frame(channel, 0);
        }
        while let Some(action) = client.next_action() {
            match action {
                Action::Send(message) => to.write_all(&wire.encode(&message)?)?,
                // The recording holds the image itself, not where it is on this machine.
                Action::OpenImage { channel, file } => client.image_opened(channel, &file, None),
                Action::Connect | Action::Disconnect => {}
            }
        }
        if client.closed_reason(channel, 0).is_some() {
            break;
        }
    }
    proxy.kill()?;
    proxy.wait()?;
    Ok(())
}
