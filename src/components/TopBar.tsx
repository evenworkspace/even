import { useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import { Tooltip, TooltipTrigger, TooltipContent } from "@/components/ui/tooltip";
import { LayoutsList } from "@/components/LayoutsMenu";
import { BarHead, BarItem, BarMenu } from "@/components/BarMenu";
import { ModePicker, TextSize } from "@/components/AppearanceControls";
import { SettingsMenu } from "@/components/SettingsMenu";
import { TitlebarLead } from "@/components/TitlebarLead";
import { GithubTopBarCi } from "@/integrations/github/TopBarCi";
import { BrowserSpacesPill } from "@/components/BrowserSpacesPill";
import { useSplitBrowser, useFocusedBrowser } from "@/lib/browserSplit";
import { comboOf, emitShortcut, useShortcuts, withCombo } from "@/lib/shortcuts";
import { openThemePicker } from "@/lib/themePickerBus";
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
          aria-label={label}
          onClick={onClick}
          data-even-selected={active ? "" : undefined}
          className={active ? "text-primary" : undefined}
        >
          <Icon icon={icon} size={17} />
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

/** One panel of the workspace, shown or not. `id` is the command that flips it. */
export type BarPanel = { id: string; name: string; icon: IconKind; on: boolean };

export function TopBar({
  leftOpen,
  onToggleLeft,
  panels,
  browserActive,
  zoom,
  onSplitLR,
  onSplitTB,
  onSplitWorktree,
  onManageWorktrees,
  onZoomIn,
  onZoomOut,
  onZoomReset,
  repoCwd,
  regions,
  onMoveRegion,
  savedLayouts,
  onApplyLayout,
  onSaveLayout,
  onRenameLayout,
  onRemoveLayout,
  onSearch,
  themeMode,
  onThemeMode,
}: {
  leftOpen: boolean;
  onToggleLeft: () => void;
  panels: BarPanel[];
  browserActive: boolean;
  zoom: number;
  onSplitLR: () => void;
  onSplitTB: () => void;
  onSplitWorktree: () => void;
  onManageWorktrees: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onZoomReset: () => void;
  repoCwd?: string;
  regions: { key: string; name: string }[];
  onMoveRegion: (key: string, dir: -1 | 1) => void;
  savedLayouts: SavedLayout[];
  onApplyLayout: (id: string) => void;
  onSaveLayout: (name: string) => void;
  onRenameLayout: (id: string, name: string) => void;
  onRemoveLayout: (id: string) => void;
  onSearch: () => void;
  themeMode: ThemeMode;
  onThemeMode: (m: ThemeMode) => void;
}) {
  const [menu, setMenu] = useState<string | null>(null);
  const closing = (f: () => void) => () => {
    setMenu(null);
    f();
  };
  useShortcuts(); // the tooltips name the keys
  const [splitOn] = useSplitBrowser();
  const focusedBrowser = useFocusedBrowser();
  // One picker that follows the browser you're working in (the focused pane). When
  // split, clicking into a browser focuses it and the picker switches to its space.
  const browserScope = splitOn ? focusedBrowser : "a";
  const showSpaces = browserActive || splitOn;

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
    <div data-fx-surface="titlebar" className="relative z-40 flex h-11 shrink-0 items-center border-b border-border bg-sidebar pr-2">
      {/* logo + view switch, at a fixed inset (same in fullscreen and in the
          Assistant, see TitlebarLead) */}
      <TitlebarLead zoom={zoom} onDrag={onTitlebarDrag} tour />
      <span className="ml-1 inline-flex">
        <IconButton
          icon={Icons.panelLeft}
          label={withCombo(leftOpen ? "Hide the sidebar" : "Show the sidebar", "toggle-left")}
          active={leftOpen}
          onClick={onToggleLeft}
        />
      </span>
      {/* draggable title-bar area */}
      <div className="h-full min-w-3 flex-1" onMouseDown={onTitlebarDrag} />

      <div className="flex shrink-0 items-center gap-1">
        {/* browser Spaces picker, only while a browser is on screen, following the focused one */}
        {showSpaces && <BrowserSpacesPill scope={browserScope} />}
        {/* live GitHub CI + git status */}
        <GithubTopBarCi repoCwd={repoCwd} />

        <BarMenu id="panels" label="Panels" open={menu} onOpen={setMenu}>
          <BarHead>Show</BarHead>
          {panels.map((p) => (
            // Stays open: people switch several on or off at once.
            <BarItem key={p.id} icon={p.icon} label={p.name} checked={p.on} onClick={() => emitShortcut(p.id)} />
          ))}
        </BarMenu>

        <BarMenu id="layout" label="Layout" open={menu} onOpen={setMenu} width={264}>
          <BarHead>Split the terminal</BarHead>
          <BarItem icon={Icons.splitLR} label="Left and right" hint={comboOf("split-lr")} onClick={closing(onSplitLR)} />
          <BarItem icon={Icons.splitTB} label="Top and bottom" hint={comboOf("split-tb")} onClick={closing(onSplitTB)} />
          <BarItem icon={Icons.splitWorktree} label="In a new worktree" hint={comboOf("split-worktree")} onClick={closing(onSplitWorktree)} />
          <BarItem icon={Icons.folderOpen} label="Manage worktrees" hint={comboOf("manage-worktrees")} onClick={closing(onManageWorktrees)} />
          {regions.length > 1 && <BarHead>Column order</BarHead>}
          {regions.length > 1 && regions.map((r, i) => (
            <div key={r.key} className="flex h-7 items-center gap-1 rounded-md pl-2 pr-1 text-[12.5px] text-foreground">
              <span className="flex-1 truncate">{r.name}</span>
              <button
                disabled={i === 0}
                onClick={() => onMoveRegion(r.key, -1)}
                aria-label={`Move ${r.name} left`}
                title="Move left"
                className="rounded p-1 text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:bg-accent disabled:opacity-25"
              >
                <Icon icon={Icons.back} size={13} />
              </button>
              <button
                disabled={i === regions.length - 1}
                onClick={() => onMoveRegion(r.key, 1)}
                aria-label={`Move ${r.name} right`}
                title="Move right"
                className="rounded p-1 text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:bg-accent disabled:opacity-25"
              >
                <Icon icon={Icons.forward} size={13} />
              </button>
            </div>
          ))}
          <BarHead>Saved layouts</BarHead>
          <LayoutsList
            layouts={savedLayouts}
            onApply={onApplyLayout}
            onSaveCurrent={onSaveLayout}
            onRename={onRenameLayout}
            onRemove={onRemoveLayout}
            close={() => setMenu(null)}
          />
        </BarMenu>

        <BarMenu id="appearance" label="Appearance" open={menu} onOpen={setMenu}>
          <BarItem icon={Icons.palette} label="Themes" hint={comboOf("show-themes")} onClick={closing(openThemePicker)} />
          <div className="flex h-8 items-center justify-between gap-2 px-2 text-[12.5px] text-foreground">
            Mode
            <ModePicker mode={themeMode} onMode={onThemeMode} />
          </div>
          <div className="flex h-8 items-center justify-between gap-2 pl-2 text-[12.5px] text-foreground">
            Text size
            <TextSize zoom={zoom} onIn={onZoomIn} onOut={onZoomOut} onReset={onZoomReset} />
          </div>
        </BarMenu>

        {/* dock for minimized dialog pills: in the DOM chrome, above all native
            webviews that would otherwise hide a fixed-position pill */}
        <div id="even-minimized-dock" className="flex items-center gap-1" />
        <Separator orientation="vertical" className="mx-1 h-5" />
        <span data-even-ui="bar-search" className="inline-flex">
          <IconButton icon={Icons.search} label={withCombo("Search Even", "command-palette")} onClick={onSearch} />
        </span>
        <SettingsMenu
          mode={themeMode}
          onMode={onThemeMode}
          textSize={<TextSize zoom={zoom} onIn={onZoomIn} onOut={onZoomOut} onReset={onZoomReset} />}
        />
      </div>
    </div>
  );
}
