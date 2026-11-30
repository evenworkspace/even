import { useMemo } from "react";
import {
  CommandDialog,
  CommandInput,
  CommandList,
  CommandEmpty,
  CommandGroup,
  CommandItem,
  CommandShortcut,
} from "@/components/ui/command";
import { groupedShortcuts, comboLabel, emitShortcut } from "@/lib/shortcuts";

// A global command palette (Cmd/Ctrl+Shift+P). Lists every registered action
// grouped by section; selecting one runs it through the same shortcut bus the
// keyboard + native menu use, so there is a single source of truth. Fuzzy search
// (cmdk) matches on group + label. Actions that are contextual (e.g. browser tab
// commands while the browser is closed) are safe no-ops in their handlers, same
// as pressing the shortcut would be.
export function CommandPalette({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (v: boolean) => void;
}) {
  // Don't list the palette itself; grouping is a pure, unit-tested helper.
  const groups = useMemo(() => groupedShortcuts(["command-palette"]), []);

  const run = (id: string) => {
    onOpenChange(false);
    // Emit after the dialog closes so its focus trap has released and the action
    // (which may move focus, e.g. into a pane) lands cleanly.
    requestAnimationFrame(() => emitShortcut(id));
  };

  return (
    <CommandDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Command palette"
      description="Search for a command to run"
    >
      <CommandInput placeholder="Type a command or search…" autoFocus />
      <CommandList>
        <CommandEmpty>No matching commands.</CommandEmpty>
        {groups.map(([group, items]) => (
          <CommandGroup key={group} heading={group}>
            {items.map((s) => (
              <CommandItem key={s.id} value={`${s.group} ${s.label}`} onSelect={() => run(s.id)}>
                <span>{s.label}</span>
                <CommandShortcut>{comboLabel(s)}</CommandShortcut>
              </CommandItem>
            ))}
          </CommandGroup>
        ))}
      </CommandList>
    </CommandDialog>
  );
}
