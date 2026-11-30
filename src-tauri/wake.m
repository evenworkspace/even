// System-wake observer. Media that was playing when the lid closed resumes on
// wake (WebKit treats sleep as an ended interruption), from webviews the user
// may not even have in view. Rust registers a callback here; it fires on
// NSWorkspaceDidWakeNotification on the main queue, and the Rust side stops
// media in every tab/app webview so a reopened laptop is always silent.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

// Pause ALL media in a webview, including detached `new Audio()` players no
// DOM query can reach (public WKWebView API, macOS 12+). Unlike the native
// page-mute this leaves no persistent muted state behind: the user's next
// play works with sound.
void even_pause_media(void *wv) {
  WKWebView *v = (__bridge WKWebView *)wv;
  if (@available(macOS 12.0, *)) {
    [v pauseAllMediaPlayback:nil];
  }
}

static void (*even_wake_cb)(void) = NULL;

void even_install_wake_observer(void (*cb)(void)) {
  even_wake_cb = cb;
  [[[NSWorkspace sharedWorkspace] notificationCenter]
      addObserverForName:NSWorkspaceDidWakeNotification
                  object:nil
                   queue:[NSOperationQueue mainQueue]
              usingBlock:^(NSNotification *note) {
                (void)note;
                if (even_wake_cb) even_wake_cb();
              }];
}
