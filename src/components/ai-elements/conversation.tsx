"use client";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { ArrowDownIcon } from "lucide-react";
import type { ComponentProps, MutableRefObject, ReactNode } from "react";
import { createContext, useCallback, useContext, useLayoutEffect, useRef, useState } from "react";

// A chat scroll area that stays pinned to the bottom while you are there.
//
// This replaces use-stick-to-bottom, whose spring/"instant" loop keeps nudging
// scrollTop toward a target it cannot land on exactly at fractional zoom
// (Even runs at 90% by default): the message list shook up and down while an
// agent streamed, and kept shaking after it finished. Here there is no
// animation loop at all. When the content grows and you were at the bottom,
// scrollTop is set to the end once per frame; scrolling up more than a few
// lines lets go, and the arrow button (or sending) pins it again.

const PIN_SLACK_PX = 64;
// The jump-to-bottom arrow: shown once you are well away from the bottom and
// hidden only when you are back near it. The gap between the two (hysteresis)
// keeps it from flickering while you scroll around one threshold, and it is
// the ONLY scroll state that re-renders anything.
const ARROW_SHOW_PX = 160;
const ARROW_HIDE_PX = 24;

export type ChatScroll = {
  scrollRef: MutableRefObject<HTMLDivElement | null>;
  contentRef: MutableRefObject<HTMLDivElement | null>;
  pinned: MutableRefObject<boolean>;
  /** Whether the jump-to-bottom arrow is showing (mirrors !isAtBottom, readable from listeners). */
  arrowShown: MutableRefObject<boolean>;
  isAtBottom: boolean;
  setIsAtBottom: (v: boolean) => void;
  scrollToBottom: () => void;
};

/** A scroll controller to hand to <Conversation instance={...}> when the
 *  caller needs `scrollToBottom()` (e.g. after sending a message). */
export function useChatScroll(): ChatScroll {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const pinned = useRef(true);
  const arrowShown = useRef(false);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const scrollToBottom = useCallback(() => {
    pinned.current = true;
    arrowShown.current = false;
    setIsAtBottom(true);
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
    // Once more after React commits whatever triggered this (a new message).
    requestAnimationFrame(() => {
      const e = scrollRef.current;
      if (e && pinned.current) e.scrollTop = e.scrollHeight;
    });
  }, []);
  return { scrollRef, contentRef, pinned, arrowShown, isAtBottom, setIsAtBottom, scrollToBottom };
}

/** Back-compat alias for call sites written against use-stick-to-bottom. */
export const useStickToBottom = (_opts?: unknown) => useChatScroll();

const ChatScrollContext = createContext<ChatScroll | null>(null);

export function useChatScrollContext(): ChatScroll {
  const c = useContext(ChatScrollContext);
  if (!c) throw new Error("useChatScrollContext must be used inside <Conversation>");
  return c;
}

export type ConversationProps = ComponentProps<"div"> & {
  instance?: ChatScroll;
  /** Accepted for compatibility; scrolling is always immediate. */
  initial?: unknown;
  resize?: unknown;
  children?: ReactNode;
};

export const Conversation = ({ className, instance, initial: _i, resize: _r, children, ...props }: ConversationProps) => {
  const own = useChatScroll();
  const s = instance ?? own;
  return (
    <ChatScrollContext.Provider value={s}>
      <div className={cn("relative flex-1 overflow-hidden", className)} role="log" {...props}>
        {children}
      </div>
    </ChatScrollContext.Provider>
  );
};

export type ConversationContentProps = ComponentProps<"div"> & { scrollClassName?: string };

export const ConversationContent = ({ className, scrollClassName, ...props }: ConversationContentProps) => {
  const s = useChatScrollContext();
  // The controller object is rebuilt on every render (it carries isAtBottom),
  // so the listeners must NOT depend on its identity: re-running this setup
  // re-scrolled to the bottom, and a render happens exactly when you scroll
  // far enough up for the arrow to appear, which yanked you back down. Read
  // the latest controller through a ref; set up once per mount.
  const live = useRef(s);
  live.current = s;
  useLayoutEffect(() => {
    const s = live.current;
    const el = s.scrollRef.current;
    const content = s.contentRef.current;
    if (!el || !content) return;
    el.scrollTop = el.scrollHeight;
    let raf = 0;
    const pin = () => {
      if (!s.pinned.current) return;
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        if (s.pinned.current) el.scrollTop = el.scrollHeight;
      });
    };
    // The viewport itself shrinks or grows when the composer below changes
    // height; follow that only for a real change, never a sub-pixel wobble
    // (at 90% zoom an autosizing input can jitter by 1px per keystroke, and
    // re-pinning on each made the replies shake while typing).
    let lastH = el.clientHeight;
    const roContent = new ResizeObserver(pin);
    const roViewport = new ResizeObserver(() => {
      const h = el.clientHeight;
      if (Math.abs(h - lastH) < 2) return;
      lastH = h;
      pin();
    });
    roContent.observe(content);
    roViewport.observe(el);
    // Opening or closing something yourself (a tool list, a collapsible) is
    // reading, not waiting for the reply: stop following the bottom, or the
    // section you just opened would be carried away as it grows.
    const onToggle = (e: Event) => {
      const t = e.target as HTMLElement | null;
      if (!t || !t.closest("button, [role=button], summary, [data-state]")) return;
      if (t.closest("a[href]")) return;
      s.pinned.current = false;
    };
    content.addEventListener("click", onToggle, true);
    // Scrolling up is intent: stop following the bottom at once. Waiting for
    // the scroll event's distance check lost that race while a reply streamed
    // (each frame's growth re-pinned before the gap passed the slack), so a
    // long conversation could not be scrolled up at all.
    const release = () => {
      s.pinned.current = false;
    };
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY < 0) release();
    };
    let touchY = 0;
    const onTouchStart = (e: TouchEvent) => {
      touchY = e.touches[0]?.clientY ?? 0;
    };
    const onTouchMove = (e: TouchEvent) => {
      if ((e.touches[0]?.clientY ?? 0) > touchY + 4) release();
    };
    const onKey = (e: KeyboardEvent) => {
      if (["PageUp", "ArrowUp", "Home"].includes(e.key)) release();
    };
    // Grabbing the scrollbar (a press on the scroll container itself).
    const onDown = (e: MouseEvent) => {
      if (e.target === el) release();
    };
    el.addEventListener("wheel", onWheel, { passive: true });
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: true });
    el.addEventListener("keydown", onKey);
    el.addEventListener("mousedown", onDown);
    const onScroll = () => {
      const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
      // Following the bottom is a plain flag: no render on every crossing.
      s.pinned.current = gap <= PIN_SLACK_PX;
      if (!s.arrowShown.current && gap > ARROW_SHOW_PX) {
        s.arrowShown.current = true;
        live.current.setIsAtBottom(false);
      } else if (s.arrowShown.current && gap <= ARROW_HIDE_PX) {
        s.arrowShown.current = false;
        live.current.setIsAtBottom(true);
      }
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      cancelAnimationFrame(raf);
      roContent.disconnect();
      roViewport.disconnect();
      content.removeEventListener("click", onToggle, true);
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("keydown", onKey);
      el.removeEventListener("mousedown", onDown);
      el.removeEventListener("scroll", onScroll);
    };
    // The refs are stable for the life of the controller.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <div
      ref={s.scrollRef}
      className={cn("h-full w-full overflow-y-auto", scrollClassName)}
      // No scroll anchoring: the browser's own anchoring would fight the pin.
      style={{ scrollbarGutter: "stable", overflowAnchor: "none" }}
    >
      <div ref={s.contentRef} className={cn("flex flex-col gap-8 p-4", className)} {...props} />
    </div>
  );
};

export type ConversationEmptyStateProps = ComponentProps<"div"> & {
  title?: string;
  description?: string;
  icon?: React.ReactNode;
};

export const ConversationEmptyState = ({
  className,
  title = "No messages yet",
  description = "Start a conversation to see messages here",
  icon,
  children,
  ...props
}: ConversationEmptyStateProps) => (
  <div className={cn("flex size-full flex-col items-center justify-center gap-3 p-8 text-center", className)} {...props}>
    {children ?? (
      <>
        {icon && <div className="text-muted-foreground">{icon}</div>}
        <div className="space-y-1">
          <h3 className="font-medium text-sm">{title}</h3>
          {description && <p className="text-muted-foreground text-sm">{description}</p>}
        </div>
      </>
    )}
  </div>
);

export type ConversationScrollButtonProps = ComponentProps<typeof Button>;

export const ConversationScrollButton = ({ className, ...props }: ConversationScrollButtonProps) => {
  const { isAtBottom, scrollToBottom } = useChatScrollContext();
  return (
    !isAtBottom && (
      <Button
        className={cn("absolute bottom-4 left-[50%] translate-x-[-50%] rounded-full", className)}
        onClick={scrollToBottom}
        size="icon"
        type="button"
        variant="outline"
        {...props}
      >
        <ArrowDownIcon className="size-4" />
      </Button>
    )
  );
};
