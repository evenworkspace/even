import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AgentLogo } from "@/components/AgentLogo";
import { AgentOptions, CommandLine } from "@/components/AgentOptions";
import { SwitchDot } from "@/components/BarMenu";
import { OPEN_CODING_AGENTS } from "@/components/CodingAgentsDialog";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { detectAgents } from "@/lib/agentPackages";
import { agentLabel, type CodingAgent } from "@/lib/codingAgents";
import { useOverlayRef } from "@/lib/overlay";
import { bindingLabel, bindingOf, bindingProblem, comboOf, setBinding, usedBy, useShortcuts, type Binding } from "@/lib/shortcuts";
import { commandFor, describe, lastSetup, rememberSetup, removeStart, saveStart, startable, useStarts, type Setup, type Start } from "@/lib/starts";
import { useKeyRecorder } from "@/lib/useKeyRecorder";
import { cn } from "@/lib/utils";

// The + of a terminal: a plain terminal, the user's own starts, and every
// installed coding agent with its options. A click on a name starts it; the
// arrow opens what it starts with, which is remembered for the project.

/** Open the menu at the focused terminal. `task`: what the agent is to do. */
export const OPEN_START_MENU = "even:open-start-menu";
export const openStartMenu = (task?: string) => window.dispatchEvent(new CustomEvent(OPEN_START_MENU, { detail: { task } }));

// What was installed last time, so the menu is complete the moment it opens.
let installed: CodingAgent[] | null = null;
const look = () =>
  detectAgents()
    .then((l) => (installed = startable(new Set(l.filter((a) => a.present).map((a) => a.id)))))
    .catch(() => installed ?? []);

const MENU_W = 264;
const SIDE_W = 300;
const GAP = 6;

/** Keep a box on screen. */
function fit(left: number, top: number, w: number, h: number) {
  return {
    left: Math.max(8, Math.min(left, window.innerWidth - w - 8)),
    top: Math.max(8, Math.min(top, window.innerHeight - h - 8)),
  };
}

export function StartMenu({
  anchor,
  project,
  task: asked,
  onTerminal,
  onStart,
  onTask,
  onClose,
}: {
  anchor: DOMRect;
  project?: string;
  /** Something to do, from another part of Even: the agent picked gets it. */
  task?: string;
  onTerminal: () => void;
  onStart: (s: Setup) => void;
  onTask: (agent: string, task: string) => void;
  onClose: () => void;
}) {
  useShortcuts();
  const { saved } = useStarts();
  const starts = saved.filter((s) => !s.project || s.project === project);
  const [agents, setAgents] = useState(installed);
  const [side, setSide] = useState<{ setup: Setup; top: number } | null>(null);
  const [saving, setSaving] = useState<Omit<Start, "id"> | Start | null>(null);
  const [task, setTask] = useState(asked ?? "");
  const menu = useRef<HTMLDivElement | null>(null);
  const flyout = useRef<HTMLDivElement | null>(null);
  const menuCover = useOverlayRef();
  const sideCover = useOverlayRef();
  const setMenu = useCallback((el: HTMLDivElement | null) => ((menu.current = el), menuCover(el)), [menuCover]);
  const setFlyout = useCallback((el: HTMLDivElement | null) => ((flyout.current = el), sideCover(el)), [sideCover]);
  const [at, setAt] = useState(() => fit(anchor.left, anchor.bottom + 4, MENU_W, 320));
  const [sideAt, setSideAt] = useState({ left: 0, top: 0 });
  const giving = asked !== undefined;

  useEffect(() => void look().then(setAgents), []);
  useLayoutEffect(() => {
    if (menu.current) setAt(fit(anchor.left, anchor.bottom + 4, MENU_W, menu.current.offsetHeight));
  }, [anchor, agents, starts.length]);
  useLayoutEffect(() => {
    if (!side || !flyout.current) return;
    const right = at.left + MENU_W + GAP;
    // No room on the right: on the left, and with none there either, over the menu.
    const left = right + SIDE_W + 8 <= window.innerWidth ? right : at.left - SIDE_W - GAP;
    setSideAt(fit(left, side.top, SIDE_W, flyout.current.offsetHeight));
  }, [side, at]);

  useEffect(() => {
    if (saving) return;
    const away = (e: MouseEvent) => {
      const t = e.target as Node;
      // The + itself closes it with its own click.
      const plus = (t as HTMLElement).closest?.('[data-even-ui="new-terminal"]');
      if (!plus && !menu.current?.contains(t) && !flyout.current?.contains(t)) onClose();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      if (side) setSide(null);
      else onClose();
    };
    document.addEventListener("mousedown", away, true);
    document.addEventListener("keydown", key, true);
    return () => {
      document.removeEventListener("mousedown", away, true);
      document.removeEventListener("keydown", key, true);
    };
  }, [saving, side, onClose]);

  // The first choice has the focus, so arrows and Enter work at once.
  useEffect(() => menu.current?.querySelector<HTMLElement>(giving ? "textarea" : "button")?.focus(), [giving]);
  const onKey = (e: React.KeyboardEvent) => {
    const el = document.activeElement as HTMLElement | null;
    if (e.key === "ArrowRight" && el?.dataset.agent) {
      e.preventDefault();
      openSide(el.dataset.agent, el);
      return;
    }
    if (e.key === "ArrowLeft" && side && flyout.current?.contains(el)) {
      if (el?.tagName === "INPUT" || el?.tagName === "SELECT") return;
      setSide(null);
      menu.current?.querySelector<HTMLElement>(`[data-agent="${side.setup.agent}"]`)?.focus();
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    if (el?.tagName === "TEXTAREA" || el?.tagName === "SELECT") return;
    e.preventDefault();
    const box = flyout.current?.contains(el) ? flyout.current : menu.current;
    const items = [...(box?.querySelectorAll<HTMLElement>("button:not([tabindex='-1']), input, select") ?? [])];
    const i = items.indexOf(el as HTMLElement);
    items[(i + (e.key === "ArrowDown" ? 1 : i < 0 ? 0 : -1) + items.length) % items.length]?.focus();
  };

  const openSide = (agent: string, el: HTMLElement) =>
    setSide({ setup: lastSetup(agent, project), top: (el.closest("[data-row]") ?? el).getBoundingClientRect().top - 4 });
  const start = (s: Setup) => {
    onClose();
    if (giving) onTask(s.agent, task.trim());
    else {
      rememberSetup(s, project);
      onStart(s);
    }
  };

  const rows = "flex w-full items-center gap-2 rounded-md px-2 text-left text-[12.5px] text-foreground outline-none hover:bg-accent focus-visible:bg-accent";
  return createPortal(
    <div onKeyDown={onKey}>
      <div
        ref={setMenu}
        role="menu"
        aria-label="New terminal"
        data-even-ui="start-menu"
        style={{ left: at.left, top: at.top, width: MENU_W, zIndex: 60 }}
        className="fixed max-h-[calc(100vh-16px)] overflow-y-auto rounded-lg border border-border bg-popover p-1 shadow-xl"
      >
        {giving ? (
          <div className="p-1">
            <div className="px-1 pb-1 text-[11px] text-muted-foreground">What should the agent do?</div>
            <textarea
              value={task}
              onChange={(e) => setTask(e.target.value)}
              rows={5}
              data-even-ui="start-task"
              aria-label="What should the agent do?"
              className="w-full resize-none rounded-md border border-border bg-background px-2 py-1.5 text-[12px] text-foreground outline-none"
            />
          </div>
        ) : (
          <>
            <button role="menuitem" data-even-ui="start-terminal" onClick={() => (onClose(), onTerminal())} className={cn(rows, "h-8")}>
              <Icon icon={Icons.terminal} size={14} className="shrink-0 text-muted-foreground" />
              <span className="flex-1">Terminal</span>
              <span className="text-[11px] text-muted-foreground">{comboOf("pane-new-tab")}</span>
            </button>
            {starts.length > 0 && (
              <>
                <Rule />
                <Head>Your starts</Head>
                {starts.map((s) => (
                  <div key={s.id} data-row className="flex items-center rounded-md hover:bg-accent">
                    <button role="menuitem" data-even-ui={`start-${s.id}`} onClick={() => start(s)} title={commandFor(s)} className={cn(rows, "min-w-0 flex-1 gap-2.5 py-[5px]")}>
                      <AgentLogo id={s.agent} size={14} className="shrink-0" />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate">{s.name}</span>
                        <span className="block truncate text-[10.5px] text-muted-foreground">{describe(s)}</span>
                      </span>
                      <span className="shrink-0 text-[11px] text-muted-foreground">{comboOf(`start:${s.id}`)}</span>
                    </button>
                    <button
                      tabIndex={-1}
                      aria-label={`Edit ${s.name}`}
                      data-even-ui={`start-edit-${s.id}`}
                      onClick={() => (setSide(null), setSaving(s))}
                      className="flex h-8 w-8 shrink-0 items-center justify-center text-muted-foreground hover:text-foreground"
                    >
                      <Icon icon={Icons.chevronRight} size={11} />
                    </button>
                  </div>
                ))}
              </>
            )}
          </>
        )}
        <Rule />
        <Head>{giving ? "Give it to" : "Agents"}</Head>
        {agents?.map((a) => (
          <div key={a.id} data-row className={cn("flex items-center rounded-md hover:bg-accent", side?.setup.agent === a.id && "bg-accent")}>
            <button
              role="menuitem"
              data-agent={giving ? undefined : a.id}
              data-even-ui={`start-agent-${a.id}`}
              disabled={giving && !task.trim()}
              onClick={() => start(lastSetup(a.id, project))}
              title={giving ? undefined : commandFor(lastSetup(a.id, project))}
              className={cn(rows, "h-8 min-w-0 flex-1 disabled:opacity-40")}
            >
              <AgentLogo id={a.id} size={14} className="shrink-0" />
              <span className="truncate">{a.label}</span>
            </button>
            {!giving && (
              <button
                tabIndex={-1}
                aria-label={`Options for ${a.label}`}
                aria-expanded={side?.setup.agent === a.id}
                data-even-ui={`start-options-${a.id}`}
                onClick={(e) => (side?.setup.agent === a.id ? setSide(null) : openSide(a.id, e.currentTarget))}
                className="flex h-8 w-8 shrink-0 items-center justify-center text-muted-foreground hover:text-foreground"
              >
                <Icon icon={Icons.chevronRight} size={11} />
              </button>
            )}
          </div>
        ))}
        {agents?.length === 0 && <p className="px-2 pb-1 text-[12px] text-muted-foreground">None installed yet.</p>}
        <Rule />
        <button
          role="menuitem"
          data-even-ui="start-install"
          onClick={() => (onClose(), window.dispatchEvent(new Event(OPEN_CODING_AGENTS)))}
          className={cn(rows, "h-7 text-muted-foreground")}
        >
          <Icon icon={Icons.fontPlus} size={13} className="shrink-0" />
          {agents?.length ? "Install another" : "Install one"}
        </button>
      </div>

      {side && (
        <div
          ref={setFlyout}
          role="group"
          aria-label={`Options for ${agentLabel(side.setup.agent)}`}
          data-even-ui="start-options"
          data-even-layer
          style={{ left: sideAt.left, top: sideAt.top, width: SIDE_W, zIndex: 61 }}
          className="fixed max-h-[calc(100vh-16px)] overflow-y-auto rounded-lg border border-border bg-popover p-1 shadow-xl"
        >
          <AgentOptions
            setup={side.setup}
            onChange={(setup) => {
              rememberSetup(setup, project);
              setSide({ ...side, setup });
            }}
          />
          <CommandLine>{commandFor(side.setup)}</CommandLine>
          <div className="flex items-center gap-1.5 p-1 pt-2">
            <button
              data-even-ui="start-save"
              onClick={() => setSaving({ ...side.setup, name: "", project: undefined })}
              className="rounded px-1 text-[12px] text-muted-foreground hover:text-foreground"
            >
              Save as a start
            </button>
            <span className="flex-1" />
            <Button size="sm" data-even-ui="start-now" onClick={() => start(side.setup)}>
              Start
            </Button>
          </div>
        </div>
      )}
      {saving && <SaveStart start={saving} project={project} onClose={() => setSaving(null)} />}
    </div>,
    document.body,
  );
}

const Rule = () => <div className="mx-1 my-1 h-px bg-border" />;
const Head = ({ children }: { children: string }) => <div className="px-2 pb-0.5 pt-1.5 text-[11px] text-muted-foreground">{children}</div>;

/** A name, a key if they want one, and whether other projects get it too. */
function SaveStart({ start, project, onClose }: { start: Omit<Start, "id"> | Start; project?: string; onClose: () => void }) {
  const id = "id" in start ? start.id : undefined;
  const cover = useOverlayRef();
  const [setup, setSetup] = useState<Setup>({ agent: start.agent, values: start.values, extra: start.extra });
  const [name, setName] = useState(start.name);
  const [everywhere, setEverywhere] = useState(!start.project);
  const [key, setKey] = useState<Binding | null>(() => (id ? bindingOf(`start:${id}`) : null));
  const [recording, setRecording] = useState(false);
  const [note, setNote] = useState("");
  const suggested = `${agentLabel(setup.agent)}: ${describe(setup).toLowerCase()}`.slice(0, 60);

  useKeyRecorder(recording, (b, how) => {
    if (how === "clear") setKey(null);
    if (how !== "key" || !b) return (setNote(""), setRecording(false));
    const problem = bindingProblem(b);
    if (problem) return setNote(problem);
    const other = usedBy(b, `start:${id ?? ""}`);
    setNote(other ? `"${other.label}" uses it now. Saving gives it to this start.` : "");
    setKey(b);
    setRecording(false);
  });
  useEffect(() => {
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || recording) return;
      e.stopPropagation();
      onClose();
    };
    document.addEventListener("keydown", esc, true);
    return () => document.removeEventListener("keydown", esc, true);
  }, [recording, onClose]);

  const save = () => {
    const s = saveStart({ ...setup, id, name: name.trim() || suggested, project: everywhere ? undefined : (start.project ?? project) });
    setBinding({ id: `start:${s.id}`, label: s.name }, key);
    onClose();
  };
  return (
    <div className="fixed inset-0 z-[70] flex items-center justify-center bg-black/50" onMouseDown={onClose}>
      <form
        ref={cover}
        role="dialog"
        aria-modal="true"
        aria-label="Save as a start"
        data-even-ui="save-start"
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.stopPropagation()}
        onSubmit={(e) => (e.preventDefault(), save())}
        className="w-[360px] rounded-xl border border-border bg-popover p-4 shadow-2xl"
      >
        <div className="text-[14px] font-semibold text-foreground">{id ? "Edit start" : "Save as a start"}</div>
        <label className="mt-3 block text-[11.5px] text-muted-foreground">
          Name
          <Input autoFocus value={name} onChange={(e) => setName(e.target.value)} placeholder={suggested} maxLength={60} className="mt-1" />
        </label>
        {id && (
          <div className="mt-3 rounded-md border border-border p-1">
            <AgentOptions setup={setup} onChange={setSetup} />
          </div>
        )}
        <div className="mt-3 flex items-center text-[12.5px] text-foreground">
          <span className="flex-1">Key</span>
          <button
            type="button"
            data-even-ui="start-key"
            onClick={() => (setNote(""), setRecording(!recording))}
            className="rounded-md border border-border px-2 py-0.5 text-[12px] hover:bg-accent"
          >
            {recording ? "Press a key" : key ? bindingLabel(key) : "None"}
          </button>
        </div>
        {note && <p className="mt-1 text-right text-[11px] text-muted-foreground">{note}</p>}
        <button type="button" role="switch" aria-checked={everywhere} onClick={() => setEverywhere(!everywhere)} className="mt-3 flex w-full items-center text-[12.5px] text-foreground">
          <span className="flex-1 text-left">In every project</span>
          <SwitchDot on={everywhere} />
        </button>
        <div className="mt-4 flex items-center gap-2">
          {id && (
            <button
              type="button"
              data-even-ui="start-remove"
              onClick={() => (setBinding({ id: `start:${id}`, label: start.name }, null), removeStart(id), onClose())}
              className="text-[12px] text-muted-foreground hover:text-destructive"
            >
              Remove
            </button>
          )}
          <span className="flex-1" />
          <Button type="button" variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button type="submit" size="sm">
            Save
          </Button>
        </div>
      </form>
    </div>
  );
}
