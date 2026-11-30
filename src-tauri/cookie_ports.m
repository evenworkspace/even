// Fix logins on sites whose Set-Cookie carries an RFC 2965 `port=` attribute
// (cPanel/Roundcube webmail, e.g. webmail.even.dev sends
// `webmailsession=...; HttpOnly; path=/; port=444; secure`).
//
// Every mainstream network stack ignores the obsolete port attribute, but
// Apple's CFNetwork parses it into NSHTTPCookie.portList and then only sends
// the cookie on requests to those exact ports. The page runs on 443, so the
// session cookie is stored but NEVER sent: the login fetch succeeds, and both
// the post-login navigation and every later XHR go out unauthenticated and
// bounce back to the login page. (Verified: stripping the port list and
// re-setting the cookie takes the same flow to "Roundcube Webmail :: Inbox".)
//
// Two cooperating mechanisms, both main-thread only (WKWebsiteDataStore rule):
//
// 1. A WKHTTPCookieStoreObserver per data store rewrites port-scoped cookies
//    whenever the store changes. This keeps XHR-set cookies usable for pages
//    that fetch without navigating (Roundcube refreshes its session cookies
//    over XHR after login). Rewritten cookies have an empty port list, so the
//    observer's own writes converge instead of looping.
//
// 2. A navigation-delegate proxy pauses each MAIN-FRAME navigation decision
//    (decidePolicyForNavigationAction is async, unlike wry's on_navigation
//    callback which must return synchronously) and runs the same sanitize
//    pass before forwarding to wry's delegate. This deterministically wins
//    the login flow's race: fetch() stores the port-scoped session cookie,
//    the page immediately sets window.location, and the observer alone might
//    fire too late for that first redirect. Cookies are only ever rewritten
//    when a port-scoped one exists, which is rare.
//
// Navigation cost: a getAllCookies pass reads the whole store, and stores
// holding a browser import have 1-2K cookies, so doing it before EVERY
// main-frame load kept WebKit's networking process busy. Each store therefore
// tracks what its last full pass found (EvenCookiePortFixer below), and the
// navigation pass is skipped only when the store is known clean: a pass has
// completed since the last cookie change and no port-scoped cookie has ever
// been seen in it. Any store that has held one (webmail) is "port-prone" for
// the rest of the session and keeps the per-navigation pass, so the login
// race guarantee above holds exactly where it matters. A store with cookie
// changes not yet scanned (cookiesDidChange bumps a generation synchronously)
// also keeps it, which covers a first login in a store that was clean.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

@class EvenCookiePortFixer;
static void even_cookie_ports_scanned(EvenCookiePortFixer *fixer, NSUInteger gen, BOOL sawPort);
static NSUInteger even_cookie_ports_gen(EvenCookiePortFixer *fixer);

// Re-set every cookie that carries a port list, minus the port attribute, then
// call done (always, on the main queue). Idempotent: a pass over a clean store
// writes nothing. `fixer` is the store's observer, which records what the pass
// found so navigations can skip a store known to be clean (nil: just sanitize).
static void even_strip_cookie_ports(WKHTTPCookieStore *store, EvenCookiePortFixer *fixer,
                                    void (^done)(void)) {
  // Taken before the read: a change that lands while the pass is in flight
  // bumps the generation, so the pass cannot vouch for it.
  NSUInteger gen = even_cookie_ports_gen(fixer);
  [store getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
    NSMutableArray<NSHTTPCookie *> *fixed = [NSMutableArray array];
    BOOL sawPort = NO;
    for (NSHTTPCookie *c in cookies) {
      if (c.portList.count == 0) continue;
      sawPort = YES;
      NSMutableDictionary *props = [c.properties mutableCopy];
      if (!props) continue;
      [props removeObjectForKey:NSHTTPCookiePort];
      NSHTTPCookie *clean = [NSHTTPCookie cookieWithProperties:props];
      if (clean) [fixed addObject:clean];
    }
    even_cookie_ports_scanned(fixer, gen, sawPort);
    if (fixed.count == 0) {
      if (done) done();
      return;
    }
    dispatch_group_t grp = dispatch_group_create();
    for (NSHTTPCookie *c in fixed) {
      dispatch_group_enter(grp);
      [store setCookie:c
          completionHandler:^{
            dispatch_group_leave(grp);
          }];
    }
    dispatch_group_notify(grp, dispatch_get_main_queue(), ^{
      if (done) done();
    });
  }];
}

// --- mechanism 1: store observer ---

@interface EvenCookiePortFixer : NSObject <WKHTTPCookieStoreObserver>
@end

// Coalesced: cookiesDidChange fires for EVERY cookie a page writes, and each
// pass reads the whole store. Stores holding a browser import (1-2K cookies)
// with a page setting cookies in a loop made WebKit's networking process spend
// half a core on getAllCookies for minutes (Oct 2026, right before a watchdog
// reset). At most one pass per store per half second, never two in flight; the
// navigation proxy below still sanitizes before each main-frame load in any
// store that is not known clean, so the login race it exists for is
// unaffected. Main thread only, like
// every WKHTTPCookieStore call here, so the flags need no locking.
@interface EvenCookiePortFixer ()
@property(nonatomic) BOOL scheduled;
@property(nonatomic) BOOL running;
@property(nonatomic) BOOL dirty;
// Navigation-skip state (see the header). changeGen counts cookie changes;
// cleanGen is the generation the last port-free full pass covered (-1: none
// yet, so a fresh store is unknown, not clean); portProne is sticky once any
// pass has seen a port-scoped cookie.
@property(nonatomic) NSUInteger changeGen;
@property(nonatomic) NSInteger cleanGen;
@property(nonatomic) BOOL portProne;
@end

@implementation EvenCookiePortFixer
- (instancetype)init {
  if ((self = [super init])) _cleanGen = -1;
  return self;
}

// True only when a full pass found no port-scoped cookie and nothing changed
// since, and the store has never held one.
- (BOOL)knownClean {
  return !self.portProne && self.cleanGen == (NSInteger)self.changeGen;
}

- (void)cookiesDidChangeInCookieStore:(WKHTTPCookieStore *)cookieStore {
  // Synchronously, before any coalescing: from here until a pass covers this
  // change, navigations in this store run the full sanitize pass.
  self.changeGen += 1;
  if (self.running) {
    self.dirty = YES; // rerun once the pass in flight finishes
    return;
  }
  if (self.scheduled) return;
  self.scheduled = YES;
  __weak EvenCookiePortFixer *weakSelf = self;
  __weak WKHTTPCookieStore *weakStore = cookieStore;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.5 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
    EvenCookiePortFixer *me = weakSelf;
    WKHTTPCookieStore *store = weakStore;
    if (!me) return;
    me.scheduled = NO;
    if (!store) return;
    me.running = YES;
    me.dirty = NO;
    even_strip_cookie_ports(store, me, ^{
      me.running = NO;
      // Our own rewrites also fire cookiesDidChange; they set `dirty` while the
      // pass ran. A clean store converges on the next pass with no writes.
      if (me.dirty) {
        me.dirty = NO;
        [me cookiesDidChangeInCookieStore:store];
      }
    });
  });
}
@end

static NSUInteger even_cookie_ports_gen(EvenCookiePortFixer *fixer) {
  return fixer ? fixer.changeGen : 0;
}

static void even_cookie_ports_scanned(EvenCookiePortFixer *fixer, NSUInteger gen, BOOL sawPort) {
  if (!fixer) return;
  if (sawPort) {
    fixer.portProne = YES;
  } else if (gen == fixer.changeGen) {
    fixer.cleanGen = (NSInteger)gen;
  }
}

// Keys for objc associated objects (their addresses are the keys).
static char kEvenPortFixerKey;
static char kEvenNavProxyKey;

// --- mechanism 2: navigation-delegate proxy ---

// Wraps wry's WKNavigationDelegate. Everything except the navigation-action
// policy forwards straight to the wrapped delegate (downloads, page-load
// events, process-termination, ...), so wry behavior is unchanged.
//
// The proxy is also where Even learns about REAL main-frame load failures:
// wry's delegate implements neither didFailProvisionalNavigation nor
// didFailNavigation, so without these the app cannot distinguish "the page
// failed to load" from "an iframe navigated" (wry's on_navigation callback
// fires for both). even_nav_failed is exported from the Rust side.
extern void even_nav_failed(const void *webview, const char *url, long code, const char *desc);
// Shields (adblock.m): URL cleanup + per-host scriptlets for a main-frame load.
// YES = the navigation was replaced by a cleaned URL and must be cancelled.
extern BOOL even_shields_main_frame(WKWebView *webView, WKNavigationAction *action);

@interface EvenCookiePortNavProxy : NSObject <WKNavigationDelegate>
@property(nonatomic, strong) id<WKNavigationDelegate> inner;
@end

@implementation EvenCookiePortNavProxy

- (BOOL)respondsToSelector:(SEL)sel {
  return [super respondsToSelector:sel] || [self.inner respondsToSelector:sel];
}

- (id)forwardingTargetForSelector:(SEL)sel {
  id inner = self.inner;
  if ([inner respondsToSelector:sel]) return inner;
  return [super forwardingTargetForSelector:sel];
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  id<WKNavigationDelegate> inner = self.inner;
  void (^forward)(void) = ^{
    if (inner && [inner respondsToSelector:@selector(webView:
                                               decidePolicyForNavigationAction:decisionHandler:)]) {
      [inner webView:webView decidePolicyForNavigationAction:action decisionHandler:decisionHandler];
    } else {
      decisionHandler(WKNavigationActionPolicyAllow);
    }
  };
  // Only main-frame navigations carry the login-redirect race; subframe loads
  // proceed untouched. So do main-frame loads in a store known to be clean
  // (no fixer means install has not run for this store: treat as unknown).
  if (action.targetFrame != nil && action.targetFrame.isMainFrame) {
    if (even_shields_main_frame(webView, action)) {
      decisionHandler(WKNavigationActionPolicyCancel);
      return;
    }
    WKWebsiteDataStore *ds = webView.configuration.websiteDataStore;
    EvenCookiePortFixer *fixer = objc_getAssociatedObject(ds, &kEvenPortFixerKey);
    if (fixer && [fixer knownClean]) {
      forward();
    } else {
      even_strip_cookie_ports(ds.httpCookieStore, fixer, forward);
    }
  } else {
    forward();
  }
}

// A main-frame navigation failed for real (these two callbacks are main-frame
// only by WKWebView contract, unlike decidePolicyForNavigationAction). Report
// it to Rust with the failing URL and the NSError; Rust filters the benign
// codes (cancelled / superseded / became-download) and drives the in-pane
// error page from the survivors.
static void even_report_nav_failure(WKWebView *webView, NSError *error) {
  NSURL *failing = error.userInfo[NSURLErrorFailingURLErrorKey];
  NSString *url = failing.absoluteString;
  if (!url) url = @"";
  NSString *desc = error.localizedDescription;
  if (!desc) desc = @"";
  even_nav_failed((__bridge const void *)webView, url.UTF8String, (long)error.code,
                  desc.UTF8String);
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  even_report_nav_failure(webView, error);
  id inner = self.inner;
  if ([inner respondsToSelector:_cmd]) {
    [inner webView:webView didFailProvisionalNavigation:navigation withError:error];
  }
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  even_report_nav_failure(webView, error);
  id inner = self.inner;
  if ([inner respondsToSelector:_cmd]) {
    [inner webView:webView didFailNavigation:navigation withError:error];
  }
}

@end

// Install both mechanisms on a webview. Safe to call repeatedly: the observer
// installs once per data store (webviews sharing a workspace store share one
// observer), the proxy once per webview. addObserver holds the observer
// weakly and navigationDelegate is a weak property, so both are retained via
// associated objects.
void even_cookie_ports_install(void *wv_ptr) {
  if (wv_ptr == NULL) return;
  WKWebView *wv = (__bridge WKWebView *)wv_ptr;
  void (^work)(void) = ^{
    WKWebsiteDataStore *ds = wv.configuration.websiteDataStore;
    if (!objc_getAssociatedObject(ds, &kEvenPortFixerKey)) {
      EvenCookiePortFixer *fixer = [EvenCookiePortFixer new];
      [ds.httpCookieStore addObserver:fixer];
      objc_setAssociatedObject(ds, &kEvenPortFixerKey, fixer, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
      // One pass now for cookies already sitting in the store (e.g. imported
      // from another browser with a port attribute intact). It also seeds the
      // store's clean/port-prone state, so navigations can skip it if clean.
      even_strip_cookie_ports(ds.httpCookieStore, fixer, nil);
    }
    id current = wv.navigationDelegate;
    if (![current isKindOfClass:[EvenCookiePortNavProxy class]]) {
      EvenCookiePortNavProxy *proxy = [EvenCookiePortNavProxy new];
      proxy.inner = current;
      wv.navigationDelegate = proxy;
      objc_setAssociatedObject(wv, &kEvenNavProxyKey, proxy, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
  };
  if ([NSThread isMainThread]) {
    work();
  } else {
    dispatch_async(dispatch_get_main_queue(), work);
  }
}
