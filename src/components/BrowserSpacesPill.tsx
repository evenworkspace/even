import { WorkspaceSwitcher } from "@/components/WorkspaceSwitcher";
import { useWorkspaces, DEFAULT_WS_ID } from "@/lib/workspaces";
import { TOR_PURPLE } from "@/lib/tor";

// The browser "Spaces" picker, hosted in the top bar (one per visible browser
// pane). Switching / creating / removing a space updates the shared store; the
// matching BrowserPane reacts and activates or opens a tab in that space. Living
// in the top bar means a space dropdown can never render underneath a pane tab.
export function BrowserSpacesPill({ scope }: { scope: string }) {
  const ws = useWorkspaces(scope);
  return (
    <WorkspaceSwitcher
      workspaces={ws.workspaces}
      activeId={ws.activeId}
      onSwitch={ws.setActive}
      onNew={() => ws.create("Workspace")}
      onNewTor={() => ws.create("Tor", { kind: "tor", color: TOR_PURPLE })}
      onImportChrome={() =>
        window.dispatchEvent(new CustomEvent("even:browser-import-chrome", { detail: scope }))
      }
      onRename={ws.rename}
      onRemove={(id) => {
        if (id === ws.activeId) ws.setActive(DEFAULT_WS_ID);
        ws.remove(id);
      }}
    />
  );
}
