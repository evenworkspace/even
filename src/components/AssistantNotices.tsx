// In-app notices from the assistant (ea_notify). The OS banner only carries
// text (it names attached files, but a click cannot open them), so Even shows
// the notice here too, in the stage look, with each file as a stage item:
// click to open, folder button to show it in Finder/Explorer. Notices with
// files stay up longer; hovering keeps one up.

import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Icon, Icons } from "@/components/icons";
import { SentFilesStage } from "@/components/stage/SentFilesStage";
import { StageActions } from "@/components/stage/ActivityView";
import { useOverlay } from "@/lib/overlay";
import { parseSentFiles, type SentFile } from "@/lib/sentFiles";

type Notice = { key: number; title: string; text: string; urgency: string; files: SentFile[] };

const MAX_SHOWN = 3;
const STAY_MS = 10_000;
const STAY_FILES_MS = 30_000;

/** The `ea-notify` event payload, made safe to render. */
export function toNotice(key: number, p: unknown): Notice | null {
  if (!p || typeof p !== "object") return null;
  const r = p as Record<string, unknown>;
  const files = Array.isArray(r.files)
    ? parseSentFiles(`even-attachments: ${JSON.stringify(r.files)}`)
    : [];
  const text = typeof r.text === "string" ? r.text : "";
  if (!text.trim() && !files.length) return null;
  return {
    key,
    title: typeof r.title === "string" && r.title ? r.title : "Your assistant",
    text,
    urgency: typeof r.urgency === "string" ? r.urgency : "normal",
    files,
  };
}

function NoticeCard({ n, onClose }: { n: Notice; onClose: () => void }) {
  const [hover, setHover] = useState(false);
  // The parent re-renders on every new notice; keep the timer steady.
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (hover) return;
    const t = setTimeout(() => close.current(), n.files.length ? STAY_FILES_MS : STAY_MS);
    return () => clearTimeout(t);
  }, [hover, n.files.length]);
  return (
    <div
      data-even-ui="ea-notice"
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      className="pointer-events-auto w-80 overflow-hidden rounded-lg border border-border bg-popover text-[13px] text-foreground shadow-2xl duration-200 animate-in fade-in-0 slide-in-from-right-2"
    >
      <div className="flex h-9 items-center gap-2 border-b border-border pl-3 pr-1">
        <Icon icon={Icons.assistant} size={14} className="shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1 truncate font-medium">{n.title}</div>
        <StageActions actions={[{ key: "dismiss", label: "Dismiss", icon: Icons.close, onClick: onClose }]} />
      </div>
      {(n.text || n.files.length > 0) && (
        <div className="px-3 py-2">
          {n.text && <div className="line-clamp-4 whitespace-pre-line text-muted-foreground">{n.text}</div>}
          <SentFilesStage files={n.files} scope={`notice-${n.key}`} className="mb-0 max-w-none" />
        </div>
      )}
    </div>
  );
}

export function AssistantNotices() {
  const [items, setItems] = useState<Notice[]>([]);
  const ref = useRef<HTMLDivElement | null>(null);
  useOverlay(items.length > 0, ref);
  useEffect(() => {
    let key = 0;
    const un = listen("ea-notify", (e) => {
      const n = toNotice(++key, e.payload);
      // Quiet notices without files stay out of the way.
      if (n && (n.urgency !== "low" || n.files.length)) setItems((cur) => [...cur, n].slice(-MAX_SHOWN));
    });
    return () => {
      void un.then((f) => f());
    };
  }, []);
  if (!items.length) return null;
  return (
    <div ref={ref} className="pointer-events-none fixed right-4 top-14 z-50 flex flex-col gap-2">
      {items.map((n) => (
        <NoticeCard key={n.key} n={n} onClose={() => setItems((cur) => cur.filter((x) => x.key !== n.key))} />
      ))}
    </div>
  );
}
