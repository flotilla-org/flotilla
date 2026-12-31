#ifndef JACKSTAY_AFFORDANCES_H
#define JACKSTAY_AFFORDANCES_H
#include "jackstay_input.h"
#ifdef __cplusplus
extern "C" {
#endif
/* ABI 0.12. Every bool/present flag is 0 or 1. Input payloads are borrowed
 * only until return and copied. Event views are borrowed until event_destroy.
 * Domain tags: media=1 navigation=2 cursor=3 scroll=4 window=5 presentation=6.
 * Media status: unknown=0 playing=1 paused=2 stopped=3 buffering=4.
 * Artwork kind: null=0 URL=1 named icon=2. Cursor tags follow the table below.
 * Capabilities are bits (1u << (verb_tag-1)), scoped to the domain.
 * Media verbs: play=1 pause=2 stop=3 next=4 previous=5 absolute=6 relative=7.
 * Navigation verbs: back=1 forward=2 reload=3 stop=4 load=5.
 * Scroll verbs: step=1 position=2. axis: x=0 y=1; step: small=0 large=1;
 * direction: decrement=0 increment=1. number carries seconds/offset/position.
 * seek_absolute requires nonnegative position; seek_relative is signed;
 * scroll set_position is finite and producer-clamped, including negatives.
 * navigation.load URL is untrusted host input; policy belongs to the producer.
 * Event kind: snapshot=1 verb=2 closed=3. Closure clears cached state.
 * Poll: EMPTY if no event, OK with owned event. Send OK means enqueue only.
 * Methods require live, nonconcurrently destroyed handles. Output handles
 * start NULL. Destroy accepts pointer-to-handle and nulls it; close is idempotent.
 * Closing affordances never confirms input cleanup. No heartbeat/idle expiry.
 */
#define JS_AFF_DOMAIN_MEDIA 1u
#define JS_AFF_DOMAIN_NAVIGATION 2u
#define JS_AFF_DOMAIN_CURSOR 3u
#define JS_AFF_DOMAIN_SCROLL 4u
#define JS_AFF_DOMAIN_WINDOW 5u
#define JS_AFF_DOMAIN_PRESENTATION 6u
#define JS_AFF_MEDIA_PLAY 1u
#define JS_AFF_MEDIA_PAUSE 2u
#define JS_AFF_MEDIA_STOP 3u
#define JS_AFF_MEDIA_NEXT 4u
#define JS_AFF_MEDIA_PREVIOUS 5u
#define JS_AFF_MEDIA_SEEK_ABSOLUTE 6u
#define JS_AFF_MEDIA_SEEK_RELATIVE 7u
#define JS_AFF_NAVIGATION_BACK 1u
#define JS_AFF_NAVIGATION_FORWARD 2u
#define JS_AFF_NAVIGATION_RELOAD 3u
#define JS_AFF_NAVIGATION_STOP 4u
#define JS_AFF_NAVIGATION_LOAD 5u
#define JS_AFF_SCROLL_SCROLL_BY_STEP 1u
#define JS_AFF_SCROLL_SET_POSITION 2u
#define JS_AFF_CURSOR_AUTO 0u
#define JS_AFF_CURSOR_DEFAULT 1u
#define JS_AFF_CURSOR_NONE 2u
#define JS_AFF_CURSOR_CONTEXT_MENU 3u
#define JS_AFF_CURSOR_HELP 4u
#define JS_AFF_CURSOR_POINTER 5u
#define JS_AFF_CURSOR_PROGRESS 6u
#define JS_AFF_CURSOR_WAIT 7u
#define JS_AFF_CURSOR_CELL 8u
#define JS_AFF_CURSOR_CROSSHAIR 9u
#define JS_AFF_CURSOR_TEXT 10u
#define JS_AFF_CURSOR_VERTICAL_TEXT 11u
#define JS_AFF_CURSOR_ALIAS 12u
#define JS_AFF_CURSOR_COPY 13u
#define JS_AFF_CURSOR_MOVE 14u
#define JS_AFF_CURSOR_NO_DROP 15u
#define JS_AFF_CURSOR_NOT_ALLOWED 16u
#define JS_AFF_CURSOR_GRAB 17u
#define JS_AFF_CURSOR_GRABBING 18u
#define JS_AFF_CURSOR_E_RESIZE 19u
#define JS_AFF_CURSOR_N_RESIZE 20u
#define JS_AFF_CURSOR_NE_RESIZE 21u
#define JS_AFF_CURSOR_NW_RESIZE 22u
#define JS_AFF_CURSOR_S_RESIZE 23u
#define JS_AFF_CURSOR_SE_RESIZE 24u
#define JS_AFF_CURSOR_SW_RESIZE 25u
#define JS_AFF_CURSOR_W_RESIZE 26u
#define JS_AFF_CURSOR_EW_RESIZE 27u
#define JS_AFF_CURSOR_NS_RESIZE 28u
#define JS_AFF_CURSOR_NESW_RESIZE 29u
#define JS_AFF_CURSOR_NWSE_RESIZE 30u
#define JS_AFF_CURSOR_COL_RESIZE 31u
#define JS_AFF_CURSOR_ROW_RESIZE 32u
#define JS_AFF_CURSOR_ALL_SCROLL 33u
#define JS_AFF_CURSOR_ZOOM_IN 34u
#define JS_AFF_CURSOR_ZOOM_OUT 35u
typedef struct js_aff_string {
    const uint8_t * data;
    size_t len;
} js_aff_string;
typedef struct js_aff_optional_string {
    uint32_t present;
    js_aff_string value;
} js_aff_optional_string;
typedef struct js_aff_optional_number {
    uint32_t present;
    double value;
} js_aff_optional_number;
typedef struct js_aff_size {
    uint32_t present;
    double width;
    double height;
} js_aff_size;
typedef struct js_aff_artwork {
    uint32_t kind;
    js_aff_string value;
} js_aff_artwork;
typedef struct js_aff_media {
    uint32_t status;
    js_aff_optional_number position;
    double rate;
    js_aff_optional_number duration;
    js_aff_optional_string title;
    js_aff_artwork artwork;
    uint32_t capabilities;
} js_aff_media;
typedef struct js_aff_navigation {
    js_aff_optional_string url;
    js_aff_optional_string title;
    uint32_t can_go_back;
    uint32_t can_go_forward;
    uint32_t loading;
    uint32_t capabilities;
} js_aff_navigation;
typedef struct js_aff_axis {
    uint32_t scrollable;
    double content_length;
    double viewport_length;
    double position;
} js_aff_axis;
typedef struct js_aff_scroll {
    js_aff_axis x;
    js_aff_axis y;
    uint32_t capabilities;
} js_aff_scroll;
typedef struct js_aff_window {
    js_aff_optional_string title;
    js_aff_size requested_size;
    uint32_t ready;
} js_aff_window;
typedef struct js_aff_presentation {
    uint32_t visible;
    js_aff_size preferred_size;
    double scale;
    uint32_t focused;
} js_aff_presentation;
typedef struct js_aff_snapshot {
    uint32_t domain;
    uint32_t withdrawn;
    js_aff_media media;
    js_aff_navigation navigation;
    uint32_t cursor;
    js_aff_scroll scroll;
    js_aff_window window;
    js_aff_presentation presentation;
} js_aff_snapshot;
typedef struct js_aff_verb {
    uint32_t domain;
    uint32_t verb;
    double number;
    js_aff_string url;
    uint32_t axis;
    uint32_t step;
    uint32_t direction;
} js_aff_verb;
typedef struct js_aff_event_view {
    uint32_t kind;
    js_aff_snapshot snapshot;
    js_aff_verb verb;
} js_aff_event_view;
typedef struct js_affordances_producer js_affordances_producer;
typedef struct js_affordances_host js_affordances_host;
typedef struct js_affordances_event js_affordances_event;
js_status js_affordances_producer_publish(js_affordances_producer *, const js_aff_snapshot *);
js_status js_affordances_producer_poll(js_affordances_producer *, js_affordances_event **);
void js_affordances_producer_close(js_affordances_producer *);
void js_affordances_producer_destroy(js_affordances_producer **);
js_status js_affordances_host_publish(js_affordances_host *, const js_aff_snapshot *);
js_status js_affordances_host_poll(js_affordances_host *, js_affordances_event **);
void js_affordances_host_close(js_affordances_host *);
void js_affordances_host_destroy(js_affordances_host **);
js_status js_affordances_host_send(js_affordances_host *, const js_aff_verb *);
js_status js_affordances_event_view(const js_affordances_event *, js_aff_event_view *);
void js_affordances_event_destroy(js_affordances_event **);
#ifdef __cplusplus
}
#endif
#endif
