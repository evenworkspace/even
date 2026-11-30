import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Per-folder to-do lists, backed by the Rust store at ~/.even/todos.json so that
// agents (via the even control bridge) and the UI share one source of truth — an
// agent can fill the list, work it, and check items off in the same view the user
// sees. Each pinned/selected folder gets its own list; the home/no-folder case is
// keyed "~" (matching App.tsx). Mutations return the updated list; changes made
// elsewhere (another folder view, or an agent) arrive via "even-todos-changed".

export type TodoStatus = "pending" | "in_progress" | "review" | "done" | "closed";

export interface Todo {
  id: string;
  title: string;
  notes: string;
  status: TodoStatus;
  done: boolean;
  createdAt: number;
  updatedAt: number;
}

// The status lifecycle, in cycle order, with the pill styling for each. `done`
// and `closed` count as complete (title gets struck through). Tailwind palette
// colours so each status reads distinctly; `pending`/`done` use theme tokens.
export const TODO_STATUSES: TodoStatus[] = [
  "pending",
  "in_progress",
  "review",
  "done",
  "closed",
];

export const STATUS_META: Record<
  TodoStatus,
  { label: string; short: string; pill: string }
> = {
  pending: {
    label: "Pending",
    short: "Todo",
    pill: "bg-muted text-muted-foreground border-border",
  },
  in_progress: {
    label: "In progress",
    short: "Doing",
    pill: "bg-amber-500/15 text-amber-400 border-amber-500/30",
  },
  review: {
    label: "Review",
    short: "Review",
    pill: "bg-violet-500/15 text-violet-300 border-violet-500/30",
  },
  done: {
    label: "Done",
    short: "Done",
    pill: "bg-primary/15 text-primary border-primary/30",
  },
  closed: {
    label: "Closed",
    short: "Closed",
    pill: "bg-slate-500/15 text-slate-400 border-slate-500/30",
  },
};

export const isComplete = (s: TodoStatus) => s === "done" || s === "closed";
export const nextStatus = (s: TodoStatus): TodoStatus =>
  TODO_STATUSES[(TODO_STATUSES.indexOf(s) + 1) % TODO_STATUSES.length];

// One-time migration of the pre-Rust localStorage store into the backend, so beta
// users keep their lists. `even.todos.v1` is the current key (itself migrated from
// the older `termem.todos.v1`); we hand whichever exists to the backend, which
// only fills folders it doesn't already have, then leave localStorage as a backup.
const LEGACY_KEY = "even.todos.v1";
const OLDER_KEY = "termem.todos.v1";
const MIGRATED_FLAG = "even.todos.migrated.v1";

let migration: Promise<void> | null = null;
function ensureMigrated(): Promise<void> {
  if (!migration) {
    migration = (async () => {
      try {
        if (localStorage.getItem(MIGRATED_FLAG)) return;
        const raw = localStorage.getItem(LEGACY_KEY) ?? localStorage.getItem(OLDER_KEY);
        if (raw) await invoke("todos_import_legacy", { json: raw });
        localStorage.setItem(MIGRATED_FLAG, "1");
      } catch {
        /* best-effort: a failed migration just leaves the backend empty */
      }
    })();
  }
  return migration;
}

export function useTodos(folder?: string) {
  const key = folder ?? "~";
  const [todos, setTodos] = useState<Todo[]>([]);
  // Mirror the active folder in a ref so the stable callbacks below always target
  // the current folder without being re-created on every switch.
  const keyRef = useRef(key);
  keyRef.current = key;

  // Apply a backend response only if it is still for the CURRENT folder. A
  // folder switch does not cancel the previous folder's in-flight todos_list;
  // without this guard a slow response for folder A lands after folder B's and
  // B displays A's list (and A looks empty) — the cross-folder bleed bug.
  const applyFor = useCallback((k: string) => (list: Todo[]) => {
    if (keyRef.current === k) setTodos(list);
  }, []);

  const refresh = useCallback(() => {
    void invoke<Todo[]>("todos_list", { folder: key })
      .then(applyFor(key))
      .catch(() => {});
  }, [key, applyFor]);

  // Load this folder's list (after the one-time migration completes). Clear
  // immediately on switch so the previous folder's items are never shown under
  // the new folder while its own list loads.
  useEffect(() => {
    let alive = true;
    setTodos([]);
    void ensureMigrated().finally(() => {
      if (alive) refresh();
    });
    return () => {
      alive = false;
    };
  }, [refresh]);

  // Reflect changes that touch THIS folder, wherever they came from.
  useEffect(() => {
    const un = listen<{ folder: string }>("even-todos-changed", (e) => {
      if (e.payload?.folder === keyRef.current) refresh();
    });
    return () => {
      void un.then((f) => f());
    };
  }, [refresh]);

  const add = useCallback((title: string) => {
    const t = title.trim();
    if (!t) return;
    const k = keyRef.current;
    void invoke<Todo[]>("todos_add", { folder: k, title: t })
      .then(applyFor(k))
      .catch(() => {});
  }, [applyFor]);

  const update = useCallback(
    (id: string, patch: Partial<Pick<Todo, "title" | "notes" | "done" | "status">>) => {
      const k = keyRef.current;
      void invoke<Todo[]>("todos_update", {
        folder: k,
        id,
        title: patch.title ?? null,
        notes: patch.notes ?? null,
        done: patch.done ?? null,
        status: patch.status ?? null,
      })
        .then(applyFor(k))
        .catch(() => {});
    },
    [applyFor]
  );

  const toggle = useCallback((id: string) => {
    const k = keyRef.current;
    void invoke<Todo[]>("todos_toggle", { folder: k, id })
      .then(applyFor(k))
      .catch(() => {});
  }, [applyFor]);

  const remove = useCallback((id: string) => {
    const k = keyRef.current;
    void invoke<Todo[]>("todos_remove", { folder: k, id })
      .then(applyFor(k))
      .catch(() => {});
  }, [applyFor]);

  return { todos, add, toggle, remove, update };
}
