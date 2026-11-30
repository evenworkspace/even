import { cn } from "@/lib/utils";
import { TOR_PURPLE, torStart, torStatusText, useTorStatus } from "@/lib/tor";

// UI pieces for "Tor routing" Spaces (see lib/tor.ts and src-tauri/src/tor.rs).

// The note shown wherever Tor routing is offered: what it does and does not do.
export const TOR_NOTE = "Hides your IP, not Tor Browser-level fingerprint protection.";

// A small onion mark, drawn inline so it tints with currentColor.
export function TorGlyph({ size = 12, className }: { size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.4}
      className={cn("shrink-0", className)}
      aria-hidden
    >
      <circle cx="8" cy="9" r="5.5" />
      <circle cx="8" cy="9" r="3.4" />
      <circle cx="8" cy="9" r="1.3" fill="currentColor" stroke="none" />
      <path d="M8 3.5c0-1 .6-2 1.8-2.3" strokeLinecap="round" />
    </svg>
  );
}

// The strip under the toolbar while a Tor Space is active: what's on, the
// connection state, and the circuit / identity actions.
export function TorBar({
  canNewCircuit,
  blocked,
  onNewCircuit,
  onNewIdentity,
  onDismissBlocked,
}: {
  canNewCircuit: boolean;
  blocked?: string;
  onNewCircuit: () => void;
  onNewIdentity: () => void;
  onDismissBlocked: () => void;
}) {
  const st = useTorStatus();
  const ready = st.state === "ready";
  return (
    <div
      className="flex h-7 shrink-0 items-center gap-2 border-b px-2 text-[11px]"
      style={{ borderColor: TOR_PURPLE + "55", backgroundColor: TOR_PURPLE + "1f" }}
    >
      <span className="flex shrink-0 items-center gap-1.5 font-medium" style={{ color: TOR_PURPLE }}>
        <TorGlyph size={13} />
        Tor routing
      </span>
      <span
        className={cn("shrink-0", st.state === "error" ? "text-destructive" : "text-foreground/80")}
        title={st.error ?? undefined}
      >
        {torStatusText(st)}
      </span>
      {blocked ? (
        <span className="flex min-w-0 flex-1 items-center gap-1 text-foreground/80" title={blocked}>
          <span className="truncate">Blocked an unencrypted http page. Tor tabs use https (http only for .onion).</span>
          <button onClick={onDismissBlocked} className="shrink-0 rounded px-1 text-muted-foreground hover:bg-accent">
            OK
          </button>
        </span>
      ) : (
        <span className="min-w-0 flex-1 truncate text-muted-foreground">{TOR_NOTE}</span>
      )}
      <button
        onClick={onNewCircuit}
        disabled={!ready || !canNewCircuit}
        title={
          st.circuitScope === "all"
            ? "New Tor circuits for the new connections of every Tor tab, then reload this one"
            : "New Tor circuit for this tab, then reload it"
        }
        className="shrink-0 rounded px-1.5 py-0.5 text-foreground/85 hover:bg-accent disabled:opacity-40"
      >
        New circuit
      </button>
      <button
        onClick={onNewIdentity}
        title="Close every Tor tab, drop their cookies and storage, and switch to new circuits"
        className="shrink-0 rounded px-1.5 py-0.5 text-foreground/85 hover:bg-accent"
      >
        New identity
      </button>
    </div>
  );
}

// Shown in place of a Tor tab's page until tor is bootstrapped (the tab is
// never created, so nothing can load without Tor), or when it can't be.
export function TorWaiting({ error }: { error?: string }) {
  const st = useTorStatus();
  const failed = !!error || st.state === "error" || !st.supported;
  const msg = error || (failed ? st.error : null);
  const pct = st.state === "bootstrapping" || st.state === "downloading" ? st.progress : st.state === "ready" ? 100 : 0;
  return (
    <div className="absolute inset-0 z-10 flex flex-col items-center justify-center gap-3 bg-background px-8 text-center">
      <div
        className="flex h-14 w-14 items-center justify-center rounded-full"
        style={{ backgroundColor: TOR_PURPLE + "22", color: TOR_PURPLE }}
      >
        <TorGlyph size={28} />
      </div>
      <div className="text-sm font-medium text-foreground">
        {failed ? "Tor routing is unavailable" : st.state === "off" ? "Tor is off" : "Connecting to Tor"}
      </div>
      {failed ? (
        <div className="max-w-md text-[12px] leading-relaxed text-muted-foreground">{msg}</div>
      ) : (
        <>
          <div className="h-1.5 w-64 overflow-hidden rounded-full bg-muted">
            <div className="h-full transition-[width] duration-300" style={{ width: `${pct}%`, backgroundColor: TOR_PURPLE }} />
          </div>
          <div className="text-[12px] text-muted-foreground">{torStatusText(st)}</div>
        </>
      )}
      <div className="max-w-md text-[11px] leading-relaxed text-muted-foreground/80">
        This tab opens only once Tor is connected. It never loads without Tor. {TOR_NOTE}
      </div>
      {(failed || st.state === "off") && st.supported && (
        <button
          onClick={() => void torStart()}
          className="rounded-md px-3 py-1.5 text-[12px] font-medium text-white hover:opacity-90"
          style={{ backgroundColor: TOR_PURPLE }}
        >
          {st.state === "off" ? "Connect" : "Try again"}
        </button>
      )}
    </div>
  );
}
