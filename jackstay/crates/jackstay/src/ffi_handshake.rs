//! C handshake v3: offers, selections and admissions as typed structs over
//! Local Endpoint connections, and notices and late selections while
//! attached. The CBOR messages never cross the ABI.
use std::{
    ffi::{CStr, CString, c_char},
    ptr, slice,
    time::Duration,
};

use crate::{
    audio::Descriptor,
    ffi::*,
    ffi_affordances::{JsAffordancesHost, JsAffordancesProducer},
    ffi_audio::{JsAudioDescriptor, JsPlayback, JsPlaybackDoorbell, JsPlaybackRing, destroy, emit},
    ffi_input::{self, JsInputClient, JsInputServer, JsInputTarget},
    ffi_local::{JsLocalConnection, restore_connection, take_connection},
    handshake::{
        self, Admission, Bytes, Direction, Form, Kind, Notice, Notices, Offer, Offered, Refusal, Selected, Track, Tracks,
        video::{self, Format},
    },
    input::Mode,
    local::PeerIdentity,
    model::ClockDomain,
};

pub const JS_TRACK_FROM_SOURCE: u32 = 0;
pub const JS_TRACK_TO_SOURCE: u32 = 1;
pub const JS_TRACK_BOTH: u32 = 2;

pub const JS_TRACK_ADMITTED: u32 = 0;
pub const JS_TRACK_REFUSED_UNKNOWN: u32 = 1;
pub const JS_TRACK_REFUSED_UNAVAILABLE: u32 = 2;
pub const JS_TRACK_REFUSED_NOT_WRITABLE: u32 = 3;

/// No form: on a selection, CPU frames; on an admission, not admitted video.
pub const JS_VIDEO_FORM_NONE: u32 = 0;
pub const JS_VIDEO_FORM_CPU: u32 = 1;
pub const JS_VIDEO_FORM_D3D11: u32 = 2;
pub const JS_VIDEO_FORM_IOSURFACE: u32 = 3;
pub const JS_VIDEO_FORM_DMABUF: u32 = 4;

pub const JS_VIDEO_FORMAT_BGRA8: u32 = 1 << 0;
pub const JS_VIDEO_FORMAT_RGBA8: u32 = 1 << 1;

pub const JS_VIDEO_MAX_FORMS: usize = video::MAX_FORMS;

pub const JS_TRACK_NOTICE_ADDED: u32 = 1;
pub const JS_TRACK_NOTICE_REMOVED: u32 = 2;
pub const JS_TRACK_NOTICE_UPDATED: u32 = 3;

fn form_code(form: Form) -> u32 {
    match form {
        Form::Cpu => JS_VIDEO_FORM_CPU,
        Form::D3d11 => JS_VIDEO_FORM_D3D11,
        Form::Iosurface => JS_VIDEO_FORM_IOSURFACE,
        Form::Dmabuf => JS_VIDEO_FORM_DMABUF,
    }
}

/// None for a code that names no form, including JS_VIDEO_FORM_NONE.
fn form(code: u32) -> Option<Form> {
    Some(match code {
        JS_VIDEO_FORM_CPU => Form::Cpu,
        JS_VIDEO_FORM_D3D11 => Form::D3d11,
        JS_VIDEO_FORM_IOSURFACE => Form::Iosurface,
        JS_VIDEO_FORM_DMABUF => Form::Dmabuf,
        _ => return None,
    })
}

const FORMATS: [(Format, u32); 2] = [(Format::Bgra8, JS_VIDEO_FORMAT_BGRA8), (Format::Rgba8, JS_VIDEO_FORMAT_RGBA8)];

/// One form a video track offers.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsVideoForm {
    /// One JS_VIDEO_FORM_* value other than NONE.
    pub form: u32,
    /// JS_VIDEO_FORMAT_* bits; zero when the form's setup settles the format.
    pub formats: u32,
    /// JS_VIDEO_FORM_D3D11 only: the adapter's LUID, as Jackstay prints it.
    pub adapter: [u8; 8],
    /// JS_VIDEO_FORM_DMABUF only: the DRM render node's dev_t.
    pub render_node: u64,
}

/// A video track's forms, in the producer's order of preference. On an
/// offer the caller writes, zero forms offers CPU frames only, as video did
/// before forms. A consumer reads CPU-only as the one form `cpu`; reading
/// zero forms means none was one this library can import.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsVideoDescriptor {
    pub form_count: u32,
    pub reserved: u32,
    pub forms: [JsVideoForm; JS_VIDEO_MAX_FORMS],
}

impl TryFrom<&JsVideoDescriptor> for video::Descriptor {
    type Error = ();

    fn try_from(c: &JsVideoDescriptor) -> Result<Self, ()> {
        let count = usize::try_from(c.form_count).map_err(drop)?;
        let entries = c.forms.get(..count).ok_or(())?;
        let forms = entries
            .iter()
            .map(|entry| {
                let form = form(entry.form).ok_or(())?;
                let known_formats = FORMATS.iter().fold(0, |bits, (_, bit)| bits | bit);
                if entry.formats & !known_formats != 0 {
                    return Err(());
                }
                Ok(video::Offered {
                    form,
                    formats: FORMATS
                        .iter()
                        .filter(|(_, bit)| entry.formats & bit != 0)
                        .map(|(f, _)| *f)
                        .collect(),
                    // C has no absent value: a zero LUID or dev_t is none.
                    // Whether each form has its own facts and no others is
                    // the offer's check (`Descriptor::offerable`).
                    adapter: (entry.adapter != [0; 8]).then_some(entry.adapter),
                    render_node: (entry.render_node != 0).then_some(entry.render_node),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { forms })
    }
}

impl From<&video::Descriptor> for JsVideoDescriptor {
    /// Forms past JS_VIDEO_MAX_FORMS are left out; hosts offer no more.
    fn from(descriptor: &video::Descriptor) -> Self {
        let mut c = Self::default();
        for (slot, offered) in c.forms.iter_mut().zip(&descriptor.forms) {
            *slot = JsVideoForm {
                form: form_code(offered.form),
                formats: offered
                    .formats
                    .iter()
                    .map(|f| FORMATS.iter().find(|(known, _)| known == f).map_or(0, |(_, bit)| *bit))
                    .fold(0, |bits, bit| bits | bit),
                adapter: offered.adapter.unwrap_or_default(),
                render_node: offered.render_node.unwrap_or_default(),
            };
            c.form_count += 1;
        }
        c
    }
}

/// One offered track. Strings are NUL-terminated UTF-8.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsTrackOffer {
    pub id: u64,
    /// A core kind or a reverse-domain app kind.
    pub kind: *const c_char,
    pub label: *const c_char,
    /// App kinds only.
    pub descriptor: *const u8,
    pub descriptor_len: usize,
    pub direction: u32,
    pub reserved: u32,
    /// Playback only; zero otherwise.
    pub audio: JsAudioDescriptor,
    /// Video only; zero otherwise.
    pub video: JsVideoDescriptor,
}

impl Default for JsTrackOffer {
    fn default() -> Self {
        Self {
            id: 0,
            kind: ptr::null(),
            label: ptr::null(),
            descriptor: ptr::null(),
            descriptor_len: 0,
            direction: JS_TRACK_FROM_SOURCE,
            reserved: 0,
            audio: JsAudioDescriptor::default(),
            video: JsVideoDescriptor::default(),
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct JsTrackNotice {
    /// One JS_TRACK_NOTICE_* value.
    pub r#type: u32,
    pub reserved: u32,
    pub track: JsTrackOffer,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsTrackSelection {
    pub id: u64,
    pub required: u32,
    pub write: u32,
    /// Video only: one JS_VIDEO_FORM_* value, or NONE for CPU frames.
    pub form: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JsTrackAdmission {
    pub id: u64,
    /// JS_TRACK_ADMITTED or one JS_TRACK_REFUSED_* value.
    pub result: u32,
    /// An admitted video track's JS_VIDEO_FORM_* value; NONE otherwise.
    pub form: u32,
}

impl TryFrom<&JsTrackSelection> for Selected {
    type Error = ();

    fn try_from(s: &JsTrackSelection) -> Result<Self, ()> {
        Ok(Self {
            id: s.id,
            required: s.required != 0,
            write: s.write != 0,
            form: match s.form {
                JS_VIDEO_FORM_NONE => None,
                code => Some(form(code).ok_or(())?),
            },
        })
    }
}

impl From<Admission> for JsTrackAdmission {
    fn from(admission: Admission) -> Self {
        Self {
            id: admission.id,
            result: match admission.refusal {
                None => JS_TRACK_ADMITTED,
                Some(Refusal::Unknown) => JS_TRACK_REFUSED_UNKNOWN,
                Some(Refusal::Unavailable) => JS_TRACK_REFUSED_UNAVAILABLE,
                Some(Refusal::NotWritable) => JS_TRACK_REFUSED_NOT_WRITABLE,
            },
            form: admission.form.map_or(JS_VIDEO_FORM_NONE, form_code),
        }
    }
}

/// A received offer awaiting selection, with C views of its tracks.
pub struct JsHandshakeOffer {
    offered: Offered,
    peer: PeerIdentity,
    source: CString,
    _strings: Vec<CString>,
    tracks: Vec<JsTrackOffer>,
}

pub(crate) fn status(error: handshake::Error) -> JsStatus {
    match error {
        handshake::Error::Input(error) => ffi_input::status(error),
        handshake::Error::Refused { .. } => JS_STATUS_UNSUPPORTED,
        handshake::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => JS_STATUS_TIMEOUT,
        _ => JS_STATUS_ERROR,
    }
}

/// # Safety
/// `items` holds `count` live entries when `count` is non-zero.
unsafe fn items<'a, T>(items: *const T, count: usize) -> &'a [T] {
    // SAFETY: caller guarantees the entries; checked non-null.
    if count == 0 || items.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(items, count) }
    }
}

/// # Safety
/// `text` is null or a live NUL-terminated string.
unsafe fn text(text: *const c_char) -> Option<String> {
    // SAFETY: caller guarantees a live NUL-terminated string when non-null.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_str().ok().map(str::to_owned))?
}

/// A playback track's descriptor comes from `audio`, and a video track's
/// from `video`, encoded here.
///
/// # Safety
/// `track` fields reference live strings and `descriptor_len` readable bytes.
unsafe fn track(track: &JsTrackOffer) -> Option<Track> {
    // SAFETY: caller guarantees live strings.
    let kind = Kind::from(unsafe { text(track.kind) }?);
    let descriptor = match track.descriptor_len {
        0 if kind == Kind::Playback => flotilla_cbor::to_vec(&Descriptor::try_from(track.audio).ok()?, &handshake::LIMITS).ok()?,
        0 if kind == Kind::Video && track.video.form_count == 0 => Vec::new(),
        0 if kind == Kind::Video => {
            let bytes = video::Descriptor::try_from(&track.video).ok()?.encode();
            video::Descriptor::offerable(&bytes).then_some(bytes.0)?
        }
        0 => Vec::new(),
        len if track.descriptor.is_null() || len > handshake::LIMITS.max_byte_string || matches!(kind, Kind::Playback | Kind::Video) => {
            return None;
        }
        // SAFETY: caller guarantees the readable byte range.
        len => unsafe { slice::from_raw_parts(track.descriptor, len) }.to_vec(),
    };
    Some(Track {
        id: track.id,
        kind,
        direction: match track.direction {
            JS_TRACK_FROM_SOURCE => Direction::FromSource,
            JS_TRACK_TO_SOURCE => Direction::ToSource,
            JS_TRACK_BOTH => Direction::Both,
            _ => return None,
        },
        // SAFETY: as above.
        label: unsafe { text(track.label) }?,
        descriptor: Bytes(descriptor),
    })
}

/// A C view of `track` whose strings `strings` keeps alive. A playback
/// descriptor is decoded into `audio` and a video one into `video`, listing
/// only the forms this build knows; their bytes stay hidden.
fn c_track(track: &Track, strings: &mut Vec<CString>) -> Option<JsTrackOffer> {
    let (kind, label) = (CString::new(track.kind.as_str()).ok()?, CString::new(track.label.as_str()).ok()?);
    let playback = track.kind == Kind::Playback;
    let is_video = track.kind == Kind::Video;
    let view = JsTrackOffer {
        id: track.id,
        kind: kind.as_ptr(),
        label: label.as_ptr(),
        descriptor: if playback || is_video {
            ptr::null()
        } else {
            track.descriptor.0.as_ptr()
        },
        descriptor_len: if playback || is_video { 0 } else { track.descriptor.0.len() },
        direction: match track.direction {
            Direction::FromSource => JS_TRACK_FROM_SOURCE,
            Direction::ToSource => JS_TRACK_TO_SOURCE,
            Direction::Both => JS_TRACK_BOTH,
        },
        reserved: 0,
        audio: if playback {
            Descriptor::decode(&track.descriptor).ok()?.into()
        } else {
            Default::default()
        },
        video: if is_video {
            (&video::Descriptor::decode(&track.descriptor).ok()?).into()
        } else {
            Default::default()
        },
    };
    strings.extend([kind, label]);
    Some(view)
}

/// Offer the host-selected source's tracks and admit the peer's selection.
/// A non-null target authorizes input; NULL refuses any input track.
/// `out_admissions` holds `track_count` entries; `*out_admission_count` gets
/// the number written, in selection order. On success the same connection is
/// returned in `*connection`: serve CPU setup on it when a video track was
/// admitted. After basic checks the connection is consumed on failure,
/// including a required refusal (JS_STATUS_UNSUPPORTED).
///
/// # Safety
/// Pointers are valid and disjoint; `tracks` holds `track_count` live entries
/// and `playback` `playback_count` live handles; `*connection` is live and
/// exclusively owned; outputs start null and `out_notices` may be null; the
/// target is null or live until return and its executor keeps pumping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_handshake_accept_local(
    connection: *mut *mut JsLocalConnection,
    source_label: *const c_char,
    clock_domain: u32,
    tracks: *const JsTrackOffer,
    track_count: usize,
    playback: *const *const JsPlayback,
    playback_count: usize,
    authorized_input: *mut JsInputTarget,
    out_admissions: *mut JsTrackAdmission,
    out_admission_count: *mut usize,
    out_input: *mut *mut JsInputServer,
    out_affordances: *mut *mut JsAffordancesProducer,
    out_notices: *mut *mut JsTrackNotices,
) -> JsStatus {
    // SAFETY: caller supplies valid, disjoint outputs.
    let (Some(count), Some(input), Some(affordances)) = (unsafe { out_admission_count.as_mut() }, unsafe { out_input.as_mut() }, unsafe {
        out_affordances.as_mut()
    }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let clock = match clock_domain {
        JS_CLOCK_DOMAIN_UNKNOWN => ClockDomain::Unknown,
        JS_CLOCK_DOMAIN_HOST_TIME => ClockDomain::HostTime,
        _ => return JS_STATUS_INVALID_ARGUMENT,
    };
    // SAFETY: null or writable.
    let mut notices = unsafe { out_notices.as_mut() };
    if !input.is_null()
        || !affordances.is_null()
        || notices.as_ref().is_some_and(|n| !n.is_null())
        || (track_count > 0 && (tracks.is_null() || out_admissions.is_null()))
    {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: caller guarantees `track_count` live entries.
    let entries = unsafe { items(tracks, track_count) };
    // SAFETY: caller guarantees `playback_count` live handles.
    let Some(rings) = unsafe { items(playback, playback_count) }
        .iter()
        .map(|p| unsafe { p.as_ref() }.map(|p| p.0.clone()))
        .collect::<Option<Vec<_>>>()
    else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: entries reference live strings and descriptors.
    let (Some(source), Some(tracks)) = (unsafe { text(source_label) }, entries.iter().map(|t| unsafe { track(t) }).collect()) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let target = unsafe { authorized_input.as_ref() }.map(|target| target.0.clone());
    // SAFETY: the slot is valid; ownership moves exactly once.
    let Some(taken) = (unsafe { take_connection(connection) }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let JsLocalConnection { stream, peer, .. } = *taken;
    match handshake::accept(stream, &Offer { source, clock, tracks }, target, &rings) {
        Ok(accepted) => {
            for (index, admission) in accepted.admissions.iter().enumerate() {
                // SAFETY: the host refuses selections longer than its offer.
                unsafe { *out_admissions.add(index) = (*admission).into() };
            }
            *count = accepted.admissions.len();
            *input = accepted
                .input
                .map_or(ptr::null_mut(), |server| Box::into_raw(Box::new(JsInputServer { _server: server })));
            *affordances = accepted
                .affordances
                .map_or(ptr::null_mut(), |p| Box::into_raw(Box::new(JsAffordancesProducer(p))));
            if let Some(out) = notices.as_mut() {
                emit(out, JsTrackNotices(accepted.notices));
            }
            // SAFETY: take_connection nulled this valid slot above.
            unsafe {
                restore_connection(
                    connection,
                    JsLocalConnection {
                        stream: accepted.media,
                        peer,
                        video_bell: accepted.video_bell,
                    },
                )
            };
            JS_STATUS_OK
        }
        Err(error) => status(error),
    }
}

/// Receive the source's offer on a connection from `js_local_connect`. After
/// basic checks the connection moves into `*out_offer` (nulled on success and
/// consumed on failure). The five-second bound covers the selection too.
///
/// # Safety
/// `*connection` is live and exclusively owned; `out_offer` is writable,
/// disjoint and starts null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_handshake_connect_local(
    connection: *mut *mut JsLocalConnection,
    out_offer: *mut *mut JsHandshakeOffer,
) -> JsStatus {
    // SAFETY: caller supplies valid output storage.
    let Some(out) = (unsafe { out_offer.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: the slot is valid; ownership moves exactly once.
    let Some(taken) = (unsafe { take_connection(connection) }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let JsLocalConnection { stream, peer, .. } = *taken;
    let offered = match handshake::connect(stream) {
        Ok(offered) => offered,
        Err(error) => return status(error),
    };
    let Ok(source) = CString::new(offered.offer().source.as_str()) else {
        return JS_STATUS_ERROR;
    };
    let mut strings = Vec::new();
    let Some(tracks) = offered.offer().tracks.iter().map(|t| c_track(t, &mut strings)).collect() else {
        return JS_STATUS_ERROR;
    };
    *out = Box::into_raw(Box::new(JsHandshakeOffer {
        offered,
        peer,
        source,
        _strings: strings,
        tracks,
    }));
    JS_STATUS_OK
}

/// Borrow the offer's source label and tracks, valid until the offer is
/// selected or destroyed, and copy its JS_CLOCK_DOMAIN_* value.
///
/// # Safety
/// `offer` is live; outputs are writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_handshake_offer_describe(
    offer: *const JsHandshakeOffer,
    out_source_label: *mut *const c_char,
    out_clock_domain: *mut u32,
    out_tracks: *mut *const JsTrackOffer,
    out_track_count: *mut usize,
) -> JsStatus {
    // SAFETY: caller supplies live, disjoint pointers.
    let (Some(offer), Some(source), Some(clock), Some(tracks), Some(count)) = (
        unsafe { offer.as_ref() },
        unsafe { out_source_label.as_mut() },
        unsafe { out_clock_domain.as_mut() },
        unsafe { out_tracks.as_mut() },
        unsafe { out_track_count.as_mut() },
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    *source = offer.source.as_ptr();
    *clock = offer.offered.offer().clock as u32;
    *tracks = offer.tracks.as_ptr();
    *count = offer.tracks.len();
    JS_STATUS_OK
}

/// Select tracks; `input_mode` is one JS_INPUT_MODE_* value, or zero when no
/// input track is selected. `out_admissions` receives `count` entries in
/// selection order. On success the media connection is returned in
/// `*out_connection` for CPU setup, and channels for admitted input and
/// affordances tracks in their outputs. `*out_input_status` is EMPTY without
/// input, OK with an admitted client, or an optional input's clean admission
/// rejection. After basic checks the offer is consumed and nulled on every
/// outcome; a required refusal fails with that status or JS_STATUS_UNSUPPORTED.
/// `out_playback` (`count` entries), `out_doorbell` and `out_tracks` may be
/// null to decline them.
///
/// # Safety
/// `*offer` is live and exclusively owned; `selections` holds `count` entries;
/// outputs are writable, disjoint and handle outputs start null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_handshake_select(
    offer: *mut *mut JsHandshakeOffer,
    selections: *const JsTrackSelection,
    count: usize,
    input_mode: u32,
    out_admissions: *mut JsTrackAdmission,
    out_connection: *mut *mut JsLocalConnection,
    out_input: *mut *mut JsInputClient,
    out_input_status: *mut JsStatus,
    out_affordances: *mut *mut JsAffordancesHost,
    out_playback: *mut *mut JsPlaybackRing,
    out_doorbell: *mut *mut JsPlaybackDoorbell,
    out_tracks: *mut *mut JsTracks,
) -> JsStatus {
    // SAFETY: null or writable, disjoint outputs.
    let (mut doorbell_out, mut tracks_out) = (unsafe { out_doorbell.as_mut() }, unsafe { out_tracks.as_mut() });
    // SAFETY: caller supplies valid, disjoint outputs.
    let (Some(slot), Some(connection), Some(input), Some(input_status), Some(affordances)) = (
        unsafe { offer.as_mut() },
        unsafe { out_connection.as_mut() },
        unsafe { out_input.as_mut() },
        unsafe { out_input_status.as_mut() },
        unsafe { out_affordances.as_mut() },
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if slot.is_null()
        || !connection.is_null()
        || !input.is_null()
        || !affordances.is_null()
        || doorbell_out.as_ref().is_some_and(|d| !d.is_null())
        || tracks_out.as_ref().is_some_and(|t| !t.is_null())
        || (count > 0 && (selections.is_null() || out_admissions.is_null()))
    {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: checked non-null; the caller owns this live offer exclusively.
    let tracks = &unsafe { &**slot }.offered.offer().tracks;
    // SAFETY: caller guarantees `count` entries.
    let Ok(selection) = unsafe { items(selections, count) }
        .iter()
        .map(Selected::try_from)
        .collect::<Result<Vec<_>, _>>()
    else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let input_selected = selection
        .iter()
        .any(|s| tracks.iter().any(|t| t.id == s.id && t.kind == Kind::Input));
    // Without input selected the mode is unused.
    let Some(mode) = ffi_input::mode(input_mode).or((!input_selected && input_mode == 0).then_some(Mode::Cooperative)) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: this API allocated the box; ownership moves exactly once.
    let JsHandshakeOffer { offered, peer, .. } = *unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) };
    *input_status = JS_STATUS_EMPTY;
    match offered.select(&selection, mode) {
        Ok(connected) => {
            for (index, admission) in connected.admissions.iter().enumerate() {
                // SAFETY: the reply answers exactly `count` selections.
                unsafe { *out_admissions.add(index) = (*admission).into() };
            }
            *input_status = connected.input_error.map_or(
                if connected.input.is_some() { JS_STATUS_OK } else { JS_STATUS_EMPTY },
                ffi_input::status,
            );
            *input = connected
                .input
                .map_or(ptr::null_mut(), |c| Box::into_raw(Box::new(JsInputClient(c))));
            *affordances = connected
                .affordances
                .map_or(ptr::null_mut(), |h| Box::into_raw(Box::new(JsAffordancesHost(h))));
            if !out_playback.is_null() {
                let mut rings = connected.playback.into_iter().peekable();
                for (index, selected) in selection.iter().enumerate() {
                    let ring = rings.next_if(|r| r.id() == selected.id);
                    let ring = ring.map_or(ptr::null_mut(), |r| Box::into_raw(Box::new(JsPlaybackRing(r))));
                    // SAFETY: the caller supplies `count` writable entries.
                    unsafe { *out_playback.add(index) = ring };
                }
            }
            if let (Some(out), Some(doorbell)) = (doorbell_out.as_mut(), connected.doorbell) {
                emit(out, JsPlaybackDoorbell(doorbell));
            }
            if let Some(out) = tracks_out.as_mut() {
                emit(out, JsTracks(connected.tracks, None, Vec::new()));
            }
            *connection = Box::into_raw(Box::new(JsLocalConnection {
                stream: connected.media,
                peer,
                video_bell: None,
            }));
            JS_STATUS_OK
        }
        Err(error) => status(error),
    }
}

/// Abandon an offer without selecting, closing its connection.
///
/// # Safety
/// `offer` is null or points to null or a live, exclusively owned offer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_handshake_offer_destroy(offer: *mut *mut JsHandshakeOffer) {
    // SAFETY: caller guarantees a valid slot; ownership moves exactly once.
    if let Some(slot) = unsafe { offer.as_mut() }
        && !slot.is_null()
    {
        drop(unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) });
    }
}

/// A host's notices and late selections for one incarnation.
pub struct JsTrackNotices(Notices);

/// A consumer's tracks channel, and its last notice with that view's strings.
pub struct JsTracks(Tracks, Option<Notice>, Vec<CString>);

destroy!(js_track_notices_destroy: JsTrackNotices, js_tracks_destroy: JsTracks);

/// Validation failures of the host's own edits are argument errors.
fn edit(result: Result<(), handshake::Error>) -> JsStatus {
    match result {
        Ok(()) => JS_STATUS_OK,
        Err(handshake::Error::Protocol(_)) => JS_STATUS_INVALID_ARGUMENT,
        Err(error) => status(error),
    }
}

/// # Safety
/// `notices` is live with serialized calls; `track` references live strings
/// and bytes; `playback` is null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_track_notices_add(
    notices: *mut JsTrackNotices,
    track: *const JsTrackOffer,
    playback: *const JsPlayback,
) -> JsStatus {
    // SAFETY: caller supplies valid pointers and live track fields.
    let (Some(notices), Some(Some(track))) = (
        unsafe { notices.as_mut() },
        unsafe { track.as_ref() }.map(|t| unsafe { self::track(t) }),
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: null or live.
    edit(notices.0.add(track, unsafe { playback.as_ref() }.map(|p| p.0.clone())))
}

/// # Safety
/// As [`js_track_notices_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_track_notices_update(notices: *mut JsTrackNotices, track: *const JsTrackOffer) -> JsStatus {
    // SAFETY: as above.
    let (Some(notices), Some(Some(track))) = (
        unsafe { notices.as_mut() },
        unsafe { track.as_ref() }.map(|t| unsafe { self::track(t) }),
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    edit(notices.0.update(track))
}

/// # Safety
/// `notices` is live with serialized calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_track_notices_remove(notices: *mut JsTrackNotices, id: u64) -> JsStatus {
    // SAFETY: as above.
    let Some(notices) = (unsafe { notices.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    edit(notices.0.remove(id))
}

/// OK when a late selection was answered, EMPTY if none started in time.
///
/// # Safety
/// `notices` is live with serialized calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_track_notices_serve(notices: *mut JsTrackNotices, timeout_ms: u32) -> JsStatus {
    // SAFETY: as above.
    let Some(notices) = (unsafe { notices.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    match notices.0.serve(Duration::from_millis(timeout_ms.into())) {
        Ok(true) => JS_STATUS_OK,
        Ok(false) => JS_STATUS_EMPTY,
        Err(error) => status(error),
    }
}

/// The next notice, borrowed until the next call on `tracks`; EMPTY if none
/// arrives within `timeout_ms`.
///
/// # Safety
/// `tracks` is live with serialized calls; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_tracks_next(tracks: *mut JsTracks, timeout_ms: u32, out: *mut JsTrackNotice) -> JsStatus {
    // SAFETY: caller supplies valid pointers.
    let (Some(JsTracks(tracks, last, strings)), Some(out)) = (unsafe { tracks.as_mut() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let notice = match tracks.next(Duration::from_millis(timeout_ms.into())) {
        Ok(Some(notice)) => last.insert(notice),
        Ok(None) => return JS_STATUS_EMPTY,
        Err(error) => return status(error),
    };
    strings.clear();
    let (r#type, track) = match notice {
        Notice::Added { track } => (JS_TRACK_NOTICE_ADDED, c_track(track, strings)),
        Notice::Updated { track } => (JS_TRACK_NOTICE_UPDATED, c_track(track, strings)),
        Notice::Removed { id } => (
            JS_TRACK_NOTICE_REMOVED,
            Some(JsTrackOffer {
                id: *id,
                ..Default::default()
            }),
        ),
    };
    let Some(track) = track else {
        return JS_STATUS_ERROR;
    };
    *out = JsTrackNotice {
        r#type,
        reserved: 0,
        track,
    };
    JS_STATUS_OK
}

/// # Safety
/// `tracks` is live with serialized calls; pointers are valid and disjoint;
/// handle outputs start null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_tracks_select(
    tracks: *mut JsTracks,
    selection: *const JsTrackSelection,
    out_admission: *mut JsTrackAdmission,
    out_position: *mut u32,
    out_ring: *mut *mut JsPlaybackRing,
    out_doorbell: *mut *mut JsPlaybackDoorbell,
) -> JsStatus {
    // SAFETY: caller supplies valid, disjoint pointers.
    let (Some(tracks), Some(selection), Some(admission), Some(position), Some(ring), Some(doorbell)) = (
        unsafe { tracks.as_mut() },
        unsafe { selection.as_ref() },
        unsafe { out_admission.as_mut() },
        unsafe { out_position.as_mut() },
        unsafe { out_ring.as_mut() },
        unsafe { out_doorbell.as_mut() },
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let Ok(selection) = Selected::try_from(selection) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !ring.is_null() || !doorbell.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    match tracks.0.select(selection) {
        Ok(late) => {
            *admission = late.admission.into();
            *position = late.position as u32;
            if let Some(r) = late.playback {
                emit(ring, JsPlaybackRing(r));
            }
            if let Some(d) = late.doorbell {
                emit(doorbell, JsPlaybackDoorbell(d));
            }
            JS_STATUS_OK
        }
        Err(error) => status(error),
    }
}
