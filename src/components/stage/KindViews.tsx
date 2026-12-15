// The smaller stage kinds: rich text, code, metric tiles, checklists,
// progress, timelines, lists, diffs, forms, link previews, and web embeds.

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { BundledLanguage } from "shiki";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { MessageResponse } from "@/components/ai-elements/message";
import { highlightCode } from "@/components/ai-elements/code-block";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import {
  APP_SANDBOX,
  formInitial,
  formMessage,
  checklistMessage,
  formMissing,
  type StageChecklist,
  type StageCode,
  type StageDiff,
  type StageDoc,
  type StageEmbed,
  type StageForm,
  type StageLink,
  type StageList,
  type StageProgress,
  type StageStat,
  type StageStats,
  type StageTimeline,
} from "@/lib/stage";
import { checklistProgress, deltaTone, diffCounts, hostOf, lineDiff, sparkPoints } from "@/lib/stageView";
import { cn } from "@/lib/utils";
import { StageImg } from "./MediaViews";
import { postTheme, usePostTheme, useStageTheme } from "./useStageTheme";

/* ---------- doc ---------- */

export function DocView({ doc, tall }: { doc: StageDoc; tall?: boolean }) {
  return (
    <div className={cn("min-w-0 text-[13.5px] text-foreground", tall && "mx-auto max-w-[68ch] py-1")}>
      <MessageResponse>{doc.markdown}</MessageResponse>
    </div>
  );
}

/* ---------- code ---------- */

const LANG_ALIAS: Record<string, string> = {
  js: "javascript",
  jsx: "jsx",
  ts: "typescript",
  tsx: "tsx",
  py: "python",
  rb: "ruby",
  rs: "rust",
  sh: "bash",
  shell: "bash",
  zsh: "bash",
  yml: "yaml",
  md: "markdown",
  kt: "kotlin",
  cs: "csharp",
  "c++": "cpp",
  golang: "go",
  plain: "text",
  plaintext: "text",
  txt: "text",
};

/** The shiki name for a language the block gave, or text when unsure. */
export function shikiLanguage(lang: string): string {
  const l = lang.trim().toLowerCase();
  if (!l) return "text";
  return LANG_ALIAS[l] ?? l;
}

function useHighlight(text: string, language: string): [string, string] | null {
  const [html, setHtml] = useState<[string, string] | null>(null);
  useEffect(() => {
    let dead = false;
    setHtml(null);
    const lang = shikiLanguage(language);
    highlightCode(text, lang as BundledLanguage)
      .catch(() => highlightCode(text, "text" as BundledLanguage))
      .then((pair) => {
        if (!dead) setHtml([pair[0], pair[1]]);
      })
      .catch(() => {});
    return () => {
      dead = true;
    };
  }, [text, language]);
  return html;
}

const GHOST_SM = "h-7 shrink-0 gap-1 px-1.5 text-[12px] text-muted-foreground hover:bg-muted hover:text-foreground";

function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const t = window.setTimeout(() => setDone(false), 1500);
    return () => window.clearTimeout(t);
  }, [done]);
  return (
    <Button
      variant="ghost"
      size="sm"
      aria-label={done ? "Copied" : label}
      title={done ? "Copied" : label}
      onClick={() => {
        void navigator.clipboard?.writeText(text).then(
          () => setDone(true),
          () => {},
        );
      }}
      className={GHOST_SM}
    >
      <Icon icon={done ? Icons.check : Icons.copy} size={13} />
      {done ? "Copied" : label}
    </Button>
  );
}

const PRE = "overflow-auto [&>pre]:m-0 [&>pre]:!bg-transparent [&>pre]:p-3 [&_code]:text-[13px] [&_code]:leading-6 [&_code]:[font-family:var(--ui-font-mono)]";

export function CodeView({ code, tall }: { code: StageCode; tall?: boolean }) {
  const html = useHighlight(code.text, code.language);
  const lines = code.text.split("\n").length;
  return (
    <div className="min-w-0 overflow-hidden rounded-lg border border-border bg-card">
      <div className="flex h-8 items-center gap-2 border-b border-border pl-3 pr-1 text-[12px] text-muted-foreground">
        <span className="min-w-0 flex-1 truncate">{code.path || code.language || "Code"}</span>
        {code.path && code.language && <span className="shrink-0">{code.language}</span>}
        <span className="shrink-0 tabular-nums">{`${lines} ${lines === 1 ? "line" : "lines"}`}</span>
        <CopyButton text={code.text} />
      </div>
      <div className={cn(!tall && "max-h-[420px] overflow-auto")}>
        {html ? (
          <>
            <div className={cn(PRE, "dark:hidden")} dangerouslySetInnerHTML={{ __html: html[0] }} />
            <div className={cn(PRE, "hidden dark:block")} dangerouslySetInnerHTML={{ __html: html[1] }} />
          </>
        ) : (
          <pre className="m-0 overflow-auto p-3 text-[13px] leading-6 text-foreground [font-family:var(--ui-font-mono)]">{code.text}</pre>
        )}
      </div>
    </div>
  );
}

/* ---------- stats ---------- */

function Sparkline({ values, tone }: { values: number[]; tone: string }) {
  const [hover, setHover] = useState(-1);
  const w = 60;
  const h = 22;
  const pts = sparkPoints(values, w, h);
  const coords = pts.split(" ").map((p) => p.split(",").map(Number));
  return (
    <span className="relative inline-flex items-center">
      <svg
        width={w}
        height={h}
        className="block overflow-visible"
        aria-hidden
        onPointerMove={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          const i = Math.round(((e.clientX - r.left) / r.width) * (values.length - 1));
          setHover(Math.max(0, Math.min(values.length - 1, i)));
        }}
        onPointerLeave={() => setHover(-1)}
      >
        <polyline points={pts} fill="none" stroke={tone} strokeWidth={1.5} strokeLinejoin="round" strokeLinecap="round" />
        {hover >= 0 && coords[hover] && <circle cx={coords[hover][0]} cy={coords[hover][1]} r={2.5} fill={tone} />}
      </svg>
      {hover >= 0 && (
        <span className="pointer-events-none absolute -top-5 left-1/2 -translate-x-1/2 rounded border border-border bg-popover px-1 text-[11px] tabular-nums text-popover-foreground shadow-sm">
          {values[hover].toLocaleString("en-US")}
        </span>
      )}
    </span>
  );
}

function StatTile({ stat }: { stat: StageStat }) {
  const tone = deltaTone(stat.trend, stat.good);
  const color = tone === "good" ? "var(--success)" : tone === "bad" ? "var(--destructive)" : "var(--muted-foreground)";
  return (
    <div className="flex min-w-[10rem] flex-1 flex-col gap-0.5 bg-background px-3.5 py-2.5 transition-colors hover:bg-muted" title={stat.hint || undefined}>
      <div className="truncate text-[12px] text-muted-foreground">{stat.label}</div>
      <div className="flex flex-wrap items-end justify-between gap-x-2">
        <div className="shrink-0 whitespace-nowrap text-[20px] font-semibold tabular-nums leading-7 tracking-tight text-foreground">{stat.value}</div>
        {stat.spark.length > 1 && <Sparkline values={stat.spark} tone={color} />}
      </div>
      {(stat.delta || stat.hint) && (
        <div className="flex items-center gap-1 text-[12px]">
          {stat.delta && (
            <span className="flex items-center gap-0.5 tabular-nums" style={{ color }}>
              {stat.trend === "up" && <Icon icon={Icons.external} size={12} />}
              {stat.trend === "down" && <Icon icon={Icons.external} size={12} className="rotate-90" />}
              {stat.delta}
            </span>
          )}
          {stat.hint && <span className="truncate text-muted-foreground">{stat.hint}</span>}
        </div>
      )}
    </div>
  );
}

export function StatsView({ stats }: { stats: StageStats }) {
  return (
    // The border colour shows through the 1px gaps, so tiles that wrap onto
    // a second row keep their dividers.
    <div className="flex flex-wrap gap-px overflow-hidden rounded-lg border border-border bg-border">
      {stats.items.map((s, i) => (
        <StatTile key={`${s.label}-${i}`} stat={s} />
      ))}
    </div>
  );
}

/* ---------- checklist and progress ---------- */

function Bar({ pct, className }: { pct: number; className?: string }) {
  return (
    <div className={cn("h-1.5 w-full overflow-hidden rounded-full bg-muted", className)}>
      <div
        className="h-full rounded-full bg-foreground/80 transition-[width] duration-300 motion-reduce:transition-none"
        style={{ width: `${Math.max(0, Math.min(100, pct))}%` }}
      />
    </div>
  );
}

export function ChecklistView({
  checklist,
  title = "",
  onSend,
}: {
  checklist: StageChecklist;
  title?: string;
  /** When set, items are tickable: a tick flips the item here and sends the
   *  user's message; the assistant's next card is the source of truth. */
  onSend?: (text: string) => void;
}) {
  const [flipped, setFlipped] = useState<Record<number, boolean>>({});
  useEffect(() => setFlipped({}), [checklist]);
  const items = checklist.items.map((it, i) => (i in flipped ? { ...it, done: flipped[i] } : it));
  const p = checklistProgress(items);
  return (
    <div className="min-w-0">
      <div className="mb-2 flex items-center gap-3">
        <Bar pct={p.pct} />
        <span className="shrink-0 text-[12px] tabular-nums text-muted-foreground">{`${p.done} of ${p.total} done`}</span>
      </div>
      <ul className="flex flex-col">
        {items.map((it, i) => (
          <li
            key={i}
            className={cn(
              "flex items-start gap-2 rounded-md px-1.5 py-1 text-[13.5px] transition-colors hover:bg-muted/60",
              onSend && "cursor-pointer select-none",
            )}
            role={onSend ? "checkbox" : undefined}
            aria-checked={onSend ? it.done : undefined}
            tabIndex={onSend ? 0 : undefined}
            onClick={
              onSend
                ? () => {
                    setFlipped((f) => ({ ...f, [i]: !it.done }));
                    onSend(checklistMessage(title, it.text, !it.done));
                  }
                : undefined
            }
            onKeyDown={
              onSend
                ? (e) => {
                    if (e.key !== " " && e.key !== "Enter") return;
                    e.preventDefault();
                    setFlipped((f) => ({ ...f, [i]: !it.done }));
                    onSend(checklistMessage(title, it.text, !it.done));
                  }
                : undefined
            }
          >
            <span
              className={cn(
                "mt-[3px] flex h-4 w-4 shrink-0 items-center justify-center rounded-full border",
                it.done ? "border-foreground/80 bg-foreground/80 text-background" : "border-muted-foreground/50",
              )}
              aria-hidden
            >
              {it.done && <Icon icon={Icons.check} size={11} strokeWidth={2.5} />}
            </span>
            <span className={cn("min-w-0 flex-1 leading-6", it.done ? "text-muted-foreground line-through" : "text-foreground")}>
              <span className="sr-only">{it.done ? "Done: " : "To do: "}</span>
              {it.text}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ProgressView({ progress }: { progress: StageProgress }) {
  return (
    <ul className="flex flex-col gap-2.5">
      {progress.items.map((it, i) => {
        const pct = (it.value / it.max) * 100;
        return (
          <li key={i} className="group" title={`${Math.round(pct)}%`}>
            <div className="mb-1 flex items-baseline gap-2 text-[13px]">
              <span className="min-w-0 flex-1 truncate text-foreground">{it.label}</span>
              <span className="shrink-0 tabular-nums text-muted-foreground group-hover:text-foreground">
                {it.max === 100 ? `${Math.round(it.value)}%` : `${it.value.toLocaleString("en-US")} of ${it.max.toLocaleString("en-US")}`}
              </span>
            </div>
            <Bar pct={pct} />
          </li>
        );
      })}
    </ul>
  );
}

/* ---------- timeline ---------- */

export function TimelineView({ timeline }: { timeline: StageTimeline }) {
  const [active, setActive] = useState(-1);
  return (
    <ol className="relative ml-1.5 flex flex-col border-l border-border">
      {timeline.events.map((e, i) => (
        <li
          key={i}
          className="relative py-1.5 pl-4"
          onPointerEnter={() => setActive(i)}
          onPointerLeave={() => setActive(-1)}
        >
          <span
            className={cn(
              "absolute -left-[5px] top-[13px] h-[9px] w-[9px] rounded-full border-2 border-background transition-colors",
              active === i ? "bg-foreground" : "bg-muted-foreground/60",
            )}
            aria-hidden
          />
          <div className={cn("rounded-md px-2 py-1 transition-colors", active === i && "bg-muted/60")}>
            {e.date && <div className="text-[12px] tabular-nums text-muted-foreground">{e.date}</div>}
            <div className="text-[13.5px] font-medium text-foreground">{e.title}</div>
            {e.text && <p className="mt-0.5 text-[13px] leading-6 text-muted-foreground">{e.text}</p>}
          </div>
        </li>
      ))}
    </ol>
  );
}

/* ---------- list ---------- */

function Row({
  url,
  onClick,
  title,
  children,
  className,
}: {
  url: string;
  onClick?: () => void;
  title?: string;
  children: ReactNode;
  className: string;
}) {
  if (onClick) {
    return (
      <button type="button" onClick={onClick} title={title} className={cn(className, "w-full text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/50")}>
        {children}
      </button>
    );
  }
  if (!url) return <div className={className}>{children}</div>;
  return (
    <a
      href={url}
      onClick={(e) => {
        e.preventDefault();
        openInEvenBrowser(url);
      }}
      className={cn(className, "cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50")}
    >
      {children}
    </a>
  );
}

/** `onRow` makes each row a button (Even's own lists: a file opens);
 *  `rowEnd` adds controls at a row's end, outside that button. */
export function ListView({
  list,
  onRow,
  rowTitle,
  rowEnd,
}: {
  list: StageList;
  onRow?: (index: number) => void;
  rowTitle?: (index: number) => string;
  rowEnd?: (index: number) => ReactNode;
}) {
  return (
    <ul className="flex flex-col overflow-hidden rounded-lg border border-border">
      {list.items.map((it, i) => (
        <li key={i} className="flex items-center border-b border-border last:border-0">
          <Row
            url={it.url}
            onClick={onRow ? () => onRow(i) : undefined}
            title={rowTitle?.(i)}
            className="group flex min-w-0 flex-1 items-center gap-3 px-3 py-2 transition-colors hover:bg-muted/60"
          >
            {it.image && <StageImg src={it.image} alt="" className="h-10 w-10 shrink-0 rounded-md border border-border object-cover" />}
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] text-foreground">{it.title}</div>
              {it.subtitle && <div className="line-clamp-2 text-[12.5px] leading-5 text-muted-foreground">{it.subtitle}</div>}
            </div>
            {it.meta && <span className="shrink-0 text-[12px] tabular-nums text-muted-foreground">{it.meta}</span>}
            {it.url && (
              <Icon
                icon={Icons.external}
                size={13}
                className="shrink-0 text-muted-foreground opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100"
              />
            )}
          </Row>
          {rowEnd && <div className="shrink-0 pr-1.5">{rowEnd(i)}</div>}
        </li>
      ))}
    </ul>
  );
}

/* ---------- diff ---------- */

export function DiffView({ diff, tall }: { diff: StageDiff; tall?: boolean }) {
  const lines = useMemo(() => lineDiff(diff.before, diff.after), [diff.before, diff.after]);
  const counts = diffCounts(lines);
  const [showSame, setShowSame] = useState(true);
  const shown = showSame ? lines : lines.filter((l) => l.type !== "same");
  return (
    <div className="min-w-0 overflow-hidden rounded-lg border border-border bg-card">
      <div className="flex h-8 items-center gap-3 border-b border-border pl-3 pr-1 text-[12px]">
        <span className="tabular-nums text-[var(--success)]">{`+${counts.added}`}</span>
        <span className="tabular-nums text-destructive">{`−${counts.removed}`}</span>
        {diff.language && <span className="text-muted-foreground">{diff.language}</span>}
        <span className="flex-1" />
        <Button variant="ghost" size="sm" aria-pressed={!showSame} onClick={() => setShowSame((v) => !v)} className={GHOST_SM}>
          {showSame ? "Changes only" : "Show all lines"}
        </Button>
        <CopyButton text={diff.after} label="Copy after" />
      </div>
      <div className={cn("overflow-auto", !tall && "max-h-[420px]")}>
        <table className="w-full border-collapse text-[12.5px] leading-5 [font-family:var(--ui-font-mono)]">
          <tbody>
            {shown.map((l, i) => (
              <tr
                key={i}
                className={cn(
                  "transition-colors hover:brightness-95 dark:hover:brightness-125",
                  l.type === "add" && "bg-[color-mix(in_srgb,var(--success)_12%,transparent)]",
                  l.type === "del" && "bg-[color-mix(in_srgb,var(--destructive)_12%,transparent)]",
                  l.type === "same" && "hover:bg-muted/50",
                )}
              >
                <td className="w-10 select-none px-2 text-right align-top tabular-nums text-muted-foreground/70">{l.a ?? ""}</td>
                <td className="w-10 select-none px-2 text-right align-top tabular-nums text-muted-foreground/70">{l.b ?? ""}</td>
                <td
                  className={cn(
                    "w-4 select-none text-center align-top",
                    l.type === "add" && "text-[var(--success)]",
                    l.type === "del" && "text-destructive",
                  )}
                >
                  {l.type === "add" ? "+" : l.type === "del" ? "−" : ""}
                </td>
                <td className="whitespace-pre-wrap break-all pr-3 align-top text-foreground">{l.text || " "}</td>
              </tr>
            ))}
            {!shown.length && (
              <tr>
                <td colSpan={4} className="px-3 py-3 text-center text-muted-foreground [font-family:var(--ui-font-sans)]">
                  No changes.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}

/* ---------- form ---------- */

const FIELD =
  "w-full rounded-md border border-border bg-transparent px-2.5 py-1.5 text-[13px] text-foreground outline-none placeholder:text-muted-foreground focus-visible:border-ring disabled:opacity-60";

/** Submit sends the answers as the user's message. It never acts. */
export function FormView({ form, title, onSubmit }: { form: StageForm; title: string; onSubmit: (text: string) => void }) {
  const [values, setValues] = useState<Record<string, string>>(() => formInitial(form));
  const [sent, setSent] = useState(false);
  const [tried, setTried] = useState(false);
  const missing = formMissing(form, values);
  const set = (name: string, v: string) => setValues((prev) => ({ ...prev, [name]: v }));
  return (
    <form
      className="rounded-xl border border-border bg-card px-3.5 py-3"
      data-even-private="as-user"
      onSubmit={(e) => {
        e.preventDefault();
        setTried(true);
        if (sent || missing.length) return;
        setSent(true);
        onSubmit(formMessage(title, form, values));
      }}
    >
      <div className="text-[14px] font-medium text-foreground">{title}</div>
      <div className="mt-2.5 flex flex-col gap-2.5">
        {form.fields.map((f) => {
          const id = `stage-form-${f.name}`;
          const bad = tried && missing.includes(f.name);
          if (f.type === "checkbox") {
            return (
              <label key={f.name} htmlFor={id} className="flex items-center gap-2 text-[13px] text-foreground">
                <input
                  id={id}
                  type="checkbox"
                  disabled={sent}
                  checked={values[f.name] === "true"}
                  onChange={(e) => set(f.name, e.target.checked ? "true" : "")}
                  className="h-3.5 w-3.5 accent-[var(--foreground)]"
                />
                {f.label}
                {f.required && <span className="text-muted-foreground">(required)</span>}
              </label>
            );
          }
          return (
            <div key={f.name} className="flex flex-col gap-1">
              <label htmlFor={id} className="text-[12.5px] text-muted-foreground">
                {f.label}
                {f.required && <span aria-hidden> *</span>}
              </label>
              {f.type === "textarea" ? (
                <textarea
                  id={id}
                  rows={3}
                  disabled={sent}
                  value={values[f.name] ?? ""}
                  placeholder={f.placeholder}
                  required={f.required}
                  aria-invalid={bad || undefined}
                  onChange={(e) => set(f.name, e.target.value)}
                  className={cn(FIELD, "resize-y", bad && "border-destructive")}
                />
              ) : f.type === "select" ? (
                <select
                  id={id}
                  disabled={sent}
                  value={values[f.name] ?? ""}
                  required={f.required}
                  aria-invalid={bad || undefined}
                  onChange={(e) => set(f.name, e.target.value)}
                  className={cn(FIELD, bad && "border-destructive")}
                >
                  <option value="">{f.placeholder || "Choose"}</option>
                  {f.options.map((o) => (
                    <option key={o} value={o}>
                      {o}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  id={id}
                  type={f.type}
                  disabled={sent}
                  value={values[f.name] ?? ""}
                  placeholder={f.placeholder}
                  required={f.required}
                  aria-invalid={bad || undefined}
                  onChange={(e) => set(f.name, e.target.value)}
                  className={cn(FIELD, bad && "border-destructive")}
                />
              )}
            </div>
          );
        })}
      </div>
      <div className="mt-3 flex items-center gap-3">
        <Button type="submit" size="sm" disabled={sent} className="text-[13px]">
          {form.submit}
        </Button>
        {sent && <span className="text-[12.5px] text-muted-foreground">Sent</span>}
        {!sent && tried && missing.length > 0 && <span className="text-[12.5px] text-destructive">Fill in the required fields.</span>}
      </div>
    </form>
  );
}

/* ---------- link and embed ---------- */

export function LinkView({ link }: { link: StageLink }) {
  const host = hostOf(link.url);
  return (
    <Row
      url={link.url}
      className="group flex min-w-0 items-stretch gap-3 overflow-hidden rounded-lg border border-border p-2.5 transition-colors hover:bg-muted/60"
    >
      {link.image && <StageImg src={link.image} alt="" className="h-16 w-24 shrink-0 rounded-md border border-border object-cover" />}
      <div className="flex min-w-0 flex-1 flex-col justify-center">
        <div className="truncate text-[13.5px] font-medium text-foreground">{link.title || host || link.url}</div>
        {link.description && <div className="line-clamp-2 text-[12.5px] leading-5 text-muted-foreground">{link.description}</div>}
        <div className="mt-0.5 flex items-center gap-1 text-[12px] text-muted-foreground">
          <Icon icon={Icons.globe} size={12} className="shrink-0" />
          <span className="truncate">{host}</span>
          <Icon icon={Icons.external} size={12} className="shrink-0 opacity-0 transition-opacity group-hover:opacity-100" />
        </div>
      </div>
    </Row>
  );
}

/** A web page in a sandboxed frame: scripts run, but the page is its own
 *  opaque origin and cannot reach Even. The same rule as an app. */
export function EmbedView({ embed, title, onPin }: { embed: StageEmbed; title: string; onPin: () => void }) {
  const host = hostOf(embed.url);
  // Another site cannot be restyled from here. It is told the theme (on load
  // and on every change) and may follow it; otherwise it keeps its own look.
  const theme = useStageTheme();
  const frame = useRef<HTMLIFrameElement>(null);
  const latest = useRef(theme);
  latest.current = theme;
  usePostTheme(frame, theme);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex h-8 shrink-0 items-center gap-1.5 border-b border-border px-3 text-[12px] text-muted-foreground">
        <Icon icon={Icons.globe} size={12} className="shrink-0" />
        <span className="min-w-0 flex-1 truncate">{host}</span>
        <Button variant="ghost" size="sm" onClick={() => openInEvenBrowser(embed.url)} className={GHOST_SM}>
          Open in browser
          <Icon icon={Icons.external} size={12} />
        </Button>
      </div>
      <iframe
        ref={frame}
        title={title}
        src={embed.url}
        onLoad={() => postTheme(frame.current, latest.current)}
        sandbox={APP_SANDBOX}
        referrerPolicy="no-referrer"
        onPointerDown={onPin}
        // Another site cannot take the Even theme; it gets the plain page
        // canvas it was designed on, whatever mode Even is in.
        style={{ colorScheme: "light", background: "Canvas" }}
        className="min-h-[420px] w-full flex-1 border-0"
      />
    </div>
  );
}
