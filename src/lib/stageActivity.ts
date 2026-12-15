// Even's own rows in the assistant chat, as stage items: routine runs, the
// lines about a restart or a skipped run, and the files the assistant sent
// (src/components/stage/ActivityView.tsx and the phone's stage-view.js).
// What the assistant did is a sentence (workSentence.ts), and background
// jobs are in the bar above the message box (workTray.ts).
//
// The activity kind is internal: these builders are the only way to make
// one. parseStageItem (and the phone's parser) refuse it from a reply.
// Pure data, no DOM, no Tauri.

import type { ChatMessage } from "@/lib/agentChat";
import type { RoutineRun } from "@/lib/assistantDisplay";
import type { SentFile } from "@/lib/sentFiles";
import { humanSize } from "@/lib/sentFiles";
import type { StageItem } from "@/lib/stage";

/** What an activity row is about. Picks its icon. */
export type ActivityIcon =
  | "routine"
  | "finished"
  | "failed"
  | "stopped"
  | "memory"
  | "resume"
  | "skip";

/** running: working now (spinner). queued: waiting its turn. */
export type ActivityState = "running" | "queued" | "done" | "failed" | "stopped" | "idle";

export type StageActivity = {
  icon: ActivityIcon;
  state: ActivityState;
  /** One line after the title: what is happening or how it ended. */
  status: string;
  /** A clock time, already formatted. */
  time: string;
  /** It wants the user (asked a question, sent a notice). */
  attention: boolean;
  /** The title is a sentence worth reading whole: wrap, don't truncate. */
  wrap: boolean;
};

export type ActivityItem = { id: string; kind: "activity"; title: string; activity: StageActivity };

function clip(s: string, max: number): string {
  const t = s.replace(/\s+/g, " ").trim();
  return t.length > max ? `${t.slice(0, max - 1)}…` : t;
}

function activity(partial: Partial<StageActivity> & Pick<StageActivity, "icon" | "state">): StageActivity {
  return { status: "", time: "", attention: false, wrap: false, ...partial };
}

export const clock = (ts?: number) => (ts ? new Date(ts).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }) : "");

/** A routine run folded into one row. Its transcript is the row's body. */
export function routineItem(run: RoutineRun): ActivityItem {
  const working = run.running || !!run.queued;
  const status = run.queued
    ? "Waiting for another routine"
    : run.running
      ? "Running in the background"
      : run.summary || (run.replies.length ? "Done" : "Waiting to run");
  return {
    id: `routine:${run.id}`,
    kind: "activity",
    title: `Routine: ${run.name}`,
    activity: activity({
      icon: "routine",
      state: run.queued ? "queued" : run.running ? "running" : run.replies.length ? "done" : "idle",
      status,
      time: clock(run.ts),
      attention: run.needsYou && !working,
    }),
  };
}

function noticeIcon(n: NonNullable<ChatMessage["notice"]>): ActivityIcon {
  if (n.kind === "memory") return "memory";
  if (n.kind === "resume") return n.status === "resumed" ? "resume" : "stopped";
  if (n.kind === "skip") return "skip";
  if (n.kind === "compact") return "memory";
  return n.status === "finished" ? "finished" : n.status === "failed" ? "failed" : "stopped";
}

/** A background task that ended, work picked up after a restart, a skipped
 *  routine, or the memory tidy, as one row. Null for a plain message. */
export function noticeItem(m: Pick<ChatMessage, "id" | "notice" | "parts">): ActivityItem | null {
  const n = m.notice;
  if (!n) return null;
  const text = m.parts.map((p) => (p.type === "text" ? p.text : "")).join("").trim();
  const icon = noticeIcon(n);
  return {
    id: `notice:${m.id}`,
    kind: "activity",
    title: text || n.description || "Background task",
    activity: activity({
      icon,
      state: icon === "failed" ? "failed" : icon === "stopped" ? "stopped" : "done",
      status: n.summary ? clip(n.summary, 200) : "",
      wrap: n.kind === "memory",
    }),
  };
}

// ---------- files the assistant sent ----------

const KIND_LABEL: Record<SentFile["kind"], string> = {
  image: "Image",
  video: "Video",
  audio: "Audio",
  pdf: "PDF",
  file: "File",
};

export function sentFileLabel(f: SentFile): string {
  return `${KIND_LABEL[f.kind]}, ${humanSize(f.size)}`;
}

/** The stage items for sent files. Each image with a preview is an image
 *  item; the rest (and images without one) share one list item. `previews`:
 *  id -> data url, null when there is none, absent while it loads (an image
 *  still loading is left out until it arrives). `fileIds` lines up with the
 *  list's rows, so a row can open or reveal its file. */
export function sentFileItems(
  scope: string,
  files: SentFile[],
  previews: ReadonlyMap<string, string | null>,
): { images: { item: StageItem; file: SentFile }[]; list: StageItem | null; fileIds: string[] } {
  const images: { item: StageItem; file: SentFile }[] = [];
  const rows: SentFile[] = [];
  for (const f of files) {
    const p = previews.get(f.id);
    if (f.kind === "image" && typeof p === "string") {
      images.push({
        file: f,
        item: { id: `file:${f.id}`, kind: "image", title: f.name, image: { images: [{ src: p, alt: f.name, caption: f.name }] } },
      });
    } else if (f.kind === "image" && p === undefined) {
      continue;
    } else {
      rows.push(f);
    }
  }
  const list: StageItem | null = rows.length
    ? {
        id: `files:${scope}`,
        kind: "list",
        title: rows.length === 1 ? "1 file" : `${rows.length} files`,
        list: {
          items: rows.map((f) => ({
            title: f.name,
            subtitle: sentFileLabel(f),
            image: previews.get(f.id) ?? "",
            url: "",
            meta: "",
          })),
        },
      }
    : null;
  return { images, list, fileIds: rows.map((f) => f.id) };
}
