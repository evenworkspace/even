// termem app entry (redesign v9)
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  ResizablePanelGroup,
  ResizablePanel,
  ResizableHandle,
} from "@/components/ui/resizable";
import type { ImperativePanelGroupHandle } from "react-resizable-panels";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { TopBar } from "@/components/TopBar";
import { LeftSidebar } from "@/components/LeftSidebar";
import { CodePane } from "@/components/CodePane";
import { AgentChatPanel } from "@/components/AgentChatPanel";
import MemoryPane from "@/components/MemoryPane";
import { AssistantView } from "@/components/AssistantView";
import { AssistantGuide } from "@/components/AssistantGuide";
import { getMode, setMode, useViewMode } from "@/lib/ea";
import { useEaRuntime } from "@/lib/eaRuntime";
import { useEaRemote } from "@/lib/useEaRemote";
import { ComputerColumn } from "@/components/ComputerColumn";

import { usePagerChat } from "@/lib/usePagerChat";
import { AppColumn } from "@/components/AppColumn";
import { BrowserColumn } from "@/components/BrowserColumn";
import { useSplitBrowser } from "@/lib/browserSplit";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { AddAppDialog } from "@/components/AddAppDialog";
import { AddMcpDialog } from "@/components/AddMcpDialog";
import { AddSkillDialog } from "@/components/AddSkillDialog";
import { LaunchAgentDialog } from "@/components/LaunchAgentDialog";
import { MissionControlDialog } from "@/components/MissionControlDialog";
import { ShortcutsHelp } from "@/components/ShortcutsHelp";
import { CommandPalette } from "@/components/CommandPalette";
import { WorktreeManager } from "@/components/WorktreeManager";
import { UpdateBanner } from "@/components/UpdateBanner";
import { PaneArea } from "@/components/PaneArea";
import { Tour } from "@/components/Tour";
import { disposeTerminal, focusTerminal } from "@/components/TerminalPane";
import { api } from "@/lib/api";
import { basename } from "@/lib/paths";
import { useApps } from "@/lib/apps";
import { useAgentItems, evenBootstrap, termemInstall, type SkillEntry } from "@/lib/agents";
import { tourSeen, startTour, type TourStep } from "@/lib/tour";
import {
  useAgentRuns,
  agentLaunch,
  agentOrchestrate,
  agentStop,
  agentResume,
  agentDiscard,
  type AgentRunDto,
} from "@/lib/agentRuns";
import { useFlightRecorder } from "@/lib/flightRecorder";
import { RunReplay } from "@/components/RunReplay";
import { useGates } from "@/lib/gates";
import { usePagerAppearanceSync } from "@/lib/usePagerAppearanceSync";
import { explainCommand } from "@/lib/explainCommand";
import { useOverlay, nudgeNativeLayout } from "@/lib/overlay";
import { useTheme } from "@/lib/theme";
import { isStreaming as agentIsStreaming, pruneStoredThreads, subscribe as agentChatSubscribe } from "@/lib/agentChatStore";
import { useSavedLayouts, type LayoutState } from "@/lib/layouts";
import { matchShortcut, emitShortcut, onShortcut, IS_MAC, IS_WINDOWS } from "@/lib/shortcuts";
import { onAgentLaunchRequest } from "@/lib/agentLaunchBus";
import { listPackages } from "@/lib/agentPackages";
import { onReady, markSplashGone } from "@/lib/ready";
import { newLeaf, splitLeaf, closeLeaf, leafIds, leafNodes, toggleCollapsed, stripCommands, addLeafTab, closeLeafTab, setLeafTab, setTabCwd, leafTabs, activeTabOf, type Dir, type Pane } from "@/lib/paneTree";
import { codename } from "@/lib/codename";

type Layout = { tree: Pane; focusedId: string };

function freshLayout(cwd?: string): Layout {
  const leaf = newLeaf({ cwd });
  return { tree: leaf, focusedId: leaf.id };
}

// Flatten the pane tree to its leaves (id + cwd), for the workspace snapshot.
function collectLeaves(node: Pane): { id: string; cwd?: string }[] {
  return node.kind === "leaf"
    ? [{ id: node.id, cwd: node.cwd }]
    : [...collectLeaves(node.children[0]), ...collectLeaves(node.children[1])];
}

const LAYOUTS_KEY = "termem.layouts.v1";
const CWD_KEY = "termem.activeCwd.v1";
const ZOOM_KEY = "termem.zoom.v1";
const ORDER_KEY = "termem.regionOrder.v1";
const VIEW_KEY = "even.view.v1";

// One-time migration: the brand rename moved the aura.* UI-state keys to even.*.
// Copy any old values forward (only if the new key is unset) so saved layout,
// apps, and column widths survive the rename. Runs at import, before any loader.
(() => {
  try {
    const pairs: [string, string][] = [
      ["aura.view.v1", "even.view.v1"],
      ["aura.apps.v1", "even.apps.v1"],
      ["react-resizable-panels:aura.columns.v1", "react-resizable-panels:even.columns.v1"],
    ];
    for (const [oldK, newK] of pairs) {
      if (localStorage.getItem(newK) == null) {
        const v = localStorage.getItem(oldK);
        if (v != null) localStorage.setItem(newK, v);
      }
    }
  } catch {
    /* ignore */
  }
})();

type ViewState = {
  leftVisible: boolean;
  centerVisible: boolean;
  codeVisible: boolean;
  browserVisible: boolean;
  agentVisible: boolean;
  memoryVisible: boolean;
  computerVisible?: boolean;
  appVisible: boolean;
  activeAppId?: string;
  activeAgentInstallId?: string;
};

function loadView(): Partial<ViewState> {
  try {
    const raw = JSON.parse(localStorage.getItem(VIEW_KEY) || "{}") as Record<string, unknown>;
    // Migrate the old single-right-panel shape (rightVisible + rightMode) to the
    // three independent column flags.
    if ("rightVisible" in raw || "rightMode" in raw) {
      const rv = !!raw.rightVisible;
      const rm = raw.rightMode;
      raw.codeVisible = raw.codeVisible ?? (rv && rm === "code");
      raw.browserVisible = raw.browserVisible ?? (rv && rm === "browser");
      raw.agentVisible = raw.agentVisible ?? (rv && rm === "agent");
      delete raw.rightVisible;
      delete raw.rightMode;
    }
    return raw as Partial<ViewState>;
  } catch {
    return {};
  }
}

type Region = "left" | "center" | "code" | "browser" | "agent" | "memory" | "computer" | "right2" | "app";
const REGION_NAME: Record<Region, string> = {
  left: "Sidebar",
  center: "Terminal",
  code: "Code",
  browser: "Browser",
  agent: "Even Agents",
  memory: "Memory",
  computer: "Computer",
  right2: "Browser 2",
  app: "App",
};
const REGIONS: Region[] = ["left", "center", "code", "browser", "agent", "memory", "computer", "right2", "app"];

function loadOrder(): Region[] {
  try {
    const o = JSON.parse(localStorage.getItem(ORDER_KEY) || "null");
    if (Array.isArray(o)) {
      // Migrate the old single "right" region into the three detached columns.
      const expanded = (o as unknown[]).flatMap((k) =>
        k === "right" ? ["code", "browser", "agent"] : [k]
      );
      const valid = expanded.filter((k: unknown): k is Region => REGIONS.includes(k as Region));
      // Append any region a saved order is missing (predates a column).
      return [...new Set([...valid, ...REGIONS])] as Region[];
    }
  } catch {
    /* ignore */
  }
  return [...REGIONS];
}

function loadZoom(): number {
  const z = parseFloat(localStorage.getItem(ZOOM_KEY) || "");
  return Number.isFinite(z) ? Math.min(2, Math.max(0.6, z)) : 1;
}

function loadLayouts(): Record<string, Layout> {
  try {
    return JSON.parse(localStorage.getItem(LAYOUTS_KEY) || "{}") as Record<string, Layout>;
  } catch {
    return {};
  }
}

export default function App() {
  // Even's two doors: the Assistant (full-screen chat, the front door) and the
  // Workspace below it. The workspace stays mounted under the Assistant so
  // terminals, agents and browser tabs keep running.
  const viewMode = useViewMode();
  useEaRuntime();
  // The assistant on the phone and in Telegram: mirrors of its one thread.
  useEaRemote();
  const view0 = loadView();
  const [leftVisible, setLeftVisible] = useState(view0.leftVisible ?? true);
  const [centerVisible, setCenterVisible] = useState(view0.centerVisible ?? true);
  // Code / Browser / Even-Agents are three independent columns, each toggled on
  // its own (so any combination can be open at once).
  const [codeVisible, setCodeVisible] = useState(view0.codeVisible ?? false);
  const [browserVisible, setBrowserVisible] = useState(view0.browserVisible ?? false);
  const [agentVisible, setAgentVisible] = useState(view0.agentVisible ?? false);
  const [memoryVisible, setMemoryVisible] = useState(view0.memoryVisible ?? false);
  // Even Computer: open virtual-computer tabs in the Computer column. Opened from
  // the sidebar (window event) or by an agent (even_computer_open -> bridge
  // emits computers://open).
  const [computerVisible, setComputerVisible] = useState(view0.computerVisible ?? false);
  const [openComputerIds, setOpenComputerIds] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem("even.computers.open") || "[]") as string[];
    } catch {
      return [];
    }
  });
  const [activeComputerId, setActiveComputerId] = useState<string | undefined>(
    () => localStorage.getItem("even.computers.active") || undefined
  );
  useEffect(() => {
    try {
      localStorage.setItem("even.computers.open", JSON.stringify(openComputerIds));
      if (activeComputerId) localStorage.setItem("even.computers.active", activeComputerId);
    } catch {
      /* ignore */
    }
  }, [openComputerIds, activeComputerId]);
  useEffect(() => {
    const show = (id: string) => {
      setOpenComputerIds((ids) => (ids.includes(id) ? ids : [...ids, id]));
      setActiveComputerId(id);
      setComputerVisible(true);
    };
    const onWin = (e: Event) => {
      const id = (e as CustomEvent<{ id: string }>).detail?.id;
      if (id) show(id);
    };
    window.addEventListener("even-open-computer", onWin);
    const un = listen<{ id: string }>("computers://open", (e) => e.payload?.id && show(e.payload.id));
    return () => {
      window.removeEventListener("even-open-computer", onWin);
      un.then((f) => f()).catch(() => {});
    };
  }, []);
  const closeComputerTab = (id: string) => {
    setOpenComputerIds((ids) => {
      const next = ids.filter((x) => x !== id);
      if (activeComputerId === id) setActiveComputerId(next[next.length - 1]);
      if (next.length === 0) setComputerVisible(false);
      return next;
    });
  };

  // Memory is opened from the settings menu (it is an experimental surface, so
  // it does not take a permanent sidebar slot). A window event keeps the menu
  // from needing a prop path through the top bar.
  useEffect(() => {
    const open = () => setMemoryVisible(true);
    window.addEventListener("even-open-memory", open);
    return () => window.removeEventListener("even-open-memory", open);
  }, []);
  const [activeAgentInstallId, setActiveAgentInstallId] = useState<string | undefined>(
    view0.activeAgentInstallId
  );
  const [openAgentIds, setOpenAgentIds] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("even.agents.open");
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });
  const [activeAgentId, setActiveAgentId] = useState<string>(() => {
    try {
      return localStorage.getItem("even.agents.active") || activeAgentInstallId || "";
    } catch {
      return "";
    }
  });
  const [appVisible, setAppVisible] = useState(view0.appVisible ?? false);
  const { apps, addApp, removeApp } = useApps();
  const [activeAppId, setActiveAppId] = useState<string | undefined>(view0.activeAppId);
  const activeApp = apps.find((a) => a.id === activeAppId);
  const { layouts: savedLayouts, saveLayout, renameLayout, removeLayout } = useSavedLayouts();
  // Imperative handle on the column group, so a saved layout can capture the
  // current column sizes (getLayout) and a switch can restore them (setLayout).
  const colGroupRef = useRef<ImperativePanelGroupHandle>(null);
  const { mode: themeMode, setMode: setThemeMode } = useTheme();
  const [helpOpen, setHelpOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [worktreeMgrOpen, setWorktreeMgrOpen] = useState(false);
  const [addAppOpen, setAddAppOpen] = useState(false);

  // MCP + skill management (the sidebar's MCPs / Skills sections).
  const manage = useAgentItems();
  // Live agent runs (the Agents control-room). A ref keeps the pty-exit listener
  // (registered once) pointing at the latest runs.
  const agentRuns = useAgentRuns();
  const agentRunsRef = useRef(agentRuns);
  agentRunsRef.current = agentRuns;
  // Flight recorder: capture each live run's terminal output to its on-disk
  // recording so ended runs can be replayed and exported.
  useFlightRecorder(agentRuns.runs);
  const [launchAgentOpen, setLaunchAgentOpen] = useState(false);
  // Bumped whenever the sidebar pins change, so the workspace snapshot (which
  // feeds the Agent Pager's phone-side folder picker) re-reads them.
  const [pinsTick, setPinsTick] = useState(0);
  useEffect(() => {
    const onPins = () => setPinsTick((n) => n + 1);
    window.addEventListener("even:pins", onPins);
    return () => window.removeEventListener("even:pins", onPins);
  }, []);
  // An ended run being replayed in the flight-recorder dialog.
  const [replayRun, setReplayRun] = useState<AgentRunDto | null>(null);
  // A task pre-filled into the Launch-agent dialog (e.g. from the editor's ⌘K
  // "Edit with agent" escalation).
  const [launchPrefill, setLaunchPrefill] = useState("");
  // Approval gates: risky agent actions paused for one-click approve/deny.
  const { gates, decide: decideGate } = useGates();
  // Keep paired phones' theme in step with the desktop (Agent Pager).
  usePagerAppearanceSync();
  // The gate cards and the notice toast float over the native webviews, which
  // are real OS layers — register them as overlays so a covered webview hides
  // (freeze-frames) instead of painting on top of them.
  const gatesRef = useRef<HTMLDivElement | null>(null);
  useOverlay(gates.length > 0, gatesRef);
  const [addMcpOpen, setAddMcpOpen] = useState(false);
  const [addSkillOpen, setAddSkillOpen] = useState(false);
  const [missionControlOpen, setMissionControlOpen] = useState(false);
  const [codeEditable, setCodeEditable] = useState(true);
  const [codeIsDefault, setCodeIsDefault] = useState(false);
  const [notice, setNotice] = useState<string>("");
  const noticeRef = useRef<HTMLDivElement | null>(null);
  useOverlay(!!notice, noticeRef);

  // ---- First-run guided tour ----
  // Reveal a section (expand + scroll) the way the control bridge does, so a step
  // can bring its target on screen before the spotlight measures it.
  const focusSection = (section: string) =>
    window.dispatchEvent(new CustomEvent("even-focus-section", { detail: { section } }));
  const tourSteps = useMemo<TourStep[]>(
    () => [
      {
        key: "brand",
        title: "Welcome to Even",
        body: "Even is an AI-native terminal and IDE: real terminals, a built-in browser, and coding agents working alongside you. Here's a quick tour, click anywhere (or Next) to keep going.",
        placement: "bottom",
      },
      {
        key: "section-pinned",
        title: "Your projects",
        body: "Pin your project folders here. Everything in Even, files, terminals, and agents, is scoped to the folder you pick.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("Pinned");
        },
      },
      {
        key: "terminal",
        title: "Terminals",
        body: "Your shells live here. Split them side by side, run commands, and watch agents work in real time.",
        placement: "left",
        before: () => setCenterVisible(true),
      },
      {
        key: "section-subagents",
        title: "Sub agents",
        body: "Launch a coding agent, Claude Code, Codex, or OpenCode, on a task, or orchestrate a team of them. Each works in its own git worktree, so you review and merge.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("Sub Agents");
        },
      },
      {
        key: "code",
        title: "Editor, and Cmd+K",
        body: "Open and edit files here. Select some code and press Cmd+K to have an agent rewrite it in place.",
        placement: "left",
        before: () => {
          setCodeVisible(true);
        },
      },
      {
        key: "browser",
        title: "Built-in browser",
        body: "A real browser, right inside Even. Keep docs, CI dashboards, and pull requests next to your work.",
        placement: "bottom",
      },
      {
        key: "section-skills",
        title: "Skills",
        body: "Skills are reusable recipes you wire into your agents. Browse the marketplace or capture your own hard-won workflow.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("Skills");
        },
      },
      {
        key: "section-mcps",
        title: "MCP servers",
        body: "MCP servers give agents new tools and APIs. Add one, then connect it to any agent in a click.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("MCPs");
        },
      },
      {
        key: "section-integrations",
        title: "Integrations",
        body: "Switch on integrations like Even Stacks (Docker), GitHub, and local LLMs to extend what Even can do.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("Integrations");
        },
      },
      {
        key: "section-todo",
        title: "Shared to-do list",
        body: "A per-folder to-do list that you and your agents share to track what's done and what's next.",
        placement: "right",
        before: () => {
          setLeftVisible(true);
          focusSection("To-do");
        },
      },
      {
        key: "settings",
        title: "Settings and privacy",
        body: "Theme and privacy live here. Analytics are anonymous, never your code or prompts, and you can opt out anytime.",
        placement: "bottom",
      },
      {
        key: "tour-finish",
        title: "You're all set",
        body: "That's Even in a nutshell. Replay this tour anytime from Settings, Take the tour. Now pick a folder and let's build.",
        placement: "center",
      },
    ],
    // setters from useState are stable; the steps never need to be rebuilt.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  );
  // The assistant's guide reuses each tour step's `before` (opens the panel a
  // feature lives in) when it points at the same target.
  const guideBefores = useMemo(
    () => Object.fromEntries(tourSteps.map((s) => [s.key, s.before])) as Record<string, (() => void | Promise<void>) | undefined>,
    [tourSteps]
  );

  // Auto-start the tour on the very first launch, once the UI has painted.
  // (The old Windows skip is gone: the "tour freezes a fresh profile" symptom
  // was the WebView2 add_child hang in nbrowser_new freezing the app beneath
  // the tour dim — fixed by making the webview-creating commands async.)
  useEffect(() => {
    // In the Assistant view, the assistant shows new users around itself.
    if (tourSeen() || getMode() === "assistant") return;
    const t = setTimeout(() => startTour(), 900);
    return () => clearTimeout(t);
  }, []);

  // First run: even auto-connects its own MCP + skill to detected agents, then
  // we refresh the manage view and show a one-time notice.
  useEffect(() => {
    evenBootstrap()
      .then((b) => {
        if (b.first_run && b.connected.length) {
          setNotice(`Connected Even's built-in MCPs and skills to ${b.connected.join(" and ")}.`);
        } else if (b.upgraded && b.connected.length) {
          setNotice(`Updated Even's built-in MCPs and skills for ${b.connected.join(" and ")}.`);
        }
        void manage.refresh().catch(() => {});
        // termem is the engine Even runs on — install it (via npm) if missing,
        // then wire it into the detected agents.
        if (!b.termem_present) {
          setNotice("Installing termem…");
          termemInstall()
            .then(() => {
              setNotice("Installed termem and connected it to your agents.");
              void manage.refresh().catch(() => {});
            })
            .catch((e) => setNotice(`Could not install termem: ${e}`));
        }
      })
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Remember the column layout (which columns are open, the panel mode, the open
  // app) across close/reopen. Sizes are persisted by the panel group's
  // autoSaveId; the per-folder pane tree by LAYOUTS_KEY.
  useEffect(() => {
    try {
      localStorage.setItem(
        VIEW_KEY,
        JSON.stringify({
          leftVisible,
          centerVisible,
          codeVisible,
          browserVisible,
          agentVisible,
          memoryVisible,
          computerVisible,
          appVisible,
          activeAppId,
          activeAgentInstallId,
        })
      );
    } catch {
      /* ignore */
    }
  }, [
    leftVisible,
    centerVisible,
    codeVisible,
    browserVisible,
    agentVisible,
    memoryVisible,
    computerVisible,
    appVisible,
    activeAppId,
    activeAgentInstallId,
  ]);

  // Persist open agents for the multi-agent tab strip.
  useEffect(() => {
    try {
      localStorage.setItem("even.agents.open", JSON.stringify(openAgentIds));
      if (activeAgentId) localStorage.setItem("even.agents.active", activeAgentId);
    } catch {
      /* ignore */
    }
  }, [openAgentIds, activeAgentId]);

  // Native feel: swallow the WebView's default context menu (Inspect Element,
  // reload, …) across the whole app so it can't be inspected. Our own React
  // context menus are separate handlers — they still open; we only block the
  // browser's default action, not other listeners.
  useEffect(() => {
    const onCtx = (e: MouseEvent) => e.preventDefault();
    document.addEventListener("contextmenu", onCtx, true);
    return () => document.removeEventListener("contextmenu", onCtx, true);
  }, []);

  // Fade out and remove the launch splash (index.html) once the app is actually
  // ready — the first terminal has connected and the layout is up (signalReady),
  // not after a fixed guess. A fallback timer guarantees it never sticks. The
  // splash animates on the compositor, so it stays fluid while this first render
  // is busy.
  useEffect(() => {
    const splash = document.getElementById("even-splash");
    if (!splash) {
      // No splash (already removed / dev reload) → native webviews may show now.
      markSplashGone();
      return;
    }
    let done = false;
    const hide = () => {
      if (done) return;
      done = true;
      // One frame so the just-ready content paints under the splash before fading.
      requestAnimationFrame(() => {
        splash.classList.add("even-splash-hide");
        // Only once the splash is fully GONE may native webviews (browser / app
        // panes) show — they paint above the DOM, so showing one during the fade
        // would punch a dark cutout through the loading screen.
        const remove = () => {
          splash.remove();
          markSplashGone();
        };
        splash.addEventListener("transitionend", remove, { once: true });
        window.setTimeout(remove, 700); // fallback if transitionend never fires
      });
    };
    const off = onReady(hide);
    const fallback = window.setTimeout(hide, 5000); // never stick (e.g. no panes)
    return () => {
      off();
      window.clearTimeout(fallback);
    };
  }, []);

  const [cwd, setCwd] = useState<string | undefined>(() => {
    const saved = localStorage.getItem(CWD_KEY) || undefined;
    if (!saved) return undefined;
    // Only restore a persisted folder if it's STILL pinned. If the user unpinned
    // it (the pin is gone but CWD_KEY lingered), start at home instead of opening
    // the terminal in a folder that's no longer in the sidebar.
    try {
      const pins = JSON.parse(localStorage.getItem("termem.pins") || "[]");
      return Array.isArray(pins) && pins.some((p) => p?.path === saved) ? saved : undefined;
    } catch {
      return saved;
    }
  });
  const [openFile, setOpenFile] = useState<string | undefined>(undefined);
  const [layouts, setLayouts] = useState<Record<string, Layout>>(loadLayouts);
  const [zoom, setZoom] = useState(loadZoom);
  const [order, setOrder] = useState<Region[]>(loadOrder);
  // Native webviews (browser, apps) are OS layers that only move when told to.
  // A column reorder or show/hide (a saved-layout switch above all) can move a
  // pane without resizing it, which no ResizeObserver sees, so a webview kept
  // painting at its old rect over whatever column moved there: the agent panel
  // "hung" (its clicks and scrolls landed on an invisible webview) until some
  // other click forced a re-layout. Re-bound every native pane after the
  // change renders, and once more after the column sizes settle.
  useEffect(() => {
    let r2 = 0;
    const r1 = requestAnimationFrame(() => {
      r2 = requestAnimationFrame(() => nudgeNativeLayout());
    });
    const late = window.setTimeout(() => nudgeNativeLayout(), 250);
    return () => {
      cancelAnimationFrame(r1);
      cancelAnimationFrame(r2);
      window.clearTimeout(late);
    };
  }, [order, leftVisible, centerVisible, codeVisible, browserVisible, agentVisible, memoryVisible, computerVisible, appVisible, activeAppId]);
  // The second browser is its own movable column, gated by the split toggle.
  const [splitBrowser] = useSplitBrowser();

  const isVisible = (k: Region) =>
    (k === "center" && centerVisible) ||
    (k === "left" && leftVisible) ||
    (k === "code" && codeVisible) ||
    (k === "browser" && browserVisible) ||
    (k === "agent" && agentVisible) ||
    (k === "memory" && memoryVisible) ||
    (k === "computer" && computerVisible) ||
    (k === "right2" && splitBrowser) ||
    (k === "app" && appVisible && !!activeApp);
  const visibleOrder = order.filter(isVisible);

  // Move a region one slot left/right among the visible columns.
  const moveRegion = (key: Region, dir: -1 | 1) =>
    setOrder((o) => {
      const vis = o.filter(isVisible);
      const vi = vis.indexOf(key);
      const target = vis[vi + dir];
      if (!target) return o;
      const next = [...o];
      const i = next.indexOf(key);
      const j = next.indexOf(target);
      [next[i], next[j]] = [next[j], next[i]];
      return next;
    });

  useEffect(() => {
    try {
      localStorage.setItem(ORDER_KEY, JSON.stringify(order));
    } catch {
      /* ignore */
    }
  }, [order]);

  // Ensure the order always contains every region (migrates a layout saved
  // before a column — e.g. "app" — existed).
  useEffect(() => {
    setOrder((o) =>
      REGIONS.every((k) => o.includes(k)) ? o : ([...new Set([...o, ...REGIONS])] as Region[])
    );
  }, []);

  // Re-apply the persisted zoom to the webview on startup (the webview itself
  // resets to 1.0 on each launch).
  useEffect(() => {
    getCurrentWebviewWindow()
      .setZoom(zoom)
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Each folder ("project") keeps its own pane layout. The undefined/home case
  // is keyed "~". Layouts persist to disk so terminals + arrangement survive
  // reloads; the live shells survive folder switches (they live in the backend).
  const key = cwd ?? "~";

  useEffect(() => {
    setLayouts((ls) => (ls[key] ? ls : { ...ls, [key]: freshLayout(cwd) }));
  }, [key]);

  useEffect(() => {
    try {
      // Strip startup commands before persisting: they are one-shot at pane
      // creation. Persisting them re-runs the command on every restart — which
      // re-launched an agent's whole task prompt (the "it keeps repeating"
      // bug). Restored panes reattach to their shell instead.
      const persistable: Record<string, Layout> = {};
      for (const [k, v] of Object.entries(layouts)) {
        persistable[k] = { ...v, tree: stripCommands(v.tree) };
      }
      localStorage.setItem(LAYOUTS_KEY, JSON.stringify(persistable));
    } catch {
      /* ignore */
    }
  }, [layouts]);

  useEffect(() => {
    try {
      // Clear the key when there's no active folder so a later restart doesn't
      // resurrect a stale path (e.g. after unpinning the active folder).
      if (cwd) localStorage.setItem(CWD_KEY, cwd);
      else localStorage.removeItem(CWD_KEY);
    } catch {
      /* ignore */
    }
  }, [cwd]);

  const layout = layouts[key];

  const updateLayout = (fn: (l: Layout) => Layout) =>
    setLayouts((ls) => ({ ...ls, [key]: fn(ls[key] ?? freshLayout(cwd)) }));

  const openFileInViewer = (path: string) => {
    setCodeEditable(true); // files open editable by default
    setCodeIsDefault(false);
    setOpenFile(path);
    setCodeVisible(true);
  };

  // Open a skill's SKILL.md in the code panel, editable (built-in skills warn
  // before editing).
  const openSkillDoc = (s: SkillEntry) => {
    setCodeEditable(true);
    setCodeIsDefault(s.builtin);
    setOpenFile(s.doc);
    setCodeVisible(true);
  };

  const openBrowser = () => {
    setBrowserVisible(true);
  };

  // Any in-app "open this URL" (CI/PR links, terminal link clicks, …) reveals the
  // browser column; the primary BrowserPane opens the tab. See openInEvenBrowser.
  useEffect(() => {
    const reveal = () => setBrowserVisible(true);
    // Select a folder from outside the sidebar (the assistant opening a
    // company's context). detail = absolute path.
    const select = (e: Event) => {
      const p = (e as CustomEvent<string>).detail;
      if (p) setCwd(p);
    };
    window.addEventListener("even:select-folder", select);
    window.addEventListener("even:open-url", reveal);
    window.addEventListener("even:browser-show-tab", reveal);
    return () => {
      window.removeEventListener("even:open-url", reveal);
      window.removeEventListener("even:browser-show-tab", reveal);
      window.removeEventListener("even:select-folder", select);
    };
  }, []);

  // The top-bar git chip / CI-panel git line opens source control in-app: reveal
  // the left sidebar, then expand+scroll the "Changes" section and pulse the
  // pending files (give the sidebar a tick to mount its listeners first).
  useEffect(() => {
    const onFocusChanges = () => {
      setLeftVisible(true);
      setTimeout(() => {
        window.dispatchEvent(new CustomEvent("even-focus-section", { detail: { section: "Changes" } }));
        window.dispatchEvent(new CustomEvent("even:highlight-changes"));
      }, 60);
    };
    window.addEventListener("even:focus-changes", onFocusChanges);
    return () => window.removeEventListener("even:focus-changes", onFocusChanges);
  }, []);

  // Route every external link clicked in Even's own UI (markdown notes, etc.)
  // into the in-app browser instead of the OS browser — so everything stays
  // in-house. Capture phase, plain left-click only. The real browser tabs are
  // separate native webviews, so this never touches actual web browsing.
  useEffect(() => {
    const onClick = (e: MouseEvent) => {
      if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey)
        return;
      const el = e.target as HTMLElement | null;
      const a = el?.closest?.("a[href]") as HTMLAnchorElement | null;
      const href = a?.getAttribute("href");
      if (href && /^https?:\/\//i.test(href)) {
        e.preventDefault();
        openInEvenBrowser(href);
      }
    };
    document.addEventListener("click", onClick, true);
    return () => document.removeEventListener("click", onClick, true);
  }, []);

  // Open an installed Even Agent's own panel (chat + settings + runs + history) in
  // its own column, mirroring how the code panel launches.
  const openAgentChat = (installId: string) => {
    setOpenAgentIds((prev) => (prev.includes(installId) ? prev : [...prev, installId]));
    setActiveAgentId(installId);
    setActiveAgentInstallId(installId);
    setAgentVisible(true);
  };

  // The Agent Pager starts CHATS from the phone (not terminal panes): the phone
  // opens/sends, the desktop runs the conversation here (same chatStart +
  // reducers as the panel) and relays snapshots back. `activeChat` is the chat a
  // phone is currently running, mirrored into the agent column below.
  const pagerChat = usePagerChat();
  // Reveal the agent column when a phone starts a chat, so it mirrors on the
  // desktop without the user opening anything.
  const pagerActiveChatId = pagerChat.activeChat?.chatId ?? null;
  useEffect(() => {
    if (pagerActiveChatId) setAgentVisible(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pagerActiveChatId]);

  // Merge local agent tabs and remote (pager/Telegram) chat tabs into one strip.
  // Remote chats use synthetic install IDs (`pager:<id>` / `tg-<id>`) that are NOT
  // in openAgentIds (only real installs persist to localStorage). They appear in
  // the tab strip alongside real agents so the user can switch freely.
  const remoteChatIds = pagerChat.chatIds;
  const allOpenIds = useMemo(
    () => [...openAgentIds.filter((id) => !remoteChatIds.includes(id)), ...remoteChatIds],
    [openAgentIds, remoteChatIds],
  );
  const allActiveId = pagerChat.activeChatId ?? activeAgentId;

  // Close one agent tab, handling focus handoff when the active tab closes.
  const handleCloseAgentTab = (id: string) => {
    setOpenAgentIds((prev) => {
      const remaining = prev.filter((x) => x !== id);
      // Only hide the agent column when BOTH local and remote chat lists empty.
      if (remaining.length === 0 && pagerChat.chatIds.length === 0) {
        setAgentVisible(false);
      }
      if (id === activeAgentId) {
        const next = remaining[remaining.length - 1] ?? "";
        setActiveAgentId(next);
        setActiveAgentInstallId(next || undefined);
      }
      return remaining;
    });
  };

  // Once per launch, drop stored chat threads of uninstalled agents (they only
  // ate localStorage quota). Skipped when the list comes back empty, so a failed
  // read can never wipe every thread.
  useEffect(() => {
    void listPackages()
      .then((recs) => {
        // Superseded installs never open a chat again: their tab is swapped for
        // the successor, so their threads only cost quota.
        if (recs.length)
          pruneStoredThreads(
            new Set(recs.filter((r) => r.state !== "removed" && r.state !== "superseded").map((r) => r.install_id))
          );
      })
      .catch(() => {});
  }, []);

  // Always have an active agent tab while any is open: with none selected (a
  // stale persisted id, a closed tab, a layout switch) the panel rendered no
  // agent and its tabs fell back to raw install ids. Pick the last opened tab.
  useEffect(() => {
    if (pagerChat.activeChatId) return;
    const valid = !!activeAgentId && openAgentIds.includes(activeAgentId);
    const next = valid ? activeAgentId : openAgentIds[openAgentIds.length - 1];
    if (!next) return;
    if (next !== activeAgentId) setActiveAgentId(next);
    if (next !== activeAgentInstallId) setActiveAgentInstallId(next);
  }, [openAgentIds, activeAgentId, activeAgentInstallId, pagerChat.activeChatId]);

  // Open an app in its own column (beside the browser, so an app can drive the
  // browser with both visible).
  const openApp = (id: string) => {
    setActiveAppId(id);
    setAppVisible(true);
  };

  // Add an app and open it immediately.
  const onAddApp = (name: string, url: string) => {
    const item = addApp(name, url);
    openApp(item.id);
  };

  const onRemoveApp = (id: string) => {
    void invoke("nbrowser_close", { label: `app-${id}` }).catch(() => {});
    removeApp(id);
    if (activeAppId === id) {
      setActiveAppId(undefined);
      setAppVisible(false);
    }
  };

  const resumeSession = async (id: string, dir: Dir) => {
    let rcwd: string | undefined;
    let command: string | undefined;
    try {
      const r = await api.resumeCommand(id);
      rcwd = r.cwd;
      command = r.cmd || undefined;
    } catch (e) {
      console.error("resume_command failed", e);
    }
    updateLayout((l) => {
      const ids = leafIds(l.tree);
      const target = ids.includes(l.focusedId) ? l.focusedId : ids[ids.length - 1];
      const { tree, newId } = splitLeaf(l.tree, target, dir, { cwd: rcwd, command });
      return { tree, focusedId: newId };
    });
  };

  const split = (dir: Dir) =>
    updateLayout((l) => {
      const { tree, newId } = splitLeaf(l.tree, l.focusedId, dir);
      return { tree, focusedId: newId };
    });

  // Create a fresh git worktree off `folder` (named with a codename), returning
  // its absolute path; null if `folder` isn't a git repo (the caller falls back
  // to a plain split / the original folder).
  const makeWorktree = async (folder?: string): Promise<string | null> => {
    if (!folder) return null;
    try {
      return await invoke<string>("create_worktree", { cwd: folder, name: codename() });
    } catch {
      return null;
    }
  };

  // Opt-in "Split into new worktree": split the focused pane into a brand-new git
  // worktree (an isolated branch off HEAD), so an experiment doesn't touch the
  // working tree. Falls back to a plain same-cwd split when the folder isn't a
  // git repo (plain split itself is unchanged). The new leaf is flagged
  // worktree-backed so closing it removes the worktree.
  const splitIntoWorktree = async (dir: Dir) => {
    if (!layout) return;
    const focusLeaf = leafNodes(layout.tree).find((n) => n.id === layout.focusedId);
    const folder = focusLeaf?.cwd ?? cwd;
    const wt = await makeWorktree(folder);
    if (!wt) {
      setNotice("Not a git repo — opened a plain split instead.");
      split(dir);
      return;
    }
    updateLayout((l) => {
      const { tree, newId } = splitLeaf(l.tree, l.focusedId, dir, { cwd: wt, worktree: true });
      return { tree, focusedId: newId };
    });
  };

  // Per-terminal branches. Panes in one project share a working tree, so a
  // plain `git checkout` in one switched every terminal of the project. A tab
  // that switches branch instead MOVES to the working tree that has the branch
  // (an existing worktree, or a new one under ~/.even/worktrees), and every
  // other pane stays where it was. An idle shell is cd'd there in place,
  // keeping its scrollback; a busy one (an agent, a dev server) is left alone
  // and the branch opens in a new tab of the same pane.
  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const switchTabBranch = async (req: {
    paneId?: string;
    tabId?: string;
    branch: string;
    create?: boolean;
    /** Set by the sidebar: the repo whose branch list was used. */
    repo?: string;
  }) => {
    const l = layoutRef.current;
    const leaves = l ? leafNodes(l.tree) : [];
    const leaf = req.paneId
      ? leaves.find((n) => n.id === req.paneId)
      : req.tabId
        ? leaves.find((n) => leafTabs(n).some((t) => t.id === req.tabId))
        : leaves.find((n) => n.id === l?.focusedId);
    const tabId = req.tabId ?? (leaf ? activeTabOf(leaf) : undefined);
    const tab = leaf && tabId ? leafTabs(leaf).find((t) => t.id === tabId) : undefined;
    const from = tab?.cwd ?? leaf?.cwd ?? cwd;
    let target: { path: string; created: boolean } | null = null;
    if (leaf && tabId && from) {
      try {
        target = await invoke<{ path: string; created: boolean }>("worktree_for_branch", {
          cwd: from,
          branch: req.branch,
          create: !!req.create,
          repo: req.repo,
        });
      } catch (e) {
        if (String(e) !== "NOT_SAME_REPO") {
          setNotice(String(e));
          return;
        }
      }
    }
    if (!target) {
      // The focused pane is in another project: open the branch in a new pane.
      if (!req.repo) return;
      try {
        const t = await invoke<{ path: string; created: boolean }>("worktree_for_branch", {
          cwd: req.repo,
          branch: req.branch,
          create: !!req.create,
        });
        openWorktree(t.path);
      } catch (e) {
        setNotice(String(e));
      }
      return;
    }
    if (!leaf || !tabId || target.path === from) return;
    const path = target.path;
    const idle = !IS_WINDOWS && (await invoke<boolean>("pty_shell_idle", { id: tabId }).catch(() => false));
    if (idle) {
      await invoke("pty_write", { id: tabId, data: ` cd -- '${path.replace(/'/g, "'\\''")}'\r` }).catch(() => {});
      updateLayout((cur) => ({ ...cur, tree: setTabCwd(cur.tree, leaf.id, tabId, path) }));
    } else {
      updateLayout((cur) => ({ ...cur, tree: addLeafTab(cur.tree, leaf.id, { cwd: path }).tree }));
      setNotice(`This terminal is busy, so ${req.branch} opened in a new tab.`);
    }
  };
  useEffect(() => {
    const on = (e: Event) => void switchTabBranch((e as CustomEvent).detail);
    window.addEventListener("even:tab-branch", on);
    return () => window.removeEventListener("even:tab-branch", on);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cwd]);

  // "Go back to a worktree": open an EXISTING worktree path in a fresh terminal
  // pane (split off the focused one). Deliberately NOT flagged `worktree` — this
  // is navigation to a worktree the user wants to keep, so closing the pane must
  // not touch it (unlike the throwaway-concept flag set by splitIntoWorktree).
  const openWorktree = (path: string) => {
    setCenterVisible(true);
    updateLayout((l) => {
      const { tree, newId } = splitLeaf(l.tree, l.focusedId, "horizontal", { cwd: path });
      return { tree, focusedId: newId };
    });
  };

  const closePane = (id: string) => {
    // Worktrees now PERSIST across pane close (both opt-in splits and
    // orchestrator-launched-agent worktrees), so closing a pane no longer
    // deletes its worktree — the work survives and the worktree can be reopened
    // from the Worktrees manager. Deletion is explicit there (remove_worktree).
    // A pane may host several terminal tabs; explicit close tears every tab's
    // shell down and drops its cached xterm (they survive remounts, not a close).
    const leaf = layout ? leafNodes(layout.tree).find((n) => n.id === id) : undefined;
    for (const tid of leaf ? leafTabs(leaf).map((t) => t.id) : [id]) {
      void invoke("pty_kill", { id: tid }).catch(() => {});
      disposeTerminal(tid);
    }
    updateLayout((l) => {
      const nt = closeLeaf(l.tree, id);
      if (!nt) return freshLayout(cwd);
      // If only one pane remains, force it expanded — a lone collapsed pane would
      // hide the whole terminal area behind a header strip.
      const tree = nt.kind === "leaf" && nt.collapsed ? { ...nt, collapsed: false } : nt;
      const ids = leafIds(tree);
      return { tree, focusedId: ids.includes(l.focusedId) ? l.focusedId : ids[ids.length - 1] };
    });
  };

  const setFocused = (id: string) => updateLayout((l) => ({ ...l, focusedId: id }));

  // --- terminal tabs within a pane (EXPERIMENT) ---
  // The new tab's terminal focuses itself on mount; an existing tab's xterm
  // stays mounted across switches, so focus must be moved explicitly.
  const addPaneTab = (paneId: string) =>
    updateLayout((l) => {
      const { tree } = addLeafTab(l.tree, paneId);
      return { tree, focusedId: paneId };
    });

  const selectPaneTab = (paneId: string, tabId: string) => {
    updateLayout((l) => ({ tree: setLeafTab(l.tree, paneId, tabId), focusedId: paneId }));
    window.setTimeout(() => focusTerminal(tabId), 0);
  };

  const closePaneTab = (paneId: string, tabId: string) => {
    const leaf = layout ? leafNodes(layout.tree).find((n) => n.id === paneId) : undefined;
    // Closing the last remaining tab closes the pane itself.
    if (!leaf || leafTabs(leaf).length <= 1) return closePane(paneId);
    void invoke("pty_kill", { id: tabId }).catch(() => {});
    disposeTerminal(tabId);
    updateLayout((l) => ({ ...l, tree: closeLeafTab(l.tree, paneId, tabId) }));
  };

  // Collapse/expand a pane down to its header strip. Collapsing the focused pane
  // hands focus to the nearest still-expanded leaf so typing keeps landing on a
  // visible terminal.
  const toggleCollapse = (id: string) =>
    updateLayout((l) => {
      const tree = toggleCollapsed(l.tree, id);
      if (id !== l.focusedId) return { ...l, tree };
      const node = leafNodes(tree).find((n) => n.id === id);
      if (!node?.collapsed) return { ...l, tree }; // we expanded it — keep focus here
      const next = leafNodes(tree).find((n) => !n.collapsed);
      return { tree, focusedId: next?.id ?? id };
    });

  // A short, human-readable name for a pane's header: the agent's identity if it
  // hosts one, else its working directory's basename, else "Terminal".
  const paneLabel = (id: string) => {
    const run = agentRuns.runs.find((r) => r.pane_id === id);
    if (run?.identity) return run.identity;
    const leaf = layout ? leafNodes(layout.tree).find((n) => n.id === id) : undefined;
    const dir = leaf?.cwd ?? cwd;
    const base = dir ? basename(dir) : undefined;
    return base || "Terminal";
  };

  // --- agents ---
  // Open the agent's pane with the backend-assigned id + command (so backend and
  // frontend agree on the pane). Shared by launch + resume.
  const openAgentPane = (
    dto: AgentRunDto,
    opts?: { collapsed?: boolean; worktree?: boolean; origin?: string }
  ) => {
    // Worktree agents dock as a TAB in the terminal pane that started them in
    // their origin folder (the folder the worktree branched from), instead of
    // splitting a new pane in the worktree's own layout. The tab carries the
    // worktree cwd + launch command and is marked as an agent for its pill.
    const origin = opts?.origin ?? (dto.worktree ? dto.repo_cwd : undefined);
    const originLayout = origin ? layouts[origin] : undefined;
    if ((opts?.worktree || dto.worktree) && origin && originLayout) {
      const ids = leafIds(originLayout.tree);
      const target = ids.includes(originLayout.focusedId)
        ? originLayout.focusedId
        : ids[ids.length - 1];
      setLayouts((ls) => {
        const cur = ls[origin];
        if (!cur) return ls;
        const { tree } = addLeafTab(cur.tree, target, {
          id: dto.pane_id,
          cwd: dto.cwd,
          command: dto.command,
          agent: true,
        });
        return { ...ls, [origin]: { tree, focusedId: target } };
      });
      if (origin !== cwd) setCwd(origin);
      setCenterVisible(true);
      return;
    }
    // File the pane under the agent's OWN folder (so it shows up scoped there and
    // tail/review can find it), not whatever folder is selected now — a worker an
    // orchestrator spawns may be for a different folder than the human is viewing.
    const folder = dto.repo_cwd || cwd;
    const fkey = folder ?? "~";
    setLayouts((ls) => {
      // For an open launch into a folder with no existing layout, seed it with
      // the agent pane as the only leaf (no stray terminal beside it).
      if (!ls[fkey] && !opts?.collapsed) {
        return {
          ...ls,
          [fkey]: {
            tree: newLeaf({ id: dto.pane_id, cwd: dto.cwd, command: dto.command }),
            focusedId: dto.pane_id,
          },
        };
      }
      const base = ls[fkey] ?? freshLayout(folder);
      const ids = leafIds(base.tree);
      const target = ids.includes(base.focusedId) ? base.focusedId : ids[ids.length - 1];
      const { tree, newId } = splitLeaf(base.tree, target, "horizontal", {
        id: dto.pane_id,
        cwd: dto.cwd,
        command: dto.command,
        collapsed: opts?.collapsed,
        worktree: opts?.worktree,
      });
      // A worker an orchestrator spawns starts collapsed (a header strip) so a
      // team of them doesn't crowd the workspace; keep focus on the launching
      // pane rather than steal it onto a collapsed strip.
      return { ...ls, [fkey]: { tree, focusedId: opts?.collapsed ? target : newId } };
    });
    // Switch the view to that folder so the pane mounts (its PTY + agent only
    // start once the pane is rendered) and the human sees it.
    if (folder && folder !== cwd) setCwd(folder);
    setCenterVisible(true);
  };
  const launchAgent = async (
    agentId: string,
    task: string,
    isolate: boolean,
    folder?: string,
    opts?: { collapsed?: boolean; worktree?: boolean; plan?: boolean; origin?: string }
  ) => {
    try {
      openAgentPane(await agentLaunch(agentId, folder ?? cwd ?? "", task, isolate, opts?.plan), opts);
      agentRuns.refresh();
    } catch (e) {
      console.error("agent_launch failed", e);
      setNotice(String(e));
    }
  };
  // Launch an orchestrator-spawned worker in its OWN fresh git worktree (a
  // codename branch off the launching folder's HEAD) so each worker is isolated.
  // Starts MINIMIZED (collapsed) only when the original folder already has a live
  // agent run -- so a team of workers the orchestrator spawns into its own folder
  // stays compact. When launching into a folder with no running agent, starts
  // OPEN so the user sees it immediately. We create the worktree here and pass it
  // as the agent's cwd with isolate=false so the backend doesn't nest a SECOND
  // worktree; the pane is flagged worktree-backed so closing it cleans up. If the
  // folder isn't a git repo, fall back to launching in the original folder
  // (backend isolation is a no-op there).
  const launchSubAgentIsolated = async (agentId: string, task: string, folder?: string) => {
    // Check the ORIGINAL launch folder (not the worktree path) for any existing
    // live agent. Worktree-backed agents have repo_cwd set to their worktree path,
    // but the launcher's repo_cwd matches the original folder -- that is the signal.
    const folderHasLiveAgent = folder
      ? agentRunsRef.current.runs.some((r) => r.repo_cwd === folder && r.status !== "ended")
      : false;
    const collapsed = folderHasLiveAgent;
    const wt = await makeWorktree(folder);
    if (wt) {
      // `origin` is the folder the worktree branched from — the layout whose
      // launching pane the agent docks into as a tab.
      await launchAgent(agentId, task, false, wt, { collapsed, worktree: true, origin: folder });
    } else {
      await launchAgent(agentId, task, true, folder, { collapsed });
    }
  };

  // Open a fresh terminal pane (split from the focused one) running `command` —
  // used for Docker logs/exec (`docker logs -f …` / `docker exec -it … sh`).
  const openTerminalCommand = (command: string) => {
    const folder = cwd;
    const fkey = folder ?? "~";
    setLayouts((ls) => {
      const base = ls[fkey] ?? freshLayout(folder);
      const ids = leafIds(base.tree);
      const target = ids.includes(base.focusedId) ? base.focusedId : ids[ids.length - 1];
      const { tree, newId } = splitLeaf(base.tree, target, "horizontal", { cwd: folder, command });
      return { ...ls, [fkey]: { tree, focusedId: newId } };
    });
    setCenterVisible(true);
  };
  useEffect(() => {
    const onRun = (e: Event) => {
      const cmd = (e as CustomEvent<string>).detail;
      if (cmd) openTerminalCommand(cmd);
    };
    window.addEventListener("even:run-in-new-terminal", onRun as EventListener);
    return () => window.removeEventListener("even:run-in-new-terminal", onRun as EventListener);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cwd]);
  // Launch an orchestrator: it decomposes the goal and spawns its own team of
  // isolated worker agents, then reviews + merges their branches.
  const orchestrateAgent = async (agentId: string, goal: string) => {
    try {
      openAgentPane(await agentOrchestrate(agentId, cwd ?? "", goal));
      agentRuns.refresh();
    } catch (e) {
      console.error("agent_orchestrate failed", e);
      setNotice(String(e));
    }
  };
  const stopAgent = (runId: string) => {
    const run = agentRuns.runs.find((r) => r.run_id === runId);
    if (run) closePane(run.pane_id); // pty_kill + remove the pane from the layout
    void agentStop(runId)
      .then(() => agentRuns.refresh())
      .catch(() => {});
  };
  const resumeAgentRun = async (runId: string) => {
    try {
      openAgentPane(await agentResume(runId));
      agentRuns.refresh();
    } catch (e) {
      console.error("agent_resume failed", e);
      setNotice(String(e));
    }
  };
  const discardAgent = (runId: string) => {
    void agentDiscard(runId)
      .then(() => agentRuns.refresh())
      .catch(() => {});
  };
  const tailAgent = (paneId: string) => {
    setCenterVisible(true);
    setFocused(paneId);
  };
  // Review an agent's work: switch the selected folder to its worktree so the
  // file tree, Changes panel, and live diff view show what it's doing.
  const reviewAgent = (worktree: string) => setCwd(worktree);

  const applyZoom = (next: number) => {
    const z = Math.min(2, Math.max(0.6, Number(next.toFixed(2))));
    setZoom(z);
    try {
      localStorage.setItem(ZOOM_KEY, String(z));
    } catch {
      /* ignore */
    }
    getCurrentWebviewWindow()
      .setZoom(z)
      .catch(() => {});
  };

  // --- saved layouts (the column arrangement) ---
  const captureLayoutState = (): LayoutState => ({
    order,
    leftVisible,
    centerVisible,
    codeVisible,
    browserVisible,
    agentVisible,
    memoryVisible,
    computerVisible,
    appVisible,
    activeAppId,
    activeAgentInstallId,
    // The current stretch of each visible column.
    sizes: colGroupRef.current?.getLayout(),
  });
  const applyLayout = (s: LayoutState) => {
    if (Array.isArray(s.order)) {
      // Expand any legacy "right" entry, keep only known regions, and union in any
      // region the saved order is missing (so an older layout still applies).
      const expanded = (s.order as unknown[]).flatMap((k) =>
        k === "right" ? ["code", "browser", "agent"] : [k]
      );
      const valid = expanded.filter((k: unknown): k is Region => REGIONS.includes(k as Region));
      setOrder([...new Set([...valid, ...REGIONS])] as Region[]);
    }
    setLeftVisible(!!s.leftVisible);
    setCenterVisible(s.centerVisible ?? true);
    // The panel shows activeAgentId; setting only activeAgentInstallId (as this
    // used to) left the panel pointing at nothing after a layout switch. Adopt
    // the saved agent only if its tab is still open; otherwise keep the current
    // one (the fallback effect below picks the last opened tab if needed).
    const savedAgent = s.activeAgentInstallId;
    const savedAgentOpen = !!savedAgent && openAgentIds.includes(savedAgent);
    if (savedAgent && savedAgentOpen) {
      pagerChat.activateChat(null);
      setActiveAgentId(savedAgent);
      setActiveAgentInstallId(savedAgent);
    }
    setCodeVisible(!!s.codeVisible);
    setBrowserVisible(!!s.browserVisible);
    // Only show the agent column if we actually have a tab to show.
    setAgentVisible(!!s.agentVisible && (savedAgentOpen || allOpenIds.length > 0));
    setMemoryVisible(!!s.memoryVisible);
    setComputerVisible(!!s.computerVisible && openComputerIds.length > 0);
    const appOk = !!s.appVisible && !!s.activeAppId && apps.some((a) => a.id === s.activeAppId);
    if (appOk) setActiveAppId(s.activeAppId);
    setAppVisible(appOk);
    // Restore the column sizes once the visibility changes have re-rendered (the
    // panel count must match the saved sizes). Retry a few frames for the render.
    if (s.sizes && s.sizes.length) {
      const target = s.sizes;
      const tryApply = (n: number) => {
        const g = colGroupRef.current;
        if (g && g.getLayout().length === target.length) {
          g.setLayout(target);
        } else if (n < 8) {
          requestAnimationFrame(() => tryApply(n + 1));
        }
      };
      requestAnimationFrame(() => tryApply(0));
    }
  };
  const applyLayoutByIndex = (n: number) => {
    const l = savedLayouts[n];
    if (l) applyLayout(l);
  };

  // Keep the native menu's Layouts submenu mirroring the saved layouts (so it
  // shows "Switch to <name>" per layout, or "No saved layouts" when empty).
  useEffect(() => {
    void invoke("menu_set_layouts", { names: savedLayouts.map((l) => l.name) }).catch(() => {});
  }, [savedLayouts]);

  // --- keyboard shortcuts ---
  // The handler is rebuilt each render (fresh state); a ref keeps the single
  // subscription pointing at the latest one.
  const onShortcutId = (id: string) => {
    // Dynamic "layout-N" ids (native menu / Cmd+N) switch to the Nth saved layout.
    const lm = /^layout-(\d+)$/.exec(id);
    if (lm) {
      applyLayoutByIndex(Number(lm[1]) - 1);
      return;
    }
    switch (id) {
      case "toggle-assistant": setMode(getMode() === "assistant" ? "workspace" : "assistant"); break;
      case "toggle-left": setLeftVisible((v) => !v); break;
      case "toggle-terminal": setCenterVisible((v) => !v); break;
      case "open-code": setCodeVisible((v) => !v); break;
      case "open-browser": setBrowserVisible((v) => !v); break;
      case "open-agent": setAgentVisible((v) => !v); break;
      case "split-lr": split("horizontal"); break;
      case "split-tb": split("vertical"); break;
      case "split-worktree": void splitIntoWorktree("horizontal"); break;
      case "close-pane": if (layout) closePane(layout.focusedId); break;
      case "collapse-pane": if (layout && multi) toggleCollapse(layout.focusedId); break;
      case "zoom-in": applyZoom(zoom + 0.1); break;
      case "zoom-out": applyZoom(zoom - 0.1); break;
      case "zoom-reset": applyZoom(1); break;
      case "add-app": setAddAppOpen(true); break;
      case "add-mcp": setAddMcpOpen(true); break;
      case "add-skill": setAddSkillOpen(true); break;
      case "mission-control": setMissionControlOpen(true); break;
      case "layout-save": saveLayout(`Layout ${savedLayouts.length + 1}`, captureLayoutState()); break;
      case "shortcuts-help": setHelpOpen((v) => !v); break;
      case "command-palette": setPaletteOpen((v) => !v); break;
    }
  };
  const handlerRef = useRef(onShortcutId);
  handlerRef.current = onShortcutId;

  // Agents drive Even via the bridge /control route → "even-control" event. A
  // ref keeps the once-registered listener pointing at fresh closures.
  const controlRef = useRef<(action: string, params: Record<string, unknown>) => void>(() => {});
  controlRef.current = (action, params) => {
    const s = (k: string) => (typeof params?.[k] === "string" ? (params[k] as string) : undefined);
    switch (action) {
      case "open_app": {
        const id = s("id");
        if (id) openApp(id);
        break;
      }
      case "focus_pane": {
        const p = s("paneId");
        if (p) {
          setCenterVisible(true);
          // The id may be a TAB inside a pane (a docked worktree agent): focus
          // that pane and bring the tab forward.
          const owner = layout
            ? leafNodes(layout.tree).find((n) => n.id !== p && leafTabs(n).some((t) => t.id === p))
            : undefined;
          if (owner) selectPaneTab(owner.id, p);
          else setFocused(p);
        }
        break;
      }
      case "run_in_pane": {
        const p = s("paneId");
        if (p) void invoke("pty_write", { id: p, data: (s("text") ?? "") + "\r" }).catch(() => {});
        break;
      }
      case "launch_agent": {
        const a = s("agentId");
        const t = s("task");
        // Launch the worker in the LAUNCHER's folder (explicit cwd, else the
        // launcher run's repo folder), not whatever folder is selected now.
        const launcherRun = s("launcherRun");
        const launcher = launcherRun
          ? agentRunsRef.current.runs.find((r) => r.run_id === launcherRun)
          : undefined;
        const folder = s("cwd") || launcher?.repo_cwd;
        // An orchestrator-spawned worker runs in its OWN fresh git worktree
        // (isolated) and starts MINIMIZED (collapsed) so a team of them doesn't
        // crowd the workspace; the human expands the ones they want to watch.
        // Manual launch / orchestrate / resume don't auto-worktree.
        if (a && t) void launchSubAgentIsolated(a, t, folder);
        break;
      }
      case "select_folder": {
        const path = s("path");
        if (path) setCwd(path);
        break;
      }
      case "open_browser":
        openBrowser();
        break;
      case "open_code": {
        // Surface a file in the code panel (agents edit files with their own
        // tools; this shows the result to the user). Live view auto-refreshes.
        const path = s("path");
        if (path) openFileInViewer(path);
        break;
      }
      case "focus_section": {
        // Reveal + expand a left-sidebar section (Agents, MCPs, Skills, To-do,
        // Files, …). Show the sidebar first, then signal the section once it has
        // had a tick to (re)mount and register its listener.
        const sec = s("section");
        if (sec) {
          setLeftVisible(true);
          setTimeout(
            () => window.dispatchEvent(new CustomEvent("even-focus-section", { detail: { section: sec } })),
            60
          );
        }
        break;
      }
    }
  };

  // On macOS and Windows the native menu's accelerators drive shortcuts (they
  // fire even when a child webview has focus), so the DOM listener is gated off
  // there to avoid double-firing. Linux uses this capture-phase listener (caught
  // before xterm); it can't see keys while a native webview is focused.
  useEffect(() => {
    if (IS_MAC || IS_WINDOWS) return;
    const onKey = (e: KeyboardEvent) => {
      const id = matchShortcut(e);
      if (!id) return;
      e.preventDefault();
      e.stopPropagation();
      emitShortcut(id);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  // Native menu activations (macOS) → the same shortcut bus.
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    listen<string>("even://menu", (e) => emitShortcut(e.payload)).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);
  // The cursor crossed into a native webview (browser tab / app): the DOM
  // stops receiving pointer events at that boundary with no leave event, so
  // pointer-derived state sticks — the pane-divider hover highlight stayed
  // green until the cursor came back. Synthesize one far-away pointermove on
  // body so react-resizable-panels re-hit-tests and clears its hover state.
  // Suppressed while a pointer button is down: drag handlers (sidebar resize,
  // agent reorder) also listen for document pointermoves, and a fake move at
  // -10000 would yank whatever they're dragging.
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    let buttonDown = false;
    const down = () => (buttonDown = true);
    const up = () => (buttonDown = false);
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("pointerup", up, true);
    window.addEventListener("blur", up);
    listen("even-webview-mouse-entered", () => {
      if (buttonDown) return;
      document.body.dispatchEvent(
        new PointerEvent("pointermove", { bubbles: true, clientX: -10000, clientY: -10000 })
      );
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("blur", up);
    };
  }, []);
  // An agent's pane exiting on its own = the agent finished: post its "done" +
  // resolve its claim (backend) and drop it from the Agents list. A PLAIN pane's
  // shell exiting (the user typed `exit`, or the shell died) closes the pane —
  // a dead terminal sitting in the layout reads as a hang. Agent panes stay so
  // their final output remains readable.
  // A pty-exit carries a SESSION id, which with terminal tabs may be one tab of
  // a pane rather than the pane itself: close just that tab (the last tab
  // closes the pane), and fall back to a plain pane close for unknown ids.
  const paneExit = (sessionId: string) => {
    const leaf = layout
      ? leafNodes(layout.tree).find((n) => leafTabs(n).some((t) => t.id === sessionId))
      : undefined;
    if (leaf) closePaneTab(leaf.id, sessionId);
    else closePane(sessionId);
  };
  const paneExitRef = useRef(paneExit);
  paneExitRef.current = paneExit;
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    listen<string>("pty-exit", (e) => {
      const run = agentRunsRef.current.byPane(e.payload);
      if (run) {
        if (run.status !== "ended") {
          void agentStop(run.run_id)
            .then(() => agentRunsRef.current.refresh())
            .catch(() => {});
        }
        return;
      }
      paneExitRef.current(e.payload);
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);
  useEffect(() => onShortcut((id) => handlerRef.current(id)), []);
  useEffect(
    () =>
      onAgentLaunchRequest((task) => {
        setLaunchPrefill(task);
        setLaunchAgentOpen(true);
      }),
    []
  );

  // Push a workspace snapshot to the bridge so agents can "see everything".
  useEffect(() => {
    const panes = layout
      ? collectLeaves(layout.tree).map((p) => ({
          id: p.id,
          cwd: p.cwd ?? cwd ?? null,
          focused: layout.focusedId === p.id,
          agent: agentRuns.runs.find((r) => r.pane_id === p.id)?.identity ?? null,
        }))
      : [];
    // Pins + installed agent types, so the Agent Pager can offer a phone-side
    // "launch a new agent" picker. Pins live in localStorage (owned by the
    // sidebar); read them here and re-read whenever they change (pinsTick).
    let pinnedFolders: { path: string; name: string }[] = [];
    try {
      const raw = JSON.parse(localStorage.getItem("termem.pins") || "[]");
      if (Array.isArray(raw)) {
        pinnedFolders = raw
          .filter((p) => p && typeof p.path === "string")
          .map((p) => ({ path: p.path as string, name: (p.name as string) || p.path }));
      }
    } catch {
      /* ignore malformed pins */
    }
    const snapshot = {
      selectedFolder: cwd ?? null,
      columns: order.filter(isVisible),
      codeVisible,
      browserVisible,
      agentVisible,
      panes,
      pinnedFolders,
      launchAgents: manage.agents
        .filter((a) => a.present)
        .map((a) => ({ id: a.id, label: a.label })),
      apps: apps.map((a) => ({
        id: a.id,
        name: a.name,
        url: a.url,
        active: appVisible && a.id === activeAppId,
      })),
      agents: agentRuns.runs.map((r) => ({
        runId: r.run_id,
        paneId: r.pane_id,
        identity: r.identity,
        agentId: r.agent_id,
        task: r.task,
        status: r.status,
        orchestrator: r.orchestrator,
        branch: r.branch,
        worktree: r.worktree,
      })),
    };
    void invoke("bridge_set_workspace", {
      json: JSON.stringify({ ok: true, workspace: snapshot }),
    }).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cwd, layout, apps, activeAppId, appVisible, order, leftVisible, centerVisible, codeVisible, browserVisible, agentVisible, agentRuns.runs, manage.agents, pinsTick]);

  // Agent control actions (bridge /control → "even-control") → run them.
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    listen<{ action: string; params: Record<string, unknown> }>("even-control", (e) =>
      controlRef.current(e.payload.action, e.payload.params)
    ).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, []);

  // Feature B: report agent-tab state to the Rust backend whenever it changes,
  // and listen for bridge-initiated tab open/close (from agent MCP tools).
  // Includes remote chats (phone pager / Telegram) alongside real installs so
  // agent-tab MCP tools can enumerate and close them too.
  // Carries BOTH views: the merged strip (what the bridge reports) and the real
  // install list (what the close listener mutates; remote chats live in the hook).
  const agentTabState = {
    allOpenIds,
    allActiveId,
    remoteChatIds: pagerChat.chatIds,
    remoteChats: pagerChat.chats,
    openAgentIds,
    activeAgentId,
  };
  const agentTabRef = useRef(agentTabState);
  agentTabRef.current = agentTabState;
  // Report the tab list to the bridge only when it actually changed: this is a
  // main-thread IPC, and remote chats re-render per streamed token.
  const lastTabReportRef = useRef("");
  const reportAgentTabs = useCallback(() => {
    const { allOpenIds: ids, allActiveId: active, remoteChats: rc } = agentTabRef.current;
    const tabs = ids.map((id) => ({
      install_id: id,
      active: id === active,
      streaming: rc[id]?.sending ?? agentIsStreaming(id),
    }));
    const key = JSON.stringify(tabs);
    if (key === lastTabReportRef.current) return;
    lastTabReportRef.current = key;
    void invoke("even_agent_tabs_report", { tabs }).catch(() => {});
  }, []);
  useEffect(reportAgentTabs, [allOpenIds, allActiveId, pagerChat.chatIds, pagerChat.chats, reportAgentTabs]);
  // Streaming flips don't change the tab list itself, so also re-report when a
  // stream starts or ends, or the bridge would serve stale streaming flags.
  useEffect(() => agentChatSubscribe(reportAgentTabs), [reportAgentTabs]);

  useEffect(() => {
    let unOpen: (() => void) | undefined;
    let unClose: (() => void) | undefined;
    let alive = true;
    listen<{ installId: string }>("even-agent-open", (e) => {
      const id = e.payload.installId;
      setOpenAgentIds((prev) => (prev.includes(id) ? prev : [...prev, id]));
      setActiveAgentId(id);
      setActiveAgentInstallId(id);
      setAgentVisible(true);
    }).then((f) => (alive ? (unOpen = f) : f()));
    listen<{ installId: string }>("even-agent-close", (e) => {
      const id = e.payload.installId;
      // Remote chats (pager/Telegram) close through their own hook, not the
      // openAgentIds list.
      if (agentTabRef.current.remoteChatIds.includes(id)) {
        pagerChat.closeChat(id);
        return;
      }
      const { openAgentIds: ids, activeAgentId: active } = agentTabRef.current;
      const remaining = ids.filter((x) => x !== id);
      setOpenAgentIds(remaining);
      if (remaining.length === 0 && agentTabRef.current.remoteChatIds.length === 0) {
        setAgentVisible(false);
      }
      if (id === active) {
        const next = remaining[remaining.length - 1] ?? "";
        setActiveAgentId(next);
        setActiveAgentInstallId(next || undefined);
      }
    }).then((f) => (alive ? (unClose = f) : f()));
    return () => {
      alive = false;
      unOpen?.();
      unClose?.();
    };
  }, []);

  const multi = layout ? leafIds(layout.tree).length > 1 : false;

  return (
    <TooltipProvider delayDuration={300}>
      <div className="flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground">
        <TopBar
          leftOpen={leftVisible}
          terminalOpen={centerVisible}
          onToggleLeft={() => setLeftVisible((v) => !v)}
          onToggleTerminal={() => setCenterVisible((v) => !v)}
          zoom={zoom}
          onSplitLR={() => split("horizontal")}
          onSplitTB={() => split("vertical")}
          onSplitWorktree={() => void splitIntoWorktree("horizontal")}
          onManageWorktrees={() => setWorktreeMgrOpen(true)}
          onZoomIn={() => applyZoom(zoom + 0.1)}
          onZoomOut={() => applyZoom(zoom - 0.1)}
          onOpenCode={() => setCodeVisible((v) => !v)}
          codeActive={codeVisible}
          onOpenBrowser={() => setBrowserVisible((v) => !v)}
          browserActive={browserVisible}
          onOpenAgent={() => setAgentVisible((v) => !v)}
          agentActive={agentVisible}
          repoCwd={cwd}
          regions={visibleOrder.map((k) => ({ key: k, name: REGION_NAME[k] }))}
          onMoveRegion={(k, d) => moveRegion(k as Region, d)}
          savedLayouts={savedLayouts}
          onApplyLayout={(id) => {
            const l = savedLayouts.find((x) => x.id === id);
            if (l) applyLayout(l);
          }}
          onSaveLayout={(name) => saveLayout(name, captureLayoutState())}
          onRenameLayout={renameLayout}
          onRemoveLayout={removeLayout}
          onShowShortcuts={() => setHelpOpen(true)}
          themeMode={themeMode}
          onThemeMode={setThemeMode}
        />

        {/* onLayout: column size changes (split toggle, region reorder, drags)
            translate native-webview holders without resizing them, which
            ResizeObserver can't see — nudge every native pane to re-bound. */}
        <ResizablePanelGroup
          ref={colGroupRef}
          direction="horizontal"
          className="flex-1"
          autoSaveId="even.columns.v1"
          onLayout={() => nudgeNativeLayout()}
        >
          {visibleOrder.map((region, i) => {
            // Low minimums and no maximums: a panel can be dragged up to ~95%
            // (the others shrink to their small minimum but stay visible).
            const size: Record<Region, { min: number; def?: number; max?: number; cls?: string }> = {
              left: { min: 5, def: 21, cls: "bg-sidebar" },
              center: { min: 5 },
              code: { min: 5, def: 30 },
              browser: { min: 5, def: 32 },
              agent: { min: 5, def: 30 },
              memory: { min: 5, def: 28 },
              computer: { min: 5, def: 40 },
              right2: { min: 5, def: 30 },
              app: { min: 5, def: 28 },
            };
            const s = size[region];
            return (
              <Fragment key={region}>
                {i > 0 && <ResizableHandle />}
                <ResizablePanel
                  id={region}
                  order={i + 1}
                  minSize={s.min}
                  defaultSize={s.def}
                  maxSize={s.max}
                  className={s.cls}
                >
                  {region === "left" && (
                    <LeftSidebar
                      selected={cwd}
                      onSelect={setCwd}
                      openFile={openFile}
                      onOpenFile={openFileInViewer}
                      onResume={resumeSession}
                      apps={apps}
                      activeAppId={appVisible ? activeAppId : undefined}
                      onOpenApp={openApp}
                      onOpenAddApp={() => setAddAppOpen(true)}
                      onRemoveApp={onRemoveApp}
                      manage={manage}
                      onOpenSkillDoc={openSkillDoc}
                      onAddMcp={() => setAddMcpOpen(true)}
                      onAddSkill={() => setAddSkillOpen(true)}
                      agentRuns={agentRuns.runs}
                      onLaunchAgent={() => setLaunchAgentOpen(true)}
                      onStopAgent={stopAgent}
                      onTailAgent={tailAgent}
                      onReviewAgent={reviewAgent}
                      onResumeAgent={resumeAgentRun}
                      onDiscardAgent={discardAgent}
                      onReplayAgent={setReplayRun}
                      onOpenAgentChat={openAgentChat}
                    />
                  )}
                  {region === "center" && layout && (
                    <PaneArea
                      tree={layout.tree}
                      focusedId={layout.focusedId}
                      multi={multi}
                      getLabel={paneLabel}
                      onFocus={setFocused}
                      onClose={closePane}
                      onToggleCollapse={toggleCollapse}
                      onSelectTab={selectPaneTab}
                      onAddTab={addPaneTab}
                      onCloseTab={closePaneTab}
                    />
                  )}
                  {region === "code" && (
                    <CodePane
                      openFile={openFile}
                      editable={codeEditable}
                      isDefault={codeIsDefault}
                      repoCwd={cwd}
                      onClose={() => setCodeVisible(false)}
                    />
                  )}
                  {region === "browser" && (
                    <BrowserColumn paneId="a" zoom={zoom} visible={browserVisible} />
                  )}
                  {region === "memory" && (
                    <div className="flex h-full min-h-0 flex-col overflow-hidden">
                      <div className="flex items-center justify-between border-b border-border/40 px-3 py-1.5 text-[11px] text-muted-foreground">
                        <span>Memory</span>
                        <button
                          type="button"
                          onClick={() => setMemoryVisible(false)}
                          className="rounded px-1 hover:text-foreground"
                          title="Close"
                        >
                          <Icon icon={Icons.close} className="size-3.5" />
                        </button>
                      </div>
                      <MemoryPane className="min-h-0 flex-1" />
                    </div>
                  )}
                  {region === "computer" && (
                    <ComputerColumn
                      openIds={openComputerIds}
                      activeId={activeComputerId}
                      onActivate={setActiveComputerId}
                      onCloseTab={closeComputerTab}
                      onClose={() => setComputerVisible(false)}
                    />
                  )}
                  {region === "agent" && (
                    <AgentChatPanel
                      installId={activeAgentInstallId}
                      openIds={allOpenIds}
                      activeId={allActiveId}
                      cwd={cwd}
                      onClose={() => setAgentVisible(false)}
                      remoteChats={pagerChat.chats}
                      onSendRemote={pagerChat.sendTurn}
                      onCloseRemote={(chatId) => pagerChat.closeChat(chatId)}
                      onActivate={(id) => {
                        // Remote chats have no install record; they activate
                        // through the pager hook. Real agent IDs must also
                        // clear the remote focus, or allActiveId keeps
                        // resolving to the remote chat.
                        if (remoteChatIds.includes(id)) {
                          pagerChat.activateChat(id);
                        } else {
                          pagerChat.activateChat(null);
                          setActiveAgentId(id);
                          setActiveAgentInstallId(id);
                        }
                      }}
                      onCloseTab={(id) => {
                        if (remoteChatIds.includes(id)) {
                          pagerChat.closeChat(id);
                        } else {
                          handleCloseAgentTab(id);
                        }
                      }}
                      onReplaceTab={(oldId, newId) => {
                        // An update install superseded oldId; follow it.
                        setOpenAgentIds((ids) => {
                          if (ids.includes(newId)) return ids.filter((i) => i !== oldId);
                          return ids.map((i) => (i === oldId ? newId : i));
                        });
                        setActiveAgentId((cur) => (cur === oldId ? newId : cur));
                        setActiveAgentInstallId((cur) => (cur === oldId ? newId : cur));
                      }}
                    />
                  )}
                  {region === "right2" && (
                    <BrowserColumn paneId="b" zoom={zoom} visible={splitBrowser} />
                  )}
                  {region === "app" && activeApp && (
                    <AppColumn app={activeApp} zoom={zoom} onClose={() => setAppVisible(false)} />
                  )}
                </ResizablePanel>
              </Fragment>
            );
          })}
        </ResizablePanelGroup>
      </div>

      {addAppOpen && (
        <AddAppDialog
          onClose={() => setAddAppOpen(false)}
          onAdd={(name, url) => onAddApp(name, url)}
        />
      )}
      {launchAgentOpen && (
        <LaunchAgentDialog
          agents={manage.agents}
          cwd={cwd}
          initialTask={launchPrefill}
          onClose={() => {
            setLaunchAgentOpen(false);
            setLaunchPrefill("");
          }}
          onLaunch={launchAgent}
          onOrchestrate={orchestrateAgent}
        />
      )}
      {replayRun && <RunReplay run={replayRun} onClose={() => setReplayRun(null)} />}
      {addMcpOpen && (
        <AddMcpDialog
          agents={manage.agents}
          onClose={() => setAddMcpOpen(false)}
          onAdd={manage.mcpAdd}
          onAddHttp={manage.mcpAddHttp}
        />
      )}
      {missionControlOpen && (
        <MissionControlDialog onClose={() => setMissionControlOpen(false)} />
      )}
      {addSkillOpen && (
        <AddSkillDialog
          agents={manage.agents}
          onClose={() => setAddSkillOpen(false)}
          onCreate={manage.skillCreate}
          onImport={manage.skillImport}
          onOpenDoc={(doc) => {
            setCodeEditable(true);
            setCodeIsDefault(false);
            setOpenFile(doc);
            setCodeVisible(true);
          }}
        />
      )}
      {helpOpen && <ShortcutsHelp onClose={() => setHelpOpen(false)} />}
      <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} />
      {worktreeMgrOpen && (
        <WorktreeManager
          cwd={
            (layout && leafNodes(layout.tree).find((n) => n.id === layout.focusedId)?.cwd) ||
            cwd ||
            ""
          }
          onOpen={openWorktree}
          onClose={() => setWorktreeMgrOpen(false)}
        />
      )}

      <UpdateBanner />

      {viewMode === "assistant" && <AssistantView />}
      {gates.length > 0 && (
        <div ref={gatesRef} className="fixed bottom-4 right-4 z-50 flex w-96 max-w-[90vw] flex-col gap-2">
          {gates.map((g) => {
            const ex = explainCommand(g.tool, g.command);
            // The agent's own summary reads best; the local explainer is the
            // fallback. Risk labels are ALWAYS ours, never the agent's.
            const ungranted = g.kind === "ungranted";
            // A tainted capability crossing: the agent read untrusted content
            // earlier this session and now wants to make a write its own
            // manifest blocks after such a read. Approval is for this one call.
            const crossing = g.kind === "crossing";
            const headline =
              g.description?.trim() ||
              (ungranted
                ? `Wants to use ${g.tool.replace(/^mcp__/, "").replace(/__/g, " · ")}, which is outside its granted capabilities.`
                : crossing
                  ? `Wants to run ${g.tool} after reading untrusted content this session.`
                  : ex.summary);
            return (
            <div
              key={g.gateId}
              className="overflow-hidden rounded-lg border border-border bg-popover shadow-lg duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
            >
              <div className="flex items-center gap-2 border-b border-border px-3 py-2">
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
                <span className="text-[13px] font-medium text-foreground">
                  {ungranted
                    ? "Agent wants a new tool"
                    : crossing
                      ? "Agent wants to act on untrusted input"
                      : "Agent needs your approval"}
                </span>
                <span className="ml-auto min-w-0 truncate text-[11px] text-muted-foreground">
                  {g.identity}
                </span>
              </div>
              <div className="flex flex-col gap-2 p-3">
                <p className="text-[13px] leading-snug text-foreground">{headline}</p>
                {ex.steps.length > 1 && (
                  <ol className="flex list-decimal flex-col gap-0.5 pl-5 text-[11px] leading-relaxed text-muted-foreground">
                    {ex.steps.map((s, i) => (
                      <li key={i}>{s}</li>
                    ))}
                  </ol>
                )}
                {ex.risks.length > 0 && (
                  <div className="flex flex-wrap gap-1">
                    {ex.risks.map((r) => (
                      <span
                        key={r}
                        className="rounded-full bg-warning/15 px-2 py-0.5 text-[10px] font-medium text-warning"
                      >
                        {r}
                      </span>
                    ))}
                  </div>
                )}
                <details>
                  <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                    Exact command
                  </summary>
                  <pre className="mt-1 max-h-28 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed text-foreground/90">
                    {g.command}
                  </pre>
                </details>
                {g.cwd && (
                  <p className="truncate text-[10px] text-muted-foreground" title={g.cwd}>
                    in {g.cwd}
                  </p>
                )}
              </div>
              <div className="flex justify-end gap-2 border-t border-border px-3 py-2">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => decideGate(g.gateId, false, "Denied in Even")}
                  data-even-ui="gate-deny"
                >
                  Deny
                </Button>
                {g.kind === "ungranted" ? (
                  <>
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => decideGate(g.gateId, true, "Allowed once in Even")}
                    >
                      Allow once
                    </Button>
                    <Button
                      size="sm"
                      onClick={() => decideGate(g.gateId, true, "Always allowed in Even", "always")}
                    >
                      Always allow
                    </Button>
                  </>
                ) : (
                  <Button size="sm" onClick={() => decideGate(g.gateId, true)}>
                    Approve
                  </Button>
                )}
              </div>
            </div>
            );
          })}
        </div>
      )}

      {notice && (
        <div
          ref={noticeRef}
          className="fixed bottom-4 left-1/2 z-50 flex -translate-x-1/2 items-center gap-3 rounded-lg border border-border bg-popover px-4 py-2.5 text-[13px] text-foreground shadow-2xl duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
        >
          <span>{notice}</span>
          <button
            onClick={() => setNotice("")}
            className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={13} />
          </button>
        </div>
      )}

      <Tour steps={tourSteps} />
      <AssistantGuide befores={guideBefores} />
    </TooltipProvider>
  );
}
