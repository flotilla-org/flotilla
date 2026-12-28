// The callback owns only the timeline. Neither the window nor any Metal
// texture must be retained by an outstanding display receipt.
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>
#import <Metal/Metal.h>
#import <stdatomic.h>

uint64_t helm_now(void);

@interface HelmTimeline : NSObject {
@public
    _Atomic uint64_t latest, completed;
    _Atomic uint64_t callback[512];
    uint64_t requested[512], acquired[512], width[512], height[512];
    BOOL trace;
    _Atomic uint64_t nanoseconds[512];
}
@end
@implementation HelmTimeline
@end

@interface HelmLayer : CAMetalLayer {
@public
    HelmTimeline *timeline;
    uint64_t serial;
}
@end
@implementation HelmLayer
- (id<CAMetalDrawable>)nextDrawable {
    HelmTimeline *log = timeline;
    uint64_t start = log && log->trace ? helm_now() : 0;
    id<CAMetalDrawable> d = [super nextDrawable];
    if (d && log) {
        uint64_t n = ++serial;
        if (start && n < 512) {
            log->requested[n] = start;
            log->acquired[n] = helm_now();
            log->width[n] = d.texture.width;
            log->height[n] = d.texture.height;
        }
        [d addPresentedHandler:^(id<MTLDrawable> displayed) {
            atomic_fetch_add(&log->completed, 1);
            if (start && n < 512) atomic_store(&log->callback[n], helm_now());
            double stamp = displayed.presentedTime;
            if (n < 512) atomic_store(&log->nanoseconds[n], stamp > 0 ? (uint64_t)(stamp * 1e9) : UINT64_MAX);
            if (stamp > 0) __atomic_fetch_max((uint64_t *)&log->latest, n, __ATOMIC_RELEASE);
        }];
    }
    return d;
}
@end

void *helm_layer(void *raw) {
    NSView *view = (__bridge NSView *)raw;
    if (getenv("HELM_DIRECT_CLOSE")) view.window.animationBehavior = NSWindowAnimationBehaviorNone;
    HelmLayer *layer = [HelmLayer layer];
    layer->timeline = [HelmTimeline new];
    layer->timeline->trace = getenv("HELM_TRACE") != NULL;
    layer.contentsScale = view.window.backingScaleFactor;
    view.wantsLayer = YES;
    layer.frame = view.layer.bounds;
    layer.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
    [view.layer addSublayer:layer];
    return (__bridge_retained void *)layer;
}
void helm_drop(void *raw) { (void)CFBridgingRelease(raw); }
uint64_t helm_serial(void *raw) { return ((__bridge HelmLayer *)raw)->serial; }
uint64_t helm_latest(void *raw) { return atomic_load(&((__bridge HelmLayer *)raw)->timeline->latest); }
uint64_t helm_stamp(void *raw, uint64_t n) {
    return n < 512 ? atomic_load(&((__bridge HelmLayer *)raw)->timeline->nanoseconds[n]) : 0;
}

// Same host time domain as MTLDrawable.presentedTime.
uint64_t helm_now(void) { return (uint64_t)(CACurrentMediaTime() * 1e9); }

void helm_acquisition(void *raw, uint64_t n, uint64_t out[5]) {
    HelmTimeline *log = ((__bridge HelmLayer *)raw)->timeline;
    if (n >= 512) return;
    out[0] = log->requested[n];
    out[1] = log->acquired[n];
    out[2] = atomic_load(&log->callback[n]);
    out[3] = log->width[n];
    out[4] = log->height[n];
}

uint64_t helm_completed(void *raw) {
    return atomic_load(&((__bridge HelmLayer *)raw)->timeline->completed);
}

#import <mach/mach.h>

void helm_residency(void *raw, uint64_t *out) {
    task_vm_info_data_t info;
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    if (task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count) == KERN_SUCCESS) {
        out[0] = info.phys_footprint;
    }
    out[1] = ((__bridge HelmLayer *)raw).device.currentAllocatedSize;
}

// Keep only the completion log when a viewer closes with a drawable in flight.
void *helm_receipts(void *raw) {
    return (__bridge_retained void *)((__bridge HelmLayer *)raw)->timeline;
}
uint64_t helm_retired_stamp(void *raw, uint64_t n) {
    return n < 512 ? atomic_load(&((__bridge HelmTimeline *)raw)->nanoseconds[n]) : 0;
}
