import { AgentLogo } from "@/components/AgentLogo";
import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import type { AgentInfo } from "@/lib/agents";
import { httpUrlError, type McpTransport } from "@/lib/mcpTransport";
import { plainError } from "@/lib/plainError";

const inputCls =
  "h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none";
const areaCls =
  "min-h-[52px] rounded border border-border bg-background px-2 py-1.5 font-mono text-[12px] text-foreground outline-none";

// Checkboxes for the agents detected on this machine; default all on.
export function AgentChecks({
  agents,
  selected,
  onToggle,
}: {
  agents: AgentInfo[];
  selected: Record<string, boolean>;
  onToggle: (id: string) => void;
}) {
  const present = agents.filter((a) => a.present);
  if (present.length === 0)
    return (
      <p className="text-[11px] text-muted-foreground">
        No coding agents detected on this machine.
      </p>
    );
  return (
    <div className="flex flex-wrap gap-2">
      {present.map((a) => (
        <button
          key={a.id}
          type="button"
          onClick={() => onToggle(a.id)}
          className={
            "flex items-center gap-1.5 rounded border px-2 py-1 text-[12px] transition " +
            (selected[a.id]
              ? "border-primary bg-primary/10 text-foreground"
              : "border-border text-muted-foreground hover:text-foreground")
          }
        >
          <Icon icon={selected[a.id] ? Icons.check : Icons.dot} size={12} className={selected[a.id] ? "text-primary" : ""} />
          <AgentLogo id={a.id} size={14} />
          {a.label}
        </button>
      ))}
    </div>
  );
}

type HeaderRow = { key: string; value: string; secret: boolean };

export function AddMcpDialog({
  agents,
  onClose,
  onAdd,
  onAddHttp,
}: {
  agents: AgentInfo[];
  onClose: () => void;
  onAdd: (
    name: string,
    command: string,
    args: string[],
    env: Record<string, string>,
    agentIds: string[]
  ) => Promise<void>;
  onAddHttp: (
    name: string,
    url: string,
    headers: Record<string, string>,
    secretHeaders: string[],
    agentIds: string[]
  ) => Promise<void>;
}) {
  const [transport, setTransport] = useState<McpTransport>("stdio");
  const [name, setName] = useState("");
  const [command, setCommand] = useState("");
  const [argsText, setArgsText] = useState("");
  const [envText, setEnvText] = useState("");
  const [url, setUrl] = useState("");
  const [headers, setHeaders] = useState<HeaderRow[]>([
    { key: "Authorization", value: "", secret: true },
  ]);
  const [sel, setSel] = useState<Record<string, boolean>>(
    Object.fromEntries(agents.filter((a) => a.present).map((a) => [a.id, true]))
  );
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  useOverlay(true);
  useEscape(onClose);

  const urlErr = transport === "http" ? httpUrlError(url) : "";
  const ready =
    !!name.trim() && (transport === "stdio" ? !!command.trim() : !!url.trim() && !urlErr);

  const setHeader = (i: number, patch: Partial<HeaderRow>) =>
    setHeaders((h) => h.map((r, j) => (j === i ? { ...r, ...patch } : r)));

  const submit = async () => {
    if (!ready) return;
    const agentIds = Object.keys(sel).filter((k) => sel[k]);
    setBusy(true);
    setErr("");
    try {
      if (transport === "http") {
        const map: Record<string, string> = {};
        const secretKeys: string[] = [];
        for (const row of headers) {
          const k = row.key.trim();
          if (!k || !row.value.trim()) continue;
          map[k] = row.value.trim();
          if (row.secret) secretKeys.push(k);
        }
        await onAddHttp(name.trim(), url.trim(), map, secretKeys, agentIds);
      } else {
        const args = argsText
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean);
        const env: Record<string, string> = {};
        for (const line of envText.split("\n")) {
          const t = line.trim();
          if (!t) continue;
          const i = t.indexOf("=");
          if (i > 0) env[t.slice(0, i).trim()] = t.slice(i + 1).trim();
        }
        await onAdd(name.trim(), command.trim(), args, env, agentIds);
      }
      onClose();
    } catch (e) {
      setErr(plainError(e));
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[88vh] w-[480px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.mcp} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Add MCP server</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 overflow-y-auto p-4">
          <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            Name
            <input
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="e.g. my-server"
              data-even-ui="mcp-name"
              className={inputCls}
            />
          </label>

          <div className="flex flex-col gap-1.5">
            <span className="text-[11px] text-muted-foreground">Transport</span>
            <div className="flex gap-2">
              {(
                [
                  ["stdio", "Runs a command", "A local process on this machine"],
                  ["http", "Connects to a URL", "A hosted server over HTTPS"],
                ] as const
              ).map(([id, label, hint]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setTransport(id)}
                  data-even-ui={`mcp-transport-${id}`}
                  className={
                    "flex flex-1 flex-col items-start gap-0.5 rounded border px-2 py-1.5 text-left transition " +
                    (transport === id
                      ? "border-primary bg-primary/10 text-foreground"
                      : "border-border text-muted-foreground hover:text-foreground")
                  }
                >
                  <span className="text-[12px]">{label}</span>
                  <span className="text-[10px] text-muted-foreground">{hint}</span>
                </button>
              ))}
            </div>
          </div>

          {transport === "stdio" ? (
            <>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Command
                <input
                  value={command}
                  onChange={(e) => setCommand(e.target.value)}
                  placeholder="e.g. node, npx, python"
                  spellCheck={false}
                  data-even-ui="mcp-command"
                  className={inputCls}
                />
              </label>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Arguments (one per line)
                <textarea
                  value={argsText}
                  onChange={(e) => setArgsText(e.target.value)}
                  placeholder={"server.mjs\n--port=3000"}
                  spellCheck={false}
                  data-even-ui="mcp-args"
                  className={areaCls}
                />
              </label>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Environment (KEY=VALUE per line, optional)
                <textarea
                  value={envText}
                  onChange={(e) => setEnvText(e.target.value)}
                  placeholder={"API_KEY=..."}
                  spellCheck={false}
                  data-even-ui="mcp-env"
                  className={areaCls}
                />
              </label>
            </>
          ) : (
            <>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                URL
                <input
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://mcp.example.com/mcp"
                  spellCheck={false}
                  autoComplete="off"
                  data-even-ui="mcp-url"
                  className={inputCls}
                />
              </label>
              {urlErr && <p className="text-[11px] leading-relaxed text-destructive">{urlErr}</p>}

              <div className="flex flex-col gap-1.5">
                <span className="text-[11px] text-muted-foreground">Headers (optional)</span>
                {headers.map((row, i) => (
                  <div key={i} className="flex flex-col gap-1">
                    <div className="flex items-center gap-1.5">
                      <input
                        value={row.key}
                        onChange={(e) => setHeader(i, { key: e.target.value })}
                        placeholder="Authorization"
                        spellCheck={false}
                        data-even-ui={`mcp-header-key-${i}`}
                        className={inputCls + " w-[38%]"}
                      />
                      <input
                        value={row.value}
                        onChange={(e) => setHeader(i, { value: e.target.value })}
                        type={row.secret ? "password" : "text"}
                        placeholder={row.secret ? "Bearer sk-..." : "value"}
                        spellCheck={false}
                        autoComplete="off"
                        data-even-ui={`mcp-header-value-${i}`}
                        className={inputCls + " flex-1"}
                      />
                      <button
                        type="button"
                        onClick={() => setHeaders((h) => h.filter((_, j) => j !== i))}
                        data-even-ui={`mcp-header-remove-${i}`}
                        className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
                        title="Remove header"
                      >
                        <Icon icon={Icons.close} size={12} />
                      </button>
                    </div>
                    <button
                      type="button"
                      onClick={() => setHeader(i, { secret: !row.secret })}
                      data-even-ui={`mcp-header-secret-${i}`}
                      className="flex w-fit items-center gap-1.5 text-[11px] text-muted-foreground hover:text-foreground"
                    >
                      <Icon
                        icon={row.secret ? Icons.check : Icons.dot}
                        size={12}
                        className={row.secret ? "text-primary" : ""}
                      />
                      Store in the keychain, not in agent config
                    </button>
                  </div>
                ))}
                <button
                  type="button"
                  onClick={() => setHeaders((h) => [...h, { key: "", value: "", secret: true }])}
                  data-even-ui="mcp-header-add"
                  className="flex w-fit items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
                >
                  + Add header
                </button>
              </div>

              {headers.some((h) => h.secret && h.value.trim()) && (
                <p className="text-[11px] leading-relaxed text-muted-foreground">
                  Even keeps secret header values in your OS keychain. Most agents read
                  theirs from an environment variable (shown on the server once added), so the token
                  never reaches their config files. Claude Code can't, so its copy is written into{" "}
                  <span className="font-mono">~/.claude.json</span>. Antigravity can't either, so Even
                  won't add a server with a secret header to it.
                </p>
              )}
            </>
          )}
          <div className="flex flex-col gap-1.5">
            <span className="text-[11px] text-muted-foreground">Connect to</span>
            <AgentChecks
              agents={agents}
              selected={sel}
              onToggle={(id) => setSel((s) => ({ ...s, [id]: !s[id] }))}
            />
          </div>
          {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" onClick={submit} disabled={busy || !ready} data-even-ui="mcp-add-submit">
            <Icon icon={Icons.mcp} size={13} /> Add MCP
          </Button>
        </div>
      </div>
    </div>
  );
}
