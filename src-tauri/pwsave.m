// Save passwords: the native half (see src/pwsave.rs).
//
// The page-world script in nbrowser.rs INIT_SCRIPT posts a submitted login
// ({op, username, password}) to the "evenPwSave" handler installed here, once
// per tab, with the tab's label baked in. The ORIGIN comes from WebKit's
// WKFrameInfo, never from the page, and only the main frame is accepted. Rust
// holds the login and asks the user whether to save it; the password never
// reaches Even's own UI.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// Rust (src/pwsave.rs).
extern void even_pwsave_capture(const char *label, const char *json, const char *origin);

@interface EvenPwSaveHandler : NSObject <WKScriptMessageHandler>
@property(nonatomic, copy) NSString *label;
@end

@implementation EvenPwSaveHandler
- (void)userContentController:(WKUserContentController *)ucc didReceiveScriptMessage:(WKScriptMessage *)message {
  (void)ucc;
  if (![message.body isKindOfClass:[NSString class]]) return;
  WKFrameInfo *frame = message.frameInfo;
  if (!frame.isMainFrame) return;
  WKSecurityOrigin *o = frame.securityOrigin;
  NSString *origin = o.port ? [NSString stringWithFormat:@"%@://%@:%ld", o.protocol, o.host, (long)o.port]
                            : [NSString stringWithFormat:@"%@://%@", o.protocol, o.host];
  even_pwsave_capture([self.label UTF8String], [(NSString *)message.body UTF8String], [origin UTF8String]);
}
@end

static char kEvenPwSaveInstalled;

void even_pwsave_install(void *wv, const char *label) {
  if (!wv || !label) return;
  WKWebView *webView = (__bridge WKWebView *)wv;
  WKUserContentController *ucc = webView.configuration.userContentController;
  if (!ucc || objc_getAssociatedObject(ucc, &kEvenPwSaveInstalled)) return;
  @try {
    EvenPwSaveHandler *h = [EvenPwSaveHandler new];
    h.label = [NSString stringWithUTF8String:label];
    [ucc addScriptMessageHandler:h contentWorld:[WKContentWorld pageWorld] name:@"evenPwSave"];
    objc_setAssociatedObject(ucc, &kEvenPwSaveInstalled, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } @catch (NSException *e) {
    NSLog(@"[even] pwsave: could not install the handler: %@", e);
  }
}
