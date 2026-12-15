import { AgentLogo } from "@/components/AgentLogo";
import { useEffect, useMemo, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";
import { useOverlay } from "@/lib/overlay";
import {
  detectAgents,
  installPackage,
  loadSource,
  parseManifest,
  pickFile,
  verifyPackage,
  type AgentInfo,
} from "@/lib/agentPackages";

// Even Agents: open a .even package by Browse… or a path/URL, then validate (manifest),
// verify (signed envelope, fail-closed), or install. No pasting — load the file.

type Props = {
  onClose: () => void;
  onChanged: () => void;
  /** Preload a package on open — an even:// deep link, or a marketplace "Install". */
  initialSource?: string;
};

// Raw control chars (code < 32) are a common copy artifact that breaks JSON.parse;
// strip them. Escaped sequences (the two chars "\n") are untouched.
function sanitize(text: string): string {
  return Array.from(text).filter((c) => c.charCodeAt(0) >= 32).join("").trim();
}

function looksLikeEnvelope(text: string): boolean {
  try {
    const v = JSON.parse(text);
    return !!v && typeof v === "object" && "payload" in v && "signed" in v;
  } catch {
    return false;
  }
}

// A file that's trying to be a package but has the wrong envelope shape (e.g. the
// manifest nested under a "manifest" key). Used to replace a bare serde error with
// a hint about the real shape.
function looksLikePackageAttempt(text: string): boolean {
  try {
    const v = JSON.parse(text);
    if (!v || typeof v !== "object") return false;
    return ["manifest", "artifacts", "signatures", "envelope_schema_version", "artifact_locations"].some(
      (k) => k in v
    );
  } catch {
    return false;
  }
}

export function EvenAgentsDialog({ onClose, onChanged, initialSource }: Props) {
  // Full-screen modal: hide the native webviews (OS layers above the DOM) while open.
  useOverlay(true);
  const [path, setPath] = useState("");
  const [content, setContent] = useState("");
  const [loadedFrom, setLoadedFrom] = useState("");
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [sel, setSel] = useState<Record<string, boolean>>({});
  const [allowUnsigned, setAllowUnsigned] = useState(false);
  const [reason, setReason] = useState("local development");
  const [loadBusy, setLoadBusy] = useState(false);
  const [busy, setBusy] = useState<null | "inspect" | "install">(null);
  const [result, setResult] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void detectAgents()
      .then((a) => {
        const present = a.filter((x) => x.present);
        setAgents(present);
        setSel(Object.fromEntries(present.map((x) => [x.id, true])));
      })
      .catch(() => setAgents([]));
  }, []);

  // A deep link or a marketplace install arrives as a URL: load it straight away so
  // the user lands on the review screen rather than an empty file picker. The install
  // itself still needs their click — a link must never install on its own.
  // (`loadFrom` is declared below; effects run after the render body, so it is
  // initialized by the time this fires.)
  const preloaded = useRef(false);
  useEffect(() => {
    if (!initialSource || preloaded.current) return;
    preloaded.current = true;
    setPath(initialSource);
    void loadFrom(initialSource);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialSource]);

  const src = useMemo(() => sanitize(content), [content]);
  const isEnvelope = useMemo(() => looksLikeEnvelope(src), [src]);
  const loaded = src.length > 0;
  const chosenAgents = () => Object.entries(sel).filter(([, v]) => v).map(([k]) => k);

  const fail = (e: unknown) => {
    setResult(null);
    setError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
  };

  const loadFrom = async (source: string) => {
    const s = source.trim();
    if (!s) return;
    setLoadBusy(true);
    setError(null);
    setResult(null);
    try {
      setContent(await loadSource(s));
      setLoadedFrom(s);
    } catch (e) {
      setContent("");
      setLoadedFrom("");
      fail(e);
    } finally {
      setLoadBusy(false);
    }
  };
  const browse = async () => {
    try {
      const p = await pickFile();
      if (p) {
        setPath(p);
        await loadFrom(p);
      }
    } catch (e) {
      fail(e);
    }
  };

  const inspect = async () => {
    setBusy("inspect");
    setError(null);
    setResult(null);
    try {
      if (isEnvelope) {
        const v = await verifyPackage(src);
        setResult(`✓ Verified package\n\n${JSON.stringify(v, null, 2)}`);
      } else {
        try {
          const m = await parseManifest(src);
          setResult(`✓ Valid manifest\n\n${JSON.stringify(m, null, 2)}`);
        } catch (e) {
          if (looksLikePackageAttempt(src)) {
            throw new Error(
              `${e}\n\nThis file looks like a package envelope with the wrong shape. A .even envelope is ` +
                `{envelope_schema_version, package_format, payload: <the manifest>, signed: <statement>, ` +
                `signatures: [], artifact_locations: [...]}. The manifest goes under "payload", not "manifest". ` +
                `Build it with the even_agent_package tool instead of assembling it by hand.`
            );
          }
          throw e;
        }
      }
    } catch (e) {
      fail(e);
    } finally {
      setBusy(null);
    }
  };

  const install = async () => {
    setBusy("install");
    setError(null);
    setResult(null);
    try {
      const rec = await installPackage(src, {
        agents: chosenAgents(),
        allowUnsigned,
        unsignedReason: allowUnsigned ? reason : undefined,
        localSource: true,
      });
      setResult(`✓ Installed\n\n${JSON.stringify(rec, null, 2)}`);
      onChanged();
    } catch (e) {
      fail(e);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm">
      <div className="flex max-h-[85vh] w-[520px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl">
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <div className="flex items-center gap-2">
            <Icon icon={Icons.agents} size={15} className="text-primary" />
            <span className="text-sm font-medium">Even agents</span>
          </div>
          <button onClick={onClose} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex-1 space-y-3 overflow-y-auto px-4 py-3">
          {/* Browse + Path/URL */}
          <div className="flex items-center gap-2">
            <button
              onClick={() => void browse()}
              disabled={loadBusy}
              className="shrink-0 rounded border border-border px-2.5 py-1.5 text-[11px] font-medium hover:bg-accent disabled:opacity-50"
            >
              Browse
            </button>
            <input
              value={path}
              onChange={(e) => setPath(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void loadFrom(path);
              }}
              placeholder="Path/URL"
              className="min-w-0 flex-1 rounded-md border border-border bg-background px-2 py-1.5 text-[11px] outline-none"
            />
            <button
              onClick={() => void loadFrom(path)}
              disabled={!path.trim() || loadBusy}
              className="shrink-0 rounded border border-border px-2.5 py-1.5 text-[11px] font-medium hover:bg-accent disabled:opacity-50"
            >
              {loadBusy ? "Loading…" : "Load"}
            </button>
          </div>

          {loaded && (
            <div className="flex items-center gap-2 text-[11px] text-muted-foreground">
              <span
                className={cn(
                  "rounded-sm px-1.5 py-0.5 text-[10px] font-medium",
                  isEnvelope ? "bg-primary/15 text-primary" : "bg-accent text-muted-foreground"
                )}
              >
                {isEnvelope ? "envelope" : "manifest"}
              </span>
              <span className="min-w-0 flex-1 truncate">{loadedFrom || "loaded"}</span>
            </div>
          )}

          {/* install controls (only for a signed envelope) */}
          {loaded && isEnvelope && (
            <div className="space-y-2 rounded-md border border-border/60 p-2">
              <div className="text-[11px] font-semibold text-muted-foreground/70">
                Install into agents
              </div>
              {agents.length === 0 ? (
                <p className="text-[11px] text-muted-foreground/70">No coding agents detected.</p>
              ) : (
                <div className="flex flex-wrap gap-2">
                  {agents.map((a) => (
                    <label key={a.id} className="flex items-center gap-1.5 text-[11px]">
                      <input
                        type="checkbox"
                        checked={!!sel[a.id]}
                        onChange={(e) => setSel((s) => ({ ...s, [a.id]: e.target.checked }))}
                      />
                      <AgentLogo id={a.id} size={13} />
                      {a.label}
                    </label>
                  ))}
                </div>
              )}
              <label className="flex items-center gap-1.5 text-[11px]">
                <input type="checkbox" checked={allowUnsigned} onChange={(e) => setAllowUnsigned(e.target.checked)} />
                Allow unsigned (local dev only — audited, refused in enterprise)
              </label>
              {allowUnsigned && (
                <input
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  placeholder="reason (required for unsigned install)"
                  className="w-full rounded border border-border bg-background px-2 py-1 text-[11px] outline-none"
                />
              )}
            </div>
          )}

          {error && (
            <pre className="whitespace-pre-wrap rounded-md border border-destructive/40 bg-destructive/10 p-2 text-[11px] leading-relaxed text-destructive">
              {error}
            </pre>
          )}
          {result && (
            <pre className="max-h-56 overflow-auto whitespace-pre-wrap rounded-md border border-border bg-background p-2 font-mono text-[10.5px] leading-relaxed text-foreground/90">
              {result}
            </pre>
          )}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-3">
          <button onClick={onClose} className="rounded px-3 py-1.5 text-[12px] text-muted-foreground hover:bg-accent">
            Close
          </button>
          <button
            onClick={() => void inspect()}
            disabled={!loaded || busy !== null}
            className="rounded border border-border px-3 py-1.5 text-[12px] font-medium hover:bg-accent disabled:opacity-50"
          >
            {busy === "inspect" ? "Checking…" : isEnvelope ? "Verify" : "Validate"}
          </button>
          {loaded && isEnvelope && (
            <button
              onClick={() => void install()}
              disabled={busy !== null}
              className="rounded bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
            >
              {busy === "install" ? "Installing…" : "Install"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
