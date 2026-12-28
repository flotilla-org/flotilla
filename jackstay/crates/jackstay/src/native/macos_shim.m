// macOS native backend shim: IOSurface pools, Metal blit staging, and
// MTLSharedEvent timeline fences behind a C ABI (see src/native/macos.rs).
//
// Conventions match sck_capture_shim.m: functions return a malloc'd error
// string (NULL on success) and results land in out-params. Objects handed
// to Rust are +1 retained; Rust returns ownership through the matching
// release function.

#import <Foundation/Foundation.h>
#import <IOSurface/IOSurface.h>
#import <Metal/Metal.h>

#include <stdint.h>
#include <string.h>

static char *porthole_native_copy_error(NSString *message) {
  const char *utf8 = message.UTF8String;
  if (utf8 == NULL) {
    utf8 = "unknown native backend error";
  }
  char *copy = malloc(strlen(utf8) + 1);
  if (copy == NULL) {
    abort();
  }
  strcpy(copy, utf8);
  return copy;
}

void porthole_native_string_free(char *message) {
  free(message);
}

// ---- Metal context (device + queue) ---------------------------------------

@interface PortholeNativeMetal : NSObject
@property(nonatomic, strong) id<MTLDevice> device;
@property(nonatomic, strong) id<MTLCommandQueue> queue;
@end
@implementation PortholeNativeMetal
@end

char *porthole_native_metal_create(void **outMetal) {
  *outMetal = NULL;
  id<MTLDevice> device = MTLCreateSystemDefaultDevice();
  if (device == nil) {
    return porthole_native_copy_error(@"no Metal device available");
  }
  id<MTLCommandQueue> queue = [device newCommandQueue];
  if (queue == nil) {
    return porthole_native_copy_error(@"failed to create Metal command queue");
  }
  PortholeNativeMetal *metal = [[PortholeNativeMetal alloc] init];
  metal.device = device;
  metal.queue = queue;
  *outMetal = (__bridge_retained void *)metal;
  return NULL;
}

void porthole_native_metal_destroy(void *metalPtr) {
  (void)(__bridge_transfer PortholeNativeMetal *)metalPtr;
}

char *porthole_native_metal_enqueue_wait(void *metalPtr, void *eventPtr, uint64_t value) {
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  id<MTLCommandBuffer> commandBuffer = [metal.queue commandBuffer];
  if (commandBuffer == nil) {
    return porthole_native_copy_error(@"failed to create Metal wait command buffer");
  }
  [commandBuffer encodeWaitForEvent:event value:value];
  [commandBuffer commit];
  return NULL;
}

// ---- IOSurface utilities ---------------------------------------------------

typedef struct {
  size_t bytesPerRow;
  size_t allocationSize;
} PortholeNativeSurfaceLayout;

// Use the same explicit layout for preflight and IOSurfaceCreate. These are
// single-plane, uncompressed formats. IOSurface chooses the native alignments;
// checked arithmetic rejects overflow before any backing storage is allocated.
static bool porthole_native_surface_layout(uint32_t width, uint32_t height,
                                           uint32_t bytesPerElement,
                                           PortholeNativeSurfaceLayout *outLayout) {
  size_t rowBytes, imageBytes;
  if (width == 0 || height == 0 || bytesPerElement == 0 ||
      __builtin_mul_overflow((size_t)width, (size_t)bytesPerElement, &rowBytes)) {
    return false;
  }
  size_t stride = IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, rowBytes);
  if (stride < rowBytes || __builtin_mul_overflow(stride, (size_t)height, &imageBytes)) {
    return false;
  }
  size_t allocationSize = IOSurfaceAlignProperty(kIOSurfaceAllocSize, imageBytes);
  if (allocationSize < imageBytes) {
    return false;
  }
  *outLayout = (PortholeNativeSurfaceLayout){stride, allocationSize};
  return true;
}

char *porthole_native_pool_allocation_bound(uint32_t width, uint32_t height,
                                           uint32_t bytesPerElement, uint32_t slotCount,
                                           uint64_t *outBytes) {
  *outBytes = 0;
  PortholeNativeSurfaceLayout layout;
  if (slotCount == 0 || !porthole_native_surface_layout(width, height, bytesPerElement, &layout) ||
      __builtin_mul_overflow((uint64_t)layout.allocationSize, (uint64_t)slotCount, outBytes)) {
    return porthole_native_copy_error(@"invalid or overflowing native pool dimensions");
  }
  return NULL;
}

static IOSurfaceRef porthole_native_create_surface(uint32_t width, uint32_t height, uint32_t fourcc,
                                                   uint32_t bytesPerElement,
                                                   PortholeNativeSurfaceLayout layout) {
  NSDictionary *properties = @{
    (__bridge NSString *)kIOSurfaceWidth : @(width),
    (__bridge NSString *)kIOSurfaceHeight : @(height),
    (__bridge NSString *)kIOSurfacePixelFormat : @(fourcc),
    (__bridge NSString *)kIOSurfaceBytesPerElement : @(bytesPerElement),
    (__bridge NSString *)kIOSurfaceBytesPerRow : @(layout.bytesPerRow),
    (__bridge NSString *)kIOSurfaceAllocSize : @(layout.allocationSize),
  };
  IOSurfaceRef surface = IOSurfaceCreate((__bridge CFDictionaryRef)properties);
  // Verify the returned object obeys the requested allocation contract too.
  if (surface != NULL && IOSurfaceGetAllocSize(surface) != layout.allocationSize) {
    CFRelease(surface);
    return NULL;
  }
  return surface;
}

char *porthole_native_surface_create(uint32_t width, uint32_t height, uint32_t fourcc,
                                     uint32_t bytesPerElement, void **outSurface) {
  *outSurface = NULL;
  PortholeNativeSurfaceLayout layout;
  if (!porthole_native_surface_layout(width, height, bytesPerElement, &layout)) {
    return porthole_native_copy_error(@"invalid or overflowing native surface dimensions");
  }
  IOSurfaceRef surface = porthole_native_create_surface(width, height, fourcc, bytesPerElement, layout);
  if (surface == NULL) {
    return porthole_native_copy_error(@"IOSurfaceCreate failed");
  }
  *outSurface = surface; // +1 from create
  return NULL;
}

void porthole_native_surface_retain(void *surface) {
  CFRetain((IOSurfaceRef)surface);
}

void porthole_native_surface_release(void *surface) {
  CFRelease((IOSurfaceRef)surface);
}

void porthole_native_surface_hold(void *surface) {
  IOSurfaceIncrementUseCount((IOSurfaceRef)surface);
}

uint64_t porthole_native_surface_allocation_size(void *surface) {
  return (uint64_t)IOSurfaceGetAllocSize((IOSurfaceRef)surface);
}

void porthole_native_surface_unhold(void *surface) {
  IOSurfaceDecrementUseCount((IOSurfaceRef)surface);
}

int32_t porthole_native_surface_in_use(void *surface) {
  return IOSurfaceIsInUse((IOSurfaceRef)surface) ? 1 : 0;
}

uint32_t porthole_native_surface_width(void *surface) {
  return (uint32_t)IOSurfaceGetWidth((IOSurfaceRef)surface);
}

uint32_t porthole_native_surface_height(void *surface) {
  return (uint32_t)IOSurfaceGetHeight((IOSurfaceRef)surface);
}

// Copies tightly-packed pixels (len == width * height * bytesPerElement)
// into / out of a surface, handling the surface's row stride.
static char *porthole_native_surface_copy(void *surfacePtr, uint8_t *pixels, size_t len, bool toSurface) {
  IOSurfaceRef surface = (IOSurfaceRef)surfacePtr;
  size_t height = IOSurfaceGetHeight(surface);
  size_t rowBytes = IOSurfaceGetWidth(surface) * IOSurfaceGetBytesPerElement(surface);
  if (height == 0 || len != rowBytes * height) {
    return porthole_native_copy_error([NSString
        stringWithFormat:@"pixel buffer is %zu bytes; surface wants %zu", len, rowBytes * height]);
  }
  uint32_t options = toSurface ? 0 : kIOSurfaceLockReadOnly;
  if (IOSurfaceLock(surface, options, NULL) != kIOReturnSuccess) {
    return porthole_native_copy_error(@"IOSurfaceLock failed");
  }
  uint8_t *base = IOSurfaceGetBaseAddress(surface);
  size_t stride = IOSurfaceGetBytesPerRow(surface);
  for (size_t row = 0; row < height; row++) {
    if (toSurface) {
      memcpy(base + row * stride, pixels + row * rowBytes, rowBytes);
    } else {
      memcpy(pixels + row * rowBytes, base + row * stride, rowBytes);
    }
  }
  IOSurfaceUnlock(surface, options, NULL);
  return NULL;
}

char *porthole_native_surface_write(void *surface, const uint8_t *pixels, size_t len) {
  return porthole_native_surface_copy(surface, (uint8_t *)pixels, len, true);
}

char *porthole_native_surface_read(void *surface, uint8_t *pixels, size_t len) {
  return porthole_native_surface_copy(surface, pixels, len, false);
}

// ---- Surface pool ----------------------------------------------------------

@interface PortholeNativePool : NSObject
@property(nonatomic, strong) NSMutableArray<id<MTLTexture>> *textures;
@property(nonatomic, assign) CFMutableArrayRef surfaces; // IOSurfaceRefs, retained by the array
@property(nonatomic, assign) uint32_t fourcc;
@end
@implementation PortholeNativePool
- (void)dealloc {
  if (_surfaces != NULL) {
    CFRelease(_surfaces);
  }
}
@end

static IOSurfaceRef porthole_native_pool_surface(PortholeNativePool *pool, uint32_t slotId) {
  return (IOSurfaceRef)CFArrayGetValueAtIndex(pool.surfaces, slotId);
}

char *porthole_native_pool_create(void *metalPtr, uint32_t width, uint32_t height, uint32_t fourcc,
                                  uint32_t bytesPerElement, uint64_t mtlPixelFormat,
                                  uint32_t slotCount, uint64_t reservedBytes, void **outPool) {
  *outPool = NULL;
  PortholeNativeSurfaceLayout layout;
  uint64_t totalBytes;
  if (slotCount == 0 || !porthole_native_surface_layout(width, height, bytesPerElement, &layout) ||
      __builtin_mul_overflow((uint64_t)layout.allocationSize, (uint64_t)slotCount, &totalBytes)) {
    return porthole_native_copy_error(@"invalid or overflowing native pool dimensions");
  }
  if (totalBytes > reservedBytes) {
    return porthole_native_copy_error(@"native pool exceeds reserved allocation bytes");
  }
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  PortholeNativePool *pool = [[PortholeNativePool alloc] init];
  pool.textures = [NSMutableArray arrayWithCapacity:slotCount];
  pool.surfaces = CFArrayCreateMutable(NULL, slotCount, &kCFTypeArrayCallBacks);
  pool.fourcc = fourcc;

  MTLTextureDescriptor *descriptor =
      [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:(MTLPixelFormat)mtlPixelFormat
                                                         width:width
                                                        height:height
                                                     mipmapped:NO];
  descriptor.usage = MTLTextureUsageShaderRead;
  descriptor.storageMode = MTLStorageModeShared;

  for (uint32_t slot = 0; slot < slotCount; slot++) {
    IOSurfaceRef surface = porthole_native_create_surface(width, height, fourcc, bytesPerElement, layout);
    if (surface == NULL) {
      return porthole_native_copy_error(
          [NSString stringWithFormat:@"IOSurfaceCreate failed for pool slot %u", slot]);
    }
    CFArrayAppendValue(pool.surfaces, surface);
    CFRelease(surface); // the array holds the reference now
    id<MTLTexture> texture = [metal.device newTextureWithDescriptor:descriptor
                                                           iosurface:surface
                                                               plane:0];
    if (texture == nil) {
      return porthole_native_copy_error(
          [NSString stringWithFormat:@"Metal texture creation failed for pool slot %u", slot]);
    }
    [pool.textures addObject:texture];
  }
  *outPool = (__bridge_retained void *)pool;
  return NULL;
}

void porthole_native_pool_destroy(void *poolPtr) {
  (void)(__bridge_transfer PortholeNativePool *)poolPtr;
}

int32_t porthole_native_pool_surface_in_use(void *poolPtr, uint32_t slotId) {
  PortholeNativePool *pool = (__bridge PortholeNativePool *)poolPtr;
  return IOSurfaceIsInUse(porthole_native_pool_surface(pool, slotId)) ? 1 : 0;
}

// Returns the slot's IOSurface at +1 for setup-channel export.
void *porthole_native_pool_copy_surface(void *poolPtr, uint32_t slotId) {
  PortholeNativePool *pool = (__bridge PortholeNativePool *)poolPtr;
  IOSurfaceRef surface = porthole_native_pool_surface(pool, slotId);
  CFRetain(surface);
  return surface;
}

// ---- Shared event fence ----------------------------------------------------

char *porthole_native_event_create(void *metalPtr, void **outEvent) {
  *outEvent = NULL;
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  id<MTLSharedEvent> event = [metal.device newSharedEvent];
  if (event == nil) {
    return porthole_native_copy_error(@"failed to create MTLSharedEvent");
  }
  *outEvent = (__bridge_retained void *)event;
  return NULL;
}

void porthole_native_event_destroy(void *eventPtr) {
  (void)(__bridge_transfer id<MTLSharedEvent>)eventPtr;
}

// Returns a +1 MTLSharedEventHandle. It can cross a process boundary only
// inside an NSXPCCoder message (ADR-0007); in-process it resolves directly.
void *porthole_native_event_copy_handle(void *eventPtr) {
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  MTLSharedEventHandle *handle = [event newSharedEventHandle];
  return (__bridge_retained void *)handle;
}

void porthole_native_object_release(void *object) {
  (void)(__bridge_transfer id)object;
}

char *porthole_native_event_from_handle(void *metalPtr, void *handlePtr, void **outEvent) {
  *outEvent = NULL;
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  MTLSharedEventHandle *handle = (__bridge MTLSharedEventHandle *)handlePtr;
  id<MTLSharedEvent> event = [metal.device newSharedEventWithHandle:handle];
  if (event == nil) {
    return porthole_native_copy_error(@"failed to resolve MTLSharedEvent from handle");
  }
  *outEvent = (__bridge_retained void *)event;
  return NULL;
}

uint64_t porthole_native_event_signaled_value(void *eventPtr) {
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  return event.signaledValue;
}

void porthole_native_event_signal_cpu(void *eventPtr, uint64_t value) {
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  event.signaledValue = value;
}

int32_t porthole_native_event_wait(void *eventPtr, uint64_t value, uint64_t timeoutMs) {
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  return [event waitUntilSignaledValue:value timeoutMS:timeoutMs] ? 1 : 0;
}

// ---- Staging (blit + signal on one command buffer) --------------------------

@interface PortholeNativeStage : NSObject
@property(nonatomic, strong) id<MTLCommandBuffer> commandBuffer;
@end
@implementation PortholeNativeStage
@end

// Encodes a full-texture copy from the captured surface into the pool slot.
// The command buffer is NOT committed: porthole_native_stage_commit encodes
// the fence signal on the same buffer and commits, so pixels-complete and
// timeline-signal are inseparable on the GPU timeline.
char *porthole_native_stage_blit(void *metalPtr, void *poolPtr, uint32_t slotId, void *srcSurfacePtr,
                                 void **outStage) {
  *outStage = NULL;
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  PortholeNativePool *pool = (__bridge PortholeNativePool *)poolPtr;
  IOSurfaceRef src = (IOSurfaceRef)srcSurfacePtr;
  id<MTLTexture> dst = pool.textures[slotId];

  if (IOSurfaceGetPixelFormat(src) != pool.fourcc) {
    return porthole_native_copy_error([NSString
        stringWithFormat:@"captured surface pixel format %08x does not match pool format %08x",
                         IOSurfaceGetPixelFormat(src), pool.fourcc]);
  }
  if (IOSurfaceGetWidth(src) != dst.width || IOSurfaceGetHeight(src) != dst.height) {
    return porthole_native_copy_error([NSString
        stringWithFormat:@"captured surface is %zux%zu; pool is %lux%lu (a resize is a new pool)",
                         IOSurfaceGetWidth(src), IOSurfaceGetHeight(src), (unsigned long)dst.width,
                         (unsigned long)dst.height]);
  }

  MTLTextureDescriptor *descriptor =
      [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:dst.pixelFormat
                                                         width:dst.width
                                                        height:dst.height
                                                     mipmapped:NO];
  descriptor.usage = MTLTextureUsageShaderRead;
  descriptor.storageMode = MTLStorageModeShared;
  id<MTLTexture> srcTexture = [metal.device newTextureWithDescriptor:descriptor
                                                            iosurface:src
                                                                plane:0];
  if (srcTexture == nil) {
    return porthole_native_copy_error(@"Metal texture creation failed for captured surface");
  }

  id<MTLCommandBuffer> commandBuffer = [metal.queue commandBuffer];
  if (commandBuffer == nil) {
    return porthole_native_copy_error(@"failed to create Metal command buffer");
  }
  id<MTLBlitCommandEncoder> blit = [commandBuffer blitCommandEncoder];
  [blit copyFromTexture:srcTexture toTexture:dst];
  [blit endEncoding];

  PortholeNativeStage *stage = [[PortholeNativeStage alloc] init];
  stage.commandBuffer = commandBuffer;
  *outStage = (__bridge_retained void *)stage;
  return NULL;
}

// Consumes the stage: encodes the timeline signal after the blit and commits.
// A renderer may use a different queue every frame. Order timeline
// advances across queues so a later value cannot release an earlier write.
static void signalReady(id<MTLCommandBuffer> buffer, id<MTLSharedEvent> event, uint64_t value) {
  if (value > 1 && event.signaledValue < value - 1) {
    [buffer encodeWaitForEvent:event value:value - 1];
  }
  [buffer encodeSignalEvent:event value:value];
  [buffer commit];
}

char *porthole_native_render_ready(void *queuePtr, void *eventPtr, uint64_t value) {
  @autoreleasepool {
    id<MTLCommandQueue> queue = (__bridge id<MTLCommandQueue>)queuePtr;
    id<MTLCommandBuffer> buffer = [queue commandBuffer];
    if (!buffer) return porthole_native_copy_error(@"missing renderer command buffer");
    signalReady(buffer, (__bridge id<MTLSharedEvent>)eventPtr, value);
    return NULL;
  }
}

char *porthole_native_stage_commit(void *stagePtr, void *eventPtr, uint64_t value) {
  PortholeNativeStage *stage = (__bridge_transfer PortholeNativeStage *)stagePtr;
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  [stage.commandBuffer encodeSignalEvent:event value:value];
  [stage.commandBuffer commit];
  return NULL;
}

// Releases a stage that will never be committed (an error path between
// stage_frame and signal_fence). The encoded work is discarded.
void porthole_native_stage_destroy(void *stagePtr) {
  (void)(__bridge_transfer PortholeNativeStage *)stagePtr;
}

// ---- Consumer GPU-ordered sample (the viewer's present, to a readback) -------

// Mirrors what a viewer does to present a native frame, but blits into an
// offscreen shared texture and reads it back so the path is testable without
// a display. The ordering is the whole point: the consumer command buffer
// GPU-waits for `fenceValue` on `eventPtr` (the consumer device's resolution
// of the producer's MTLSharedEventHandle) BEFORE the blit samples the
// surface, so the readback can only observe pixels the producer's staging
// blit already finished. There is no CPU fence wait; waitUntilCompleted here
// is test synchronization for the readback, not the frame fence.
//
// `metalPtr` is the consumer's own device (distinct from the producer's, as
// in a real viewer); `srcSurfacePtr` is a borrowed IOSurfaceRef; `outPixels`
// must hold width*height*4 bytes (BGRA8).
char *porthole_native_consumer_sample_ordered(void *metalPtr, void *eventPtr, uint64_t fenceValue, void *srcSurfacePtr,
                                      uint32_t width, uint32_t height, uint8_t *outPixels, size_t outLen,
                                      void *releaseEventPtr, uint64_t releaseValue,
                                      void *gateEventPtr, uint64_t gateValue,
                                      void *submittedEventPtr, uint64_t submittedValue) {
  PortholeNativeMetal *metal = (__bridge PortholeNativeMetal *)metalPtr;
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  IOSurfaceRef src = (IOSurfaceRef)srcSurfacePtr;
  size_t wanted = (size_t)width * (size_t)height * 4;
  if (outLen < wanted) {
    return porthole_native_copy_error(
        [NSString stringWithFormat:@"readback buffer is %zu bytes; sample needs %zu", outLen, wanted]);
  }

  MTLTextureDescriptor *descriptor =
      [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                         width:width
                                                        height:height
                                                     mipmapped:NO];
  descriptor.usage = MTLTextureUsageShaderRead;
  descriptor.storageMode = MTLStorageModeShared;
  // Zero-copy latch of the received surface into a texture on our device.
  id<MTLTexture> srcTexture = [metal.device newTextureWithDescriptor:descriptor iosurface:src plane:0];
  if (srcTexture == nil) {
    return porthole_native_copy_error(@"Metal texture creation failed for received surface");
  }
  id<MTLTexture> offscreen = [metal.device newTextureWithDescriptor:descriptor];
  if (offscreen == nil) {
    return porthole_native_copy_error(@"offscreen texture creation failed");
  }

  id<MTLCommandBuffer> commandBuffer = [metal.queue commandBuffer];
  if (commandBuffer == nil) {
    return porthole_native_copy_error(@"failed to create consumer command buffer");
  }
  // GPU-side wait: nothing in this buffer samples the surface until the
  // producer's timeline reaches fenceValue.
  [commandBuffer encodeWaitForEvent:event value:fenceValue];
  if (gateEventPtr != NULL) {
    [commandBuffer encodeWaitForEvent:(__bridge id<MTLSharedEvent>)gateEventPtr value:gateValue];
  }
  id<MTLBlitCommandEncoder> blit = [commandBuffer blitCommandEncoder];
  [blit copyFromTexture:srcTexture toTexture:offscreen];
  [blit endEncoding];
  if (releaseEventPtr != NULL) {
    [commandBuffer encodeSignalEvent:(__bridge id<MTLSharedEvent>)releaseEventPtr value:releaseValue];
  }
  [commandBuffer commit];
  // Test/diagnostic notification only. This is deliberately NOT the release
  // event: commit means submission, while release is encoded after GPU use.
  if (submittedEventPtr != NULL) {
    id<MTLSharedEvent> submitted = (__bridge id<MTLSharedEvent>)submittedEventPtr;
    submitted.signaledValue = submittedValue;
  }
  [commandBuffer waitUntilCompleted];

  if (commandBuffer.status != MTLCommandBufferStatusCompleted) {
    return porthole_native_copy_error(
        [NSString stringWithFormat:@"consumer command buffer failed (status %ld)", (long)commandBuffer.status]);
  }
  [offscreen getBytes:outPixels
          bytesPerRow:(NSUInteger)width * 4
           fromRegion:MTLRegionMake2D(0, 0, width, height)
          mipmapLevel:0];
  return NULL;
}

char *porthole_native_consumer_sample(void *metalPtr, void *eventPtr, uint64_t fenceValue, void *srcSurfacePtr,
                                      uint32_t width, uint32_t height, uint8_t *outPixels, size_t outLen) {
  return porthole_native_consumer_sample_ordered(metalPtr, eventPtr, fenceValue, srcSurfacePtr,
      width, height, outPixels, outLen, NULL, 0, NULL, 0, NULL, 0);
}

// ---- Bounded deferred-release notifications -------------------------------

// The block owns this token, which owns the Rust wake. No reference from the
// token to the event or claim mapping creates an event/callback ownership cycle.
@interface PortholeReleaseNotification : NSObject
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) void (*notify)(void *);
@property(nonatomic, assign) void (*destroy)(void *);
@end
@implementation PortholeReleaseNotification
- (void)dealloc {
  if (_destroy != NULL) { _destroy(_context); }
}
@end

void porthole_native_event_notify(void *eventPtr, uint64_t value, void *context,
                                  void (*notify)(void *), void (*destroy)(void *)) {
  static MTLSharedEventListener *listener;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    listener = [[MTLSharedEventListener alloc] init];
  });
  PortholeReleaseNotification *token = [[PortholeReleaseNotification alloc] init];
  token.context = context;
  token.notify = notify;
  token.destroy = destroy;
  id<MTLSharedEvent> event = (__bridge id<MTLSharedEvent>)eventPtr;
  // MTLEvent.h guarantees notification at value or higher, including an event
  // that has already reached the value when this registration races completion.
  [event notifyListener:listener atValue:value block:^(id<MTLSharedEvent> completed, uint64_t signaled) {
    (void)completed;
    (void)signaled;
    token.notify(token.context);
  }];
}

// ---- Images for a source linked into this program (jackstay_linked.h) ------

void *porthole_native_object_retain(void *object) {
  return (__bridge_retained void *)(__bridge id)object;
}

void *porthole_native_queue_device(void *queue) {
  return (__bridge_retained void *)((__bridge id<MTLCommandQueue>)queue).device;
}

// A texture on the viewer's own device, for the GPU alone. Metal tracks its
// hazards, so on a shared queue submission order is all a reader needs.
char *porthole_native_linked_texture(void *devicePtr, uint32_t width, uint32_t height,
                                     uint64_t mtlPixelFormat, void **outTexture) {
  *outTexture = NULL;
  id<MTLDevice> device = (__bridge id<MTLDevice>)devicePtr;
  MTLTextureDescriptor *descriptor =
      [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:(MTLPixelFormat)mtlPixelFormat
                                                         width:width
                                                        height:height
                                                     mipmapped:NO];
  descriptor.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageRenderTarget;
  descriptor.storageMode = MTLStorageModePrivate;
  id<MTLTexture> texture = [device newTextureWithDescriptor:descriptor];
  if (texture == nil) {
    return porthole_native_copy_error(@"Metal texture creation failed for a linked source");
  }
  *outTexture = (__bridge_retained void *)texture;
  return NULL;
}

char *porthole_native_linked_event(void *devicePtr, void **outEvent, void **outHandle) {
  *outEvent = NULL;
  *outHandle = NULL;
  id<MTLSharedEvent> event = [(__bridge id<MTLDevice>)devicePtr newSharedEvent];
  MTLSharedEventHandle *handle = [event newSharedEventHandle];
  if (event == nil || handle == nil) {
    return porthole_native_copy_error(@"failed to create a linked image's MTLSharedEvent");
  }
  *outEvent = (__bridge_retained void *)event;
  *outHandle = (__bridge_retained void *)handle;
  return NULL;
}
