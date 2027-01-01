#ifndef JACKSTAY_HANDSHAKE_H
#define JACKSTAY_HANDSHAKE_H
#include "jackstay_input.h"
#include "jackstay_affordances.h"
#include "jackstay_audio.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Handshake v3 on one host-selected Local Endpoint connection, before media
 * setup on the same connection. The source offers its tracks, the consumer
 * selects some as optional or required (requesting to write tracks that flow
 * toward the source; input always requests it), and the host admits them.
 * Admitted input and affordances tracks each get their own channel; an
 * admitted video track is carried by this connection, which continues into
 * the setup of the video form selected (CPU setup for JS_VIDEO_FORM_CPU) and
 * keeps the consumer's kernel identity. A required refusal closes setup on both
 * sides (JS_STATUS_UNSUPPORTED); optional refusals are reported per track.
 * Admitted video and playback tracks share one doorbell (jackstay_audio.h),
 * and each playback track maps a read-only ring. Offers, selections,
 * admissions and notices are typed here; their wire encoding never crosses
 * the ABI. Messages are at most 64 KiB, app-kind descriptors at most 4 KiB.
 *
 * Calls block within a five-second bound from accept/connect to admission
 * (input admission adds its own five seconds): run them on a worker. POSIX
 * callers holding a connected socket use js_local_connection_adopt first. */

/* Track kinds: these core kinds, or a reverse-domain app kind such as
 * "org.example.cue" whose descriptor is opaque. Skip kinds you do not know. */
#define JS_TRACK_KIND_VIDEO "video"
#define JS_TRACK_KIND_INPUT "input"
#define JS_TRACK_KIND_AFFORDANCES "affordances"
#define JS_TRACK_KIND_PLAYBACK "playback"

#define JS_TRACK_FROM_SOURCE 0u
#define JS_TRACK_TO_SOURCE 1u
#define JS_TRACK_BOTH 2u

#define JS_TRACK_ADMITTED 0u
#define JS_TRACK_REFUSED_UNKNOWN 1u     /* no offered track has this id */
#define JS_TRACK_REFUSED_UNAVAILABLE 2u /* withheld, e.g. input without authority */
#define JS_TRACK_REFUSED_NOT_WRITABLE 3u /* write requested on a from-source track */

/* Video forms: how a video track's frames reach a consumer
 * (docs/design/native-video-tracks.md). NONE on a selection asks for CPU
 * frames; on an admission it means the track is not admitted video. */
#define JS_VIDEO_FORM_NONE 0u
#define JS_VIDEO_FORM_CPU 1u
#define JS_VIDEO_FORM_D3D11 2u
#define JS_VIDEO_FORM_IOSURFACE 3u
#define JS_VIDEO_FORM_DMABUF 4u

#define JS_VIDEO_FORMAT_BGRA8 (1u << 0)
#define JS_VIDEO_FORMAT_RGBA8 (1u << 1)

#define JS_VIDEO_MAX_FORMS 8u

/* One offered form. formats is JS_VIDEO_FORMAT_* bits, zero when the form's
 * own setup settles the format (as CPU setup does). adapter is the D3D11
 * adapter's LUID, required for D3D11 and zero otherwise; render_node is the
 * DRM render node's dev_t, required for dmabuf and zero otherwise. */
typedef struct js_video_form {
  uint32_t form; /* JS_VIDEO_FORM_*, not NONE */
  uint32_t formats;
  uint8_t adapter[8];
  uint64_t render_node;
} js_video_form;

/* A video track's forms, in the producer's order of preference, each at most
 * once. On an offer the caller writes, zero forms offers CPU frames only, as
 * video did before forms. A consumer sees only the forms this library knows:
 * CPU-only arrives as the one form JS_VIDEO_FORM_CPU, and zero forms means the
 * track offers none this library can import. */
typedef struct js_video_descriptor {
  uint32_t form_count;
  uint32_t reserved;
  js_video_form forms[JS_VIDEO_MAX_FORMS];
} js_video_descriptor;

/* Track ids are stable and never reused within a publication. Strings are
 * NUL-terminated UTF-8. Only app kinds have (opaque) descriptor bytes; a
 * playback track is described by audio and a video track by video (since
 * ABI 0.22), which other kinds leave zero. */
typedef struct js_track_offer {
  uint64_t id;
  const char *kind;
  const char *label;
  const uint8_t *descriptor;
  size_t descriptor_len;
  uint32_t direction; /* JS_TRACK_FROM_SOURCE, _TO_SOURCE or _BOTH */
  uint32_t reserved;
  js_audio_descriptor audio;
  js_video_descriptor video;
} js_track_offer;

/* form is video only: one of the track's offered JS_VIDEO_FORM_* values, or
 * NONE for CPU frames. A form the track does not offer is refused
 * UNAVAILABLE; a form on another kind fails the selection. */
typedef struct js_track_selection {
  uint64_t id;
  uint32_t required; /* 0 or 1 */
  uint32_t write;    /* 0 or 1 */
  uint32_t form;
  uint32_t reserved;
} js_track_selection;

/* form is an admitted video track's JS_VIDEO_FORM_* value, NONE otherwise.
 * It is the form selected, except from a host that predates forms, which
 * serves JS_VIDEO_FORM_CPU. */
typedef struct js_track_admission {
  uint64_t id;
  uint32_t result; /* JS_TRACK_ADMITTED or JS_TRACK_REFUSED_* */
  uint32_t form;
} js_track_admission;

#define JS_TRACK_NOTICE_ADDED 1u
#define JS_TRACK_NOTICE_REMOVED 2u /* only track.id is set */
#define JS_TRACK_NOTICE_UPDATED 3u /* same id and selection, new label or descriptor */

typedef struct js_track_notice {
  uint32_t type; /* JS_TRACK_NOTICE_* */
  uint32_t reserved;
  js_track_offer track;
} js_track_notice;

typedef struct js_handshake_offer js_handshake_offer;
typedef struct js_track_notices js_track_notices;
typedef struct js_tracks js_tracks;

/* Source host. clock_domain is the one JS_CLOCK_DOMAIN_* of every track's
 * timestamps. Offer at most one input and one affordances track, and up to
 * 64 playback tracks, each with its js_playback in playback. A non-NULL
 * target authorizes this peer's input on it; NULL refuses input tracks. The
 * target stays live until return; its executor keeps pumping. out_admissions
 * holds track_count entries and receives *out_admission_count of them in
 * selection order. On success the same connection returns in *connection:
 * serve the admitted video form's setup on it when a video track was
 * admitted: for JS_VIDEO_FORM_CPU, js_cpu_producer_serve_local, which rings
 * the doorbell's video bit. After basic checks
 * the connection is consumed on failure. Returned servers own workers; they
 * are not proof of input admission. *out_notices, NULL to decline, sends
 * notices and serves late selections; it also holds the playback doorbell,
 * so retain it for the incarnation's lifetime. */
js_status js_handshake_accept_local(js_local_connection **connection, const char *source_label,
                                    uint32_t clock_domain, const js_track_offer *tracks, size_t track_count,
                                    js_playback *const *playback, size_t playback_count,
                                    js_input_target *authorized_input,
                                    js_track_admission *out_admissions, size_t *out_admission_count,
                                    js_input_server **out_input,
                                    js_affordances_producer **out_affordances,
                                    js_track_notices **out_notices);

/* Consumer: read the offer on a connection from js_local_connect, whose
 * server was verified. After basic checks *connection moves into *out_offer
 * (and is consumed on failure). */
js_status js_handshake_connect_local(js_local_connection **connection, js_handshake_offer **out_offer);
/* Borrowed until the offer is selected or destroyed. */
js_status js_handshake_offer_describe(const js_handshake_offer *offer, const char **out_source_label,
                                      uint32_t *out_clock_domain, const js_track_offer **out_tracks,
                                      size_t *out_track_count);
/* input_mode is one JS_INPUT_MODE_* value, or 0 when no input track is
 * selected. out_admissions receives count entries in selection order. On
 * success the media connection is in *out_connection, ready for the
 * admitted video form's setup (js_acquisition_cpu_connection_create_local
 * for JS_VIDEO_FORM_CPU). *out_input_status is EMPTY
 * without input, OK with an admitted client, or an optional input's clean
 * admission rejection (e.g. DRAINING when busy). After basic checks *offer is
 * consumed and nulled on every outcome; no handles escape a failure. Media and
 * channel lifetimes stay independent: close/poll/destroy input when
 * abandoning the source. These optional outputs may be NULL to decline:
 * out_playback receives count entries, the read-only ring of each admitted
 * playback track at its selection position and NULL elsewhere;
 * *out_doorbell is set when video or playback was admitted (video since
 * ABI 0.19); *out_tracks receives
 * notices and makes late selections. */
js_status js_handshake_select(js_handshake_offer **offer, const js_track_selection *selections,
                              size_t count, uint32_t input_mode, js_track_admission *out_admissions,
                              js_local_connection **out_connection, js_input_client **out_input,
                              js_status *out_input_status, js_affordances_host **out_affordances,
                              js_playback_ring **out_playback, js_playback_doorbell **out_doorbell,
                              js_tracks **out_tracks);
/* Abandon an unselected offer, closing its connection. NULL is harmless. */
void js_handshake_offer_destroy(js_handshake_offer **offer);

/* Tracks while attached, on the incarnation's tracks channel. Calls on one
 * handle are serialized; they block up to timeout_ms (0 polls) or the
 * five-second setup bound once a message starts. Any failure ends the
 * channel: destroy the handle.
 *
 * Host: offer a playback (with its js_playback) or app-kind track under a
 * new id; update its label or descriptor (a playback descriptor must still
 * fit its ring: reconfigure the writer first); withdraw it. Consumers keep
 * a removed track's ring until they destroy it. */
js_status js_track_notices_add(js_track_notices *notices, const js_track_offer *track,
                               const js_playback *playback);
js_status js_track_notices_update(js_track_notices *notices, const js_track_offer *track);
js_status js_track_notices_remove(js_track_notices *notices, uint64_t id);
/* Answer one late selection if it starts within timeout_ms: OK, or EMPTY if
 * none did. Fails once the consumer has gone. */
js_status js_track_notices_serve(js_track_notices *notices, uint32_t timeout_ms);
void js_track_notices_destroy(js_track_notices **notices);

/* Consumer: the next notice (OK) or EMPTY if none arrives within timeout_ms.
 * Its strings are borrowed until the next call on this handle. */
js_status js_tracks_next(js_tracks *tracks, uint32_t timeout_ms, js_track_notice *out);
/* Select one offered playback or app-kind track late, without disturbing
 * other selections; the host must be serving. *out_position is the doorbell
 * hint bit (mod 64). An admitted playback track's ring is in *out_ring, and
 * brings *out_doorbell if the incarnation has none yet. Handle outputs start
 * NULL. Notices that arrive first stay queued for js_tracks_next. */
js_status js_tracks_select(js_tracks *tracks, const js_track_selection *selection,
                           js_track_admission *out_admission, uint32_t *out_position,
                           js_playback_ring **out_ring, js_playback_doorbell **out_doorbell);
void js_tracks_destroy(js_tracks **tracks);

#ifdef __cplusplus
}
#endif
#endif
