// A tiny bus so the top-bar quick-access icon (and anywhere else) can open the
// Themes gallery, which is owned/rendered once by SettingsMenu. Mirrors
// agentLaunchBus: SettingsMenu subscribes once and owns the dialog state.

type Handler = () => void;
const handlers = new Set<Handler>();

export function onThemePickerRequest(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

export function openThemePicker(): void {
  for (const h of handlers) h();
}
