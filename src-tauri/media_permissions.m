// Let the in-app browser use the camera & microphone (Google Meet, Zoom web…).
// WebKit asks its WKUIDelegate to approve getUserMedia via
// -webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:
// decisionHandler:. wry's delegate doesn't implement it, so WebKit denies by
// default and capture silently fails.
//
// We add the method at runtime to wry's UI-delegate class and grant the request.
// We derive that class from the LIVE webview's UIDelegate (object_getClass) — not
// by name — because wry (objc2) registers it under a mangled runtime name, so a
// name lookup like NSClassFromString(@"WryWebViewUIDelegate") returns nil. macOS
// still enforces its own TCC consent (the per-app camera/mic prompt) the first
// time a site asks.

#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// Defined in tor_proxy.m: 1 for a tab routed through Tor.
extern int even_tor_is_tor_webview(void *wv);

// WKPermissionDecision (WebKit, macOS 12+): Prompt = 0, Grant = 1, Deny = 2.
// Tor tabs are always denied: a camera/mic stream feeds WebRTC, which can
// bypass the SOCKS proxy and reveal the real IP.
static void even_request_media_capture(id self, SEL _cmd, WKWebView *webView,
                                       WKSecurityOrigin *origin, WKFrameInfo *frame,
                                       NSInteger type,
                                       void (^decisionHandler)(NSInteger)) {
  (void)self;
  (void)_cmd;
  (void)origin;
  (void)frame;
  (void)type;
  if (decisionHandler) {
    BOOL tor = webView && even_tor_is_tor_webview((__bridge void *)webView);
    decisionHandler(tor ? 2 /* WKPermissionDecisionDeny */ : 1 /* WKPermissionDecisionGrant */);
  }
}

// `wv` is the WKWebView (Tauri PlatformWebview::inner()). Patch the class of its
// UI delegate so every wry webview (they all share that delegate class) grants
// camera/mic.
void even_install_media_permissions(void *wv) {
  if (!wv) {
    return;
  }
  WKWebView *webView = (__bridge WKWebView *)wv;
  id delegate = [webView UIDelegate];
  Class cls = delegate ? object_getClass(delegate) : Nil;
  if (!cls) {
    NSLog(@"[even] camera/mic disabled: the webview has no UI delegate yet");
    return;
  }
  SEL sel = @selector(webView:
                  requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:);
  // v (void); @ : (self,_cmd); @ @ @ (webView, origin, frame); q (NSInteger
  // type); @? (decision block). Replace whether or not wry already implements it.
  class_replaceMethod(cls, sel, (IMP)even_request_media_capture, "v@:@@@q@?");
  NSLog(@"[even] camera/mic granter installed on %s", class_getName(cls));
}
