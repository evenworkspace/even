// Mouse-entry tracking for native child webviews.
//
// Native webviews are real OS views layered ABOVE the main UI webview, so the
// moment the cursor crosses into one, the DOM stops receiving pointer events —
// with no leave event ever delivered. Anything in the UI that keys off "the
// pointer moved away" (the pane-divider hover highlight, hover cards) is left
// stuck in its last state.
//
// An NSTrackingArea on each child webview closes that gap: entering the
// webview fires exactly one callback into Rust (even_webview_mouse_entered),
// which tells the frontend "the pointer is now over native content" so it can
// clear pointer-derived states. Exit needs no event — the DOM starts seeing
// real pointer moves again the moment the cursor leaves the native view.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// Exported from the Rust side (nbrowser.rs navfail module).
extern void even_webview_mouse_entered(const void *webview);

// NSTrackingArea owner: receives mouseEntered: for its webview. The webview is
// held weakly (the tracker must never keep a closed tab's view alive).
@interface EvenMouseTracker : NSObject
@property(nonatomic, weak) WKWebView *webview;
@end

@implementation EvenMouseTracker
- (void)mouseEntered:(NSEvent *)event {
  WKWebView *wv = self.webview;
  if (wv) even_webview_mouse_entered((__bridge const void *)wv);
}
- (void)mouseExited:(NSEvent *)event {
  // Intentionally empty: the DOM regains real pointer events on exit.
}
@end

static char kEvenMouseTrackerKey;

// Install the tracking area on a webview. Idempotent; main-thread only (AppKit
// rule), marshalled here so callers don't have to care.
void even_mouse_track_install(void *wv_ptr) {
  if (wv_ptr == NULL) return;
  WKWebView *wv = (__bridge WKWebView *)wv_ptr;
  void (^work)(void) = ^{
    if (objc_getAssociatedObject(wv, &kEvenMouseTrackerKey)) return;
    EvenMouseTracker *tracker = [EvenMouseTracker new];
    tracker.webview = wv;
    // InVisibleRect keeps the area matched to the view through every resize /
    // move without manual updates; ActiveInActiveApp skips background-app noise.
    NSTrackingArea *area = [[NSTrackingArea alloc]
        initWithRect:NSZeroRect
             options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveInActiveApp |
                      NSTrackingInVisibleRect)
               owner:tracker
            userInfo:nil];
    [wv addTrackingArea:area];
    objc_setAssociatedObject(wv, &kEvenMouseTrackerKey, tracker, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  };
  if ([NSThread isMainThread]) {
    work();
  } else {
    dispatch_async(dispatch_get_main_queue(), work);
  }
}
