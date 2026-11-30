// Inject cookies into a workspace's isolated data store (the one a webview
// opens via data_store_identifier). Decryption happens in Rust; this just turns
// the decrypted cookies into NSHTTPCookies and writes them to the store's
// WKHTTPCookieStore. Must run on the main thread (WKWebsiteDataStore is main-
// thread only), so it dispatches there and blocks the (non-main) caller until
// every setCookie completes.

#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>

// store_id: 16 bytes (the workspace's data_store_identifier UUID).
// json_utf8: a JSON array of {name,value,domain,path,secure,httpOnly,expires}.
// Returns the number of cookies written.
int even_inject_cookies(const unsigned char *store_id, const char *json_utf8) {
  @autoreleasepool {
    if (store_id == NULL || json_utf8 == NULL) return 0;
    NSData *jdata = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSArray *arr = [NSJSONSerialization JSONObjectWithData:jdata options:0 error:nil];
    if (![arr isKindOfClass:[NSArray class]] || arr.count == 0) return 0;

    NSUUID *uuid = [[NSUUID alloc] initWithUUIDBytes:store_id];
    __block int count = 0;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);

    void (^work)(void) = ^{
      WKWebsiteDataStore *ds;
      if (@available(macOS 14.0, *)) {
        ds = [WKWebsiteDataStore dataStoreForIdentifier:uuid];
      } else {
        ds = [WKWebsiteDataStore defaultDataStore];
      }
      WKHTTPCookieStore *store = ds.httpCookieStore;

      dispatch_group_t grp = dispatch_group_create();
      for (NSDictionary *c in arr) {
        if (![c isKindOfClass:[NSDictionary class]]) continue;
        NSMutableDictionary *props = [NSMutableDictionary dictionary];
        props[NSHTTPCookieName] = c[@"name"] ?: @"";
        props[NSHTTPCookieValue] = c[@"value"] ?: @"";
        props[NSHTTPCookieDomain] = c[@"domain"] ?: @"";
        props[NSHTTPCookiePath] = (c[@"path"] && [c[@"path"] length]) ? c[@"path"] : @"/";
        if ([c[@"secure"] boolValue]) props[NSHTTPCookieSecure] = @"TRUE";
        if ([c[@"httpOnly"] boolValue]) props[@"HTTPOnly"] = @"YES";
        NSNumber *exp = c[@"expires"];
        if (exp && [exp doubleValue] > 0) {
          props[NSHTTPCookieExpires] = [NSDate dateWithTimeIntervalSince1970:[exp doubleValue]];
        }
        NSHTTPCookie *cookie = [NSHTTPCookie cookieWithProperties:props];
        if (!cookie) continue;
        count++; // count at queue time: sync commands run on the main thread, so
                 // the completion handlers fire only after this function returns.
        dispatch_group_enter(grp);
        [store setCookie:cookie
            completionHandler:^{
              dispatch_group_leave(grp);
            }];
      }
      dispatch_group_notify(grp, dispatch_get_main_queue(), ^{
        dispatch_semaphore_signal(done);
      });
    };

    if ([NSThread isMainThread]) {
      // Shouldn't happen (commands run off-main); run inline but we can't block.
      work();
    } else {
      dispatch_async(dispatch_get_main_queue(), work);
      dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC));
    }
    return count;
  }
}
