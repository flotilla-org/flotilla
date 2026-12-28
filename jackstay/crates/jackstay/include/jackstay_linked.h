#ifndef JACKSTAY_LINKED_H
#define JACKSTAY_LINKED_H
#include "capture_transfer.h"
#ifdef __cplusplus
extern "C" {
#endif

/* A source linked into the program that shows it. Jackstay keeps a small set
 * of images on the viewer's GPU device, gives the source one to draw into and
 * the viewer the newest one published. There is no socket, shared memory or
 * pixel copy. Both sides are tables of functions, so a source needs this
 * header alone and links nothing of Jackstay's.
 *
 * The viewer asks for frames. In outline a source does this:
 *
 *   start(host)       keep `host`; open the device, make a worker
 *   draw(request)     hand the request to the worker and return
 *     worker:         host->begin, submit the drawing, host->publish
 *   idle()            drop any request not begun
 *   stop()            finish the worker; make no more calls
 *
 * Sizes and versions. Whoever fills a struct sets its struct_size to the size
 * it was compiled with, including the image a source passes to begin. A
 * reader refuses a smaller struct than it knows and ignores what follows the
 * part it knows. `flags` are 0; anything else is FT_STATUS_INVALID_ARGUMENT.
 *
 * No exception, panic or longjmp may cross either table. */
#define FT_LINKED_VERSION 1

/* What the viewer wants drawn. Valid only during the call to draw. */
typedef struct ft_linked_request {
  uint32_t struct_size;
  uint32_t width;           /* pixels */
  uint32_t height;
  uint32_t pixel_format;    /* FT_PIXEL_FORMAT_* */
  uint32_t color_space;     /* FT_COLOR_SPACE_* */
  uint32_t flags;           /* 0 */
  uint64_t generation;      /* changes with the size, format or device */
  uint64_t source_time_ns;  /* the moment to draw, in host time */
  uint64_t budget_ns;       /* time the source may spend; 0 for no limit */
} ft_linked_request;

/* An image to draw into. Its old contents are undefined: write every pixel. */
typedef struct ft_linked_image {
  uint32_t struct_size;
  uint32_t handle_kind;     /* FT_NATIVE_HANDLE_* */
  uint64_t image_id;
  uint64_t generation;
  /* Borrowed until publish or discard. FT_NATIVE_HANDLE_MTL_TEXTURE: an
   * id<MTLTexture> on the host's device, for rendering, shader writes and
   * shader reads. A GPU command that uses it must keep its own reference, as
   * Metal's ordinary command buffers do. */
  void *texture;
  /* FT_NATIVE_SYNC_NONE when the queue is shared. Otherwise the object is the
   * live signal itself, on the host's device, borrowed like the texture:
   * FT_NATIVE_SYNC_MTL_SHARED_EVENT is an id<MTLSharedEvent>, not the
   * MTLSharedEventHandle that crosses processes. */
  ft_native_sync ready;
  uint64_t ready_value;     /* signal this when drawing has finished */
} ft_linked_image;

/* What was drawn. The image has its generation's size, format and colour. */
typedef struct ft_linked_frame {
  uint32_t struct_size;
  uint32_t flags;           /* 0 */
  uint64_t image_id;
  uint64_t generation;
  uint64_t sequence;        /* rises with every frame of a generation */
  uint64_t source_time_ns;  /* the moment the frame shows */
} ft_linked_frame;

/* Jackstay provides this. The source may call it from any thread, also from
 * inside its own start and draw, until its stop returns. The table and what
 * it points to live as long. */
typedef struct ft_linked_host {
  uint32_t struct_size;
  uint32_t version;
  void *self;
  void *device;             /* the system's own handle, e.g. id<MTLDevice> */
  /* The viewer's queue, e.g. id<MTLCommandQueue>, which the source must then
   * use: submission order replaces the ready signal. NULL when the source
   * must use its own. */
  void *queue;
  /* An image nobody is still reading. HOLDING_LIMIT: all are in use, and draw
   * is called again once one is free. STALE: the generation has passed, and a
   * request for the present one has been or will be made. */
  ft_status (*begin)(void *self, uint64_t generation, ft_linked_image *out);
  /* Call once the drawing, and the signal of ready_value, has been submitted;
   * it need not have finished. After OK or STALE the image is the host's
   * again. STALE: the frame's generation has passed, or a later frame has
   * been published; it is never shown. Any other answer changes nothing, and
   * the image is still the source's to publish or discard. */
  ft_status (*publish)(void *self, const ft_linked_frame *frame);
  /* Give an image back undrawn. No submitted work may still write it. */
  void (*discard)(void *self, uint64_t image_id);
  /* The source cannot do what was asked. `reason` is NUL-terminated UTF-8, or
   * NULL, and is copied. The viewer sees what it sees when a separate source
   * fails: a disconnected source, and why. The host then calls stop, and the
   * source stays stopped until the viewer asks for it again. The host never
   * restarts it by itself, and hiding and showing the view is not asking. */
  void (*failed)(void *self, ft_status status, const char *reason);
} ft_linked_host;

/* The source provides this. Calls to it never overlap. They come from a
 * thread of the host's, never the viewer's. `self` and the functions stay
 * valid until the viewer's session has ended. */
typedef struct ft_linked_source {
  uint32_t struct_size;
  uint32_t version;
  void *self;
  /* Any answer but OK is a failure to start, and stop does not follow it:
   * the source has already cleaned up and makes no more calls. Like failed,
   * it leaves the source stopped until the viewer asks again. A source may so
   * be started again after stop, or after a start that failed. */
  ft_status (*start)(void *self, const ft_linked_host *host);
  /* Returns at once; the source works on its own thread. A newer request
   * replaces one not yet begun. Any answer but OK is a failure, as failed. */
  ft_status (*draw)(void *self, const ft_linked_request *request);
  /* Nobody is watching: draw nothing until the next draw. */
  void (*idle)(void *self);
  /* Returns when the source will make no more calls. Images it still had are
   * the host's again. */
  void (*stop)(void *self);
} ft_linked_source;

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
/* The mirror is jackstay-frame's src/linked/abi.rs. */
_Static_assert(sizeof(ft_linked_request) == 48, "linked request size");
_Static_assert(offsetof(ft_linked_request, generation) == 24, "linked request packing");
_Static_assert(sizeof(ft_linked_image) == 64, "linked image size");
_Static_assert(offsetof(ft_linked_image, texture) == 24, "linked image packing");
_Static_assert(offsetof(ft_linked_image, ready) == 32, "linked image packing");
_Static_assert(offsetof(ft_linked_image, ready_value) == 56, "linked image packing");
_Static_assert(sizeof(ft_linked_frame) == 40, "linked frame size");
_Static_assert(offsetof(ft_linked_frame, image_id) == 8, "linked frame packing");
_Static_assert(sizeof(ft_linked_host) == 64, "linked host size");
_Static_assert(offsetof(ft_linked_host, begin) == 32, "linked host packing");
_Static_assert(sizeof(ft_linked_source) == 48, "linked source size");
_Static_assert(offsetof(ft_linked_source, start) == 16, "linked source packing");
#endif

#ifdef __cplusplus
}
#endif
#endif
