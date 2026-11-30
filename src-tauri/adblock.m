// Native ad blocker: compile EasyList/EasyPrivacy (converted to WKContentRuleList
// JSON by adblock.rs) and attach the compiled lists to each browser tab's
// WKWebView. WebKit blocks the matching network requests itself, before they go
// out — the same content-blocker mechanism Safari ad blockers use.
//
// Compilation is async + cached on disk by WebKit (keyed by identifier), so the
// first launch compiles each chunk once and later launches just look it up. We
// keep the compiled lists + the set of live webviews so either can arrive first.
//
// Shields (see shields.rs) also hook in here: on every main-frame navigation
// the nav-delegate proxy in cookie_ports.m calls even_shields_main_frame, which
// asks Rust what to do for the target URL: load a cleaned URL instead (tracking
// params stripped / redirector debounced), install the per-host scriptlet
// script, or switch the rule lists off for a site the user turned Shields off on.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

static NSMutableArray<WKContentRuleList *> *g_lists;   // compiled chunks
static NSHashTable<WKWebView *> *g_webviews;           // live tabs (weak refs)
static BOOL g_enabled = YES;
static NSUInteger g_compile_gen;                       // newest compile pass

// Per-webview Shields state (associated objects; addresses are the keys).
static char kEvenShieldsOffKey;      // NSNumber: Shields off for the loaded site
static char kEvenShieldsScriptKey;   // NSString: our installed user script
static char kEvenShieldsRewriteKey;  // NSString: URL we just rewrote to

// Exported from shields.rs.
extern char *even_shields_decide(const char *url, const char *initiator, int can_rewrite);
extern void even_shields_free(char *p);

static void ensure_globals(void) {
  if (!g_lists) g_lists = [NSMutableArray array];
  if (!g_webviews) g_webviews = [NSHashTable weakObjectsHashTable];
}

// Re-sync one webview's rule lists with the current compiled set + enabled flag.
// Idempotent (remove-all then add) so it's safe to call as chunks trickle in.
static void apply_to_webview(WKWebView *wv) {
  if (!wv) return;
  WKUserContentController *ucc = wv.configuration.userContentController;
  [ucc removeAllContentRuleLists];
  BOOL siteOff = [objc_getAssociatedObject(wv, &kEvenShieldsOffKey) boolValue];
  if (g_enabled && !siteOff) {
    for (WKContentRuleList *l in g_lists) [ucc addContentRuleList:l];
  }
}

static void apply_to_all(void) {
  for (WKWebView *wv in g_webviews) apply_to_webview(wv);
}

// Compile (or look up cached) each chunk identifier from <dir>/<id>.json and
// attach to all webviews. Safe to call repeatedly. The new set replaces the old
// one only once every chunk is ready, so a recompile (list update, per-site
// toggle) never leaves tabs unprotected; on first launch, with nothing attached
// yet, chunks attach as each finishes. Compiled lists no longer in the manifest
// are then removed from WebKit's store.
void even_adblock_compile(const char *dir_c, const char *const *ids_c, int n) {
  if (!dir_c || !ids_c || n <= 0) return;
  NSString *dir = [NSString stringWithUTF8String:dir_c];
  NSMutableArray<NSString *> *ids = [NSMutableArray array];
  for (int i = 0; i < n; i++) {
    if (ids_c[i]) [ids addObject:[NSString stringWithUTF8String:ids_c[i]]];
  }
  dispatch_async(dispatch_get_main_queue(), ^{
    ensure_globals();
    NSUInteger gen = ++g_compile_gen;
    BOOL trickle = g_lists.count == 0;
    NSMutableArray<WKContentRuleList *> *fresh = [NSMutableArray array];
    __block NSUInteger remaining = ids.count;
    WKContentRuleListStore *store = [WKContentRuleListStore defaultStore];
    void (^finish)(void) = ^{
      if (gen != g_compile_gen) return; // superseded by a newer pass
      [g_lists setArray:fresh];
      apply_to_all();
      [store getAvailableContentRuleListIdentifiers:^(NSArray<NSString *> *all) {
        for (NSString *old in all) {
          if ([old hasPrefix:@"even-adblock-"] && ![ids containsObject:old]) {
            [store removeContentRuleListForIdentifier:old completionHandler:^(NSError *e) { (void)e; }];
          }
        }
      }];
    };
    for (NSString *ident in ids) {
      void (^onCompiled)(WKContentRuleList *, NSError *) = ^(WKContentRuleList *list, NSError *err) {
        dispatch_async(dispatch_get_main_queue(), ^{
          if (list) {
            [fresh addObject:list];
            if (trickle && gen == g_compile_gen) {
              [g_lists addObject:list];
              apply_to_all();
            }
          } else if (err) {
            NSLog(@"[even] adblock chunk %@ failed to compile: %@", ident, err.localizedDescription);
          }
          if (--remaining == 0) finish();
        });
      };
      [store lookUpContentRuleListForIdentifier:ident
                             completionHandler:^(WKContentRuleList *cached, NSError *lerr) {
        (void)lerr;
        if (cached) {
          onCompiled(cached, nil);
          return;
        }
        NSString *path = [NSString stringWithFormat:@"%@/%@.json", dir, ident];
        NSString *json = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:nil];
        if (!json) {
          onCompiled(nil, nil);
          return;
        }
        [store compileContentRuleListForIdentifier:ident
                            encodedContentRuleList:json
                                 completionHandler:onCompiled];
      }];
    }
  });
}

// Register a tab's WKWebView and apply the current rule lists to it.
void even_adblock_attach(void *wv_ptr) {
  if (!wv_ptr) return;
  WKWebView *wv = (__bridge WKWebView *)wv_ptr;
  dispatch_async(dispatch_get_main_queue(), ^{
    ensure_globals();
    [g_webviews addObject:wv];
    apply_to_webview(wv);
  });
}

void even_adblock_set_enabled(int enabled) {
  dispatch_async(dispatch_get_main_queue(), ^{
    ensure_globals();
    g_enabled = enabled ? YES : NO;
    apply_to_all();
  });
}

// --- Shields: per-navigation hook ---

// Replace this webview's Shields user script (document start, all frames).
// WKUserContentController can only remove ALL user scripts, so keep everyone
// else's (wry/Tauri init scripts) and re-add them unchanged.
static void set_shields_script(WKWebView *wv, NSString *src) {
  NSString *cur = objc_getAssociatedObject(wv, &kEvenShieldsScriptKey);
  if ([(cur ?: @"") isEqualToString:src]) return;
  WKUserContentController *ucc = wv.configuration.userContentController;
  NSMutableArray<WKUserScript *> *keep = [NSMutableArray array];
  for (WKUserScript *s in ucc.userScripts) {
    if (![s.source hasPrefix:@"/*even-shields*/"]) [keep addObject:s];
  }
  [ucc removeAllUserScripts];
  for (WKUserScript *s in keep) [ucc addUserScript:s];
  if (src.length) {
    [ucc addUserScript:[[WKUserScript alloc] initWithSource:src
                                              injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                           forMainFrameOnly:NO]];
  }
  objc_setAssociatedObject(wv, &kEvenShieldsScriptKey, src, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

static void set_site_off(WKWebView *wv, BOOL off) {
  if ([objc_getAssociatedObject(wv, &kEvenShieldsOffKey) boolValue] == off) return;
  objc_setAssociatedObject(wv, &kEvenShieldsOffKey, @(off), OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  ensure_globals();
  apply_to_webview(wv);
}

// Called (main thread) by the nav-delegate proxy for every MAIN-FRAME
// navigation decision, before it is forwarded to wry. Returns YES when the
// navigation was replaced by a cleaned URL: the caller must cancel it (the
// clean URL is loaded right after). A rewrite happens at most once per URL:
// the rewritten load is recognized and allowed through, and Rust's cleaning
// is idempotent, so a navigation can never loop.
BOOL even_shields_main_frame(WKWebView *wv, WKNavigationAction *action) {
  if (!wv || !action) return NO;
  NSURL *url = action.request.URL;
  NSString *scheme = url.scheme.lowercaseString;
  if (![scheme isEqualToString:@"http"] && ![scheme isEqualToString:@"https"]) {
    set_shields_script(wv, @"");
    set_site_off(wv, NO);
    return NO;
  }
  NSString *target = url.absoluteString;
  NSString *last = objc_getAssociatedObject(wv, &kEvenShieldsRewriteKey);
  BOOL ours = last && [last isEqualToString:target];
  if (last) objc_setAssociatedObject(wv, &kEvenShieldsRewriteKey, nil, OBJC_ASSOCIATION_COPY_NONATOMIC);
  // Only plain GET navigations the user can redo are rewritten: never a form
  // POST, a reload, or a back/forward step.
  BOOL canRewrite = !ours && [action.request.HTTPMethod isEqualToString:@"GET"] &&
                    !action.request.HTTPBody && !action.request.HTTPBodyStream &&
                    action.navigationType != WKNavigationTypeBackForward &&
                    action.navigationType != WKNavigationTypeReload;
  NSString *initiator = wv.URL.absoluteString;
  char *out = even_shields_decide(target.UTF8String, initiator.UTF8String, canRewrite ? 1 : 0);
  if (!out) return NO;
  NSData *data = [NSData dataWithBytes:out length:strlen(out)];
  even_shields_free(out);
  NSDictionary *d = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
  if (![d isKindOfClass:[NSDictionary class]]) return NO;
  NSString *redirect = d[@"redirect"];
  if ([redirect isKindOfClass:[NSString class]] && redirect.length) {
    NSURL *clean = [NSURL URLWithString:redirect];
    if (clean) {
      objc_setAssociatedObject(wv, &kEvenShieldsRewriteKey, clean.absoluteString,
                               OBJC_ASSOCIATION_COPY_NONATOMIC);
      dispatch_async(dispatch_get_main_queue(), ^{
        [wv loadRequest:[NSURLRequest requestWithURL:clean]];
      });
      return YES;
    }
  }
  set_site_off(wv, [d[@"off"] boolValue]);
  NSString *script = d[@"script"];
  set_shields_script(wv, [script isKindOfClass:[NSString class]] ? script : @"");
  return NO;
}
