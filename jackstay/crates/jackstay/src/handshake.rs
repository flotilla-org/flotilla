//! Handshake v3: track offer, selection and admission on one host-selected
//! connection, before CPU setup continues on the same stream.
//!
//! The source host offers its publication's tracks. The consumer selects a
//! subset, each optional or required, and may request to write a track that
//! flows toward the source. The host replies with what it admitted, in
//! selection order, and then passes one channel per admitted input or
//! affordances track: a socketpair end with SCM_RIGHTS on Unix, or a private
//! pipe end duplicated into the verified peer on Windows. It then passes the
//! incarnation's doorbell when video or playback is admitted, and the audio
//! rings, in one transfer (see [`crate::audio`]): read-only playback rings and
//! the read-write ring of a recording track the consumer was admitted to write.
//! A required refusal closes setup on both sides; optional refusals are
//! reported.
//!
//! Every admission also passes a tracks channel for [notices](Notices).
//!
//! An admitted video track is carried by this same connection, which
//! continues into the setup of the [form](video::Form) the consumer selected:
//! for CPU frames the CPU setup stream, so `serve_cpu` sees the consumer's
//! kernel identity.
//! This module creates no listener, discovers no source and grants no
//! authority: the host selects the source and supplies its input target.
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::{borrow::BorrowMut, collections::HashSet, io, time::Duration};

pub use flotilla_cbor::Bytes;
use flotilla_cbor::{Framing, HEADER_LEN, Limits, Message};
use serde::{Deserialize, Serialize};

use crate::{
    affordances,
    audio::{self, Playback},
    input::{
        self, Mode, Target,
        transport::{Client, ConnectError, Server},
    },
    local::{Bounded, Stream},
    model::ClockDomain,
};

mod notices;
pub mod video;
pub use notices::{Late, Notice, Notices, Tracks};
pub use video::Form;

/// The frame magic of every setup message on a source connection: this
/// handshake, then CPU setup.
pub const MAGIC: [u8; 8] = *b"JSSETUP3";
/// 64 KiB per message, 4 KiB per opaque byte string such as a descriptor.
pub const LIMITS: Limits = Limits {
    max_message: 64 * 1024,
    max_byte_string: 4 * 1024,
    ..flotilla_cbor::DEFAULT_LIMITS
};
pub(crate) const FRAMING: Framing = Framing::new(MAGIC, LIMITS);
/// How long [`accept`], [`accept_relaying_input`] and [`connect`] let the whole handshake take.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// A track kind: a core kind, or an app kind named by reverse domain (for
/// example `org.example.cue`) whose descriptor Jackstay treats as opaque.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", from = "String")]
pub enum Kind {
    Video,
    Input,
    Affordances,
    /// Playback audio, described by an [`audio::Descriptor`].
    Playback,
    /// Recording audio toward the source, described likewise.
    Recording,
    /// Any other kind. A consumer skips kinds it does not know.
    Other(String),
}

impl From<String> for Kind {
    fn from(kind: String) -> Self {
        match kind.as_str() {
            "video" => Self::Video,
            "input" => Self::Input,
            "affordances" => Self::Affordances,
            "playback" => Self::Playback,
            "recording" => Self::Recording,
            _ => Self::Other(kind),
        }
    }
}

impl From<Kind> for String {
    fn from(kind: Kind) -> Self {
        kind.as_str().to_owned()
    }
}

impl Kind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Video => "video",
            Self::Input => "input",
            Self::Affordances => "affordances",
            Self::Playback => "playback",
            Self::Recording => "recording",
            Self::Other(kind) => kind,
        }
    }

    fn audio(&self) -> bool {
        matches!(self, Self::Playback | Self::Recording)
    }

    /// Whether a host may offer this kind: a core kind, or a reverse-domain
    /// name of at least two dot-separated lowercase labels.
    fn offerable(&self) -> bool {
        let Self::Other(kind) = self else { return true };
        kind.contains('.')
            && kind
                .split('.')
                .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    }
}

/// Which way a track's data flows, seen from the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    FromSource,
    ToSource,
    Both,
}

/// One offered track. IDs are stable and never reused within a publication.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub kind: Kind,
    pub direction: Direction,
    pub label: String,
    /// A [`video::Descriptor`] for video (empty means CPU only), an
    /// [`audio::Descriptor`] for playback and recording, opaque for app
    /// kinds, and empty for input and affordances.
    #[serde(default)]
    pub descriptor: Bytes,
}

/// The source's description of its publication's tracks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "offer")]
pub struct Offer {
    /// The source label: the program's identity.
    pub source: String,
    /// Every track's timestamps are in this one domain.
    pub clock: ClockDomain,
    pub tracks: Vec<Track>,
}

impl Message for Offer {
    const TYPES: &'static [&'static str] = &["offer"];
}

/// One selected track. `write` requests writing a track that flows toward
/// the source; selecting input or recording always requests it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selected {
    pub id: u64,
    pub required: bool,
    #[serde(default)]
    pub write: bool,
    /// Video only: one of the track's offered [forms](video::Descriptor).
    /// None selects [`Form::Cpu`]. A form the track does not offer is
    /// refused [`Refusal::Unavailable`]; a form on any other kind fails the
    /// selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<Form>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "selection")]
struct Selection {
    tracks: Vec<Selected>,
}

impl Message for Selection {
    const TYPES: &'static [&'static str] = &["selection"];
}

/// Why the host did not admit a selected track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    /// The offer has no track with this ID.
    Unknown,
    /// The host withholds this track from this consumer, for example input
    /// without an authorized target, input or recording selected without
    /// writing, recording that another consumer is writing, or video in a
    /// form the track does not offer.
    Unavailable,
    /// Writing was requested on a track that flows only from the source.
    NotWritable,
}

/// The host's answer to one selected track, in selection order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admission {
    pub id: u64,
    /// None when admitted.
    pub refusal: Option<Refusal>,
    /// An admitted video track's form: the one selected. Hosts from before
    /// forms send none, and serve CPU frames; a consumer reads that as `cpu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<Form>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename = "admitted")]
struct Admitted {
    tracks: Vec<Admission>,
}

impl Message for Admitted {
    const TYPES: &'static [&'static str] = &["admitted"];
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("handshake I/O: {0}")]
    Io(#[from] io::Error),
    #[error("handshake descriptor transfer: {0}")]
    Transfer(#[from] crate::CaptureTransferError),
    #[error("handshake message: {0}")]
    Message(#[from] flotilla_cbor::Error),
    #[error("invalid handshake: {0}")]
    Protocol(&'static str),
    #[error("required track {id} refused: {refusal:?}")]
    Refused { id: u64, refusal: Refusal },
    #[error("input admission: {0:?}")]
    Input(input::Error),
    #[error("playback: {0}")]
    Audio(#[from] audio::Error),
}

pub struct Accepted {
    /// Continue on this original, blocking connection with the setup of
    /// [`Accepted::video_form`] when a video track was admitted: serve_cpu
    /// for CPU frames.
    pub media: Stream,
    /// The admitted video track's form, if video was admitted.
    pub video_form: Option<Form>,
    pub admissions: Vec<Admission>,
    /// Retain this independently of media; dropping schedules target cleanup.
    pub input: Option<Server>,
    /// With [`accept_relaying_input`], the host's end of an admitted input
    /// channel, untouched: the input protocol's bytes for a relay to carry.
    pub input_channel: Option<Stream>,
    pub affordances: Option<affordances::Producer>,
    /// Retain for the incarnation's lifetime: it also holds the playback
    /// doorbell and any recording writer's admission.
    pub notices: Notices,
    /// Present when video was admitted: pass it to
    /// [`crate::acquisition::socket::serve_cpu_with_doorbell`] with `media`.
    /// Plain [`crate::acquisition::socket::serve_cpu`] leaves video's bit
    /// unrung.
    pub video_bell: Option<audio::VideoBell>,
}

/// Run the host side on a worker. Supplying a target authorizes input on that
/// target for this peer; None refuses any input track. Every offered playback
/// or recording track needs its ring in `playback`. One offer track per
/// video, input and affordances kind at most: one incarnation carries one
/// media stream. On any failure, including a required
/// refusal, all owned channels close; keep pumping target cleanup. The whole
/// handshake is bounded to five seconds.
pub fn accept(stream: Stream, offer: &Offer, target: Option<Target>, playback: &[Playback]) -> Result<Accepted, Error> {
    accept_with(
        stream,
        offer,
        target.map_or(InputHost::Refuse, InputHost::Target),
        playback,
        TIMEOUT,
    )
}

/// [`accept`] for a host that relays input rather than executing it, such as
/// a bridge republishing a remote source: an input track selected for
/// writing is admitted, and its channel is returned raw in
/// [`Accepted::input_channel`] instead of being served on a target. The
/// relay carries the controller's protocol bytes, hello included, to the
/// executor it stands in for; that executor's admission decides.
pub fn accept_relaying_input(stream: Stream, offer: &Offer, playback: &[Playback]) -> Result<Accepted, Error> {
    accept_with(stream, offer, InputHost::Relay, playback, TIMEOUT)
}

/// What the host does with an input track selected for writing.
pub enum InputHost {
    /// Refuses it, as [`accept`] does without a target.
    Refuse,
    /// Serves it on the target, as [`accept`] does.
    Target(Target),
    /// Returns its raw channel, as [`accept_relaying_input`] does.
    Relay,
}

/// [`accept`] or [`accept_relaying_input`], for a host that chooses how long the whole handshake
/// may take.
pub fn accept_with(
    stream: Stream,
    offer: &Offer,
    input_host: InputHost,
    playback: &[Playback],
    timeout: Duration,
) -> Result<Accepted, Error> {
    let mut ids = HashSet::new();
    let mut single_kinds = HashSet::new();
    let ring = |id| playback.iter().find(|p| p.id() == id);
    if offer.tracks.iter().filter(|t| t.kind.audio()).count() > audio::MAX_TRACKS {
        return Err(Error::Protocol("invalid offer"));
    }
    for track in &offer.tracks {
        let single = matches!(track.kind, Kind::Video | Kind::Input | Kind::Affordances);
        if !ids.insert(track.id) || !offerable(track, playback) || (single && !single_kinds.insert(track.kind.clone())) {
            return Err(Error::Protocol("invalid offer"));
        }
    }
    let mut handshake = Handshake::new(stream, timeout)?;
    handshake.write(offer)?;
    let selection: Selection = handshake.read()?;
    let mut selected = HashSet::new();
    let mut leases = Vec::new();
    if selection.tracks.len() > offer.tracks.len() || !selection.tracks.iter().all(|s| selected.insert(s.id)) {
        return Err(Error::Protocol("invalid selection"));
    }
    let video = |s: &Selected| offer.tracks.iter().any(|t| t.id == s.id && t.kind == Kind::Video);
    if selection.tracks.iter().any(|s| s.form.is_some() && !video(s)) {
        return Err(Error::Protocol("form selected on a track that is not video"));
    }
    let admissions: Vec<Admission> = selection
        .tracks
        .iter()
        .map(|s| {
            let refusal = match offer.tracks.iter().find(|t| t.id == s.id) {
                None => Some(Refusal::Unknown),
                Some(t) if s.write && t.direction == Direction::FromSource => Some(Refusal::NotWritable),
                Some(t) if t.kind == Kind::Input && (!s.write || matches!(input_host, InputHost::Refuse)) => Some(Refusal::Unavailable),
                Some(t) if t.kind == Kind::Recording => claim(t.id, s.write, playback, &mut leases),
                Some(t) if t.kind == Kind::Video => offers_form(t, s.form.unwrap_or(Form::Cpu)),
                Some(_) => None,
            };
            let form = (refusal.is_none() && video(s)).then(|| s.form.unwrap_or(Form::Cpu));
            Admission { id: s.id, refusal, form }
        })
        .collect();
    let refused = selection
        .tracks
        .iter()
        .zip(&admissions)
        .find(|(s, a)| s.required && a.refusal.is_some());
    let mut input = None;
    let mut input_channel = None;
    let mut affordances = None;
    let mut peers = Vec::new();
    let mut tracks = None;
    if refused.is_none() {
        for kind in channel_kinds(offer, &admissions) {
            let (host, peer) = channel_pair()?;
            if kind == Kind::Input {
                match &input_host {
                    InputHost::Target(target) => input = Some(Server::start(target.clone(), host)?),
                    InputHost::Relay => input_channel = Some(host),
                    InputHost::Refuse => return Err(Error::Protocol("input admitted without a target")),
                }
            } else {
                affordances = Some(affordances::Producer::start(host)?);
            }
            peers.push(peer);
        }
        #[cfg_attr(unix, allow(unused_mut))]
        let (mut host, peer) = channel_pair()?;
        // Handles sent on the host's pipe end go to the media stream's peer.
        #[cfg(windows)]
        host.set_peer_process(handshake.exchange.stream().peer_process()?);
        tracks = Some(host);
        peers.push(peer);
    }
    handshake.write(&Admitted {
        tracks: admissions.clone(),
    })?;
    if let Some((_, admission)) = refused {
        return Err(Error::Refused {
            id: admission.id,
            refusal: admission.refusal.expect("refused"),
        });
    }
    for peer in peers {
        handshake.send_channel(peer)?;
    }
    let rings: Vec<_> = audio_tracks(&offer.tracks, &admissions)
        .into_iter()
        .map(|(position, t)| (position, ring(t.id).expect("validated offer")))
        .collect();
    let video = video_position(offer, &admissions);
    let video_form = video.and_then(|position| admissions[position].form);
    let mut doorbell = None;
    send_rings(&mut handshake, &mut doorbell, video.is_some(), &rings)?;
    let video_bell = video.zip(doorbell.as_ref()).map(|(position, bell)| bell.video(position));
    let admitted = admissions.iter().filter(|a| a.refusal.is_none()).map(|a| a.id).collect();
    let notices = Notices {
        stream: tracks.expect("admitted"),
        tracks: offer.tracks.clone(),
        playback: playback.to_vec(),
        offered: ids,
        admitted,
        positions: admissions.len(),
        bell: doorbell,
        leases,
    };
    Ok(Accepted {
        media: handshake.finish()?,
        video_form,
        admissions,
        input,
        input_channel,
        affordances,
        notices,
        video_bell,
    })
}

/// The admitted video track's selection position: its doorbell hint bit.
fn video_position(offer: &Offer, admissions: &[Admission]) -> Option<usize> {
    let video = |id| offer.tracks.iter().any(|t| t.id == id && t.kind == Kind::Video);
    admissions.iter().position(|a| a.refusal.is_none() && video(a.id))
}

/// None when the video track offers `form`; otherwise its refusal.
fn offers_form(track: &Track, form: Form) -> Option<Refusal> {
    let descriptor = video::Descriptor::decode(&track.descriptor).expect("validated offer");
    descriptor.form(form).is_none().then_some(Refusal::Unavailable)
}

/// Whether a host may offer this track: an offerable kind; for video a
/// valid [`video::Descriptor`] from the source; for audio a track in its
/// kind's direction whose descriptor fits its ring in `playback`.
fn offerable(track: &Track, playback: &[Playback]) -> bool {
    let recording = track.kind == Kind::Recording;
    let fits = || {
        let descriptor = audio::Descriptor::decode(&track.descriptor);
        let ring = playback.iter().find(|p| p.id() == track.id && p.recording() == recording);
        ring.is_some_and(|ring| descriptor.is_ok_and(|descriptor| ring.fits(&descriptor)))
    };
    let direction = if recording { Direction::ToSource } else { Direction::FromSource };
    if track.kind == Kind::Video {
        return track.direction == Direction::FromSource && video::Descriptor::offerable(&track.descriptor);
    }
    track.kind.offerable() && (!track.kind.audio() || (track.direction == direction && fits()))
}

/// Admit a recording track's one writer, or refuse it.
fn claim(id: u64, write: bool, playback: &[Playback], leases: &mut Vec<audio::Lease>) -> Option<Refusal> {
    let ring = playback.iter().find(|p| p.id() == id);
    let Some(lease) = ring.filter(|_| write).and_then(Playback::claim) else {
        return Some(Refusal::Unavailable);
    };
    leases.push(lease);
    None
}

/// Selection positions of the admitted audio tracks. Both sides derive the
/// ring transfer order from this.
fn audio_tracks<'a>(tracks: &'a [Track], admissions: &[Admission]) -> Vec<(usize, &'a Track)> {
    let audio = |id| tracks.iter().find(|t| t.id == id && t.kind.audio());
    admissions
        .iter()
        .enumerate()
        .filter(|(_, a)| a.refusal.is_none())
        .filter_map(|(position, a)| Some((position, audio(a.id)?)))
        .collect()
}

/// Pass admitted audio rings: a new doorbell first when there is none and
/// video or playback is among them, then each ring.
fn send_rings<S: BorrowMut<Stream>>(
    handshake: &mut Handshake<S>,
    bell: &mut Option<audio::Bell>,
    video: bool,
    rings: &[(usize, &Playback)],
) -> Result<(), Error> {
    let mut objects = Vec::new();
    if bell.is_none() && (video || rings.iter().any(|(_, ring)| !ring.recording())) {
        let (new, bell_objects) = audio::Bell::new()?;
        (*bell, objects) = (Some(new), bell_objects);
    }
    // Register first, so every block after the transfer rings the bell.
    for (position, ring) in rings {
        if let Some(bell) = bell {
            ring.register(bell, *position);
        }
        objects.push(ring.fd()?);
    }
    if objects.is_empty() {
        return Ok(());
    }
    handshake.send_objects(objects)
}

#[derive(Default)]
struct Rings {
    doorbell: Option<audio::Doorbell>,
    playback: Vec<audio::PlaybackRing>,
    recording: Vec<audio::RecordingWriter>,
}

/// Receive and map the doorbell and rings [`send_rings`] passes for `tracks`.
fn receive_rings<S: BorrowMut<Stream>>(
    handshake: &mut Handshake<S>,
    doorbell: bool,
    video: bool,
    tracks: &[&Track],
) -> Result<Rings, Error> {
    let mut rings = Rings::default();
    let bell = !doorbell && (video || tracks.iter().any(|t| t.kind == Kind::Playback));
    if tracks.is_empty() && !bell {
        return Ok(rings);
    }
    let mut objects = handshake.receive_objects(tracks.len() + if bell { 2 } else { 0 })?.into_iter();
    if bell {
        let (Some(page), Some(wake)) = (objects.next(), objects.next()) else {
            return Err(Error::Protocol("missing doorbell"));
        };
        rings.doorbell = Some(audio::Doorbell::map(page, wake)?);
    }
    for (track, fd) in tracks.iter().zip(objects) {
        let descriptor = audio::Descriptor::decode(&track.descriptor)?;
        if track.kind == Kind::Recording {
            rings.recording.push(audio::RecordingWriter::map(track.id, descriptor, fd)?);
        } else {
            rings.playback.push(audio::PlaybackRing::map(track.id, descriptor, fd)?);
        }
    }
    Ok(rings)
}

/// The kinds of the admitted tracks that each carry one channel, in selection
/// order. Both sides derive the transfer order from this.
fn channel_kinds(offer: &Offer, admissions: &[Admission]) -> Vec<Kind> {
    admissions
        .iter()
        .filter(|a| a.refusal.is_none())
        .filter_map(|a| offer.tracks.iter().find(|t| t.id == a.id))
        .map(|t| t.kind.clone())
        .filter(|kind| matches!(kind, Kind::Input | Kind::Affordances))
        .collect()
}

/// A received offer awaiting the consumer's selection. The five-second bound
/// started at [`connect`] and covers the selection too.
pub struct Offered {
    handshake: Handshake,
    offer: Offer,
}

pub struct Connected {
    /// Continue on this original, blocking connection with the setup of
    /// [`Connected::video_form`]: CpuSetupClient for CPU frames.
    pub media: Stream,
    /// The admitted video track's form, if video was admitted. It is the
    /// form selected, except from a host that predates forms: that host
    /// ignores the selection's form and serves [`Form::Cpu`].
    pub video_form: Option<Form>,
    /// The host's answers, in selection order.
    pub admissions: Vec<Admission>,
    pub input: Option<Client>,
    /// With [`Offered::select_relaying_input`], the consumer's end of an
    /// admitted input channel, before any input protocol byte.
    pub input_channel: Option<Stream>,
    /// A clean input admission rejection for an optional input track.
    pub input_error: Option<input::Error>,
    pub affordances: Option<affordances::Host>,
    /// The admitted playback rings, in selection order.
    pub playback: Vec<audio::PlaybackRing>,
    /// Writers of the admitted recording tracks, in selection order.
    pub recording: Vec<audio::RecordingWriter>,
    /// Present when video or playback was admitted: one wake for both.
    pub doorbell: Option<audio::Doorbell>,
    /// Notices and late selection.
    pub tracks: Tracks,
}

/// Read the offer of the selected source. Call off the GUI/input thread.
pub fn connect(stream: Stream) -> Result<Offered, Error> {
    let mut handshake = Handshake::new(stream, TIMEOUT)?;
    let offer: Offer = handshake.read()?;
    let mut ids = HashSet::new();
    if !offer.tracks.iter().all(|t| ids.insert(t.id)) {
        return Err(Error::Protocol("duplicate track ID"));
    }
    Ok(Offered { handshake, offer })
}

impl Offered {
    pub fn offer(&self) -> &Offer {
        &self.offer
    }

    /// Select tracks. `mode` is the input mode requested when an input track
    /// is admitted. Optional refusals, and a clean input admission rejection
    /// for optional input, are reported in the result; required ones fail the
    /// whole setup. Input admission adds its own five-second bound.
    pub fn select(self, selection: &[Selected], mode: Mode) -> Result<Connected, Error> {
        self.select_with(selection, Some(mode))
    }

    /// [`Offered::select`] for a relay: an admitted input channel is returned
    /// raw in [`Connected::input_channel`], with no input hello sent, so the
    /// relay can carry a remote controller's own hello through it.
    pub fn select_relaying_input(self, selection: &[Selected]) -> Result<Connected, Error> {
        self.select_with(selection, None)
    }

    fn select_with(mut self, selection: &[Selected], mode: Option<Mode>) -> Result<Connected, Error> {
        let mut ids = HashSet::new();
        if selection.len() > self.offer.tracks.len() || !selection.iter().all(|s| ids.insert(s.id)) {
            return Err(Error::Protocol("invalid selection"));
        }
        self.handshake.write(&Selection {
            tracks: selection.to_vec(),
        })?;
        let mut admitted: Admitted = self.handshake.read()?;
        if admitted.tracks.len() != selection.len() || admitted.tracks.iter().zip(selection).any(|(a, s)| a.id != s.id) {
            return Err(Error::Protocol("admission does not answer the selection"));
        }
        let video_form = video_form(&self.offer, selection, &mut admitted.tracks)?;
        if let Some((_, a)) = selection
            .iter()
            .zip(&admitted.tracks)
            .find(|(s, a)| s.required && a.refusal.is_some())
        {
            return Err(Error::Refused {
                id: a.id,
                refusal: a.refusal.expect("refused"),
            });
        }
        let mut input = None;
        let mut affordances = None;
        let mut input_required = false;
        for kind in channel_kinds(&self.offer, &admitted.tracks) {
            let channel = self.handshake.receive_channel()?;
            if kind == Kind::Input {
                input_required = selection
                    .iter()
                    .any(|s| s.required && self.offer.tracks.iter().any(|t| t.id == s.id && t.kind == Kind::Input));
                input = Some(channel);
            } else {
                affordances = Some(affordances::Host::start(channel)?);
            }
        }
        let channel = self.handshake.receive_channel()?;
        let video = video_position(&self.offer, &admitted.tracks).is_some();
        let audio: Vec<_> = audio_tracks(&self.offer.tracks, &admitted.tracks)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        let Rings {
            doorbell,
            playback,
            recording,
        } = receive_rings(&mut self.handshake, false, video, &audio)?;
        let media = self.handshake.finish()?;
        let (input_channel, input) = match mode {
            Some(mode) => (None, input.map(|stream| (stream, mode))),
            None => (input, None),
        };
        let (input, input_error) = match input.map(|(stream, mode)| Client::connect(stream, mode)) {
            None => (None, None),
            Some(Ok(client)) => (Some(client), None),
            Some(Err(ConnectError::Admission(error))) if input_required => return Err(Error::Input(error)),
            Some(Err(ConnectError::Admission(error))) => (None, Some(error)),
            Some(Err(ConnectError::Transport(error))) => return Err(error.into()),
        };
        let tracks = Tracks {
            stream: channel,
            tracks: self.offer.tracks,
            positions: selection.len(),
            doorbell: doorbell.is_some(),
            pending: Default::default(),
        };
        Ok(Connected {
            media,
            video_form,
            admissions: admitted.tracks,
            input,
            input_channel,
            input_error,
            affordances,
            playback,
            recording,
            doorbell,
            tracks,
        })
    }
}

/// The admitted video track's form as the consumer sees it. A host names the
/// form it serves; one that predates forms names none and serves CPU frames,
/// and its admission is given the `cpu` it would have echoed, so C and Rust
/// consumers read the same. A host naming a form on another kind, a refused
/// track, or a form other than the one selected breaks the protocol.
fn video_form(offer: &Offer, selection: &[Selected], admissions: &mut [Admission]) -> Result<Option<Form>, Error> {
    let mut admitted = None;
    for (s, a) in selection.iter().zip(admissions) {
        let video = offer.tracks.iter().any(|t| t.id == a.id && t.kind == Kind::Video);
        match (video && a.refusal.is_none(), a.form) {
            (true, None) => {
                a.form = Some(Form::Cpu);
                admitted = Some(Form::Cpu);
            }
            (true, Some(form)) if form == s.form.unwrap_or(Form::Cpu) => admitted = Some(form),
            (false, None) => {}
            _ => return Err(Error::Protocol("admission names a form that was not selected")),
        }
    }
    Ok(admitted)
}

#[cfg(unix)]
fn channel_pair() -> io::Result<(Stream, Stream)> {
    Stream::pair()
}

#[cfg(windows)]
fn channel_pair() -> io::Result<(Stream, Stream)> {
    crate::local::pipe_pair()
}

// Exact reads under an absolute deadline (crate::local::Bounded), not a
// per-byte timeout a trickling peer can extend. No buffered reader may eat
// media bytes or the ancillary-data byte belonging to a channel.
struct Handshake<S: BorrowMut<Stream> = Stream> {
    exchange: Bounded<S>,
}

impl<S: BorrowMut<Stream>> Handshake<S> {
    fn new(stream: S, timeout: Duration) -> io::Result<Self> {
        #[cfg(unix)]
        crate::socket_options::suppress_sigpipe(stream.borrow())?;
        Ok(Self {
            exchange: Bounded::new(stream, timeout)?,
        })
    }
    fn read<M: Message>(&mut self) -> Result<M, Error> {
        Ok(flotilla_cbor::decode_message(&self.read_body(&[])?, &LIMITS)?)
    }
    /// The body of a frame whose header begins with `start`, already read.
    fn read_body(&mut self, start: &[u8]) -> Result<Vec<u8>, Error> {
        let mut header = [0; HEADER_LEN];
        header[..start.len()].copy_from_slice(start);
        self.exchange.read_exact(&mut header[start.len()..])?;
        let mut body = vec![0; FRAMING.body_len(&header)?];
        self.exchange.read_exact(&mut body)?;
        Ok(body)
    }
    fn write<M: Message>(&mut self, message: &M) -> Result<(), Error> {
        Ok(self.exchange.write_all(&FRAMING.encode(message)?)?)
    }
    /// The media stream, blocking again with its previous timeouts.
    fn finish(self) -> io::Result<S> {
        self.exchange.finish()
    }
}

#[cfg(unix)]
impl<S: BorrowMut<Stream>> Handshake<S> {
    fn send_channel(&mut self, peer: Stream) -> Result<(), Error> {
        self.send_objects(vec![peer.into()])
    }
    fn receive_channel(&mut self) -> Result<Stream, Error> {
        let stream = Stream::from(self.receive_objects(1)?.remove(0));
        if stream.peer_addr().is_err() {
            return Err(Error::Protocol("channel descriptor is not a connected Unix socket"));
        }
        Ok(stream)
    }
    fn send_objects(&mut self, objects: Vec<OwnedFd>) -> Result<(), Error> {
        self.exchange.writable()?;
        let fds: Vec<_> = objects.iter().map(AsRawFd::as_raw_fd).collect();
        crate::fdpass::send_fds(self.exchange.stream(), &fds)?;
        // Retain the sending copies until the peer has installed them.
        // Parallel macOS tests otherwise intermittently see channel EOF.
        let mut receipt = [0];
        self.exchange.read_exact(&mut receipt)?;
        if receipt != [1] {
            return Err(Error::Protocol("channel descriptor not received"));
        }
        // These copies must not keep a channel alive after peer loss.
        drop(objects);
        Ok(())
    }
    fn receive_objects(&mut self, count: usize) -> Result<Vec<OwnedFd>, Error> {
        self.exchange.readable()?;
        let fds = crate::fdpass::recv_fds(self.exchange.stream(), count)?;
        for fd in &fds {
            // SAFETY: this live received FD must not leak through exec.
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        if fds.len() != count {
            return Err(Error::Protocol("missing descriptors"));
        }
        self.exchange.write_all(&[1])?;
        Ok(fds)
    }
}

// Handle transfer is one write and one acknowledgement, both bounded by the
// time left: ready() sets the pipe's timeouts to it.
#[cfg(windows)]
impl<S: BorrowMut<Stream>> Handshake<S> {
    fn send_channel(&mut self, peer: Stream) -> Result<(), Error> {
        self.send_objects(vec![peer.into_handle()?])
    }
    fn receive_channel(&mut self) -> Result<Stream, Error> {
        let handle = self.receive_objects(1)?.remove(0);
        // SAFETY: the host this stream connected to duplicated its private pipe
        // end into this process for this receiver alone.
        // No liveness check: as with a Unix socket, a host may already have
        // closed its end (a C host declining notices drops the tracks channel
        // as soon as accept returns), and that shows on first use.
        unsafe { crate::local::PipeStream::from_owned_handle(handle, false) }.map_err(|_| Error::Protocol("channel handle is not a pipe"))
    }
    /// Read-only rings are already restricted, so every handle keeps its access.
    fn send_objects(&mut self, objects: Vec<OwnedHandle>) -> Result<(), Error> {
        self.exchange.writable()?;
        // Duplication closes these copies before the peer learns the values,
        // so they cannot keep a channel alive after peer loss; the peer
        // acknowledges adopting them within the same deadline.
        let objects = objects.into_iter().map(|object| (object, crate::local::Access::Same)).collect();
        crate::local::send_handles(self.exchange.stream_mut(), objects)?;
        Ok(())
    }
    fn receive_objects(&mut self, count: usize) -> Result<Vec<OwnedHandle>, Error> {
        self.exchange.readable()?;
        let handles = crate::local::receive_handles(self.exchange.stream_mut(), count)?;
        if handles.len() != count {
            return Err(Error::Protocol("missing handles"));
        }
        Ok(handles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Offer {
        let track = |id, kind| Track {
            id,
            kind,
            direction: Direction::FromSource,
            label: "default".into(),
            descriptor: Bytes::default(),
        };
        Offer {
            source: "test".into(),
            clock: ClockDomain::HostTime,
            tracks: vec![track(1, Kind::Video), track(3, Kind::Affordances)],
        }
    }

    fn selected(id: u64, form: Option<Form>) -> Selected {
        Selected {
            id,
            required: true,
            write: false,
            form,
        }
    }

    fn admission(id: u64, refusal: Option<Refusal>, form: Option<Form>) -> Admission {
        Admission { id, refusal, form }
    }

    /// What a host from before forms writes: no `form` key at all.
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "type", rename = "admitted")]
    struct OldAdmitted {
        tracks: Vec<OldAdmission>,
    }

    #[derive(Serialize, Deserialize)]
    struct OldAdmission {
        id: u64,
        refusal: Option<Refusal>,
    }

    impl Message for OldAdmitted {
        const TYPES: &'static [&'static str] = &["admitted"];
    }

    #[test]
    fn a_host_from_before_forms_serves_cpu_whatever_was_selected() {
        let old = OldAdmitted {
            tracks: vec![OldAdmission { id: 1, refusal: None }],
        };
        let bytes = flotilla_cbor::encode_message(&old, &LIMITS).unwrap();
        let mut admitted: Admitted = flotilla_cbor::decode_message(&bytes, &LIMITS).unwrap();
        assert_eq!(admitted.tracks, vec![admission(1, None, None)]);
        let selection = [selected(1, Some(Form::D3d11))];
        assert_eq!(video_form(&offer(), &selection, &mut admitted.tracks).unwrap(), Some(Form::Cpu));
        assert_eq!(
            admitted.tracks,
            vec![admission(1, None, Some(Form::Cpu))],
            "the admission reads cpu too"
        );
    }

    #[test]
    fn an_echo_must_answer_the_selection() {
        let offer = offer();
        let video = [selected(1, Some(Form::D3d11))];
        let echo = |form| video_form(&offer, &video, &mut [admission(1, None, form)]);
        assert_eq!(echo(Some(Form::D3d11)).unwrap(), Some(Form::D3d11));
        assert!(matches!(echo(Some(Form::Cpu)), Err(Error::Protocol(_))), "another form");
        // No form on a refused track or on another kind.
        let refused = [admission(1, Some(Refusal::Unavailable), Some(Form::D3d11))];
        assert!(video_form(&offer, &video, &mut { refused }).is_err());
        let other = [admission(3, None, Some(Form::Cpu))];
        assert!(video_form(&offer, &[selected(3, None)], &mut { other }).is_err());
        assert_eq!(
            video_form(&offer, &[selected(3, None)], &mut [admission(3, None, None)]).unwrap(),
            None
        );
    }
}
