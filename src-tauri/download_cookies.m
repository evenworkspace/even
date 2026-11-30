// Read the cookies that apply to a download URL from a webview's cookie store,
// so a download taken over by Rust (streamed via ureq for real progress/cancel)
// still carries the page's logged-in session. This is the read-side mirror of
// cookies_inject.m: it resolves the same WKWebsiteDataStore (by the workspace's
// data_store_identifier, or the default store) and returns a ready-to-send
// `Cookie:` header value for the URL.
//
// WKWebsiteDataStore / getAllCookies are main-thread + async, so we hop to the
// main queue and block the (non-main) download worker on a semaphore until the
// completion handler fires.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>

// store_id: 16 bytes (the workspace's data_store_identifier UUID), or NULL for
//   the default (shared) store.
// url_utf8: the absolute download URL.
// Returns a malloc'd "name=value; name=value" string (the Cookie header value)
// for cookies whose domain/path/secure match `url`, or NULL if none apply.
// Free with even_free_cstr.
char *even_cookies_for(const unsigned char *store_id, const char *url_utf8) {
  @autoreleasepool {
    if (url_utf8 == NULL) return NULL;
    NSString *urlStr = [NSString stringWithUTF8String:url_utf8];
    NSURL *url = urlStr ? [NSURL URLWithString:urlStr] : nil;
    if (!url || !url.host) return NULL;
    NSString *host = url.host.lowercaseString;
    NSString *path = (url.path.length ? url.path : @"/");
    BOOL isHttps = [url.scheme.lowercaseString isEqualToString:@"https"];

    NSUUID *uuid = (store_id != NULL) ? [[NSUUID alloc] initWithUUIDBytes:store_id] : nil;

    __block NSString *result = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);

    void (^work)(void) = ^{
      WKWebsiteDataStore *ds;
      if (uuid != nil) {
        if (@available(macOS 14.0, *)) {
          ds = [WKWebsiteDataStore dataStoreForIdentifier:uuid];
        } else {
          ds = [WKWebsiteDataStore defaultDataStore];
        }
      } else {
        ds = [WKWebsiteDataStore defaultDataStore];
      }
      [ds.httpCookieStore getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
        NSMutableArray<NSHTTPCookie *> *match = [NSMutableArray array];
        for (NSHTTPCookie *c in cookies) {
          // Domain match: a leading-dot cookie domain matches the host and any
          // subdomain; a bare domain matches itself and its subdomains.
          NSString *d = c.domain.lowercaseString;
          NSString *bare = [d hasPrefix:@"."] ? [d substringFromIndex:1] : d;
          BOOL domOk = [host isEqualToString:bare] ||
                       [host hasSuffix:[@"." stringByAppendingString:bare]];
          if (!domOk) continue;
          // Path prefix match.
          if (c.path.length && ![path hasPrefix:c.path]) continue;
          // Secure cookies only travel over https.
          if (c.secure && !isHttps) continue;
          [match addObject:c];
        }
        if (match.count > 0) {
          NSDictionary *hdrs = [NSHTTPCookie requestHeaderFieldsWithCookies:match];
          result = hdrs[@"Cookie"];
        }
        dispatch_semaphore_signal(done);
      }];
    };

    // Downloads run on a worker thread, so dispatch to main and block here until
    // the async getAllCookies completion signals. (If ever called on main we
    // can't block on our own queue — just best-effort and return nothing.)
    if ([NSThread isMainThread]) {
      work();
      dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.05 * NSEC_PER_SEC)));
    } else {
      dispatch_async(dispatch_get_main_queue(), work);
      dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    }

    if (result == nil || result.length == 0) return NULL;
    const char *c = [result UTF8String];
    return c ? strdup(c) : NULL;
  }
}
