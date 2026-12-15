import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { SwitchDot } from "@/components/BarMenu";
import { agentModels, type ModelInfo } from "@/lib/agentPackages";
import { EA_ID } from "@/lib/ea";
import { optionsOf, withOption, type AgentOption, type Setup } from "@/lib/starts";

// An agent's options as switches and lists, with the flag each one is. The +
// menu and the bar of a running terminal show the same ones.

/** The models of every agent, asked for once: the agents list them themselves. */
let models: Promise<Record<string, ModelInfo[]>> | null = null;
const loadModels = () =>
  (models ??= agentModels(EA_ID)
    .then((l) => Object.fromEntries(l.map((a) => [a.agent, a.models.filter((m) => m.id)])))
    .catch(() => ((models = null), {})));

export function AgentOptions({ setup, running, onChange }: { setup: Setup; running?: boolean; onChange: (s: Setup) => void }) {
  const [known, setKnown] = useState<Record<string, ModelInfo[]>>({});
  useEffect(() => {
    let on = true;
    void loadModels().then((m) => on && setKnown(m));
    return () => void (on = false);
  }, []);
  const set = (id: string, v: string | boolean) => onChange({ ...setup, values: withOption(setup.agent, setup.values, id, v) });
  return (
    <>
      {optionsOf(setup.agent)
        .filter((o) => !running || !o.start)
        .map((o) =>
          o.pick || o.models ? (
            <Pick key={o.id} o={o} value={String(setup.values[o.id] ?? "")} models={known[setup.agent]} onPick={(v) => set(o.id, v)} />
          ) : (
            <button
              key={o.id}
              role="switch"
              aria-checked={setup.values[o.id] === true}
              aria-label={o.label}
              data-even-ui={`agent-option-${o.id}`}
              onClick={() => set(o.id, setup.values[o.id] !== true)}
              className="flex w-full items-center gap-2.5 rounded-md px-2 py-[5px] text-left outline-none hover:bg-accent focus-visible:bg-accent"
            >
              <span className="min-w-0 flex-1">
                <span className="block text-[12.5px] text-foreground">{o.label}</span>
                <span className="block truncate font-mono text-[10px] text-muted-foreground">{o.args.join(" ")}</span>
              </span>
              <SwitchDot on={setup.values[o.id] === true} />
            </button>
          ),
        )}
      <label className="flex items-center gap-2 px-2 py-[5px] text-[12.5px] text-foreground">
        <span className="shrink-0">Other flags</span>
        <input
          value={setup.extra}
          data-even-ui="agent-option-extra"
          onChange={(e) => onChange({ ...setup, extra: e.target.value.replace(/[\r\n]+/g, " ") })}
          placeholder="None"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          className="min-w-0 flex-1 bg-transparent text-right font-mono text-[11px] text-foreground outline-none placeholder:font-sans placeholder:text-[12.5px] placeholder:text-muted-foreground"
        />
      </label>
    </>
  );
}

const cap = (v: string) => v[0].toUpperCase() + v.slice(1);

function Pick({ o, value, models, onPick }: { o: AgentOption; value: string; models?: ModelInfo[]; onPick: (v: string) => void }) {
  const list = o.pick ? o.pick.map((id) => ({ id, label: cap(id) })) : (models ?? []);
  // A model set by hand, or one the list no longer has, still shows.
  const all = value && !list.some((m) => m.id === value) ? [{ id: value, label: value }, ...list] : list;
  if (!o.pick && !all.length) return null;
  return (
    <label className="relative flex items-center gap-2 rounded-md px-2 py-[5px] text-[12.5px] text-foreground hover:bg-accent">
      <span className="flex-1">{o.label}</span>
      <select
        value={value}
        aria-label={o.label}
        data-even-ui={`agent-option-${o.id}`}
        onChange={(e) => onPick(e.target.value)}
        className="max-w-[170px] cursor-pointer appearance-none truncate bg-transparent pr-4 text-right text-[12.5px] text-muted-foreground outline-none"
      >
        <option value="">Default</option>
        {all.map((m) => (
          <option key={m.id} value={m.id}>
            {m.label}
          </option>
        ))}
      </select>
      <Icon icon={Icons.chevronDown} size={11} className="pointer-events-none absolute right-2 text-muted-foreground" />
    </label>
  );
}

export const CommandLine = ({ children }: { children: string }) => (
  <div data-even-ui="agent-command" className="mx-1 mt-1 break-words rounded-md border border-border bg-background px-2 py-1.5 font-mono text-[10.5px] leading-relaxed text-muted-foreground">
    {children}
  </div>
);
