// Make JS window.close() actually close native popups (e.g. an auth popup that
// dismisses itself after sign-in). wry's WKUIDelegate does not implement
// webViewDidClose:, so WebKit's close request is dropped and the popup lingers.
//
// We add webViewDidClose: to wry's delegate class at runtime. It is guarded to
// only ever close a SEPARATE window: even's real UI, browser tabs, and app
// webviews are all children of the main window, so their [webView window] is the
// main window and is never closed here. Auth popups live in their own window.
//
// Additionally, wry's NewWindowResponse::Allow path creates the popup WKWebView
// without setting a UIDelegate, so webViewDidClose: would never be called on it
// even if the class has the method. We override webView:createWebViewWith-
// Configuration:forNavigationAction:windowFeatures: on wry's delegate class to
// install a minimal UIDelegate on any returned popup that lacks one.

#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

static void *g_main_window = NULL;

// Popup delegate singleton that responds to webViewDidClose: by closing the
// popup's window (guarded against the main window).
static id g_popup_delegate = nil;

static void even_web_view_did_close(id self, SEL _cmd, WKWebView *webView) {
  (void)self;
  (void)_cmd;
  NSWindow *w = [webView window];
  if (g_main_window != NULL && w != nil && (__bridge void *)w != g_main_window) {
    [w close];
  }
}

// Saved original createWebViewWithConfiguration IMP so we can wrap it.
static IMP s_original_create = NULL;

// Wrap wry's createWebViewWithConfiguration to install a UIDelegate (with
// webViewDidClose:) on popup webviews that wry creates without one.
static id even_create_webview_override(id self, SEL _cmd,
                                       WKWebView *webView,
                                       WKWebViewConfiguration *configuration,
                                       WKNavigationAction *navigationAction,
                                       WKWindowFeatures *windowFeatures) {
  id (*orig)(id, SEL, WKWebView *, WKWebViewConfiguration *,
             WKNavigationAction *, WKWindowFeatures *) =
      (typeof(orig))s_original_create;
  WKWebView *popup = (WKWebView *)orig(self, _cmd, webView, configuration,
                                       navigationAction, windowFeatures);
  // The popup WKWebView created by wry's Allow path has no UIDelegate at all,
  // so window.close() (webViewDidClose:) is silently dropped. Install one.
  if (popup && g_popup_delegate && ![popup UIDelegate]) {
    [popup setUIDelegate:g_popup_delegate];
  }
  return popup;
}

// `wv` is the WKWebView (PlatformWebview::inner). We derive wry's UI-delegate
// class from the live delegate instance (object_getClass) rather than by name:
// wry (objc2) registers it under a mangled runtime name, so NSClassFromString
// fails. `main_window` is the guard so we never close even's own window.
void even_install_popup_close(void *wv, void *main_window) {
  g_main_window = main_window;
  if (!wv) {
    return;
  }
  WKWebView *webView = (__bridge WKWebView *)wv;
  id delegate = [webView UIDelegate];
  Class cls = delegate ? object_getClass(delegate) : Nil;
  if (!cls) {
    NSLog(@"[even] popup auto-close disabled: the webview has no UI delegate yet");
    return;
  }

  // 1. Add webViewDidClose: to the shared wry delegate class so all wry
  // webviews (main, browser tabs, apps) can close themselves.
  if (!class_addMethod(cls, @selector(webViewDidClose:),
                       (IMP)even_web_view_did_close, "v@:@")) {
    NSLog(@"[even] webViewDidClose: already present on %s", class_getName(cls));
  }

  // 2. Create a minimal delegate class for popup webviews that only responds
  // to webViewDidClose: (the popup doesn't need navigation or other delegate
  // callbacks — it just needs window.close() to work).
  if (!g_popup_delegate) {
    Class popupCls =
        objc_allocateClassPair([NSObject class], "EvenPopupCloseDelegate", 0);
    if (popupCls) {
      class_addMethod(popupCls, @selector(webViewDidClose:),
                      (IMP)even_web_view_did_close, "v@:@");
      objc_registerClassPair(popupCls);
      g_popup_delegate = [[popupCls alloc] init];
    }
  }

  // 3. Override webView:createWebViewWithConfiguration:forNavigationAction:
  // windowFeatures: on wry's delegate class. wry already has this method (it
  // handles NewWindowResponse::Allow/Deny), so we use class_replaceMethod.
  // Our wrapper calls the original, then sets the popup delegate on the
  // returned WKWebView if it has none.
  SEL createSel = @selector(webView:createWebViewWithConfiguration:
                         forNavigationAction:windowFeatures:);
  Method origMethod = class_getInstanceMethod(cls, createSel);
  if (origMethod) {
    s_original_create = method_getImplementation(origMethod);
    class_replaceMethod(cls, createSel, (IMP)even_create_webview_override,
                        "@@:@@@@");
  } else {
    NSLog(@"[even] popup auto-close: no createWebViewWithConfiguration found");
  }

  NSLog(@"[even] popup auto-close installed on %s", class_getName(cls));
}
