#ifndef JACKSTAY_H
#define JACKSTAY_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * ABI version this header describes, as (major << 16) | minor. Compare
 * against js_abi_version() from the linked library at startup: a major
 * mismatch is incompatible; a larger library minor is compatible (additions
 * arrive as new functions and new attach-stream operations, never as changes
 * to existing struct layouts — those are pinned by the _Static_asserts
 * below).
 *
 * Major 0 means pre-stabilization: layouts may still change freely, with a
 * minor bump as the only signal. Require an exact version match at major 0. The 1.0 stamp waits until an external
 * consumer needs the stability promise.
 */
#define JS_ABI_VERSION_MAJOR 0
#define JS_ABI_VERSION_MINOR 23
#define JS_ABI_VERSION ((uint32_t)((JS_ABI_VERSION_MAJOR << 16) | JS_ABI_VERSION_MINOR))

uint32_t js_abi_version(void);

#define JS_STATUS_OK 0
#define JS_STATUS_EMPTY 1
#define JS_STATUS_INVALID_ARGUMENT 2
#define JS_STATUS_ERROR 3
#define JS_STATUS_TIMEOUT 4
#define JS_STATUS_CLOSED 5
#define JS_STATUS_UNSUPPORTED 6
#define JS_STATUS_INVALID_STATE 7
#define JS_STATUS_HOLDING_LIMIT 8
#define JS_STATUS_RECONFIGURATION 9
#define JS_STATUS_MISS 10
#define JS_STATUS_GAP 11
#define JS_STATUS_CANCELLED 12
#define JS_STATUS_STALE 13
#define JS_STATUS_DRAINING 14
#define JS_STATUS_DROPPED 15
#define JS_STATUS_PAUSED_CAPACITY 16
#define JS_STATUS_CAPACITY 17
#define JS_STATUS_RECOVERY_REQUIRED 18
#define JS_STATUS_ADDRESS_IN_USE 19
#define JS_STATUS_UNTRUSTED_PEER 20
/* ABI 0.10: a D3D11 producer refused a consumer device on another adapter. */
#define JS_STATUS_ADAPTER_MISMATCH 21

#define JS_SOURCE_KIND_WINDOW 1
#define JS_SOURCE_KIND_DISPLAY 2
#define JS_SOURCE_KIND_SURFACE 3

#define JS_TRACK_TYPE_VIDEO 1

#define JS_PIXEL_FORMAT_UNKNOWN 0
#define JS_PIXEL_FORMAT_BGRA8_UNORM 1
#define JS_PIXEL_FORMAT_RGBA8_UNORM 2

/* A publication's clock domain, declared once in its offer. Host time is the
 * platform monotonic clock in ns: Linux CLOCK_MONOTONIC, macOS
 * CLOCK_UPTIME_RAW (mach_absolute_time), Windows QPC. */
#define JS_CLOCK_DOMAIN_UNKNOWN 0
#define JS_CLOCK_DOMAIN_HOST_TIME 3

#define JS_COLOR_SPACE_UNKNOWN 0
#define JS_COLOR_SPACE_SRGB 1

#define JS_FRAME_SYNC_UNKNOWN 0
#define JS_FRAME_SYNC_CPU_COPY_COMPLETE 1
#define JS_FRAME_SYNC_SCK_SAMPLE_READY 2
#define JS_FRAME_SYNC_NATIVE_TIMELINE 3

#define JS_DAMAGE_UNKNOWN 0
#define JS_DAMAGE_FULL_FRAME 1
#define JS_DAMAGE_NONE 2
#define JS_DAMAGE_INLINE_RECTS 3
#define JS_DAMAGE_SIDECAR_RECTS 4

#define JS_EVENT_PRODUCER_STARTED 1
#define JS_EVENT_SOURCE_REGISTERED 2
#define JS_EVENT_SOURCE_UPDATED 3
#define JS_EVENT_TRACK_REGISTERED 4
#define JS_EVENT_TRACK_UPDATED 5
#define JS_EVENT_SOURCE_UNREGISTERED 6
#define JS_EVENT_PRODUCER_STOPPED 7

typedef int32_t js_status;
typedef uint64_t js_source_id;
typedef uint64_t js_track_id;

/* An owned OS setup object: a file descriptor on POSIX, a HANDLE on Windows.
 * Consumed slots are set to JS_OS_OBJECT_NONE. */
#if defined(_WIN32)
typedef void *js_os_object;
#define JS_OS_OBJECT_NONE ((js_os_object)0)
#else
typedef int32_t js_os_object;
#define JS_OS_OBJECT_NONE ((js_os_object)-1)
#endif

/* ABI 0.9 Local Endpoints (Wheelhouse ADR 0011): a logical address (scope,
 * name, transport kind) rendered per platform, never a caller-supplied path:
 * <runtime>/jackstay-<uid>/<name>.sock on POSIX, or
 * \\.\pipe\jackstay.<user SID>[.s<session>].<name> on Windows (named pipes with a
 * protected SYSTEM+user DACL, or the logon SID for SESSION scope; remote
 * clients rejected; first-instance creation). Names are 1..64 of [A-Za-z0-9._-]
 * and do not start with '.'. SESSION equals USER where there is no session.
 *
 * A host creates a listener and accepts connections carrying the kernel's view
 * of the peer (PID, user, Windows session); it still authorizes each peer and
 * selects the source. A client connects and the library verifies the server
 * runs as the current user (and session, for SESSION scope) before returning.
 * A connection is then consumed by exactly one *_local setup call: CPU setup,
 * the track handshake (which hands it back for CPU setup) or input. These are the
 * Windows setup entry points; the fd-taking calls remain for POSIX callers.
 * Setup is blocking: run it off GUI/input threads. */
#define JS_ENDPOINT_SCOPE_USER 1u
#define JS_ENDPOINT_SCOPE_SESSION 2u
#define JS_ENDPOINT_TRANSPORT_LOCAL_STREAM 1u

typedef struct js_local_endpoint {
  uint32_t scope;     /* JS_ENDPOINT_SCOPE_* */
  uint32_t transport; /* JS_ENDPOINT_TRANSPORT_LOCAL_STREAM; others UNSUPPORTED */
  const char *name;   /* UTF-8, copied during the call */
} js_local_endpoint;

typedef struct js_peer_identity {
  uint32_t pid;
  uint32_t session;     /* Windows session ID when has_session */
  uint32_t has_session;
  uint32_t reserved;
  char user[192];       /* NUL-terminated: user SID string, or decimal UID */
} js_peer_identity;

typedef struct js_local_listener js_local_listener;
typedef struct js_local_connection js_local_connection;

/* The platform address, NUL-terminated, for diagnostics. CAPACITY: too short. */
js_status js_local_endpoint_render(const js_local_endpoint *endpoint, char *out, size_t len);
/* ADDRESS_IN_USE: the endpoint (on Windows, any pipe of that name) exists; it
 * is never shared or taken over. *out starts NULL. */
js_status js_local_listener_create(const js_local_endpoint *endpoint, js_local_listener **out);
/* Blocks for one client. UNTRUSTED_PEER: the client could not be identified or
 * is in another Windows session on a SESSION endpoint; it was disconnected and
 * the listener stays usable. CANCELLED after cancel. Accept and cancel may
 * overlap; destroy only after both return. *out starts NULL. */
js_status js_local_listener_accept(const js_local_listener *listener, js_local_connection **out);
void js_local_listener_cancel(const js_local_listener *listener);
void js_local_listener_destroy(js_local_listener **listener);
/* Connects and verifies the server (UNTRUSTED_PEER otherwise). Waits up to five
 * seconds for a busy endpoint (TIMEOUT). *out starts NULL. */
js_status js_local_connect(const js_local_endpoint *endpoint, js_local_connection **out);
js_status js_local_connection_peer(const js_local_connection *connection, js_peer_identity *out);
#if defined(__unix__) || defined(__APPLE__)
/* Adopt a connected Unix stream socket whose peer the caller has verified, for
 * the calls that take a connection. After basic checks *fd is consumed and set
 * to -1 on every outcome. *out starts NULL. */
js_status js_local_connection_adopt(int32_t *fd, js_local_connection **out);
#endif
/* OK while the peer holds its end, CLOSED after; never consumes bytes. */
js_status js_local_connection_alive(const js_local_connection *connection);
/* ABI 0.11: a host's own exchange on an unconsumed connection before the setup
 * call that consumes it, for example presenting a host-issued attach token
 * and reading the host's reply. Jackstay adds no framing and interprets no
 * bytes. Each call returns within timeout_ms (nonzero) in total, however the
 * peer paces its bytes; run them off GUI/input threads. write sends all len
 * bytes. read_until reads one byte at a time up to and including the first
 * delimiter, so no later byte (such as the start of setup) is consumed;
 * *out_len counts the bytes stored, delimiter included. CLOSED: the peer
 * closed first. TIMEOUT: the time ran out. CAPACITY: no delimiter within
 * capacity bytes. After any failure the stream position is unknown: destroy
 * the connection. */
js_status js_local_connection_write(js_local_connection *connection, const uint8_t *data, size_t len,
                                    uint32_t timeout_ms);
js_status js_local_connection_read_until(js_local_connection *connection, uint8_t delimiter, uint8_t *out,
                                         size_t capacity, size_t *out_len, uint32_t timeout_ms);
/* Closes an unconsumed connection; NULL and *connection=NULL are harmless. */
void js_local_connection_destroy(js_local_connection **connection);


#if defined(__unix__) || defined(__APPLE__) || defined(_WIN32)
/* Common acquisition ownership (shared arena). Import a host's CPU grant,
 * or transfer an admitted Rust ArenaConsumer via JsAcquisitionConsumer::into_raw.
 * Serialize calls on a consumer. Frame handles are independent owners and may
 * outlive it. Never copy ownership, fork mappings, or call through stale handles.
 */
typedef struct js_acquisition_consumer js_acquisition_consumer;
typedef struct js_acquired_frame js_acquired_frame;
typedef struct js_acquisition_cancellation js_acquisition_cancellation;
typedef struct js_acquisition_release_timeline js_acquisition_release_timeline;

#define JS_ACQUIRE_LATEST 1
#define JS_ACQUIRE_NEXT 2
#define JS_ACQUIRE_EXACT 3
#define JS_WAIT_DATA 1
#define JS_WAIT_CAPACITY 2
#define JS_WAIT_ALL 3
#define JS_ACQUISITION_WAIT_INFINITE UINT64_MAX

/* Same repr(C) descriptor used by Rust FrameLease. Remains immutable and valid
 * even when publication history expires or a new configuration is installed. */
typedef struct js_acquired_frame_descriptor {
  uint64_t cursor;
  uint64_t sequence;
  uint64_t timestamp_ns; /* host time; producers stamp 0 at publish */
  uint64_t config_generation;
  uint64_t pool_id;
  uint64_t payload_offset;
  uint64_t payload_len;
  uint64_t modifier;
  uint64_t fence_id;
  uint64_t fence_value;
  uint64_t damage_base_sequence;
  uint64_t producer_drop_count;
  uint32_t width;
  uint32_t height;
  uint32_t stride;
  uint32_t pixel_format;
  uint32_t slot_id;
  uint32_t color_space;
  uint32_t sync_kind;
  uint32_t payload_kind;
  uint32_t damage_kind;
  uint32_t dropped_before_publish;
  uint32_t flags;
  uint32_t reserved;
} js_acquired_frame_descriptor;

typedef struct js_acquisition_range {
  uint64_t first;
  uint64_t last;
} js_acquisition_range;

typedef struct js_acquisition_events {
  uint64_t data_cursor;
  uint64_t capacity_epoch;
  uint64_t reconfiguration_epoch;
  uint32_t closed;
  uint32_t reserved;
} js_acquisition_events;

/* A CPU grant's setup metadata, as CPU setup received it. */
typedef struct js_cpu_grant_descriptor {
  uint64_t version;
  uint64_t generation;
  uint64_t drain_timeout_ns;
  uint64_t incarnation;
  uint64_t payload_capacity;
  uint64_t resource_map_len;
  uint64_t control_map_len;
  uint64_t claim_map_len;
  uint8_t arena_scope[16];
  uint8_t claim_scope[16];
  uint32_t mapping_slot;
  uint32_t resources;
  uint32_t history;
  uint32_t holding;
  uint32_t recipient_pid;
} js_cpu_grant_descriptor;

/* A CPU replacement offer's setup metadata. */
typedef struct js_cpu_configuration_descriptor {
  uint64_t version;
  uint64_t generation;
  uint64_t incarnation;
  uint64_t payload_capacity;
  uint64_t resource_map_len;
  uint8_t arena_scope[16];
  uint8_t claim_scope[16];
  uint32_t recipient_pid;
  uint32_t mapping_slot;
  uint32_t resources;
  uint32_t history;
} js_cpu_configuration_descriptor;

/* Import a CPU grant descriptor and its six owned setup objects (FDs; on Windows
 * HANDLEs owned by this process). The trusted producer must follow Jackstay's
 * shared-memory protocol and bind the grant to this PID. Grants are single-use:
 * no replay, forwarding, fork or retained transport copies. *out must start
 * NULL. Invalid pointers, occupied outputs or invalid/duplicate objects reject
 * without transfer. Once these argument checks pass, all six are consumed and
 * set to JS_OS_OBJECT_NONE, including on an inconsistent descriptor or failed
 * mapping. Import CPU grants only; native resources require the backend setup
 * that retains their handles with leases. */
js_status js_acquisition_import_cpu(const js_cpu_grant_descriptor *descriptor, js_os_object fds[6],
                                   js_acquisition_consumer **out);
/* Install a configuration descriptor plus its two owned resource/payload objects on
 * this already admitted consumer. The same single-use, no-fork and no-extra-copy
 * rules apply. Invalid pointers or invalid/duplicate objects reject without
 * transfer. After basic validation both objects are consumed and set to
 * JS_OS_OBJECT_NONE on every outcome. OK installs it; STALE disposes a valid
 * superseded offer so the host can offer the current generation. Contradictory
 * mappings remain ERROR. Existing frame handles keep their original storage and
 * holding credit. */
js_status js_acquisition_install_cpu_configuration(js_acquisition_consumer *,
                                                  const js_cpu_configuration_descriptor *descriptor,
                                                  js_os_object fds[2]);
/* Drop the consumer's unleased current mapping, e.g. during a capacity pause.
 * Frame handles and deferred uses retain their own mappings; admission and
 * notification state survive. The host retries allocation once budget permits. */
js_status js_acquisition_relinquish_configuration(js_acquisition_consumer *);

/* Latest/next select after cursor; exact selects cursor (zero is invalid).
 * *out must start NULL. Success owns one frame, including duplicate acquisitions.
 * MISS returns [cursor,cursor]; GAP returns an inclusive published range. Other
 * outcomes clear range. No non-success outcome transfers a frame. All pointer
 * arguments are required and must not alias. An occupied *out is rejected. */
js_status js_acquisition_acquire(const js_acquisition_consumer *, uint32_t mode,
                                uint64_t cursor, js_acquired_frame **out,
                                js_acquisition_range *range);
/* UNSUPPORTED for a linked source's frame, which no transport carried. */
js_status js_acquired_frame_describe(const js_acquired_frame *, js_acquired_frame_descriptor *out);
/* Borrow bytes through release or declared deferred completion. Satisfy producer
 * readiness before reading. Native frames return NULL,0; query native resources
 * through their backend binding. */
js_status js_acquired_frame_bytes(const js_acquired_frame *, const uint8_t **data, size_t *len);
/* Immediate release asserts all use (including GPU work) has completed. */
js_status js_acquired_frame_release(js_acquired_frame **);
/* Host supplies a registered, consumer-bound timeline. Success clears the frame
 * handle but keeps storage and credit until completion. Failure preserves the
 * exact handle and all ownership so the caller can retry. */
js_status js_acquired_frame_defer_release(js_acquired_frame **,
                                         const js_acquisition_release_timeline *, uint64_t value);
void js_acquisition_release_timeline_destroy(js_acquisition_release_timeline **);
/* Take snapshot BEFORE checking acquisition. Reconfiguration and closure always
 * wake. Cancellation takes precedence and never releases held frames.
 * Outputs must not alias inputs. timeout_ns=0 checks once, UINT64_MAX waits
 * indefinitely. OK/CLOSED supply a new snapshot; other outcomes clear it. */
js_status js_acquisition_snapshot(const js_acquisition_consumer *, js_acquisition_events *out);
js_status js_acquisition_wait(js_acquisition_consumer *, const js_acquisition_events *observed,
                             uint32_t interest, const js_acquisition_cancellation *,
                             uint64_t timeout_ns, js_acquisition_events *out);
js_status js_acquisition_cancellation_create(js_acquisition_cancellation **out);
/* May run concurrently with wait; destroy only after all callers return. */
js_status js_acquisition_cancellation_cancel(const js_acquisition_cancellation *);
void js_acquisition_cancellation_destroy(js_acquisition_cancellation **);
/* Destroys this API handle; acquired/deferred frames keep their own owners.
 * All destroy functions accept NULL or *handle=NULL and clear live handles. */
void js_acquisition_consumer_destroy(js_acquisition_consumer **);

#if defined(__APPLE__) || defined(__linux__) || defined(_WIN32)
typedef struct js_cpu_acquisition_connection js_cpu_acquisition_connection;
/* Generic setup on a connection from js_local_connect (after an optional
 * js_handshake_select), whose server was verified. Same rules as
 * js_acquisition_cpu_connection_create below: the peer must be the conforming
 * sole producer, no forwarding/replay of grants/maps, and no admission I/O until
 * attach. After basic checks *connection is consumed and set to NULL on every
 * outcome. On Windows the producer duplicates the grant's handles into this
 * verified process and this process acknowledges them. */
js_status js_acquisition_cpu_connection_create_local(js_local_connection **connection,
                                                    js_cpu_acquisition_connection **out);
/* Liveness of the producer's end of setup, never consuming setup bytes: OK while
 * it holds the connection (also while a setup call is in progress), CLOSED once
 * it closed, exited or setup failed, CANCELLED after cancel. Poll it between
 * frames; held frames stay valid. May overlap other calls except destroy. */
js_status js_acquisition_cpu_connection_alive(const js_cpu_acquisition_connection *);
js_status js_acquisition_cpu_attach(js_cpu_acquisition_connection *, uint32_t holding,
                                   js_acquisition_consumer **out);
void js_acquisition_cpu_connection_cancel(const js_cpu_acquisition_connection *);
js_status js_acquisition_cpu_install_configuration(js_cpu_acquisition_connection *, js_acquisition_consumer *);
void js_acquisition_cpu_connection_destroy(js_cpu_acquisition_connection **);
#endif

#if defined(__APPLE__) || defined(__linux__)
/* Select a trusted host session, authorize it with an optional token, select its
 * video track on the track handshake and admit the requested holding capacity.
 * Strings are UTF-8 and copied during setup. Both output handles start NULL;
 * track is set on success. Never fork, forward or replay these mappings.
 * Connection, consumer and frames are separate owners. */
/* Generic setup on a connected, host-authorized Unix SOCK_STREAM. No daemon is
 * required. The peer must be the conforming sole producer; this process must be
 * the original peer and sole recipient of grants. No caller descriptor copies,
 * concurrent stream I/O, fork, forwarding or replay of grants/maps are allowed.
 * NULL arguments, negative fd or non-NULL *out leave fd unchanged. After these
 * basic checks, every outcome consumes fd and sets it to -1, even ERROR.
 * create performs no admission I/O; attach blocks and admits one consumer.
 * Attach/configuration protocol or admission failures return ERROR.
 * Serialize attach/configuration calls. cancel may run concurrently with them;
 * it permanently interrupts setup I/O, without releasing held frames. An already
 * completed operation keeps its result (including an admitted consumer or an
 * installed configuration); cancellation never rolls it back. A failed operation
 * interrupted by cancellation and subsequent setup calls return CANCELLED.
 * A private descriptor duplicate is used only for shutdown, never grant I/O.
 * All calls must return before connection destruction. */
js_status js_acquisition_cpu_connection_create(int32_t *fd, js_cpu_acquisition_connection **out);
js_status js_acquisition_cpu_connect_session(const char *control_path, const char *session_id,
                                             const char *token, uint32_t holding,
                                             js_cpu_acquisition_connection **out_connection,
                                             js_acquisition_consumer **out_consumer, uint64_t *out_track);
#endif

#if defined(__APPLE__)
/* Requires a library built with backend-macos. The host-selected Mach service
 * must obey the common acquisition protocol; the optional client token does
 * not authenticate the producer. Both output handles must start NULL. Setup
 * connection and consumer are separate owners; serialize their operations. */
typedef struct js_macos_acquisition_connection js_macos_acquisition_connection;
js_status js_acquisition_macos_connect(const char *endpoint, const char *token, uint32_t holding,
                                       js_macos_acquisition_connection **out_connection,
                                       js_acquisition_consumer **out_consumer);
/* Request and install one native replacement. OK installed, EMPTY no offer,
 * STALE disposed a valid superseded offer. Old frames retain their own handles. */
js_status js_acquisition_macos_install_configuration(js_macos_acquisition_connection *,
                                                    js_acquisition_consumer *);
/* Borrow the consumer's actual MTLSharedEventHandle during registration. The
 * library imports an independent observer and returns a common release binding.
 * The caller keeps ownership of event_handle; *out must initially be NULL. */
js_status js_acquisition_macos_register_release(js_macos_acquisition_connection *,
                                               const js_acquisition_consumer *, void *event_handle,
                                               js_acquisition_release_timeline **out);
/* Borrow IOSurfaceRef + MTLSharedEventHandle from this acquired generation.
 * Outputs must not alias and are cleared on non-success. UNSUPPORTED means the
 * frame has no macOS native resources. The frame descriptor supplies dimensions,
 * format and the producer fence value to wait before sampling. Finish use and
 * dispose imported handle copies within the frame's lease, including its
 * declared deferred completion. No pool cache is needed. */
js_status js_acquired_frame_macos_resources(const js_acquired_frame *, void **out_surface,
                                           void **out_readiness);
/* Close setup without declaring outstanding work complete; clears the handle.
 * Consumer/frame handles have their own lifetimes. NULL is harmless. */
void js_acquisition_macos_connection_destroy(js_macos_acquisition_connection **);
#endif

#if defined(_WIN32)
/* ABI 0.10 D3D11 frames. Requires a library built with backend-windows. Setup
 * runs on a connection from js_local_connect (after an optional
 * js_handshake_select) whose server was verified; the peer must
 * be the conforming sole producer, and grants and handles are never forwarded
 * or replayed. Handles move once per consumer incarnation and pool generation;
 * per-frame data is the descriptor (slot, pool, fence id and value). Serialize
 * setup calls; cancel and alive may overlap them. See
 * docs/design/acquisition-d3d11.md.
 *
 * A consumer: describe; create its device on the reported LUID; attach with it;
 * create a shared ID3D11Fence (D3D11_FENCE_FLAG_SHARED) and register it. For
 * each frame: describe it, borrow its handles, import the texture with
 * ID3D11Device1::OpenSharedResource1 (cache by pool_id and slot_id) and the
 * readiness fence with ID3D11Device5::OpenSharedFence (cache by fence_id), check
 * js_d3d11_fence_alive, queue ID3D11DeviceContext4::Wait(fence, fence_value),
 * sample, then Signal the release fence on the same context and defer the
 * frame's release to that value. On RECONFIGURATION, relinquish and install
 * the replacement; drop cached imports of pools no held frame uses. */
typedef struct js_d3d11_acquisition_connection js_d3d11_acquisition_connection;

#define JS_D3D11_ADAPTER_DESCRIPTION_LEN 128
typedef struct js_d3d11_adapter {
  uint64_t luid;      /* (HighPart << 32) | LowPart of the DXGI adapter LUID */
  uint32_t vendor_id;
  uint32_t device_id;
  uint32_t software;  /* nonzero for WARP / the Basic Render Driver */
  uint32_t reserved;
  char description[JS_D3D11_ADAPTER_DESCRIPTION_LEN]; /* UTF-8, NUL-terminated */
} js_d3d11_adapter;

/* Consumes *connection and sets it to NULL on every outcome after basic checks.
 * No setup I/O happens until describe or attach. *out starts NULL. */
js_status js_acquisition_d3d11_connection_create_local(js_local_connection **connection,
                                                      js_d3d11_acquisition_connection **out);
/* OK while the producer holds its end of setup (also during another setup
 * call), CLOSED once it closed, exited or setup failed, CANCELLED after cancel. */
js_status js_acquisition_d3d11_connection_alive(const js_d3d11_acquisition_connection *);
void js_acquisition_d3d11_connection_cancel(const js_d3d11_acquisition_connection *);
/* The producer's adapter; create the importing device on its LUID. */
js_status js_acquisition_d3d11_describe(const js_d3d11_acquisition_connection *, js_d3d11_adapter *out);
/* device: a borrowed ID3D11Device* (ID3D11Device5 capable) on the producer's
 * adapter. ADAPTER_MISMATCH admits nothing and leaves the connection usable.
 * *out starts NULL. */
js_status js_acquisition_d3d11_attach(const js_d3d11_acquisition_connection *, void *device,
                                      uint32_t holding, js_acquisition_consumer **out);
/* OK installed, EMPTY no offer, STALE disposed a valid superseded offer. Held
 * frames keep their own pool's handles. */
js_status js_acquisition_d3d11_install_configuration(const js_d3d11_acquisition_connection *,
                                                    js_acquisition_consumer *);
/* fence: a borrowed shared ID3D11Fence* on the attached adapter; the library
 * keeps its own reference. Register once, before deferring releases to it.
 * *out starts NULL. */
js_status js_acquisition_d3d11_register_release(const js_d3d11_acquisition_connection *,
                                               const js_acquisition_consumer *, void *fence,
                                               js_acquisition_release_timeline **out);
/* Close setup without declaring outstanding work complete; clears the handle.
 * Consumer and frame handles have their own lifetimes. NULL is harmless. */
void js_acquisition_d3d11_connection_destroy(js_d3d11_acquisition_connection **);
/* Borrow the NT HANDLEs of this frame's pool texture (DXGI_SHARED_RESOURCE_READ)
 * and producer readiness fence. Valid only while the frame is held: import
 * before releasing it. Outputs must not alias and are cleared on non-success.
 * UNSUPPORTED means the frame has no D3D11 resources. The descriptor supplies
 * size, format, pool_id, slot_id, fence_id and the fence_value to GPU-wait;
 * every frame of a connection lives on the adapter attach verified. */
js_status js_acquired_frame_d3d11_resources(const js_acquired_frame *, void **out_texture,
                                            void **out_readiness);
/* fence: a borrowed ID3D11Fence* (an imported readiness fence). OK while its
 * producer device exists; CLOSED once abandoned (removed, or the producer
 * exited): it then reads UINT64_MAX and satisfies every wait although the copy
 * never ran, so discard its frames and treat the producer as lost. */
js_status js_d3d11_fence_alive(void *fence);
#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(js_d3d11_adapter) == 152, "D3D11 adapter size");
_Static_assert(offsetof(js_d3d11_adapter, description) == 24, "D3D11 adapter packing");
#endif
#endif

/* Single-stream CPU producer. Source/track selection belongs to
 * the host. Serialize producer calls; consumer/frame lifetimes are independent.
 * Local handles/maps must not be forked or forwarded into another process. */
typedef struct js_cpu_producer js_cpu_producer;
typedef struct js_cpu_producer_config {
  uint32_t resource_capacity, retained_history, producer_reserve, max_incarnations;
  uint64_t payload_capacity, memory_budget, drain_timeout_ns;
} js_cpu_producer_config;
typedef struct js_cpu_reconfiguration {
  uint64_t generation, requested_bytes, available_bytes;
} js_cpu_reconfiguration;

/* Handle outputs start NULL and are set only on success. No hidden defaults:
 * config includes all resource, byte-budget and incarnation limits. */
js_status js_cpu_producer_create(const js_cpu_producer_config *, js_cpu_producer **out);
js_status js_cpu_producer_attach(js_cpu_producer *, uint32_t holding, js_acquisition_consumer **out);
/* Input bytes are copied before return; descriptor/output/bytes are disjoint.
 * Only BGRA/RGBA CPU frames with consistent dimensions/stride/length are accepted.
 * The copy stamps CPU readiness and clears native fences/modifier. Arena identity,
 * cursor, payload location and configuration generation are stamped by publication.
 * OK returns a nonzero cursor; DROPPED returns zero without acquiring storage. */
js_status js_cpu_producer_publish(js_cpu_producer *, const js_acquired_frame_descriptor *,
                                  const uint8_t *bytes, size_t len, uint64_t *out_cursor);
/* PAUSED_CAPACITY reports the pending transition's overlap budget. CAPACITY
 * rejects a proposal that cannot fit after old resources retire. */
/* In-place CPU slots. Views cease to be valid at commit/abandon. Delegate writes
 * must finish before either. Commit consumes reservation even on failure after
 * pointer validation; descriptor.payload_len must equal stride * height. */
typedef struct js_cpu_reservation js_cpu_reservation;
typedef struct js_cpu_writer_export js_cpu_writer_export;
typedef struct js_cpu_writer js_cpu_writer;
typedef struct js_cpu_writer_slot {
    uint8_t arena_scope[16]; uint64_t generation; uint32_t slot;
} js_cpu_writer_slot;
typedef struct js_cpu_writer_descriptor {
    uint8_t arena_scope[16]; uint64_t generation, map_len, slot_capacity; uint32_t slots;
} js_cpu_writer_descriptor;
js_status js_cpu_producer_reserve(js_cpu_producer *, js_cpu_reservation **out,
    uint8_t **bytes, size_t *len, js_cpu_writer_slot *slot);
js_status js_cpu_producer_commit(js_cpu_reservation **, const js_acquired_frame_descriptor *, uint64_t *cursor);
js_status js_cpu_producer_abandon(js_cpu_reservation **);
/* Only payload storage escapes. Keep export owner alive until ALL duplicate
 * objects and child views are closed. Re-export after reconfiguration. Writer
 * is trusted, same-user, and writes only its currently assigned reservation.
 * It can corrupt pixels; it has no access to lease/admission bookkeeping.
 * *out starts NULL and *object starts JS_OS_OBJECT_NONE. On Windows duplicate
 * object into verified child with FILE_MAP_READ | FILE_MAP_WRITE. */
js_status js_cpu_producer_export_writer(js_cpu_producer *, js_cpu_writer_export **out,
    js_cpu_writer_descriptor *, js_os_object *object);
js_status js_cpu_writer_export_destroy(js_cpu_writer_export **);
js_status js_cpu_writer_import(const js_cpu_writer_descriptor *, js_os_object *, js_cpu_writer **out);
js_status js_cpu_writer_slot_view(js_cpu_writer *, const js_cpu_writer_slot *, uint8_t **, size_t *);
js_status js_cpu_writer_destroy(js_cpu_writer **);
js_status js_cpu_producer_reconfigure(js_cpu_producer *, uint64_t payload_capacity, js_cpu_reconfiguration *out);
js_status js_cpu_producer_advance(js_cpu_producer *, js_cpu_reconfiguration *out);
js_status js_cpu_producer_configure_consumer(js_cpu_producer *, js_acquisition_consumer *);
js_status js_cpu_producer_poll_cleanup(js_cpu_producer *);
/* Stops acquisition/publication. DRAINING/RECOVERY_REQUIRED leave the producer
 * handle owned by the caller: release work, continue maintenance and retry.
 * Stop/join setup workers too: they retain the producer even before admission.
 * Only OK destroys/clears it; timeout never permits forced reclamation. */
js_status js_cpu_producer_destroy(js_cpu_producer **);

#if defined(__APPLE__) || defined(__linux__) || defined(_WIN32)
typedef struct js_cpu_setup_server js_cpu_setup_server;
/* One setup worker for one connection the host accepted from a Local Endpoint
 * listener and authorized. Admission binds to that connection's verified peer
 * process; on Windows grants are duplicated into it and acknowledged. After
 * basic checks *connection is consumed and set to NULL on every outcome. Same
 * worker, poll, cancel and destroy semantics as js_cpu_producer_serve below. */
js_status js_cpu_producer_serve_local(js_cpu_producer *, js_local_connection **connection,
                                      js_cpu_setup_server **out);
void js_cpu_setup_server_cancel(const js_cpu_setup_server *);
js_status js_cpu_setup_server_poll(js_cpu_setup_server *);
js_status js_cpu_setup_server_destroy(js_cpu_setup_server **);
#endif

#if defined(__APPLE__) || defined(__linux__)
/* One setup worker for one connected, host-authorized Unix SOCK_STREAM. Host
 * owns listening, authorization and source selection. Same FD-transfer rules as
 * connection_create above. OK means worker started, not consumer admitted.
 * Internal arena locking permits the worker to serve alongside serialized host
 * producer calls; socket I/O never holds that lock. poll is nonblocking: DRAINING
 * while running, OK after orderly EOF, ERROR after setup/protocol failure,
 * CANCELLED after explicit cancellation. cancel may run concurrently with poll.
 * destroy cancels a running worker, joins it, clears the handle and returns its
 * final status. No other call may overlap destruction. It can wait for a finite
 * arena operation; shutdown interrupts socket I/O. Close stops new acquisitions;
 * existing frame ownership survives. EOF is not proof of peer process death. */
js_status js_cpu_producer_serve(js_cpu_producer *, int32_t *fd, js_cpu_setup_server **out);
#endif

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(js_acquired_frame_descriptor) == 144, "acquired descriptor size");
_Static_assert(offsetof(js_acquired_frame_descriptor, fence_value) == 72, "acquired readiness packing");
_Static_assert(offsetof(js_acquired_frame_descriptor, width) == 96, "acquired dimensions packing");
_Static_assert(offsetof(js_acquired_frame_descriptor, flags) == 136, "acquired flags packing");
_Static_assert(sizeof(js_acquisition_range) == 16, "acquisition range size");
_Static_assert(sizeof(js_acquisition_events) == 32, "acquisition events size");
_Static_assert(sizeof(js_cpu_producer_config) == 40, "CPU producer config size");
_Static_assert(sizeof(js_cpu_writer_slot) == 32, "CPU writer slot size");
_Static_assert(sizeof(js_cpu_writer_descriptor) == 48, "CPU writer descriptor size");
_Static_assert(offsetof(js_cpu_writer_descriptor, slots) == 40, "CPU writer layout packing");
_Static_assert(sizeof(js_cpu_reconfiguration) == 24, "CPU reconfiguration size");
#endif
#endif

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && UINTPTR_MAX == UINT64_MAX
_Static_assert(sizeof(js_local_endpoint) == 16, "local endpoint size");
_Static_assert(offsetof(js_local_endpoint, name) == 8, "local endpoint packing");
_Static_assert(sizeof(js_peer_identity) == 208, "peer identity size");
#endif

typedef struct js_synthetic_session {
  char session_id[64];
  js_source_id source_id;
  js_track_id track_id;
  char fd_socket_path[4096];
} js_synthetic_session;

js_status js_create_synthetic_session(const char *control_socket_path,
                                      js_synthetic_session *out);

/* Native handle path. This is intentionally a low-level C ABI:
 *
 * - Every struct with a struct_size field must be initialized by the caller to
 *   sizeof(that struct) before passing it to a js_native_* function. Output
 *   structs are validated the same way before they are overwritten.
 * - Handles exposed through grants and pools are borrowed from the
 *   js_native_attach and stay valid until js_native_attach_destroy or a later
 *   reconfiguration contract retires them after outstanding leases drain.
 * - Consumers acquire frame leases explicitly and must release each successful
 *   acquire with js_native_release_frame before the producer can safely reuse
 *   that slot.
 */
typedef struct js_native_attach js_native_attach;

#define JS_WAIT_INFINITE UINT64_MAX

#define JS_NATIVE_ATTACH_TRANSPORT_MACOS_XPC 1
#define JS_NATIVE_ATTACH_TRANSPORT_UNIX_SOCKET 2

#define JS_NATIVE_HANDLE_IOSURFACE 1
#define JS_NATIVE_HANDLE_DMABUF 2
/* NT handle of a shared (SHARED_NTHANDLE) BGRA8 ID3D11Texture2D. */
#define JS_NATIVE_HANDLE_D3D11_TEXTURE 3
/* ABI 0.20: an id<MTLTexture> in one process (jackstay_linked.h). */
#define JS_NATIVE_HANDLE_MTL_TEXTURE 4
#define JS_NATIVE_MAX_PLANES 4

#define JS_NATIVE_SYNC_NONE 0
#define JS_NATIVE_SYNC_MTL_SHARED_EVENT 1
#define JS_NATIVE_SYNC_DRM_SYNCOBJ_TIMELINE 2
/* NT handle of a shared ID3D11Fence timeline. */
#define JS_NATIVE_SYNC_D3D11_FENCE 3

#define JS_NATIVE_RELEASE_NOW 1
#define JS_NATIVE_RELEASE_TIMELINE_VALUE 2

#define JS_NATIVE_EVENT_POOL_ADDED 1
#define JS_NATIVE_EVENT_POOL_REMOVED 2
#define JS_NATIVE_EVENT_STREAM_CONFIG_CHANGED 3
#define JS_NATIVE_EVENT_PRODUCER_STOPPED 4

typedef struct js_native_attach_descriptor {
  uint32_t struct_size;
  uint32_t transport_kind;
  uint64_t requested_consumer_id; /* 0 = assign */
  const char *endpoint;
  const char *bearer_token;
  uint32_t flags; /* must be 0 in this ABI revision */
} js_native_attach_descriptor;

typedef struct js_native_plane {
  int32_t fd;
  uint32_t offset;
  uint32_t stride;
} js_native_plane;

typedef struct js_native_surface {
  uint32_t struct_size;
  uint32_t handle_kind;
  uint32_t plane_count;
  uint32_t width;
  uint32_t height;
  uint32_t pixel_format;
  uint64_t modifier;
  void *object; /* IOSurfaceRef / D3D resource wrapper; NULL for dmabuf */
  js_native_plane planes[JS_NATIVE_MAX_PLANES];
} js_native_surface;

typedef union js_native_sync_handle {
  void *object;
  int32_t fd;
} js_native_sync_handle;

typedef struct js_native_sync {
  uint32_t struct_size;
  uint32_t sync_kind;
  uint64_t sync_id;
  js_native_sync_handle handle;
} js_native_sync;

typedef struct js_native_pool {
  uint32_t struct_size;
  uint32_t surface_count;
  uint64_t pool_id;
  const js_native_surface *surfaces;
} js_native_pool;

typedef struct js_native_grant {
  uint32_t struct_size;
  uint32_t pool_count;
  uint64_t consumer_id;
  uint64_t consumer_slot;
  const js_native_pool *pools;
  js_native_sync producer_sync;
} js_native_grant;

typedef struct js_native_frame {
  uint32_t struct_size;
  uint32_t flags;
  uint64_t lease_id;
  uint64_t cursor;
  uint64_t sequence;
  uint64_t timestamp_ns;
  uint64_t pool_id;
  uint32_t slot_id;
  uint32_t width;
  uint32_t height;
  uint32_t pixel_format;
  uint64_t producer_sync_id;
  uint64_t producer_sync_value; /* GPU-wait this before sampling */
} js_native_frame;

typedef struct js_native_release {
  uint32_t struct_size;
  uint32_t release_kind;
  uint64_t lease_id;
  uint64_t release_sync_id;
  uint64_t release_value;
} js_native_release;

typedef struct js_native_event {
  uint32_t struct_size;
  uint32_t kind;
  uint64_t pool_id;
  uint64_t config_generation;
} js_native_event;

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
/* Pin the native ABI; mirror is the #[repr(C)] block in src/ffi_native.rs.
 * The sizes below assume 8-byte pointers (pointer-bearing structs like
 * js_native_sync and js_native_grant shrink under ILP32). Declare the
 * constraint explicitly so a 32-bit build fails with one clear message
 * instead of a wall of packing asserts. */
_Static_assert(sizeof(void *) == 8, "jackstay native ABI assumes 64-bit pointers (no ILP32 target yet)");
_Static_assert(sizeof(js_native_attach_descriptor) == 40, "native attach descriptor size");
_Static_assert(offsetof(js_native_attach_descriptor, requested_consumer_id) == 8, "native attach descriptor packing");
_Static_assert(offsetof(js_native_attach_descriptor, endpoint) == 16, "native attach descriptor packing");
_Static_assert(offsetof(js_native_attach_descriptor, bearer_token) == 24, "native attach descriptor packing");
_Static_assert(offsetof(js_native_attach_descriptor, flags) == 32, "native attach descriptor packing");
_Static_assert(sizeof(js_native_plane) == 12, "native plane size");
_Static_assert(sizeof(js_native_surface) == 88, "native surface size");
_Static_assert(offsetof(js_native_surface, object) == 32, "native surface packing");
_Static_assert(sizeof(js_native_sync) == 24, "native sync size");
_Static_assert(sizeof(js_native_pool) == 24, "native pool size");
_Static_assert(sizeof(js_native_grant) == 56, "native grant size");
_Static_assert(offsetof(js_native_grant, pools) == 24, "native grant packing");
_Static_assert(offsetof(js_native_grant, producer_sync) == 32, "native grant packing");
_Static_assert(sizeof(js_native_frame) == 80, "native frame size");
_Static_assert(offsetof(js_native_frame, lease_id) == 8, "native frame packing");
_Static_assert(offsetof(js_native_frame, producer_sync_id) == 64, "native frame packing");
_Static_assert(sizeof(js_native_release) == 32, "native release size");
_Static_assert(sizeof(js_native_event) == 24, "native event size");
#endif

js_status js_native_attach_connect(const js_native_attach_descriptor *descriptor,
                                   js_native_attach **out);
js_status js_native_attach_grant(const js_native_attach *attach, js_native_grant *out_grant);
js_status js_native_wait_frame(js_native_attach *attach,
                               uint64_t min_cursor,
                               uint64_t timeout_ns,
                               uint64_t *out_cursor);
js_status js_native_acquire_latest(js_native_attach *attach,
                                   uint64_t min_cursor,
                                   js_native_frame *out_frame);
// Registers a release timeline for JS_NATIVE_RELEASE_TIMELINE_VALUE.
// Currently supported only for Linux DRM syncobj timeline handles; other
// platforms return JS_STATUS_UNSUPPORTED.
js_status js_native_register_release_sync(js_native_attach *attach,
                                          const js_native_sync *sync,
                                          uint64_t *out_release_sync_id);
js_status js_native_release_frame(js_native_attach *attach,
                                  const js_native_release *release);
js_status js_native_poll_event(js_native_attach *attach, js_native_event *out_event);
js_status js_native_get_pool(js_native_attach *attach, uint64_t pool_id, js_native_pool *out_pool);
void js_native_attach_destroy(js_native_attach *attach);

#ifdef __cplusplus
}
#endif

#endif
