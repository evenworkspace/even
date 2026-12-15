import { resolveHeld } from "@/lib/agentChatStore";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** What the user had waiting when they pressed Stop: nothing is sent until
 *  they say so. */
export function HeldMessages({ thread, held, className }: { thread: string; held?: { text: string }[]; className?: string }) {
  if (!held?.length) return null;
  const first = held[0].text.replace(/\s+/g, " ").trim();
  return (
    <div
      role="status"
      data-even-ui="chat-held"
      className={cn("flex items-center gap-2 rounded-md border border-border bg-muted/50 py-1 pl-2.5 pr-1 text-[12.5px]", className)}
    >
      <span className="min-w-0 flex-1 truncate text-muted-foreground" title={held.map((h) => h.text).join("\n\n")}>
        On hold: <span className="text-foreground">{first}</span>
        {held.length > 1 && ` and ${held.length - 1} more`}
      </span>
      <Button size="sm" variant="ghost" className="h-6 px-2 text-[12px]" onClick={() => resolveHeld(thread, false)}>
        Discard
      </Button>
      <Button size="sm" variant="secondary" className="h-6 px-2 text-[12px]" onClick={() => resolveHeld(thread, true)}>
        {held.length > 1 ? "Send all" : "Send"}
      </Button>
    </div>
  );
}
