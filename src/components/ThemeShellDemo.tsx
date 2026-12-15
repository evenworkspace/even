import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { InputGroup, InputGroupTextarea } from "@/components/ui/input-group";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { NavGroup } from "@/components/NavGroup";
import type { NavColor } from "@/lib/themes/navColors";
import { IntegrationLogo } from "@/integrations/logos";
import { ModeSwitchView } from "@/components/ModeSwitch";
import { TooltipProvider } from "@/components/ui/tooltip";
import { ThemeFxRoot } from "@/components/ThemeFx";
import { applyTheme, getActiveTheme, onThemeChange, terminalPalettes, themeById } from "@/lib/themes/engine";
import { PRESETS } from "@/lib/themes/presets";
import type { Theme } from "@/lib/themes/types";

// DEV-only harness (main.tsx gates it behind ?themeshell). Renders a stand-in
// for Even's shell with the same fx hooks the real one carries (data-fx-host,
// data-fx-surface, data-even-selected, pane tabs, the composer input group,
// dialog content), so a theme's gradients, motion, effect and component styles
// can be screenshotted in a plain browser without Tauri.
//
// URL: ?themeshell&theme=<id>&mode=light|dark. A theme object that is not a
// preset (a user's custom theme under test) can be applied with
// window.__evenShellTheme(theme, dark); nothing is written to localStorage.

declare global {
  interface Window {
    __evenShellTheme?: (t: Theme, dark: boolean) => void;
    __evenPresetIds?: string[];
    __evenThemeById?: (id: string) => Theme;
  }
}

function setDark(dark: boolean) {
  document.documentElement.classList.toggle("dark", dark);
  window.dispatchEvent(new CustomEvent("even:theme", { detail: { mode: dark ? "dark" : "light", dark } }));
}

const ROWS = ["even-app", "storefront", "notes"];
type NavItem = { label: string; tint?: NavColor; logo?: string; icon: IconKind; count?: number };
const NAV: { id: string; label: string; items: NavItem[] }[] = [
  { id: "project", label: "Project", items: [
    { label: "Pinned", icon: Icons.pin, tint: "pinned", count: 3 },
    { label: "Files", icon: Icons.folder, tint: "files" },
    { label: "Changes", icon: Icons.fileCode, tint: "changes", count: 7 },
    { label: "Sessions", icon: Icons.sessions, tint: "sessions", count: 42 },
    { label: "To-do", icon: Icons.todo, tint: "todo" },
  ] },
  { id: "agents", label: "Agents", items: [
    { label: "Coding agents", icon: Icons.agents, tint: "subagents", count: 2 },
    { label: "Even agents", icon: Icons.agents, logo: "agents", count: 9 },
    { label: "Skills", icon: Icons.skill, tint: "skills", count: 38 },
    { label: "MCPs", icon: Icons.mcp, tint: "mcps", count: 12 },
  ] },
  { id: "connections", label: "Connections", items: [
    { label: "Connect", icon: Icons.key, logo: "connect", count: 8 },
    { label: "Apps", icon: Icons.apps, tint: "apps", count: 6 },
  ] },
  { id: "computer", label: "On this computer", items: [
    { label: "Stacks", icon: Icons.apps, logo: "stacks", count: 3 },
    { label: "LLMs", icon: Icons.globe, logo: "llms" },
    { label: "Computers", icon: Icons.apps, logo: "computers", count: 4 },
  ] },
];

export function ThemeShellDemo() {
  const [theme, setTheme] = useState<Theme>(getActiveTheme);
  const [, bump] = useState(0);
  useEffect(() => {
    document.getElementById("even-splash")?.remove();
    const q = new URLSearchParams(location.search);
    const id = q.get("theme");
    setDark(q.get("mode") !== "light");
    if (id) applyTheme(themeById(id));
    window.__evenPresetIds = PRESETS.map((p) => p.id);
    window.__evenThemeById = themeById;
    window.__evenShellTheme = (t, dark) => {
      setDark(dark);
      applyTheme(t);
    };
    return onThemeChange(() => {
      setTheme(getActiveTheme());
      bump((n) => n + 1);
    });
  }, []);
  const dark = document.documentElement.classList.contains("dark");
  const term = terminalPalettes(theme)[dark ? "dark" : "light"];

  return (
    <div data-fx-host="app" data-fx-surface="app" className="flex h-screen w-screen flex-col overflow-hidden bg-background text-foreground">
      {/* title bar */}
      <div data-fx-surface="titlebar" className="relative z-40 flex h-11 shrink-0 items-center gap-1 border-b border-border bg-sidebar pr-2 pl-20">
        <Button variant="ghost" size="icon-sm" data-even-selected="" className="text-primary"><Icon icon={Icons.panelLeft} size={17} /></Button>
        <Button variant="ghost" size="icon-sm"><Icon icon={Icons.terminal} size={17} /></Button>
        <Button variant="ghost" size="icon-sm"><Icon icon={Icons.globe} size={17} /></Button>
        <Button variant="ghost" size="icon-sm" data-even-selected="" className="text-primary"><Icon icon={Icons.agents} size={17} /></Button>
        <div className="flex-1 text-center text-xs text-muted-foreground">
          <span data-even-heading className="font-medium text-sidebar-foreground">{theme.name}</span> · {dark ? "dark" : "light"}
        </div>
        {/* The real switch in its three states: Assistant active, Workspace
            active, Workspace active with the bypass bolt appended. */}
        <TooltipProvider>
        <div data-even-ui="modeswitch-states" className="flex items-center gap-3">
          <ModeSwitchView mode="assistant" bypass={false} eaBg={false} eaNew={false} onSelect={() => {}} />
          <ModeSwitchView mode="workspace" bypass={false} eaBg={false} eaNew onSelect={() => {}} />
          <ModeSwitchView mode="workspace" bypass eaBg={false} eaNew={false} onSelect={() => {}} />
        </div>
        </TooltipProvider>
      </div>

      <div className="flex min-h-0 flex-1">
        {/* sidebar */}
        <div data-fx-surface="sidebar" className="flex w-60 shrink-0 flex-col border-r border-sidebar-border bg-sidebar text-sidebar-foreground">
          {/* The real sidebar sections, in the app's groups and order. */}
          <div data-even-ui="nav-sections">
            {NAV.map((g) => (
              <NavGroup key={g.id} id={g.id} label={g.label}>
                {g.items.map((it) => (
                  <CollapsibleSection
                    key={it.label}
                    icon={it.icon}
                    tint={it.tint}
                    iconNode={it.logo && <IntegrationLogo id={it.logo} size={15} className="shrink-0" />}
                    label={it.label}
                    count={it.count}
                    defaultOpen={it.label === "Pinned"}
                  >
                    {it.label === "Pinned" &&
                      ROWS.map((r, i) => (
                        <div key={r} data-even-selected={i === 0 ? "" : undefined}
                          className={"flex items-center gap-2 rounded-md px-2.5 py-1 text-[13px] " + (i === 0 ? "bg-accent text-accent-foreground" : "text-foreground/80")}>
                          <Icon icon={i === 0 ? Icons.folderOpen : Icons.folder} size={15} /> {r}
                        </div>
                      ))}
                  </CollapsibleSection>
                ))}
              </NavGroup>
            ))}
          </div>
        </div>

        {/* center: pane tabs + terminal + settings card */}
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex h-7 shrink-0 items-end gap-0.5 bg-muted/40 px-1">
            {["zsh", "claude", "vitest"].map((t, i) => (
              <div key={t} data-slot="pane-tab" data-active={i === 1 ? "true" : undefined}
                className={"flex h-6 w-28 items-center gap-1.5 rounded-t px-2 text-[11px] " + (i === 1 ? "bg-background text-foreground" : "text-muted-foreground")}>
                <Icon icon={i === 1 ? Icons.agents : Icons.terminal} size={11} className="text-primary" /> {t}
              </div>
            ))}
          </div>
          <div className="h-40 shrink-0 overflow-hidden px-3 py-2 font-mono text-[12px] leading-5" style={{ background: term.background, color: term.foreground }}>
            <div><span style={{ color: term.green }}>➜</span> <span style={{ color: term.cyan }}>theme-refresh</span> <span style={{ color: term.blue }}>git:(</span><span style={{ color: term.red }}>even/theme-refresh</span><span style={{ color: term.blue }}>)</span> npx vitest run</div>
            <div style={{ color: term.brightBlack }}> RUN  v4.1.12</div>
            <div><span style={{ color: term.green }}>✓</span> src/lib/themes/fx.test.ts <span style={{ color: term.brightBlack }}>(38 tests)</span></div>
            <div><span style={{ color: term.yellow }}>!</span> warning: <span style={{ color: term.magenta }}>contrast</span> clamp applied</div>
            <div><span style={{ color: term.red }}>✗</span> 0 failed  <span style={{ color: term.green }}>73 passed</span></div>
            <div><span style={{ color: term.green }}>➜</span> <span className="inline-block h-4 w-2 align-middle" style={{ background: term.cursor }} /></div>
          </div>
          <div className="min-h-0 flex-1 overflow-hidden p-4">
            <div data-slot="dialog-content" className="rounded-lg border border-border bg-card p-4 text-card-foreground shadow-lg">
              <div className="mb-3 flex items-baseline justify-between">
                <h2 data-slot="dialog-title" className="text-base font-semibold">Settings</h2>
                <span className="text-xs text-muted-foreground">Appearance and controls</span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Button>Save changes</Button>
                <Button variant="secondary">Secondary</Button>
                <Button variant="outline">Outline</Button>
                <Button variant="ghost">Ghost</Button>
                <Button variant="destructive">Delete</Button>
                <Button size="sm">Small</Button>
              </div>
              <div className="mt-3 grid grid-cols-2 gap-2">
                <Input placeholder="Search the workspace…" />
                <Input defaultValue="~/Documents/Even" />
              </div>
              <div className="mt-3 flex flex-wrap items-center gap-2">
                <Badge>Default</Badge>
                <Badge variant="secondary">Secondary</Badge>
                <Badge variant="outline">Outline</Badge>
                <Badge variant="destructive">Error</Badge>
                <span className="ml-2 flex items-center gap-1.5 text-xs"><span className="size-2 rounded-full bg-success" />running</span>
                <span className="flex items-center gap-1.5 text-xs"><span className="size-2 rounded-full bg-warning" />pending</span>
                <span className="flex items-center gap-1.5 text-xs"><span className="size-2 rounded-full bg-info" />info</span>
              </div>
              <Tabs defaultValue="a" className="mt-3">
                <TabsList>
                  <TabsTrigger value="a">General</TabsTrigger>
                  <TabsTrigger value="b">Themes</TabsTrigger>
                  <TabsTrigger value="c">Agents</TabsTrigger>
                </TabsList>
                <TabsContent value="a" className="text-sm text-muted-foreground">
                  Muted body text sits here so its contrast is visible on the card.
                </TabsContent>
              </Tabs>
            </div>
          </div>
        </div>

        {/* agent panel */}
        <div data-fx-surface="panel" data-chat-drop className="flex w-80 shrink-0 flex-col border-l border-border bg-card">
          <div className="flex h-9 items-center gap-2 border-b border-border px-3 text-xs">
            <Icon icon={Icons.agents} size={14} className="text-primary" />
            <span data-even-heading className="font-medium">Nova</span>
            <Badge variant="secondary" className="ml-auto">Opus</Badge>
          </div>
          <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden p-3 text-sm">
            <div className="ml-auto max-w-[85%] rounded-lg bg-secondary px-3 py-2 text-secondary-foreground">Rebuild every theme with the new features.</div>
            <div className="text-card-foreground">On it. I read the engine first, then each preset gets surfaces, components and a careful contrast pass.</div>
            <div className="text-xs text-muted-foreground">Ran 6 tools · 41s</div>
            <div className="rounded-md border border-border bg-muted/50 p-2 font-mono text-[11px] text-muted-foreground">validateTheme(t) → []</div>
          </div>
          <div data-fx-surface="composer" className="relative shrink-0 px-2 pb-2">
            <InputGroup>
              <InputGroupTextarea placeholder="Message Nova…" rows={2} />
            </InputGroup>
          </div>
        </div>
      </div>
      <ThemeFxRoot assistant={false} layoutKey={theme.id} />
    </div>
  );
}
