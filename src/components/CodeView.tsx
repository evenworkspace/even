import { AgentLogo } from "@/components/AgentLogo";
import { useEffect, useMemo, useRef, useState } from "react";
import { agentsWith, agentCan } from "@/lib/codingAgents";
import type { AgentInfo } from "@/lib/agents";
import Editor, { DiffEditor, type BeforeMount } from "@monaco-editor/react";
import { setupLocalMonaco } from "@/lib/monacoSetup";

// Use a locally-bundled Monaco (offline-capable) instead of the jsdelivr CDN.
// Kicked off at module load so it's ready before the first editor mounts; falls
// back to the CDN if it somehow isn't (no regression). See monacoSetup.ts.
void setupLocalMonaco();
import { openPath } from "@tauri-apps/plugin-opener";
import { api, CHANGED_ON_DISK } from "@/lib/api";
import { gitFileHead } from "@/lib/git";
import { isDark, loadMode, onThemeChange } from "@/lib/theme";
import { getActiveTheme, onThemeChange as onEngineThemeChange } from "@/lib/themes/engine";
import type { TokenSet } from "@/lib/themes/types";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Markdown } from "@/components/Markdown";
import { cn } from "@/lib/utils";
import { basename } from "@/lib/paths";
import { giveTask } from "@/lib/starts";
import { plainError } from "@/lib/plainError";

type AiStatus = "input" | "running" | "review" | "error";
// Agents with a headless inline-edit mode (registry `inline` capability).
const AI_AGENTS: { id: string; label: string }[] = agentsWith("inline").map((a) => ({ id: a.id, label: a.label }));

// Monaco mono stack. Ends with the bundled "Symbols Nerd Font Mono" so powerline
// / git / devicon glyphs render even when the primary Nerd Font isn't installed
// (matches the terminal's glyph fallback; @font-face lives in index.css).
const CODE_FONT =
  '"MesloLGS Nerd Font Mono", "MesloLGLDZ Nerd Font", ui-monospace, "Symbols Nerd Font Mono", monospace';

const LANG: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  rb: "ruby",
  go: "go",
  java: "java",
  c: "c",
  h: "c",
  cpp: "cpp",
  cs: "csharp",
  php: "php",
  swift: "swift",
  kt: "kotlin",
  json: "json",
  jsonc: "json",
  md: "markdown",
  markdown: "markdown",
  html: "html",
  css: "css",
  scss: "scss",
  toml: "ini",
  ini: "ini",
  yaml: "yaml",
  yml: "yaml",
  sh: "shell",
  bash: "shell",
  zsh: "shell",
  sql: "sql",
  xml: "xml",
  lua: "lua",
  dockerfile: "dockerfile",
};

function langFor(path: string): string {
  const file = basename(path).toLowerCase();
  if (file === "dockerfile") return "dockerfile";
  const ext = file.includes(".") ? file.split(".").pop()! : "";
  return LANG[ext] || "plaintext";
}

// How the viewer should render a file. Images and PDFs are binary (read as
// base64 / not previewed); csv & markdown get a richer view in read-only mode;
// everything else is text (Monaco). Unknown/binary files that fail to read as
// text fall back to a clean "not available" card instead of an error.
type FileKind = "image" | "pdf" | "csv" | "markdown" | "text";

// ext -> image mime, for the data: URL.
const IMAGE_MIME: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
  bmp: "image/bmp",
  ico: "image/x-icon",
  avif: "image/avif",
};

function extOf(path: string): string {
  const file = basename(path).toLowerCase();
  return file.includes(".") ? file.split(".").pop()! : "";
}

function kindFor(path: string): FileKind {
  const ext = extOf(path);
  if (ext in IMAGE_MIME) return "image";
  if (ext === "pdf") return "pdf";
  if (ext === "csv" || ext === "tsv") return "csv";
  if (ext === "md" || ext === "markdown") return "markdown";
  return "text";
}

// Parse a CSV/TSV cell grid. Handles quoted fields, escaped quotes (""),
// embedded commas and newlines — enough for a faithful preview table.
function parseDelimited(text: string, delim: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let inQuotes = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (inQuotes) {
      if (c === '"') {
        if (text[i + 1] === '"') {
          cell += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        cell += c;
      }
    } else if (c === '"') {
      inQuotes = true;
    } else if (c === delim) {
      row.push(cell);
      cell = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else {
      cell += c;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows.filter((r) => r.length > 1 || (r[0] ?? "").trim() !== "");
}

// A scrollable table for CSV / TSV: first row is the header.
function CsvTable({ text, tsv }: { text: string; tsv?: boolean }) {
  const rows = useMemo(() => parseDelimited(text, tsv ? "\t" : ","), [text, tsv]);
  if (!rows.length) {
    return (
      <div className="flex h-full items-center justify-center px-6 text-center text-xs text-muted-foreground">
        Empty file.
      </div>
    );
  }
  const [header, ...body] = rows;
  return (
    <div className="h-full overflow-auto">
      <table className="w-full border-collapse text-[11px]">
        <thead className="sticky top-0 z-10 bg-muted">
          <tr>
            {header.map((h, i) => (
              <th
                key={i}
                className="border border-border px-2 py-1 text-left font-semibold text-foreground/90"
              >
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {body.map((r, ri) => (
            <tr key={ri} className="even:bg-muted/30">
              {header.map((_, ci) => (
                <td key={ci} className="border border-border px-2 py-1 align-top text-foreground/80">
                  {r[ci] ?? ""}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

// Clean, non-error fallback for files we can't render inline (PDFs, binaries,
// unreadable files). Offers to open the file in the OS default app.
function PreviewUnavailable({ path }: { path: string }) {
  const name = basename(path);
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
      <Icon icon={Icons.fileCode} size={26} className="text-muted-foreground/40" />
      <div>
        <p className="text-[12px] font-medium text-foreground/80">Preview not available for this file type</p>
        <p className="mt-0.5 max-w-[280px] truncate text-[11px] text-muted-foreground/70" title={name}>
          {name}
        </p>
      </div>
      <Button
        variant="outline"
        size="sm"
        className="h-7 px-2.5 text-[11px]"
        onClick={() => void openPath(path).catch(() => {})}
      >
        <Icon icon={Icons.openExternal} size={12} className="mr-1.5" />
        Open externally
      </Button>
    </div>
  );
}

// Even's own editor palette (WezTerm-matched), kept byte-identical.
const defineEvenThemes = (monaco: any) => {
  monaco.editor.defineTheme("termem", {
    base: "vs-dark",
    inherit: true,
    rules: [
      { token: "comment", foreground: "6f93ad", fontStyle: "italic" },
      { token: "keyword", foreground: "a277ff" },
      { token: "string", foreground: "44ffb1" },
      { token: "number", foreground: "ffe073" },
    ],
    colors: {
      "editor.background": "#011423",
      "editor.foreground": "#CBE0F0",
      "editorCursor.foreground": "#47FF9C",
      "editor.selectionBackground": "#033259",
      "editor.lineHighlightBackground": "#04243a66",
      "editorLineNumber.foreground": "#3a5e78",
      "editorLineNumber.activeForeground": "#CBE0F0",
      "editorWidget.background": "#04243a",
      "editorGutter.background": "#011423",
      "editorIndentGuide.background1": "#0e3350",
    },
  });
  monaco.editor.defineTheme("termem-light", {
    base: "vs",
    inherit: true,
    rules: [
      { token: "comment", foreground: "6a737d", fontStyle: "italic" },
      { token: "keyword", foreground: "8250df" },
      { token: "string", foreground: "116329" },
      { token: "number", foreground: "7d4e00" },
    ],
    colors: {
      "editor.background": "#ffffff",
      "editor.foreground": "#1f2328",
      "editorCursor.foreground": "#0969da",
      "editor.selectionBackground": "#b6d7ff",
      "editor.lineHighlightBackground": "#f0f3f6",
      "editorLineNumber.foreground": "#8c959f",
      "editorLineNumber.activeForeground": "#1f2328",
      "editorWidget.background": "#f6f8fa",
      "editorGutter.background": "#ffffff",
      "editorIndentGuide.background1": "#e1e4e8",
    },
  });
};

// Build a Monaco theme from a token set, so the editor matches any active theme.
const nohash = (v: string) => v.replace("#", "");
const monacoThemeFrom = (c: TokenSet, isDarkMode: boolean) => ({
  base: (isDarkMode ? "vs-dark" : "vs") as "vs-dark" | "vs",
  inherit: true,
  rules: [
    { token: "comment", foreground: nohash(c["muted-foreground"]), fontStyle: "italic" },
    { token: "keyword", foreground: nohash(c.primary) },
    { token: "string", foreground: nohash(c.success) },
    { token: "number", foreground: nohash(c.warning) },
    { token: "type", foreground: nohash(c.info) },
    { token: "function", foreground: nohash(c.info) },
  ],
  colors: {
    "editor.background": c.background,
    "editor.foreground": c.foreground,
    "editorCursor.foreground": c.primary,
    "editor.selectionBackground": c.accent,
    "editor.lineHighlightBackground": c.muted,
    "editorLineNumber.foreground": c["muted-foreground"],
    "editorLineNumber.activeForeground": c.foreground,
    "editorWidget.background": c.popover,
    "editorGutter.background": c.background,
    "editorIndentGuide.background1": c.border,
  },
});

// (Re)define "termem"/"termem-light" for the ACTIVE theme. Even keeps its exact
// palette; every other theme derives its editor colors from its tokens.
const applyMonacoThemes = (monaco: any) => {
  const t = getActiveTheme();
  if (t.id === "even") {
    defineEvenThemes(monaco);
    return;
  }
  monaco.editor.defineTheme("termem", monacoThemeFrom(t.dark, true));
  monaco.editor.defineTheme("termem-light", monacoThemeFrom(t.light, false));
};

const defineThemes: BeforeMount = (monaco) => applyMonacoThemes(monaco);

type SaveStatus = "idle" | "saving" | "saved" | "error";

// `editable` turns the viewer into an editor (used for skill docs). `isDefault`
// marks a built-in even skill: edits are gated behind a one-time warning so a
// user doesn't silently fork a doc that an app update may overwrite.
type OpenDoc = { path?: string; base: string; unsaved: string | null; writing: boolean };

export function CodeView({
  path,
  editable = false,
  isDefault = false,
  repoCwd,
}: {
  path?: string;
  editable?: boolean;
  isDefault?: boolean;
  /** The selected folder (a git repo) — enables the Diff toggle + live view. */
  repoCwd?: string;
}) {
  const [content, setContent] = useState<string>("");
  const [error, setError] = useState<string>("");
  // For images: a data: URL (read as base64); imgErr if it couldn't be read.
  const [imgSrc, setImgSrc] = useState<string>("");
  const [imgErr, setImgErr] = useState(false);
  const kind = useMemo<FileKind>(() => (path ? kindFor(path) : "text"), [path]);
  const [dark, setDark] = useState(() => isDark(loadMode()));
  // Editing is enabled immediately for user skills; for built-in skills it waits
  // for the warning's "Edit anyway".
  const [editing, setEditing] = useState(false);
  const [status, setStatus] = useState<SaveStatus>("idle");
  const saveTimer = useRef<number | undefined>(undefined);
  // The open file: what it held when last read or written, and what the user
  // typed since. An agent may write the same file at any moment, so a save
  // names the text it started from and is refused when that is gone.
  const doc = useRef<OpenDoc>({ path, base: "", unsaved: null, writing: false });
  const [theirs, setTheirs] = useState(false);

  const save = (d: OpenDoc = doc.current, force = false) => {
    window.clearTimeout(saveTimer.current);
    const text = d.unsaved;
    // One write at a time: the next starts from what this one leaves.
    if (text === null || !d.path || d.writing) return;
    d.writing = true;
    d.unsaved = null;
    const shown = () => doc.current === d;
    setStatus("saving");
    api
      .saveTextFile(d.path, text, force ? null : d.base)
      .then(() => {
        d.base = text;
        d.writing = false;
        if (shown()) setTheirs(false);
        if (d.unsaved !== null) save(d);
        else if (shown()) setStatus("saved");
      })
      .catch((e) => {
        d.writing = false;
        d.unsaved ??= text; // still only here
        if (!shown()) return;
        setTheirs(e === CHANGED_ON_DISK);
        setStatus("error");
      });
  };
  /** The user takes what is on disk; their own edits go. */
  const loadTheirs = () => {
    const d = doc.current;
    if (!d.path) return;
    api
      .readTextFile(d.path)
      .then((c) => {
        if (doc.current !== d) return;
        d.base = c;
        d.unsaved = null;
        setContent(c);
        setTheirs(false);
        setStatus("idle");
      })
      .catch((e) => doc.current === d && setError(plainError(e)));
  };
  const [showDiff, setShowDiff] = useState(false);
  const [head, setHead] = useState("");
  useEffect(() => onThemeChange(setDark), []);

  // ---- Cmd+K inline AI edit ----
  const edRef = useRef<any>(null); // monaco editor instance
  const monRef = useRef<any>(null); // monaco namespace
  // Re-derive the Monaco editor theme when the active theme changes.
  useEffect(
    () =>
      onEngineThemeChange(() => {
        const m = monRef.current;
        if (!m) return;
        applyMonacoThemes(m);
        m.editor.setTheme(isDark(loadMode()) ? "termem" : "termem-light");
      }),
    [],
  );
  const [aiOpen, setAiOpen] = useState(false);
  const [aiPos, setAiPos] = useState<{ top: number; left: number } | null>(null);
  const aiRange = useRef<any>(null); // the IRange we'll replace
  const [aiInstruction, setAiInstruction] = useState("");
  const [aiStatus, setAiStatus] = useState<AiStatus>("input");
  const [aiResult, setAiResult] = useState("");
  const [aiOriginal, setAiOriginal] = useState(""); // selected text, for the diff
  const [aiError, setAiError] = useState("");
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [agentId, setAgentId] = useState<string>(
    () => localStorage.getItem("even.inlineEditAgent") || "claude"
  );

  const closeAi = () => {
    setAiOpen(false);
    setAiResult("");
    setAiError("");
    setAiStatus("input");
    aiRange.current = null;
    edRef.current?.focus();
  };

  // Open the inline-edit widget over the selection (or the current line if the
  // selection is empty). Works in read-only view mode too.
  const openAi = (editor: any, monaco: any) => {
    const model = editor.getModel();
    if (!model) return;
    let range = editor.getSelection();
    if (!range || range.isEmpty()) {
      const ln = editor.getPosition()?.lineNumber ?? 1;
      range = new monaco.Range(ln, 1, ln, model.getLineMaxColumn(ln));
    }
    aiRange.current = range;
    const vis = editor.getScrolledVisiblePosition({
      lineNumber: range.startLineNumber,
      column: range.startColumn,
    });
    const width = editor.getLayoutInfo?.().width ?? 600;
    setAiPos({
      top: (vis?.top ?? 0) + (vis?.height ?? 18) + 4,
      left: Math.max(8, Math.min(vis?.left ?? 8, width - 432)),
    });
    setAiInstruction("");
    setAiResult("");
    setAiError("");
    setAiStatus("input");
    setAiOpen(true);
    api
      .agentsDetect()
      .then((list) => {
        setAgents(list);
        // If the remembered agent isn't installed, fall back to one that is, so
        // inline edit works whichever agents (if any) are present on this machine.
        setAgentId((cur) => {
          const present = list.filter((a) => a.present && agentCan(a.id, "inline"));
          return present.some((a) => a.id === cur) ? cur : present[0]?.id ?? cur;
        });
      })
      .catch(() => {});
  };

  const runAi = async () => {
    const editor = edRef.current;
    const model = editor?.getModel();
    if (!editor || !model || !aiRange.current || !path) return;
    const instr = aiInstruction.trim();
    if (!instr) return;
    const chosen = agents.find((a) => a.id === agentId);
    if (chosen && !chosen.present) {
      setAiError(`${chosen.label} isn't installed`);
      setAiStatus("error");
      return;
    }
    setAiStatus("running");
    setAiError("");
    try {
      const selection = model.getValueInRange(aiRange.current);
      setAiOriginal(selection);
      const result = await api.agentInlineEdit({
        agentId,
        instruction: instr,
        selection,
        language: langFor(path),
        filePath: path,
        fileContext: model.getValue(),
        selStartLine: aiRange.current.startLineNumber,
        selEndLine: aiRange.current.endLineNumber,
      });
      setAiResult(result);
      setAiStatus("review");
    } catch (e) {
      setAiError(plainError(e));
      setAiStatus("error");
    }
  };

  const acceptAi = () => {
    const editor = edRef.current;
    const model = editor?.getModel();
    if (!editor || !model || !aiRange.current) return;
    // pushEditOperations applies to the model even when the editor is read-only
    // (view mode), and stays on the undo stack.
    model.pushEditOperations([], [{ range: aiRange.current, text: aiResult }], () => null);
    const next = model.getValue();
    setContent(next);
    doc.current.unsaved = next;
    save();
    closeAi();
  };

  // Tier-B: hand the change to a full agent that can read + edit across the repo
  // (for multi-file fixes). Opens the Launch-agent dialog pre-filled; the result
  // shows up live in the editor + the "Show diff" toggle.
  const escalateToAgent = () => {
    const editor = edRef.current;
    const model = editor?.getModel();
    if (!editor || !model || !aiRange.current || !path || !repoCwd) return;
    const instr = aiInstruction.trim();
    if (!instr) return;
    const selection = model.getValueInRange(aiRange.current);
    const rel = path.startsWith(repoCwd)
      ? path.slice(repoCwd.length).replace(/^\/+/, "")
      : path;
    const task =
      `In \`${rel}\`, ${instr}\n\n` +
      `Focus on this selected region:\n\`\`\`${langFor(path)}\n${selection}\n\`\`\`\n\n` +
      `Make this change plus any necessary related edits across the codebase.`;
    giveTask(task);
    closeAi();
  };

  useEffect(() => {
    setEditing(editable && !isDefault);
    setStatus("idle");
    setShowDiff(false);
    setAiOpen(false);
    aiRange.current = null;
  }, [path, editable, isDefault]);

  useEffect(() => {
    if (!path) {
      setContent("");
      setError("");
      setImgSrc("");
      setImgErr(false);
      return;
    }
    let live = true;
    const d: OpenDoc = { path, base: "", unsaved: null, writing: false };
    doc.current = d;
    setTheirs(false);
    setError("");
    setImgSrc("");
    setImgErr(false);
    if (kind === "image") {
      const mime = IMAGE_MIME[extOf(path)] || "application/octet-stream";
      api
        .readFileBase64(path)
        .then((b64) => live && setImgSrc(`data:${mime};base64,${b64}`))
        .catch(() => live && setImgErr(true));
    } else if (kind === "pdf") {
      // Binary, not previewed inline — the PreviewUnavailable card handles it.
      setContent("");
    } else {
      api
        .readTextFile(path)
        .then((c) => {
          if (!live) return;
          d.base = c;
          setContent(c);
        })
        .catch((e) => {
          if (!live) return;
          setError(plainError(e));
          setContent("");
        });
    }
    return () => {
      live = false;
      // What was typed in the last half second is saved, not dropped.
      save(d);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path, kind]);

  // Live view: re-read a text file so an agent's edits appear in real time.
  // While the user edits too, as long as nothing of theirs is unsaved: then
  // they go on from what the agent wrote. Images / PDFs are not polled.
  useEffect(() => {
    if (!path || kind === "image" || kind === "pdf") return;
    const iv = window.setInterval(() => {
      const d = doc.current;
      const idle = () => doc.current === d && d.unsaved === null && !d.writing;
      if (!idle()) return;
      const base = d.base;
      api
        .readTextFile(path)
        .then((c) => {
          // Typed or saved while it was being read: that text is older.
          if (!idle() || d.base !== base) return;
          d.base = c;
          setContent((prev) => (c === prev ? prev : c));
        })
        .catch(() => {});
    }, 700);
    return () => window.clearInterval(iv);
  }, [path, kind]);

  // The HEAD version for the diff's "original" side (empty = new/untracked file).
  useEffect(() => {
    if (!showDiff || !path || !repoCwd) {
      setHead("");
      return;
    }
    let live = true;
    gitFileHead(repoCwd, path)
      .then((c) => live && setHead(c))
      .catch(() => live && setHead(""));
    return () => {
      live = false;
    };
  }, [showDiff, path, repoCwd]);

  const onChange = (v: string | undefined) => {
    const next = v ?? "";
    setContent(next);
    const d = doc.current;
    // The editor was given the text on disk: nothing to save.
    if (!editing || !path || (next === d.base && d.unsaved === null)) return;
    d.unsaved = next;
    if (theirs) return; // the user is asked first
    setStatus("saving");
    window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => save(d), 500);
  };

  if (!path) {
    return (
      <div className="flex h-full items-center justify-center px-6 text-center text-xs text-muted-foreground">
        Select a file from the tree to view it here.
      </div>
    );
  }

  // Image: render the bitmap (centered, scrollable, on a muted backdrop so
  // transparency reads). Not text, so no editor / diff / Cmd+K.
  if (kind === "image") {
    if (imgErr) return <PreviewUnavailable path={path} />;
    return (
      <div className="flex h-full items-center justify-center overflow-auto bg-muted/40 p-4">
        {imgSrc && (
          <img
            src={imgSrc}
            alt={basename(path)}
            className="max-h-full max-w-full object-contain"
          />
        )}
      </div>
    );
  }

  // PDFs / binaries we can't render inline: a clean card, not an error.
  if (kind === "pdf") {
    return <PreviewUnavailable path={path} />;
  }

  // A text read that failed (binary / non-UTF8 / too large): same clean card.
  if (error) {
    return <PreviewUnavailable path={path} />;
  }

  const statusText =
    status === "saving" ? "saving…" : status === "saved" ? "saved" : status === "error" ? "save failed" : "";

  return (
    <div className="flex h-full flex-col">
      {editable && isDefault && !editing && (
        <div className="flex items-center gap-2 border-b border-border bg-warning/10 px-3 py-1.5 text-[11px] text-foreground/80">
          <Icon icon={Icons.skill} size={13} className="shrink-0 text-warning" />
          <span className="flex-1">
            Built-in Even skill. Edits may be overwritten when Even updates.
          </span>
          <Button variant="outline" size="sm" className="h-6 px-2 text-[11px]" onClick={() => setEditing(true)}>
            Edit anyway
          </Button>
        </div>
      )}
      <div className="flex h-6 shrink-0 items-center gap-2 border-b border-border px-3 text-[10px] text-muted-foreground">
        {/* Edit/view toggle. Files open read-only (with a live view that tracks
            agent edits); flip this on to edit + autosave. Hidden while the
            built-in-skill banner is offering its own gated "Edit anyway". */}
        {!(editable && isDefault && !editing) && (
          <button
            onClick={() => {
              setEditing((v) => !v);
              setShowDiff(false);
            }}
            title={editing ? "Switch to read-only view" : "Edit this file"}
            className={
              "rounded px-1.5 py-0.5 " +
              (editing ? "bg-accent text-foreground" : "hover:bg-accent hover:text-foreground")
            }
          >
            {editing ? "Editing" : "Edit"}
          </button>
        )}
        {repoCwd && (
          <button
            onClick={() => setShowDiff((v) => !v)}
            className={
              "rounded px-1.5 py-0.5 " +
              (showDiff ? "bg-accent text-foreground" : "hover:bg-accent hover:text-foreground")
            }
          >
            {showDiff ? "Showing diff vs HEAD" : "Show diff"}
          </button>
        )}
        {!editing && <span className="text-foreground/40">live</span>}
        <span className="ml-auto">{statusText}</span>
      </div>
      {theirs && (
        <div role="alert" className="flex items-center gap-2 border-b border-border bg-warning/10 px-3 py-1.5 text-[11px] text-foreground/80">
          <Icon icon={Icons.info} size={13} className="shrink-0 text-warning" />
          <span className="flex-1">This file was changed by someone else while you were editing. Your edits are not saved.</span>
          <Button variant="outline" size="sm" className="h-6 px-2 text-[11px]" onClick={loadTheirs}>
            Load their version
          </Button>
          <Button size="sm" className="h-6 px-2 text-[11px]" onClick={() => save(doc.current, true)}>
            Keep mine
          </Button>
        </div>
      )}
      <div className="relative min-h-0 flex-1">
        {showDiff ? (
          // keepCurrent*Model: when this editor unmounts (leaving the diff
          // view), @monaco-editor/react otherwise disposes the original/
          // modified text models BEFORE the DiffEditorWidget resets, throwing
          // "TextModel got disposed before DiffEditorWidget model got reset".
          // Keeping the models skips that out-of-order dispose.
          <DiffEditor
            height="100%"
            keepCurrentOriginalModel
            keepCurrentModifiedModel
            language={langFor(path)}
            original={head}
            modified={content}
            beforeMount={defineThemes}
            theme={dark ? "termem" : "termem-light"}
            options={{
              fontFamily: CODE_FONT,
              fontSize: 12,
              minimap: { enabled: false },
              scrollBeyondLastLine: false,
              readOnly: true,
              renderSideBySide: true,
              lineNumbers: "on",
              scrollbar: { verticalScrollbarSize: 2, horizontalScrollbarSize: 2 },
            }}
          />
        ) : !editing && kind === "csv" ? (
          <CsvTable text={content} tsv={extOf(path) === "tsv"} />
        ) : !editing && kind === "markdown" ? (
          <div className="h-full overflow-auto px-4 py-3">
            <Markdown>{content}</Markdown>
          </div>
        ) : (
          <Editor
            height="100%"
            path={path}
            language={langFor(path)}
            value={content}
            beforeMount={defineThemes}
            theme={dark ? "termem" : "termem-light"}
            onChange={onChange}
            onMount={(editor, monaco) => {
              edRef.current = editor;
              monRef.current = monaco;
              editor.addAction({
                id: "even.inlineEdit",
                label: "Edit with AI (⌘K)",
                keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyK],
                contextMenuGroupId: "navigation",
                contextMenuOrder: 0,
                run: (ed: any) => openAi(ed, monaco),
              });
            }}
            options={{
              fontFamily: CODE_FONT,
              fontSize: 12,
              minimap: { enabled: false },
              scrollBeyondLastLine: false,
              smoothScrolling: true,
              readOnly: !editing,
              lineNumbers: "on",
              renderLineHighlight: "line",
              padding: { top: 10 },
              scrollbar: { verticalScrollbarSize: 2, horizontalScrollbarSize: 2 },
            }}
          />
        )}
        {aiOpen && aiPos && (
          <div
            className={cn(
              "absolute z-30 max-w-[94%] overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-2xl",
              aiStatus === "review" ? "w-[560px]" : "w-[420px]"
            )}
            style={{ top: aiPos.top, left: aiPos.left }}
          >
            <div className="flex items-center gap-2 border-b border-border px-2.5 py-1.5 text-[11px]">
              <Icon icon={Icons.skill} size={12} className="shrink-0 text-success" />
              <span className="font-medium">Edit with AI</span>
              <div className="ml-auto flex items-center gap-1">
                {AI_AGENTS.map((a) => {
                  const info = agents.find((x) => x.id === a.id);
                  const present = info ? info.present : true;
                  return (
                    <button
                      key={a.id}
                      onClick={() => {
                        setAgentId(a.id);
                        localStorage.setItem("even.inlineEditAgent", a.id);
                        setAiError("");
                      }}
                      title={present ? a.label : `${a.label}, not installed`}
                      className={cn(
                        "flex items-center gap-1 rounded px-1.5 py-0.5",
                        agentId === a.id
                          ? "bg-accent text-foreground"
                          : "text-muted-foreground hover:text-foreground",
                        !present && "opacity-50"
                      )}
                    >
                      <AgentLogo id={a.id} size={12} />
                      {a.label}
                      {!present && " ·!"}
                    </button>
                  );
                })}
              </div>
            </div>

            {aiStatus === "review" ? (
              <>
                <div className="h-[230px] border-b border-border">
                  <DiffEditor
                    height="100%"
                    keepCurrentOriginalModel
                    keepCurrentModifiedModel
                    language={langFor(path)}
                    original={aiOriginal}
                    modified={aiResult}
                    beforeMount={defineThemes}
                    theme={dark ? "termem" : "termem-light"}
                    options={{
                      fontFamily:
                        '"MesloLGS Nerd Font Mono", "MesloLGLDZ Nerd Font", ui-monospace, monospace',
                      fontSize: 11.5,
                      minimap: { enabled: false },
                      readOnly: true,
                      renderSideBySide: false,
                      lineNumbers: "off",
                      scrollBeyondLastLine: false,
                      renderOverviewRuler: false,
                      scrollbar: { verticalScrollbarSize: 2, horizontalScrollbarSize: 2 },
                    }}
                  />
                </div>
                <div className="flex items-center gap-2 border-t border-border px-2.5 py-1.5 text-[11px]">
                  <span className="text-muted-foreground">Replace the selection with this?</span>
                  <div className="ml-auto flex gap-1.5">
                    <button
                      onClick={() => setAiStatus("input")}
                      className="rounded px-2 py-0.5 text-muted-foreground hover:text-foreground"
                    >
                      Retry
                    </button>
                    <button
                      onClick={closeAi}
                      className="rounded px-2 py-0.5 text-muted-foreground hover:text-foreground"
                    >
                      Reject
                    </button>
                    <button
                      onClick={acceptAi}
                      className="rounded bg-success/90 px-2 py-0.5 font-medium text-black hover:bg-success"
                    >
                      Accept
                    </button>
                  </div>
                </div>
              </>
            ) : (
              <>
                {aiStatus === "running" ? (
                  <div className="flex items-center gap-2.5 px-2.5 py-4 text-[12px]">
                    <span className="flex gap-1">
                      <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-success [animation-delay:-0.25s]" />
                      <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-success [animation-delay:-0.12s]" />
                      <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-success" />
                    </span>
                    <span className="text-muted-foreground">
                      {AI_AGENTS.find((a) => a.id === agentId)?.label ?? "Agent"} is thinking…
                    </span>
                  </div>
                ) : (
                  <textarea
                    autoFocus
                    value={aiInstruction}
                    onChange={(e) => setAiInstruction(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.preventDefault();
                        closeAi();
                      } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                        e.preventDefault();
                        runAi();
                      }
                    }}
                    placeholder="Describe the change…  (⌘↵ run · Esc cancel)"
                    rows={2}
                    className="w-full resize-none bg-transparent px-2.5 py-2 text-[12px] outline-none placeholder:text-muted-foreground"
                  />
                )}
                <div className="flex items-center gap-2 border-t border-border px-2.5 py-1.5 text-[11px]">
                  {aiStatus === "error" && aiError ? (
                    <span className="truncate text-destructive" title={aiError}>
                      {aiError}
                    </span>
                  ) : repoCwd ? (
                    <button
                      onClick={escalateToAgent}
                      disabled={aiStatus === "running" || !aiInstruction.trim()}
                      title="Hand this to a full agent that can edit across the whole repo"
                      className="rounded px-1 py-0.5 text-muted-foreground hover:text-foreground disabled:opacity-40"
                    >
                      ✦ Edit with agent
                    </button>
                  ) : (
                    <span className="text-muted-foreground">
                      {aiStatus === "running" ? "Working…" : "Targeted edit on the selection"}
                    </span>
                  )}
                  <div className="ml-auto flex gap-1.5">
                    <button
                      onClick={closeAi}
                      className="rounded px-2 py-0.5 text-muted-foreground hover:text-foreground"
                    >
                      Cancel
                    </button>
                    <button
                      onClick={runAi}
                      disabled={aiStatus === "running" || !aiInstruction.trim()}
                      className="rounded bg-success/90 px-2 py-0.5 font-medium text-black hover:bg-success disabled:opacity-50"
                    >
                      {aiStatus === "running" ? "Thinking…" : "Generate"}
                    </button>
                  </div>
                </div>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
