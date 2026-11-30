// Ventanas transparentes por encima de todo para la pizarra y el puntero del técnico en macOS.
// Rust dibuja un BGRA premultiplicado y acá solo se muestra; toda la parte de AppKit corre en
// el hilo principal (dispatch_async), así que se puede llamar desde cualquier hilo.

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    int32_t kind; // 0 down, 1 drag, 2 up, 3 right click
    float x;      // normalizado 0..1 dentro de la ventana
    float y;
} ADOverlayMouse;

#define AD_OVERLAY_MAX_EVENTS 4096

@interface ADOverlayView : NSView
@property(atomic) BOOL drawMode;
@end

@interface ADOverlayWindow : NSWindow
@end

@implementation ADOverlayWindow
- (BOOL)canBecomeKeyWindow {
    return NO;
}
- (BOOL)canBecomeMainWindow {
    return NO;
}
@end

typedef struct {
    void *window; // ADOverlayWindow (retained via CFBridgingRetain)
    void *view;
    pthread_mutex_t lock;
    ADOverlayMouse events[AD_OVERLAY_MAX_EVENTS];
    size_t count;
} ADOverlay;

static void ad_overlay_push(ADOverlay *o, int32_t kind, NSPoint p, NSSize size) {
    if (!o || size.width <= 0 || size.height <= 0) {
        return;
    }
    float x = (float)(p.x / size.width);
    float y = (float)(1.0 - p.y / size.height);
    if (x < 0) x = 0;
    if (x > 1) x = 1;
    if (y < 0) y = 0;
    if (y > 1) y = 1;
    pthread_mutex_lock(&o->lock);
    if (o->count < AD_OVERLAY_MAX_EVENTS) {
        o->events[o->count].kind = kind;
        o->events[o->count].x = x;
        o->events[o->count].y = y;
        o->count++;
    }
    pthread_mutex_unlock(&o->lock);
}

@implementation ADOverlayView {
@public
    ADOverlay *_owner;
}
- (BOOL)isFlipped {
    return NO;
}
- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    return YES;
}
- (void)resetCursorRects {
    if (self.drawMode) {
        [self addCursorRect:self.bounds cursor:[NSCursor crosshairCursor]];
    }
}
- (void)mouseDown:(NSEvent *)e {
    ad_overlay_push(_owner, 0, [self convertPoint:e.locationInWindow fromView:nil], self.bounds.size);
}
- (void)mouseDragged:(NSEvent *)e {
    ad_overlay_push(_owner, 1, [self convertPoint:e.locationInWindow fromView:nil], self.bounds.size);
}
- (void)mouseUp:(NSEvent *)e {
    ad_overlay_push(_owner, 2, [self convertPoint:e.locationInWindow fromView:nil], self.bounds.size);
}
- (void)rightMouseDown:(NSEvent *)e {
    ad_overlay_push(_owner, 3, [self convertPoint:e.locationInWindow fromView:nil], self.bounds.size);
}
@end

static void ad_main(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_async(dispatch_get_main_queue(), block);
    }
}

// Global top-left (CGDisplayBounds, puntos) -> marco de Cocoa (abajo-izquierda de la pantalla principal).
static NSRect ad_cocoa_rect(double x, double y, double w, double h) {
    NSScreen *primary = [[NSScreen screens] firstObject];
    double ph = primary ? primary.frame.size.height : (y + h);
    return NSMakeRect(x, ph - (y + h), w, h);
}

void *ad_mac_overlay_create(void) {
    ADOverlay *o = (ADOverlay *)calloc(1, sizeof(ADOverlay));
    if (!o) {
        return NULL;
    }
    pthread_mutex_init(&o->lock, NULL);
    ad_main(^{
        ADOverlayWindow *win = [[ADOverlayWindow alloc] initWithContentRect:NSMakeRect(0, 0, 10, 10)
                                                                  styleMask:NSWindowStyleMaskBorderless
                                                                    backing:NSBackingStoreBuffered
                                                                      defer:NO];
        win.opaque = NO;
        win.backgroundColor = [NSColor clearColor];
        win.hasShadow = NO;
        win.ignoresMouseEvents = YES;
        win.releasedWhenClosed = NO;
        win.level = NSScreenSaverWindowLevel;
        win.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                 NSWindowCollectionBehaviorStationary |
                                 NSWindowCollectionBehaviorFullScreenAuxiliary |
                                 NSWindowCollectionBehaviorIgnoresCycle;
        ADOverlayView *view = [[ADOverlayView alloc] initWithFrame:NSMakeRect(0, 0, 10, 10)];
        view->_owner = o;
        view.wantsLayer = YES;
        view.layer.contentsGravity = kCAGravityResize;
        view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        win.contentView = view;
        o->window = (void *)CFBridgingRetain(win);
        o->view = (__bridge void *)view;
    });
    return o;
}

void ad_mac_overlay_set_frame(void *ptr, double x, double y, double w, double h) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o) {
        return;
    }
    ad_main(^{
        ADOverlayWindow *win = (__bridge ADOverlayWindow *)o->window;
        if (!win) {
            return;
        }
        [win setFrame:ad_cocoa_rect(x, y, w, h) display:NO animate:NO];
    });
}

// `bgra` es premultiplicado, `w`×`h` px; se copia antes de volver.
void ad_mac_overlay_present(void *ptr, const uint8_t *bgra, int32_t w, int32_t h) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o || !bgra || w <= 0 || h <= 0) {
        return;
    }
    CFDataRef data = CFDataCreate(NULL, bgra, (CFIndex)w * h * 4);
    if (!data) {
        return;
    }
    ad_main(^{
        ADOverlayWindow *win = (__bridge ADOverlayWindow *)o->window;
        ADOverlayView *view = (__bridge ADOverlayView *)o->view;
        if (win && view) {
            CGDataProviderRef provider = CGDataProviderCreateWithCFData(data);
            CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
            CGImageRef img = CGImageCreate((size_t)w, (size_t)h, 8, 32, (size_t)w * 4, cs,
                                           kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little,
                                           provider, NULL, false, kCGRenderingIntentDefault);
            if (img) {
                [CATransaction begin];
                [CATransaction setDisableActions:YES];
                view.layer.contents = (__bridge id)img;
                [CATransaction commit];
                CGImageRelease(img);
            }
            CGColorSpaceRelease(cs);
            CGDataProviderRelease(provider);
            if (!win.visible) {
                [win orderFrontRegardless];
            }
        }
        CFRelease(data);
    });
}

void ad_mac_overlay_hide(void *ptr) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o) {
        return;
    }
    ad_main(^{
        ADOverlayWindow *win = (__bridge ADOverlayWindow *)o->window;
        [win orderOut:nil];
    });
}

// Modo dibujo del usuario del Mac: la ventana recibe el mouse (si no, deja pasar los clics).
void ad_mac_overlay_set_draw_mode(void *ptr, bool on) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o) {
        return;
    }
    ad_main(^{
        ADOverlayWindow *win = (__bridge ADOverlayWindow *)o->window;
        ADOverlayView *view = (__bridge ADOverlayView *)o->view;
        if (!win || !view) {
            return;
        }
        view.drawMode = on;
        win.ignoresMouseEvents = on ? NO : YES;
        // Debajo de las ventanas flotantes (el panel de la sesión queda encima) mientras se dibuja.
        win.level = on ? NSFloatingWindowLevel : NSScreenSaverWindowLevel;
        [win invalidateCursorRectsForView:view];
    });
}

size_t ad_mac_overlay_take_events(void *ptr, ADOverlayMouse *out, size_t max) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o || !out || max == 0) {
        return 0;
    }
    pthread_mutex_lock(&o->lock);
    size_t n = o->count < max ? o->count : max;
    memcpy(out, o->events, n * sizeof(ADOverlayMouse));
    if (n < o->count) {
        memmove(o->events, o->events + n, (o->count - n) * sizeof(ADOverlayMouse));
    }
    o->count -= n;
    pthread_mutex_unlock(&o->lock);
    return n;
}

void ad_mac_overlay_destroy(void *ptr) {
    ADOverlay *o = (ADOverlay *)ptr;
    if (!o) {
        return;
    }
    // La ventana se cierra en el hilo principal; el bloque libera la estructura al final.
    ad_main(^{
        if (o->window) {
            ADOverlayWindow *win = (ADOverlayWindow *)CFBridgingRelease(o->window);
            ADOverlayView *view = (__bridge ADOverlayView *)o->view;
            if (view) {
                view->_owner = NULL;
            }
            [win orderOut:nil];
            [win close];
            o->window = NULL;
            o->view = NULL;
        }
        pthread_mutex_destroy(&o->lock);
        free(o);
    });
}
