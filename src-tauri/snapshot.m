// Native WKWebView snapshot helper for the even browser-control bridge.
//
// Rust calls even_snapshot(webview, cb, ctx) on the main thread; WKWebView's
// takeSnapshot runs asynchronously and fires its completion handler on the main
// queue, which converts the NSImage to PNG bytes and invokes the Rust callback.
// (We never block the main thread; the waiting Rust thread blocks on a channel.)

#import <WebKit/WebKit.h>
#import <AppKit/AppKit.h>
#import <stdint.h>

typedef void (*even_snapshot_cb)(void *ctx, const uint8_t *png, int32_t len);

// WebKit's per-webview mute lives in a private selector (`_setPageMuted:`, the
// same call Safari uses for its tab-mute) — there is no public tab-mute API. Even
// ships outside the App Store, so the private selector is fine; we guard every
// call with respondsToSelector so a future WebKit that drops it just no-ops.
// The media-pause selectors are public but versioned; both are guarded at
// runtime so Even keeps its macOS 10.15 deployment target.
@interface WKWebView (EvenMedia)
- (void)_setPageMuted:(NSUInteger)mutedState;
- (void)pauseAllMediaPlayback:(void (^)(void))completionHandler;
- (void)pauseAllMediaPlaybackWithCompletionHandler:
    (void (^)(void))completionHandler;
@end

// _WKMediaMutedState bit for audio (1 << 0).
static const NSUInteger kEvenAudioMuted = 1;

// Mute / unmute a tab's audio at the webview level. Persists across navigation
// (it's a webview property, not page JS), unlike the old eval approach.
void even_set_muted(void *webview_ptr, int muted) {
  WKWebView *webview = (__bridge WKWebView *)webview_ptr;
  if (!webview) {
    return;
  }
  if ([webview respondsToSelector:@selector(_setPageMuted:)]) {
    [webview _setPageMuted:(muted ? kEvenAudioMuted : 0)];
  }
}

// Stop a tab's media before closing it — closing the webview alone can leave
// audio playing in the orphaned content process. Mute (kills audio immediately,
// reliably) and pause (stops playback where supported).
void even_stop_media(void *webview_ptr) {
  WKWebView *webview = (__bridge WKWebView *)webview_ptr;
  if (!webview) {
    return;
  }
  if ([webview respondsToSelector:@selector(_setPageMuted:)]) {
    [webview _setPageMuted:kEvenAudioMuted];
  }
  if (@available(macOS 12.0, *)) {
    [webview pauseAllMediaPlaybackWithCompletionHandler:nil];
  } else if (@available(macOS 11.3, *)) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    // This branch can only run before the API's macOS 12 deprecation.
    [webview pauseAllMediaPlayback:nil];
#pragma clang diagnostic pop
  }
}

// Tint the WKWebView's native background — the color shown in the overscroll /
// rubber-band area and behind the page before it paints — so a sub-pixel gap at
// the pane's top edge never flashes the default white. `underPageBackgroundColor`
// is public (macOS 12+); set via KVC + guarded by respondsToSelector so we
// compile on older SDKs and no-op cleanly where it is absent. Also tint the host
// layer as a belt-and-braces fallback.
void even_set_bg(void *webview_ptr, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
  WKWebView *webview = (__bridge WKWebView *)webview_ptr;
  if (!webview) {
    return;
  }
  NSColor *color = [NSColor colorWithSRGBRed:(r / 255.0)
                                       green:(g / 255.0)
                                        blue:(b / 255.0)
                                       alpha:(a / 255.0)];
  if ([webview respondsToSelector:@selector(setUnderPageBackgroundColor:)]) {
    [webview setValue:color forKey:@"underPageBackgroundColor"];
  }
  webview.wantsLayer = YES;
  if (webview.layer) {
    webview.layer.backgroundColor = color.CGColor;
  }
}

// Hard reload (Cmd+Shift+R), matching Chrome and Firefox. A plain -reload
// lets fresh or immutable cache entries stand, so a just-deployed site keeps
// its old bundle. -reloadFromOrigin (Safari's "Reload Page From Origin")
// refetches the page and every subresource with Cache-Control: no-cache, but
// unlike Chrome it still lets a service worker answer, so a cache-first
// worker keeps serving the stale page. So when a worker controls the page,
// unregister it first: the reload then goes to the network, and the site
// registers its current worker again on that load.
static NSString *const kEvenUnregisterControllingWorker =
    @"try {"
     "  const sw = navigator.serviceWorker;"
     "  if (sw && sw.controller) {"
     "    const reg = await sw.getRegistration();"
     "    if (reg) await reg.unregister();"
     "  }"
     "} catch (e) {}";

void even_reload_from_origin(void *webview_ptr) {
  WKWebView *webview = (__bridge WKWebView *)webview_ptr;
  if (!webview) {
    return;
  }
  if (@available(macOS 11.0, *)) {
    // Reload once, whichever comes first: the unregister settling, or a
    // short deadline in case the page's JS is wedged and never answers.
    __block BOOL done = NO;
    void (^reload)(void) = ^{
      if (done) {
        return;
      }
      done = YES;
      [webview reloadFromOrigin];
    };
    [webview callAsyncJavaScript:kEvenUnregisterControllingWorker
                       arguments:nil
                         inFrame:nil
                  inContentWorld:WKContentWorld.pageWorld
               completionHandler:^(id result, NSError *error) {
                 (void)result;
                 (void)error;
                 reload();
               }];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.5 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), reload);
  } else {
    [webview reloadFromOrigin];
  }
}

void even_snapshot(void *webview_ptr, even_snapshot_cb cb, void *ctx) {
  WKWebView *webview = (__bridge WKWebView *)webview_ptr;
  if (!webview) {
    cb(ctx, NULL, 0);
    return;
  }
  // The Rust side reclaims `ctx` (a boxed Sender) the first time cb runs, so cb
  // MUST fire exactly once. Guard it: if WebKit ever invokes the completion
  // handler more than once, the extra calls are dropped (no double Box::from_raw
  // / double-free).
  __block BOOL fired = NO;
  void (^fire)(const uint8_t *, int32_t) = ^(const uint8_t *png, int32_t len) {
    if (fired) {
      return;
    }
    fired = YES;
    cb(ctx, png, len);
  };
  WKSnapshotConfiguration *config = [[WKSnapshotConfiguration alloc] init];
  [webview takeSnapshotWithConfiguration:config
                      completionHandler:^(NSImage *image, NSError *error) {
                        (void)error;
                        if (!image) {
                          fire(NULL, 0);
                          return;
                        }
                        CGImageRef cg =
                            [image CGImageForProposedRect:NULL context:nil hints:nil];
                        if (!cg) {
                          fire(NULL, 0);
                          return;
                        }
                        NSBitmapImageRep *rep =
                            [[NSBitmapImageRep alloc] initWithCGImage:cg];
                        NSData *png =
                            [rep representationUsingType:NSBitmapImageFileTypePNG
                                              properties:@{}];
                        if (!png) {
                          fire(NULL, 0);
                          return;
                        }
                        fire((const uint8_t *)png.bytes, (int32_t)png.length);
                      }];
}
