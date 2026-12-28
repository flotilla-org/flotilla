// The callback owns only the timeline. Neither the window nor any Metal
// texture must be retained by an outstanding display receipt.
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>
#import <Metal/Metal.h>
#import <stdatomic.h>

uint64_t prism_probe_now(void);

@interface PrismProbeTimeline : NSObject {
@public
    _Atomic uint64_t latest, completed, willClose, nilDrawables;
    _Atomic uint64_t callback[2048];
    uint64_t requested[2048], acquired[2048], width[2048], height[2048];
    BOOL trace;
    _Atomic uint64_t nanoseconds[2048];
}
@end
@implementation PrismProbeTimeline
- (void)observedClose:(NSNotification *)notification {
    atomic_store(&willClose, prism_probe_now());
}
@end

@interface PrismProbeLayer : CAMetalLayer {
@public
    PrismProbeTimeline *timeline;
    uint64_t serial;
}
@end
@implementation PrismProbeLayer
- (id<CAMetalDrawable>)nextDrawable {
    PrismProbeTimeline *log = timeline;
    uint64_t start = log && log->trace ? prism_probe_now() : 0;
    id<CAMetalDrawable> d = [super nextDrawable];
    if (!d && start) atomic_fetch_add(&log->nilDrawables, 1);
    if (d && log) {
        uint64_t n = ++serial;
        if (start && n < 2048) {
            log->requested[n] = start;
            log->acquired[n] = prism_probe_now();
            log->width[n] = d.texture.width;
            log->height[n] = d.texture.height;
        }
        [d addPresentedHandler:^(id<MTLDrawable> displayed) {
            atomic_fetch_add(&log->completed, 1);
            if (start && n < 2048) atomic_store(&log->callback[n], prism_probe_now());
            double stamp = displayed.presentedTime;
            if (n < 2048) atomic_store(&log->nanoseconds[n], stamp > 0 ? (uint64_t)(stamp * 1e9) : UINT64_MAX);
            if (stamp > 0) __atomic_fetch_max((uint64_t *)&log->latest, n, __ATOMIC_RELEASE);
        }];
    }
    return d;
}
@end

void *prism_probe_layer(void *raw, _Bool trace, _Bool immediate_close) {
    NSView *view = (__bridge NSView *)raw;
    if (immediate_close) view.window.animationBehavior = NSWindowAnimationBehaviorNone;
    PrismProbeLayer *layer = [PrismProbeLayer layer];
    layer->timeline = [PrismProbeTimeline new];
    layer->timeline->trace = trace;
    // Selector registration is non-retaining. The receipt must never own the window.
    if (layer->timeline->trace && view.window) {
        [[NSNotificationCenter defaultCenter] addObserver:layer->timeline
            selector:@selector(observedClose:) name:NSWindowWillCloseNotification object:view.window];
    }
    layer.contentsScale = view.window.backingScaleFactor;
    view.wantsLayer = YES;
    layer.frame = view.layer.bounds;
    layer.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
    [view.layer addSublayer:layer];
    return (__bridge_retained void *)layer;
}
void prism_probe_drop(void *raw) { (void)CFBridgingRelease(raw); }
uint64_t prism_probe_serial(void *raw) { return ((__bridge PrismProbeLayer *)raw)->serial; }
uint64_t prism_probe_latest(void *raw) { return atomic_load(&((__bridge PrismProbeLayer *)raw)->timeline->latest); }
uint64_t prism_probe_stamp(void *raw, uint64_t n) {
    return n < 2048 ? atomic_load(&((__bridge PrismProbeLayer *)raw)->timeline->nanoseconds[n]) : 0;
}

// Same host time domain as MTLDrawable.presentedTime.
uint64_t prism_probe_now(void) { return (uint64_t)(CACurrentMediaTime() * 1e9); }

void prism_probe_acquisition(void *raw, uint64_t n, uint64_t out[5]) {
    PrismProbeTimeline *log = ((__bridge PrismProbeLayer *)raw)->timeline;
    if (n >= 2048) return;
    out[0] = log->requested[n];
    out[1] = log->acquired[n];
    out[2] = atomic_load(&log->callback[n]);
    out[3] = log->width[n];
    out[4] = log->height[n];
}

uint64_t prism_probe_completed(void *raw) {
    return atomic_load(&((__bridge PrismProbeLayer *)raw)->timeline->completed);
}

#import <mach/mach.h>

void prism_probe_residency(void *raw, uint64_t *out) {
    task_vm_info_data_t info;
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    if (task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count) == KERN_SUCCESS) {
        out[0] = info.phys_footprint;
    }
    out[1] = ((__bridge PrismProbeLayer *)raw).device.currentAllocatedSize;
}

// Keep only the completion log when a viewer closes with a drawable in flight.
void *prism_probe_receipts(void *raw) {
    return (__bridge_retained void *)((__bridge PrismProbeLayer *)raw)->timeline;
}
uint64_t prism_probe_retired_stamp(void *raw, uint64_t n) {
    return n < 2048 ? atomic_load(&((__bridge PrismProbeTimeline *)raw)->nanoseconds[n]) : 0;
}

void prism_probe_window_trace(void *raw, uint64_t *out) {
    PrismProbeTimeline *log = (__bridge PrismProbeTimeline *)raw;
    out[0] = atomic_load(&log->willClose);
    out[1] = atomic_load(&log->nilDrawables);
}
