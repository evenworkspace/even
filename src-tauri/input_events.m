// Native trusted input synthesis for the even browser-control bridge.
//
// browser_click/browser_type historically injected synthetic DOM JavaScript,
// which plain onClick handlers accept but anything gating on trusted events
// ignores: Radix-style menus (pointerdown + isTrusted), canvas editors, drag
// surfaces, keyboard shortcuts. These helpers build real NSEvents and hand
// them to the WKWebView's own responder methods (mouseDown:, keyDown:, ...),
// so WebKit forwards them to the page exactly like user input — the resulting
// DOM events are trusted. Delivering to the responder directly (instead of
// posting to the event queue) also works while the window is unfocused and
// bypasses hit-testing, so a covered-but-attached webview still receives them.
//
// Both functions MUST run on the main thread (the Rust side marshals via
// with_webview). Coordinates are CSS viewport pixels; view points = css *
// pageZoom because the browser applies zoom via setPageZoom:, and WKWebView is
// a flipped view so no y-axis conversion is needed before convertPoint:.

#import <WebKit/WebKit.h>
#import <AppKit/AppKit.h>
#import <stdint.h>

// WebKit's hover-simulation SPI (WKWebViewPrivateForTesting.h) — the only path
// that updates :hover/mousemove state from a synthesized event; the public
// responder route silently drops bare mouseMoved:. Guarded at runtime with
// respondsToSelector, same pattern as snapshot.m's _setPageMuted:.
@interface WKWebView (EvenSimulate)
- (void)_simulateMouseMove:(NSEvent *)event;
@end

// Pointer phases — keep in sync with src/input.rs.
enum {
  kEvenPointerMove = 0,
  kEvenPointerDown = 1,
  kEvenPointerDrag = 2,
  kEvenPointerUp = 3,
};

static NSPoint even_window_point(WKWebView *wv, double cssX, double cssY) {
  double zoom = 1.0;
  if (@available(macOS 11.0, *)) {
    zoom = wv.pageZoom;
  }
  NSPoint viewPt = NSMakePoint(cssX * zoom, cssY * zoom);
  return [wv convertPoint:viewPt toView:nil];
}

// Returns 0 on success, -1 if the webview is missing/detached, -2 if the
// NSEvent could not be built.
int even_synth_pointer(void *webview_ptr, int phase, double cssX, double cssY,
                       int button, int clickCount, uint64_t modifiers) {
  WKWebView *wv = (__bridge WKWebView *)webview_ptr;
  if (!wv || !wv.window) {
    return -1;
  }
  BOOL right = (button == 1);
  NSEventType type;
  switch (phase) {
  case kEvenPointerDown:
    type = right ? NSEventTypeRightMouseDown : NSEventTypeLeftMouseDown;
    break;
  case kEvenPointerDrag:
    type = right ? NSEventTypeRightMouseDragged : NSEventTypeLeftMouseDragged;
    break;
  case kEvenPointerUp:
    type = right ? NSEventTypeRightMouseUp : NSEventTypeLeftMouseUp;
    break;
  default:
    type = NSEventTypeMouseMoved;
    break;
  }
  NSEvent *e =
      [NSEvent mouseEventWithType:type
                         location:even_window_point(wv, cssX, cssY)
                    modifierFlags:(NSEventModifierFlags)modifiers
                        timestamp:[[NSProcessInfo processInfo] systemUptime]
                     windowNumber:wv.window.windowNumber
                          context:nil
                      eventNumber:0
                       clickCount:clickCount
                         pressure:(phase == kEvenPointerDown ||
                                   phase == kEvenPointerDrag)
                                      ? 1.0
                                      : 0.0];
  if (!e) {
    return -2;
  }
  switch (phase) {
  case kEvenPointerDown:
    right ? [wv rightMouseDown:e] : [wv mouseDown:e];
    break;
  case kEvenPointerDrag:
    right ? [wv rightMouseDragged:e] : [wv mouseDragged:e];
    break;
  case kEvenPointerUp:
    right ? [wv rightMouseUp:e] : [wv mouseUp:e];
    break;
  default: {
    // WKWebView drops bare mouseMoved: sent straight at the responder (its
    // mouse-tracking plumbing never saw an entered event, and re-creating that
    // state from outside — mouseEntered:, first-responder — does not take).
    // WebKit ships _simulateMouseMove: for exactly this (hover simulation in
    // tests); guarded like the other private selectors we use, with the plain
    // responder call as a best-effort fallback.
    if ([wv respondsToSelector:@selector(_simulateMouseMove:)]) {
      [wv _simulateMouseMove:e];
    } else {
      NSEvent *enter =
          [NSEvent enterExitEventWithType:NSEventTypeMouseEntered
                                 location:e.locationInWindow
                            modifierFlags:(NSEventModifierFlags)modifiers
                                timestamp:e.timestamp
                             windowNumber:wv.window.windowNumber
                                  context:nil
                              eventNumber:0
                           trackingNumber:1
                                 userData:NULL];
      if (enter) {
        [wv mouseEntered:enter];
      }
      [wv mouseMoved:e];
    }
    break;
  }
  }
  return 0;
}

// Deliver one key transition (down or up). `chars` / `unmod` are UTF-8:
// the characters the key produces with and without modifiers (function keys
// use the NSEvent unicode range, e.g. NSDeleteFunctionKey).
int even_synth_key(void *webview_ptr, uint16_t keyCode, const char *chars,
                   const char *unmod, uint64_t modifiers, int isDown) {
  WKWebView *wv = (__bridge WKWebView *)webview_ptr;
  if (!wv || !wv.window) {
    return -1;
  }
  NSString *c = chars ? [NSString stringWithUTF8String:chars] : @"";
  NSString *u = unmod ? [NSString stringWithUTF8String:unmod] : c;
  NSEvent *e =
      [NSEvent keyEventWithType:(isDown ? NSEventTypeKeyDown : NSEventTypeKeyUp)
                       location:NSZeroPoint
                  modifierFlags:(NSEventModifierFlags)modifiers
                      timestamp:[[NSProcessInfo processInfo] systemUptime]
                   windowNumber:wv.window.windowNumber
                        context:nil
                     characters:(c ?: @"")
    charactersIgnoringModifiers:(u ?: @"")
                      isARepeat:NO
                        keyCode:keyCode];
  if (!e) {
    return -2;
  }
  if (isDown) {
    [wv keyDown:e];
  } else {
    [wv keyUp:e];
  }
  return 0;
}
