import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/utils";
import { Icon, Icons } from "@/components/icons";
import { Markdown } from "@/components/Markdown";
import { useOverlay } from "@/lib/overlay";
import {
  useTodos,
  type Todo,
  type TodoStatus,
  STATUS_META,
  TODO_STATUSES,
  isComplete,
  nextStatus,
} from "@/lib/todos";

// A per-folder to-do list. Tasks belong to the selected folder, persist across
// restarts, and stay until explicitly deleted. Hovering a task opens an editable
// card to its side (Apple Notes-style: a title line + free-form notes), showing
// when it was added and last edited; it stays open while the cursor is over it
// or a field is focused, so you can edit in place.

const fmt = (ms: number) =>
  new Date(ms).toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });

// A coloured status pill. As a button (with onClick) it advances to the next
// status in the lifecycle; rendered without onClick it's a static label.
const StatusPill = ({
  status,
  onClick,
  title,
  full,
  active,
}: {
  status: TodoStatus;
  onClick?: () => void;
  title?: string;
  full?: boolean; // show the full label (card) vs the short one (row)
  active?: boolean; // selector: dim when not the current status
}) => {
  const m = STATUS_META[status];
  return (
    <button
      onClick={onClick}
      title={title ?? m.label}
      className={cn(
        "shrink-0 rounded-full border px-1.5 py-px text-[9px] font-medium leading-none transition",
        m.pill,
        active === false && "opacity-45 hover:opacity-100",
        active && "ring-1 ring-current"
      )}
    >
      {full ? m.label : m.short}
    </button>
  );
};

function TodoCard({
  todo,
  top,
  left,
  onEnter,
  onLeave,
  onPin,
  onChange,
  onRemove,
}: {
  todo: Todo;
  top: number;
  left: number;
  onEnter: () => void;
  onLeave: () => void;
  onPin: (v: boolean) => void;
  onChange: (patch: Partial<Pick<Todo, "title" | "notes" | "status">>) => void;
  onRemove: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLTextAreaElement>(null);
  const titleRef = useRef<HTMLTextAreaElement>(null);
  // Notes show as rendered Markdown by default; click to edit the raw source.
  const [editingNotes, setEditingNotes] = useState(false);
  // Hide the native webviews this card paints over while it's open.
  useOverlay(true, ref);

  // Grow the title box to fit its content so the whole title is visible (it's a
  // textarea, not an input, so long titles wrap instead of being clipped).
  const autoGrow = (el: HTMLTextAreaElement | null) => {
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  };
  useEffect(() => autoGrow(titleRef.current), [todo.title]);

  // When entering notes-edit mode, focus the textarea and place the caret at end.
  useEffect(() => {
    if (!editingNotes) return;
    const el = bodyRef.current;
    if (el) {
      el.focus();
      el.selectionStart = el.selectionEnd = el.value.length;
    }
  }, [editingNotes]);

  // After a value change we re-render before we can place the caret, so defer it.
  const setCaret = (pos: number) =>
    requestAnimationFrame(() => {
      const el = bodyRef.current;
      if (el) {
        el.focus();
        el.selectionStart = el.selectionEnd = pos;
      }
    });

  // Smart lists (Apple Notes-style): Enter on a list line continues the list with
  // the next marker; Enter on an empty item ends the list. Recognizes bullets
  // (- * • +), numbered (1. / 1)) with auto-increment, and [ ] checkboxes.
  const onNotesKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key !== "Enter" || e.shiftKey) return; // Shift+Enter = plain newline
    const el = e.currentTarget;
    const { selectionStart: start, selectionEnd: end, value } = el;
    if (start !== end) return; // a selection — let the default replace it
    const lineStart = value.lastIndexOf("\n", start - 1) + 1;
    const line = value.slice(lineStart, start);
    const m = /^(\s*)([-*+•] |\[ \] |\d+[.)] )/.exec(line);
    if (!m) return; // not a list line — normal newline
    const [, indent, marker] = m;
    e.preventDefault();
    // Empty item (just the marker) → drop the marker and break out of the list.
    if (line.slice(indent.length + marker.length).trim() === "") {
      const next = value.slice(0, lineStart) + value.slice(start);
      onChange({ notes: next });
      setCaret(lineStart);
      return;
    }
    // Continue the list with the next marker.
    const num = /^(\d+)([.)]) $/.exec(marker);
    const nextMarker = num ? `${parseInt(num[1], 10) + 1}${num[2]} ` : marker;
    const insert = "\n" + indent + nextMarker;
    onChange({ notes: value.slice(0, start) + insert + value.slice(end) });
    setCaret(start + insert.length);
  };

  // Cap the card to the space left below `top` so it never extends past the
  // viewport bottom; within that, the notes region (below) is the scrolling part,
  // keeping the title, status, and footer always visible.
  const cardMaxHeight = `min(560px, calc(100dvh - ${Math.max(top, 8)}px - 16px))`;

  return createPortal(
    <div
      ref={ref}
      onMouseEnter={onEnter}
      onMouseLeave={onLeave}
      style={{ top, left, width: 320, maxHeight: cardMaxHeight }}
      className="fixed z-50 flex flex-col gap-1.5 overflow-hidden rounded-md border border-border bg-popover p-3 text-popover-foreground shadow-2xl duration-150 animate-in fade-in-0 slide-in-from-left-2"
    >
      {/* Close floats in the corner so it doesn't add a row above the title. */}
      <button
        onClick={onRemove}
        title="Delete task"
        className="absolute right-1.5 top-1.5 z-10 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-destructive"
      >
        <Icon icon={Icons.close} size={12} />
      </button>
      <textarea
        ref={titleRef}
        value={todo.title}
        onChange={(e) => {
          onChange({ title: e.target.value });
          autoGrow(e.currentTarget);
        }}
        onFocus={() => onPin(true)}
        onBlur={() => onPin(false)}
        onKeyDown={(e) => {
          // Enter doesn't belong in a one-line title — jump to the notes instead.
          if (e.key === "Enter") {
            e.preventDefault();
            setEditingNotes(true);
          }
        }}
        placeholder="Title"
        rows={1}
        className={cn(
          "w-full shrink-0 resize-none overflow-hidden break-words bg-transparent pr-5 text-[13.5px] font-semibold leading-snug text-foreground placeholder:text-muted-foreground/50 focus:outline-none",
          isComplete(todo.status) && "text-muted-foreground line-through"
        )}
      />
      {/* Status selector — pick the lifecycle stage directly. */}
      <div className="flex shrink-0 flex-wrap gap-1 pb-0.5">
        {TODO_STATUSES.map((s) => (
          <StatusPill
            key={s}
            status={s}
            full
            active={todo.status === s}
            onClick={() => onChange({ status: s })}
          />
        ))}
      </div>
      {/* Notes: the only scrolling region, so long content never covers the footer. */}
      <div className="min-h-0 flex-1 overflow-y-auto">
        {editingNotes ? (
          <textarea
            ref={bodyRef}
            value={todo.notes}
            onChange={(e) => onChange({ notes: e.target.value })}
            onKeyDown={onNotesKeyDown}
            onFocus={() => onPin(true)}
            onBlur={() => {
              onPin(false);
              setEditingNotes(false);
            }}
            placeholder="Notes, a description, a list… (Markdown)"
            rows={7}
            className="h-full w-full resize-none bg-transparent text-[12px] leading-relaxed text-foreground/90 placeholder:text-muted-foreground/50 focus:outline-none"
          />
        ) : (
          <div
            onClick={() => {
              onPin(true);
              setEditingNotes(true);
            }}
            title="Click to edit"
            className="min-h-[2.5rem] cursor-text"
          >
            {todo.notes.trim() ? (
              <Markdown>{todo.notes}</Markdown>
            ) : (
              <span className="text-[12px] text-muted-foreground/50">Notes, a description, a list… (Markdown)</span>
            )}
          </div>
        )}
      </div>
      <div className="shrink-0 border-t border-border/60 pt-1.5 text-[10px] leading-relaxed text-muted-foreground/70">
        Added {fmt(todo.createdAt)} · Edited {fmt(todo.updatedAt)}
      </div>
    </div>,
    document.body
  );
}

export function TodoList({ folder }: { folder?: string }) {
  const { todos, add, remove, update } = useTodos(folder);
  const [draft, setDraft] = useState("");
  const [hover, setHover] = useState<{ id: string; top: number; left: number } | null>(null);
  const showTimer = useRef<number | undefined>(undefined);
  const hideTimer = useRef<number | undefined>(undefined);
  const overCardRef = useRef(false);
  const overRowRef = useRef(false);
  const pinnedRef = useRef(false);

  const clearHide = () => window.clearTimeout(hideTimer.current);
  const scheduleHide = () => {
    clearHide();
    hideTimer.current = window.setTimeout(() => {
      if (!overCardRef.current && !overRowRef.current && !pinnedRef.current) setHover(null);
    }, 160);
  };
  const onRowEnter = (id: string, e: React.MouseEvent) => {
    overRowRef.current = true;
    clearHide();
    const row = (e.currentTarget as HTMLElement).getBoundingClientRect();
    window.clearTimeout(showTimer.current);
    showTimer.current = window.setTimeout(() => {
      const top = Math.min(Math.max(row.top - 6, 8), Math.max(8, window.innerHeight - 280));
      const left = Math.min(row.right + 6, window.innerWidth - 320 - 8);
      setHover({ id, top, left });
    }, 150);
  };
  const onRowLeave = () => {
    overRowRef.current = false;
    window.clearTimeout(showTimer.current);
    scheduleHide();
  };
  const onPin = (v: boolean) => {
    pinnedRef.current = v;
    if (v) clearHide();
    else scheduleHide();
  };

  const submit = () => {
    add(draft);
    setDraft("");
  };
  const remaining = todos.filter((t) => !isComplete(t.status)).length;
  const hoverTodo = hover ? todos.find((t) => t.id === hover.id) : null;

  return (
    <div className="px-1.5">
      <div className="space-y-px">
        {todos.map((t) => (
          <div
            key={t.id}
            onMouseEnter={(e) => onRowEnter(t.id, e)}
            onMouseLeave={onRowLeave}
            className="group/todo flex items-center gap-2.5 rounded-md px-2 py-1 hover:bg-accent/40"
          >
            <StatusPill
              status={t.status}
              title={`${STATUS_META[t.status].label} — click to advance`}
              onClick={() => update(t.id, { status: nextStatus(t.status) })}
            />
            <span
              className={cn(
                "flex-1 truncate text-xs",
                isComplete(t.status) ? "text-muted-foreground line-through" : "text-foreground/85"
              )}
            >
              {t.title || "Untitled"}
            </span>
            <button
              onClick={() => remove(t.id)}
              title="Delete task"
              className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-destructive group-hover/todo:opacity-100"
            >
              <Icon icon={Icons.close} size={11} />
            </button>
          </div>
        ))}
      </div>
      <div className="mt-1 flex items-center gap-2.5 px-2">
        <div className="h-3.5 w-3.5 shrink-0 rounded-full border border-dashed border-muted-foreground/30" />
        <input
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && submit()}
          placeholder="Add a task..."
          className="h-6 flex-1 bg-transparent text-xs text-foreground placeholder:text-muted-foreground/50 focus:outline-none"
        />
      </div>
      {todos.length > 0 && (
        <div className="px-2 pt-1 text-[10px] text-muted-foreground/70">{remaining} left</div>
      )}

      {hoverTodo && hover && (
        <TodoCard
          todo={hoverTodo}
          top={hover.top}
          left={hover.left}
          onEnter={() => {
            overCardRef.current = true;
            clearHide();
          }}
          onLeave={() => {
            overCardRef.current = false;
            scheduleHide();
          }}
          onPin={onPin}
          onChange={(patch) => update(hoverTodo.id, patch)}
          onRemove={() => {
            remove(hoverTodo.id);
            setHover(null);
          }}
        />
      )}
    </div>
  );
}
