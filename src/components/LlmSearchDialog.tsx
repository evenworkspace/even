import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import {
  llmsSearch,
  llmsRepoFiles,
  llmsDownloadFile,
  llmsRun,
  type HfModel,
  type HfFile,
  type Progress,
} from "@/integrations/llms/useLlms";
import { plainError } from "@/lib/plainError";

const TAG_CLASS: Record<string, string> = {
  fast: "border-success/40 text-success",
  ok: "border-warning/40 text-warning",
  slow: "border-border text-muted-foreground",
  no: "border-destructive/40 text-destructive",
};

// Mirror the backend sanitize_id so we can match download-progress events (keyed
// by the sanitized file stem) and run a freshly downloaded model by its id.
const idOf = (file: string) =>
  file
    .replace(/\.gguf$/i, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64);

// Browse Hugging Face for GGUF models beyond the curated catalog: search, see
// every quantization with its size + will-it-run + tokens/sec for this machine,
// then download (sha256-verified) and run.
export function LlmSearchDialog({
  onClose,
  progress,
  runningIds,
  onChanged,
}: {
  onClose: () => void;
  progress: Record<string, Progress>;
  runningIds: Set<string>;
  onChanged: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<HfModel[]>([]);
  const [repo, setRepo] = useState<string | null>(null);
  const [files, setFiles] = useState<HfFile[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [err, setErr] = useState("");

  const search = async () => {
    if (!query.trim()) return;
    setLoading(true);
    setErr("");
    setRepo(null);
    setFiles([]);
    try {
      setResults(await llmsSearch(query.trim()));
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setLoading(false);
    }
  };

  const openRepo = async (r: string) => {
    setRepo(r);
    setFiles([]);
    setLoading(true);
    setErr("");
    try {
      setFiles(await llmsRepoFiles(r));
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setLoading(false);
    }
  };

  const act = async (key: string, fn: () => Promise<unknown>) => {
    setBusy(key);
    setErr("");
    try {
      await fn();
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(null);
      onChanged();
    }
  };

  const fileRow = (f: HfFile) => {
    const id = idOf(f.file);
    const running = runningIds.has(id);
    const prog = progress[id];
    const downloading = busy === id && !f.downloaded;
    const pct = prog && prog.total > 0 ? Math.round((prog.received / prog.total) * 100) : null;
    const r = f.recommendation;
    const canRun = r.runnable !== "no";

    return (
      <div key={f.file} className="flex items-center gap-2 border-t border-border/40 px-1 py-1.5 text-xs">
        <span className="w-16 shrink-0 font-medium text-foreground">{f.quant}</span>
        <span className="w-14 shrink-0 text-muted-foreground">{f.size_gb.toFixed(1)} GB</span>
        <span
          className={cn(
            "shrink-0 rounded border px-1 text-[9px] font-medium uppercase leading-[14px]",
            TAG_CLASS[r.tag] ?? "border-border text-muted-foreground"
          )}
          title={r.note}
        >
          {r.runnable === "no" ? "won't fit" : r.tag}
        </span>
        <span className="min-w-0 flex-1 truncate text-[10px] text-muted-foreground">
          {r.runnable !== "no" && `~${r.tps} tok/s`}
          {r.runnable !== "no" && r.ctx > 0 && ` · ${Math.round(r.ctx / 1024)}k ctx`}
          {f.sha256 && <span title="sha256 verified on download"> · verified</span>}
        </span>
        {running ? (
          <span className="shrink-0 text-[10px] text-success">running</span>
        ) : f.downloaded ? (
          <Button
            size="sm"
            variant="secondary"
            className="h-6 px-2 text-[10px]"
            disabled={busy === id || !canRun}
            onClick={() => act(id, () => llmsRun(id))}
          >
            {busy === id ? "…" : "Run"}
          </Button>
        ) : (
          <Button
            size="sm"
            variant="secondary"
            className="h-6 px-2 text-[10px]"
            disabled={busy === id}
            onClick={() => act(id, () => llmsDownloadFile(repo!, f.file))}
          >
            {downloading ? (pct != null ? `${pct}%` : "…") : "Download"}
          </Button>
        )}
      </div>
    );
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[78vh] w-[560px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          {repo ? (
            <button
              onClick={() => {
                setRepo(null);
                setFiles([]);
              }}
              className="rounded p-0.5 text-muted-foreground hover:text-foreground"
              title="Back to results"
            >
              <Icon icon={Icons.chevron} size={14} className="rotate-180" />
            </button>
          ) : (
            <Icon icon={Icons.globe} size={15} className="text-primary" />
          )}
          <span className="min-w-0 flex-1 truncate text-sm font-medium text-foreground">
            {repo ?? "Search models"}
          </span>
          <button onClick={onClose} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        {!repo && (
          <div className="flex items-center gap-2 border-b border-border px-3 py-2">
            <input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && search()}
              placeholder="Search Hugging Face for GGUF models (e.g. qwen2.5 coder, llama 3.1)"
              spellCheck={false}
              className="h-8 flex-1 rounded border border-border bg-background px-2 text-sm outline-none"
            />
            <Button size="sm" onClick={search} disabled={loading || !query.trim()}>
              {loading ? "…" : "Search"}
            </Button>
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-y-auto px-2 py-1">
          {err && <div className="px-1 py-1 text-[11px] text-destructive">{err}</div>}

          {!repo &&
            results.map((m) => (
              <button
                key={m.repo}
                onClick={() => openRepo(m.repo)}
                className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-xs hover:bg-accent/50"
              >
                <Icon icon={Icons.mcp} size={13} className="shrink-0 text-muted-foreground" />
                <span className="min-w-0 flex-1 truncate text-foreground/90">{m.repo}</span>
                <span className="shrink-0 text-[10px] text-muted-foreground">
                  {m.downloads.toLocaleString()} downloads
                </span>
              </button>
            ))}
          {!repo && !loading && results.length === 0 && (
            <div className="px-2 py-6 text-center text-[11px] text-muted-foreground">
              Search for any GGUF model. You will see every quantization with its size and whether it runs on
              your machine.
            </div>
          )}

          {repo && (loading ? <div className="px-2 py-4 text-[11px] text-muted-foreground">Loading quantizations…</div> : files.map(fileRow))}
          {repo && !loading && files.length === 0 && !err && (
            <div className="px-2 py-4 text-[11px] text-muted-foreground">No single-file GGUF quantizations found.</div>
          )}
        </div>

        <div className="border-t border-border px-3 py-2 text-[10px] text-muted-foreground">
          Models download from Hugging Face and are sha256-verified. GGUF files are data, not executable code.
        </div>
      </div>
    </div>
  );
}
