import { Icon, Icons } from "@/components/icons";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { setMode, useViewMode, type ViewMode } from "@/lib/ea";

// The two doors into Even: your Assistant (full-screen chat) and the Workspace
// (panes, browser, agents). Cmd/Ctrl+Shift+J switches too.
export function ModeSwitch({ className }: { className?: string }) {
  const mode = useViewMode();
  const mod = navigator.platform.toLowerCase().includes("mac") ? "⇧⌘" : "Ctrl+Shift+";
  const item = (m: ViewMode, icon: unknown, label: string) => (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-label={label}
          aria-pressed={mode === m}
          onClick={() => setMode(m)}
          className={cn(
            "flex h-6 w-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:text-foreground",
            mode === m && "bg-background text-foreground shadow-sm",
          )}
        >
          <Icon icon={icon} size={14} />
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">
        {label} <span className="ml-1 text-muted-foreground">{mod}J</span>
      </TooltipContent>
    </Tooltip>
  );
  return (
    <div data-tour="mode-switch" className={cn("flex items-center gap-0.5 rounded-lg bg-muted p-0.5", className)}>
      {item("assistant", Icons.assistant, "Assistant")}
      {item("workspace", Icons.workspace, "Workspace")}
    </div>
  );
}
