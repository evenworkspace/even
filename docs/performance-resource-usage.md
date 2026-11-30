# Even performance and resource usage

Status: SHIPPED. The hydration lifecycle described here landed on
`perf/tab-lifecycle` and was merged into the release line on 2026-08-02
(lazy hydration, ensure_tab_label, idle discard with a protected hot set,
and timer pausing while the window is not key).
Date: 2026-07-29. Branch at time of writing: `feat/telegram-surface`.
Measured on: Mac15,6, 11 cores, 18 GB RAM, macOS 27.0, Even up 4h45m, 26 tabs across 10 Spaces.

## TL;DR

Even's resource cost is almost entirely **memory held by tab webviews that exist but nobody is looking at**, not CPU burned by background pages. Background tabs are already correctly suspended by WebKit (verified: `document.visibilityState === "hidden"` and zero `requestAnimationFrame` callbacks in 19.8 seconds). The problem is that every tab in every Space is materialized as a live `WKWebView` at launch and then kept alive forever, and WebKit adds roughly two extra retained processes per tab on top of that.

The fix is a **hydration lifecycle for tabs**, mirroring the one Even already ships for apps (`ensure_app_label` in `src-tauri/src/bridge.rs:1525`). Tab identity stays in the model, the webview becomes a cache. Nothing an agent can do today stops working, because the agent path gets the same on-demand materialization the app path already has.

Expected outcome of the full plan: startup process count down from ~86 to ~10, committed memory from ~27 GB to low single-digit GB, idle CPU roughly halved. No feature removed.

## 1. Measured baseline

From the measurement run (`footprint` per process, CPU sampled as cputime deltas over 12 to 20 second windows, so these are interval averages and not lifetime `ps` averages):

| Metric | Value |
|---|---|
| Total processes | 87 |
| Committed (dirty) memory | 27.29 GB |
| Of which swapped or compressed | 24.85 GB |
| Actually resident | ~2.4 GB |
| CPU at idle, no user interaction | 54 to 86% of one core |
| WebKit GPU process | 11 to 15% of a core |
| Even's own UI webview (the React shell) | 8 to 12% of a core |
| Rust main | 7 to 9% of a core |

System state alongside it: 106 MB unused RAM, 7.2 GB in the compressor, 19.4 GB of 20.5 GB swap in use. Confirmed again while writing this report: `vm.swapusage` showed 19.88 GB of 20.48 GB used, ~40 MB of free pages.

Measured marginal cost per tab:

| Test | Result |
|---|---|
| New light tab (example.com) | +1 process, 25 MB footprint, peak 38 MB |
| Same tab navigated to a YouTube video | 597 MB footprint, peak 899 MB, +3.1% of a core |
| GPU process during video | 1,642 MB footprint, 764 MB of it swapped |
| GPU process after video stopped | 1,565 MB, released only ~70 MB |
| Video tab 5 minutes after navigating to `about:blank` | still holding 438 MB |

Process census taken fresh for this report, with 26 tabs open:

```
com.apple.WebKit.WebContent    83 procs   1615.0 MB rss
com.apple.WebKit.Networking     1 proc      26.2 MB rss
com.apple.WebKit.GPU            1 proc     159.2 MB rss   (footprint is ~10x rss)
Even.app/Contents/MacOS/app     1 proc      85.4 MB rss
```

WebContent RSS distribution: min 2.5 MB, median 9.8 MB, p90 23.5 MB, max 340.3 MB. **27 of the 83 are under 8 MB**, which is the signature of a cached or prewarmed process shell holding no page.

Note that RSS badly understates the real cost here. The GPU process reported 177 MB RSS while its actual footprint was 1,570 MB. Any measurement in this area must use `footprint`, not `ps`.

## 2. What I ruled out

Worth stating explicitly, because the obvious theories are wrong and would have sent the work in the wrong direction.

**Background tabs are not rendering.** I installed a `requestAnimationFrame` counter in two background tabs (x.com and a YouTube video page) via `browser_eval` and read it back 19.8 seconds later. Result: `visibilityState` was `"hidden"`, `document.hidden` was `true`, and the rAF callback fired **0 times**. WebKit is correctly suspending rendering for hidden child webviews, so `nbrowser_hide` is doing its job. There is no win available from "pause background tab animations". That work is already done.

**Multiple Spaces are not multiplying the network process.** Ten Spaces with ten separate `WKWebsiteDataStore`s produced exactly one Networking process.

**The adblock rule lists are not the memory driver.** Every WebContent process does map Even's compiled rule lists (that is how the measurement run attributed processes to Even in `lsof`), but a compiled `WKContentRuleList` is file-backed and shared, so it does not show up in the committed/dirty figure that matters here.

## 3. Root causes

### 3.1 Every tab in every Space is materialized at launch (primary cause)

`src/components/BrowserPane.tsx:587`:

```ts
for (const t of list) await createTab(t.id, t.url, ws.storeOf(tabWs(t)));
```

On restore, the pane walks **every persisted tab across every Space** and calls `nbrowser_new` for each one, which creates a real `WKWebView` and immediately navigates it to its saved URL. With 26 tabs that is 26 full page loads at startup, including Gmail, YouTube, X, GitHub and three copies of a localhost dashboard. Every one of those pages then keeps its heap alive for the rest of the session.

The tabs are hidden (`BrowserPane.tsx:521`) and auto-muted (`BrowserPane.tsx:601-605`), which is why this is not audible or visible, but hiding a webview does not release its memory. Nothing in the current code ever unloads a tab. The only teardown path is `nbrowser_close` (`src-tauri/src/nbrowser.rs:643`), which the user triggers by explicitly closing a tab.

This is the single largest lever. It is also the reason the numbers look worse the longer Even is used, since the tab list only grows.

### 3.2 WebKit retains roughly two extra processes per tab

26 tabs produced 83 WebContent processes, a ratio of 3.2 to 1. Three mechanisms stack up:

- **WebProcessCache.** When a page closes, WebKit keeps its process around for reuse. The default lifetime is 30 minutes, and the whole cache is only cleared when the app resigns active for 5 or more minutes ([mjacobson.net](https://mjacobson.net/blog/2024-01-WebKit-cache.html)). Even is a workspace app that stays active all day, so this cache effectively never drains.
- **Back-forward cache (page cache).** Navigating away keeps the previous page suspended along with its WebProcess, up to two pages, with a 30 minute window. This is the direct explanation for the "navigated to `about:blank`, still holding 438 MB five minutes later" result. The memory is not leaked, it is deliberately retained for a back navigation that in this case will never happen.
- **Site isolation.** Cross-origin iframes get their own process ([WebKit docs](https://docs.webkit.org/Deep%20Dive/SiteIsolation.html)). A Gmail or YouTube tab is worth several processes on its own.

The 27 sub-8 MB processes in the census are the first two categories. They are cheap individually but they are 33% of the process count.

### 3.3 The GPU process is a one-way ratchet

Peak 1,772 MB, and it gave back ~70 MB when the video load ended. The GPU process is shared across every WebContent process and holds compositing backing stores for all of them. There is no embedder API to make it release memory on demand.

The realistic lever is indirect: fewer live composited surfaces means a smaller GPU process. Fixing 3.1 should move this substantially, and that hypothesis needs to be measured rather than assumed.

### 3.4 The info poll wakes every tab

`src/components/BrowserPane.tsx:761-768`:

```ts
const iv = window.setInterval(() => {
  if (!visibleRef.current) return;
  tick++;
  for (const t of tabsRef.current) {
    if (t.id !== activeRef.current && tick % 4 !== 0) continue;
    void invoke("nbrowser_info", { label: label(t.id) }).catch(() => {});
  }
}, 1200);
```

This is already thoughtfully written: it does nothing when the browser pane is hidden, and background tabs only poll every 4th tick. But when the pane is open it still evaluates JS in all 26 tabs every 4.8 seconds, and each of those evals wakes a suspended WebContent process, pulls its pages back out of the compressor, and forces WebKit to keep it warm. On a machine already at 97% swap usage, that is expensive out of proportion to its RSS.

It also polls tabs in **every** Space, not just the active one, so 90% of the work updates titles nobody can see.

### 3.5 The React shell has 19 independent timers

Even's own UI webview costs 8 to 12% of a core with nobody touching the app. There are 19 `setInterval` loops in `src/`, several of them unconditional:

| Interval | Location | What it does |
|---|---|---|
| 1,200 ms | `src/components/BrowserPane.tsx:761` | tab info poll (see 3.4) |
| 1,200 ms | `src/components/AppPane.tsx:103` | app info poll |
| 1,500 ms | `src/components/PaneArea.tsx:94` | collapsed-pane status tick |
| 2,500 ms | `src/lib/git.ts:70` | `git status` over IPC, spawns a subprocess |
| 3,000 ms | `src/lib/flightRecorder.ts:16` | flight recorder tick |
| 8,000 ms | `src/components/LeftSidebar.tsx:218` | agent idle-duration re-render |

None of them check whether the window is key, focused, or even visible. The 2.5 second `git status` poll is the notable one, since it is a process spawn on the Rust side and plausibly a good part of the 7 to 9% Rust main figure.

## 4. The invariant that must not break

The whole point of Even's browser is that agents drive it, including tabs the user is not looking at. Any change here has to preserve this contract:

> **An agent can list, read, navigate, click, type into, and screenshot any tab in any Space, at any time, without the user having opened that tab, and without the user noticing.**

Concretely, these must keep working after the change:

- `browser_list_tabs` returns every tab in every Space, whether or not its webview exists.
- `browser_eval` / `browser_click` / `browser_type` / `browser_navigate` with an explicit `tabId` work against a background tab in a non-active Space.
- A tab that an agent is actively working in is never unloaded out from under it.
- Logged-in session state (cookies, the per-Space data store) survives, since that lives in `WKWebsiteDataStore` and not in the webview.
- The user's tab strip looks identical. A dormant tab shows its saved title and favicon, not a blank entry.

The good news is that Even already solved exactly this problem for **apps**. `src-tauri/src/bridge.rs:1521-1534`:

```rust
/// Resolve an app's webview label, CREATING it hidden + offscreen if it doesn't
/// exist yet, so an agent can drive an app without the user opening its column.
fn ensure_app_label(app: &AppHandle, id: &str) -> Result<String, String> {
    let label = format!("app-{id}");
    if app.get_webview(&label).is_some() {
        return Ok(label);
    }
    let url = app_url_from_snapshot(app, id)
        .ok_or_else(|| format!("unknown app '{id}' — list apps with app_list"))?;
    crate::napp::ensure_app_webview(app, id, &url)?;
    Ok(label)
}
```

Apps are lazy and hydrate on agent access. Tabs are eager and never unload. The plan below is mostly "make tabs work the way apps already do".

There is a second precedent in the codebase worth calling out, because it proves the rehydration path is already battle-tested. `src-tauri/src/nbrowser.rs:15-28` documents the WebContent-process death recovery: when macOS reclaims a hidden tab's process under memory pressure, the tab is marked `DEAD` and revived on its next show, raise, or agent eval (`revive_if_dead`, called from `eval_raw` at `bridge.rs:1592`). **The OS is already discarding Even's background tabs under pressure and Even already recovers from it gracefully.** The proposal is to do that deliberately and early, instead of waiting for the system to do it violently at 97% swap.

## 5. Plan

Ordered by payoff per unit of risk. Each item is independently shippable.

### Tier 1: the structural fix

**1.1 Lazy tab hydration on restore.**

Do not call `createTab` for every restored tab. Restore tabs into the model with their saved title, URL, favicon and Space, and materialize a webview only when something needs one:

- the user selects the tab, or
- the tab is the active tab of the active Space at startup, or
- an agent targets it via the bridge, or
- an explicit "preload this Space" action fires.

Change `resolve_tab_label` (`src-tauri/src/bridge.rs:1485-1504`) into `ensure_tab_label`, matching `ensure_app_label`. Today it fails with `"tab '{id}' is not open yet"` when the webview is missing. Instead it should look the tab up in the workspace snapshot, create its webview hidden at offscreen bounds, navigate it to the persisted URL, wait for first commit, and then dispatch. The `TRACKED` / `COMMITTED` machinery at `nbrowser.rs:41-71` already gives us the "has this webview committed a navigation yet" signal that this needs, and `eval_raw` already knows how to refuse cleanly while a webview is not ready.

Expected win: startup goes from 26 page loads to 1. Process count at launch drops from ~86 to roughly 5 to 10. Startup time improves as a side effect.

Feature risk: **low**, provided `ensure_tab_label` lands in the same change. The agent contract is preserved by construction. The user-visible difference is that clicking a tab you have not opened this session shows a load instead of an instant paint, which is exactly how Safari and Chrome session restore already behave.

Verification: with 26 tabs restored, `ps -axo comm | grep WebContent | wc -l` should be under 12 at launch. `browser_eval` against a never-opened tab in a non-active Space must return the right value on the first call, with only added latency.

**1.2 Idle discard for background tabs.**

Unload a tab's webview after it has been hidden and untouched for N minutes (suggest 20 as the default, user-configurable, off for pinned tabs). "Untouched" must include agent access, not just user access.

Keep a small hot set that is exempt: the active tab of every Space, any tab an agent has touched in the last N minutes, any tab currently playing audio, and any tab with a pending download or upload.

Expected win: this is what caps memory growth over a long session. Without it, 1.1 only delays the problem until the user has visited everything once.

Feature risk: **medium**, and this is the one item that needs care. Discarding loses in-page state: scroll position, form input, open modals, WebSocket connections, and any JS state an agent set up. Mitigations:

- Never discard a tab an agent touched recently. The agent's own working tab is safe by definition.
- Persist and restore scroll position on rehydrate.
- Skip discard when the page has a `beforeunload` handler registered, which is the standard signal for "this page has unsaved state".
- Ship it behind a setting, default on, with a clear "sleeping tab" affordance in the tab strip so the behaviour is legible rather than mysterious.

Verification: leave 26 tabs for an hour, confirm committed memory plateaus instead of climbing. Then confirm an agent can still drive a discarded tab and that the round trip reports honestly (either it hydrates and answers, or it returns a retryable error, never a silent wrong answer).

### Tier 2: cheap wins, low risk

**2.1 Bound WebKit's process caches.**

Set `WebProcessCacheCachedProcessLifetimeInSeconds` in Even's own user-defaults domain at launch, before WebKit initializes, so retained-but-unused processes expire in seconds rather than 30 minutes. The documented floor is 1.0, since WebKit rejects overrides below one second. Evaluate `WebKitPreferences.usesPageCache` for the back-forward cache separately, since disabling it makes back navigation slower and that is a real user-facing tradeoff, unlike the process cache.

Expected win: the 27 sub-8 MB processes, plus whatever the suspended back-forward pages are holding (the 438 MB `about:blank` tab suggests this is not small).

Feature risk: **low**, but this is undocumented behaviour reached through user defaults, so it must be measured on a real build and it must not be assumed to work. If the key has no effect for a non-Safari embedder, drop it and move on. Do not ship it blind.

Verification: process census before and after, plus the `about:blank` retention test from the baseline. Redo the "navigate a heavy tab to about:blank, wait 5 minutes, measure" test and confirm the 438 MB is released.

**2.2 Scope the info poll to the active Space.**

In `BrowserPane.tsx:761-768`, skip tabs whose `ws` is not the active workspace. Their titles are not rendered anywhere until the user switches Spaces, at which point a single catch-up sweep covers it. Also skip tabs that are dormant under 1.1, since they have no webview to poll and their title comes from the model.

Expected win: with 10 Spaces this cuts poll wakeups by roughly 90%, and each avoided wakeup is a process that stays swapped out instead of being pulled back into RAM.

Feature risk: **none**. The bridge reads URLs live via eval and does not depend on this poll, as the existing comment at `BrowserPane.tsx:758-759` states.

**2.3 Pause background polling when the window is not key.**

None of the 19 timers check window focus. Gate the non-essential ones (`PaneArea`, `LeftSidebar`, `git`, `flightRecorder`, `AppPane`) behind a shared "is the window key and visible" signal, and resume with an immediate tick on focus so nothing looks stale.

Expected win: takes the idle floor toward zero when Even is in the background, which is most of the day for a workspace app.

Feature risk: **low**. The one thing to be careful about is anything an agent depends on while the user is away. Agent watchdogs and terminal status must keep running, because agents work precisely when the user is not looking. Audit each timer for that before gating it.

**2.4 Make the `git status` poll event-driven or slower.**

`src/lib/git.ts:70` spawns a `git status` subprocess every 2.5 seconds per open folder, forever. Either back it with a filesystem watcher on `.git` and the working tree, or drop it to 10 seconds and refresh immediately on window focus and after any agent tool call that writes files.

Expected win: contributes to the 7 to 9% Rust main idle figure. Cheap to do, easy to measure.

Feature risk: **none** if focus and post-write refreshes are wired up.

### Tier 3: investigate, do not commit yet

**3.1 Shared `WKWebViewConfiguration` per data store.** wry 0.55.1 creates a fresh `WKWebViewConfiguration` for every webview (`wry-0.55.1/src/wkwebview/mod.rs:216-218`) but does accept a caller-supplied one on macOS via `pl_attrs.webview_configuration`. Sharing one configuration per Space could improve process reuse within a Space. Modern WebKit already pools processes per data store, so this may be a no-op. Worth an afternoon of measurement, not a redesign.

**3.2 GPU process behaviour after Tier 1.** Re-run the video load and release test once tab count is down. If the GPU process still ratchets with only a handful of live tabs, escalate. If it tracks live surface count, it was never an independent problem.

**3.3 Per-Space preloading policy.** Once tabs are lazy, decide whether switching to a Space should hydrate all of its tabs or only its active one. Probably only the active one, with the rest hydrating on click, but this is a feel question that should be decided on the built thing rather than on paper.

## 6. What not to do

- **Do not close background tabs to save memory.** Closing destroys tab identity and breaks the agent contract. Discarding (unload the webview, keep the tab) is the correct primitive, and the difference matters.
- **Do not disable the multi-process model or force single-process WebKit.** It is not exposed to embedders, and it would trade memory for stability in the wrong direction.
- **Do not throttle background tab timers in JS.** WebKit already suspends hidden tabs completely, verified above. Adding a throttle would be dead code that looks like a fix.
- **Do not skip the auto-mute on restore** (`BrowserPane.tsx:601-605`). It looks like startup work that could be deferred, but it is what stops a restored YouTube tab from playing audio with nothing on screen. Under lazy hydration it becomes cheaper anyway, since there are no restored webviews to mute.
- **Do not measure with `ps`.** RSS understated the GPU process by 10x. Use `footprint`.

## 7. Measurement harness

Before and after every change, capture:

```bash
# process census by type
ps -axo pid,rss,comm | grep -E "WebKit\.(WebContent|GPU|Networking)|Even.app" \
  | awk '{n[$3]++; m[$3]+=$2} END {for (k in n) printf "%-40s %3d procs %8.1f MB rss\n", k, n[k], m[k]/1024}'

# real memory, not rss
footprint -a | grep -iE "even|webkit"

# system pressure
vm_stat; sysctl vm.swapusage

# cpu as an interval average, not a lifetime average
# (sample cputime twice ~15s apart and take the delta)
```

Test scenarios to re-run each time:

1. Cold start with 26 restored tabs across 10 Spaces. Record process count, committed memory, time to interactive.
2. Idle for 10 minutes with the browser pane open. Record CPU as an interval average.
3. Load a YouTube video in one tab, stop it, navigate that tab to `about:blank`, wait 5 minutes, measure retained footprint. Target: near zero, versus the 438 MB baseline.
4. Agent round trip against a never-opened tab in a non-active Space via `browser_eval`. Must return the correct value. Record added latency.
5. Long-session drift: 26 tabs for one hour. Committed memory must plateau rather than climb.

## 8. Open items

- The leftover test tab from the measurement run, `tab-aec1f3551`, is still sitting at `about:blank` holding 438 MB. It can be closed manually.
- **Even's MCP surface has no browser tab-close tool.** `browser_open_tab` exists with no counterpart, so an agent can open tabs indefinitely but cannot clean up after itself. This is a resource-usage bug in its own right and is worth fixing alongside this work.
- Whether `WebProcessCacheCachedProcessLifetimeInSeconds` has any effect for a non-Safari embedder is unverified. Measure before relying on it.
- The `opencode` (4.8% of a core, 160 MB) and `claude` (336 MB) processes appear as children of Even's terminals but are hosted workloads, not Even's own cost. They were excluded from every total above and should stay excluded, otherwise the numbers will look like they regressed every time an agent runs.

## Sources

- [Disabling WebKit's process caches, Matt Jacobson](https://mjacobson.net/blog/2024-01-WebKit-cache.html)
- [WebKit Site Isolation documentation](https://docs.webkit.org/Deep%20Dive/SiteIsolation.html)
- [WebKit2 multi-process architecture](https://docs.webkit.org/Deep%20Dive/Architecture/WebKit2.html)
