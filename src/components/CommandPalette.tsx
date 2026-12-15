import { useMemo, useState } from "react";
import {
  CommandDialog,
  CommandInput,
  CommandList,
  CommandEmpty,
  CommandGroup,
  CommandItem,
  CommandShortcut,
} from "@/components/ui/command";
import { useOwnCommands } from "@/lib/commands";
import { comboLabel, emitShortcut, groupedShortcuts, searchCommands, SHORTCUTS, USER_ONLY, useShortcuts } from "@/lib/shortcuts";

// A global command palette (Cmd/Ctrl+Shift+P). Lists every registered action
// grouped by section; selecting one runs it through the same shortcut bus the
// keyboard + native menu use, so there is a single source of truth. A search
// matches whole pieces of group + label, in any order. Actions that are contextual (e.g. browser tab
// commands while the browser is closed) are safe no-ops in their handlers, same
// as pressing the shortcut would be. The user's own things (models, apps,
// Spaces, themes: hundreds) join once something is typed.
/** Every word typed is in there; a label that starts with the first one wins.
 *  (Letters scattered over a label matched "sonnet" to "Open the stage".) */
const score = (value: string, search: string) => {
  const text = value.toLowerCase();
  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.every((w) => text.includes(w))) return 0;
  return text.includes(`\t${words[0] ?? ""}`) ? 1 : 0.5;
};

/** Words people type for something that is named differently here. */
const ALSO: Record<string, string> = {
  "show-vault": "cards passwords logins codes payment",
  "show-themes": "appearance colours colors look",
  "show-audit": "audit ledger history",
  "show-phone": "pager mobile",
  "show-account": "billing plan sign in",
  "show-coding-agents": "claude codex opencode update",
  "theme-mode": "appearance night",
  "zoom-in": "text size bigger font",
  "zoom-out": "text size smaller font",
  "open-agent": "packages",
};

export function CommandPalette({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (v: boolean) => void;
}) {
  useShortcuts();
  const [query, setQuery] = useState("");
  const own = useOwnCommands(open);
  // Don't list the palette itself; grouping is a pure, unit-tested helper.
  const groups = useMemo(() => {
    const more = query.trim().length > 1 ? searchCommands(own, query, 40) : [];
    return groupedShortcuts(["command-palette"], [...SHORTCUTS, ...more]);
  }, [own, query]);

  const change = (v: boolean) => {
    if (!v) setQuery("");
    onOpenChange(v);
  };
  const run = (id: string) => {
    change(false);
    // Emit after the dialog closes so its focus trap has released and the action
    // (which may move focus, e.g. into a pane) lands cleanly.
    requestAnimationFrame(() => emitShortcut(id));
  };

  return (
    <CommandDialog
      open={open}
      onOpenChange={change}
      filter={score}
      title="Command palette"
      description="Search for a command to run"
    >
      <CommandInput placeholder="Search commands, settings, apps and themes" autoFocus value={query} onValueChange={setQuery} />
      <CommandList>
        <CommandEmpty>No matching commands.</CommandEmpty>
        {groups.map(([group, items]) => (
          <CommandGroup key={group} heading={group}>
            {items.map((s) => (
              <CommandItem
                key={s.id}
                value={`${s.group}\t${s.label}\n${ALSO[s.id] ?? ""}`}
                data-even-private={USER_ONLY[s.id]}
                onSelect={() => run(s.id)}
              >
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
