#import <Foundation/Foundation.h>
#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <VideoToolbox/VideoToolbox.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <ApplicationServices/ApplicationServices.h>
#import <AudioToolbox/AudioToolbox.h>
#import <os/lock.h>

#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <math.h>
#include <dlfcn.h>
#include <sys/sysctl.h>
#include <time.h>

typedef struct {
    uint32_t display_id;
    int32_t x;
    int32_t y;
    uint32_t logical_w;
    uint32_t logical_h;
    uint32_t pixel_w;
    uint32_t pixel_h;
    uint32_t hz;
    int32_t is_primary;
} MacDisplayInfo;

typedef void (*MacVideoCallback)(
    void *ctx,
    const uint8_t *data,
    size_t len,
    uint32_t width,
    uint32_t height,
    int32_t is_keyframe,
    uint64_t pts_us
);

typedef int32_t (*MacCanEncodeCallback)(
    void *ctx,
    int32_t is_idr
);

typedef struct {
    uint32_t x;
    uint32_t y;
    uint32_t w;
    uint32_t h;
} MacDirtyRect;

typedef void (*MacAudioCallback)(
    void *ctx,
    const uint8_t *pcm_bytes,
    size_t len
);

static void copy_err(char *buf, size_t cap, NSString *msg) {
    if (!buf || cap == 0) return;
    const char *utf8 = msg ? [msg UTF8String] : "unknown macOS media error";
    if (!utf8) utf8 = "unknown macOS media error";
    strlcpy(buf, utf8, cap);
}

int32_t macmedia_has_screen_permission(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int32_t macmedia_request_screen_permission(void) {
    return CGRequestScreenCaptureAccess() ? 1 : 0;
}

int32_t macmedia_has_accessibility_permission(void) {
    if (AXIsProcessTrusted()) return 1;
    if (@available(macOS 10.15, *)) {
        if (CGPreflightPostEventAccess()) return 1;
    }
    return 0;
}

void macmedia_free_buf(uint8_t *ptr) {
    if (ptr) free(ptr);
}

static os_unfair_lock g_vdisp_lock = OS_UNFAIR_LOCK_INIT;
static id g_vdisp_obj = nil;
static CGDirectDisplayID g_vdisp_id = kCGNullDirectDisplay;
static CGDirectDisplayID g_vdisp_orig_main = kCGNullDirectDisplay;
static CGDisplayModeRef g_vdisp_saved_mode = NULL;
static uint32_t g_vdisp_serial = 1;

@interface AstmoraCGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)width height:(unsigned int)height refreshRate:(double)refreshRate;
@end

@interface AstmoraCGVirtualDisplaySettings : NSObject
@property (nonatomic) unsigned int hiDPI;
@property (nonatomic, copy) NSArray *modes;
@end

@interface AstmoraCGVirtualDisplayDescriptor : NSObject
@property (nonatomic) unsigned int vendorID;
@property (nonatomic) unsigned int productID;
@property (nonatomic) unsigned int serialNum;
@property (nonatomic, copy) NSString *name;
@property (nonatomic) CGSize sizeInMillimeters;
@property (nonatomic) unsigned int maxPixelsWide;
@property (nonatomic) unsigned int maxPixelsHigh;
@property (nonatomic) CGPoint redPrimary;
@property (nonatomic) CGPoint greenPrimary;
@property (nonatomic) CGPoint bluePrimary;
@property (nonatomic) CGPoint whitePoint;
@property (nonatomic, strong) dispatch_queue_t queue;
@property (nonatomic, copy) void (^terminationHandler)(id, id);
@end

@interface AstmoraCGVirtualDisplay : NSObject
@property (nonatomic, readonly) CGDirectDisplayID displayID;
- (instancetype)initWithDescriptor:(id)descriptor;
- (BOOL)applySettings:(id)settings;
@end

uint32_t macmedia_display_virtual_id(void) {
    os_unfair_lock_lock(&g_vdisp_lock);
    uint32_t vid = g_vdisp_id;
    os_unfair_lock_unlock(&g_vdisp_lock);
    return vid;
}

static void macmedia_display_restore_unlocked(void) {
    if (g_vdisp_obj) {
        if (g_vdisp_orig_main != kCGNullDirectDisplay) {
            CGDisplayConfigRef rcfg = NULL;
            if (CGBeginDisplayConfiguration(&rcfg) == kCGErrorSuccess && rcfg) {
                CGConfigureDisplayOrigin(rcfg, g_vdisp_orig_main, 0, 0);
                CGCompleteDisplayConfiguration(rcfg, kCGConfigureForSession);
            }
            usleep(150000);
        }
        g_vdisp_obj = nil;
        g_vdisp_id = kCGNullDirectDisplay;
        usleep(300000);
    }
    if (g_vdisp_saved_mode && g_vdisp_orig_main != kCGNullDirectDisplay) {
        CGDisplayConfigRef rcfg = NULL;
        if (CGBeginDisplayConfiguration(&rcfg) == kCGErrorSuccess && rcfg) {
            CGConfigureDisplayWithDisplayMode(rcfg, g_vdisp_orig_main, g_vdisp_saved_mode, NULL);
            CGCompleteDisplayConfiguration(rcfg, kCGConfigureForSession);
        }
        CGDisplayModeRelease(g_vdisp_saved_mode);
        g_vdisp_saved_mode = NULL;
        usleep(200000);
    }
    g_vdisp_orig_main = kCGNullDirectDisplay;
}

int32_t macmedia_display_restore_resolution(void) {
    @autoreleasepool {
        os_unfair_lock_lock(&g_vdisp_lock);
        macmedia_display_restore_unlocked();
        os_unfair_lock_unlock(&g_vdisp_lock);
        return 0;
    }
}

static BOOL macmedia_is_opd2515(void) {
    static int cached = -1;
    if (cached < 0) {
        size_t opdLen = 0;
        cached = (sysctlbyname("kern.opd2515.build_info", NULL, &opdLen, NULL, 0) == 0 && opdLen > 0) ? 1 : 0;
    }
    return cached == 1;
}

int32_t macmedia_is_opd2515_host(void) {
    return macmedia_is_opd2515() ? 1 : 0;
}

static BOOL macmedia_should_skip_resolution_change(CGDirectDisplayID did) {
    const char *env = getenv("ASTMORA_MAC_DISABLE_VIRTUAL_DISPLAY");
    if (env && (strcmp(env, "1") == 0 || strcasecmp(env, "true") == 0)) {
        return YES;
    }
    // Preserve native display mode & ColorSync profile on UniXNU/OPD2515 synthetic panels
    // where CoreGraphics display reconfiguration or CGVirtualDisplay resets Display P3 to (null).
    if (macmedia_is_opd2515()) {
        return YES;
    }
    if (did != kCGNullDirectDisplay &&
        CGDisplayVendorNumber(did) == 0x0610u &&
        CGDisplayModelNumber(did) == 0x2515u) {
        return YES;
    }
    return NO;
}

int32_t macmedia_display_set_resolution(
    uint32_t target_display_id,
    uint32_t pixel_w,
    uint32_t pixel_h,
    uint32_t scale_percent,
    uint32_t *out_active_display_id,
    uint32_t *out_logical_w,
    uint32_t *out_logical_h,
    uint32_t *out_pixel_w,
    uint32_t *out_pixel_h,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        uint32_t reqPxW = (pixel_w < 800 ? 800 : (pixel_w > 3840 ? 3840 : pixel_w)) & ~1u;
        uint32_t reqPxH = (pixel_h < 600 ? 600 : (pixel_h > 2160 ? 2160 : pixel_h)) & ~1u;

        // Compute macOS logical geometry + HiDPI policy matching requested physical size & DPI scale.
        uint32_t hiDPI = 0;
        uint32_t logW = reqPxW;
        uint32_t logH = reqPxH;
        uint32_t backingW = reqPxW;
        uint32_t backingH = reqPxH;

        uint32_t effScale = scale_percent;
        if (effScale == 0 && reqPxW >= 3200) {
            // Default 4K requests with "auto" DPI to crisp 200% Retina HiDPI (1920x1080 logical
            // backed by 3840x2160 pixels) so macOS UI stays comfortable instead of microscopic.
            effScale = 200;
        }
        if (effScale >= 175) {
            uint32_t lw = ((reqPxW / 2) & ~1u);
            uint32_t lh = ((reqPxH / 2) & ~1u);
            if (lw >= 640 && lh >= 480 && lw * 2 <= 3840 && lh * 2 <= 2160) {
                hiDPI = 1;
                logW = lw;
                logH = lh;
                backingW = lw * 2;
                backingH = lh * 2;
            }
        } else if (effScale >= 120) {
            uint32_t lw = ((uint32_t)llround((double)reqPxW * 100.0 / (double)effScale)) & ~1u;
            uint32_t lh = ((uint32_t)llround((double)reqPxH * 100.0 / (double)effScale)) & ~1u;
            // Cap HiDPI backing strictly to 4K (3840x2160) so fractional scales like 150% on a
            // 4K host never silently trigger 5K (5120x2880) WindowServer supersampling + downscale.
            if (lw >= 640 && lh >= 480 && lw * 2 <= 3840 && lh * 2 <= 2160) {
                hiDPI = 1;
                logW = lw;
                logH = lh;
                backingW = lw * 2;
                backingH = lh * 2;
            } else if (reqPxW >= 3200) {
                uint32_t rlw = ((reqPxW / 2) & ~1u);
                uint32_t rlh = ((reqPxH / 2) & ~1u);
                if (rlw >= 640 && rlh >= 480 && rlw * 2 <= 3840 && rlh * 2 <= 2160) {
                    hiDPI = 1;
                    logW = rlw;
                    logH = rlh;
                    backingW = rlw * 2;
                    backingH = rlh * 2;
                }
            }
        }

        os_unfair_lock_lock(&g_vdisp_lock);
        CGDirectDisplayID origMain = g_vdisp_orig_main;
        if (origMain == kCGNullDirectDisplay) {
            origMain = (target_display_id != 0 && target_display_id != g_vdisp_id)
                ? target_display_id
                : CGMainDisplayID();
        }

        if (macmedia_should_skip_resolution_change(origMain)) {
            CGDisplayModeRef cur = CGDisplayCopyDisplayMode(origMain);
            CGRect bounds = CGDisplayBounds(origMain);
            uint32_t cw = cur ? (uint32_t)CGDisplayModeGetWidth(cur) : (uint32_t)llround(bounds.size.width);
            uint32_t ch = cur ? (uint32_t)CGDisplayModeGetHeight(cur) : (uint32_t)llround(bounds.size.height);
            uint32_t cpw = cur ? (uint32_t)CGDisplayModeGetPixelWidth(cur) : cw;
            uint32_t cph = cur ? (uint32_t)CGDisplayModeGetPixelHeight(cur) : ch;
            if (cur) CGDisplayModeRelease(cur);
            if (out_active_display_id) *out_active_display_id = origMain;
            if (out_logical_w) *out_logical_w = cw;
            if (out_logical_h) *out_logical_h = ch;
            if (out_pixel_w) *out_pixel_w = cpw;
            if (out_pixel_h) *out_pixel_h = cph;
            os_unfair_lock_unlock(&g_vdisp_lock);
            return 0;
        }

        // Fast path: prefer a matching native mode on origMain (single-display, zero virtual
        // display overhead). First try exact match; then allow a <= 6% physical-pixel near match
        // with matching HiDPI polarity (e.g. maximized 3788x2058 window -> native 3840x2160 HiDPI).
        NSDictionary *dupOpt = @{ (__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes: @YES };
        CFArrayRef physModes = CGDisplayCopyAllDisplayModes(origMain, (__bridge CFDictionaryRef)dupOpt);
        CGDisplayModeRef nativeMatch = NULL;
        CGDisplayModeRef nearMatch = NULL;
        int64_t bestNearScore = INT64_MAX;
        if (physModes) {
            CFIndex cnt = CFArrayGetCount(physModes);
            for (CFIndex i = 0; i < cnt; i++) {
                CGDisplayModeRef m = (CGDisplayModeRef)CFArrayGetValueAtIndex(physModes, i);
                uint32_t mw = (uint32_t)CGDisplayModeGetWidth(m);
                uint32_t mh = (uint32_t)CGDisplayModeGetHeight(m);
                uint32_t mpw = (uint32_t)CGDisplayModeGetPixelWidth(m);
                uint32_t mph = (uint32_t)CGDisplayModeGetPixelHeight(m);
                if (abs((int)mw - (int)logW) <= 4 && abs((int)mh - (int)logH) <= 4 &&
                    abs((int)mpw - (int)backingW) <= 8 && abs((int)mph - (int)backingH) <= 8) {
                    nativeMatch = CGDisplayModeRetain(m);
                    break;
                }
                BOOL modeHiDPI = (mpw > mw && mph > mh);
                if (modeHiDPI == (hiDPI != 0)) {
                    int dw = abs((int)mpw - (int)backingW);
                    int dh = abs((int)mph - (int)backingH);
                    int tolW = (int)(backingW * 6 / 100) + 8;
                    int tolH = (int)(backingH * 6 / 100) + 8;
                    if (dw <= tolW && dh <= tolH) {
                        int64_t score = (int64_t)dw + (int64_t)dh;
                        if (score < bestNearScore) {
                            bestNearScore = score;
                            if (nearMatch) CGDisplayModeRelease(nearMatch);
                            nearMatch = CGDisplayModeRetain(m);
                        }
                    }
                }
            }
            CFRelease(physModes);
        }
        if (!nativeMatch && nearMatch) {
            nativeMatch = nearMatch;
            nearMatch = NULL;
        }
        if (nearMatch) {
            CGDisplayModeRelease(nearMatch);
            nearMatch = NULL;
        }

        if (nativeMatch) {
            if (g_vdisp_obj) {
                CGDisplayConfigRef rcfg = NULL;
                if (CGBeginDisplayConfiguration(&rcfg) == kCGErrorSuccess && rcfg) {
                    CGConfigureDisplayOrigin(rcfg, origMain, 0, 0);
                    CGCompleteDisplayConfiguration(rcfg, kCGConfigureForSession);
                }
                usleep(120000);
                g_vdisp_obj = nil;
                g_vdisp_id = kCGNullDirectDisplay;
                usleep(250000);
            }
            if (!g_vdisp_saved_mode) {
                g_vdisp_saved_mode = CGDisplayCopyDisplayMode(origMain);
            }
            g_vdisp_orig_main = origMain;
            CGDisplayConfigRef cfg = NULL;
            CGError ce = CGBeginDisplayConfiguration(&cfg);
            if (ce == kCGErrorSuccess && cfg) {
                ce = CGConfigureDisplayWithDisplayMode(cfg, origMain, nativeMatch, NULL);
                if (ce == kCGErrorSuccess) {
                    ce = CGCompleteDisplayConfiguration(cfg, kCGConfigureForSession);
                } else {
                    CGCancelDisplayConfiguration(cfg);
                }
            }
            CGDisplayModeRelease(nativeMatch);
            usleep(250000);
            if (ce == kCGErrorSuccess) {
                CGDisplayModeRef cur = CGDisplayCopyDisplayMode(origMain);
                uint32_t cw = cur ? (uint32_t)CGDisplayModeGetWidth(cur) : logW;
                uint32_t ch = cur ? (uint32_t)CGDisplayModeGetHeight(cur) : logH;
                uint32_t cpw = cur ? (uint32_t)CGDisplayModeGetPixelWidth(cur) : backingW;
                uint32_t cph = cur ? (uint32_t)CGDisplayModeGetPixelHeight(cur) : backingH;
                if (cur) CGDisplayModeRelease(cur);
                if (out_active_display_id) *out_active_display_id = origMain;
                if (out_logical_w) *out_logical_w = cw;
                if (out_logical_h) *out_logical_h = ch;
                if (out_pixel_w) *out_pixel_w = cpw;
                if (out_pixel_h) *out_pixel_h = cph;
                os_unfair_lock_unlock(&g_vdisp_lock);
                return 0;
            }
        }

        // Virtual display path: create a native CoreGraphics CGVirtualDisplay at the exact target
        // resolution & HiDPI scale, promote it to Primary (0, 0), and dock origMain to its right.
        Class descCls = NSClassFromString(@"CGVirtualDisplayDescriptor");
        Class dispCls = NSClassFromString(@"CGVirtualDisplay");
        Class setCls = NSClassFromString(@"CGVirtualDisplaySettings");
        Class modeCls = NSClassFromString(@"CGVirtualDisplayMode");
        if (!descCls || !dispCls || !setCls || !modeCls) {
            os_unfair_lock_unlock(&g_vdisp_lock);
            copy_err(err_buf, err_cap, @"macOS CGVirtualDisplay unavailable on this OS version");
            return -1;
        }

        // Tear down any previous virtual display first so WindowServer assigns a clean slot.
        if (g_vdisp_obj) {
            CGDisplayConfigRef rcfg = NULL;
            if (CGBeginDisplayConfiguration(&rcfg) == kCGErrorSuccess && rcfg) {
                CGConfigureDisplayOrigin(rcfg, origMain, 0, 0);
                CGCompleteDisplayConfiguration(rcfg, kCGConfigureForSession);
            }
            usleep(120000);
            g_vdisp_obj = nil;
            g_vdisp_id = kCGNullDirectDisplay;
            usleep(300000);
        }

        uint32_t serial = g_vdisp_serial++;
        AstmoraCGVirtualDisplayDescriptor *desc = [[descCls alloc] init];
        desc.name = @"Astmora Virtual Display";
        desc.maxPixelsWide = backingW;
        desc.maxPixelsHigh = backingH;
        desc.sizeInMillimeters = CGSizeMake(600.0, 600.0 * (double)logH / (double)(logW > 0 ? logW : 1));
        desc.vendorID = 0xA570;
        desc.productID = 0xA5A0u + (serial & 0x1Fu);
        desc.serialNum = serial;
        desc.queue = dispatch_queue_create("ai.astmora.macmedia.vdisp", DISPATCH_QUEUE_SERIAL);
        desc.redPrimary = CGPointMake(0.64, 0.33);
        desc.greenPrimary = CGPointMake(0.30, 0.60);
        desc.bluePrimary = CGPointMake(0.15, 0.06);
        desc.whitePoint = CGPointMake(0.3127, 0.3290);

        AstmoraCGVirtualDisplay *vd = [[dispCls alloc] initWithDescriptor:desc];
        if (!vd || vd.displayID == kCGNullDirectDisplay) {
            os_unfair_lock_unlock(&g_vdisp_lock);
            copy_err(err_buf, err_cap, @"Failed to initialize macOS CGVirtualDisplay");
            return -1;
        }
        CGDirectDisplayID vid = vd.displayID;
        AstmoraCGVirtualDisplaySettings *settings = [[setCls alloc] init];
        settings.hiDPI = hiDPI;
        id modeObj = [[modeCls alloc] initWithWidth:logW height:logH refreshRate:60.0];
        settings.modes = modeObj ? @[ modeObj ] : @[];
        if (![vd applySettings:settings]) {
            vd = nil;
            os_unfair_lock_unlock(&g_vdisp_lock);
            copy_err(err_buf, err_cap, @"CGVirtualDisplay applySettings failed");
            return -1;
        }

        CGDisplayModeRef picked = NULL;
        CGDisplayModeRef fallbackLogical = NULL;
        for (int attempt = 0; attempt < 100 && !picked; attempt++) {
            usleep(50000);
            CFArrayRef all = CGDisplayCopyAllDisplayModes(vid, (__bridge CFDictionaryRef)dupOpt);
            if (!all) continue;
            CFIndex cnt = CFArrayGetCount(all);
            for (CFIndex i = 0; i < cnt; i++) {
                CGDisplayModeRef m = (CGDisplayModeRef)CFArrayGetValueAtIndex(all, i);
                uint32_t mw = (uint32_t)CGDisplayModeGetWidth(m);
                uint32_t mh = (uint32_t)CGDisplayModeGetHeight(m);
                uint32_t mpw = (uint32_t)CGDisplayModeGetPixelWidth(m);
                uint32_t mph = (uint32_t)CGDisplayModeGetPixelHeight(m);
                if (abs((int)mw - (int)logW) <= 2 && abs((int)mh - (int)logH) <= 2) {
                    if (abs((int)mpw - (int)backingW) <= 4 && abs((int)mph - (int)backingH) <= 4) {
                        picked = CGDisplayModeRetain(m);
                        break;
                    }
                    if (!fallbackLogical) {
                        fallbackLogical = CGDisplayModeRetain(m);
                    }
                }
            }
            CFRelease(all);
        }
        if (!picked && fallbackLogical) {
            picked = fallbackLogical;
            fallbackLogical = NULL;
        }
        if (fallbackLogical) {
            CGDisplayModeRelease(fallbackLogical);
            fallbackLogical = NULL;
        }

        if (!picked) {
            vd = nil;
            os_unfair_lock_unlock(&g_vdisp_lock);
            copy_err(err_buf, err_cap, [NSString stringWithFormat:@"Timed out waiting for virtual mode %ux%u (px %ux%u)", logW, logH, backingW, backingH]);
            return -1;
        }

        CGDisplayConfigRef cfg = NULL;
        CGError ce = CGBeginDisplayConfiguration(&cfg);
        if (ce == kCGErrorSuccess && cfg) {
            ce = CGConfigureDisplayWithDisplayMode(cfg, vid, picked, NULL);
            if (ce == kCGErrorSuccess) {
                CGConfigureDisplayOrigin(cfg, vid, 0, 0);
                if (origMain != kCGNullDirectDisplay && origMain != vid) {
                    CGConfigureDisplayOrigin(cfg, origMain, (int32_t)logW, 0);
                }
                ce = CGCompleteDisplayConfiguration(cfg, kCGConfigureForSession);
            } else {
                CGCancelDisplayConfiguration(cfg);
            }
        }
        CGDisplayModeRelease(picked);
        if (ce != kCGErrorSuccess) {
            vd = nil;
            os_unfair_lock_unlock(&g_vdisp_lock);
            copy_err(err_buf, err_cap, [NSString stringWithFormat:@"CGCompleteDisplayConfiguration failed (%d)", (int)ce]);
            return -1;
        }

        // Wait until WindowServer activates the virtual display bounds (> 1x1).
        for (int i = 0; i < 20; i++) {
            usleep(40000);
            CGRect b = CGDisplayBounds(vid);
            if (b.size.width > 10.0 && b.size.height > 10.0) break;
        }

        g_vdisp_orig_main = origMain;
        g_vdisp_obj = vd;
        g_vdisp_id = vid;

        if (out_active_display_id) *out_active_display_id = vid;
        if (out_logical_w) *out_logical_w = logW;
        if (out_logical_h) *out_logical_h = logH;
        if (out_pixel_w) *out_pixel_w = backingW;
        if (out_pixel_h) *out_pixel_h = backingH;
        os_unfair_lock_unlock(&g_vdisp_lock);
        return 0;
    }
}

int32_t macmedia_list_displays(MacDisplayInfo *out, int32_t max_count) {
    if (!out || max_count <= 0) return 0;
    CGDirectDisplayID ids[32];
    uint32_t count = 0;
    uint32_t cap = (uint32_t)(max_count < 32 ? max_count : 32);
    if (CGGetActiveDisplayList(cap, ids, &count) != kCGErrorSuccess) {
        return 0;
    }
    int32_t written = 0;
    for (uint32_t i = 0; i < count && written < max_count; i++) {
        CGDirectDisplayID did = ids[i];
        CGRect bounds = CGDisplayBounds(did);
        uint32_t lw = (uint32_t)llround(bounds.size.width);
        uint32_t lh = (uint32_t)llround(bounds.size.height);
        uint32_t pw = lw;
        uint32_t ph = lh;
        uint32_t hz = 60;
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(did);
        if (mode) {
            size_t mpw = CGDisplayModeGetPixelWidth(mode);
            size_t mph = CGDisplayModeGetPixelHeight(mode);
            if (mpw > 0 && mph > 0) {
                pw = (uint32_t)mpw;
                ph = (uint32_t)mph;
            }
            double rate = CGDisplayModeGetRefreshRate(mode);
            if (rate >= 1.0 && rate <= 480.0) {
                hz = (uint32_t)llround(rate);
            }
            CGDisplayModeRelease(mode);
        }
        if (lw == 0 || lh == 0) continue;
        MacDisplayInfo *info = &out[written++];
        info->display_id = did;
        info->x = (int32_t)llround(bounds.origin.x);
        info->y = (int32_t)llround(bounds.origin.y);
        info->logical_w = lw;
        info->logical_h = lh;
        info->pixel_w = pw;
        info->pixel_h = ph;
        info->hz = hz;
        info->is_primary = CGDisplayIsMain(did) ? 1 : 0;
    }
    return written;
}

// ---------------------------------------------------------------------------
// CoreGraphics CGEvent Input Injection
// ---------------------------------------------------------------------------

int32_t macmedia_mouse_move(double x, double y, int32_t dragged_button) {
    CGPoint pt = CGPointMake(x, y);
    CGEventType evType = kCGEventMouseMoved;
    CGMouseButton btn = kCGMouseButtonLeft;
    if (dragged_button == 1) {
        evType = kCGEventLeftMouseDragged;
        btn = kCGMouseButtonLeft;
    } else if (dragged_button == 2) {
        evType = kCGEventRightMouseDragged;
        btn = kCGMouseButtonRight;
    } else if (dragged_button == 3) {
        evType = kCGEventOtherMouseDragged;
        btn = kCGMouseButtonCenter;
    }
    CGEventRef ev = CGEventCreateMouseEvent(NULL, evType, pt, btn);
    if (!ev) return -1;
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int32_t macmedia_mouse_button(
    double x,
    double y,
    int32_t button,
    int32_t pressed,
    int32_t click_count
) {
    CGPoint pt = CGPointMake(x, y);
    CGMouseButton cgBtn = kCGMouseButtonLeft;
    CGEventType evType = pressed ? kCGEventLeftMouseDown : kCGEventLeftMouseUp;
    if (button == 2) {
        cgBtn = kCGMouseButtonRight;
        evType = pressed ? kCGEventRightMouseDown : kCGEventRightMouseUp;
    } else if (button == 3) {
        cgBtn = kCGMouseButtonCenter;
        evType = pressed ? kCGEventOtherMouseDown : kCGEventOtherMouseUp;
    }
    CGEventRef ev = CGEventCreateMouseEvent(NULL, evType, pt, cgBtn);
    if (!ev) return -1;
    if (click_count > 0) {
        CGEventSetIntegerValueField(ev, kCGMouseEventClickState, (int64_t)click_count);
    }
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int32_t macmedia_mouse_scroll(double x, double y, int32_t dy, int32_t dx) {
    if (isfinite(x) && isfinite(y)) {
        CGEventRef mv = CGEventCreateMouseEvent(NULL, kCGEventMouseMoved, CGPointMake(x, y), kCGMouseButtonLeft);
        if (mv) {
            CGEventPost(kCGHIDEventTap, mv);
            CFRelease(mv);
        }
    }
    CGEventRef ev = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitLine, 2, dy, dx);
    if (!ev) return -1;
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int32_t macmedia_key_event(uint16_t keycode, uint64_t flags, int32_t pressed) {
    CGEventRef ev = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)keycode, pressed != 0);
    if (!ev) return -1;
    if (flags != 0) {
        CGEventSetFlags(ev, (CGEventFlags)flags);
    }
    CGEventPost(kCGHIDEventTap, ev);
    CFRelease(ev);
    return 0;
}

int32_t macmedia_type_unicode(const uint16_t *utf16, size_t len) {
    if (!utf16 || len == 0) return 0;
    // Send in chunks of up to 16 UTF-16 units (within Apple's CGEventKeyboardSetUnicodeString limit).
    size_t offset = 0;
    while (offset < len) {
        size_t chunk = len - offset;
        if (chunk > 16) chunk = 16;
        // Avoid splitting a UTF-16 surrogate pair across chunk boundary.
        if (chunk > 1 && (utf16[offset + chunk - 1] & 0xFC00) == 0xD800) {
            chunk -= 1;
        }
        CGEventRef down = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)0, true);
        CGEventRef up = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)0, false);
        if (!down || !up) {
            if (down) CFRelease(down);
            if (up) CFRelease(up);
            return -1;
        }
        CGEventKeyboardSetUnicodeString(down, (UniCharCount)chunk, (const UniChar *)(utf16 + offset));
        CGEventKeyboardSetUnicodeString(up, (UniCharCount)chunk, (const UniChar *)(utf16 + offset));
        CGEventPost(kCGHIDEventTap, down);
        CGEventPost(kCGHIDEventTap, up);
        CFRelease(down);
        CFRelease(up);
        offset += chunk;
    }
    return 0;
}

int32_t macmedia_release_all_inputs(void) {
    // Release standard modifier keys cleanly.
    const uint16_t mod_keys[] = { 0x37, 0x36, 0x38, 0x3C, 0x3A, 0x3D, 0x3B, 0x3E };
    for (size_t i = 0; i < sizeof(mod_keys) / sizeof(mod_keys[0]); i++) {
        CGEventRef ev = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)mod_keys[i], false);
        if (ev) {
            CGEventSetFlags(ev, 0);
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev);
        }
    }
    return 0;
}

// ---------------------------------------------------------------------------
// Fast Native Single-Frame Display JPEG Capture (ScreenCaptureKit / CG fallback)
// ---------------------------------------------------------------------------

static SCDisplay *find_sc_display(SCShareableContent *content, uint32_t display_id) {
    if (!content || content.displays.count == 0) return nil;
    if (display_id != 0) {
        for (SCDisplay *d in content.displays) {
            if (d.displayID == display_id) return d;
        }
    }
    CGDirectDisplayID mainId = CGMainDisplayID();
    for (SCDisplay *d in content.displays) {
        if (d.displayID == mainId) return d;
    }
    return content.displays.firstObject;
}

static SCShareableContent *fetch_shareable_content_sync(NSError **outErr) {
    __block SCShareableContent *result = nil;
    __block NSError *err = nil;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                               onScreenWindowsOnly:YES
                                                 completionHandler:^(SCShareableContent *content, NSError *error) {
        result = content;
        err = error;
        dispatch_semaphore_signal(sem);
    }];
    dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC));
    if (dispatch_semaphore_wait(sem, timeout) != 0) {
        if (outErr) {
            *outErr = [NSError errorWithDomain:@"macmedia" code:-2 userInfo:@{
                NSLocalizedDescriptionKey: @"ScreenCaptureKit getShareableContent timed out"
            }];
        }
        return nil;
    }
    if (outErr) *outErr = err;
    return result;
}

int32_t macmedia_capture_jpeg(
    uint32_t display_id,
    uint32_t max_edge,
    uint8_t quality,
    uint8_t **out_buf,
    size_t *out_len,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_screen_w,
    uint32_t *out_screen_h,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        if (!out_buf || !out_len) return -1;
        *out_buf = NULL;
        *out_len = 0;

        CGDirectDisplayID targetId = display_id != 0 ? display_id : CGMainDisplayID();
        CGRect bounds = CGDisplayBounds(targetId);
        uint32_t sw = (uint32_t)llround(bounds.size.width);
        uint32_t sh = (uint32_t)llround(bounds.size.height);
        if (sw == 0 || sh == 0) {
            copy_err(err_buf, err_cap, @"Invalid macOS display bounds");
            return -1;
        }
        uint32_t tw = sw;
        uint32_t th = sh;
        if (max_edge > 0 && (tw > max_edge || th > max_edge)) {
            double scale = (double)max_edge / (double)(tw > th ? tw : th);
            tw = (uint32_t)llround((double)tw * scale);
            th = (uint32_t)llround((double)th * scale);
        }
        if (tw < 2) tw = 2;
        if (th < 2) th = 2;
        tw &= ~1u;
        th &= ~1u;

        CGImageRef img = NULL;
        if (@available(macOS 14.0, *)) {
            NSError *scErr = nil;
            SCShareableContent *content = fetch_shareable_content_sync(&scErr);
            SCDisplay *scDisp = find_sc_display(content, targetId);
            if (scDisp) {
                SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:scDisp excludingWindows:@[]];
                SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
                cfg.width = tw;
                cfg.height = th;
                cfg.showsCursor = YES;
                __block CGImageRef captured = NULL;
                __block NSError *capErr = nil;
                dispatch_semaphore_t sem = dispatch_semaphore_create(0);
                [SCScreenshotManager captureImageWithFilter:filter
                                              configuration:cfg
                                          completionHandler:^(CGImageRef sampleImg, NSError *error) {
                    if (sampleImg) captured = CGImageRetain(sampleImg);
                    capErr = error;
                    dispatch_semaphore_signal(sem);
                }];
                dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC));
                if (dispatch_semaphore_wait(sem, timeout) == 0 && captured) {
                    img = captured;
                } else if (capErr) {
                    copy_err(err_buf, err_cap, capErr.localizedDescription);
                }
            } else if (scErr) {
                copy_err(err_buf, err_cap, scErr.localizedDescription);
            }
        }

        if (!img) {
            typedef CGImageRef (*CGDisplayCreateImageFn)(CGDirectDisplayID);
            CGDisplayCreateImageFn legacy_fn = (CGDisplayCreateImageFn)dlsym(RTLD_DEFAULT, "CGDisplayCreateImage");
            if (legacy_fn) {
                img = legacy_fn(targetId);
            }
        }
        if (!img) {
            if (err_buf && err_buf[0] == '\0') {
                copy_err(err_buf, err_cap, @"macOS screen capture failed (grant Screen Recording permission in System Settings)");
            }
            return -1;
        }

        uint32_t actualW = (uint32_t)CGImageGetWidth(img);
        uint32_t actualH = (uint32_t)CGImageGetHeight(img);
        BOOL needsScale = (max_edge > 0 && (actualW > max_edge || actualH > max_edge));
        if (needsScale) {
            double scale = (double)max_edge / (double)(actualW > actualH ? actualW : actualH);
            actualW = (uint32_t)llround((double)actualW * scale);
            actualH = (uint32_t)llround((double)actualH * scale);
        }

        CFMutableDataRef data = CFDataCreateMutable(kCFAllocatorDefault, 0);
        if (!data) {
            CGImageRelease(img);
            copy_err(err_buf, err_cap, @"Failed to allocate JPEG buffer");
            return -1;
        }
        CGImageDestinationRef dest = CGImageDestinationCreateWithData(
            data,
            (__bridge CFStringRef)UTTypeJPEG.identifier,
            1,
            NULL
        );
        if (!dest) {
            CFRelease(data);
            CGImageRelease(img);
            copy_err(err_buf, err_cap, @"Failed to create CGImageDestination for JPEG");
            return -1;
        }
        double q = ((double)(quality < 30 ? 30 : (quality > 95 ? 95 : quality))) / 100.0;
        NSMutableDictionary *opts = [NSMutableDictionary dictionaryWithDictionary:@{
            (__bridge NSString *)kCGImageDestinationLossyCompressionQuality: @(q),
        }];
        if (needsScale) {
            opts[(__bridge NSString *)kCGImageDestinationImageMaxPixelSize] = @(max_edge);
        }
        CGImageDestinationAddImage(dest, img, (__bridge CFDictionaryRef)opts);
        bool ok = CGImageDestinationFinalize(dest);
        CFRelease(dest);
        CGImageRelease(img);

        if (!ok) {
            CFRelease(data);
            copy_err(err_buf, err_cap, @"Failed to encode JPEG image");
            return -1;
        }

        CFIndex len = CFDataGetLength(data);
        uint8_t *buf = (uint8_t *)malloc((size_t)len);
        if (!buf) {
            CFRelease(data);
            copy_err(err_buf, err_cap, @"Out of memory allocating JPEG output");
            return -1;
        }
        memcpy(buf, CFDataGetBytePtr(data), (size_t)len);
        CFRelease(data);

        *out_buf = buf;
        *out_len = (size_t)len;
        if (out_w) *out_w = actualW;
        if (out_h) *out_h = actualH;
        if (out_screen_w) *out_screen_w = sw;
        if (out_screen_h) *out_screen_h = sh;
        return 0;
    }
}

// ---------------------------------------------------------------------------
// Real-Time ScreenCaptureKit + VideoToolbox Hardware H.264 Annex-B Stream
// ---------------------------------------------------------------------------

static void append_start_code(NSMutableData *dst) {
    static const uint8_t sc[4] = { 0x00, 0x00, 0x00, 0x01 };
    [dst appendBytes:sc length:4];
}

@interface AstmoraMacVideoStream : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    SCStream *_stream;
    SCStreamConfiguration *_config;
    VTCompressionSessionRef _vt;
    dispatch_queue_t _queue;
    MacVideoCallback _cb;
    MacCanEncodeCallback _canEncodeCb;
    void *_ctx;
    uint32_t _width;
    uint32_t _height;
    uint32_t _fps;
    uint32_t _bitrate;
    atomic_bool _forceIdr;
    atomic_bool _stopped;
    atomic_int _inFlightEncodes;
    atomic_uint_fast64_t _lastKeyframeNs;
    os_unfair_lock _frameLock;
    CVPixelBufferRef _latestPixelBuf;
    uint64_t _frameSeq;
    uint32_t _dirtyCount;
    BOOL _dirtyOverflow;
    MacDirtyRect _dirtyRects[64];
}
@end

static void apply_vt_bitrate(VTCompressionSessionRef vt, uint32_t bitrate_bps) {
    if (!vt) return;
    int32_t brVal = (int32_t)(bitrate_bps < 400000 ? 400000 : bitrate_bps);
    CFNumberRef brNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &brVal);
    VTSessionSetProperty(vt, kVTCompressionPropertyKey_AverageBitRate, brNum);
    CFRelease(brNum);

    // Allow 2.5x 1-second burst headroom so dense desktop UI IDRs and scrolling Chinese/IDE text
    // never starve on high-DPI displays.
    int64_t limitBytes = (int64_t)((double)brVal / 8.0 * 2.5);
    if (limitBytes < 250000) limitBytes = 250000;
    NSArray *limits = @[ @(limitBytes), @(1.0) ];
    VTSessionSetProperty(vt, kVTCompressionPropertyKey_DataRateLimits, (__bridge CFArrayRef)limits);

    // Match Windows MFT text clarity guards (MinQP=12, adaptive MaxQP by bitrate tier) so desktop
    // text stays razor sharp on LAN/direct links while relaxing QP on weak-network tiers.
    if (@available(macOS 15.0, *)) {
        int32_t minQp = 12;
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_MinAllowedFrameQP, (__bridge CFNumberRef)@(minQp));
    }
    if (@available(macOS 13.0, *)) {
        int32_t maxQp = 0;
        if (brVal >= 14000000) {
            maxQp = 24;
        } else if (brVal >= 8000000) {
            maxQp = 26;
        } else if (brVal >= 4500000) {
            maxQp = 28;
        } else if (brVal >= 2500000) {
            maxQp = 32;
        }
        if (maxQp > 0) {
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxAllowedFrameQP, (__bridge CFNumberRef)@(maxQp));
        } else {
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxAllowedFrameQP, NULL);
        }
    }
}

static CMTime vsync_friendly_frame_interval(uint32_t safeFps) {
    // Give 6% VSync headroom so 60fps/30fps requests snap cleanly on 144Hz/120Hz displays
    // instead of missing a VSync boundary by ~1ms and slipping to 48fps/28.8fps.
    return CMTimeMake(940, (int32_t)(safeFps * 1000));
}

static void vt_output_callback(
    void *outputCallbackRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTEncodeInfoFlags infoFlags,
    CMSampleBufferRef sampleBuffer
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    AstmoraMacVideoStream *self = (__bridge AstmoraMacVideoStream *)outputCallbackRefCon;
    if (self) {
        int prev = atomic_fetch_sub(&self->_inFlightEncodes, 1);
        if (prev <= 0) {
            atomic_store(&self->_inFlightEncodes, 0);
        }
    }
    if (status != noErr || !sampleBuffer || !CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }
    if (!self || atomic_load(&self->_stopped) || !self->_cb) {
        return;
    }

    @autoreleasepool {
        BOOL isKeyframe = YES;
        CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
        if (attachments && CFArrayGetCount(attachments) > 0) {
            CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
            if (dict && CFDictionaryContainsKey(dict, kCMSampleAttachmentKey_NotSync)) {
                CFBooleanRef notSync = (CFBooleanRef)CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
                if (notSync == kCFBooleanTrue) {
                    isKeyframe = NO;
                }
            }
        }

        NSMutableData *annexB = [NSMutableData dataWithCapacity:65536];

        if (isKeyframe) {
            atomic_store(&self->_lastKeyframeNs, clock_gettime_nsec_np(CLOCK_UPTIME_RAW));
            CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
            if (fmt) {
                size_t paramCount = 0;
                int nalHeaderLen = 0;
                if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, 0, NULL, NULL, &paramCount, &nalHeaderLen) == noErr) {
                    for (size_t i = 0; i < paramCount; i++) {
                        const uint8_t *psPtr = NULL;
                        size_t psLen = 0;
                        if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, i, &psPtr, &psLen, NULL, NULL) == noErr && psPtr && psLen > 0) {
                            append_start_code(annexB);
                            [annexB appendBytes:psPtr length:psLen];
                        }
                    }
                }
            }
        }

        CMBlockBufferRef blockBuf = CMSampleBufferGetDataBuffer(sampleBuffer);
        if (!blockBuf) return;

        size_t totalLen = 0;
        char *dataPtr = NULL;
        if (CMBlockBufferGetDataPointer(blockBuf, 0, NULL, &totalLen, &dataPtr) != kCMBlockBufferNoErr || !dataPtr) {
            return;
        }

        size_t offset = 0;
        while (offset + 4 <= totalLen) {
            uint32_t naluLen = 0;
            memcpy(&naluLen, dataPtr + offset, 4);
            naluLen = CFSwapInt32BigToHost(naluLen);
            offset += 4;
            if (naluLen == 0 || offset + naluLen > totalLen) {
                break;
            }
            append_start_code(annexB);
            [annexB appendBytes:(dataPtr + offset) length:naluLen];
            offset += naluLen;
        }

        if (annexB.length == 0) return;

        CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        uint64_t ptsUs = 0;
        if (CMTIME_IS_VALID(pts) && pts.timescale > 0) {
            double sec = CMTimeGetSeconds(pts);
            if (sec > 0.0) ptsUs = (uint64_t)(sec * 1e6);
        }

        self->_cb(
            self->_ctx,
            (const uint8_t *)annexB.bytes,
            annexB.length,
            self->_width,
            self->_height,
            isKeyframe ? 1 : 0,
            ptsUs
        );
    }
}

@implementation AstmoraMacVideoStream

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    (void)stream;
    if (type != SCStreamOutputTypeScreen || atomic_load(&_stopped) || !_vt) {
        return;
    }
    if (!CMSampleBufferIsValid(sampleBuffer)) return;

    // Ignore blank/suspended status frames from ScreenCaptureKit.
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (dict) {
            NSNumber *statusNum = (__bridge NSNumber *)CFDictionaryGetValue(
                dict,
                (__bridge const void *)SCStreamFrameInfoStatus
            );
            if (statusNum && statusNum.integerValue != SCFrameStatusComplete) {
                return;
            }
        }
    }

    CVImageBufferRef pixelBuf = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!pixelBuf) return;

    // Retain latest native 32BGRA CVPixelBuffer (zero-copy) and record WindowServer dirty rects
    // so background lossless RGB 4:4:4 tile refinement never stalls the live video capture queue.
    {
        NSArray *dirtyArr = nil;
        double scaleX = 1.0;
        double scaleY = 1.0;
        if (attachments && CFArrayGetCount(attachments) > 0) {
            CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
            if (dict) {
                dirtyArr = (__bridge NSArray *)CFDictionaryGetValue(
                    dict,
                    (__bridge const void *)SCStreamFrameInfoDirtyRects
                );
                CFDictionaryRef contentRectDict = (CFDictionaryRef)CFDictionaryGetValue(
                    dict,
                    (__bridge const void *)SCStreamFrameInfoContentRect
                );
                if (contentRectDict) {
                    CGRect cr = CGRectZero;
                    if (CGRectMakeWithDictionaryRepresentation(contentRectDict, &cr) &&
                        cr.size.width > 0.5 && cr.size.height > 0.5) {
                        scaleX = (double)_width / (double)cr.size.width;
                        scaleY = (double)_height / (double)cr.size.height;
                    }
                }
            }
        }
        CVPixelBufferRetain(pixelBuf);
        CVPixelBufferRef oldBuf = NULL;
        os_unfair_lock_lock(&_frameLock);
        oldBuf = _latestPixelBuf;
        _latestPixelBuf = pixelBuf;
        _frameSeq += 1;
        if (dirtyArr && dirtyArr.count > 0 && !_dirtyOverflow) {
            for (id item in dirtyArr) {
                CGRect r = CGRectZero;
                if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)item, &r)) {
                    continue;
                }
                if (r.size.width <= 0.0 || r.size.height <= 0.0) continue;
                int64_t x0 = (int64_t)floor(r.origin.x * scaleX) - 2;
                int64_t y0 = (int64_t)floor(r.origin.y * scaleY) - 2;
                int64_t x1 = (int64_t)ceil((r.origin.x + r.size.width) * scaleX) + 2;
                int64_t y1 = (int64_t)ceil((r.origin.y + r.size.height) * scaleY) + 2;
                if (x0 < 0) x0 = 0;
                if (y0 < 0) y0 = 0;
                if (x1 > (int64_t)_width) x1 = (int64_t)_width;
                if (y1 > (int64_t)_height) y1 = (int64_t)_height;
                if (x1 <= x0 || y1 <= y0) continue;
                if (_dirtyCount < 64) {
                    _dirtyRects[_dirtyCount].x = (uint32_t)x0;
                    _dirtyRects[_dirtyCount].y = (uint32_t)y0;
                    _dirtyRects[_dirtyCount].w = (uint32_t)(x1 - x0);
                    _dirtyRects[_dirtyCount].h = (uint32_t)(y1 - y0);
                    _dirtyCount += 1;
                } else {
                    _dirtyOverflow = YES;
                    break;
                }
            }
        } else if (!dirtyArr || dirtyArr.count == 0) {
            _dirtyOverflow = YES;
        }
        os_unfair_lock_unlock(&_frameLock);
        if (oldBuf) CVPixelBufferRelease(oldBuf);
    }

    // Pre-encode backpressure gates: skip raw CVPixelBuffer BEFORE touching VideoToolbox so
    // H.264 DPB stays unbroken, encoder backlog never exceeds 2 frames, and congestion never
    // triggers IDR storms.
    BOOL pendingIdr = atomic_load(&_forceIdr);
    if (!pendingIdr && atomic_load(&_inFlightEncodes) >= 2) {
        return;
    }
    if (_canEncodeCb && !_canEncodeCb(_ctx, pendingIdr ? 1 : 0)) {
        return;
    }

    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
    CMTime dur = CMSampleBufferGetDuration(sampleBuffer);

    CFDictionaryRef frameProps = NULL;
    if (atomic_exchange(&_forceIdr, false)) {
        uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        uint64_t lastKfNs = atomic_load(&_lastKeyframeNs);
        // Avoid back-to-back duplicate IDR bursts within 250ms (which cause decoder stalls & trails).
        if (lastKfNs == 0 || nowNs <= lastKfNs || (nowNs - lastKfNs) >= 250000000ULL) {
            const void *keys[] = { kVTEncodeFrameOptionKey_ForceKeyFrame };
            const void *vals[] = { kCFBooleanTrue };
            frameProps = CFDictionaryCreate(
                kCFAllocatorDefault,
                keys,
                vals,
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks
            );
        }
    }

    atomic_fetch_add(&_inFlightEncodes, 1);
    OSStatus encSt = VTCompressionSessionEncodeFrame(_vt, pixelBuf, pts, dur, frameProps, NULL, NULL);
    if (frameProps) CFRelease(frameProps);
    if (encSt != noErr) {
        int prev = atomic_fetch_sub(&_inFlightEncodes, 1);
        if (prev <= 0) atomic_store(&_inFlightEncodes, 0);
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    atomic_store(&_stopped, true);
}

@end

void *macmedia_stream_start(
    uint32_t display_id,
    uint32_t out_w,
    uint32_t out_h,
    uint32_t fps,
    uint32_t bitrate_bps,
    int32_t hide_cursor,
    MacVideoCallback cb,
    MacCanEncodeCallback can_encode_cb,
    void *user_ctx,
    uint32_t *out_actual_w,
    uint32_t *out_actual_h,
    uint32_t *out_src_w,
    uint32_t *out_src_h,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        if (!cb) {
            copy_err(err_buf, err_cap, @"null video callback");
            return NULL;
        }
        NSError *scErr = nil;
        SCShareableContent *content = fetch_shareable_content_sync(&scErr);
        if (!content) {
            copy_err(err_buf, err_cap, scErr ? scErr.localizedDescription : @"ScreenCaptureKit unavailable (check Screen Recording permission)");
            return NULL;
        }
        SCDisplay *scDisp = find_sc_display(content, display_id);
        if (!scDisp) {
            copy_err(err_buf, err_cap, @"No capturable macOS display found");
            return NULL;
        }

        uint32_t srcW = (uint32_t)scDisp.width;
        uint32_t srcH = (uint32_t)scDisp.height;
        uint32_t w = (out_w >= 2 ? out_w : srcW) & ~1u;
        uint32_t h = (out_h >= 2 ? out_h : srcH) & ~1u;
        BOOL isOpd = macmedia_is_opd2515();
        if (isOpd) {
            // Keep capture bounded to <=1680px long edge on OPD2515 so ScreenCaptureKit + VTEncoder
            // never saturate WindowServer/memory bandwidth or trigger pacing drops & motion trails.
            uint32_t longEdge = w > h ? w : h;
            if (longEdge > 1680u) {
                double scale = 1680.0 / (double)longEdge;
                w = ((uint32_t)llround((double)w * scale)) & ~1u;
                h = ((uint32_t)llround((double)h * scale)) & ~1u;
                if (w < 2) w = 2;
                if (h < 2) h = 2;
            }
        }
        uint32_t safeFps = fps < 5 ? 5 : (fps > (isOpd ? 60u : 120u) ? (isOpd ? 60u : 120u) : fps);
        uint32_t safeBitrate = bitrate_bps < 400000 ? 400000 : bitrate_bps;

        AstmoraMacVideoStream *holder = [[AstmoraMacVideoStream alloc] init];
        holder->_cb = cb;
        holder->_canEncodeCb = can_encode_cb;
        holder->_ctx = user_ctx;
        holder->_width = w;
        holder->_height = h;
        holder->_fps = safeFps;
        holder->_bitrate = safeBitrate;
        atomic_init(&holder->_forceIdr, true);
        atomic_init(&holder->_stopped, false);
        atomic_init(&holder->_inFlightEncodes, 0);
        atomic_init(&holder->_lastKeyframeNs, 0);
        holder->_frameLock = OS_UNFAIR_LOCK_INIT;
        holder->_latestPixelBuf = NULL;
        holder->_frameSeq = 0;
        holder->_dirtyCount = 0;
        holder->_dirtyOverflow = YES;
        dispatch_queue_attr_t qattr = dispatch_queue_attr_make_with_qos_class(
            DISPATCH_QUEUE_SERIAL,
            QOS_CLASS_USER_INTERACTIVE,
            0
        );
        holder->_queue = dispatch_queue_create("ai.astmora.macmedia.video", qattr);

        // Standard real-time hardware session (RealTime=YES, AllowFrameReordering=NO,
        // MaxFrameDelayCount=0, async non-blocking submit gated by `_inFlightEncodes < 2`)
        // avoids VideoToolbox LowLatencyRateControl frame drops & QP starvation on AMD/Apple HW
        // encoders while sustaining ~9-10ms encode latency and crisp QP 12-24 desktop text.
        VTCompressionSessionRef vt = NULL;
        NSDictionary *encoderSpec = @{
            (__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: @YES,
        };
        OSStatus st = VTCompressionSessionCreate(
            kCFAllocatorDefault,
            (int32_t)w,
            (int32_t)h,
            kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)encoderSpec,
            NULL,
            NULL,
            vt_output_callback,
            (__bridge void *)holder,
            &vt
        );
        if (st != noErr || !vt) {
            copy_err(err_buf, err_cap, [NSString stringWithFormat:@"VTCompressionSessionCreate failed (%d)", (int)st]);
            return NULL;
        }

        VTSessionSetProperty(vt, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CABAC);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);

        int32_t maxDelay = 0;
        CFNumberRef delayNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &maxDelay);
        if (VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxFrameDelayCount, delayNum) != noErr) {
            int32_t delayOne = 1;
            CFNumberRef delayOneNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &delayOne);
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxFrameDelayCount, delayOneNum);
            CFRelease(delayOneNum);
        }
        CFRelease(delayNum);

        if (@available(macOS 14.0, *)) {
            VTSessionSetProperty(
                vt,
                kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                isOpd ? kCFBooleanTrue : kCFBooleanFalse
            );
        }

        // Match Linux VAAPI / Windows MFT 10-second GOP to avoid frequent 200KB keyframe spikes.
        int32_t maxGop = (int32_t)(safeFps * 10);
        CFNumberRef gopNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &maxGop);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxKeyFrameInterval, gopNum);
        CFRelease(gopNum);

        double maxGopSec = 10.0;
        CFNumberRef gopSecNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberDoubleType, &maxGopSec);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, gopSecNum);
        CFRelease(gopSecNum);

        int32_t fpsVal = (int32_t)safeFps;
        CFNumberRef fpsNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &fpsVal);
        VTSessionSetProperty(vt, kVTCompressionPropertyKey_ExpectedFrameRate, fpsNum);
        CFRelease(fpsNum);

        apply_vt_bitrate(vt, safeBitrate);

        VTCompressionSessionPrepareToEncodeFrames(vt);
        holder->_vt = vt;

        SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:scDisp excludingWindows:@[]];
        SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
        cfg.width = w;
        cfg.height = h;
        cfg.minimumFrameInterval = vsync_friendly_frame_interval(safeFps);
        cfg.pixelFormat = kCVPixelFormatType_32BGRA;
        cfg.scalesToFit = YES;
        cfg.showsCursor = (hide_cursor == 0);
        cfg.queueDepth = 3;
        if (@available(macOS 13.0, *)) {
            cfg.capturesAudio = NO;
        }
        holder->_config = cfg;

        SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:holder];
        NSError *addErr = nil;
        if (![stream addStreamOutput:holder type:SCStreamOutputTypeScreen sampleHandlerQueue:holder->_queue error:&addErr]) {
            VTCompressionSessionInvalidate(vt);
            CFRelease(vt);
            holder->_vt = NULL;
            copy_err(err_buf, err_cap, addErr ? addErr.localizedDescription : @"SCStream addStreamOutput failed");
            return NULL;
        }

        __block NSError *startErr = nil;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        [stream startCaptureWithCompletionHandler:^(NSError *error) {
            startErr = error;
            dispatch_semaphore_signal(sem);
        }];
        dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC));
        if (dispatch_semaphore_wait(sem, timeout) != 0 || startErr) {
            VTCompressionSessionInvalidate(vt);
            CFRelease(vt);
            holder->_vt = NULL;
            copy_err(err_buf, err_cap, startErr ? startErr.localizedDescription : @"SCStream startCapture timed out");
            return NULL;
        }

        holder->_stream = stream;
        if (out_actual_w) *out_actual_w = w;
        if (out_actual_h) *out_actual_h = h;
        if (out_src_w) *out_src_w = srcW;
        if (out_src_h) *out_src_h = srcH;
        return (__bridge_retained void *)holder;
    }
}

void macmedia_stream_force_keyframe(void *handle) {
    if (!handle) return;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    atomic_store(&holder->_forceIdr, true);
}

void macmedia_stream_set_bitrate(void *handle, uint32_t bitrate_bps) {
    if (!handle) return;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    if (atomic_load(&holder->_stopped) || !holder->_vt) return;
    uint32_t safeBr = bitrate_bps < 400000 ? 400000 : bitrate_bps;
    apply_vt_bitrate(holder->_vt, safeBr);
    holder->_bitrate = safeBr;
}

void macmedia_stream_set_fps(void *handle, uint32_t fps) {
    if (!handle) return;
    @autoreleasepool {
        AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
        if (atomic_load(&holder->_stopped) || !holder->_stream || !holder->_config) return;
        uint32_t safeFps = fps < 5 ? 5 : (fps > 120 ? 120 : fps);
        holder->_fps = safeFps;
        holder->_config.minimumFrameInterval = vsync_friendly_frame_interval(safeFps);
        [holder->_stream updateConfiguration:holder->_config completionHandler:^(NSError *error) {
            (void)error;
        }];
        if (holder->_vt) {
            int32_t fpsVal = (int32_t)safeFps;
            CFNumberRef fpsNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &fpsVal);
            VTSessionSetProperty(holder->_vt, kVTCompressionPropertyKey_ExpectedFrameRate, fpsNum);
            CFRelease(fpsNum);
            int32_t maxGop = (int32_t)(safeFps * 10);
            CFNumberRef gopNum = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &maxGop);
            VTSessionSetProperty(holder->_vt, kVTCompressionPropertyKey_MaxKeyFrameInterval, gopNum);
            CFRelease(gopNum);
        }
    }
}

int32_t macmedia_stream_is_stopped(void *handle) {
    if (!handle) return 1;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    return atomic_load(&holder->_stopped) ? 1 : 0;
}

int32_t macmedia_stream_copy_latest_bgra(
    void *handle,
    uint8_t *dst,
    size_t dst_cap,
    uint32_t *out_w,
    uint32_t *out_h,
    uint64_t *out_seq,
    MacDirtyRect *out_rects,
    uint32_t max_rects,
    uint32_t *out_rect_count,
    int32_t *out_full_dirty
) {
    if (!handle || !dst) return -1;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    if (atomic_load(&holder->_stopped)) return -1;

    CVPixelBufferRef pb = NULL;
    uint64_t seq = 0;
    uint32_t rcount = 0;
    BOOL overflow = YES;
    os_unfair_lock_lock(&holder->_frameLock);
    if (holder->_latestPixelBuf) {
        pb = CVPixelBufferRetain(holder->_latestPixelBuf);
        seq = holder->_frameSeq;
        overflow = holder->_dirtyOverflow;
        if (!overflow && out_rects && max_rects > 0) {
            rcount = holder->_dirtyCount < max_rects ? holder->_dirtyCount : max_rects;
            if (rcount > 0) {
                memcpy(out_rects, holder->_dirtyRects, rcount * sizeof(MacDirtyRect));
            }
        }
        holder->_dirtyCount = 0;
        holder->_dirtyOverflow = NO;
    }
    os_unfair_lock_unlock(&holder->_frameLock);

    if (!pb) return 0; // No frame captured yet.

    uint32_t w = (uint32_t)CVPixelBufferGetWidth(pb);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(pb);
    size_t rowBytes = (size_t)w * 4;
    size_t needed = rowBytes * (size_t)h;
    if (w == 0 || h == 0 || needed > dst_cap) {
        CVPixelBufferRelease(pb);
        return -2;
    }

    if (CVPixelBufferLockBaseAddress(pb, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        CVPixelBufferRelease(pb);
        return -1;
    }
    const uint8_t *srcBase = (const uint8_t *)CVPixelBufferGetBaseAddress(pb);
    size_t srcStride = CVPixelBufferGetBytesPerRow(pb);
    if (srcBase && srcStride >= rowBytes) {
        if (srcStride == rowBytes) {
            memcpy(dst, srcBase, needed);
        } else {
            for (uint32_t y = 0; y < h; y++) {
                memcpy(dst + (size_t)y * rowBytes, srcBase + (size_t)y * srcStride, rowBytes);
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(pb);

    if (out_w) *out_w = w;
    if (out_h) *out_h = h;
    if (out_seq) *out_seq = seq;
    if (out_rect_count) *out_rect_count = rcount;
    if (out_full_dirty) *out_full_dirty = overflow ? 1 : 0;
    return 1;
}

int32_t macmedia_stream_lock_latest_bgra(
    void *handle,
    int32_t consume_dirty,
    void **out_lock_handle,
    const uint8_t **out_ptr,
    size_t *out_stride,
    uint32_t *out_w,
    uint32_t *out_h,
    uint64_t *out_seq,
    MacDirtyRect *out_rects,
    uint32_t max_rects,
    uint32_t *out_rect_count,
    int32_t *out_full_dirty
) {
    if (!handle || !out_lock_handle || !out_ptr || !out_stride) return -1;
    *out_lock_handle = NULL;
    *out_ptr = NULL;
    *out_stride = 0;

    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    if (atomic_load(&holder->_stopped)) return -1;

    CVPixelBufferRef pb = NULL;
    uint64_t seq = 0;
    uint32_t rcount = 0;
    BOOL overflow = YES;
    os_unfair_lock_lock(&holder->_frameLock);
    if (holder->_latestPixelBuf) {
        pb = CVPixelBufferRetain(holder->_latestPixelBuf);
        seq = holder->_frameSeq;
        overflow = holder->_dirtyOverflow;
        if (!overflow && out_rects && max_rects > 0) {
            rcount = holder->_dirtyCount < max_rects ? holder->_dirtyCount : max_rects;
            if (rcount > 0) {
                memcpy(out_rects, holder->_dirtyRects, rcount * sizeof(MacDirtyRect));
            }
        }
        if (consume_dirty != 0) {
            holder->_dirtyCount = 0;
            holder->_dirtyOverflow = NO;
        }
    }
    os_unfair_lock_unlock(&holder->_frameLock);

    if (!pb) return 0;

    uint32_t w = (uint32_t)CVPixelBufferGetWidth(pb);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(pb);
    size_t rowBytes = (size_t)w * 4;
    if (w == 0 || h == 0) {
        CVPixelBufferRelease(pb);
        return -2;
    }

    if (CVPixelBufferLockBaseAddress(pb, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        CVPixelBufferRelease(pb);
        return -1;
    }
    const uint8_t *srcBase = (const uint8_t *)CVPixelBufferGetBaseAddress(pb);
    size_t srcStride = CVPixelBufferGetBytesPerRow(pb);
    if (!srcBase || srcStride < rowBytes) {
        CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
        CVPixelBufferRelease(pb);
        return -1;
    }

    *out_lock_handle = (void *)pb;
    *out_ptr = srcBase;
    *out_stride = srcStride;
    if (out_w) *out_w = w;
    if (out_h) *out_h = h;
    if (out_seq) *out_seq = seq;
    if (out_rect_count) *out_rect_count = rcount;
    if (out_full_dirty) *out_full_dirty = overflow ? 1 : 0;
    return 1;
}

void macmedia_stream_unlock_bgra(void *lock_handle) {
    if (!lock_handle) return;
    CVPixelBufferRef pb = (CVPixelBufferRef)lock_handle;
    CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(pb);
}

int32_t macmedia_stream_take_dirty_rects(
    void *handle,
    uint64_t *out_seq,
    MacDirtyRect *out_rects,
    uint32_t max_rects,
    uint32_t *out_rect_count,
    int32_t *out_full_dirty
) {
    if (!handle) return -1;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    if (atomic_load(&holder->_stopped)) return -1;

    uint64_t seq = 0;
    uint32_t rcount = 0;
    BOOL overflow = YES;
    BOOL hasBuf = NO;
    os_unfair_lock_lock(&holder->_frameLock);
    if (holder->_latestPixelBuf) {
        hasBuf = YES;
        seq = holder->_frameSeq;
        overflow = holder->_dirtyOverflow;
        if (!overflow && out_rects && max_rects > 0) {
            rcount = holder->_dirtyCount < max_rects ? holder->_dirtyCount : max_rects;
            if (rcount > 0) {
                memcpy(out_rects, holder->_dirtyRects, rcount * sizeof(MacDirtyRect));
            }
        }
        holder->_dirtyCount = 0;
        holder->_dirtyOverflow = NO;
    }
    os_unfair_lock_unlock(&holder->_frameLock);

    if (!hasBuf) return 0;
    if (out_seq) *out_seq = seq;
    if (out_rect_count) *out_rect_count = rcount;
    if (out_full_dirty) *out_full_dirty = overflow ? 1 : 0;
    return 1;
}

uint64_t macmedia_stream_frame_seq(void *handle) {
    if (!handle) return 0;
    AstmoraMacVideoStream *holder = (__bridge AstmoraMacVideoStream *)handle;
    os_unfair_lock_lock(&holder->_frameLock);
    uint64_t seq = holder->_frameSeq;
    os_unfair_lock_unlock(&holder->_frameLock);
    return seq;
}

int32_t macmedia_encode_bgra_to_png(
    const uint8_t *bgra,
    uint32_t width,
    uint32_t height,
    uint8_t **out_buf,
    size_t *out_len,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        if (!bgra || width == 0 || height == 0 || !out_buf || !out_len) {
            copy_err(err_buf, err_cap, @"invalid BGRA PNG input");
            return -1;
        }
        *out_buf = NULL;
        *out_len = 0;

        size_t stride = (size_t)width * 4;
        size_t totalBytes = stride * (size_t)height;
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if (!cs) cs = CGColorSpaceCreateDeviceRGB();
        if (!cs) {
            copy_err(err_buf, err_cap, @"failed to create sRGB color space");
            return -1;
        }
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, bgra, totalBytes, NULL);
        if (!provider) {
            CGColorSpaceRelease(cs);
            copy_err(err_buf, err_cap, @"failed to create CGDataProvider");
            return -1;
        }
        CGImageRef cgImg = CGImageCreate(
            width,
            height,
            8,
            32,
            stride,
            cs,
            (CGBitmapInfo)(kCGBitmapByteOrder32Little | kCGImageAlphaNoneSkipFirst),
            provider,
            NULL,
            false,
            kCGRenderingIntentDefault
        );
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(cs);
        if (!cgImg) {
            copy_err(err_buf, err_cap, @"failed to create CGImage for PNG refine");
            return -1;
        }

        CFMutableDataRef data = CFDataCreateMutable(kCFAllocatorDefault, 0);
        if (!data) {
            CGImageRelease(cgImg);
            copy_err(err_buf, err_cap, @"failed to allocate PNG data buffer");
            return -1;
        }
        CGImageDestinationRef dest = CGImageDestinationCreateWithData(
            data,
            (__bridge CFStringRef)UTTypePNG.identifier,
            1,
            NULL
        );
        if (!dest) {
            CFRelease(data);
            CGImageRelease(cgImg);
            copy_err(err_buf, err_cap, @"failed to create CGImageDestination for PNG");
            return -1;
        }
        CGImageDestinationAddImage(dest, cgImg, NULL);
        bool ok = CGImageDestinationFinalize(dest);
        CFRelease(dest);
        CGImageRelease(cgImg);
        if (!ok) {
            CFRelease(data);
            copy_err(err_buf, err_cap, @"failed to finalize PNG image");
            return -1;
        }

        CFIndex len = CFDataGetLength(data);
        uint8_t *buf = (uint8_t *)malloc((size_t)len);
        if (!buf) {
            CFRelease(data);
            copy_err(err_buf, err_cap, @"out of memory allocating PNG output");
            return -1;
        }
        memcpy(buf, CFDataGetBytePtr(data), (size_t)len);
        CFRelease(data);

        *out_buf = buf;
        *out_len = (size_t)len;
        return 0;
    }
}

void macmedia_stream_stop(void *handle) {
    if (!handle) return;
    @autoreleasepool {
        AstmoraMacVideoStream *holder = (__bridge_transfer AstmoraMacVideoStream *)handle;
        atomic_store(&holder->_stopped, true);
        if (holder->_stream) {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [holder->_stream stopCaptureWithCompletionHandler:^(NSError *error) {
                (void)error;
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(2 * NSEC_PER_SEC)));
            holder->_stream = nil;
        }
        if (holder->_queue) {
            dispatch_sync(holder->_queue, ^{});
        }
        if (holder->_vt) {
            VTCompressionSessionCompleteFrames(holder->_vt, kCMTimeInvalid);
            VTCompressionSessionInvalidate(holder->_vt);
            CFRelease(holder->_vt);
            holder->_vt = NULL;
        }
        CVPixelBufferRef oldBuf = NULL;
        os_unfair_lock_lock(&holder->_frameLock);
        oldBuf = holder->_latestPixelBuf;
        holder->_latestPixelBuf = NULL;
        os_unfair_lock_unlock(&holder->_frameLock);
        if (oldBuf) CVPixelBufferRelease(oldBuf);
        holder->_cb = NULL;
    }
}

// ---------------------------------------------------------------------------
// Real-Time ScreenCaptureKit System Audio Loopback (48 kHz Stereo PCM16LE)
// ---------------------------------------------------------------------------

@interface AstmoraMacAudioStream : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    SCStream *_stream;
    dispatch_queue_t _queue;
    MacAudioCallback _cb;
    void *_ctx;
    atomic_bool _stopped;
}
@end

static inline int16_t float_to_i16(float sample) {
    if (sample >= 1.0f) return 32767;
    if (sample <= -1.0f) return -32768;
    return (int16_t)lrintf(sample * 32767.0f);
}

@implementation AstmoraMacAudioStream

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    (void)stream;
    if (@available(macOS 13.0, *)) {
        if (type != SCStreamOutputTypeAudio || atomic_load(&_stopped) || !_cb) {
            return;
        }
        if (!CMSampleBufferIsValid(sampleBuffer) || !CMSampleBufferDataIsReady(sampleBuffer)) {
            return;
        }
        CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
        const AudioStreamBasicDescription *asbd = fmt ? CMAudioFormatDescriptionGetStreamBasicDescription(fmt) : NULL;
        if (!asbd) return;

        size_t ablSize = 0;
        if (CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
                sampleBuffer, &ablSize, NULL, 0, NULL, NULL, 0, NULL) != noErr || ablSize == 0) {
            return;
        }
        AudioBufferList *abl = (AudioBufferList *)malloc(ablSize);
        if (!abl) return;
        CMBlockBufferRef blockBuf = NULL;
        OSStatus st = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            NULL,
            abl,
            ablSize,
            kCFAllocatorDefault,
            kCFAllocatorDefault,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            &blockBuf
        );
        if (st != noErr || !blockBuf) {
            free(abl);
            if (blockBuf) CFRelease(blockBuf);
            return;
        }

        BOOL isFloat = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
        BOOL isNonInterleaved = (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
        UInt32 channels = asbd->mChannelsPerFrame;
        CMItemCount numFrames = CMSampleBufferGetNumSamples(sampleBuffer);

        if (numFrames > 0 && channels >= 1 && isFloat && asbd->mBitsPerChannel == 32) {
            size_t outBytes = (size_t)numFrames * 4; // Stereo i16 = 4 bytes/frame
            int16_t *pcm = (int16_t *)malloc(outBytes);
            if (pcm) {
                if (isNonInterleaved && abl->mNumberBuffers >= 1) {
                    const float *left = (const float *)abl->mBuffers[0].mData;
                    const float *right = (abl->mNumberBuffers >= 2 && abl->mBuffers[1].mData)
                        ? (const float *)abl->mBuffers[1].mData
                        : left;
                    if (left && right) {
                        for (CMItemCount i = 0; i < numFrames; i++) {
                            pcm[i * 2] = float_to_i16(left[i]);
                            pcm[i * 2 + 1] = float_to_i16(right[i]);
                        }
                        _cb(_ctx, (const uint8_t *)pcm, outBytes);
                    }
                } else if (!isNonInterleaved && abl->mNumberBuffers >= 1 && abl->mBuffers[0].mData) {
                    const float *inter = (const float *)abl->mBuffers[0].mData;
                    for (CMItemCount i = 0; i < numFrames; i++) {
                        float l = inter[i * channels];
                        float r = (channels >= 2) ? inter[i * channels + 1] : l;
                        pcm[i * 2] = float_to_i16(l);
                        pcm[i * 2 + 1] = float_to_i16(r);
                    }
                    _cb(_ctx, (const uint8_t *)pcm, outBytes);
                }
                free(pcm);
            }
        }

        free(abl);
        CFRelease(blockBuf);
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    atomic_store(&_stopped, true);
}

@end

void *macmedia_audio_start(
    MacAudioCallback cb,
    void *user_ctx,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        if (!cb) {
            copy_err(err_buf, err_cap, @"null audio callback");
            return NULL;
        }
        if (@available(macOS 13.0, *)) {
            NSError *scErr = nil;
            SCShareableContent *content = fetch_shareable_content_sync(&scErr);
            SCDisplay *scDisp = find_sc_display(content, 0);
            if (!scDisp) {
                copy_err(err_buf, err_cap, scErr ? scErr.localizedDescription : @"ScreenCaptureKit audio unavailable");
                return NULL;
            }
            AstmoraMacAudioStream *holder = [[AstmoraMacAudioStream alloc] init];
            holder->_cb = cb;
            holder->_ctx = user_ctx;
            atomic_init(&holder->_stopped, false);
            dispatch_queue_attr_t aqattr = dispatch_queue_attr_make_with_qos_class(
                DISPATCH_QUEUE_SERIAL,
                QOS_CLASS_USER_INTERACTIVE,
                0
            );
            holder->_queue = dispatch_queue_create("ai.astmora.macmedia.audio", aqattr);

            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:scDisp excludingWindows:@[]];
            SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
            cfg.width = 2;
            cfg.height = 2;
            cfg.minimumFrameInterval = CMTimeMake(1, 1);
            cfg.capturesAudio = YES;
            cfg.excludesCurrentProcessAudio = NO;
            cfg.sampleRate = 48000;
            cfg.channelCount = 2;

            SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:holder];
            NSError *addErr = nil;
            if (![stream addStreamOutput:holder type:SCStreamOutputTypeAudio sampleHandlerQueue:holder->_queue error:&addErr]) {
                copy_err(err_buf, err_cap, addErr ? addErr.localizedDescription : @"addStreamOutput audio failed");
                return NULL;
            }

            __block NSError *startErr = nil;
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [stream startCaptureWithCompletionHandler:^(NSError *error) {
                startErr = error;
                dispatch_semaphore_signal(sem);
            }];
            if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(5 * NSEC_PER_SEC))) != 0 || startErr) {
                copy_err(err_buf, err_cap, startErr ? startErr.localizedDescription : @"SCStream audio start timed out");
                return NULL;
            }
            holder->_stream = stream;
            return (__bridge_retained void *)holder;
        } else {
            copy_err(err_buf, err_cap, @"System audio loopback requires macOS 13.0 or newer");
            return NULL;
        }
    }
}

int32_t macmedia_audio_is_stopped(void *handle) {
    if (!handle) return 1;
    AstmoraMacAudioStream *holder = (__bridge AstmoraMacAudioStream *)handle;
    return atomic_load(&holder->_stopped) ? 1 : 0;
}

void macmedia_audio_stop(void *handle) {
    if (!handle) return;
    @autoreleasepool {
        AstmoraMacAudioStream *holder = (__bridge_transfer AstmoraMacAudioStream *)handle;
        atomic_store(&holder->_stopped, true);
        if (holder->_stream) {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [holder->_stream stopCaptureWithCompletionHandler:^(NSError *error) {
                (void)error;
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(2 * NSEC_PER_SEC)));
            holder->_stream = nil;
        }
        if (holder->_queue) {
            dispatch_sync(holder->_queue, ^{});
        }
        holder->_cb = NULL;
    }
}
