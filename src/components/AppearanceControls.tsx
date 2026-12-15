import { Icon, Icons } from "@/components/icons";
import { withCombo } from "@/lib/shortcuts";
import type { ThemeMode } from "@/lib/theme";
import { cn } from "@/lib/utils";

// Light / dark and text size: in the Appearance menu and in Settings.

const MODES: { mode: ThemeMode; label: string }[] = [
  { mode: "light", label: "Light" },
  { mode: "dark", label: "Dark" },
  { mode: "system", label: "Auto" },
];

export function ModePicker({ mode, onMode }: { mode: ThemeMode; onMode: (m: ThemeMode) => void }) {
  return (
    <span role="radiogroup" aria-label="Light or dark" className="flex shrink-0 overflow-hidden rounded-md border border-border">
      {MODES.map((m) => (
        <button
          key={m.mode}
          role="radio"
          aria-checked={mode === m.mode}
          title={m.mode === "system" ? "Follow this computer" : undefined}
          onClick={() => onMode(m.mode)}
          className={cn(
            "px-2 py-0.5 text-[11.5px] outline-none transition-colors focus-visible:bg-accent",
            mode === m.mode ? "bg-accent text-foreground" : "text-muted-foreground hover:text-foreground",
          )}
        >
          {m.label}
        </button>
      ))}
    </span>
  );
}

export function TextSize({ zoom, onIn, onOut, onReset }: { zoom: number; onIn: () => void; onOut: () => void; onReset: () => void }) {
  const b = "rounded p-1 text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:bg-accent";
  return (
    <span className="flex shrink-0 items-center">
      <button className={b} aria-label="Smaller" title={withCombo("Smaller", "zoom-out")} onClick={onOut}>
        <Icon icon={Icons.fontMinus} size={13} />
      </button>
      <button className={cn(b, "w-11 text-center text-[11.5px] tabular-nums")} title={withCombo("Back to 100%", "zoom-reset")} onClick={onReset}>
        {Math.round(zoom * 100)}%
      </button>
      <button className={b} aria-label="Bigger" title={withCombo("Bigger", "zoom-in")} onClick={onIn}>
        <Icon icon={Icons.fontPlus} size={13} />
      </button>
    </span>
  );
}
