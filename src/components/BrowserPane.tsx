import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Icon, Icons } from "@/components/icons";
import { overlayCovers, useOverlay } from "@/lib/overlay";
import { useFreezeFrame } from "@/lib/freezeFrame";
import { isSplashGone, onSplashGone } from "@/lib/ready";
import { comboOf, onShortcut, useShortcuts, withCombo, IS_MAC } from "@/lib/shortcuts";
import { getMode } from "@/lib/ea";
import { consumePendingOpenUrl, clearPendingOpenUrl } from "@/lib/openInBrowser";
import { cn } from "@/lib/utils";
import { hasActiveDownloads } from "@/lib/downloads";
import { discardCandidates, probeAllowsDiscard, DISCARD_SWEEP_MS, type DiscardProbe } from "@/lib/tabDiscard";
import { HistoryMenu } from "@/components/HistoryMenu";
import { BookmarksMenu } from "@/components/BookmarksMenu";
import { DownloadsMenu } from "@/components/DownloadsMenu";
import { useBookmarks, toggleBookmark, importBookmarks } from "@/lib/bookmarks";
import { recordVisit, importHistory, suggestHistory, type Visit } from "@/lib/history";
import { windowFocused } from "@/lib/windowFocus";
import { isDark, loadMode, onThemeChange } from "@/lib/theme";
import { getActiveTheme, onThemeChange as onEngineThemeChange } from "@/lib/themes/engine";
import { useWorkspaces, DEFAULT_WS_ID, isTorSpace } from "@/lib/workspaces";
import { TOR_PURPLE, TOR_STORE, torNewCircuit, torNewIdentity, torStart, torStatusNow, useTorStatus } from "@/lib/tor";
import { TorBar, TorGlyph, TorWaiting } from "@/components/TorRouting";
import { useSplitBrowser, setFocusedBrowser, isFocusedBrowser, maximizedBrowser, useMaximizedBrowser } from "@/lib/browserSplit";
import { ImportChromeDialog } from "@/components/ImportChromeDialog";
import { GuidedFillBar } from "@/components/GuidedFillBar";
import { AdblockShield } from "@/components/AdblockShield";
import { plainError } from "@/lib/plainError";

// Native in-app browser. Each tab is a real WKWebView embedded as a child of the
// main window (Tauri's unstable multi-webview API). The OS renders it directly,
// so it is light and feels native. Here we own the tab strip / groups / toolbar
// (DOM) and position the active webview over a placeholder in the content area.

// `ws` = the workspace (Space) this tab belongs to; absent → the Default
// workspace (so tabs saved before workspaces existed migrate cleanly).
type Tab = { id: string; title: string; url: string; muted?: boolean; ws?: string; loading?: boolean };
const tabWs = (t: { ws?: string }) => t.ws ?? DEFAULT_WS_ID;

type Group = { id: string; name: string; color: string; tabIds: string[]; collapsed: boolean; ws?: string };

const GROUP_COLORS = ["#5b9bd5", "#e06c75", "#e5c07b", "#98c379", "#c678dd", "#56b6c2", "#d19a66", "#7f848e"];
// Web pages use a larger base font (~16px) than the app UI, so scale the page
// zoom down by this factor for visual harmony. <1 = denser/smaller. Tune to taste.
const CONTENT_SCALE = 0.8;
// Idle discard: a hidden tab untouched for DISCARD_AFTER_MS is unloaded (see
// lib/tabDiscard). The sweep runs on a slower cadence so probes rarely wake
// suspended processes.
const discardEnabled = () => localStorage.getItem("even.browser.discardTabs") !== "off";
const GROUPS_KEY = "termem.browser.groups.v1";
const TABS_KEY = "termem.browser.tabs.v1";

function loadTabs(key: string): { tabs: Tab[]; activeId: string } {
  try {
    const o = JSON.parse(localStorage.getItem(key) || "{}");
    const tabs: Tab[] = Array.isArray(o.tabs)
      ? o.tabs.map((t: { id: string; url?: string; muted?: boolean; ws?: string; title?: string }) => ({
          id: t.id,
          url: t.url || "about:blank",
          title: t.title || "",
          muted: !!t.muted,
          ws: t.ws,
        }))
      : [];
    return { tabs, activeId: o.activeId || (tabs[0]?.id ?? "") };
  } catch {
    return { tabs: [], activeId: "" };
  }
}

function tabTitle(t: Tab): string {
  if (t.title) return t.title;
  try {
    const h = new URL(t.url).hostname.replace(/^www\./, "");
    if (h) return h;
  } catch {
    /* not a url */
  }
  return "New tab";
}
function loadGroups(key: string): Group[] {
  try {
    return JSON.parse(localStorage.getItem(key) || "[]") as Group[];
  } catch {
    return [];
  }
}
// Favicon sources for a tab, most-likely-to-resolve first. Google's favicon
// service covers the vast majority (it follows the site's <link rel=icon>), but
// it can be blocked (adblock / offline), so we fall back to the site's own
// /favicon.ico before giving up to the globe glyph.
function faviconSources(t: Tab): string[] {
  try {
    const h = new URL(t.url).hostname;
    if (h)
      return [
        `https://www.google.com/s2/favicons?domain=${h}&sz=32`,
        `https://${h}/favicon.ico`,
      ];
  } catch {
    /* not a url */
  }
  return [];
}
function Favicon({ t }: { t: Tab }) {
  // Memoize per URL so the source list keeps a stable identity across
  // re-renders; the effect then resets to the first source only when the tab
  // actually navigates. This is what lets a favicon appear after navigation
  // instead of sticking to the globe once any single source failed.
  const sources = useMemo(() => faviconSources(t), [t.url]);
  const [i, setI] = useState(0);
  const [resolved, setResolved] = useState<string | null>(null);
  useEffect(() => {
    setI(0);
    setResolved(null);
  }, [sources]);
  // Both direct sources failed (Google's service blocked, no root /favicon.ico):
  // ask the backend resolver, which fetches the page and follows its
  // <link rel=icon> — no CORS from Rust, cached per host. Sites that declare
  // their only icon at a non-root path get a favicon this way.
  const exhausted = sources.length > 0 && i >= sources.length;
  useEffect(() => {
    if (!exhausted) return;
    let live = true;
    invoke<string | null>("favicon", { url: t.url })
      .then((d) => {
        if (live && d) setResolved(d);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [exhausted, t.url]);
  // Walk the direct sources; at the end sit on the backend-resolved icon. If
  // even that image errors, i moves past it and we land on the globe.
  const src = i < sources.length ? sources[i] : i === sources.length ? resolved ?? undefined : undefined;
  if (src)
    return (
      <img
        key={src}
        src={src}
        alt=""
        className="h-3.5 w-3.5 shrink-0 rounded-sm"
        onError={() => setI((n) => n + 1)}
      />
    );
  return <Icon icon={Icons.globe} size={11} className="shrink-0 opacity-70" />;
}

// A single browser tab. Module-scope so it keeps a stable component identity
// across BrowserPane re-renders: defining it inline made React remount every tab
// on each render, which reloaded favicons and blinked the close icon (the
// flicker on long, ellipsized titles).
function TabPill({
  t,
  color,
  tor,
  active,
  dormant,
  onSelect,
  onContextMenu,
  onClose,
  onUnmute,
}: {
  t: Tab;
  color?: string;
  // A Tor tab: onion mark instead of a favicon (fetching one would hit the
  // site outside Tor) and a Tor-purple underline.
  tor?: boolean;
  active: boolean;
  dormant?: boolean;
  onSelect: () => void;
  onContextMenu: (e: ReactMouseEvent) => void;
  onClose: () => void;
  onUnmute: () => void;
}) {
  return (
    <div
      data-tab-id={t.id}
      onMouseDown={(e) => {
        if (e.button === 0) onSelect();
      }}
      onContextMenu={onContextMenu}
      title={t.url || tabTitle(t)}
      className={cn(
        "group/tab flex h-7 w-36 shrink-0 items-center gap-1.5 rounded-t px-2 text-[11px] transition-colors",
        active ? "bg-background text-foreground" : "text-muted-foreground hover:bg-background/40",
        dormant && "opacity-60"
      )}
      style={color || tor ? { boxShadow: `inset 0 -2px 0 ${color ?? TOR_PURPLE}` } : undefined}
    >
      {tor ? (
        <span style={{ color: TOR_PURPLE }}>
          <TorGlyph size={12} />
        </span>
      ) : (
        <Favicon t={t} />
      )}
      <span className="min-w-0 flex-1 truncate">{tabTitle(t)}</span>
      {t.muted && (
        <button
          onMouseDown={(e) => {
            e.stopPropagation();
            onUnmute();
          }}
          title="Unmute tab"
          className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.mute} size={11} />
        </button>
      )}
      <button
        onMouseDown={(e) => {
          e.stopPropagation();
          onClose();
        }}
        title="Close tab"
        className="shrink-0 rounded p-0.5 opacity-0 hover:bg-accent group-hover/tab:opacity-100"
      >
        <Icon icon={Icons.close} size={10} />
      </button>
    </div>
  );
}
// `tor`: a Tor tab. A bare .onion address gets http:// (onion services are
// already end-to-end encrypted and many serve no TLS), and searches go to
// DuckDuckGo, which doesn't wall Tor exits behind captchas.
function normalizeUrl(raw: string, tor = false): string {
  let u = raw.trim();
  if (!u) return "";
  if (!/^https?:\/\//i.test(u)) {
    if (tor && /^[\w-]+(\.[\w-]+)*\.onion(\/.*)?$/i.test(u)) u = "http://" + u;
    else if (/^[\w-]+(\.[\w-]+)+(\/.*)?$/.test(u)) u = "https://" + u;
    else if (tor) u = "https://duckduckgo.com/?q=" + encodeURIComponent(u);
    else u = "https://www.google.com/search?q=" + encodeURIComponent(u);
  }
  return u;
}
function hostOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

// The new-tab dashboard is a real served page (public/newtab.html) — the only
// reliable way to render a custom new tab, since WKWebView refuses data: URLs and
// won't run eval/init scripts on the initial about:blank. It's served by the same
// asset server as the app (Vite in dev, the Tauri asset protocol in prod), so we
// reach it via the app's own origin. ?t carries the theme for its backdrop.
// The new-tab dashboard is served, so it can't read the app's theme directly.
// Pass the active theme's colors + fonts in the URL: it themes its backdrop,
// idle text, and typography to match the app (fonts included). Reloaded on a
// theme change (see the effect below) so an open new tab restyles live.
const newtabUrl = (dark: boolean) => {
  const t = getActiveTheme();
  const set = dark ? t.dark : t.light;
  const p = new URLSearchParams({
    t: dark ? "dark" : "light",
    bg: set.background,
    fg: set.foreground,
    ac: set.primary,
    mut: set["muted-foreground"],
    font: t.fonts.sans,
    disp: t.fonts.display ?? t.fonts.sans,
  });
  if (t.fontImport) p.set("fi", t.fontImport);
  return `${location.origin}/newtab.html?${p.toString()}`;
};

// Convert a DOM rect to integer DEVICE-pixel bounds that FULLY cover it: floor
// the origin, ceil the far edge. Rounding each side independently leaves a
// sub-pixel white gap on the top/left of the native webview at fractional zoom
// (the pane's bg-card showing through). A <1px overhang is clipped instead.
function deviceBounds(r: { left: number; top: number; width: number; height: number }) {
  const dpr = window.devicePixelRatio || 1;
  const x = Math.floor(r.left * dpr);
  const y = Math.floor(r.top * dpr);
  return {
    x,
    y,
    w: Math.max(1, Math.ceil((r.left + r.width) * dpr) - x),
    h: Math.max(1, Math.ceil((r.top + r.height) * dpr) - y),
  };
}

// True for a blank/new tab — both about:blank and our dashboard page — normalized
// to "about:blank" in the UI so the address bar shows empty and nothing is recorded.
const isBlank = (u: string) =>
  !u || u === "about:blank" || u.startsWith("data:text/html") || u.includes("/newtab.html");

type Suggestion = { url: string; title: string; kind: "history" | "bookmark" };

function hardReloadHint(): string {
  const key = comboOf("browser-hard-reload");
  return `${withCombo("Reload", "browser-reload")}. Shift-click${key ? ` or ${key}` : ""} for a hard reload`;
}

/** Put the playing video (the largest one) in a window that floats on top. */
const DETACH_VIDEO =
  "(function(){" +
  "var v=Array.from(document.querySelectorAll('video')).filter(function(v){return !v.paused&&v.readyState>=2&&v.videoWidth>0});" +
  "if(!v.length){console.log('[even detach] no playing video found');return}" +
  "v.sort(function(a,b){return(b.videoWidth*b.videoHeight)-(a.videoWidth*a.videoHeight)});" +
  "var el=v[0];" +
  "el.removeAttribute('nopictureinpicture');el.removeAttribute('disablePictureInPicture');" +
  "if(el.requestPictureInPicture){el.requestPictureInPicture().catch(function(e){console.log('[even detach] PiP error:',e)})}" +
  "else if(el.webkitSetPresentationMode){el.webkitSetPresentationMode('picture-in-picture')}" +
  "else{console.log('[even detach] PiP not supported')}" +
  "})()";

export function BrowserPane({
  fullscreen,
  onToggleFullscreen,
  appZoom,
  visible,
  paneId = "a",
}: {
  fullscreen: boolean;
  onToggleFullscreen: () => void;
  appZoom: number;
  visible: boolean;
  // Identifies this browser instance so two side-by-side browsers keep separate
  // tabs and native webviews. "a" = primary (legacy storage keys / labels).
  paneId?: string;
}) {
  // Per-instance namespacing: the primary keeps the original keys/labels so
  // existing tabs + the bridge target survive; a second browser ("b") is suffixed.
  const pfx = paneId === "a" ? "" : `${paneId}-`;
  const sfx = paneId === "a" ? "" : `.${paneId}`;
  const tabsKey = TABS_KEY + sfx;
  const groupsKey = GROUPS_KEY + sfx;
  const label = (id: string) => `${pfx}tab-${id}`;
  // Reverse of label(): the tab id if this label belongs to THIS browser, else
  // null — so one browser's native events (nav/info/popup) don't leak into the
  // other's state (both panes' tab ids start at "t1").
  const idFromLabel = (lab: string): string | null =>
    lab.startsWith(`${pfx}tab-`) ? lab.slice(`${pfx}tab-`.length) : null;
  const [splitOn, setSplitOn] = useSplitBrowser();

  const holderRef = useRef<HTMLDivElement>(null);
  const addrRef = useRef<HTMLInputElement>(null);
  const seqRef = useRef(0);
  const [tabs, setTabs] = useState<Tab[]>([]);
  const [activeId, setActiveId] = useState("");
  const [addr, setAddr] = useState("");
  const [groups, setGroups] = useState<Group[]>(() => loadGroups(groupsKey));
  const ws = useWorkspaces(paneId);
  const wsBookmarks = useBookmarks(ws.activeId);
  const [importOpen, setImportOpen] = useState(false);
  // Address-bar autosuggest (history + bookmarks of the active workspace).
  const [sugg, setSugg] = useState<Suggestion[]>([]);
  const [suggIdx, setSuggIdx] = useState(-1);
  const [suggOpen, setSuggOpen] = useState(false);
  const suggRef = useRef<HTMLDivElement>(null);
  // Saved-login autofill: usernames we hold for the current site (passwords stay
  // in the backend) + the account chooser opened from the toolbar key.
  const [pwAccounts, setPwAccounts] = useState<string[]>([]);
  // Bumped when the password store changes (a login was just saved), to refresh.
  const [pwRev, setPwRev] = useState(0);
  // Save-password offers: tab id -> the site + username a login was just
  // submitted with (the password itself stays in the backend, see pwsave.rs).
  const [pwOffers, setPwOffers] = useState<Record<string, { host: string; username: string; update: boolean }>>({});
  const [pwOpen, setPwOpen] = useState(false);
  const [pwError, setPwError] = useState("");
  const pwRef = useRef<HTMLDivElement>(null);
  // The active workspace's data store — saved logins are keyed by it.
  const storeId = ws.active?.storeId ?? "default";
  useOverlay(pwOpen, pwRef);
  // Refresh the saved-login list whenever the active tab's URL (or space) changes.
  useEffect(() => {
    const cur = tabs.find((t) => t.id === activeId);
    const url = cur?.url || "";
    // Tor tabs never autofill saved logins (they'd tie the Tor session to you).
    if (!/^https?:\/\//i.test(url) || (cur && isTorTab(cur))) {
      setPwAccounts([]);
      setPwOpen(false);
      return;
    }
    let live = true;
    void invoke<string[]>("password_accounts", { storeId, url })
      .then((a) => live && setPwAccounts(a))
      .catch(() => live && setPwAccounts([]));
    return () => {
      live = false;
    };
  }, [tabs, activeId, storeId, pwRev]);
  const answerPwOffer = (id: string, choice: "save" | "never" | "dismiss") => {
    setPwOffers((o) => dropKey(o, id));
    void invoke("password_save_answer", { label: label(id), choice }).catch(() => {});
  };
  // Inject a saved login into the active tab's form. The password is looked up
  // and typed by the backend; it never enters the frontend.
  const fillPassword = (username: string) => {
    setPwError("");
    void invoke("password_fill", { label: label(activeId), username })
      .then(() => setPwOpen(false))
      // Keep the menu open and say why, for example "reload the page first".
      .catch((e) => setPwError(plainError(e)));
  };
  // Active tab remembered per workspace, so switching back restores it.
  const lastTabPerWs = useRef<Record<string, string>>({});
  // Tabs muted by restore (so a restored background tab — e.g. a video in another
  // space — can't autoplay audio you can't see and can't find). Native mute is
  // persistent, so it can't race the page's autoplay. A tab is unmuted the first
  // time it's shown, unless you muted it yourself.
  const autoMutedRef = useRef<Set<string>>(new Set());
  const [menu, setMenu] = useState<{ tabId: string; x: number; y: number } | null>(null);
  const [editGroup, setEditGroup] = useState<string | null>(null);
  const urlSel = useRef(false);
  // True while the user is editing the address bar, so background url updates
  // (the info poll / nav events) don't clobber what they're typing.
  const editingRef = useRef(false);
  // Debounce timer per tab for address bar updates during redirect chains:
  // rapid nbrowser-nav events (redirect hops) collapse into a single update.
  const navAddrTimerRef = useRef<Record<string, number>>({});
  // Last url seen per tab, so we only re-assert zoom / re-inject mute on an
  // actual navigation instead of on every 1.2s poll.
  const lastUrlRef = useRef<Record<string, string>>({});
  const appZoomRef = useRef(appZoom);
  appZoomRef.current = appZoom;
  // Alternates the zoom-nudge direction per tab so consecutive nudges always
  // change the factor (setting the same value is a no-op and rebuilds nothing).
  const zoomNudgeRef = useRef<Record<string, boolean>>({});
  // Tab context-menu element, for spatial overlay hiding (hide only what it covers).
  const menuRef = useRef<HTMLDivElement>(null);
  // url -> last-opened time, to dedupe a new-tab open caught by more than one path.
  const popupDedupe = useRef<Map<string, number>>(new Map());
  // tab id -> last (url+title) recorded to history, so we record once per page.
  const lastRecorded = useRef<Record<string, string>>({});
  // Latest closure that opens a captured popup URL as a tab (held in a ref so the
  // event listeners, registered once, always call the current version). An
  // optional forcedId lets an agent-opened tab adopt the id the bridge minted, so
  // the bridge can hand the agent a stable handle to keep driving it. An optional
  // wsId pins the tab to a specific Space (agent-chosen cookie store).
  const openPopupRef = useRef<(url: string, forcedId?: string, wsId?: string) => void>(() => {});
  // Real sites are NOT forced to the app theme: their dark/light follows
  // `prefers-color-scheme`, which tracks the native window theme (set in
  // theme.ts). So a dark-capable site follows Even's theme and a light-only site
  // renders exactly as designed — we never inject `color-scheme` onto a page
  // (doing so darkened the default canvas / controls of sites that have no dark
  // mode). The one thing we DO paint is our OWN blank canvas (about:blank / a
  // data: page): WKWebView renders that white, so on a dark app it would flash
  // white. A direct html/body background fixes that without touching real sites.
  const darkRef = useRef(isDark(loadMode()));
  const applyScheme = (lab: string) => {
    const c = darkRef.current ? "#181818" : "#ffffff";
    const js = `(function(){var h=location.href||'';if(h===''||h==='about:blank'||h.indexOf('data:text/html')===0){document.documentElement.style.background='${c}';if(document.body){document.body.style.background='${c}';}}})()`;
    void invoke("nbrowser_eval", { label: lab, js }).catch(() => {});
  };
  // Set the tab's NATIVE backing color to match the page: white for a real site
  // (so the dark app-theme backing never bleeds through the page's composited
  // layers as dark bars over content), the theme color only for our own blank /
  // new-tab canvas (so a dark app doesn't flash white on a fresh tab). Re-asserted
  // on every navigation so a tab that leaves the new-tab page switches to white.
  const applyNativeBg = (lab: string, url: string) => {
    const dark = isBlank(url) && darkRef.current;
    const [r, g, b] = dark ? [0x18, 0x18, 0x18] : [0xff, 0xff, 0xff];
    void invoke("nbrowser_bg", { label: lab, r, g, b }).catch(() => {});
  };

  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeRef = useRef(activeId);
  activeRef.current = activeId;
  const paneRef = useRef<HTMLDivElement>(null);
  useShortcuts(); // the tooltips name the keys
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const wsActiveRef = useRef(ws.activeId);
  wsActiveRef.current = ws.activeId;

  // Tor Spaces (Tor routing). Every tab in one is a Tor tab: its own ephemeral
  // store routed through tor (src-tauri/src/tor.rs), never persisted, never
  // recorded to history or Memory, and never given a favicon fetched outside Tor.
  const torWsIds = useMemo(() => new Set(ws.workspaces.filter(isTorSpace).map((w) => w.id)), [ws.workspaces]);
  const torWsRef = useRef(torWsIds);
  torWsRef.current = torWsIds;
  const isTorTab = (t: { ws?: string }) => torWsRef.current.has(tabWs(t));
  const isTorId = (id: string) => {
    const t = tabsRef.current.find((x) => x.id === id);
    return !!t && isTorTab(t);
  };
  // Tor tabs waiting for tor to finish bootstrapping: id -> url to open. Their
  // webview is not created until then, so nothing can load without Tor.
  const pendingTorRef = useRef<Map<string, string>>(new Map());
  // Tor tab id -> why it couldn't open (unsupported macOS, tor failure).
  const [torErrors, setTorErrors] = useState<Record<string, string>>({});
  // Tor tab id -> the plain-http URL it just refused to load.
  const [torBlocked, setTorBlocked] = useState<Record<string, string>>({});
  const dropKey = <T,>(m: Record<string, T>, id: string) => {
    if (!(id in m)) return m;
    const n = { ...m };
    delete n[id];
    return n;
  };
  const torStatus = useTorStatus();

  // Tabs whose native webview exists. Dormant (restored-but-unhydrated or
  // discarded) tabs live only in the model; their webview is created on first
  // selection, or by the bridge when an agent targets them (nbrowser-hydrated).
  // The ref is the synchronous source of truth for native show/hide/eval calls
  // (layout() can run via requestAnimationFrame before React re-renders); the
  // state copy only drives the dormant pill styling.
  const hydratedRef = useRef<Set<string>>(new Set());
  const [hydrated, setHydrated] = useState<Set<string>>(new Set());
  const markHydrated = (id: string) => {
    if (hydratedRef.current.has(id)) return;
    hydratedRef.current.add(id);
    setHydrated(new Set(hydratedRef.current));
  };
  const markDehydrated = (id: string) => {
    if (!hydratedRef.current.has(id)) return;
    hydratedRef.current.delete(id);
    setHydrated(new Set(hydratedRef.current));
  };

  // tab id -> when it was last the active (shown) tab, for the discard sweep.
  const lastShownRef = useRef<Record<string, number>>({});
  // tab id -> scroll position captured at discard, restored after rehydrate.
  const scrollSaveRef = useRef<Record<string, { x: number; y: number }>>({});

  // Memory attention tracking: per-tab dwell / deepest scroll / revisits, fed
  // to memory_capture_browser_attention on switch-away, navigation, and a 60s
  // heartbeat while the tab is active. Only the ACTIVE tab accumulates dwell
  // (its `since` timestamp moves only while it's shown); background/dormant
  // tabs are never touched. `maxScroll` comes from the page (window.__evenScroll
  // drained by the nbrowser_info poll), reset per navigation.
  const ATTENTION_FLUSH_MS = 60_000;
  const attentionRef = useRef<Record<string, { url: string; dwellMs: number; since: number; maxScroll: number; revisits: number }>>({});
  const prevActiveRef = useRef("");
  // Lifetime re-activation counter per tab — survives the flush (which deletes
  // the dwell entry) so "switched away and back" keeps counting across visits.
  const tabRevisitRef = useRef<Record<string, number>>({});
  const flushAttention = (id: string, keep: boolean) => {
    const a = attentionRef.current[id];
    if (!a) return;
    if (keep) attentionRef.current[id] = { ...a, dwellMs: 0, since: Date.now() };
    else delete attentionRef.current[id];
  };

  // Passkey handoff: tab id -> true once the page attempted a WebAuthn ceremony.
  // Passkeys can't complete in an embedded webview, so we show a one-time banner
  // offering to reopen the page in the system browser (Touch ID / Hello / a
  // security key work there). Dismissed per tab; re-armed on the next attempt.
  const [passkeyTabs, setPasskeyTabs] = useState<Record<string, boolean>>({});
  const dismissedPasskey = useRef<Set<string>>(new Set());
  // Load-error state: tab id -> the URL whose navigation failed to commit (bad
  // host, connection refused, invalid URL). Rendered as an in-pane error page
  // over that tab so a failed load isn't a confusing blank screen.
  const [loadErrors, setLoadErrors] = useState<Record<string, string>>({});
  const loadErrorsRef = useRef(loadErrors);
  loadErrorsRef.current = loadErrors;
  // The native error description for the failed load ("A server with the
  // specified hostname could not be found."), when macOS reported one.
  const [loadErrorDescs, setLoadErrorDescs] = useState<Record<string, string>>({});
  // Navigations being watched for failure: tab id -> { url tried, committed url
  // before it started, watchdog timer }.
  const navWatchRef = useRef<Record<string, { url: string; before: string; timer: number }>>({});
  const clearNavWatch = (id: string) => {
    const w = navWatchRef.current[id];
    if (w) {
      window.clearTimeout(w.timer);
      delete navWatchRef.current[id];
    }
  };
  const clearLoadError = (id: string) => {
    clearNavWatch(id);
    setLoadErrors((e) => {
      if (!(id in e)) return e;
      const n = { ...e };
      delete n[id];
      return n;
    });
    setLoadErrorDescs((e) => {
      if (!(id in e)) return e;
      const n = { ...e };
      delete n[id];
      return n;
    });
  };
  // Two urls are the "same" navigation if they differ only by a trailing slash
  // (WKWebView normalizes "https://x.com" -> "https://x.com/").
  const sameNav = (a: string, b: string) => a === b || a.replace(/\/+$/, "") === b.replace(/\/+$/, "");
  // Arm a failure watchdog for a navigation just started in `id`. It only fires
  // if the page never commits: still not loaded, and the committed url is stuck
  // on the previous page / blank rather than the target or a redirect target.
  // The definitive success signal (nbrowser-load finished) cancels it first for
  // any page that actually loads, so slow-but-valid pages don't false-positive.
  //
  // NON-MAC ONLY. On macOS the native delegate reports real main-frame
  // failures ("nbrowser-load-failed"), so no guessing is needed — and the
  // guess was wrong in a way that mattered: wry's nav event also fires for
  // IFRAME navigations (ad rotations, auth-token refreshes), which armed a
  // watchdog no main-frame signal could ever cancel and flashed the error
  // page over a healthy tab until the next info poll cleared it.
  const armNavWatch = (id: string, url: string, before: string) => {
    if (IS_MAC) return; // native "nbrowser-load-failed" is authoritative
    if (!/^https?:\/\//i.test(url)) return; // about:blank / searches can't "fail"
    clearNavWatch(id);
    const timer = window.setTimeout(() => {
      delete navWatchRef.current[id];
      const tab = tabsRef.current.find((t) => t.id === id);
      const committed = tab?.url ?? "";
      const loading = !!tab?.loading;
      const progressed = /^https?:\/\//i.test(committed) && !sameNav(committed, before);
      if (!loading && !progressed && !sameNav(committed, url))
        setLoadErrors((e) => ({ ...e, [id]: url }));
    }, 15000);
    navWatchRef.current[id] = { url, before, timer };
  };
  const retryLoad = (id: string) => {
    const url = loadErrorsRef.current[id];
    clearLoadError(id);
    if (url) void invoke("nbrowser_navigate", { label: label(id), url }).catch(() => {});
  };

  // Freeze-frame: while a popup covers the browser, show a snapshot of the page
  // (captured while still visible) instead of blank. layout() reads
  // capturePendingRef to keep the webview shown during capture.
  const { snap, capturePendingRef, recapture, drop } = useFreezeFrame(
    holderRef,
    visibleRef,
    () => label(activeRef.current),
    layout
  );

  // The cached freeze-frame is of the ACTIVE tab. After a tab (or Space) switch
  // it shows the previous tab, so drop it at once (a popup opened in the next
  // moment blanks instead of freezing on the wrong page) and capture the new
  // tab once it has had a beat to paint.
  useEffect(() => {
    drop();
    const t = window.setTimeout(recapture, 400);
    return () => window.clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId]);

  // The device bounds last APPLIED to the shown active webview (null = hidden).
  // The drift watcher compares these against the holder's live rect: any silent
  // holder move layout() missed (nothing resized, so no ResizeObserver fire)
  // would otherwise leave the webview parked a pixel off, with whatever is
  // behind it — usually the cached freeze-frame — peeking out at the edges.
  const appliedBoundsRef = useRef<string | null>(null);

  // Place the active webview over the holder and hide the rest (or hide all when
  // the pane isn't visible).
  function layout() {
    const el = holderRef.current;
    const r = el?.getBoundingClientRect();
    // Until the launch splash is fully gone, keep every webview hidden — a native
    // webview shown now would punch a dark cutout through the loading screen.
    // Same while ANOTHER browser pane is maximized: native layers ignore DOM
    // z-index, so this pane's webview would paint on top of the fullscreen one.
    const otherMaximized = maximizedBrowser() !== null && maximizedBrowser() !== paneId;
    const allowShow = isSplashGone() && !otherMaximized;
    for (const t of tabsRef.current) {
      if (!hydratedRef.current.has(t.id)) continue;
      const lab = label(t.id);
      // Keep the active webview shown while a snapshot is being captured, so the
      // freeze-frame has content; otherwise hide it whenever a popup covers it.
      if (allowShow && t.id === activeRef.current && visibleRef.current && r && r.width > 1 && r.height > 1 && !loadErrorsRef.current[t.id] && (!overlayCovers(r) || capturePendingRef.current)) {
        const b = deviceBounds(r);
        appliedBoundsRef.current = `${b.x},${b.y},${b.w},${b.h}`;
        void invoke("nbrowser_bounds", { label: lab, x: b.x, y: b.y, w: b.w, h: b.h }).catch(() => {});
        void invoke("nbrowser_show", { label: lab }).catch(() => {});
      } else {
        if (t.id === activeRef.current) appliedBoundsRef.current = null;
        void invoke("nbrowser_hide", { label: lab }).catch(() => {});
      }
    }
  }

  async function createTab(id: string, url: string, store?: string) {
    if (store === TOR_STORE) return createTorTab(id, url);
    const r = holderRef.current?.getBoundingClientRect();
    // A blank/new tab loads the dashboard page; everything else loads as-is.
    const realUrl = isBlank(url) ? newtabUrl(darkRef.current) : url;
    const b = deviceBounds(r ?? { left: 0, top: 80, width: 800, height: 600 });
    await invoke("nbrowser_new", {
      label: label(id),
      url: realUrl,
      x: b.x,
      y: b.y,
      w: b.w,
      h: b.h,
      store: store ?? "default",
      dark: darkRef.current,
    }).catch(() => {});
    markHydrated(id);
    // A freshly added webview is shown by default at creation — which can flash at
    // stale/default bounds (over the tab strip + workspace pill) before layout()
    // runs, e.g. a tab opened the instant the pane is revealed by a CI / terminal /
    // service link. Always hide it on creation and let layout() show the active one
    // at the correct holder bounds on the next frame, so a new tab never renders
    // over the chrome / underneath the session switcher.
    void invoke("nbrowser_hide", { label: label(id) }).catch(() => {});
    void invoke("nbrowser_zoom", { label: label(id), factor: appZoom * CONTENT_SCALE }).catch(() => {});
    // Match the native backing to the initial page (white for a real site, so no
    // dark bleed even on a restored tab that loads straight into a light site).
    applyNativeBg(label(id), realUrl);
    // Real pages: keep color-scheme synced with the app theme (the dashboard page
    // themes itself from the ?t query).
    if (!isBlank(url)) {
      [0, 120, 350].forEach((d) => window.setTimeout(() => applyScheme(label(id)), d));
    }
    // Now that the webview exists (and is hidden), position + show the active one
    // at the correct holder bounds on the next frame — so a tab opened the instant
    // the pane is revealed never flashes over the chrome / session switcher.
    requestAnimationFrame(() => layout());
  }

  // A Tor tab: created only once tor is bootstrapped (until then it is parked in
  // pendingTorRef and the pane shows TorWaiting), with a store id of its own,
  // "tor:<label>", so it gets its own ephemeral store and circuit. The backend
  // builds it on about:blank, routes it through tor, and only then loads `url`.
  // `autostart` starts tor if it is off (lazy start); false after a stop.
  async function createTorTab(id: string, url: string, autostart = true) {
    const st = torStatusNow();
    if (st.state !== "ready") {
      pendingTorRef.current.set(id, url);
      if (autostart && st.state === "off") void torStart();
      requestAnimationFrame(() => layout());
      return;
    }
    pendingTorRef.current.delete(id);
    const r = holderRef.current?.getBoundingClientRect();
    const b = deviceBounds(r ?? { left: 0, top: 80, width: 800, height: 600 });
    try {
      await invoke("nbrowser_new", {
        label: label(id),
        url: isBlank(url) ? "about:blank" : url,
        x: b.x,
        y: b.y,
        w: b.w,
        h: b.h,
        store: `${TOR_STORE}:${label(id)}`,
        dark: darkRef.current,
      });
    } catch (e) {
      // Refused (tor dropped, unsupported OS): stay parked, retried when tor is ready.
      pendingTorRef.current.set(id, url);
      setTorErrors((er) => ({ ...er, [id]: plainError(e) }));
      return;
    }
    setTorErrors((er) => dropKey(er, id));
    markHydrated(id);
    void invoke("nbrowser_hide", { label: label(id) }).catch(() => {});
    void invoke("nbrowser_zoom", { label: label(id), factor: appZoom * CONTENT_SCALE }).catch(() => {});
    applyNativeBg(label(id), isBlank(url) ? "about:blank" : url);
    requestAnimationFrame(() => layout());
  }

  // Hydrate a dormant tab: create its webview at the persisted URL. Idempotent
  // (nbrowser_new no-ops if the webview exists). Re-asserts a user-set mute so
  // a muted tab can't play audio in the gap before the info poll re-asserts it.
  async function ensureTab(id: string) {
    if (hydratedRef.current.has(id)) return;
    const t = tabsRef.current.find((x) => x.id === id);
    if (!t) return;
    await createTab(id, t.url, ws.storeOf(tabWs(t)));
    if (t.muted) void invoke("nbrowser_mute", { label: label(id), muted: true }).catch(() => {});
  }

  // Open a captured popup / new-window URL as a real tab. Deduped, so a gesture
  // seen by more than one path (the JS interceptor and the native on_new_window
  // emit) only spawns a single tab. Also used by the History dropdown.
  openPopupRef.current = (url: string, forcedId?: string, wsId?: string) => {
    if (!url || url === "about:blank") return;
    const now = Date.now();
    // Agent-opened tabs carry a forced id (the handle the bridge already returned
    // to the agent); skip the dedupe for those — opening two tabs at the same URL
    // is legitimate, and we must honor the exact id so the handle resolves.
    if (!forcedId) {
      if (now - (popupDedupe.current.get(url) ?? 0) < 1500) return;
      popupDedupe.current.set(url, now);
    }
    // An agent can pin the tab to a specific Space (its own cookies/logins), so
    // its work isn't affected by which Space the user happens to be viewing.
    const target = wsId && ws.workspaces.some((w) => w.id === wsId) ? wsId : ws.activeId;
    const id = forcedId ?? "t" + ++seqRef.current;
    void createTab(id, url, ws.storeOf(target));
    setTabs((ts) => [...ts, { id, title: "", url, ws: target }]);
    // A tab opened into a BACKGROUND Space stays background (the agent drives it
    // by handle); activating it would yank the user out of their current Space.
    if (target === ws.activeId) setActiveId(id);
  };

  // Restore tabs (or open one), and HIDE webviews on unmount (the native layer
  // doesn't disappear with the DOM, and hiding keeps tabs alive across a sidebar
  // close instead of destroying them).
  useEffect(() => {
    let alive = true;
    (async () => {
      const saved = loadTabs(tabsKey);
      let list = saved.tabs;
      let active = saved.activeId;
      // Drop tabs whose Space no longer exists (a deleted Space, or a stale blob).
      // The strip only ever shows tabs for an existing Space, so these would
      // otherwise be unreachable yet alive in the background forever.
      const validWs = new Set(ws.workspaces.map((w) => w.id));
      // Tor tabs are never restored (nor persisted, see below).
      list = list.filter((t) => validWs.has(tabWs(t)) && !torWsRef.current.has(tabWs(t)));
      if (!list.length) {
        const id = "t" + ++seqRef.current;
        list = [{ id, title: "", url: "about:blank" }];
        active = id;
      } else {
        // Seed the id counter past BOTH restored tab ids ("t<n>") and group ids
        // ("g<n>") — they share seqRef, so seeding from tabs alone could re-mint
        // an existing group id and collide React keys.
        const maxId = (id: string) => parseInt(id.slice(1)) || 0;
        seqRef.current = list.reduce((m, t) => Math.max(m, maxId(t.id)), seqRef.current);
        seqRef.current = loadGroups(groupsKey).reduce((m, g) => Math.max(m, maxId(g.id)), seqRef.current);
      }
      // Restored into a Tor Space (whose tabs weren't kept): give it a fresh tab.
      if (torWsRef.current.has(ws.activeId) && !list.some((t) => tabWs(t) === ws.activeId)) {
        const id = "t" + ++seqRef.current;
        list = [...list, { id, title: "", url: "about:blank", ws: ws.activeId }];
      }
      // The restored active tab must belong to the active workspace; otherwise
      // fall back to the first tab in it.
      const inWs = list.filter((t) => tabWs(t) === ws.activeId);
      const start = inWs.find((t) => t.id === active) ?? inWs[0] ?? list[0];
      // Create a webview ONLY for the start tab; others are restored as dormant.
      if (start) await createTab(start.id, start.url, ws.storeOf(tabWs(start)));
      if (!alive) return;
      setTabs(list);
      setActiveId(start?.id ?? "");
      // Every tab except start joins autoMutedRef with no native call: there is
      // no webview to mute yet. When the bridge hydrates a dormant tab for an
      // agent, Rust mutes it natively; this set is what gives the tab its audio
      // back the first time the user shows it (the activeId effect below).
      // User-muted tabs are skipped: their own `muted` flag owns the state.
      for (const t of list) {
        if (t.id === start?.id || t.muted) continue;
        autoMutedRef.current.add(t.id);
      }
      // If an "open this URL" request arrived while this pane was still mounting
      // (a terminal / CI / service link that revealed a closed browser), open it
      // now — AFTER restore has chosen the active tab, so the link wins and shows
      // on the first click instead of being overridden back to a restored tab.
      if (paneId === "a") {
        const pendingUrl = consumePendingOpenUrl();
        if (pendingUrl) openPopupRef.current(pendingUrl);
      }
    })();
    return () => {
      alive = false;
      for (const t of tabsRef.current) {
        if (!hydratedRef.current.has(t.id)) continue;
        void invoke("nbrowser_hide", { label: label(t.id) }).catch(() => {});
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Persist tabs so they survive a sidebar close / reload / restart.
  useEffect(() => {
    try {
      localStorage.setItem(
        tabsKey,
        JSON.stringify({
          // Tor tabs are never written to disk.
          tabs: tabs.filter((t) => !isTorTab(t)).map((t) => ({ id: t.id, url: t.url, muted: t.muted, ws: t.ws, title: t.title })),
          activeId,
        })
      );
    } catch {
      /* ignore */
    }
  }, [tabs, activeId]);

  // Track url from native navigations (address bar + tab url).
  useEffect(() => {
    // alive guard: listen() resolves async, so if we unmount first, invoke the
    // unlisten the moment it arrives instead of leaking the listener.
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string }>("nbrowser-nav", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      // Normalize the themed blank page back to about:blank for the UI.
      const url = isBlank(e.payload.url) ? "about:blank" : e.payload.url;
      // A new navigation clears any prior error and arms a failure watchdog,
      // capturing the committed url BEFORE this nav (tabsRef is still last-poll).
      if (!isBlank(e.payload.url)) {
        const before = tabsRef.current.find((t) => t.id === id)?.url ?? "";
        clearLoadError(id);
        setTorBlocked((b) => dropKey(b, id));
        armNavWatch(id, e.payload.url, before);
      }
      // As soon as we navigate to a real site, switch the native backing to white
      // so no dark app-theme color bleeds through while the page paints.
      applyNativeBg(e.payload.label, e.payload.url);
      // A navigation just started → spin the reload icon until the page settles.
      // Only touch state if something actually changed, so a busy SPA firing many
      // navigation events a second doesn't thrash re-renders + native relayout
      // (the "content flickers / disappears and comes back" the user saw).
      setTabs((ts) => {
        const cur = ts.find((t) => t.id === id);
        if (cur && cur.url === url && cur.loading) return ts;
        return ts.map((t) => (t.id === id ? { ...t, url, loading: true } : t));
      });
      if (id === activeRef.current && !editingRef.current) {
        if (navAddrTimerRef.current[id]) window.clearTimeout(navAddrTimerRef.current[id]);
        navAddrTimerRef.current[id] = window.setTimeout(() => {
          delete navAddrTimerRef.current[id];
          setAddr(url === "about:blank" ? "" : url);
        }, 100);
      }
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // Poll each tab's live url + title (on_navigation is unreliable for child
  // webviews, so this is what actually keeps tab names current).
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string; title: string; popups?: string[]; loading?: boolean; passkey?: boolean; reveals?: number; scrollPct?: number }>("nbrowser-info", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      // Memory: fold the page's deepest scroll depth (window.__evenScroll,
      // drained per poll) into the active tab's attention record.
      if (typeof e.payload.scrollPct === "number" && attentionRef.current[id]) {
        const a = attentionRef.current[id];
        if (e.payload.scrollPct > a.maxScroll)
          attentionRef.current[id] = { ...a, maxScroll: e.payload.scrollPct };
      }
      // Normalize the themed blank page back to about:blank for the UI.
      const url = isBlank(e.payload.url) ? "about:blank" : e.payload.url;
      // macOS WebKit: an iframe revealed after loading hidden (claude.ai
      // artifacts do this) never gets wheel-event geometry while a non-1.0
      // page zoom is set — trackpad scroll over it is dead until a real click
      // inside the frame. Re-asserting the zoom with an imperceptibly nudged
      // factor rebuilds the frame's event regions, so do that whenever the
      // page touched its iframes (flagged by INIT_SCRIPT, drained per poll).
      if (IS_MAC && e.payload.reveals) {
        const flip = (zoomNudgeRef.current[id] = !zoomNudgeRef.current[id]);
        void invoke("nbrowser_zoom", {
          label: e.payload.label,
          factor: appZoomRef.current * CONTENT_SCALE * (flip ? 1.0001 : 0.9999),
        }).catch(() => {});
      }
      // Only re-render when a field the UI shows actually changed. The poll fires
      // every 1.2s per tab; without this guard each tick allocated a new tabs
      // array, re-running the layout effect and re-issuing native show/hide —
      // the periodic content flicker.
      setTabs((ts) => {
        const cur = ts.find((t) => t.id === id);
        const loading = !!e.payload.loading;
        if (cur && cur.url === url && cur.title === e.payload.title && !!cur.loading === loading)
          return ts;
        return ts.map((t) => (t.id === id ? { ...t, url, title: e.payload.title, loading } : t));
      });
      // The page tried to use a passkey → surface the system-browser handoff
      // (unless already dismissed for this tab).
      if (e.payload.passkey && !dismissedPasskey.current.has(id))
        setPasskeyTabs((p) => (p[id] ? p : { ...p, [id]: true }));
      if (id === activeRef.current && e.payload.url && !editingRef.current)
        setAddr(url === "about:blank" ? "" : url);
      // A committed page for a watched navigation cancels its failure watchdog
      // (matches the target, or a redirect to a different real page). A real
      // finished page also clears any stale error still shown for this tab.
      const w = navWatchRef.current[id];
      if (w && /^https?:\/\//i.test(e.payload.url) && (sameNav(e.payload.url, w.url) || !sameNav(e.payload.url, w.before)))
        clearNavWatch(id);
      // Non-mac watchdog hygiene: a settled http page clears a stale watchdog
      // error. On macOS errors are native-reported and precise — they must
      // survive this poll (the committed url is still the OLD page when a
      // navigation away from it fails), and are cleared by a new navigation,
      // a finished load, or Retry.
      if (!IS_MAC && loadErrorsRef.current[id] && /^https?:\/\//i.test(e.payload.url) && !e.payload.loading)
        clearLoadError(id);
      // Only act on an actual navigation, not every poll: a page load resets the
      // zoom to 1.0, so re-assert it then (and only then). Native mute persists
      // across navigation on its own, but re-asserting it is cheap and safe.
      if (e.payload.url && lastUrlRef.current[id] !== e.payload.url) {
        lastUrlRef.current[id] = e.payload.url;
        // Memory: the ACTIVE tab navigated — flush attention for the old page
        // and start fresh for the new URL (scroll depth resets with the page).
        if (id === activeRef.current && attentionRef.current[id]) {
          flushAttention(id, false);
          attentionRef.current[id] = { url: e.payload.url, dwellMs: 0, since: Date.now(), maxScroll: 0, revisits: tabRevisitRef.current[id] ?? 0 };
        }
        void invoke("nbrowser_zoom", { label: e.payload.label, factor: appZoomRef.current * CONTENT_SCALE }).catch(() => {});
        applyScheme(e.payload.label); // a page load resets color-scheme; re-assert
        applyNativeBg(e.payload.label, e.payload.url); // real site → white backing
        // Left the page that prompted a passkey → clear its handoff banner + arm.
        dismissedPasskey.current.delete(id);
        setPasskeyTabs((p) => (p[id] ? (() => { const n = { ...p }; delete n[id]; return n; })() : p));
        if (tabsRef.current.find((t) => t.id === id)?.muted)
          void invoke("nbrowser_mute", { label: e.payload.label, muted: true }).catch(() => {});
      }
      // Record into browser history on a real navigation, and again once the
      // title finalizes (recordVisit dedupes by URL, so the repeat is cheap).
      // Never for a Tor tab: Tor browsing leaves no history.
      const tab = tabsRef.current.find((t) => t.id === id);
      const tor = !!tab && isTorTab(tab);
      if (url !== "about:blank" && !tor) {
        const key = `${e.payload.url}\0${e.payload.title || ""}`;
        if (lastRecorded.current[id] !== key) {
          lastRecorded.current[id] = key;
          recordVisit(tab ? tabWs(tab) : DEFAULT_WS_ID, url, e.payload.title || "");
        }
      }
      // Popups (window.open / target=_blank) the page collected: open as tabs
      // (a Tor tab's stay in its Tor Space).
      for (const u of e.payload.popups || []) openPopupRef.current(u, undefined, tor && tab ? tabWs(tab) : undefined);
    }).then((f) => (alive ? (un = f) : f()));
    // Poll only while the browser pane is visible (a hidden / never-opened pane
    // costs ~0). The active tab is polled every tick to keep its title/url
    // fresh; background tabs every 4th tick. The bridge reads urls live via
    // eval, so it does not depend on this poll.
    let tick = 0;
    const iv = window.setInterval(() => {
      if (!visibleRef.current) return;
      tick++;
      for (const t of tabsRef.current) {
        if (!hydratedRef.current.has(t.id)) continue; // dormant: title comes from the model
        if (tabWs(t) !== wsActiveRef.current) continue; // other Spaces: nothing renders their titles
        if (t.id !== activeRef.current && tick % 4 !== 0) continue;
        void invoke("nbrowser_info", { label: label(t.id) }).catch(() => {});
      }
    }, 1200);
    return () => {
      alive = false;
      un?.();
      window.clearInterval(iv);
    };
  }, []);

  // Real load failures from the native navigation delegate (macOS only; see
  // cookie_ports.m + nbrowser.rs navfail). Main-frame by WKWebView contract,
  // benign codes (cancelled / superseded / became-download) already filtered,
  // so showing the error page here is never a false positive — and it appears
  // immediately instead of after a 15s watchdog.
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string; code: number; desc: string }>(
      "nbrowser-load-failed",
      (e) => {
        const id = idFromLabel(e.payload.label);
        if (id === null) return;
        // Custom schemes (zoommtg:, mailto:) "fail" by design — the OS handles
        // them. Only a web page that didn't load deserves the error page.
        if (!/^https?:\/\//i.test(e.payload.url)) return;
        clearNavWatch(id);
        setLoadErrorDescs((d) => ({ ...d, [id]: e.payload.desc || "" }));
        setLoadErrors((er) => ({ ...er, [id]: e.payload.url }));
      }
    ).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // Page-load lifecycle from the native webview. A `finished` event is the
  // definitive "this navigation committed and loaded" signal → cancel the
  // failure watchdog and clear any error. A failed navigation never finishes,
  // so its watchdog is what eventually surfaces the error page.
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string; finished: boolean }>("nbrowser-load", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      if (e.payload.finished) {
        clearNavWatch(id);
        clearLoadError(id);
        const s = scrollSaveRef.current[id];
        if (s) {
          delete scrollSaveRef.current[id];
          // Give the page a beat to lay out before restoring the scroll position.
          window.setTimeout(() => {
            void invoke("nbrowser_eval", { label: e.payload.label, js: `window.scrollTo(${s.x},${s.y})` }).catch(() => {});
          }, 500);
        }
      }
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // The bridge hydrated a dormant tab for an agent (created hidden + muted in
  // Rust). Adopt it: track it, apply zoom + color scheme, and route a blank tab
  // to the themed new-tab page (about:blank never commits, so evals would hang).
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string }>("nbrowser-hydrated", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      markHydrated(id);
      autoMutedRef.current.add(id);
      void invoke("nbrowser_zoom", { label: e.payload.label, factor: appZoomRef.current * CONTENT_SCALE }).catch(() => {});
      applyScheme(e.payload.label);
      const t = tabsRef.current.find((x) => x.id === id);
      // Not a Tor tab: the dashboard is served locally, which would go to the exit.
      if (t && isBlank(t.url) && !isTorTab(t))
        void invoke("nbrowser_navigate", { label: e.payload.label, url: newtabUrl(darkRef.current) }).catch(() => {});
    }).then((f) => (alive ? (un = f) : f()));
    return () => { alive = false; un?.(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Idle discard sweep (Tier 1.2): every few minutes, unload hidden tabs nobody
  // has touched, in every Space. The tab stays in the model (strip, agent
  // inventory) and comes back via ensureTab / the bridge's ensure_tab_label.
  // Exempt: the active tab, agent-touched, audio, unsaved edits, still loading,
  // errored, and everything while a download runs (lib/tabDiscard).
  useEffect(() => {
    let busy = false;
    const sweep = async () => {
      if (busy || !discardEnabled() || hasActiveDownloads()) return;
      busy = true;
      try {
        const touches = await invoke<Record<string, number>>("bridge_agent_touches").catch(() => ({} as Record<string, number>));
        const agentTouchSecs: Record<string, number> = {};
        for (const t of tabsRef.current) {
          const s = touches[label(t.id)];
          if (s !== undefined) agentTouchSecs[t.id] = s;
        }
        // Tor tabs are exempt: discarding drops their ephemeral store (logins).
        const candidates = discardCandidates(tabsRef.current.filter((t) => !isTorTab(t)), {
          activeId: activeRef.current,
          hydrated: hydratedRef.current,
          loadErrors: loadErrorsRef.current,
          lastShown: lastShownRef.current,
          agentTouchSecs,
          now: Date.now(),
        });
        for (const t of candidates) {
          // The user may have switched to it while an earlier probe was awaited.
          if (t.id === activeRef.current || !hydratedRef.current.has(t.id)) continue;
          // Probe last: it wakes the page's process. Any failure means unknown
          // state, so skip this round rather than risk losing something.
          let p: DiscardProbe & { scrollX: number; scrollY: number };
          try {
            p = await invoke("nbrowser_probe", { label: label(t.id) });
          } catch {
            continue;
          }
          if (!probeAllowsDiscard(p) || t.id === activeRef.current) continue;
          if (p.scrollX || p.scrollY) scrollSaveRef.current[t.id] = { x: p.scrollX, y: p.scrollY };
          await invoke("nbrowser_close", { label: label(t.id) }).catch(() => {});
          markDehydrated(t.id);
          delete lastUrlRef.current[t.id];
          if (!t.muted) autoMutedRef.current.add(t.id);
        }
      } finally {
        busy = false;
      }
    };
    const iv = window.setInterval(() => void sweep(), DISCARD_SWEEP_MS);
    return () => window.clearInterval(iv);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Native new-window requests (Cmd/Ctrl-click, middle-click, right-click "open
  // in new tab", and OS-routed window.open) arrive here; open each as a tab.
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string }>("nbrowser-popup", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      // A Tor tab's popup stays in its Tor Space, even one in the background.
      const src = tabsRef.current.find((t) => t.id === id);
      openPopupRef.current(e.payload.url, undefined, src && isTorTab(src) ? tabWs(src) : undefined);
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // Tor came up: open every Tor tab that was waiting for it.
  useEffect(() => {
    if (torStatus.state !== "ready") return;
    for (const [id, url] of [...pendingTorRef.current]) {
      if (!tabsRef.current.some((t) => t.id === id)) {
        pendingTorRef.current.delete(id);
        continue;
      }
      void createTorTab(id, url);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [torStatus.state]);

  // Tor events from the backend:
  //  - tor-tabs-reset: New Identity, or tor stopped. The backend already closed
  //    every Tor webview (dropping their stores); forget those tabs here and,
  //    if one was in view, replace it with a fresh Tor tab. After a stop that
  //    tab waits (with a Connect button) instead of restarting tor by itself.
  //  - tor-blocked: a Tor tab refused a plain-http page (only .onion may).
  //  - tor-tab-failed: the proxy couldn't be applied; the webview was closed.
  useEffect(() => {
    let alive = true;
    const uns: UnlistenFn[] = [];
    const keep = (f: UnlistenFn) => (alive ? uns.push(f) : f());
    listen<{ reason: string; labels: string[] }>("tor-tabs-reset", (e) => {
      const doomed = tabsRef.current.filter((t) => isTorTab(t));
      if (!doomed.length) return;
      for (const t of doomed) {
        markDehydrated(t.id);
        pendingTorRef.current.delete(t.id);
        clearLoadError(t.id);
        autoMutedRef.current.delete(t.id);
      }
      let next = tabsRef.current.filter((t) => !isTorTab(t));
      const act = tabsRef.current.find((t) => t.id === activeRef.current);
      if (act && isTorTab(act)) {
        const nid = "t" + ++seqRef.current;
        next = [...next, { id: nid, title: "", url: "about:blank", ws: tabWs(act) }];
        void createTorTab(nid, "about:blank", e.payload.reason === "identity");
        setActiveId(nid);
        setAddr("");
      }
      setTabs(next);
      setTorErrors({});
      setTorBlocked({});
    }).then(keep);
    listen<{ label: string; url: string }>("tor-blocked", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id !== null) setTorBlocked((b) => ({ ...b, [id]: e.payload.url }));
    }).then(keep);
    listen<{ label: string; host: string; username: string; update: boolean }>("password-save-offer", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      const { host, username, update } = e.payload;
      setPwOffers((o) => ({ ...o, [id]: { host, username, update } }));
    }).then(keep);
    listen("passwords-changed", () => setPwRev((n) => n + 1)).then(keep);
    listen<{ label: string; error: string }>("tor-tab-failed", (e) => {
      const id = idFromLabel(e.payload.label);
      if (id === null) return;
      markDehydrated(id);
      setTorErrors((er) => ({ ...er, [id]: e.payload.error }));
    }).then(keep);
    return () => {
      alive = false;
      uns.forEach((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // A terminal agent (via the bridge /newtab → even-browser MCP `browser_open_tab`)
  // asked to open a URL in a NEW tab rather than replace the active one. Tagged
  // with the active tab's label so only the pane that owns it acts (when split).
  useEffect(() => {
    let alive = true;
    let un: UnlistenFn | undefined;
    listen<{ label: string; url: string; id?: string; ws?: string }>("even-open-tab", (e) => {
      if (idFromLabel(e.payload.label) === null) return;
      openPopupRef.current(e.payload.url, e.payload.id, e.payload.ws ?? undefined);
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // "Show the user this tab" (the assistant pointing at its work): switch to
  // the tab's Space and activate it. Detail is a tab handle ("tab-<id>",
  // "b-tab-<id>") or a bare id.
  useEffect(() => {
    const onShow = (e: Event) => {
      const raw = String((e as CustomEvent<string>).detail || "");
      const id = raw.replace(/^.*tab-/, "");
      const t = tabsRef.current.find((x) => x.id === id);
      if (!t) return;
      const target = tabWs(t);
      lastTabPerWs.current[target] = id;
      if (target !== ws.activeId) ws.setActive(target);
      void ensureTab(id);
      setActiveId(id);
      setAddr(t.url !== "about:blank" ? t.url : "");
      // Let the assistant runtime bring the matching company's folder along.
      const name = ws.workspaces.find((w) => w.id === target)?.name ?? "";
      window.dispatchEvent(new CustomEvent("even:space-shown", { detail: name }));
    };
    // Switch this pane to a Space (by id or name) without opening a tab.
    const onSpace = (e: Event) => {
      if (paneId !== "a") return;
      const key = String((e as CustomEvent<string>).detail || "").toLowerCase();
      const w = ws.workspaces.find((x) => x.id.toLowerCase() === key || x.name.toLowerCase() === key);
      if (w && w.id !== ws.activeId) ws.setActive(w.id);
    };
    window.addEventListener("even:browser-show-tab", onShow as EventListener);
    window.addEventListener("even:browser-show-space", onSpace as EventListener);
    return () => {
      window.removeEventListener("even:browser-show-tab", onShow as EventListener);
      window.removeEventListener("even:browser-show-space", onSpace as EventListener);
    };
  });

  // In-app "open this URL" requests (from CI/PR links, terminal link clicks,
  // any UI affordance) routed via openInEvenBrowser(). Only the primary pane
  // ("a") handles them, so a split browser doesn't open the tab twice.
  useEffect(() => {
    if (paneId !== "a") return;
    const onOpen = (e: Event) => {
      const url = (e as CustomEvent<string>).detail;
      if (url) {
        clearPendingOpenUrl();
        openPopupRef.current(url);
      }
    };
    window.addEventListener("even:open-url", onOpen as EventListener);
    return () => window.removeEventListener("even:open-url", onOpen as EventListener);
  }, [paneId]);

  // Tell the browser-control bridge which webview is active so terminal agents
  // (via the even-browser MCP/skill) drive the tab the user is looking at.
  useEffect(() => {
    if (!activeId) return;
    // Memory: switch-away flushes the tab we just left (dwell += since now).
    if (prevActiveRef.current && prevActiveRef.current !== activeId)
      flushAttention(prevActiveRef.current, false);
    prevActiveRef.current = activeId;
    // (Re)start attention tracking for the newly active tab — a return after
    // a switch-away counts as a revisit (tabRevisitRef survives the flush).
    const a = attentionRef.current[activeId];
    const revisits = tabRevisitRef.current[activeId] ?? 0;
    tabRevisitRef.current[activeId] = revisits + 1;
    attentionRef.current[activeId] = {
      url: tabsRef.current.find((x) => x.id === activeId)?.url || "",
      dwellMs: a ? a.dwellMs : 0,
      since: Date.now(),
      maxScroll: a ? a.maxScroll : 0,
      revisits,
    };
    lastShownRef.current[activeId] = Date.now();
    void invoke("bridge_set_active", { label: label(activeId) }).catch(() => {});
    const t = tabsRef.current.find((x) => x.id === activeId);
    if (t) lastTabPerWs.current[tabWs(t)] = activeId;
    // First time a restore-muted tab is shown, give it its sound back — unless you
    // muted it yourself, in which case the per-tab `muted` flag owns it.
    if (autoMutedRef.current.has(activeId)) {
      autoMutedRef.current.delete(activeId);
      if (!t?.muted) void invoke("nbrowser_mute", { label: label(activeId), muted: false }).catch(() => {});
    }
  }, [activeId]);

  // Memory: 60s attention heartbeat while a tab is active. Each tick flushes
  // the accumulated dwell (keeping the counter running) so a long dwell never
  // waits for a switch-away. When the Even window isn't the key window the
  // dwell clock freezes instead — no attention is counted while the user isn't
  // looking, and nothing spools until focus returns.
  useEffect(() => {
    const iv = window.setInterval(() => {
      const id = activeRef.current;
      const a = id && attentionRef.current[id];
      if (!a) return;
      if (!windowFocused()) {
        attentionRef.current[id] = { ...a, dwellMs: a.dwellMs + (Date.now() - a.since), since: Date.now() };
        return;
      }
      flushAttention(id, true);
    }, ATTENTION_FLUSH_MS);
    return () => window.clearInterval(iv);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Publish the full tab inventory (all spaces, not just the active one) to the
  // bridge, so agents can enumerate (browser_list_tabs) and drive a SPECIFIC tab
  // by its `id` handle — including a background tab or one in another workspace,
  // which stay alive (hidden) and so remain controllable. `id` is the webview
  // label, which is also the handle the bridge returns from browser_open_tab.
  useEffect(() => {
    const inv = tabs.map((t) => ({
      id: label(t.id),
      url: t.url === "about:blank" ? "" : t.url,
      title: tabTitle(t),
      active: t.id === activeId,
      ws: tabWs(t),
      store: ws.storeOf(tabWs(t)),
    }));
    void invoke("bridge_set_tabs", { paneId, json: JSON.stringify(inv) }).catch(() => {});
  }, [tabs, activeId, paneId, ws.workspaces]);

  // Publish the Spaces list too (names + which one is in view), so agents know
  // the workspaces exist, can tell them apart, and can open tabs into a specific
  // one (browser_open_tab { workspace }) — each Space has its own cookies/logins.
  useEffect(() => {
    const spaces = ws.workspaces.map((w) => ({
      id: w.id,
      name: w.name,
      color: w.color,
      active: w.id === ws.activeId,
    }));
    void invoke("bridge_set_spaces", { paneId, json: JSON.stringify(spaces) }).catch(() => {});
  }, [ws.workspaces, ws.activeId, paneId]);

  // Keep every tab's color-scheme in sync with the app's light/dark theme, and
  // restyle any open new-tab dashboard to the freshly-themed URL.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(
    () =>
      onThemeChange((dark) => {
        darkRef.current = dark;
        for (const t of tabsRef.current) {
          if (!hydratedRef.current.has(t.id)) continue;
          applyScheme(label(t.id));
          if (isBlank(t.url) && !isTorTab(t))
            void invoke("nbrowser_navigate", { label: label(t.id), url: newtabUrl(dark) }).catch(() => {});
        }
      }),
    []
  );

  // A full theme change (colors + fonts, not just light/dark) also restyles the
  // new-tab dashboard, whose theme travels in its URL.
  useEffect(
    () =>
      onEngineThemeChange(() => {
        for (const t of tabsRef.current) {
          if (!hydratedRef.current.has(t.id)) continue;
          if (isBlank(t.url) && !isTorTab(t))
            void invoke("nbrowser_navigate", { label: label(t.id), url: newtabUrl(darkRef.current) }).catch(() => {});
        }
      }),
    []
  );

  // Reposition when the active tab, visibility, fullscreen, or the SET of tabs
  // (add/remove/reorder) changes. Deliberately NOT on the whole `tabs` array:
  // layout() reads tabsRef, and a title/url/loading update from the 1.2s info
  // poll must not trigger a native show/hide cycle (that was the content flicker).
  const tabIdsKey = useMemo(() => tabs.map((t) => t.id).join(","), [tabs]);
  // Re-run layout when EITHER pane's maximize state changes: the maximized pane
  // needs its new fullscreen rect, and the other pane must hide (see layout()).
  const maxedPane = useMaximizedBrowser();
  useEffect(() => {
    layout();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId, visible, tabIdsKey, fullscreen, maxedPane]);

  // Keep the active tab's pill in view when the strip overflows: switching,
  // opening, or restoring a tab must never leave the selection scrolled away.
  const stripRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!activeId) return;
    const pill = stripRef.current?.querySelector(
      `[data-tab-id="${CSS.escape(activeId)}"]`
    );
    pill?.scrollIntoView({ inline: "nearest", block: "nearest" });
  }, [activeId, tabIdsKey]);

  // Hide the native webview when its tab shows the error page, and re-show it
  // when the error clears (so the DOM error overlay isn't painted under a live
  // native webview, and retry brings the page back).
  useEffect(() => {
    layout();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loadErrors]);

  // Show the webview the moment the launch splash is fully gone (layout() keeps
  // it hidden until then so it can't cut a dark hole through the splash).
  useEffect(() => {
    return onSplashGone(() => layout());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Orphan reconcile sweep: a native webview can outlive the tab list (a
  // main-webview reload restores an older persisted list; the webviews are
  // window children and survive). Such a webview is invisible and has no tab
  // to control it, but keeps running — and can keep playing audio. Once,
  // shortly after mount (past initial creation/hydration), close any webview
  // carrying THIS pane's label prefix that no tab owns. idFromLabel scopes the
  // sweep to this pane, so "a" never touches "b-tab-*" labels or the apps'.
  useEffect(() => {
    const t = window.setTimeout(() => {
      void invoke<string[]>("nbrowser_labels")
        .then((labels) => {
          const owned = new Set(tabsRef.current.map((x) => label(x.id)));
          for (const lab of labels) {
            if (idFromLabel(lab) !== null && !owned.has(lab)) {
              void invoke("nbrowser_close", { label: lab }).catch(() => {});
            }
          }
        })
        .catch(() => {});
    }, 3000);
    return () => window.clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Raise this pane's active tab to the front of the native z-order on real
  // transitions (shown / active-tab / expanded). Native child webviews layer by
  // add-order and never reorder on show(), so the second browser would otherwise
  // stay under the first where they overlap. De-duped + kept OUT of the resize
  // path (reparent is an async round-trip; spamming it grows wry's webview list).
  const lastRaisedRef = useRef("");
  useEffect(() => {
    if (!visible) return;
    const lab = label(activeRef.current);
    // Key the dedupe on the maximize state too: entering/leaving fullscreen
    // must re-raise even though the label is unchanged, or the other pane
    // (raised more recently on a tab switch) stays in front of it.
    const raiseKey = `${lab}:${fullscreen}`;
    if (!lab || raiseKey === lastRaisedRef.current) return;
    lastRaisedRef.current = raiseKey;
    void invoke("nbrowser_raise", { label: lab }).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeId, visible, fullscreen]);
  useEffect(() => {
    const el = holderRef.current;
    if (!el) return;
    let t: number | undefined;
    const onResize = () => {
      if (t) window.clearTimeout(t);
      t = window.setTimeout(layout, 30);
    };
    const ro = new ResizeObserver(onResize);
    ro.observe(el);
    window.addEventListener("resize", onResize);
    // Drift watcher: the ResizeObserver only fires when the holder RESIZES. A
    // pure move (an ancestor reflow or animation shifting the pane without
    // changing its size) leaves the native webview parked at stale bounds —
    // the random 1px band of underlying content at the pane's edges. Compare
    // the live rect against what layout() last applied and self-heal.
    const drift = window.setInterval(() => {
      if (!visibleRef.current || appliedBoundsRef.current === null) return;
      const r = holderRef.current?.getBoundingClientRect();
      if (!r || r.width <= 1 || r.height <= 1) return;
      const b = deviceBounds(r);
      if (`${b.x},${b.y},${b.w},${b.h}` !== appliedBoundsRef.current) layout();
    }, 700);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onResize);
      window.clearInterval(drift);
      if (t) window.clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // App font zoom -> native page zoom on every tab, then reposition (the app
  // zoom reflows the layout, moving the placeholder).
  useEffect(() => {
    for (const t of tabsRef.current) {
      if (!hydratedRef.current.has(t.id)) continue;
      void invoke("nbrowser_zoom", { label: label(t.id), factor: appZoom * CONTENT_SCALE }).catch(() => {});
    }
    layout();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [appZoom]);

  // The browser's own tab context menu is a DOM overlay too — hide only the
  // webview area it covers, via its measured rect.
  useOverlay(!!menu, menuRef);
  useOverlay(suggOpen, suggRef);

  // Persist groups; prune stale ids / empty groups.
  useEffect(() => {
    try {
      localStorage.setItem(groupsKey, JSON.stringify(groups));
    } catch {
      /* ignore */
    }
  }, [groups]);
  useEffect(() => {
    setGroups((gs) => {
      let changed = false;
      const next = gs
        .map((g) => {
          const ids = g.tabIds.filter((id) => tabs.some((t) => t.id === id));
          if (ids.length !== g.tabIds.length) changed = true;
          return { ...g, tabIds: ids };
        })
        .filter((g) => g.tabIds.length > 0);
      if (next.length !== gs.length) changed = true;
      return changed ? next : gs;
    });
  }, [tabs]);

  function navigate(raw: string) {
    const u = normalizeUrl(raw, isTorId(activeId));
    if (!u) return;
    setAddr(u);
    setSuggOpen(false);
    setSuggIdx(-1);
    void invoke("nbrowser_navigate", { label: label(activeId), url: u }).catch(() => {});
  }

  // Recompute address-bar suggestions from the active workspace's history +
  // bookmarks (Brave-style: best history matches first, then bookmarks).
  function updateSuggestions(q: string) {
    const query = q.trim();
    if (!query) {
      setSugg([]);
      setSuggOpen(false);
      setSuggIdx(-1);
      return;
    }
    const hist: Suggestion[] = suggestHistory(ws.activeId, query, 8).map((v: Visit) => ({
      url: v.url,
      title: v.title,
      kind: "history",
    }));
    const seen = new Set(hist.map((h) => h.url));
    const lc = query.toLowerCase();
    const bms: Suggestion[] = wsBookmarks
      .filter((b) => !seen.has(b.url) && `${b.title} ${b.url}`.toLowerCase().includes(lc))
      .slice(0, 4)
      .map((b) => ({ url: b.url, title: b.title, kind: "bookmark" }));
    const list = [...hist, ...bms].slice(0, 8);
    setSugg(list);
    setSuggOpen(list.length > 0);
    setSuggIdx(-1);
  }

  function chooseSuggestion(url: string) {
    setSuggOpen(false);
    setSuggIdx(-1);
    setAddr(url);
    void invoke("nbrowser_navigate", { label: label(activeId), url }).catch(() => {});
    addrRef.current?.blur();
  }
  const evalActive = (js: string) =>
    void invoke("nbrowser_eval", { label: label(activeId), js }).catch(() => {});

  // Native reload; `hard` refetches everything from the network, skipping the
  // cache (Cmd/Ctrl+Shift+R, or Shift-click on the reload button).
  const reloadTab = (id: string, hard = false) => {
    if (!id) return;
    setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, loading: true } : t)));
    void invoke("nbrowser_reload", { label: label(id), hard }).catch(() => {});
  };

  async function newTab() {
    const wsId = ws.activeId;
    const id = "t" + ++seqRef.current;
    await createTab(id, "about:blank", ws.storeOf(wsId));
    setTabs((ts) => [...ts, { id, title: "", url: "about:blank", ws: wsId }]);
    setActiveId(id);
    setAddr("");
    // Focus the address bar so the user can type a destination right away
    // (onFocus selects any text). Next frame, after the input has re-rendered.
    requestAnimationFrame(() => addrRef.current?.focus());
  }

  // The active space now lives in a shared store driven from the top-bar Spaces
  // picker; switching it just updates that store and the effect below reacts.
  const switchWorkspace = (wsId: string) => ws.setActive(wsId);

  // React to space changes (from the top-bar picker, an import, etc.): activate
  // the space's last-used (or first) tab, or open a fresh one if it has none.
  // Other spaces' webviews stay alive but hidden, so logins persist per space.
  const prevWsRef = useRef(ws.activeId);
  useEffect(() => {
    if (ws.activeId === prevWsRef.current) return;
    prevWsRef.current = ws.activeId;
    const wsId = ws.activeId;
    const cur = tabsRef.current.find((t) => t.id === activeRef.current);
    if (cur && tabWs(cur) === wsId) return; // already on a tab in this space
    const inWs = tabsRef.current.filter((t) => tabWs(t) === wsId);
    if (inWs.length) {
      const last = lastTabPerWs.current[wsId];
      const t = inWs.find((x) => x.id === last) ?? inWs[0];
      void ensureTab(t.id);
      setActiveId(t.id);
      setAddr(t.url !== "about:blank" ? t.url : "");
    } else {
      const id = "t" + ++seqRef.current;
      void createTab(id, "about:blank", ws.storeOf(wsId));
      setTabs((tss) => [...tss, { id, title: "", url: "about:blank", ws: wsId }]);
      setActiveId(id);
      setAddr("");
    }
    // Catch-up sweep: the poll skips other Spaces, so refresh this Space's
    // titles (and drain any stashed popups) immediately on switch.
    for (const t of tabsRef.current) if (tabWs(t) === wsId && hydratedRef.current.has(t.id)) void invoke("nbrowser_info", { label: label(t.id) }).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ws.activeId]);

  // A Space was deleted (workspaces.remove broadcasts this): tear down and forget
  // its tabs and groups in this pane. The webviews must be CLOSED natively, not
  // hidden, so nothing keeps running in the background. History and bookmarks are
  // purged by their own modules listening to the same event.
  useEffect(() => {
    const onSpaceRemoved = (e: Event) => {
      const wsId = (e as CustomEvent<string>).detail;
      if (!wsId || wsId === DEFAULT_WS_ID) return;
      const doomed = tabsRef.current.filter((t) => tabWs(t) === wsId);
      for (const t of doomed) {
        autoMutedRef.current.delete(t.id);
        markDehydrated(t.id);
        void invoke("nbrowser_close", { label: label(t.id) }).catch(() => {});
      }
      if (doomed.length) setTabs((ts) => ts.filter((t) => tabWs(t) !== wsId));
      setGroups((gs) => gs.filter((g) => (g.ws ?? DEFAULT_WS_ID) !== wsId));
      // If a now-deleted tab was active, move off it so the pane never points at a
      // torn-down webview. The Spaces picker also switches the active Space to
      // Default on delete, and that effect then picks the right tab; this is just
      // the immediate safety net.
      if (doomed.some((t) => t.id === activeRef.current)) {
        const survivor = tabsRef.current.find((t) => tabWs(t) !== wsId);
        if (survivor) {
          setActiveId(survivor.id);
          setAddr(survivor.url !== "about:blank" ? survivor.url : "");
        }
      }
    };
    window.addEventListener("even:browser-space-removed", onSpaceRemoved as EventListener);
    return () => window.removeEventListener("even:browser-space-removed", onSpaceRemoved as EventListener);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The top-bar Spaces picker triggers "Import from Chrome" for THIS pane by event.
  useEffect(() => {
    const onImport = (e: Event) => {
      if ((e as CustomEvent<string>).detail === paneId) setImportOpen(true);
    };
    window.addEventListener("even:browser-import-chrome", onImport as EventListener);
    return () => window.removeEventListener("even:browser-import-chrome", onImport as EventListener);
  }, [paneId]);
  async function closeTab(id: string) {
    const closing = tabs.find((t) => t.id === id);
    if (!closing) return;
    clearLoadError(id); // drop any pending watchdog / error page for this tab
    markDehydrated(id);
    pendingTorRef.current.delete(id);
    setTorErrors((er) => dropKey(er, id));
    setTorBlocked((b) => dropKey(b, id));
    const wsId = tabWs(closing);
    const lab = label(id);
    // nbrowser_close stops media natively (mute + pause) before tearing the webview
    // down — close() alone can leave audio playing in the orphaned content process,
    // and eval'ing a "pause everything" script into a child webview is unreliable.
    void invoke("nbrowser_close", { label: lab }).catch(() => {});

    const next = tabs.filter((t) => t.id !== id);
    // Tabs remaining IN THE SAME space — a space must always have at least one
    // tab, so closing the last one in it leaves a fresh "New tab".
    const sameWs = next.filter((t) => tabWs(t) === wsId);
    if (!sameWs.length) {
      const nid = "t" + ++seqRef.current;
      await createTab(nid, "about:blank", ws.storeOf(wsId));
      setTabs([...next, { id: nid, title: "", url: "about:blank", ws: wsId }]);
      if (activeId === id) {
        setActiveId(nid);
        setAddr("");
        requestAnimationFrame(() => addrRef.current?.focus());
      }
      return;
    }

    setTabs(next);
    if (activeId === id) {
      // Active tab closed → focus a neighbor IN THE SAME space + sync the bar.
      const wsTabs = tabs.filter((t) => tabWs(t) === wsId);
      const i = wsTabs.findIndex((t) => t.id === id);
      const nt = sameWs[Math.min(i, sameWs.length - 1)] ?? sameWs[sameWs.length - 1];
      setActiveId(nt.id);
      setAddr(nt.url !== "about:blank" ? nt.url : "");
    }
  }
  function selectTab(id: string) {
    void ensureTab(id);
    setActiveId(id);
    const t = tabs.find((x) => x.id === id);
    setAddr(t && t.url !== "about:blank" ? t.url : "");
  }

  const setMuted = (id: string, muted: boolean) => {
    autoMutedRef.current.delete(id); // an explicit toggle takes over from restore-mute
    setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, muted } : t)));
    void invoke("nbrowser_mute", { label: label(id), muted }).catch(() => {});
  };

  const openExternal = () => {
    const u = tabs.find((t) => t.id === activeId)?.url;
    if (u && u !== "about:blank") void invoke("nbrowser_open_external", { url: u }).catch(() => {});
  };

  // Keyboard shortcuts the browser owns (only while the pane is visible). A ref
  // keeps the single subscription pointing at the latest closures (fresh tabs).
  const scRef = useRef<(id: string) => void>(() => {});
  scRef.current = (id: string) => {
    // Only the visible, focused browser acts — otherwise a shortcut would fire
    // in both side-by-side browsers at once.
    if (!visibleRef.current || !isFocusedBrowser(paneId)) return;
    // Behind the assistant: Cmd+W there must not close a tab nobody sees.
    if (getMode() === "assistant") return;
    const menu = (ui: string) => paneRef.current?.querySelector<HTMLElement>(`[data-even-ui="${ui}"]`)?.click();
    const ts = tabsRef.current;
    const act = activeRef.current;
    const idx = ts.findIndex((t) => t.id === act);
    switch (id) {
      case "browser-new-tab": void newTab(); break;
      case "browser-close-tab": if (act) void closeTab(act); break;
      case "browser-next-tab": if (idx >= 0 && ts.length > 1) selectTab(ts[(idx + 1) % ts.length].id); break;
      case "browser-prev-tab": if (idx >= 0 && ts.length > 1) selectTab(ts[(idx - 1 + ts.length) % ts.length].id); break;
      case "browser-back": evalActive("history.back()"); break;
      case "browser-forward": evalActive("history.forward()"); break;
      case "browser-reload": if (act) reloadTab(act); break;
      case "browser-hard-reload": if (act) reloadTab(act, true); break;
      case "browser-fullscreen": onToggleFullscreen(); break;
      case "browser-address": addrRef.current?.focus(); break;
      case "browser-bookmark": if (activeTab && canBookmark) toggleBookmark(ws.activeId, activeUrl, tabTitle(activeTab)); break;
      case "browser-bookmarks":
      case "browser-history":
      case "browser-downloads": menu(id); break;
      case "browser-split": setSplitOn(!splitOn); break;
      case "browser-external": openExternal(); break;
      case "browser-pip": evalActive(DETACH_VIDEO); break;
    }
  };
  useEffect(() => onShortcut((id) => scRef.current(id)), []);

  // Group ops.
  const groupOf = (tabId: string) => groups.find((g) => g.tabIds.includes(tabId));
  function newGroupFromTab(tabId: string) {
    const id = "g" + ++seqRef.current;
    setGroups((gs) => [
      ...gs.map((g) => ({ ...g, tabIds: g.tabIds.filter((t) => t !== tabId) })),
      { id, name: "Group", color: GROUP_COLORS[gs.length % GROUP_COLORS.length], tabIds: [tabId], collapsed: false, ws: ws.activeId },
    ]);
    setEditGroup(id);
  }
  function addToGroup(tabId: string, groupId: string) {
    setGroups((gs) =>
      gs.map((g) =>
        g.id === groupId
          ? { ...g, tabIds: [...g.tabIds.filter((t) => t !== tabId), tabId] }
          : { ...g, tabIds: g.tabIds.filter((t) => t !== tabId) }
      )
    );
  }
  const removeFromGroup = (tabId: string) =>
    setGroups((gs) => gs.map((g) => ({ ...g, tabIds: g.tabIds.filter((t) => t !== tabId) })).filter((g) => g.tabIds.length));
  const toggleCollapse = (gid: string) =>
    setGroups((gs) => gs.map((g) => (g.id === gid ? { ...g, collapsed: !g.collapsed } : g)));
  const renameGroup = (gid: string, name: string) =>
    setGroups((gs) => gs.map((g) => (g.id === gid ? { ...g, name: name || "Group" } : g)));

  // Only the active workspace's tabs/groups show in the strip; other
  // workspaces' webviews stay alive but hidden (layout shows only the active tab).
  const visibleGroups = groups.filter((g) => (g.ws ?? DEFAULT_WS_ID) === ws.activeId);
  const ungrouped = tabs.filter((t) => tabWs(t) === ws.activeId && !groupOf(t.id));

  const activeTab = tabs.find((t) => t.id === activeId);
  const activeUrl = activeTab?.url || "";
  const activeTor = !!activeTab && torWsIds.has(tabWs(activeTab));
  const canBookmark = !!activeUrl && activeUrl !== "about:blank" && /^https?:\/\//i.test(activeUrl);
  const pageBookmarked = wsBookmarks.some((b) => b.url === activeUrl);

  // Shared props for a tab pill (module-scope TabPill keeps a stable identity so
  // tabs don't remount on every render — see the flicker fix).
  const tabPillProps = (t: Tab) => ({
    tor: isTorTab(t),
    active: t.id === activeId,
    dormant: !hydrated.has(t.id),
    onSelect: () => selectTab(t.id),
    onContextMenu: (e: ReactMouseEvent) => {
      e.preventDefault();
      setMenu({ tabId: t.id, x: e.clientX, y: e.clientY });
    },
    onClose: () => void closeTab(t.id),
    onUnmute: () => setMuted(t.id, false),
  });

  return (
    <div
      ref={paneRef}
      className="flex h-full w-full flex-col bg-card"
      onMouseDownCapture={() => setFocusedBrowser(paneId)}
    >
      {/* tab strip */}
      <div className="flex h-8 shrink-0 items-end gap-1 border-b border-border bg-sidebar px-1.5">
        {/* the Spaces picker lives in the top bar now — only tabs are here */}
        <div
          ref={stripRef}
          className="flex h-8 min-w-0 flex-1 items-end gap-1 overflow-x-auto"
          style={{ scrollbarWidth: "none" }}
        >
        {visibleGroups.map((g) => {
          const members = tabs.filter((t) => g.tabIds.includes(t.id));
          if (!members.length) return null;
          return (
            <div key={g.id} className="flex shrink-0 items-end gap-1">
              <button
                onClick={() => editGroup !== g.id && toggleCollapse(g.id)}
                onDoubleClick={() => setEditGroup(g.id)}
                title="Click to collapse · double-click to rename"
                className="mb-0.5 flex h-6 shrink-0 items-center gap-1 rounded px-1.5 text-[10px] font-medium"
                style={{ backgroundColor: g.color + "33", color: g.color }}
              >
                <span className="h-2 w-2 shrink-0 rounded-full" style={{ backgroundColor: g.color }} />
                {editGroup === g.id ? (
                  <input
                    autoFocus
                    defaultValue={g.name}
                    onFocus={(e) => e.target.select()}
                    onBlur={(e) => {
                      renameGroup(g.id, e.target.value.trim());
                      setEditGroup(null);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                      else if (e.key === "Escape") setEditGroup(null);
                      e.stopPropagation();
                    }}
                    onMouseDown={(e) => e.stopPropagation()}
                    onClick={(e) => e.stopPropagation()}
                    className="w-20 bg-transparent outline-none"
                    style={{ color: g.color }}
                  />
                ) : (
                  <span>
                    {g.name}
                    {g.collapsed ? ` (${members.length})` : ""}
                  </span>
                )}
              </button>
              {!g.collapsed &&
                members.map((t) => <TabPill key={t.id} t={t} color={g.color} {...tabPillProps(t)} />)}
            </div>
          );
        })}
        {ungrouped.map((t) => (
          <TabPill key={t.id} t={t} {...tabPillProps(t)} />
        ))}
        <button
          onClick={() => void newTab()}
          title={withCombo("New tab", "browser-new-tab")}
          className="mb-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background hover:text-foreground"
        >
          <Icon icon={Icons.fontPlus} size={13} />
        </button>
        </div>
      </div>

      {/* toolbar */}
      <div className="flex h-9 shrink-0 items-center gap-1 border-b border-border px-1.5">
        <button onClick={() => evalActive("history.back()")} title={withCombo("Back", "browser-back")} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
          <Icon icon={Icons.back} size={15} />
        </button>
        <button onClick={() => evalActive("history.forward()")} title={withCombo("Forward", "browser-forward")} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
          <Icon icon={Icons.forward} size={15} />
        </button>
        <button
          onClick={(e) => reloadTab(activeId, e.shiftKey)}
          title={hardReloadHint()}
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.reload} size={15} className={activeTab?.loading ? "animate-spin" : undefined} />
        </button>
        <AdblockShield url={activeUrl} onSiteChange={() => reloadTab(activeId)} />
        <form
          className="relative flex min-w-0 flex-1"
          onSubmit={(e) => {
            e.preventDefault();
            navigate(addr);
            (document.activeElement as HTMLElement | null)?.blur();
          }}
        >
          <input
            ref={addrRef}
            value={addr}
            onChange={(e) => {
              setAddr(e.target.value);
              updateSuggestions(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" && suggOpen) {
                e.preventDefault();
                setSuggIdx((i) => Math.min(i + 1, sugg.length - 1));
              } else if (e.key === "ArrowUp" && suggOpen) {
                e.preventDefault();
                setSuggIdx((i) => Math.max(i - 1, -1));
              } else if (e.key === "Enter" && suggOpen && suggIdx >= 0) {
                e.preventDefault();
                chooseSuggestion(sugg[suggIdx].url);
              } else if (e.key === "Escape") {
                setSuggOpen(false);
                setSuggIdx(-1);
              }
            }}
            onFocus={(e) => {
              urlSel.current = true;
              editingRef.current = true;
              e.currentTarget.select();
              updateSuggestions(e.currentTarget.value);
            }}
            onMouseUp={(e) => {
              if (urlSel.current) {
                e.preventDefault();
                urlSel.current = false;
              }
            }}
            onBlur={() => {
              urlSel.current = false;
              editingRef.current = false;
              window.setTimeout(() => setSuggOpen(false), 120);
            }}
            spellCheck={false}
            placeholder={activeTor ? "Search with DuckDuckGo or enter address (Tor)" : "Search or enter address"}
            className="h-6 w-full min-w-0 rounded border border-transparent bg-background pl-2 pr-7 text-[11px] text-foreground/90 outline-none focus:border-border"
          />
          {/* Bookmark THIS page: a star inside the address bar (the action),
              distinct from the bookmarks-list ribbon icon in the toolbar. */}
          {canBookmark && (
            <button
              type="button"
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                if (activeTab) toggleBookmark(ws.activeId, activeUrl, tabTitle(activeTab));
              }}
              title={withCombo(pageBookmarked ? "Remove bookmark" : "Bookmark this page", "browser-bookmark")}
              className={cn(
                "absolute right-1 top-1/2 -translate-y-1/2 rounded p-0.5 hover:bg-accent",
                pageBookmarked ? "text-primary" : "text-muted-foreground hover:text-foreground"
              )}
            >
              <Icon icon={Icons.star} size={13} />
            </button>
          )}
          {suggOpen && (
            <div
              ref={suggRef}
              className="absolute left-0 right-0 top-full z-50 mt-1 overflow-hidden rounded-md border border-border bg-popover shadow-2xl"
            >
              {sugg.map((s, i) => (
                <button
                  type="button"
                  key={s.kind + s.url}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    chooseSuggestion(s.url);
                  }}
                  onMouseEnter={() => setSuggIdx(i)}
                  className={cn(
                    "flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-[12px]",
                    i === suggIdx ? "bg-accent" : "hover:bg-accent/50"
                  )}
                >
                  <Icon
                    icon={s.kind === "bookmark" ? Icons.bookmark : Icons.sessions}
                    size={12}
                    className="shrink-0 text-muted-foreground"
                  />
                  <span className="min-w-0 flex-1 truncate text-foreground/90">{s.title || hostOf(s.url)}</span>
                  <span className="ml-2 max-w-[45%] shrink-0 truncate text-[10px] text-muted-foreground">
                    {hostOf(s.url)}
                  </span>
                </button>
              ))}
            </div>
          )}
        </form>
        {pwAccounts.length > 0 && (
          <div className="relative">
            <button
              onClick={() => {
                setPwError("");
                setPwOpen((v) => !v);
              }}
              title="Saved logins for this site"
              className="rounded p-1 text-primary hover:bg-accent"
            >
              <Icon icon={Icons.key} size={15} />
            </button>
            {pwOpen && (
              <div
                ref={pwRef}
                className="absolute right-0 top-full z-50 mt-1 min-w-44 overflow-hidden rounded-md border border-border bg-popover py-1 shadow-2xl"
              >
                <div className="px-2.5 py-1 text-[11px] text-muted-foreground">
                  Fill login
                </div>
                {pwAccounts.map((u) => (
                  <button
                    key={u}
                    onClick={() => fillPassword(u)}
                    className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-[12px] hover:bg-accent"
                  >
                    <Icon icon={Icons.key} size={12} className="shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate text-foreground/90">{u}</span>
                  </button>
                ))}
                {pwError && (
                  <div role="alert" className="max-w-64 px-2.5 py-1.5 text-[11px] text-destructive">
                    {pwError}
                  </div>
                )}
              </div>
            )}
          </div>
        )}
        <BookmarksMenu wsId={ws.activeId} onOpen={(url) => openPopupRef.current(url)} />
        <HistoryMenu wsId={ws.activeId} onOpen={(url) => openPopupRef.current(url)} />
        <DownloadsMenu />
        <button
          onClick={openExternal}
          title="Open in system browser (for passkeys / sign-in)"
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.openExternal} size={15} />
        </button>
        <button
          onClick={() => setSplitOn(!splitOn)}
          title={withCombo(splitOn ? "Close the second browser" : "Split: open a second browser", "browser-split")}
          className={
            "rounded p-1 hover:bg-accent " +
            (splitOn ? "text-primary" : "text-muted-foreground hover:text-foreground")
          }
        >
          <Icon icon={Icons.splitLR} size={15} />
        </button>
        <button
          onClick={onToggleFullscreen}
          title={withCombo(fullscreen ? "Exit fullscreen" : "Fullscreen", "browser-fullscreen")}
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={fullscreen ? Icons.minimize : Icons.maximize} size={15} />
        </button>
        <button
          onClick={() => evalActive(DETACH_VIDEO)}
          title="Detach video (Picture-in-Picture)"
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.external} size={15} />
        </button>
      </div>

      {/* Tor Space: what's on, connection state, circuit / identity actions */}
      {activeTor && (
        <TorBar
          canNewCircuit={hydrated.has(activeId)}
          blocked={torBlocked[activeId]}
          onDismissBlocked={() => setTorBlocked((b) => dropKey(b, activeId))}
          onNewCircuit={() => {
            const id = activeId;
            setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, loading: true } : t)));
            void torNewCircuit(label(id)).catch(() => {});
          }}
          onNewIdentity={() => void torNewIdentity().catch(() => {})}
        />
      )}

      {/* Save password: a login was just submitted in this tab. The password
          stays in the backend; this shows the site and username only. */}
      {pwOffers[activeId] && (
        <div className="flex shrink-0 items-center gap-2 border-b border-border bg-popover px-3 py-2 text-[12px]">
          <Icon icon={Icons.key} size={14} className="shrink-0 text-primary" />
          <span className="min-w-0 flex-1 truncate text-foreground/90">
            {pwOffers[activeId].update ? "Update the saved password for " : "Save the password for "}
            <span className="font-medium">{pwOffers[activeId].username}</span> on {pwOffers[activeId].host}?
          </span>
          <button
            onClick={() => answerPwOffer(activeId, "save")}
            data-even-ui="pw-save"
            className="shrink-0 rounded-md bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:bg-primary/90"
          >
            {pwOffers[activeId].update ? "Update" : "Save"}
          </button>
          {!pwOffers[activeId].update && (
            <button
              onClick={() => answerPwOffer(activeId, "never")}
            data-even-ui="pw-never"
              className="shrink-0 rounded-md px-2 py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              Never for this site
            </button>
          )}
          <button
            onClick={() => answerPwOffer(activeId, "dismiss")}
            data-even-ui="pw-dismiss"
            title="Not now"
            className="shrink-0 rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={12} />
          </button>
        </div>
      )}

      {/* Guided card fill: the user clicks each box on the page. */}
      <GuidedFillBar label={label(activeId)} />

      {/* Passkey handoff: the site asked to sign in with a passkey Even does
          not hold (one saved in iCloud Keychain by Safari, say). Offer the
          system browser; new passkeys created here live in Even. A bar above
          the page, not over it: the native webview paints over any DOM in the
          holder. */}
      {passkeyTabs[activeId] && !!activeUrl && activeUrl !== "about:blank" && (
        <div className="flex shrink-0 items-center gap-2 border-b border-border bg-popover px-3 py-2 text-[12px]">
          <Icon icon={Icons.key} size={14} className="shrink-0 text-primary" />
          <span className="min-w-0 flex-1 text-foreground/90">
            No Even passkey for this site yet. Use a passkey from iCloud Keychain in your system browser, or sign in another way and create one here.
          </span>
          <button
            onClick={() => void invoke("nbrowser_open_external", { url: activeUrl }).catch(() => {})}
            className="shrink-0 rounded-md bg-primary px-2.5 py-1 text-[11px] font-medium text-primary-foreground hover:bg-primary/90"
          >
            Open in system browser
          </button>
          <button
            onClick={() => {
              dismissedPasskey.current.add(activeId);
              setPasskeyTabs((p) => {
                const n = { ...p };
                delete n[activeId];
                return n;
              });
            }}
            title="Dismiss"
            className="shrink-0 rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={12} />
          </button>
        </div>
      )}
      {/* the native webview floats over this placeholder; while a popup covers
          the browser we show a frozen snapshot here instead of a blank area */}
      {/* Transparent placeholder: when a dropdown hides the native webview and the
          freeze snapshot isn't showing, the area is see-through (the app surface
          behind) instead of an opaque dark slab. The frozen <img> still covers it
          when a snapshot is available. */}
      <div ref={holderRef} className="relative min-h-0 flex-1 overflow-hidden">
        {/* Rendered at its CAPTURED size, anchored top-left (the holder clips
            it) — stretching it to the live holder distorts the page while a
            divider drag reshapes the pane frame by frame. */}
        {snap && (
          <img
            src={snap.url}
            alt=""
            draggable={false}
            style={{ width: snap.w, height: snap.h }}
            className="pointer-events-none absolute left-0 top-0 max-w-none"
          />
        )}
        {/* Tor tab not open yet: waiting for tor to bootstrap, or it can't be. */}
        {activeTor && !hydrated.has(activeId) && <TorWaiting error={torErrors[activeId]} />}
        {/* Failed-load page: shown when a navigation never commits (bad host,
            connection refused, invalid URL). The native webview is hidden for
            this tab (layout()), so this DOM page is visible and fully themed. */}
        {loadErrors[activeId] && (
          <div className="absolute inset-0 z-10 flex flex-col items-center justify-center gap-3 bg-background px-8 text-center">
            <div className="flex h-14 w-14 items-center justify-center rounded-full bg-muted">
              <Icon icon={Icons.globe} size={26} className="text-muted-foreground/60" />
            </div>
            <div className="text-sm font-medium text-foreground">This site can&apos;t be reached</div>
            <div className="max-w-lg break-all font-mono text-[11px] text-muted-foreground">
              {loadErrors[activeId]}
            </div>
            <div className="max-w-md text-[12px] leading-relaxed text-muted-foreground/80">
              {loadErrorDescs[activeId] ||
                "The page might be down, the address might be wrong, or you might be offline. Check the URL and try again."}
            </div>
            <div className="flex items-center gap-2 pt-1">
              <button
                onClick={() => retryLoad(activeId)}
                className="rounded-md bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90"
              >
                Retry
              </button>
              <button
                onClick={() =>
                  void invoke("nbrowser_open_external", { url: loadErrors[activeId] }).catch(() => {})
                }
                className="rounded-md border border-border px-3 py-1.5 text-[12px] hover:bg-accent"
              >
                Open in system browser
              </button>
            </div>
          </div>
        )}
      </div>

      {/* tab context menu */}
      {menu && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setMenu(null)} />
          <div
            ref={menuRef}
            className="fixed z-50 min-w-40 overflow-hidden rounded border border-border bg-popover py-1 text-[11px] text-popover-foreground shadow-xl"
            style={{ top: menu.y, left: menu.x }}
          >
            <button
              className="flex w-full items-center gap-2 px-3 py-1 hover:bg-accent"
              onMouseDown={() => {
                setMuted(menu.tabId, !tabs.find((t) => t.id === menu.tabId)?.muted);
                setMenu(null);
              }}
            >
              <Icon icon={Icons.mute} size={12} />
              {tabs.find((t) => t.id === menu.tabId)?.muted ? "Unmute tab" : "Mute tab"}
            </button>
            <div className="my-1 border-t border-border" />
            <button className="flex w-full items-center px-3 py-1 hover:bg-accent" onMouseDown={() => { newGroupFromTab(menu.tabId); setMenu(null); }}>
              New group
            </button>
            {visibleGroups.map((g) => (
              <button key={g.id} className="flex w-full items-center gap-2 px-3 py-1 hover:bg-accent" onMouseDown={() => { addToGroup(menu.tabId, g.id); setMenu(null); }}>
                <span className="h-2 w-2 rounded-full" style={{ backgroundColor: g.color }} />
                Move to {g.name}
              </button>
            ))}
            {groupOf(menu.tabId) && (
              <button className="flex w-full items-center px-3 py-1 hover:bg-accent" onMouseDown={() => { removeFromGroup(menu.tabId); setMenu(null); }}>
                Remove from group
              </button>
            )}
            <div className="my-1 border-t border-border" />
            <button className="flex w-full items-center px-3 py-1 text-destructive hover:bg-accent" onMouseDown={() => { void closeTab(menu.tabId); setMenu(null); }}>
              Close tab
            </button>
          </div>
        </>
      )}

      {importOpen && (
        <ImportChromeDialog
          onClose={() => setImportOpen(false)}
          onImport={async (p) => {
            const w = ws.create(`${p.browser} ${p.name}`.trim(), { source: `${p.browser}:${p.dir}` });
            try {
              const r = await invoke<{
                bookmarks: { url: string; title: string }[];
                history: { url: string; title: string }[];
              }>("browser_import", { browser: p.browser, profileDir: p.dir, storeId: w.storeId });
              importBookmarks(w.id, r.bookmarks);
              importHistory(w.id, r.history);
            } catch {
              /* import backend unavailable / failed — the workspace is still created */
            }
            switchWorkspace(w.id);
          }}
        />
      )}
    </div>
  );
}
