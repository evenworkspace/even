// The one stage beside the assistant chat. Small results also render inline.
// An app runs only here, in a sandboxed frame that cannot reach Even.

import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
  type ReactNode,
  type RefObject,
} from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { SmoothResponse } from "@/components/ai-elements/smooth-response";
import { ChartView } from "@/components/stage/ChartView";
import { kindIcon } from "@/components/stage/kindIcons";
import { TableView } from "@/components/stage/TableView";
import { ImageView, LightboxHost, PlayerView } from "@/components/stage/MediaViews";
import {
  ChecklistView,
  CodeView,
  DiffView,
  DocView,
  EmbedView,
  FormView,
  LinkView,
  ListView,
  ProgressView,
  StatsView,
  TimelineView,
} from "@/components/stage/KindViews";
import { partsText, type ChatMessage } from "@/lib/agentChat";
import { groupRoutines, type ThreadItem } from "@/lib/assistantDisplay";
import { useRoutineLive } from "@/lib/eaRuntime";
import {
  APP_SANDBOX,
  confirmMessage,
  entriesFromMessage,
  followChat,
  followStageKey,
  initialStageNav,
  itemOpensStage,
  loadStageCollapsed,
  noteUserScroll,
  parseStageSegments,
  pickStage,
  pinStage,
  refreshInstruction,
  saveStageCollapsed,
  searchBookmarks,
  shownStageId,
  stageItems,
  type StageEntry,
  type StageItem,
  type StageNav,
} from "@/lib/stage";
import { removeStageBookmark, saveStageBookmark, stageWriteFile, useStageBookmarks } from "@/lib/stageApi";
import { themedSrcDoc } from "@/lib/stageTheme";
import { postTheme, usePostTheme, useStageTheme } from "@/components/stage/useStageTheme";
import { withCombo } from "@/lib/shortcuts";
import { CHANGED_ON_DISK } from "@/lib/api";
import { cn } from "@/lib/utils";

type Handlers = {
  open: (key: string) => void;
  confirm: (label: string) => void;
  /** A form's answers, sent as the user's own message. */
  submit: (text: string) => void;
  pin: () => void;
};

const HandlerRef = createContext<MutableRefObject<Handlers> | null>(null);

const ICON_BTN = "shrink-0 text-muted-foreground hover:bg-muted hover:text-foreground";
/** Small quiet text buttons in the stage header and under inline cards. */
const GHOST_SM = "h-7 shrink-0 gap-1 px-2 text-[12.5px] text-muted-foreground hover:bg-muted hover:text-foreground";

function BookmarkButton({ item }: { item: StageItem }) {
  const saved = useStageBookmarks().some((b) => b.id === item.id);
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={saved ? "Remove bookmark" : "Bookmark"}
      aria-pressed={saved}
      title={saved ? "Remove bookmark" : "Bookmark"}
      onClick={() => {
        if (saved) void removeStageBookmark(item.id).catch(() => {});
        else void saveStageBookmark(item).catch(() => {});
      }}
      className={cn(ICON_BTN, saved && "text-foreground")}
    >
      {/* Saved shows filled. Stroke sets fill the outline through CSS; solid
          sets (material, carbon, phosphor, tabler, ant) map to a filled glyph. */}
      <Icon icon={saved ? Icons.bookmarkFilled : Icons.bookmark} size={14} className={cn(saved && "[&_path]:fill-current")} />
    </Button>
  );
}

function ConfirmView({ item }: { item: StageItem }) {
  const handlers = useContext(HandlerRef);
  const confirm = item.confirm;
  if (!confirm) return null;
  return (
    <div className="rounded-xl border border-border bg-card px-3.5 py-3" data-even-private="as-user">
      <div className="text-[14px] font-medium text-foreground">{item.title}</div>
      <p className="mt-1 text-[13.5px] leading-6 text-muted-foreground">{confirm.text}</p>
      <Button size="sm" className="mt-3 text-[13px]" onClick={() => handlers?.current.confirm(confirm.label)}>
        {confirm.label}
      </Button>
    </div>
  );
}

function FileEditor({ item, onPin }: { item: StageItem; onPin: () => void }) {
  const file = item.file;
  const [text, setText] = useState(file?.text ?? "");
  const [savedText, setSavedText] = useState(file?.text ?? "");
  const [status, setStatus] = useState("");
  if (!file) return null;
  // It holds something this view never showed: the next save asks to replace it.
  const [changed, setChanged] = useState(false);
  const dirty = text !== savedText;
  return (
    <div className="flex min-h-0 flex-1 flex-col" onPointerDown={onPin}>
      <div className="mb-2 flex items-center gap-2 text-[12.5px] text-muted-foreground">
        <span className="min-w-0 flex-1 truncate">{file.path}</span>
        {file.language && <span className="shrink-0">{file.language}</span>}
      </div>
      <textarea
        value={text}
        spellCheck={false}
        onChange={(e) => {
          setText(e.target.value);
          setStatus("");
        }}
        onKeyDown={onPin}
        className="min-h-[240px] w-full flex-1 resize-none rounded-lg border border-border bg-card p-3 font-mono text-[13px] leading-6 text-foreground outline-none"
      />
      <div className="mt-2 flex items-center gap-3">
        <Button
          size="sm"
          className="text-[13px]"
          disabled={!dirty}
          onClick={() => {
            setStatus("");
            void stageWriteFile(file.path, text, changed ? null : savedText)
              .then(() => {
                setSavedText(text);
                setChanged(false);
                setStatus("Saved");
              })
              .catch((e: unknown) => {
                if (e !== CHANGED_ON_DISK) return setStatus(typeof e === "string" && e ? e : "Couldn't save the file.");
                setChanged(true);
                setStatus("The file has changed since it was shown here. Saving replaces those changes.");
              });
          }}
        >
          {changed ? "Save anyway" : "Save"}
        </Button>
        {status && <span className="text-[12.5px] text-muted-foreground">{status}</span>}
      </div>
    </div>
  );
}

/** A generated app, sandboxed, wearing the current Even theme. The theme
 *  goes in as CSS at the top of its document; a theme or mode change
 *  rebuilds the document. */
function AppFrame({ html, title, onPin }: { html: string; title: string; onPin: () => void }) {
  const theme = useStageTheme();
  const frame = useRef<HTMLIFrameElement>(null);
  // The document is built with the theme of the moment it opens. Later theme
  // changes are posted in, so a switch restyles the app without reloading it.
  const latest = useRef(theme);
  latest.current = theme;
  const doc = useMemo(() => themedSrcDoc(html, latest.current.css), [html]);
  usePostTheme(frame, theme);
  return (
    <iframe
      ref={frame}
      title={title}
      sandbox={APP_SANDBOX}
      srcDoc={doc}
      referrerPolicy="no-referrer"
      onPointerDown={onPin}
      onLoad={() => postTheme(frame.current, latest.current)}
      className="h-full min-h-[420px] w-full flex-1 border-0 bg-background"
    />
  );
}

/** Kinds that fill the stage edge to edge instead of sitting in a padded column. */
function fillsStage(item: StageItem | null): boolean {
  return item?.kind === "app" || item?.kind === "embed";
}

function StageBody({ item, tall, onPin, onOpen }: { item: StageItem; tall?: boolean; onPin: () => void; onOpen?: () => void }) {
  const handlers = useContext(HandlerRef);
  switch (item.kind) {
    case "chart":
      return item.chart ? <ChartView chart={item.chart} tall={tall} /> : null;
    case "table":
      return item.table ? <TableView table={item.table} tall={tall} /> : null;
    case "confirm":
      return <ConfirmView item={item} />;
    case "audio":
    case "video": {
      const media = item[item.kind];
      return media ? <PlayerView kind={item.kind} src={media.src} title={item.title} tall={tall} /> : null;
    }
    case "file":
      return <FileEditor item={item} onPin={onPin} />;
    case "app":
      return item.app ? <AppFrame html={item.app.html} title={item.title} onPin={onPin} /> : null;
    case "image":
      return item.image ? <ImageView image={item.image} tall={tall} onOpen={onOpen} /> : null;
    case "doc":
      return item.doc ? <DocView doc={item.doc} tall={tall} /> : null;
    case "code":
      return item.code ? <CodeView code={item.code} tall={tall} /> : null;
    case "stats":
      return item.stats ? <StatsView stats={item.stats} /> : null;
    case "checklist":
      return item.checklist ? (
        <div data-even-private="as-user">
          <ChecklistView checklist={item.checklist} title={item.title} onSend={handlers ? (text) => handlers.current.submit(text) : undefined} />
        </div>
      ) : null;
    case "progress":
      return item.progress ? <ProgressView progress={item.progress} /> : null;
    case "timeline":
      return item.timeline ? <TimelineView timeline={item.timeline} /> : null;
    case "list":
      return item.list ? <ListView list={item.list} /> : null;
    case "diff":
      return item.diff ? <DiffView diff={item.diff} tall={tall} /> : null;
    case "form":
      return item.form ? (
        <FormView form={item.form} title={item.title} onSubmit={(text) => handlers?.current.submit(text)} />
      ) : null;
    case "link":
      return item.link ? <LinkView link={item.link} /> : null;
    case "embed":
      return item.embed ? <EmbedView embed={item.embed} title={item.title} onPin={onPin} /> : null;
  }
}

/** One line for an item that lives on the stage: what it is, and how big. */
function stageSummary(item: StageItem): string {
  const n = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;
  switch (item.kind) {
    case "table":
      return item.table ? n(item.table.rows.length, "row", "rows") : "";
    case "image":
      return item.image ? n(item.image.images.length, "image", "images") : "";
    case "code":
      return item.code ? n(item.code.text.split("\n").length, "line", "lines") : "";
    case "checklist":
      return item.checklist ? `${item.checklist.items.filter((i) => i.done).length} of ${item.checklist.items.length} done` : "";
    case "timeline":
      return item.timeline ? n(item.timeline.events.length, "event", "events") : "";
    case "list":
      return item.list ? n(item.list.items.length, "item", "items") : "";
    case "file":
      return item.file?.path ?? "";
    default:
      return "";
  }
}

/** A small result under the prose. The stage, when this item has one, is separate. */
export function StageInline({ item, entryKey }: { item: StageItem; entryKey: string }) {
  const handlers = useContext(HandlerRef);
  const onStage = itemOpensStage(item);
  // A chart draws in both places; the rest of the stage kinds leave a line here.
  const inlineBody = !onStage || item.kind === "chart";
  const summary = stageSummary(item);
  const open = () => handlers?.current.open(entryKey);
  const controls = (
    <div className="ml-auto flex shrink-0 items-center gap-0.5">
      <Button variant="ghost" size="sm" className={GHOST_SM} onClick={open}>
        {onStage ? "Show on stage" : "Open"}
      </Button>
      <BookmarkButton item={item} />
    </div>
  );
  if (!inlineBody) {
    return (
      <div className="my-2 flex items-center gap-2 rounded-lg border border-border py-1 pl-2.5 pr-1">
        <button type="button" onClick={open} className="flex min-w-0 flex-1 items-center gap-2 text-left text-[13px]">
          <Icon icon={kindIcon(item.kind, item)} size={14} className="shrink-0 text-muted-foreground" />
          <span className="min-w-0 truncate text-foreground">{item.title}</span>
          {summary && <span className="min-w-0 shrink truncate text-muted-foreground">{summary}</span>}
        </button>
        {controls}
      </div>
    );
  }
  return (
    <div className="my-2">
      <StageBody item={item} onPin={() => {}} onOpen={open} />
      <div className="mt-1 flex items-center">{controls}</div>
    </div>
  );
}

/** Prose with the fences removed, and the inline cards where the fences were. */
export function StageMessageText({
  text,
  messageId,
  live,
  typeIn = true,
  tail = true,
  onRevealing,
}: {
  text: string;
  messageId: string;
  live?: boolean;
  /** New text starts from nothing and types in; false shows what is there. */
  typeIn?: boolean;
  /** This text ends the reply so far (later text may still stream in). */
  tail?: boolean;
  onRevealing?: (revealing: boolean) => void;
}) {
  const segs = parseStageSegments(text, { live: !!live && tail });
  let lastText = -1;
  segs.forEach((s, i) => {
    if (s.type === "text") lastText = i;
  });
  let itemIndex = 0;
  return (
    <>
      {segs.map((seg, i) => {
        if (seg.type === "text") {
          return (
            <SmoothResponse
              key={`${messageId}-seg-${i}`}
              live={!!live && typeIn && i === lastText}
              onRevealing={i === lastText ? onRevealing : undefined}
            >
              {seg.text}
            </SmoothResponse>
          );
        }
        const index = itemIndex;
        itemIndex += 1;
        if (seg.type === "saved") return null;
        const entryKey = `${messageId}:${index}:${seg.item.id}`;
        return <StageInline key={entryKey} item={seg.item} entryKey={entryKey} />;
      })}
    </>
  );
}

/** Search bookmarks and open one onto the stage. Lives inside the stage. */
function SavedList({ onOpen, autoFocus }: { onOpen: (item: StageItem) => void; autoFocus?: boolean }) {
  const items = useStageBookmarks();
  const [query, setQuery] = useState("");
  const hits = searchBookmarks(items, query);
  return (
    <div data-even-ui="ea-stage-saved-list" className="flex min-h-0 flex-col">
      {items.length > 0 && (
        <div className="relative mb-1.5">
          <Icon icon={Icons.search} size={13} className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-muted-foreground" />
          <input
            autoFocus={autoFocus}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search saved items"
            aria-label="Search saved items"
            className="w-full rounded-md border border-border bg-transparent py-1.5 pl-7 pr-2 text-[13px] text-foreground outline-none placeholder:text-muted-foreground"
          />
        </div>
      )}
      {hits.length === 0 && (
        <p className="px-1 py-1.5 text-[12.5px] text-muted-foreground">
          {items.length ? "Nothing matches." : "Nothing saved yet. Bookmark an item to keep it after a new chat."}
        </p>
      )}
      <ul className="flex flex-col gap-0.5">
        {hits.map((b) => (
          <li key={b.id}>
            <button
              type="button"
              onClick={() => onOpen(b.item)}
              className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[13px] text-foreground transition-colors hover:bg-muted"
            >
              <Icon icon={kindIcon(b.kind, b.item)} size={14} className="shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">{b.title}</span>
              <span className="shrink-0 text-[12px] text-muted-foreground">{b.kind}</span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function StagePanel({
  item,
  pinned,
  empty,
  stack,
  onPick,
  onFollow,
  onHide,
  onRefresh,
  onPin,
  onOpenSaved,
}: {
  item: StageItem | null;
  pinned: boolean;
  /** Nothing in this chat has been on the stage. */
  empty: boolean;
  stack: { key: string; item: StageItem }[];
  onPick: (key: string) => void;
  onFollow: () => void;
  onHide: () => void;
  onRefresh: (instruction: string) => void;
  onPin: () => void;
  onOpenSaved: (item: StageItem) => void;
}) {
  const [savedOpen, setSavedOpen] = useState(false);
  const [host, setHost] = useState<HTMLDivElement | null>(null);
  const showSaved = savedOpen || (empty && !item);
  const refresh = item && !showSaved ? refreshInstruction(item) : null;
  useEffect(() => {
    if (item?.kind !== "app" && item?.kind !== "embed") return;
    const onBlur = () => {
      const el = document.activeElement;
      if (el instanceof HTMLIFrameElement && el.closest("[data-even-ui='ea-stage']")) onPin();
    };
    window.addEventListener("blur", onBlur);
    return () => window.removeEventListener("blur", onBlur);
  }, [item?.kind, onPin]);
  // A new item on the stage closes the saved list.
  useEffect(() => setSavedOpen(false), [item?.id]);
  const openSaved = (picked: StageItem) => {
    setSavedOpen(false);
    onOpenSaved(picked);
  };
  return (
    <div ref={setHost} data-even-ui="ea-stage" className="relative flex h-full min-h-0 flex-col bg-background">
      <LightboxHost.Provider value={host}>
        <div className="flex h-11 shrink-0 items-center gap-1 border-b border-border px-2">
          {showSaved ? (
            <Icon icon={Icons.bookmarks} size={15} className="ml-1 shrink-0 text-muted-foreground" />
          ) : (
            item && <Icon icon={kindIcon(item.kind, item)} size={15} className="ml-1 shrink-0 text-muted-foreground" />
          )}
          <div className="min-w-0 flex-1 truncate px-1 text-[13px] font-medium text-foreground">
            {showSaved ? "Saved items" : (item?.title ?? "Stage")}
          </div>
          {pinned && !showSaved && (
            <Button variant="ghost" size="sm" className={GHOST_SM} onClick={onFollow}>
              Follow chat
            </Button>
          )}
          {refresh && (
            <Button variant="ghost" size="sm" className={GHOST_SM} onClick={() => onRefresh(refresh)}>
              <Icon icon={Icons.reload} size={13} />
              Refresh
            </Button>
          )}
          {item && !showSaved && <BookmarkButton item={item} />}
          {!(empty && !item) && (
            <Button
              variant="ghost"
              size="icon-sm"
              aria-pressed={savedOpen}
              aria-label={savedOpen ? "Back to the stage" : "Saved items"}
              title={savedOpen ? "Back to the stage" : "Saved items"}
              data-even-ui="ea-stage-saved"
              onClick={() => setSavedOpen((v) => !v)}
              className={cn(ICON_BTN, savedOpen && "bg-muted text-foreground")}
            >
              <Icon icon={Icons.bookmarks} size={14} />
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Close stage"
            title="Close stage"
            data-even-ui="ea-stage-close"
            onClick={onHide}
            className={ICON_BTN}
          >
            <Icon icon={Icons.close} size={14} />
          </Button>
        </div>
        {!showSaved && stack.length > 0 && (
          <div className="shrink-0 border-b border-border px-2 py-1.5">
            <ul className="flex max-h-28 flex-col gap-0.5 overflow-y-auto">
              {stack.map((entry) => (
                <li key={entry.key}>
                  <button
                    type="button"
                    onClick={() => onPick(entry.key)}
                    className="flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-[12.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <Icon icon={kindIcon(entry.item.kind, entry.item)} size={14} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{entry.item.title}</span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        )}
        {showSaved ? (
          <div className="min-h-0 flex-1 overflow-auto p-3">
            {empty && !item && (
              <div className="mb-4 px-1">
                <p className="text-[13px] text-foreground">Nothing on the stage yet.</p>
                <p className="mt-0.5 text-[12.5px] leading-5 text-muted-foreground">
                  Charts, tables, images, and other things the assistant makes show up here.
                </p>
              </div>
            )}
            {empty && !item && <div className="mb-1.5 px-1 text-[12px] font-medium text-muted-foreground">Saved</div>}
            <SavedList onOpen={openSaved} autoFocus={savedOpen} />
          </div>
        ) : (
          <div
            className={cn(
              "min-h-0 flex-1 overflow-auto p-3",
              fillsStage(item) && "flex flex-col p-0",
              item?.kind === "table" && "flex flex-col",
            )}
            onPointerDown={onPin}
          >
            {item ? (
              <StageBody item={item} tall onPin={onPin} />
            ) : (
              <p className="text-[13px] text-muted-foreground">That saved item is gone.</p>
            )}
          </div>
        )}
      </LightboxHost.Provider>
    </div>
  );
}

/** The handle between the chat and the stage. The title bar divider finds it by this id. */
export const STAGE_HANDLE_ID = "ea-stage-handle";

/** The chat/stage divider carried up through the title bar, so the two panes
 *  read as two columns all the way to the top. It sits exactly over the
 *  resize handle, follows it while dragging and while the stage animates open
 *  or closed, takes the handle's hover and drag colour, and fades out when
 *  the stage closes. Place it inside the (relative) title bar. */
export function StageTitleDivider({ open }: { open: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<string>("inactive");
  useLayoutEffect(() => {
    const line = ref.current;
    const bar = line?.parentElement;
    const handle = document.querySelector<HTMLElement>(`[data-panel-resize-handle-id="${STAGE_HANDLE_ID}"]`);
    if (!line || !bar || !handle) return;
    const place = () => {
      const x = handle.getBoundingClientRect().left - bar.getBoundingClientRect().left;
      line.style.transform = `translateX(${Math.round(x * 100) / 100}px)`;
    };
    place();
    // The chat panel's size changes on every frame of a drag and of the
    // open/close animation, so watching it keeps the line on the handle.
    const ro = new ResizeObserver(place);
    const chat = handle.previousElementSibling;
    if (chat) ro.observe(chat);
    ro.observe(bar);
    window.addEventListener("resize", place);
    const mo = new MutationObserver(() => setState(handle.dataset.resizeHandleState ?? "inactive"));
    mo.observe(handle, { attributes: true, attributeFilter: ["data-resize-handle-state"] });
    return () => {
      ro.disconnect();
      mo.disconnect();
      window.removeEventListener("resize", place);
    };
  }, []);
  return (
    <div
      ref={ref}
      aria-hidden
      data-even-ui="ea-stage-title-divider"
      data-open={open || undefined}
      className={cn(
        "pointer-events-none absolute left-0 top-0 h-full w-px opacity-0 transition-[opacity,background-color] duration-200 ease-out motion-reduce:transition-none",
        open && "opacity-100",
        state === "drag" ? "bg-primary" : state === "hover" ? "bg-primary/60" : "bg-border",
      )}
    />
  );
}

/** The title bar's stage button: opens and closes the stage. A dot says
 *  something is waiting on it while it is closed. */
export function StageToggleButton({ open, waiting, onToggle }: { open: boolean; waiting: boolean; onToggle: () => void }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-label={open ? "Close stage" : "Open stage"}
          aria-pressed={open}
          data-even-ui="ea-stage-toggle"
          onClick={onToggle}
          className={cn(
            "relative flex h-7 items-center whitespace-nowrap rounded-md px-2 text-[12.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground",
            open && "bg-muted text-foreground",
          )}
        >
          Stage
          {waiting && !open && <span className="absolute right-0.5 top-1 h-1.5 w-1.5 rounded-full bg-primary" aria-hidden />}
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">{withCombo(open ? "Close stage" : "Stage", "ea-stage")}</TooltipContent>
    </Tooltip>
  );
}

function resolveSaved(entries: StageEntry[], bookmarks: { id: string; item: StageItem }[]): StageEntry[] {
  if (!entries.some((e) => e.savedId && !e.item)) return entries;
  return entries.map((e) => {
    if (e.item || !e.savedId) return e;
    const found = bookmarks.find((b) => b.id === e.savedId);
    if (!found) return e;
    return { ...e, item: found.item, id: found.item.id };
  });
}

const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

/** Scroll-follow, pin, bookmarks, and which item the stage is showing. */
export function useAssistantStage(
  messages: ChatMessage[],
  streaming: boolean,
  scrollRef: RefObject<HTMLDivElement | null>,
  send: (text: string) => void,
) {
  const bookmarks = useStageBookmarks();
  // Background routine runs draw from their own live threads.
  const live = useRoutineLive();
  const grouped = useMemo(() => groupRoutines(messages, streaming, live), [messages, streaming, live]);
  const [opened, setOpened] = useState<ReadonlySet<string>>(() => new Set());
  const [nav, setNav] = useState<StageNav>(initialStageNav);
  const [external, setExternal] = useState<StageItem | null>(null);
  const [collapsed, setCollapsed] = useState(loadStageCollapsed);
  /** The stage opened by hand with nothing on it (it shows the saved list). */
  const [emptyOpen, setEmptyOpen] = useState(false);
  const [visible, setVisible] = useState<string[]>([]);
  const ignoreScroll = useRef(false);

  const { messageIds, entries } = useMemo(() => {
    const messageIds: string[] = [];
    const entries: StageEntry[] = [];
    // The reply still streaming: a table it is writing waits until done.
    const liveId = streaming ? [...messages].reverse().find((m) => m.role === "assistant")?.id : undefined;
    const take = (m: ChatMessage) => {
      messageIds.push(m.id);
      if (m.role !== "assistant") return;
      entries.push(...entriesFromMessage(m.id, partsText(m.parts), opened, { live: m.id === liveId }));
    };
    for (const it of grouped) {
      if (it.kind === "routine") {
        messageIds.push(it.run.id);
        it.run.replies.forEach(take);
      } else take(it.m);
    }
    return { messageIds, entries: resolveSaved(entries, bookmarks) };
  }, [grouped, opened, bookmarks, streaming, messages]);

  const stageEntries = entries.filter((e) => e.onStage);
  const followKey = followStageKey(messageIds, visible, stageEntries);
  const followRef = useRef(followKey);
  followRef.current = followKey;
  const pinnedGone =
    nav.mode === "pinned" &&
    !!nav.pinnedId &&
    !stageEntries.some((e) => e.key === nav.pinnedId) &&
    !(external && nav.pinnedId === `saved:${external.id}`);
  const effective: StageNav = pinnedGone ? followChat() : nav;
  // Above the first item (or before the viewport is measured) the stage
  // shows the first item rather than nothing.
  const shownKey = shownStageId(effective, followKey) ?? (external ? null : (stageEntries[0]?.key ?? null));
  const shownEntry = stageEntries.find((e) => e.key === shownKey) ?? null;
  const shownItem = shownEntry?.item ?? (external && shownKey === `saved:${external.id}` ? external : null);
  const hasStage = stageEntries.length > 0 || !!external;
  const wantsOpen = hasStage ? !collapsed : emptyOpen;

  const stack = stageEntries
    .filter((e) => e.item && e.key !== shownKey)
    .map((e) => ({ key: e.key, item: e.item! }));

  const handlers = useRef<Handlers>({ open: () => {}, confirm: () => {}, submit: () => {}, pin: () => {} });
  handlers.current = {
    open: (key) => {
      setOpened((prev) => {
        if (prev.has(key)) return prev;
        const next = new Set(prev);
        next.add(key);
        return next;
      });
      setNav((n) => pickStage(n, key));
      setCollapsed(false);
      saveStageCollapsed(false);
    },
    confirm: (label) => send(confirmMessage(label)),
    submit: (text) => send(text),
    pin: () => {
      const id = shownStageId(nav, followRef.current);
      if (id) setNav(pinStage(id));
    },
  };

  useEffect(() => {
    if (pinnedGone) setNav(followChat());
  }, [pinnedGone]);

  useEffect(() => {
    const root = scrollRef.current;
    if (!root) return;
    const vis = new Map<string, boolean>();
    const publish = () => {
      const ids: string[] = [];
      vis.forEach((on, id) => {
        if (on) ids.push(id);
      });
      setVisible((prev) => (prev.length === ids.length && prev.every((id, i) => id === ids[i]) ? prev : ids));
    };
    const io = new IntersectionObserver(
      (records) => {
        for (const record of records) {
          const id = (record.target as HTMLElement).dataset.stageMsg;
          if (!id) continue;
          vis.set(id, record.isIntersecting && record.intersectionRatio > 0);
        }
        publish();
      },
      { root, threshold: [0, 0.2] },
    );
    const watch = () => {
      root.querySelectorAll<HTMLElement>("[data-stage-msg]").forEach((el) => io.observe(el));
    };
    watch();
    const mo = new MutationObserver(watch);
    mo.observe(root, { childList: true, subtree: true });
    // Only the user's own scrolling lets go of a stack pick. A scroll event
    // alone also fires for layout (an image loads, the chat reflows when the
    // stage resizes, stick-to-bottom follows a reply), so listen to the
    // inputs that scroll instead: wheel, touch, keys, and a scrollbar drag.
    const onUser = () => {
      if (ignoreScroll.current) return;
      setNav((n) => noteUserScroll(n));
    };
    const onKey = (e: KeyboardEvent) => {
      if (SCROLL_KEYS.has(e.key) && !(e.target instanceof HTMLElement && e.target.closest("input, textarea, [contenteditable]"))) onUser();
    };
    const onPointer = (e: PointerEvent) => {
      // Only the scroll bar itself: a press on the root, not on a message.
      if (e.target === root) onUser();
    };
    root.addEventListener("wheel", onUser, { passive: true });
    root.addEventListener("touchmove", onUser, { passive: true });
    root.addEventListener("keydown", onKey);
    root.addEventListener("pointerdown", onPointer);
    return () => {
      io.disconnect();
      mo.disconnect();
      root.removeEventListener("wheel", onUser);
      root.removeEventListener("touchmove", onUser);
      root.removeEventListener("keydown", onKey);
      root.removeEventListener("pointerdown", onPointer);
    };
  }, [scrollRef, messages.length === 0]);

  const applied = useRef<Set<string> | null>(null);
  useEffect(() => {
    const liveId = streaming ? [...messages].reverse().find((m) => m.role === "assistant")?.id : undefined;
    if (applied.current === null) {
      const seen = new Set<string>();
      for (const m of messages) {
        if (m.id !== liveId) seen.add(m.id);
      }
      applied.current = seen;
      if (streaming) return;
    }
    if (streaming) return;
    for (const m of messages) {
      if (m.role !== "assistant" || applied.current.has(m.id)) continue;
      applied.current.add(m.id);
      for (const item of stageItems(partsText(m.parts))) {
        if (bookmarks.some((b) => b.id === item.id)) void saveStageBookmark(item).catch(() => {});
      }
    }
  }, [messages, streaming, bookmarks]);

  const scrollToMessage = (messageId: string) => {
    const root = scrollRef.current;
    const el = root?.querySelector(`[data-stage-msg="${CSS.escape(messageId)}"]`);
    if (!el) return;
    // The smooth scroll is ours, not the user's, so it must not let go of a
    // stack pick. Listen until it ends; the timer covers a scroll that never
    // moves (already in place) or a webview without scrollend.
    ignoreScroll.current = true;
    let done = false;
    const release = () => {
      if (done) return;
      done = true;
      ignoreScroll.current = false;
      root?.removeEventListener("scrollend", release);
    };
    root?.addEventListener("scrollend", release, { once: true });
    window.setTimeout(release, 1500);
    el.scrollIntoView({ block: "center", behavior: "smooth" });
  };

  const showStage = () => {
    setCollapsed(false);
    saveStageCollapsed(false);
    setEmptyOpen(true);
  };
  const hideStage = () => {
    setCollapsed(true);
    saveStageCollapsed(true);
    setEmptyOpen(false);
  };

  return {
    grouped,
    shownItem,
    shownKey,
    pinned: effective.mode === "pinned",
    stack,
    collapsed,
    wantsOpen,
    hasStage,
    /** Nothing from this chat is on the stage (it may still show a saved item). */
    empty: stageEntries.length === 0,
    handlers,
    onToggle: () => (wantsOpen ? hideStage() : showStage()),
    onPick: (key: string) => {
      setExternal(null);
      setNav((n) => pickStage(n, key));
      const entry = stageEntries.find((e) => e.key === key);
      if (entry) scrollToMessage(entry.messageId);
    },
    onFollow: () => {
      setExternal(null);
      setNav(followChat());
    },
    onHide: hideStage,
    onShow: showStage,
    onRefresh: (instruction: string) => send(instruction),
    /** Put a standalone item (not from a message, e.g. a job's report) on
     *  the stage, pinned, and open the stage. The same id again focuses it
     *  and takes the new content. */
    openItem: (item: StageItem) => {
      setExternal(item);
      setNav(pinStage(`saved:${item.id}`));
      showStage();
    },
    onOpenBookmark: (item: StageItem) => {
      const inThread = entries.find((e) => e.item?.id === item.id);
      if (inThread) {
        if (!inThread.onStage) {
          setOpened((prev) => {
            const next = new Set(prev);
            next.add(inThread.key);
            return next;
          });
        }
        setExternal(null);
        setNav((n) => pickStage(n, inThread.key));
        scrollToMessage(inThread.messageId);
      } else {
        setExternal(item);
        setNav(pinStage(`saved:${item.id}`));
      }
      showStage();
    },
  };
}

export function StageHandlerProvider({ handlers, children }: { handlers: MutableRefObject<Handlers>; children: ReactNode }) {
  return <HandlerRef.Provider value={handlers}>{children}</HandlerRef.Provider>;
}

export type { ThreadItem };
