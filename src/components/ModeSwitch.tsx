import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { EA_ID, setMode, useViewMode, type ViewMode } from "@/lib/ea";
import { agentBgTaskCount, agentUnread, threadsStreaming, useChatMeta } from "@/lib/agentChatStore";
import { isRoutineThread } from "@/lib/eaRoutineRuns";
import { useDetached } from "@/lib/assistantWindow";
import { useBypass } from "@/lib/bypass";
import { BypassBolt } from "@/components/BypassToggle";

// The two doors into Even: your Assistant (full-screen chat) and the Workspace
// (panes, browser, agents). Cmd/Ctrl+Shift+J switches too.
export function ModeSwitch({ className }: { className?: string }) {
  const mode = useViewMode();
  const bypass = useBypass().enabled;
  // From the Workspace, the Assistant door shows when the assistant has a
  // background task or routine run working (pulsing) or news since you
  // looked (steady).
  useChatMeta();
  const eaBg = agentBgTaskCount(EA_ID) > 0 || threadsStreaming(isRoutineThread);
  const eaNew = agentUnread(EA_ID);
  const detached = useDetached();
  return <ModeSwitchView detached={detached} className={className} mode={mode} bypass={bypass} eaBg={eaBg} eaNew={eaNew} onSelect={setMode} />;
}

/** The switch itself, store-free so the DEV theme-shell harness renders the
 *  exact same markup in every state. */
export function ModeSwitchView({
  className,
  mode,
  bypass,
  eaBg,
  eaNew,
  detached,
  onSelect,
}: {
  className?: string;
  mode: ViewMode;
  bypass: boolean;
  eaBg: boolean;
  eaNew: boolean;
  /** The assistant is in its own window: its door brings that forward. */
  detached?: boolean;
  onSelect: (m: ViewMode) => void;
}) {
  const mod = navigator.platform.toLowerCase().includes("mac") ? "⇧⌘" : "Ctrl+Shift+";
  const item = (m: ViewMode, label: string) => (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-pressed={mode === m}
          onClick={() => onSelect(m)}
          className={cn(
            "relative flex h-6 items-center justify-center whitespace-nowrap px-2.5 text-[12px] font-medium text-muted-foreground transition-colors hover:text-foreground",
            mode === m && "bg-background text-foreground shadow-sm",
          )}
        >
          {label}
          {m === "assistant" && mode !== "assistant" && (eaBg || eaNew) && (
            <span
              className={cn("absolute right-1 top-1 size-1.5 rounded-full bg-primary", eaBg && "animate-pulse")}
            />
          )}
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">
        {label}
        {m === "assistant" && detached && " · in its own window"}
        {m === "assistant" && mode !== "assistant" && (eaBg ? " · background task running" : eaNew ? " · new since you looked" : "")}
        <span className="ml-1 text-muted-foreground">{mod}J</span>
      </TooltipContent>
    </Tooltip>
  );
  // Radius, inset and gap come from the shared [data-slot="segmented"] rules
  // in index.css, so the ends stay concentric with two items or three.
  return (
    <div data-tour="mode-switch" data-slot="segmented" className={cn("flex items-center bg-muted", className)}>
      {item("assistant", "Assistant")}
      {item("workspace", "Workspace")}
      {/* Bypass is a dangerous mode: keep it visible from the Workspace too
          (the Assistant title bar carries the toggle itself). */}
      {bypass && mode === "workspace" && (
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              aria-label="Bypass mode is on"
              onClick={() => onSelect("assistant")}
              className="flex h-6 w-7 items-center justify-center"
            >
              <BypassBolt on size={13} />
            </button>
          </TooltipTrigger>
          <TooltipContent side="bottom">
            Bypass mode is on: agents act without asking. Turn it off in the Assistant title bar.
          </TooltipContent>
        </Tooltip>
      )}
    </div>
  );
}
