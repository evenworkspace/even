// A tiny bus so a leaf component (e.g. the code editor's Cmd+K widget) can ask
// App to open the Launch-agent dialog pre-filled with a task. Mirrors the
// shortcut bus in shortcuts.ts — App subscribes once and owns the dialog.

type Handler = (task: string) => void;
const handlers = new Set<Handler>();

export function onAgentLaunchRequest(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

export function requestAgentLaunch(task: string): void {
  for (const h of handlers) h(task);
}
