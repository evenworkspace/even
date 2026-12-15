import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AgentOptions, CommandLine } from "@/components/AgentOptions";
import { HelperPermsDialog } from "@/components/HelperPermsDialog";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import type { AgentRunDto } from "@/lib/agentRuns";
import { agentLabel } from "@/lib/codingAgents";
import { useOverlayRef } from "@/lib/overlay";
import { paneChat, type PaneAgent } from "@/lib/paneAgents";
import { commandFor, optionsOf, readArgs, readCommand, type Chat, type Setup } from "@/lib/starts";

// The row above a terminal an agent runs in: how it runs, and a way to change
// it. The options are read from its own command line, so it is right for an
// agent the user typed in by hand too.

const PILL = "flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground aria-expanded:bg-accent aria-expanded:text-foreground";

export type Restart = { setup: Setup; command: string; cwd: string };

export function AgentBar({
  id,
  agent,
  helper,
  onRestart,
  onReview,
}: {
  id: string;
  agent: PaneAgent;
  /** Set when Even started it as a helper: it has permissions, not options. */
  helper?: AgentRunDto;
  onRestart: (r: Restart) => void;
  onReview: (folder: string) => void;
}) {
  const [open, setOpen] = useState<DOMRect | null>(null);
  const [perms, setPerms] = useState(false);
  const close = useCallback(() => setOpen(null), []);
  const toggle = (e: React.MouseEvent) => {
    const r = e.currentTarget.getBoundingClientRect();
    setOpen((o) => (o ? null : r));
  };
  const values = readArgs(agent.agent, agent.args);
  const options = optionsOf(agent.agent);
  const asks = !options.some((o) => o.risk && values[o.id]);
  const pills = helper
    ? []
    : [
        ...(options.length ? [asks ? "Asks first" : "Doesn't ask"] : []),
        ...options
          .filter((o) => !o.risk && values[o.id] !== undefined)
          .map((o) => (o.pick ? `${o.label} ${values[o.id]}` : o.models ? String(values[o.id]) : (o.on ?? o.label))),
      ];
  if (!helper && !pills.length) return null;
  return (
    <div data-even-ui="agent-bar" onMouseDown={(e) => e.stopPropagation()} className="flex h-7 shrink-0 items-center gap-1 overflow-x-auto border-b border-border px-2" style={{ scrollbarWidth: "none" }}>
      {helper && (
        <button data-even-ui="helper-perms" data-even-private="helper" onClick={() => setPerms(true)} title="What this agent may touch" className={PILL}>
          <span className="max-w-[280px] truncate">{helper.perms_summary || "Permissions"}</span>
          <Icon icon={Icons.chevronDown} size={10} />
        </button>
      )}
      {helper?.worktree && (
        <button onClick={() => onReview(helper.worktree!)} title={`It works in its own copy of the project (${helper.branch ?? "worktree"})`} className={PILL}>
          See its changes
        </button>
      )}
      {pills.map((t, i) => (
        <button key={t} data-even-ui={i ? undefined : "agent-bar-options"} aria-expanded={!!open} onClick={toggle} className={PILL}>
          {t}
          <Icon icon={Icons.chevronDown} size={10} />
        </button>
      ))}
      {open && <Change id={id} agent={agent} anchor={open} onClose={close} onRestart={onRestart} />}
      {perms && helper && <HelperPermsDialog run={helper} onClose={() => setPerms(false)} />}
    </div>
  );
}

/** What happens to the chat, said before it happens. */
export function chatNote(name: string, chat: Chat | null | undefined): string {
  if (chat === undefined) return `Restarts ${name}.`;
  switch (chat?.how) {
    case "session":
      return `Restarts ${name} and keeps this chat.`;
    case "latest":
      return `Restarts ${name} in the newest chat of this folder.`;
    case "pick":
      return `Restarts ${name}. It asks which chat to open, since another one runs in this folder.`;
    default:
      return `Restarts ${name} with a new chat.`;
  }
}

function Change({ id, agent, anchor, onClose, onRestart }: { id: string; agent: PaneAgent; anchor: DOMRect; onClose: () => void; onRestart: (r: Restart) => void }) {
  const [{ left, ...was }] = useState(() => readCommand(agent.agent, agent.args));
  const [setup, setSetup] = useState<Setup>(was);
  const [chat, setChat] = useState<(Chat & { cwd: string }) | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLDivElement | null>(null);
  const cover = useOverlayRef();
  const [at, setAt] = useState({ left: anchor.left, top: anchor.bottom + 4 });
  useEffect(() => {
    let on = true;
    void paneChat(id).then((c) => on && setChat(c));
    return () => void (on = false);
  }, [id]);
  useLayoutEffect(() => {
    const h = box.current?.offsetHeight ?? 0;
    setAt({
      left: Math.max(8, Math.min(anchor.left, window.innerWidth - 288)),
      top: Math.max(8, Math.min(anchor.bottom + 4, window.innerHeight - h - 8)),
    });
  }, [anchor, setup, chat]);
  useEffect(() => {
    const away = (e: MouseEvent) => {
      const t = e.target as HTMLElement;
      if (!box.current?.contains(t) && !t.closest?.('[data-even-ui="agent-bar"]')) onClose();
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && (e.stopPropagation(), onClose());
    document.addEventListener("mousedown", away, true);
    document.addEventListener("keydown", esc, true);
    return () => {
      document.removeEventListener("mousedown", away, true);
      document.removeEventListener("keydown", esc, true);
    };
  }, [onClose]);

  const name = agentLabel(agent.agent);
  const changed = JSON.stringify(setup) !== JSON.stringify(was);
  const restart = async () => {
    setBusy(true);
    // Asked again now: the chat may have begun since this opened.
    const now = (await paneChat(id)) ?? { how: "new" as const, cwd: agent.cwd };
    onClose();
    onRestart({ setup, command: commandFor(setup, now), cwd: now.cwd || agent.cwd });
  };
  const setBox = useCallback((el: HTMLDivElement | null) => ((box.current = el), cover(el)), [cover]);
  return createPortal(
    <div
      ref={setBox}
      data-even-ui="agent-bar-menu"
      data-even-layer
      style={{ ...at, width: 280, zIndex: 60 }}
      className="fixed max-h-[calc(100vh-16px)] overflow-y-auto rounded-lg border border-border bg-popover p-1 shadow-xl"
    >
      <AgentOptions setup={setup} running onChange={setSetup} />
      {changed && <CommandLine>{commandFor(setup, chat ?? undefined)}</CommandLine>}
      {changed && left.length > 0 && <p className="px-2 pt-1 text-[11px] text-muted-foreground">Leaves out {left.join(", ")}. Add it again under Other flags.</p>}
      <div className="mx-1 my-1 h-px bg-border" />
      <div className="flex items-center gap-2 p-1">
        <p className="min-w-0 flex-1 px-1 text-[11px] leading-snug text-muted-foreground">{changed ? chatNote(name, chat) : "A change takes effect when it restarts."}</p>
        <Button size="sm" data-even-ui="agent-restart" disabled={!changed || busy || chat === undefined} onClick={() => void restart()}>
          Restart
        </Button>
      </div>
    </div>,
    document.body,
  );
}
