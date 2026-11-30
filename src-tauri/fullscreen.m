// Enable HTML5 <video> element fullscreen in the in-app browser. WKWebView
// keeps a <video> fullscreen button trapped inside the webview by default:
//
//   elementFullscreenEnabled  (macOS 12.3+, WKPreferences)
//     Lets a <video> fullscreen button expand to the full screen instead
//     of being trapped inside the webview. YouTube, Vimeo, Google Meet,
//     and most media players require this.
//
// Picture-in-Picture needs no configuration flag on macOS: the WebKit
// engine exposes requestPictureInPicture() / setPresentationMode() on
// <video> out of the box. (allowsPictureInPictureMediaPlayback is an
// iOS-only WKWebViewConfiguration property; touching it here via KVC raised
// NSUnknownKeyException on macOS, which crossed into Rust as a foreign
// exception and aborted the process. So we do not set it at all.)
//
// The property is mutable on a live webview, so we set it from the Rust side
// right after add_child in nbrowser_new (every browser tab). Wrapped in
// @try/@catch so a future SDK change can never abort the app.

#import <WebKit/WebKit.h>

void even_configure_fullscreen_pip(void *wv) {
    if (!wv) {
        return;
    }
    @try {
        WKWebView *webView = (__bridge WKWebView *)wv;
        if (@available(macOS 12.3, *)) {
            webView.configuration.preferences.elementFullscreenEnabled = YES;
        }
    } @catch (NSException *e) {
        NSLog(@"[even] fullscreen/pip config skipped: %@", e.reason);
    }
}
