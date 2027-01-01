//! What a client says and hears over a connection, in the format its daemon
//! answered with. This is the one place on a client's side that knows there are
//! two: everything else has messages.

#[cfg(feature = "packets")]
use cleat_protocol::{codec, packet::PacketFrame};
use cleat_protocol::{
    compact::{self, ClientHearer, ClientSpeaker},
    message::{ClientMessage, DaemonMessage, InvalidImage},
};

#[cfg(feature = "packets")]
pub use self::packets::{PacketHearer, PacketSpeaker};

#[derive(Debug)]
pub enum Speaker {
    #[cfg(feature = "packets")]
    Packets(PacketSpeaker),
    Compact(ClientSpeaker),
}

#[derive(Debug)]
pub enum Hearer {
    #[cfg(feature = "packets")]
    Packets(PacketHearer),
    Compact(ClientHearer),
}

#[derive(Debug)]
pub enum Heard {
    Message(Box<DaemonMessage>),
    InvalidImage(InvalidImage),
    /// Something that this client does not know, and a newer daemon may say.
    Unknown,
}

/// Packets, to a daemon that has views or not.
#[cfg(feature = "packets")]
pub fn packets(views: bool) -> (Speaker, Hearer) {
    let (speaker, hearer) = packets::packets(views);
    (Speaker::Packets(speaker), Hearer::Packets(hearer))
}

pub fn compact() -> (Speaker, Hearer) {
    let (speaker, hearer) = compact::client();
    (Speaker::Compact(speaker), Hearer::Compact(hearer))
}

impl Speaker {
    /// The bytes that say `message`; none for what the daemon cannot be told.
    pub fn encode(&mut self, message: &ClientMessage) -> Result<Vec<u8>, String> {
        match self {
            #[cfg(feature = "packets")]
            Self::Packets(speaker) => speaker.encode(message),
            Self::Compact(speaker) => speaker.encode(message).map_err(|err| format!("encode a message: {err}")),
        }
    }
}

impl Hearer {
    /// Take the next message out of `buffer`, if it is whole. After an error
    /// nothing more can be read.
    pub fn take(&mut self, buffer: &mut Vec<u8>) -> Result<Option<Heard>, String> {
        match self {
            #[cfg(feature = "packets")]
            Self::Packets(hearer) => {
                let Some(frame) = PacketFrame::read_from_buffer(buffer).map_err(|err| err.to_string())? else { return Ok(None) };
                Ok(Some(match codec::decode(frame) {
                    Ok(Some(message)) => Heard::Message(Box::new(hearer.understand(message))),
                    Ok(None) => Heard::Unknown,
                    Err(invalid) => Heard::InvalidImage(invalid),
                }))
            }
            Self::Compact(hearer) => {
                Ok(hearer.take(buffer)?.map(|message| message.map_or(Heard::Unknown, |message| Heard::Message(Box::new(message)))))
            }
        }
    }
}

/// Shim `cleat-packets`. A daemon of packets knows of no controller without a vote on the size. One
/// whose size it was never told has none, though, so here such a view never
/// says its size.
#[cfg(feature = "packets")]
mod packets {
    use std::{
        collections::{HashMap, HashSet},
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    use cleat_protocol::{
        codec,
        message::{ClientMessage, DaemonMessage},
        packet::{ChannelRole, OpenView, SizeVote, DEFAULT_VIEW},
        provider::{TerminalInputEvent, ViewportCommand},
    };

    /// A view, by its channel and its number.
    type ViewKey = (u32, u32);

    #[derive(Debug, Default)]
    struct Votes {
        /// The views without one, with their cells' size in pixels.
        withheld: HashMap<ViewKey, (f32, f32)>,
        /// The views whose size the daemon was told.
        told: HashSet<ViewKey>,
    }

    fn lock(votes: &Mutex<Votes>) -> MutexGuard<'_, Votes> {
        votes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[derive(Debug)]
    pub struct PacketSpeaker {
        views: bool,
        votes: Arc<Mutex<Votes>>,
    }

    #[derive(Debug)]
    pub struct PacketHearer {
        votes: Arc<Mutex<Votes>>,
    }

    pub(super) fn packets(views: bool) -> (PacketSpeaker, PacketHearer) {
        let votes = Arc::<Mutex<Votes>>::default();
        (PacketSpeaker { views, votes: Arc::clone(&votes) }, PacketHearer { votes })
    }

    impl Votes {
        fn opened(&mut self, view: ViewKey, size_vote: bool) {
            self.told.remove(&view);
            self.withheld.remove(&view);
            if !size_vote {
                self.withheld.insert(view, (1.0, 1.0));
            }
        }
    }

    impl PacketSpeaker {
        /// The messages that say what `message` does to such a daemon.
        pub fn translate(&mut self, message: &ClientMessage) -> Vec<ClientMessage> {
            let mut votes = lock(&self.votes);
            match message {
                ClientMessage::History { .. } | ClientMessage::ViewportAt { .. } | ClientMessage::Alive => return Vec::new(),
                ClientMessage::OpenChannel(open) => votes.opened((open.channel, DEFAULT_VIEW), open.size_vote),
                ClientMessage::OpenView { channel, open } => votes.opened((*channel, open.view), open.size_vote),
                ClientMessage::CloseChannel(close) => {
                    votes.withheld.retain(|(channel, _), _| *channel != close.channel);
                    votes.told.retain(|(channel, _)| *channel != close.channel);
                }
                ClientMessage::CloseView { channel, view } => votes.opened((*channel, *view), true),
                ClientMessage::Role { channel, view, request } => {
                    let key = (*channel, *view);
                    if request.size_vote {
                        votes.withheld.remove(&key);
                    } else if request.role == ChannelRole::Controller && !votes.withheld.contains_key(&key) {
                        votes.withheld.insert(key, (1.0, 1.0));
                        // A size once told is forgotten only with its view.
                        if votes.told.remove(&key) && self.views {
                            let (channel, view) = key;
                            let open = OpenView { view, role: request.role, take: request.take, size_vote: false };
                            return vec![
                                ClientMessage::CloseView { channel, view },
                                ClientMessage::OpenView { channel, open },
                                ClientMessage::Viewport { channel, view, command: ViewportCommand::Bottom },
                            ];
                        }
                    }
                }
                ClientMessage::Resize { channel, view, .. } => {
                    if votes.withheld.contains_key(&(*channel, *view)) {
                        return Vec::new();
                    }
                    votes.told.insert((*channel, *view));
                }
                ClientMessage::Input { channel, view, event } => {
                    let key = (*channel, *view);
                    match (votes.withheld.get_mut(&key), event) {
                        (Some(cell), TerminalInputEvent::Resize(size)) => {
                            if size.cell_width_px > 0.0 && size.cell_height_px > 0.0 {
                                *cell = (size.cell_width_px, size.cell_height_px);
                            }
                            return Vec::new();
                        }
                        // The daemon takes the cells of a view that did not say
                        // for one pixel large.
                        (Some((width, height)), TerminalInputEvent::Mouse(event)) => {
                            let mut event = event.clone();
                            event.x_px /= *width;
                            event.y_px /= *height;
                            let (channel, view) = key;
                            return vec![ClientMessage::Input { channel, view, event: TerminalInputEvent::Mouse(event) }];
                        }
                        (None, TerminalInputEvent::Resize(_)) => drop(votes.told.insert(key)),
                        _ => {}
                    }
                }
                _ => {}
            }
            vec![message.clone()]
        }

        pub(super) fn encode(&mut self, message: &ClientMessage) -> Result<Vec<u8>, String> {
            let mut bytes = Vec::new();
            for message in self.translate(message) {
                codec::encode(&message, self.views)
                    .and_then(|frame| frame.write(&mut bytes))
                    .map_err(|err| format!("encode packet frame: {err}"))?;
            }
            Ok(bytes)
        }
    }

    impl PacketHearer {
        pub fn understand(&self, mut message: DaemonMessage) -> DaemonMessage {
            if let DaemonMessage::Role { channel, view, state } = &mut message {
                if state.role == ChannelRole::Controller && lock(&self.votes).withheld.contains_key(&(*channel, *view)) {
                    state.size_vote = SizeVote::None;
                }
            }
            message
        }
    }
}

#[cfg(all(test, feature = "packets"))]
mod tests {
    use cleat_protocol::{
        packet::{ChannelRole, OpenView, Resize, RoleRequest},
        provider::{TerminalInputEvent, TerminalResizeEvent},
    };

    use super::*;

    fn size(view: u32) -> ClientMessage {
        let event = TerminalInputEvent::Resize(TerminalResizeEvent { cols: 9, rows: 4, cell_width_px: 8.0, cell_height_px: 16.0 });
        ClientMessage::Input { channel: 3, view, event }
    }

    fn drive(size_vote: bool) -> ClientMessage {
        ClientMessage::Role { channel: 3, view: 2, request: RoleRequest { role: ChannelRole::Controller, take: false, size_vote } }
    }

    fn open(size_vote: bool) -> ClientMessage {
        ClientMessage::OpenView { channel: 3, open: OpenView { view: 2, role: ChannelRole::Controller, take: false, size_vote } }
    }

    #[test]
    fn a_daemon_of_packets_never_hears_the_size_of_a_view_without_a_vote() {
        let Speaker::Packets(mut speaker) = packets(true).0 else { unreachable!("asked for packets") };
        assert_eq!(speaker.translate(&open(false)), [open(false)]);
        assert!(speaker.translate(&size(2)).is_empty());
        assert!(speaker.translate(&ClientMessage::Resize { channel: 3, view: 2, size: Resize { cols: 9, rows: 4 } }).is_empty());
        assert_eq!(speaker.translate(&size(0)), [size(0)], "another view's");
        // It may vote later, and then give that up, which takes another view.
        assert_eq!(speaker.translate(&drive(true)), [drive(true)]);
        assert_eq!(speaker.translate(&size(2)), [size(2)]);
        let given_up = speaker.translate(&drive(false));
        assert_eq!(given_up[..2], [ClientMessage::CloseView { channel: 3, view: 2 }, open(false)]);
        assert!(speaker.translate(&size(2)).is_empty());
    }

    #[test]
    fn a_daemon_of_packets_is_not_told_what_it_has_no_word_for() {
        assert_eq!(packets(true).0.encode(&ClientMessage::Alive), Ok(Vec::new()));
        assert!(!compact().0.encode(&ClientMessage::Alive).unwrap().is_empty());
    }
}
