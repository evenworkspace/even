import { useEffect, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import { Tooltip, TooltipTrigger, TooltipContent } from "@/components/ui/tooltip";
import { pushOverlay } from "@/lib/overlay";
import { LayoutsMenu } from "@/components/LayoutsMenu";
import { WorktreeMenu } from "@/components/WorktreeMenu";
import { ThemeSwitcher } from "@/components/ThemeSwitcher";
import { SettingsMenu } from "@/components/SettingsMenu";
import { ModeSwitch } from "@/components/ModeSwitch";
import { BrandMark } from "@/components/BrandMark";
import { GithubTopBarCi } from "@/integrations/github/TopBarCi";
import { BrowserSpacesPill } from "@/components/BrowserSpacesPill";
import { useSplitBrowser, useFocusedBrowser } from "@/lib/browserSplit";
import { openThemePicker } from "@/lib/themePickerBus";
import { IS_MAC } from "@/lib/shortcuts";
import type { SavedLayout } from "@/lib/layouts";
import type { ThemeMode } from "@/lib/theme";

function IconButton({
  icon,
  label,
  active,
  onClick,
}: {
  icon: IconKind;
  label: string;
  active?: boolean;
  onClick?: () => void;
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon-sm"
          onClick={onClick}
          className={active ? "text-primary" : undefined}
        >
          <Icon icon={icon} size={17} />
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

export function TopBar({
  leftOpen,
  terminalOpen,
  onToggleLeft,
  onToggleTerminal,
  zoom,
  onSplitLR,
  onSplitTB,
  onSplitWorktree,
  onManageWorktrees,
  onZoomIn,
  onZoomOut,
  onOpenCode,
  codeActive,
  onOpenBrowser,
  browserActive,
  onOpenAgent,
  agentActive,
  repoCwd,
  regions,
  onMoveRegion,
  savedLayouts,
  onApplyLayout,
  onSaveLayout,
  onRenameLayout,
  onRemoveLayout,
  onShowShortcuts,
  themeMode,
  onThemeMode,
}: {
  leftOpen: boolean;
  terminalOpen: boolean;
  onToggleLeft: () => void;
  onToggleTerminal: () => void;
  zoom: number;
  onSplitLR: () => void;
  onSplitTB: () => void;
  onSplitWorktree: () => void;
  onManageWorktrees: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onOpenCode: () => void;
  codeActive: boolean;
  onOpenBrowser: () => void;
  browserActive: boolean;
  onOpenAgent: () => void;
  agentActive: boolean;
  repoCwd?: string;
  regions: { key: string; name: string }[];
  onMoveRegion: (key: string, dir: -1 | 1) => void;
  savedLayouts: SavedLayout[];
  onApplyLayout: (id: string) => void;
  onSaveLayout: (name: string) => void;
  onRenameLayout: (id: string, name: string) => void;
  onRemoveLayout: (id: string) => void;
  onShowShortcuts: () => void;
  themeMode: ThemeMode;
  onThemeMode: (m: ThemeMode) => void;
}) {
  const [arrange, setArrange] = useState(false);
  // macOS hides the traffic lights in fullscreen until you hover the top edge.
  // Track fullscreen + that hover so the brand can sit flush-left when the lights
  // are hidden and slide right (clearing them) when they reappear.
  const [fullscreen, setFullscreen] = useState(false);
  const [topHover, setTopHover] = useState(false);

  useEffect(() => {
    if (!IS_MAC) return;
    const w = getCurrentWebviewWindow();
    let un: (() => void) | undefined;
    const sync = () => w.isFullscreen().then(setFullscreen).catch(() => {});
    sync();
    w.onResized(sync).then((f) => (un = f)).catch(() => {});
    return () => un?.();
  }, []);

  useEffect(() => {
    if (!IS_MAC || !fullscreen) {
      setTopHover(false);
      return;
    }
    // The native title bar (with the lights) reveals when the cursor reaches the
    // top edge; approximate "lights shown" by the cursor being in the top band.
    const onMove = (e: MouseEvent) => setTopHover(e.clientY < 34);
    window.addEventListener("mousemove", onMove);
    return () => window.removeEventListener("mousemove", onMove);
  }, [fullscreen]);

  // Clear the macOS traffic lights at the top-left. The top bar scales with the
  // webview zoom but the native lights don't, so the CSS inset must grow as zoom
  // shrinks (inset * zoom must exceed the lights' ~80 device px). When the lights
  // are hidden (fullscreen, not hovering the top) the brand sits flush-left. On
  // Windows / Linux the window controls are elsewhere, so just a small inset.
  const lightsShown = !IS_MAC ? true : !fullscreen || topHover;
  const brandPadLeft = !IS_MAC ? 12 : lightsShown ? Math.ceil(82 / zoom) : 14;
  const [splitOn] = useSplitBrowser();
  const focusedBrowser = useFocusedBrowser();
  // One picker that follows the browser you're working in (the focused pane). When
  // split, clicking into a browser focuses it and the picker switches to its space.
  const browserScope = splitOn ? focusedBrowser : "a";
  const showSpaces = browserActive || splitOn;
  // Hide the browser webview while this popover is open so it shows on top.
  useEffect(() => (arrange ? pushOverlay() : undefined), [arrange]);

  // Move the window by dragging the title-bar strips. `data-tauri-drag-region`
  // is unreliable on macOS under an overlay title bar (Windows drags via its
  // native title bar, which is why only macOS was stuck), so start the native
  // drag ourselves on a primary-button press; a double-click zooms, matching the
  // OS. Only wired to non-interactive strips, so buttons still click normally.
  const onTitlebarDrag = (e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    const win = getCurrentWebviewWindow();
    if (e.detail === 2) void win.toggleMaximize();
    else void win.startDragging();
  };
  return (
    // `relative z-40` puts the top bar (and its dropdowns: Spaces picker, arrange,
    // layouts) in a stacking context ABOVE the fullscreen browser holder (z-30), so
    // a space/menu dropdown is never hidden under a full-width browser. Still below
    // modals (z-50), which should cover the top bar.
    <div className="relative z-40 flex h-11 shrink-0 items-center border-b border-border bg-sidebar pr-2">
      {/* brand mark, inset past the macOS traffic lights (slides left when they
          hide in fullscreen) */}
      <div
        data-tour="brand"
        className="flex h-full shrink-0 items-center transition-[padding] duration-300 ease-out"
        style={{ paddingLeft: brandPadLeft }}
        onMouseDown={onTitlebarDrag}
      >
        {/* On-brand always: the mark uses the constant --brand token (mode-aware
            green), never the theme's --primary, so the logo stays Even across
            every theme. */}
        <BrandMark size={18} className="text-[var(--brand)]" />
      </div>
      <ModeSwitch className="ml-2" />
      {/* draggable title-bar area */}
      <div className="h-full flex-1" onMouseDown={onTitlebarDrag} />

      <div className="flex shrink-0 items-center gap-1">
        {/* browser Spaces picker — only while a browser pane is visible (so a space
            dropdown can't sit under a pane tab), following the focused browser */}
        {showSpaces && <BrowserSpacesPill scope={browserScope} />}
        {showSpaces && <Separator orientation="vertical" className="mx-1 h-5" />}
        {/* live GitHub CI + git status — first among the right-side icons */}
        <GithubTopBarCi repoCwd={repoCwd} />
        {/* pane splitting */}
        <IconButton icon={Icons.splitLR} label="Split left / right" onClick={onSplitLR} />
        <IconButton icon={Icons.splitTB} label="Split top / bottom" onClick={onSplitTB} />
        <WorktreeMenu onSplit={onSplitWorktree} onManage={onManageWorktrees} />
        <Separator orientation="vertical" className="mx-1 h-5" />
        {/* detached columns: code · browser · Even Agents (each toggles on its own) */}
        <IconButton
          icon={Icons.fileCode}
          label="Toggle Code"
          active={codeActive}
          onClick={onOpenCode}
        />
        <span data-tour="browser" className="inline-flex">
          <IconButton
            icon={Icons.globe}
            label="Toggle Browser"
            active={browserActive}
            onClick={onOpenBrowser}
          />
        </span>
        <IconButton
          icon={Icons.agents}
          label="Toggle Even Agents"
          active={agentActive}
          onClick={onOpenAgent}
        />
        <Separator orientation="vertical" className="mx-1 h-5" />
        {/* arrange columns */}
        <div className="relative">
          <IconButton
            icon={Icons.grip}
            label="Arrange columns"
            active={arrange}
            onClick={() => setArrange((v) => !v)}
          />
          {arrange && (
            <>
              <div className="fixed inset-0 z-40" onMouseDown={() => setArrange(false)} />
              <div className="absolute right-0 top-full z-50 mt-1 w-44 rounded border border-border bg-popover p-1 shadow-xl">
                <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">
                  Column order
                </div>
                {regions.map((r, i) => (
                  <div key={r.key} className="flex items-center gap-1 rounded px-2 py-1 text-[11px] text-foreground/90">
                    <span className="flex-1 truncate">{r.name}</span>
                    <button
                      disabled={i === 0}
                      onClick={() => onMoveRegion(r.key, -1)}
                      title="Move left"
                      className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-25"
                    >
                      <Icon icon={Icons.back} size={13} />
                    </button>
                    <button
                      disabled={i === regions.length - 1}
                      onClick={() => onMoveRegion(r.key, 1)}
                      title="Move right"
                      className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-25"
                    >
                      <Icon icon={Icons.forward} size={13} />
                    </button>
                  </div>
                ))}
              </div>
            </>
          )}
        </div>
        {/* saved layouts */}
        <LayoutsMenu
          layouts={savedLayouts}
          onApply={onApplyLayout}
          onSaveCurrent={onSaveLayout}
          onRename={onRenameLayout}
          onRemove={onRemoveLayout}
        />
        <Separator orientation="vertical" className="mx-1 h-5" />
        {/* sidebar + terminal toggles */}
        <IconButton
          icon={Icons.panelLeft}
          label="Toggle left sidebar"
          active={leftOpen}
          onClick={onToggleLeft}
        />
        <IconButton
          icon={Icons.terminal}
          label="Toggle terminal"
          active={terminalOpen}
          onClick={onToggleTerminal}
        />
        <Separator orientation="vertical" className="mx-1 h-5" />
        {/* quick-access Themes gallery, paired with the light/dark switcher */}
        <IconButton icon={Icons.palette} label="Themes" onClick={openThemePicker} />
        <ThemeSwitcher mode={themeMode} onMode={onThemeMode} />
        {/* dock for minimized dialog pills — lives in the DOM chrome above
            all native webviews that would otherwise hide a fixed-position pill */}
        <div id="even-minimized-dock" className="flex items-center gap-1" />
        <IconButton icon={Icons.command} label="Shortcuts & help (⌘/)" onClick={onShowShortcuts} />
        <SettingsMenu />
        <Separator orientation="vertical" className="mx-1 h-5" />
        {/* zoom (resize) — anchored at the extreme right */}
        <IconButton icon={Icons.fontMinus} label="Zoom out" onClick={onZoomOut} />
        <span className="w-9 text-center text-[11px] tabular-nums text-muted-foreground">
          {Math.round(zoom * 100)}%
        </span>
        <IconButton icon={Icons.fontPlus} label="Zoom in" onClick={onZoomIn} />
      </div>
    </div>
  );
}
