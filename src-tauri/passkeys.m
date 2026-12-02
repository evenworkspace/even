// Even Passkeys: the native half (see src/passkeys.rs for the design).
//
// WebKit only runs WebAuthn in an embedded WKWebView for an app holding
// Apple's restricted web-browser public-key-credential entitlement, so Even
// answers navigator.credentials itself. The page-world shim (PASSKEY_SHIM in
// nbrowser.rs) posts each ceremony to the "evenPasskey" script message
// handler installed here. The ORIGIN comes from WebKit's WKFrameInfo, never
// from the page, and is passed to Rust, which validates the relying party,
// does the crypto and calls back even_passkey_reply.
//
// Also here: the Touch ID (or password / Apple Watch) check and the account
// picker, both called from Rust's ceremony thread (never the main thread).

#import <AppKit/AppKit.h>
#import <LocalAuthentication/LocalAuthentication.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// Rust (src/passkeys.rs).
extern void even_passkey_request(const char *json, const char *origin, int main_frame, void *ctx);

@interface EvenPasskeyHandler : NSObject <WKScriptMessageHandlerWithReply>
@end

@implementation EvenPasskeyHandler
- (void)userContentController:(WKUserContentController *)ucc
      didReceiveScriptMessage:(WKScriptMessage *)message
                 replyHandler:(void (^)(id _Nullable, NSString *_Nullable))replyHandler {
  (void)ucc;
  if (![message.body isKindOfClass:[NSString class]]) {
    replyHandler(nil, @"NotAllowedError: bad request");
    return;
  }
  WKFrameInfo *frame = message.frameInfo;
  WKSecurityOrigin *o = frame.securityOrigin;
  NSString *origin = o.port ? [NSString stringWithFormat:@"%@://%@:%ld", o.protocol, o.host, (long)o.port]
                            : [NSString stringWithFormat:@"%@://%@", o.protocol, o.host];
  void *ctx = (void *)CFBridgingRetain([replyHandler copy]);
  even_passkey_request([(NSString *)message.body UTF8String], [origin UTF8String], frame.isMainFrame ? 1 : 0, ctx);
}
@end

static char kEvenPasskeyInstalled;

void even_passkeys_install(void *wv) {
  if (!wv) return;
  WKWebView *webView = (__bridge WKWebView *)wv;
  WKUserContentController *ucc = webView.configuration.userContentController;
  if (!ucc || objc_getAssociatedObject(ucc, &kEvenPasskeyInstalled)) return;
  @try {
    [ucc addScriptMessageHandlerWithReply:[EvenPasskeyHandler new]
                             contentWorld:[WKContentWorld pageWorld]
                                     name:@"evenPasskey"];
    objc_setAssociatedObject(ucc, &kEvenPasskeyInstalled, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } @catch (NSException *e) {
    NSLog(@"[even] passkeys: could not install the handler: %@", e);
  }
}

// Called by Rust exactly once per request. ok = JSON result, or err =
// "ErrorName: message" (the shim turns it into a DOMException).
void even_passkey_reply(void *ctx, const char *ok, const char *err) {
  if (!ctx) return;
  NSString *okS = ok ? [NSString stringWithUTF8String:ok] : nil;
  NSString *errS = err ? [NSString stringWithUTF8String:err] : nil;
  if (!okS && !errS) errS = @"NotAllowedError: no result";
  dispatch_async(dispatch_get_main_queue(), ^{
    void (^h)(id _Nullable, NSString *_Nullable) = CFBridgingRelease(ctx);
    h(okS, okS ? nil : errS);
  });
}

// Touch ID, Apple Watch or the login password. 1 = verified, 0 = cancelled or
// failed, -1 = no way to verify on this Mac. Blocks; never call on main.
int even_passkey_verify(const char *reason) {
  LAContext *ctx = [LAContext new];
  NSError *e = nil;
  if (![ctx canEvaluatePolicy:LAPolicyDeviceOwnerAuthentication error:&e]) return -1;
  __block int result = 0;
  dispatch_semaphore_t done = dispatch_semaphore_create(0);
  dispatch_async(dispatch_get_main_queue(), ^{
    [NSApp activateIgnoringOtherApps:YES];
  });
  [ctx evaluatePolicy:LAPolicyDeviceOwnerAuthentication
      localizedReason:[NSString stringWithUTF8String:reason]
                reply:^(BOOL success, NSError *error) {
                  (void)error;
                  result = success ? 1 : 0;
                  dispatch_semaphore_signal(done);
                }];
  dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
  return result;
}

// Choose one of several accounts. items = newline-separated, unique labels.
// Returns the chosen index, or -1 when cancelled. Blocks; never call on main.
int even_passkey_pick(const char *title, const char *items) {
  NSString *t = [NSString stringWithUTF8String:title];
  NSArray<NSString *> *list = [[NSString stringWithUTF8String:items] componentsSeparatedByString:@"\n"];
  __block int result = -1;
  dispatch_sync(dispatch_get_main_queue(), ^{
    NSAlert *a = [NSAlert new];
    a.messageText = t;
    a.informativeText = @"Choose the account to sign in with.";
    [a addButtonWithTitle:@"Continue"];
    [a addButtonWithTitle:@"Cancel"];
    NSPopUpButton *p = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(0, 0, 320, 26) pullsDown:NO];
    [p addItemsWithTitles:list];
    a.accessoryView = p;
    [NSApp activateIgnoringOtherApps:YES];
    if ([a runModal] == NSAlertFirstButtonReturn) result = (int)p.indexOfSelectedItem;
  });
  return result;
}
