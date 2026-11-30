// Native macOS file panels for browser downloads: a Save panel for "ask where to
// save", and a folder picker (NSOpenPanel) for choosing the default download
// folder. Native rather than the tauri dialog plugin, whose blocking call would
// deadlock on the threads these are called from.
//
// Callers MUST be off the main thread. These run modally, and a modal loop pumps
// the main run loop. Run one inside WKWebView's download delegate (wry's
// `download_policy`, which is on the main thread and holds a RefCell borrow on its
// handler) and the next download's callback re-enters that borrow and aborts the
// app. download.rs therefore always calls these from a worker thread; the
// isMainThread branch below is a deadlock guard, not a supported path.
//
// Each function returns a malloc'd UTF-8 path the caller must free with
// `even_free_cstr`, or NULL when the user cancels.

#import <Cocoa/Cocoa.h>

static char *dup_path(NSURL *url) {
  if (!url) return NULL;
  NSString *p = [url path];
  if (!p) return NULL;
  const char *c = [p UTF8String];
  return c ? strdup(c) : NULL;
}

// NSSavePanel / NSOpenPanel must run on the main thread. Callers are on a worker
// thread (a Tauri command, or download.rs's panel threads), so hop to main and
// block until the panel closes; the inline branch only keeps an accidental
// main-thread caller from dispatch_sync-deadlocking on itself.
static char *run_on_main(char *(^work)(void)) {
  if ([NSThread isMainThread]) return work();
  __block char *result = NULL;
  dispatch_sync(dispatch_get_main_queue(), ^{
    result = work();
  });
  return result;
}

// Save panel pre-filled with `suggested` filename, opening at `dir`. Returns the
// chosen absolute path, or NULL if the user cancelled (→ abort the download).
char *even_save_panel(const char *suggested, const char *dir) {
  return run_on_main(^char *(void) {
    @autoreleasepool {
      NSSavePanel *panel = [NSSavePanel savePanel];
      [panel setCanCreateDirectories:YES];
      if (suggested && *suggested)
        [panel setNameFieldStringValue:[NSString stringWithUTF8String:suggested]];
      if (dir && *dir)
        [panel setDirectoryURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:dir]
                                          isDirectory:YES]];
      if ([panel runModal] != NSModalResponseOK) return NULL;
      return dup_path([panel URL]);
    }
  });
}

// Folder picker opening at `dir`. Returns the chosen folder, or NULL on cancel.
char *even_choose_folder(const char *dir) {
  return run_on_main(^char *(void) {
    @autoreleasepool {
      NSOpenPanel *panel = [NSOpenPanel openPanel];
      [panel setCanChooseFiles:NO];
      [panel setCanChooseDirectories:YES];
      [panel setAllowsMultipleSelection:NO];
      [panel setCanCreateDirectories:YES];
      if (dir && *dir)
        [panel setDirectoryURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:dir]
                                          isDirectory:YES]];
      if ([panel runModal] != NSModalResponseOK) return NULL;
      NSArray<NSURL *> *urls = [panel URLs];
      if ([urls count] == 0) return NULL;
      return dup_path([urls objectAtIndex:0]);
    }
  });
}

void even_free_cstr(char *p) {
  if (p) free(p);
}
