import { useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipTrigger, TooltipContent } from "@/components/ui/tooltip";
import { useOverlay } from "@/lib/overlay";

// Top-bar dropdown on the worktree button: split the focused pane into a fresh
// worktree, or open the manager to go back to / delete an existing one.
export function WorktreeMenu({
  onSplit,
  onManage,
}: {
  onSplit: () => void;
  onManage: () => void;
}) {
  const [open, setOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  useOverlay(open, menuRef);

  const item =
    "flex w-full items-center gap-2 rounded px-2 py-1.5 text-[12px] text-foreground/90 hover:bg-accent";

  return (
    <div className="relative">
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            variant="ghost"
            size="icon-sm"
            onClick={() => setOpen((v) => !v)}
            className={open ? "text-primary" : undefined}
          >
            <Icon icon={Icons.splitWorktree} size={17} />
          </Button>
        </TooltipTrigger>
        <TooltipContent>Worktrees</TooltipContent>
      </Tooltip>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 w-56 rounded border border-border bg-popover p-1 shadow-xl"
          >
            <button
              onClick={() => {
                onSplit();
                setOpen(false);
              }}
              className={item}
            >
              <Icon icon={Icons.splitWorktree} size={13} className="text-muted-foreground" />
              Split into new worktree
            </button>
            <button
              onClick={() => {
                onManage();
                setOpen(false);
              }}
              className={item}
            >
              <Icon icon={Icons.folderOpen} size={13} className="text-muted-foreground" />
              Manage worktrees…
            </button>
          </div>
        </>
      )}
    </div>
  );
}
