// Idle tab discard: the pure decision logic behind BrowserPane's sweep, kept
// here so it can be unit-tested. A discarded tab keeps its place in the model
// (strip, agent inventory) and rehydrates on selection or agent access.
//
// The hot set is deliberately small: only the pane's active tab. Every other
// hydrated tab, in ANY Space, is a candidate once it has gone unshown and
// agent-untouched for the idle threshold. A Space's last-used tab is not
// protected: switching to that Space rehydrates it (ensureTab), and pinning it
// kept polling dashboards in background Spaces alive for days.

export const DISCARD_AFTER_MS = 20 * 60_000;
export const DISCARD_SWEEP_MS = 5 * 60_000;

export type DiscardTab = { id: string };

export type DiscardState = {
  activeId: string;
  /** Tabs whose native webview exists (dormant tabs have nothing to discard). */
  hydrated: ReadonlySet<string>;
  /** Tabs showing a load error (discarding would lose the error page). */
  loadErrors: Readonly<Record<string, unknown>>;
  /** tab id -> when it was last the active (shown) tab. */
  lastShown: Readonly<Record<string, number>>;
  /** tab id -> seconds since an agent last drove it (bridge_agent_touches). */
  agentTouchSecs: Readonly<Record<string, number>>;
  now: number;
  idleMs?: number;
};

/**
 * Tabs eligible for a probe this sweep. Deliberately does NOT read the model's
 * `loading` flag: the info poll skips other Spaces and hidden panes, so that
 * flag goes stale (stuck true) for exactly the background tabs we want to
 * discard. The probe reports loading live instead.
 */
export function discardCandidates<T extends DiscardTab>(tabs: readonly T[], s: DiscardState): T[] {
  const idle = s.idleMs ?? DISCARD_AFTER_MS;
  return tabs.filter((t) => {
    if (!s.hydrated.has(t.id)) return false;
    if (t.id === s.activeId) return false;
    if (s.loadErrors[t.id]) return false;
    if (s.now - (s.lastShown[t.id] ?? 0) < idle) return false;
    const touched = s.agentTouchSecs[t.id];
    if (touched !== undefined && touched * 1000 < idle) return false;
    return true;
  });
}

/** Live page state from nbrowser_probe. */
export type DiscardProbe = { audio: boolean; unsaved: boolean; loading: boolean };

/** Whether a probed candidate may be unloaded: not playing, not mid-edit, settled. */
export const probeAllowsDiscard = (p: DiscardProbe) => !p.audio && !p.unsaved && !p.loading;
