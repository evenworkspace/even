// Assistant Vault: the native half (see src/vault/fill.rs).
//
// - Installs vault_world.js into EVERY frame of a tab, in Even's own isolated
//   content world ("EvenVault"), plus a message handler in that world only.
//   Page scripts live in the page world: they can neither see the handler nor
//   call into the vault script.
// - Keeps a registry of the tab's frames (one entry per document) from the
//   script's "hi"/"bye" messages. Each entry holds WebKit's WKFrameInfo, and
//   its ORIGIN comes from WKFrameInfo.securityOrigin, never from the page.
// - even_vault_call runs a function body in ONE frame (by document id, or the
//   tab's main frame) in the isolated world with callAsyncJavaScript;
//   arguments travel as a dictionary, never spliced into source text.
// - even_vault_popups counts the native pop-up windows this tab opened. They
//   share its configuration, so also this handler; their frames are never
//   mistaken for the tab's own.
// - even_vault_qr decodes a QR code image (TOTP setup) with Core Image.

#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <CoreImage/CoreImage.h>
#import <objc/runtime.h>

// Rust (src/vault/fill.rs): called exactly once per request with a JSON string.
extern void even_vault_reply(void *ctx, const char *json);

static WKContentWorld *EvenVaultWorld(void) {
  static WKContentWorld *w;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    w = [WKContentWorld worldWithName:@"EvenVault"];
  });
  return w;
}

@interface EvenVaultFrame : NSObject
@property(nonatomic, strong) WKFrameInfo *info;
@property(nonatomic, copy) NSString *origin;
@property(nonatomic) BOOL main;
@property(nonatomic) NSTimeInterval seen;
@end
@implementation EvenVaultFrame
@end

@interface EvenVaultHandler : NSObject <WKScriptMessageHandler>
@property(nonatomic, strong) NSMutableDictionary<NSString *, EvenVaultFrame *> *frames;
@property(nonatomic, weak) WKWebView *owner;
@end

static NSString *OriginOf(WKSecurityOrigin *o) {
  if (!o || o.protocol.length == 0 || o.host.length == 0) return @"null";
  return o.port ? [NSString stringWithFormat:@"%@://%@:%ld", o.protocol, o.host, (long)o.port]
                : [NSString stringWithFormat:@"%@://%@", o.protocol, o.host];
}

@implementation EvenVaultHandler
- (void)userContentController:(WKUserContentController *)ucc didReceiveScriptMessage:(WKScriptMessage *)message {
  (void)ucc;
  if (message.world != EvenVaultWorld()) return;
  if (![message.body isKindOfClass:[NSString class]]) return;
  NSData *d = [(NSString *)message.body dataUsingEncoding:NSUTF8StringEncoding];
  NSDictionary *m = d ? [NSJSONSerialization JSONObjectWithData:d options:0 error:nil] : nil;
  if (![m isKindOfClass:[NSDictionary class]]) return;
  NSString *doc = m[@"doc"], *op = m[@"op"];
  if (![doc isKindOfClass:[NSString class]] || doc.length != 24 || ![op isKindOfClass:[NSString class]]) return;
  // A pop-up's frames are kept apart: they are not in this tab.
  if (message.webView != self.owner) return;
  if ([op isEqualToString:@"bye"]) {
    [self.frames removeObjectForKey:doc];
    return;
  }
  // Bound the registry: drop the oldest when a page churns through frames.
  if (self.frames.count >= 200 && !self.frames[doc]) {
    NSString *oldest = nil;
    NSTimeInterval t = DBL_MAX;
    for (NSString *k in self.frames) {
      if (self.frames[k].seen < t) { t = self.frames[k].seen; oldest = k; }
    }
    if (oldest) [self.frames removeObjectForKey:oldest];
  }
  EvenVaultFrame *f = [EvenVaultFrame new];
  f.info = message.frameInfo;
  f.origin = OriginOf(message.frameInfo.securityOrigin);
  f.main = message.frameInfo.isMainFrame;
  f.seen = [NSDate timeIntervalSinceReferenceDate];
  self.frames[doc] = f;
}
@end

static char kEvenVaultHandler;

static EvenVaultHandler *HandlerFor(WKWebView *wv) {
  WKUserContentController *ucc = wv.configuration.userContentController;
  return ucc ? objc_getAssociatedObject(ucc, &kEvenVaultHandler) : nil;
}

void even_vault_install(void *wv, const char *js) {
  if (!wv || !js) return;
  WKWebView *webView = (__bridge WKWebView *)wv;
  WKUserContentController *ucc = webView.configuration.userContentController;
  if (!ucc || objc_getAssociatedObject(ucc, &kEvenVaultHandler)) return;
  @try {
    EvenVaultHandler *h = [EvenVaultHandler new];
    h.frames = [NSMutableDictionary new];
    h.owner = webView;
    [ucc addScriptMessageHandler:h contentWorld:EvenVaultWorld() name:@"evenVault"];
    WKUserScript *s = [[WKUserScript alloc] initWithSource:[NSString stringWithUTF8String:js]
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:NO
                                              inContentWorld:EvenVaultWorld()];
    [ucc addUserScript:s];
    objc_setAssociatedObject(ucc, &kEvenVaultHandler, h, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } @catch (NSException *e) {
    NSLog(@"[even] vault: could not install: %@", e);
  }
}

static void Reply(void *ctx, id obj) {
  NSData *d = [NSJSONSerialization dataWithJSONObject:obj options:0 error:nil];
  NSString *s = d ? [[NSString alloc] initWithData:d encoding:NSUTF8StringEncoding] : @"{\"ok\":false,\"error\":\"encode\"}";
  even_vault_reply(ctx, [s UTF8String]);
}

// Main thread (called from Rust's with_webview).
void even_vault_frames(void *wv, void *ctx) {
  WKWebView *webView = (__bridge WKWebView *)wv;
  EvenVaultHandler *h = webView ? HandlerFor(webView) : nil;
  NSMutableArray *out = [NSMutableArray new];
  for (NSString *doc in h.frames) {
    EvenVaultFrame *f = h.frames[doc];
    [out addObject:@{ @"doc": doc, @"origin": f.origin ?: @"null", @"main": (f.main ? @YES : @NO), @"seen": @(f.seen) }];
  }
  Reply(ctx, @{ @"ok": (h != nil ? @YES : @NO), @"frames": out });
}

// Main thread. How many native pop-up windows opened by this tab still exist.
int even_vault_popups(void *wv) {
  WKWebView *webView = (__bridge WKWebView *)wv;
  if (!webView) return 0;
  WKUserContentController *ucc = webView.configuration.userContentController;
  int n = 0;
  for (NSWindow *w in [NSApp windows]) {
    NSView *v = w.contentView;
    if (v == webView || ![v isKindOfClass:[WKWebView class]]) continue;
    if (((WKWebView *)v).configuration.userContentController == ucc) n++;
  }
  return n;
}

// Main thread. Runs `body` (an async function body) in the frame whose
// document id is `doc` ("" = the main frame, whatever it shows), in the
// isolated world, with `args` (a JSON object) as the argument `a`. Replies
// {ok, value} or {ok:false, error}.
void even_vault_call(void *wv, const char *doc, const char *body, const char *args, void *ctx) {
  WKWebView *webView = (__bridge WKWebView *)wv;
  EvenVaultHandler *h = webView ? HandlerFor(webView) : nil;
  NSString *docS = doc ? [NSString stringWithUTF8String:doc] : @"";
  EvenVaultFrame *f = docS.length ? h.frames[docS] : nil;
  if (!h || (docS.length && !f)) {
    Reply(ctx, @{ @"ok": @NO, @"error": @"frame gone" });
    return;
  }
  NSData *ad = args ? [[NSString stringWithUTF8String:args] dataUsingEncoding:NSUTF8StringEncoding] : nil;
  id a = ad ? [NSJSONSerialization JSONObjectWithData:ad options:0 error:nil] : nil;
  if (!a) a = @{};
  [webView callAsyncJavaScript:[NSString stringWithUTF8String:body]
                     arguments:@{ @"a": a }
                       inFrame:f ? f.info : nil
                inContentWorld:EvenVaultWorld()
             completionHandler:^(id result, NSError *error) {
               if (error) {
                 // A navigated-away frame: forget it so the next scan is clean.
                 if (docS.length) [h.frames removeObjectForKey:docS];
                 Reply(ctx, @{ @"ok": @NO, @"error": @"frame unavailable" });
                 return;
               }
               Reply(ctx, @{ @"ok": @YES, @"value": [result isKindOfClass:[NSString class]] ? result : @"null",
                             @"origin": f ? f.origin : @"" });
             }];
}

// Decode the first QR code in an image. Returns a malloc'd UTF-8 string (free
// with even_vault_free) or NULL.
char *even_vault_qr(const unsigned char *bytes, size_t len) {
  if (!bytes || len == 0) return NULL;
  @autoreleasepool {
    CIImage *img = [CIImage imageWithData:[NSData dataWithBytes:bytes length:len]];
    if (!img) return NULL;
    CIDetector *det = [CIDetector detectorOfType:CIDetectorTypeQRCode
                                         context:nil
                                         options:@{ CIDetectorAccuracy: CIDetectorAccuracyHigh }];
    for (CIFeature *f in [det featuresInImage:img]) {
      if ([f isKindOfClass:[CIQRCodeFeature class]]) {
        NSString *s = ((CIQRCodeFeature *)f).messageString;
        if (s.length) return strdup([s UTF8String]);
      }
    }
  }
  return NULL;
}

void even_vault_free(char *p) {
  if (p) {
    memset(p, 0, strlen(p));
    free(p);
  }
}
