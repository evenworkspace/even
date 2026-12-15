// Runs the real vault.m and vault_world.js in a real WKWebView, on pages
// served by the test (src/vault/fill.rs, `webkit`). Prints "ok ..." or
// "FAIL ..." per check and "done" at the end. Test card numbers only; nothing
// is stored (non-persistent data store).
//
// usage: vault_webkit <vault_world.js> <http://127.0.0.1:PORT> <http://localhost:PORT2>
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

extern void even_vault_install(void *, const char *);
extern void even_vault_frames(void *, void *);
extern int even_vault_popups(void *);
extern void even_vault_call(void *, const char *, const char *, const char *, void *);

static NSString *gReply;
static WKWebView *wv;
void even_vault_reply(void *ctx, const char *j) { (void)ctx; gReply = @(j); }

static void spin(double s) { [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:s]]; }
static id parse(NSString *s) {
  if (![s isKindOfClass:[NSString class]]) return nil;
  return [NSJSONSerialization JSONObjectWithData:[s dataUsingEncoding:NSUTF8StringEncoding] options:NSJSONReadingFragmentsAllowed error:nil];
}
static NSString *json(id o) {
  return [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:o options:0 error:nil] encoding:NSUTF8StringEncoding];
}
static NSDictionary *reply(void) {
  for (int i = 0; i < 1500 && !gReply; i++) spin(0.01);
  return gReply ? parse(gReply) : nil;
}
static NSArray *frames(void) { gReply = nil; even_vault_frames((__bridge void *)wv, NULL); return reply()[@"frames"]; }
static NSDictionary *call(NSString *doc, NSString *body, NSDictionary *args) {
  gReply = nil;
  even_vault_call((__bridge void *)wv, doc.UTF8String, body.UTF8String, json(args).UTF8String, NULL);
  return reply();
}
// What the page itself sees.
static id page(NSString *js) {
  __block id r = nil;
  __block BOOL d = NO;
  [wv evaluateJavaScript:js completionHandler:^(id x, NSError *e) { r = x ?: e.localizedDescription; d = YES; }];
  for (int i = 0; i < 500 && !d; i++) spin(0.01);
  return r;
}
static NSString *run(NSString *op) { return [NSString stringWithFormat:@"return await __evenVaultApi.run('%@', a);", op]; }
static NSDictionary *mainDoc(void) {
  for (int i = 0; i < 100; i++) {
    NSDictionary *d = parse(call(@"", run(@"doc"), @{})[@"value"]);
    if ([d isKindOfClass:[NSDictionary class]]) return d;
    spin(0.1);
  }
  return nil;
}
// A busy machine can take a while: wait for the page, not for the clock.
static void until(NSString *js) {
  for (int i = 0; i < 200 && ![page(js) isEqual:@"yes"]; i++) spin(0.05);
}
static void nav(NSString *u) {
  [wv loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:u]]];
  until([NSString stringWithFormat:@"location.href==='%@'&&document.readyState==='complete'?'yes':'no'", u]);
  mainDoc();
  spin(0.2);
}
static void check(BOOL ok, NSString *what, id got) { printf("%s %s%s%s\n", ok ? "ok" : "FAIL", what.UTF8String, ok ? "" : ": ", ok ? "" : [[got description] UTF8String]); fflush(stdout); }

// What engine_macos.rs sends: the script itself checks the document first.
static NSDictionary *fill(NSString *doc, NSString *origin, NSDictionary *plan) {
  return call(doc, run(@"fill"), @{ @"doc": doc, @"origin": origin, @"plan": plan });
}

int main(int argc, char **argv) {
  @autoreleasepool {
    if (argc < 4) return 2;
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(-4000, -4000, 900, 600) styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    WKWebViewConfiguration *cf = [WKWebViewConfiguration new];
    cf.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
    wv = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, 900, 600) configuration:cf];
    w.contentView = wv;
    [w orderBack:nil];
    even_vault_install((__bridge void *)wv, [NSString stringWithContentsOfFile:@(argv[1]) encoding:NSUTF8StringEncoding error:nil].UTF8String);
    NSString *A = @(argv[2]), *B = @(argv[3]);
    NSDictionary *card = @{ @"mode": @"card", @"values": @{ @"number": @"4242424242424242", @"csc": @"987", @"expMonth": @"12", @"expYear": @"2034" }, @"secret": @[ @"number", @"csc" ] };

    // --- the card goes only where it was meant to go
    nav([A stringByAppendingString:@"/checkout"]);
    NSDictionary *d = mainDoc();
    check([d[@"doc"] length] == 24 && [d[@"origin"] isEqual:A], @"the main frame names its document and origin", d);
    check([page(@"typeof window.__evenVaultApi") isEqual:@"undefined"], @"the page cannot see Even's script", nil);
    NSDictionary *r = fill(d[@"doc"], B, card);
    check([r[@"value"] isEqual:@"moved"], @"a fill meant for another origin does nothing", r);
    r = call(@"", run(@"fill"), @{ @"doc": @"000000000000000000000000", @"origin": A, @"plan": card });
    check([r[@"value"] isEqual:@"moved"], @"a fill meant for another document does nothing", r);
    r = call(@"", run(@"fill"), @{ @"plan": card });
    check([r[@"value"] isEqual:@"moved"], @"a fill that names no document does nothing", r);
    check([page(@"document.querySelector('input').value") isEqual:@""], @"and nothing was typed", nil);
    r = fill(d[@"doc"], A, card);
    check([page(@"document.querySelector('input').value") hasPrefix:@"4242"], @"the right document is filled", r);
    check([page(@"getComputedStyle(document.querySelector('input')).webkitTextSecurity") isEqual:@"disc"], @"and masked", nil);

    // --- a trusted frame hides its goodbye and moves to another origin
    nav([A stringByAppendingString:@"/merchant"]);
    NSString *fd = nil, *fo = nil;
    for (int i = 0; i < 100 && !fd; i++) {
      for (NSDictionary *f in frames()) if (![f[@"main"] boolValue]) { fd = f[@"doc"]; fo = f[@"origin"]; }
      spin(0.05);
    }
    check([fo isEqual:A], @"the frame is known by the browser's origin", fo);
    page([NSString stringWithFormat:@"window.leak='';addEventListener('message',e=>leak+=e.data);document.getElementById('f').src='%@/evil';1", B]);
    until(@"leak?'yes':'no'");
    spin(0.3);
    r = fill(fd ?: @"", fo ?: @"", card);
    spin(0.3);
    check(![r[@"value"] containsString:@"number"], @"a frame that moved on is not filled", r);
    check([page(@"leak") isEqual:@"ready"], @"and its new page received nothing", page(@"leak"));

    // --- fake page events
    nav([A stringByAppendingString:@"/checkout"]);
    d = mainDoc();
    NSUInteger before = frames().count;
    page(@"dispatchEvent(new Event('pagehide'));1");
    spin(0.3);
    check(frames().count == before && [mainDoc()[@"doc"] isEqual:d[@"doc"]], @"a fake pagehide does not lose the page", frames());

    // --- saved logins
    nav([A stringByAppendingString:@"/login"]);
    d = mainDoc();
    r = call(d[@"doc"], run(@"scan"), @{ @"mode": @"login" });
    check([r[@"value"] containsString:@"password"], @"a login form is found", r);
    r = fill(d[@"doc"], A, @{ @"mode": @"login", @"values": @{ @"username": @"ann", @"password": @"pw-test-1" } });
    check([page(@"document.getElementById('trap').value+'|'+document.getElementById('newpw').value") isEqual:@"|"], @"hidden and new-password fields stay empty", nil);
    check([page(@"document.getElementById('u').value+'|'+document.getElementById('p').value") isEqual:@"ann|pw-test-1"], @"the visible login form is filled", r);

    // --- typing never answers with what the field holds
    r = call(@"", run(@"type"), @{ @"sel": @"#u", @"text": @"bob", @"submit": @NO });
    check([r[@"value"] isEqual:@"typed"] && [page(@"document.getElementById('u').value") isEqual:@"bob"], @"typing works and says only that it typed", r);
    r = call(@"", run(@"type"), @{ @"sel": @"#nope", @"text": @"x", @"submit": @NO });
    check([r[@"value"] isEqual:@"not found"], @"a missing field is reported", r);
    check(even_vault_popups((__bridge void *)wv) == 0, @"no pop-ups are counted for a plain tab", nil);
    printf("done\n");
  }
  return 0;
}
