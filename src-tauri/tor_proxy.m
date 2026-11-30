// Tor routing for one browser tab: point the tab's (ephemeral) website data
// store at the local tor SOCKS5 listener, WITH per-tab credentials.
//
// wry can set a SOCKS5 proxy (`mac-proxy`), but it calls
// nw_proxy_config_create_socksv5 without credentials, so every tab would share
// one Tor circuit. Tor's IsolateSOCKSAuth (on for our SocksPort) puts streams
// with different SOCKS username/password pairs on different circuits, which is
// exactly how Tor Browser isolates first parties (TorDomainIsolator.sys.mjs).
// WKWebView has no per-request proxy hook, so the unit we can isolate is the
// data store: each Tor tab gets its own non-persistent store and its own
// (label, random nonce) credentials. A new nonce = a new circuit.
//
// WKWebsiteDataStore.proxyConfigurations is macOS 14+. Older systems get 0
// back and the Rust side refuses to open the tab (never loads it direct).
//
// The same file owns the "is this a Tor tab" marker that media_permissions.m
// reads to deny camera/mic prompts in Tor tabs.

#import <WebKit/WebKit.h>
#import <Network/Network.h>
#import <objc/message.h>
#import <objc/runtime.h>

static char kEvenTorTabKey;

int even_tor_supported(void) {
  if (@available(macOS 14.0, *)) {
    return 1;
  }
  return 0;
}

// 1 if `wv` (a WKWebView) was set up as a Tor tab by even_tor_apply_proxy.
int even_tor_is_tor_webview(void *wv) {
  if (!wv) {
    return 0;
  }
  WKWebView *webView = (__bridge WKWebView *)wv;
  return objc_getAssociatedObject(webView, &kEvenTorTabKey) != nil ? 1 : 0;
}

// Best effort hardening through private WKPreferences setters. Each is probed
// with respondsToSelector, so a WebKit that renamed or dropped one is skipped
// silently; the document-start script in nbrowser.rs covers the same APIs.
static void even_tor_harden_prefs(WKWebView *webView) {
  WKPreferences *prefs = webView.configuration.preferences;
  if (!prefs) {
    return;
  }
  // WebRTC: ICE gathers host and STUN candidates over UDP, which SOCKS can't
  // carry and which would reveal the real IP.
  SEL peer = NSSelectorFromString(@"_setPeerConnectionEnabled:");
  if ([prefs respondsToSelector:peer]) {
    ((void (*)(id, SEL, BOOL))objc_msgSend)(prefs, peer, NO);
  }
  // getUserMedia / enumerateDevices.
  SEL media = NSSelectorFromString(@"_setMediaDevicesEnabled:");
  if ([prefs respondsToSelector:media]) {
    ((void (*)(id, SEL, BOOL))objc_msgSend)(prefs, media, NO);
  }
  // Link-hover / <link rel=dns-prefetch> lookups go to the LOCAL resolver.
  SEL dns = NSSelectorFromString(@"_setDNSPrefetchingEnabled:");
  if ([prefs respondsToSelector:dns]) {
    ((void (*)(id, SEL, BOOL))objc_msgSend)(prefs, dns, NO);
  }
}

// Route `wv` through SOCKS5 at host:port with the given credentials. Returns 1
// on success, 0 if unsupported (macOS < 14), the store is persistent (a Tor tab
// must be ephemeral), or the proxy config could not be built. Call on the main
// thread, before the tab's first network request; calling it again replaces
// the credentials (new circuit).
int even_tor_apply_proxy(void *wv, const char *host, unsigned short port, const char *user,
                         const char *pass) {
  if (!wv || !host || !user || !pass) {
    return 0;
  }
  if (@available(macOS 14.0, *)) {
    WKWebView *webView = (__bridge WKWebView *)wv;
    WKWebsiteDataStore *store = webView.configuration.websiteDataStore;
    if (!store || store.isPersistent) {
      NSLog(@"[even] tor: refusing a persistent data store");
      return 0;
    }
    char portStr[8];
    snprintf(portStr, sizeof(portStr), "%u", (unsigned)port);
    nw_endpoint_t endpoint = nw_endpoint_create_host(host, portStr);
    if (!endpoint) {
      return 0;
    }
    nw_proxy_config_t config = nw_proxy_config_create_socksv5(endpoint);
    if (!config) {
      return 0;
    }
    nw_proxy_config_set_username_and_password(config, user, pass);
    // Never fall back to a direct connection when tor is unreachable
    // (Tor Browser: network.proxy.failover_direct=false, locked).
    nw_proxy_config_set_failover_allowed(config, false);
    store.proxyConfigurations = @[ config ];
    objc_setAssociatedObject(webView, &kEvenTorTabKey, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    even_tor_harden_prefs(webView);
    return 1;
  }
  return 0;
}
