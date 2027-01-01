//! What a daemon says and hears over one connection, in the format agreed as
//! it opened. This is the one place on the daemon's side that knows there are
//! two; the rest has messages.

use cleat_protocol::{
    codec,
    compact::{self, DaemonCodec, Stamped},
    limit::{Limit, Refusal},
    message::{ClientMessage, DaemonMessage},
    packet::{
        CloseChannel, OpenAttachment, OpenChannel, PacketFrame, PacketSubscribeRequest, CHANNEL_CONTROL, MSG_CONTROL_CLOSE_CHANNEL,
        MSG_CONTROL_OPEN_ATTACHMENT, MSG_CONTROL_OPEN_CHANNEL,
    },
};
use http::StatusCode;

use crate::http_uds::{self, HttpRequest};

/// How often a client says that it is still there.
pub(super) const ALIVE_EVERY_MS: u64 = 5_000;
/// How long a client may say nothing before its votes on size lapse. Two of
/// its messages may be late before that.
pub(super) const SILENT_AFTER_MS: u64 = 15_000;

/// What an HTTP upgrade calls packets.
const PACKETS_UPGRADE: &str = "cleat-packet/1";

pub(super) enum Speech {
    Packets,
    Compact(Box<DaemonCodec>),
}

/// Something a client said, as its connection carried it.
#[derive(Clone)]
pub(super) enum Incoming {
    Packet(PacketFrame),
    Message(Stamped),
}

impl Speech {
    pub(super) fn is_compact(&self) -> bool {
        matches!(self, Self::Compact(_))
    }

    /// The bytes that say `message`; none for what the client has no word for.
    pub(super) fn encode(&mut self, message: &DaemonMessage, views: bool, virtual_placements: bool) -> Result<Vec<u8>, String> {
        match self {
            Self::Packets => {
                if matches!(message, DaemonMessage::Opened { .. } | DaemonMessage::History { .. }) {
                    return Ok(Vec::new());
                }
                let mut bytes = Vec::new();
                codec::encode_daemon(message, views, virtual_placements)
                    .and_then(|frame| frame.write(&mut bytes))
                    .map_err(|err| format!("encode packet frame: {err}"))?;
                Ok(bytes)
            }
            Self::Compact(codec) => codec.encode(message),
        }
    }

    /// The next whole message in `buffer`.
    pub(super) fn take(&self, buffer: &mut Vec<u8>) -> Result<Option<Incoming>, String> {
        match self {
            Self::Packets => Ok(PacketFrame::read_from_buffer(buffer).map_err(|err| err.to_string())?.map(Incoming::Packet)),
            Self::Compact(codec) => loop {
                match codec.take(buffer)? {
                    None => return Ok(None),
                    Some(Some(Stamped { message: ClientMessage::Alive, .. }) | None) => {}
                    Some(Some(stamped)) => return Ok(Some(Incoming::Message(stamped))),
                }
            },
        }
    }

    pub(super) fn close_channel(&mut self, channel: u32) {
        if let Self::Compact(codec) = self {
            codec.close_channel(channel);
        }
    }

    pub(super) fn close_view(&mut self, channel: u32, view: u32) {
        if let Self::Compact(codec) = self {
            codec.close_view(channel, view);
        }
    }
}

impl Incoming {
    /// The session channel it is about, which for one that opens or closes a
    /// channel is that channel.
    pub(super) fn subject(&self) -> u32 {
        match self {
            Self::Message(stamped) => stamped.message.channel(),
            Self::Packet(frame) if frame.channel != CHANNEL_CONTROL => frame.channel,
            Self::Packet(frame) => match frame.msg_type {
                MSG_CONTROL_OPEN_CHANNEL => frame.decode::<OpenChannel>().map(|open| open.channel),
                MSG_CONTROL_OPEN_ATTACHMENT => frame.decode::<OpenAttachment>().map(|open| open.channel),
                MSG_CONTROL_CLOSE_CHANNEL => frame.decode::<CloseChannel>().map(|close| close.channel),
                _ => return CHANNEL_CONTROL,
            }
            .unwrap_or(CHANNEL_CONTROL),
        }
    }

    /// Whether it opens or closes a channel. Those keep their order.
    pub(super) fn controls(&self) -> bool {
        match self {
            Self::Message(stamped) => {
                let message = &stamped.message;
                matches!(message, ClientMessage::OpenChannel(_) | ClientMessage::OpenAttachment(_) | ClientMessage::CloseChannel(_))
            }
            Self::Packet(frame) => frame.channel == CHANNEL_CONTROL,
        }
    }

    pub(super) fn closes(&self) -> bool {
        match self {
            Self::Message(stamped) => matches!(stamped.message, ClientMessage::CloseChannel(_)),
            Self::Packet(frame) => frame.channel == CHANNEL_CONTROL && frame.msg_type == MSG_CONTROL_CLOSE_CHANNEL,
        }
    }

    /// The channel open it asks for, and whether with a default view.
    pub(super) fn open(&self) -> Option<(OpenChannel, bool)> {
        match self {
            Self::Message(stamped) => match &stamped.message {
                ClientMessage::OpenChannel(open) => Some((open.clone(), true)),
                ClientMessage::OpenAttachment(open) => Some((without_view(open.clone()), false)),
                _ => None,
            },
            Self::Packet(frame) => match (frame.channel, frame.msg_type) {
                (CHANNEL_CONTROL, MSG_CONTROL_OPEN_CHANNEL) => Some((frame.decode().ok()?, true)),
                (CHANNEL_CONTROL, MSG_CONTROL_OPEN_ATTACHMENT) => Some((without_view(frame.decode().ok()?), false)),
                _ => None,
            },
        }
    }
}

/// An open without a default view asks for no role.
pub(super) fn without_view(open: OpenAttachment) -> OpenChannel {
    let OpenAttachment { channel, session_id, identity } = open;
    OpenChannel { channel, session_id, role: cleat_protocol::packet::ChannelRole::Watcher, take: false, identity, size_vote: false }
}

/// What a request to connect settles before anything is served.
pub(super) struct Agreed {
    pub(super) speech: Speech,
    pub(super) subscribe: PacketSubscribeRequest,
}

/// Why a connection is refused. `reason` is for the client to word itself.
pub(super) struct Refused {
    pub(super) status: StatusCode,
    pub(super) reason: Option<Refusal>,
    pub(super) message: String,
}

fn refused(status: StatusCode, reason: impl Into<Option<Refusal>>, message: impl Into<String>) -> Refused {
    Refused { status, reason: reason.into(), message: message.into() }
}

/// Settle the format, and the limit. A client that takes either format is
/// answered in the compact one; only that one knows of limits.
pub(super) fn agree(request: &HttpRequest) -> Result<Agreed, Refused> {
    let bad = |reason: Option<Refusal>, message: String| refused(StatusCode::BAD_REQUEST, reason, message);
    let only_compact = http_uds::request_has_upgrade_token(request, compact::UPGRADE);
    if !only_compact && !http_uds::request_has_upgrade_token(request, PACKETS_UPGRADE) {
        return Err(bad(None, format!("missing Upgrade: {PACKETS_UPGRADE}")));
    }
    let body = if request.body().is_empty() { &b"{}"[..] } else { request.body() };
    let unread = |err: serde_json::Error| bad(None, format!("parse the subscribe request: {err}"));
    let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(body).map_err(unread)?;
    let limit = fields.remove("limit").map(|limit| {
        let invalid = |err: String| bad(Some(Refusal::InvalidLimit), format!("this daemon cannot keep the limit asked for: {err}"));
        let limit: Limit = serde_json::from_value(limit).map_err(|err| invalid(err.to_string()))?;
        limit.check().map_err(invalid)?;
        Ok(limit)
    });
    let limit = limit.transpose()?;
    let mut subscribe: PacketSubscribeRequest = serde_json::from_value(fields.into()).map_err(unread)?;
    subscribe.limit = limit;
    if subscribe.screen_activity_stable_ms == Some(0) {
        return Err(bad(None, "screen activity stability threshold must be greater than zero".into()));
    }

    let offered = &subscribe.protocols;
    let spoken = compact::MIN_VERSION..=compact::VERSION;
    if offered.iter().any(|version| spoken.contains(version)) || only_compact && offered.is_empty() {
        (subscribe.views, subscribe.virtual_placements) = (true, true);
        return Ok(Agreed { speech: Speech::Compact(Box::default()), subscribe });
    }
    if !only_compact && subscribe.limit.is_none() {
        return Ok(Agreed { speech: Speech::Packets, subscribe });
    }
    let (oldest, newest) = (compact::MIN_VERSION, compact::VERSION);
    let reason = if offered.iter().all(|version| *version < oldest) { Refusal::ClientTooOld } else { Refusal::DaemonTooOld };
    Err(refused(
        StatusCode::UPGRADE_REQUIRED,
        reason,
        format!("incompatible protocol: this daemon speaks {oldest}..={newest}, the client {offered:?}"),
    ))
}

pub(super) fn hello() -> Result<Vec<u8>, String> {
    compact::encode_hello(&compact::Hello {
        version: compact::VERSION,
        min_version: compact::MIN_VERSION,
        alive_ms: ALIVE_EVERY_MS,
        silent_ms: SILENT_AFTER_MS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(upgrade: &str, body: &str) -> Result<Agreed, Refused> {
        let request = http::Request::builder().header("upgrade", upgrade).body(body.as_bytes().to_vec()).unwrap();
        agree(&request)
    }

    fn refusal(upgrade: &str, body: &str) -> (u16, Option<Refusal>) {
        let refused = ask(upgrade, body).err().unwrap_or_else(|| panic!("{upgrade} {body} was let in"));
        (refused.status.as_u16(), refused.reason)
    }

    #[test]
    fn a_client_gets_the_newest_format_that_it_offers() {
        for (upgrade, body, compact) in [
            ("cleat-packet/1", "", false),
            ("cleat-packet/1", r#"{"views":true}"#, false),
            ("cleat-packet/1", r#"{"protocols":[17]}"#, true),
            ("cleat-packet/1", r#"{"protocols":[99]}"#, false),
            ("cleat-packet/2", r#"{"protocols":[17,18]}"#, true),
            ("cleat-packet/2", "", true),
        ] {
            let agreed = ask(upgrade, body).unwrap_or_else(|refused| panic!("{upgrade} {body}: {}", refused.message));
            assert_eq!(agreed.speech.is_compact(), compact, "{upgrade} {body}");
        }
    }

    #[test]
    fn a_version_apart_is_refused_by_name() {
        assert_eq!(refusal("cleat-packet/2", r#"{"protocols":[16]}"#), (426, Some(Refusal::ClientTooOld)));
        assert_eq!(refusal("cleat-packet/2", r#"{"protocols":[99]}"#), (426, Some(Refusal::DaemonTooOld)));
        assert_eq!(refusal("cleat-packet/3", ""), (400, None));
    }

    #[test]
    fn a_limit_that_cannot_be_kept_is_never_no_limit() {
        let invalid = (400, Some(Refusal::InvalidLimit));
        for upgrade in ["cleat-packet/1", "cleat-packet/2"] {
            for limit in
                ["null", "{}", r#""watch""#, r#"{"sessions":"all","rights":"peek"}"#, r#"{"sessions":"all","rights":"watch","x":1}"#]
            {
                assert_eq!(refusal(upgrade, &format!(r#"{{"protocols":[17],"limit":{limit}}}"#)), invalid, "{limit}");
            }
        }
        // Packets cannot carry one.
        let limit = r#"{"limit":{"sessions":"all","rights":"watch"}}"#;
        assert_eq!(refusal("cleat-packet/1", limit).0, 426);
        assert!(ask("cleat-packet/2", limit).is_ok_and(|agreed| agreed.subscribe.limit.is_some()));
    }
}
