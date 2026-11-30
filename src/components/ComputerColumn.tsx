import { useEffect, useRef, useState } from "react";
import RFB from "@novnc/novnc/core/rfb.js";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { IntegrationLogo } from "@/integrations/logos";
import { cn } from "@/lib/utils";
import { runInNewTerminal } from "@/lib/terminal";
import {
  useComputers,
  computersDisplay,
  computersStart,
  computersStop,
  computersShellCommand,
  computersSetScale,
  computersSetZoom,
  computersFitDisplay,
  computersInput,
  computersRotate,
  refreshComputers,
  stepLabel,
  type Computer,
} from "@/integrations/computers/useComputers";

const ACT =
  "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40";

// Zoom steps for the computer's screen. Zoom renders the guest at a smaller
// (zoom in) or larger (zoom out) resolution, then fills the pane with it, so
// everything inside the computer gets bigger or smaller. Saved per computer.
const ZOOMS = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3];
const nextZoom = (z: number, dir: 1 | -1) =>
  dir > 0 ? (ZOOMS.find((s) => s > z + 0.001) ?? ZOOMS[ZOOMS.length - 1]) : ([...ZOOMS].reverse().find((s) => s < z - 0.001) ?? ZOOMS[0]);

// Split view: show two open computers at once, side by side ("lr") or stacked
// ("tb"). Saved for next launch, like the browser's split.
type SplitMode = "off" | "lr" | "tb";
const SPLIT_KEY = "even.computers.split.v1";
const SECOND_KEY = "even.computers.second";
const load = (k: string) => {
  try {
    return localStorage.getItem(k) || "";
  } catch {
    return "";
  }
};
const save = (k: string, v: string) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* ignore */
  }
};

// The Computer column: one tab per open virtual computer, each showing its live
// screen through noVNC (QEMU serves VNC over a localhost websocket). Keyboard
// and mouse go straight to the guest while the screen has focus. Agents see and
// drive the same screen through the even_computer_* tools. With split on, two
// computers show at once; clicking a tab puts it in the half last clicked.
export function ComputerColumn({
  openIds,
  activeId,
  onActivate,
  onCloseTab,
  onClose,
}: {
  openIds: string[];
  activeId?: string;
  onActivate: (id: string) => void;
  onCloseTab: (id: string) => void;
  onClose: () => void;
}) {
  const { computers } = useComputers(true);
  const byId = new Map(computers.map((c) => [c.id, c]));
  const tabs = openIds.filter((id) => byId.has(id) || computers.length === 0);
  // Optimistic zoom per computer until the saved value comes back in the poll.
  const [zoomOverride, setZoomOverride] = useState<Record<string, number>>({});
  const zoomOf = (c: Computer) => zoomOverride[c.id] ?? (c.zoom > 0 ? c.zoom : 1);
  const setZoom = (c: Computer, z: number) => {
    const v = Math.round(z * 100) / 100;
    setZoomOverride((m) => ({ ...m, [c.id]: v }));
    computersSetZoom(c.id, v).catch(() => {});
  };

  const [split, setSplitState] = useState<SplitMode>(() => {
    const v = load(SPLIT_KEY);
    return v === "lr" || v === "tb" ? v : "off";
  });
  const setSplit = (m: SplitMode) => {
    setSplitState(m);
    save(SPLIT_KEY, m);
    if (m === "off") setFocus("a");
  };
  const [secondPick, setSecondPick] = useState(() => load(SECOND_KEY));
  const [focus, setFocus] = useState<"a" | "b">("a");
  const splitOn = split !== "off" && tabs.length > 1;
  // The second half shows the picked computer, or else the next open tab, never
  // the same computer as the first half (one screen per computer).
  const secondId = splitOn
    ? secondPick && secondPick !== activeId && tabs.includes(secondPick)
      ? secondPick
      : tabs.find((id) => id !== activeId)
    : undefined;
  const pickTab = (id: string) => {
    if (!splitOn) return onActivate(id);
    if (focus === "b") {
      if (id === activeId) {
        // Swap the halves.
        if (secondId) onActivate(secondId);
      }
      setSecondPick(id);
      save(SECOND_KEY, id);
    } else {
      if (id === secondId && activeId) {
        setSecondPick(activeId);
        save(SECOND_KEY, activeId);
      }
      onActivate(id);
    }
  };
  const a = activeId ? byId.get(activeId) : undefined;
  const b = secondId ? byId.get(secondId) : undefined;

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden bg-background">
      <div className="flex items-center gap-1 border-b border-border/40 px-2 py-1 text-[11px]">
        <IntegrationLogo id="computers" size={14} className="mr-1 shrink-0" />
        <div className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          {tabs.map((id) => {
            const c = byId.get(id);
            const shown = id === activeId || id === secondId;
            return (
              <div
                key={id}
                className={cn(
                  "group/tab flex shrink-0 items-center gap-1 rounded px-2 py-0.5",
                  shown ? "bg-accent text-foreground" : "text-muted-foreground hover:bg-accent/50"
                )}
              >
                <button className="flex items-center gap-1.5" onClick={() => pickTab(id)}>
                  <span
                    className={cn(
                      "h-1.5 w-1.5 rounded-full",
                      !c?.running ? "bg-muted-foreground/40" : c.phase === "ready" ? "bg-success" : "bg-warning"
                    )}
                  />
                  <span className="max-w-[140px] truncate">{c?.name ?? id}</span>
                </button>
                <button
                  className="rounded opacity-50 hover:opacity-100"
                  title="Close tab (the computer keeps running)"
                  onClick={() => onCloseTab(id)}
                >
                  <Icon icon={Icons.close} className="size-3" />
                </button>
              </div>
            );
          })}
        </div>
        {!splitOn && a && <Actions computer={a} zoomOf={zoomOf} setZoom={setZoom} />}
        {tabs.length > 1 && (
          <>
            {split !== "off" && (
              <button
                className={ACT}
                title={split === "lr" ? "Stack the two computers" : "Put the two computers side by side"}
                onClick={() => setSplit(split === "lr" ? "tb" : "lr")}
              >
                <Icon icon={split === "lr" ? Icons.splitTB : Icons.splitLR} className="size-3.5" />
              </button>
            )}
            <button
              className={cn(ACT, split !== "off" && "text-primary")}
              title={split !== "off" ? "Show one computer" : "Split: show two computers at once"}
              onClick={() => setSplit(split === "off" ? "lr" : "off")}
            >
              <Icon icon={Icons.splitLR} className="size-3.5" />
            </button>
          </>
        )}
        <button type="button" onClick={onClose} className={ACT} title="Close">
          <Icon icon={Icons.close} className="size-3.5" />
        </button>
      </div>
      <div className={cn("relative flex min-h-0 flex-1", split === "tb" ? "flex-col" : "flex-row")}>
        {!splitOn ? (
          <View computer={a} zoom={a ? zoomOf(a) : 1} />
        ) : (
          (["a", "b"] as const).map((half) => {
            const c = half === "a" ? a : b;
            return (
              <div
                key={half}
                onPointerDownCapture={() => setFocus(half)}
                className={cn(
                  "flex min-h-0 min-w-0 flex-1 flex-col",
                  half === "b" && (split === "tb" ? "border-t" : "border-l"),
                  "border-border/60"
                )}
              >
                <div
                  className={cn(
                    "flex items-center gap-1 border-b px-2 py-0.5 text-[11px]",
                    focus === half ? "border-primary/50 text-foreground" : "border-border/40 text-muted-foreground"
                  )}
                >
                  <span className="min-w-0 flex-1 truncate">{c?.name ?? "No computer"}</span>
                  {c && <Actions computer={c} zoomOf={zoomOf} setZoom={setZoom} />}
                </div>
                <View computer={c} zoom={c ? zoomOf(c) : 1} />
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

// The per-computer controls: Back/Home for phones; zoom, Ctrl+Alt+Del and a
// shell for desktops; shut down for both.
function Actions({
  computer: c,
  zoomOf,
  setZoom,
}: {
  computer: Computer;
  zoomOf: (c: Computer) => number;
  setZoom: (c: Computer, z: number) => void;
}) {
  const [busy, setBusy] = useState(false);
  const stop = async () => {
    setBusy(true);
    try {
      await computersStop(c.id);
    } catch {
      /* status shows the outcome */
    } finally {
      setBusy(false);
      refreshComputers();
    }
  };
  if (!c.running) return null;
  const phone = c.kind === "ios" || c.kind === "android";
  return (
    <>
      {phone ? (
        <>
          {c.kind === "android" && (
            <button className={ACT} title="Back" onClick={() => computersInput(c.id, { action: "key", keys: "back" }).catch(() => {})}>
              <Icon icon={Icons.back} className="size-3.5" />
            </button>
          )}
          <button className={ACT} title="Home" onClick={() => computersInput(c.id, { action: "key", keys: "home" }).catch(() => {})}>
            <Icon icon={Icons.home} className="size-3.5" />
          </button>
          <button
            className={cn(ACT, c.orientation?.startsWith("landscape") && "text-primary")}
            title={c.orientation?.startsWith("landscape") ? "Turn to portrait" : "Turn to landscape"}
            onClick={() => computersRotate(c.id, "toggle").then(refreshComputers).catch(() => {})}
          >
            <Icon icon={Icons.rotate} className="size-3.5" />
          </button>
        </>
      ) : (
        <>
          <button
            className={ACT}
            title="Zoom out (smaller text and windows)"
            disabled={zoomOf(c) <= ZOOMS[0]}
            onClick={() => setZoom(c, nextZoom(zoomOf(c), -1))}
          >
            <Icon icon={Icons.fontMinus} className="size-3.5" />
          </button>
          <button
            className="min-w-[38px] rounded px-1 py-0.5 text-center text-[10.5px] tabular-nums text-muted-foreground hover:bg-accent hover:text-foreground"
            title="Reset zoom to 100%"
            onClick={() => setZoom(c, 1)}
          >
            {Math.round(zoomOf(c) * 100)}%
          </button>
          <button
            className={ACT}
            title="Zoom in (larger text and windows)"
            disabled={zoomOf(c) >= ZOOMS[ZOOMS.length - 1]}
            onClick={() => setZoom(c, nextZoom(zoomOf(c), 1))}
          >
            <Icon icon={Icons.fontPlus} className="size-3.5" />
          </button>
          <span className="mx-0.5 h-3.5 w-px bg-border/60" />
          <button className={ACT} title="Send Ctrl+Alt+Del" onClick={() => rfbs.get(c.id)?.sendCtrlAltDel()}>
            <Icon icon={Icons.keyboard} className="size-3.5" />
          </button>
          <button
            className={ACT}
            title="Open a shell in this computer"
            onClick={async () => runInNewTerminal(await computersShellCommand(c.id))}
          >
            <Icon icon={Icons.terminal} className="size-3.5" />
          </button>
        </>
      )}
      <button className={ACT} title="Shut down" disabled={busy} onClick={stop}>
        <Icon icon={Icons.pause} className="size-3.5" />
      </button>
    </>
  );
}

// Live noVNC connections by computer id, so each half's Ctrl+Alt+Del reaches
// its own computer.
const rfbs = new Map<string, RFB>();

// One computer's screen area: preparing / shut down / live screen.
function View({ computer: c, zoom }: { computer?: Computer; zoom: number }) {
  const [busy, setBusy] = useState(false);
  const rfbRef = useRef<RFB | null>(null);
  const start = async (id: string) => {
    setBusy(true);
    try {
      await computersStart(id);
    } catch {
      /* status shows the outcome */
    } finally {
      setBusy(false);
      refreshComputers();
    }
  };
  return (
    <div className="relative min-h-0 min-w-0 flex-1">
      {!c && (
        <div className="flex h-full items-center justify-center p-6 text-center text-[12px] text-muted-foreground">
          Open a computer from the Computers section in the sidebar.
        </div>
      )}
      {c && (c.phase === "preparing" || c.phase === "failed") && (
        <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
          <IntegrationLogo id="computers" size={28} />
          <div className="text-[13px] text-foreground/85">
            {c.phase === "failed" ? `Could not create ${c.name}` : `Preparing ${c.name}`}
          </div>
          <p className="max-w-[360px] text-[11.5px] leading-relaxed text-muted-foreground">
            {c.phase === "failed"
              ? c.step
              : `${c.step ?? "preparing"}. The first computer of each kind downloads its system image once.`}
          </p>
        </div>
      )}
      {c && !c.running && c.phase !== "preparing" && c.phase !== "failed" && (
        <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
          <div className="text-[13px] text-foreground/85">{c.name} is shut down.</div>
          <Button size="sm" disabled={busy} onClick={() => start(c.id)}>
            {busy ? "Starting…" : "Start"}
          </Button>
        </div>
      )}
      {c && c.running && <Screen key={c.id} computer={c} rfbRef={rfbRef} zoom={zoom} />}
    </div>
  );
}

// The parts of noVNC's private state the resize override needs.
type RfbInternals = {
  _resizeTimeout: number | null;
  _resizeSession: boolean;
  _viewOnly: boolean;
  _supportsSetDesktopSize: boolean;
  _screen: HTMLElement;
  _sock: unknown;
  _screenID: number;
  _screenFlags: number;
  _requestRemoteResize: () => void;
};
type RfbMessages = {
  messages: { setDesktopSize: (sock: unknown, w: number, h: number, id: number, flags: number) => void };
};

/** Largest size the guest display accepts (virtio-gpu / X maximum). */
const MAX_DIM = 8192;

function installHiDpiResize(rfb: RFB, getZoom: () => number, computer: Computer) {
  const windows = computer.kind === "windows";
  let fitTimer: number | undefined;
  const r = rfb as unknown as RfbInternals;
  const messages = (RFB as unknown as RfbMessages).messages;
  r._requestRemoteResize = function (this: RfbInternals) {
    if (this._resizeTimeout) window.clearTimeout(this._resizeTimeout);
    this._resizeTimeout = null;
    if (!this._resizeSession || this._viewOnly || !this._supportsSetDesktopSize) return;
    const box = this._screen.getBoundingClientRect();
    if (box.width < 50 || box.height < 50) return; // collapsed column
    // Physical pixels, divided by the user's zoom (zoom in = fewer guest pixels
    // stretched over the same pane = bigger UI). Windows does not rescale its
    // UI for a Retina pane, so it gets CSS pixels (readable text) instead.
    const base = windows ? Math.min(1, window.devicePixelRatio || 1) : window.devicePixelRatio || 1;
    const dpr = base / Math.max(0.25, getZoom());
    // Multiples of 16, not just any size: QEMU's VNC server pads its image
    // width up to 16 and scales pointer coordinates by that padded width, so a
    // 1058px-wide guest received clicks scaled for 1072 (1.3% drift, growing to
    // ~15px at the right edge: the title-bar close button hit maximize).
    const w = Math.min(MAX_DIM, Math.max(320, Math.floor((box.width * dpr) / 16) * 16));
    const h = Math.min(MAX_DIM, Math.max(240, Math.floor((box.height * dpr) / 16) * 16));
    messages.setDesktopSize(this._sock, w, h, this._screenID, this._screenFlags);
    if (windows) {
      // The request makes the size available to Windows; Even then switches
      // Windows to it (it will not switch by itself).
      if (fitTimer) window.clearTimeout(fitTimer);
      // Settle first: fitting briefly restarts Windows' display, so don't do
      // it on every step of a drag.
      fitTimer = window.setTimeout(() => {
        computersFitDisplay(computer.id, w, h).catch(() => {});
      }, 1500);
    }
  }.bind(r);
}

function Screen({
  computer,
  rfbRef,
  zoom,
}: {
  computer: Computer;
  rfbRef: React.MutableRefObject<RFB | null>;
  zoom: number;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const zoomRef = useRef(zoom);
  // A zoom change asks the guest for the new resolution right away.
  useEffect(() => {
    zoomRef.current = zoom;
    const r = rfbRef.current as unknown as RfbInternals | null;
    r?._requestRemoteResize?.();
  }, [zoom, rfbRef]);
  const [state, setState] = useState<"connecting" | "connected" | "disconnected">("connecting");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let rfb: RFB | null = null;
    let retry: number | undefined;
    setState("connecting");
    computersDisplay(computer.id)
      .then(({ url, password, kind }) => {
        if (cancelled) return;
        if (kind === "mjpeg") {
          setMjpeg(url);
          setState("connected");
          return;
        }
        setMjpeg(null);
        if (!hostRef.current) return;
        rfb = new RFB(hostRef.current, url, { credentials: { password } });
        // Fill the pane at the display's real pixel density: ask the guest for
        // a resolution equal to the pane in PHYSICAL pixels (CSS size x
        // devicePixelRatio). noVNC then draws it 1:1 into the pane, so text is
        // crisp, and the guest UI gets the matching scale factor so it stays a
        // normal size. noVNC's own resize request only knows CSS pixels, so its
        // (debounced, ResizeObserver-driven) request is replaced here.
        rfb.scaleViewport = true;
        rfb.resizeSession = true;
        installHiDpiResize(rfb, () => zoomRef.current, computer);
        rfb.focusOnClick = true;
        rfb.background = "transparent";
        rfbRef.current = rfb;
        rfbs.set(computer.id, rfb);
        rfb.addEventListener("connect", () => {
          if (cancelled) return;
          setState("connected");
          const scale = (window.devicePixelRatio || 1) >= 1.5 ? 2 : 1;
          computersSetScale(computer.id, scale).catch(() => {});
        });
        rfb.addEventListener("disconnect", () => {
          if (cancelled) return;
          setState("disconnected");
          rfbRef.current = null;
          // The VM restarted (new port) or the socket dropped: reconnect.
          retry = window.setTimeout(() => setAttempt((a) => a + 1), 2000);
        });
      })
      .catch(() => {
        if (!cancelled) retry = window.setTimeout(() => setAttempt((a) => a + 1), 2000);
      });
    return () => {
      cancelled = true;
      if (retry) window.clearTimeout(retry);
      try {
        rfb?.disconnect();
      } catch {
        /* already closed */
      }
      if (rfbRef.current === rfb) rfbRef.current = null;
      if (rfb && rfbs.get(computer.id) === rfb) rfbs.delete(computer.id);
    };
  }, [computer.id, attempt, rfbRef]);

  const [mjpeg, setMjpeg] = useState<string | null>(null);
  // Setup card only for first-boot setup; a set-up computer that is just
  // booting shows its own boot screen.
  const settingUp = computer.phase !== "ready" && !computer.provisioned;
  if (mjpeg) return <PhoneScreen computer={computer} url={mjpeg} />;
  return (
    <div className="absolute inset-0 bg-black">
      <div ref={hostRef} className="absolute inset-0" data-even-computer={computer.id} />
      {state !== "connected" && !settingUp && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center text-[12px] text-white/70">
          {state === "connecting" ? "Connecting…" : "Reconnecting…"}
        </div>
      )}
      {settingUp && (
        <div className="absolute inset-0 flex items-center justify-center bg-black/70 p-6">
          <div className="max-w-[340px] rounded-xl border border-white/10 bg-neutral-900/90 px-5 py-4 text-center">
            <div className="mb-2 flex justify-center">
              <IntegrationLogo id="computers" size={28} />
            </div>
            <div className="text-[13px] font-medium text-white">
              {computer.phase === "booting" ? `Booting ${computer.name}` : stepLabel(computer.step)}
            </div>
            <p className="mt-1.5 text-[11.5px] leading-relaxed text-white/60">
              {computer.step === "failed"
                ? "Setup hit an error. Open a shell and read /var/log/even-provision.log."
                : computer.kind === "windows"
                  ? "Windows installs unattended and restarts a few times (about 20 to 30 minutes). Agents can run commands once setup finishes."
                  : computer.desktop
                    ? "First boot installs the desktop, then restarts into it. This takes a few minutes; agents can already run commands inside."
                    : "First boot is finishing setup. Agents can already run commands inside."}
            </p>
            <div className="mx-auto mt-3 h-1 w-40 overflow-hidden rounded bg-white/10">
              <div className="h-full w-1/3 animate-[even-indeterminate_1.4s_ease-in-out_infinite] rounded bg-primary" />
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

// iOS Simulator / Android (screencap fallback): the screen is a live image
// stream. Taps, swipes, scrolls and typing go to the device as input actions,
// in the image's own pixel coordinates (the device's screenshot pixels).
function PhoneScreen({ computer, url }: { computer: Computer; url: string }) {
  const imgRef = useRef<HTMLImageElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const start = useRef<{ x: number; y: number; t: number } | null>(null);
  const typed = useRef("");
  const flush = useRef<number | undefined>(undefined);
  const wheel = useRef(0);
  const wheelT = useRef<number | undefined>(undefined);
  const [err, setErr] = useState(false);

  // Orientation: the whole phone (body and screen) turns. iOS streams the
  // portrait panel with landscape apps drawn sideways in it, so the image turns
  // with the body. Android's screen itself turns, so an upright landscape image
  // is counter-turned inside the body to stay upright.
  const orient = computer.orientation || "portrait";
  const land = orient.startsWith("landscape");
  const angle = !land ? 0 : orient === "landscape_right" ? 90 : -90;
  const [nat, setNat] = useState({ w: 0, h: 0 });
  // An MJPEG <img> fires load only once, but the stream's frame size flips
  // when the phone turns: watch the decoded size.
  useEffect(() => {
    const t = window.setInterval(() => {
      const im = imgRef.current;
      if (im?.naturalWidth) setNat((n) => (n.w === im.naturalWidth && n.h === im.naturalHeight ? n : { w: im.naturalWidth, h: im.naturalHeight }));
    }, 400);
    return () => window.clearInterval(t);
  }, []);
  const imgLand = nat.w > nat.h;
  const imgAngle = imgLand && land ? 0 : angle; // net turn of the image on screen

  // Map a client point to device pixels (image natural pixels).
  const toDevice = (cx: number, cy: number): { x: number; y: number } | null => {
    const img = imgRef.current;
    if (!img || !img.naturalWidth) return null;
    const r = img.getBoundingClientRect();
    const W = img.naturalWidth;
    const H = img.naturalHeight;
    if (imgAngle !== 0) {
      const u = (cx - r.left) / r.width;
      const v = (cy - r.top) / r.height;
      if (u < 0 || v < 0 || u > 1 || v > 1) return null;
      // Undo the CSS turn: -90 shows the image turned counter-clockwise.
      const [a, b] = imgAngle === -90 ? [1 - v, u] : [v, 1 - u];
      return { x: a * W, y: b * H };
    }
    // Honor object-fit: contain.
    const scale = Math.min(r.width / W, r.height / H);
    const w = W * scale;
    const h = H * scale;
    const ox = r.left + (r.width - w) / 2;
    const oy = r.top + (r.height - h) / 2;
    const x = (cx - ox) / scale;
    const y = (cy - oy) / scale;
    if (x < 0 || y < 0 || x > W || y > H) return null;
    return { x, y };
  };
  // iOS gets stream fractions (Even maps them to the app's orientation);
  // Android takes screen pixels as they are.
  const at = (p: { x: number; y: number }, to = false) => {
    const img = imgRef.current;
    if (computer.kind !== "ios" || !img?.naturalWidth) return to ? { to_x: p.x, to_y: p.y } : { x: p.x, y: p.y };
    const x = p.x / img.naturalWidth;
    const y = p.y / img.naturalHeight;
    // Say which way the frame was, so Even can tell a sideways frame apart.
    const units = img.naturalWidth > img.naturalHeight ? "frame_wide" : "frame";
    return to ? { to_x: x, to_y: y, units } : { x, y, units };
  };
  const send = (spec: Record<string, unknown>) => computersInput(computer.id, spec).catch(() => {});

  const onDown = (e: React.PointerEvent) => {
    boxRef.current?.focus();
    const p = toDevice(e.clientX, e.clientY);
    start.current = p ? { ...p, t: Date.now() } : null;
  };
  const onUp = (e: React.PointerEvent) => {
    const s0 = start.current;
    start.current = null;
    const p = toDevice(e.clientX, e.clientY);
    if (!s0 || !p) return;
    const moved = Math.hypot(p.x - s0.x, p.y - s0.y);
    if (moved < 12) {
      send({ action: Date.now() - s0.t > 600 ? "long_press" : "click", ...at(s0) });
    } else {
      send({ action: "drag", ...at(s0), ...at(p, true) });
    }
  };
  const onWheel = (e: React.WheelEvent) => {
    wheel.current += e.deltaY;
    if (wheelT.current) window.clearTimeout(wheelT.current);
    const p = toDevice(e.clientX, e.clientY);
    wheelT.current = window.setTimeout(() => {
      const notches = Math.round(wheel.current / 100) || Math.sign(wheel.current);
      wheel.current = 0;
      if (notches) send({ action: "scroll", amount: notches, ...(p ? at(p) : {}) });
    }, 120);
  };
  const KEYS: Record<string, string> = {
    Enter: "enter",
    Backspace: "backspace",
    Escape: computer.kind === "android" ? "back" : "esc",
    Tab: "tab",
    ArrowUp: "up",
    ArrowDown: "down",
    ArrowLeft: "left",
    ArrowRight: "right",
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.metaKey || e.ctrlKey) return;
    if (e.key.length === 1) {
      e.preventDefault();
      typed.current += e.key;
      if (flush.current) window.clearTimeout(flush.current);
      flush.current = window.setTimeout(() => {
        const t = typed.current;
        typed.current = "";
        if (t) send({ action: "type", text: t });
      }, 200);
    } else if (KEYS[e.key]) {
      e.preventDefault();
      send({ action: "key", keys: KEYS[e.key] });
    }
  };

  // Fit a device frame (screen + thin bezel + side buttons) into the pane.
  const [box, setBox] = useState({ w: 0, h: 0 });
  useEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setBox({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const ios = computer.kind === "ios";
  // Proportions: iPhone Pro Max has large screen corners; the Android flagship
  // look is squarer with a centered punch-hole camera.
  // Portrait panel size; a turned phone fills the pane on its side.
  const sw0 = (nat.w && Math.min(nat.w, nat.h)) || (ios ? 1320 : 1080);
  const sh0 = (nat.h && Math.max(nat.w, nat.h)) || (ios ? 2868 : 2400);
  const PAD = 18; // room around the device for the side buttons
  const fit = land
    ? Math.min((box.w - PAD * 2) / sh0, (box.h - PAD * 2) / sw0)
    : Math.min((box.w - PAD * 2) / sw0, (box.h - PAD * 2) / sh0);
  const sw = Math.max(0, sw0 * fit);
  const sh = Math.max(0, sh0 * fit);
  const bezel = Math.max(3, Math.round(sw * 0.022));
  const rScreen = sw * (ios ? 0.125 : 0.075);
  const rOuter = rScreen + bezel;
  const fw = sw + bezel * 2;
  const fh = sh + bezel * 2;
  const btn = (side: "left" | "right", top: number, len: number) => (
    <span
      className="absolute rounded-sm"
      style={{
        [side]: -2.5,
        top: fh * top,
        height: fh * len,
        width: 3,
        background: "linear-gradient(90deg,#3a3a3e,#6b6b70 50%,#3a3a3e)",
      }}
    />
  );

  return (
    <div
      ref={boxRef}
      tabIndex={0}
      onKeyDown={onKey}
      className="absolute inset-0 flex items-center justify-center overflow-hidden bg-neutral-950 outline-none"
    >
      {box.w > 0 && (
        <div
          className="relative shrink-0 transition-transform duration-300"
          style={{
            width: fw,
            height: fh,
            transform: angle ? `rotate(${angle}deg)` : undefined,
            borderRadius: rOuter,
            padding: bezel,
            background: "linear-gradient(145deg,#4a4a4f 0%,#1d1d20 35%,#121214 65%,#3c3c41 100%)",
            boxShadow: "0 0 0 1px rgba(255,255,255,0.10), 0 20px 50px rgba(0,0,0,0.55), inset 0 0 0 1px rgba(0,0,0,0.6)",
          }}
        >
          {ios ? (
            <>
              {btn("left", 0.19, 0.035)}
              {btn("left", 0.255, 0.065)}
              {btn("left", 0.335, 0.065)}
              {btn("right", 0.27, 0.1)}
            </>
          ) : (
            <>
              {btn("right", 0.2, 0.11)}
              {btn("right", 0.36, 0.06)}
            </>
          )}
          <div className="relative h-full w-full overflow-hidden bg-black" style={{ borderRadius: rScreen }}>
            <img
              ref={imgRef}
              src={url}
              alt={computer.name}
              draggable={false}
              onError={() => setErr(true)}
              onLoad={(e) => {
                setErr(false);
                const im = e.currentTarget;
                if (im.naturalWidth && (im.naturalWidth !== nat.w || im.naturalHeight !== nat.h)) {
                  setNat({ w: im.naturalWidth, h: im.naturalHeight });
                }
              }}
              onPointerDown={onDown}
              onPointerUp={onUp}
              onWheel={onWheel}
              className={cn("select-none object-contain", imgLand && land ? "absolute max-w-none" : "block h-full w-full")}
              style={
                imgLand && land
                  ? {
                      cursor: "pointer",
                      width: sh,
                      height: sw,
                      left: (sw - sh) / 2,
                      top: (sh - sw) / 2,
                      transform: `rotate(${-angle}deg)`,
                    }
                  : { cursor: "pointer" }
              }
            />
            {!ios && (
              <span
                className="pointer-events-none absolute left-1/2 rounded-full bg-black"
                style={{
                  width: sw * 0.028,
                  height: sw * 0.028,
                  top: sh * 0.012,
                  transform: "translateX(-50%)",
                  boxShadow: "0 0 0 1px rgba(255,255,255,0.06)",
                }}
              />
            )}
          </div>
        </div>
      )}
      {err && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center text-[12px] text-white/60">
          Connecting…
        </div>
      )}
    </div>
  );
}
