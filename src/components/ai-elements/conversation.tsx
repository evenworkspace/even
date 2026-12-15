"use client";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { ArrowDownIcon } from "lucide-react";
import type { ComponentProps, MutableRefObject, ReactNode } from "react";
import { createContext, useCallback, useContext, useLayoutEffect, useRef, useState } from "react";
import { attachChatScroll, jumpToEnd, type ChatScrollState } from "./chat-scroll";

// A chat scroll area that stays pinned to the bottom while you are there.
//
// This replaces use-stick-to-bottom, whose spring/"instant" loop keeps nudging
// scrollTop toward a target it cannot land on exactly at fractional zoom
// (Even runs at 90% by default): the message list shook up and down while an
// agent streamed, and kept shaking after it finished. Here there is no
// animation loop at all. When the content grows and you were at the bottom,
// scrollTop is set to the end once per frame; scrolling up more than a few
// lines lets go, and the arrow button (or sending) pins it again. The
// listeners live in ./chat-scroll (tested against a model of the frame loop).

export type ChatScroll = ChatScrollState & {
  scrollRef: MutableRefObject<HTMLDivElement | null>;
  contentRef: MutableRefObject<HTMLDivElement | null>;
  pinned: MutableRefObject<boolean>;
  /** Whether the jump-to-bottom arrow is showing (mirrors !isAtBottom, readable from listeners). */
  arrowShown: MutableRefObject<boolean>;
  isAtBottom: boolean;
  scrollToBottom: () => void;
  /** A reply finished: end at the bottom unless the user scrolled up since
   *  the last jump there (sending). Clicks inside the thread only pause
   *  following while the reply streams; they do not count as scrolling up. */
  settle: () => void;
};

/** A scroll controller to hand to <Conversation instance={...}> when the
 *  caller needs `scrollToBottom()` (e.g. after sending a message). */
export function useChatScroll(): ChatScroll {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const pinned = useRef(true);
  const away = useRef(false);
  const ownTop = useRef(0);
  const arrowShown = useRef(false);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const state = useRef<ChatScrollState>({ pinned, away, ownTop, arrowShown, setIsAtBottom }).current;
  const scrollToBottom = useCallback(() => {
    jumpToEnd(state, scrollRef.current);
    // Once more after React commits whatever triggered this (a new message).
    requestAnimationFrame(() => {
      if (pinned.current) jumpToEnd(state, scrollRef.current);
    });
  }, [state]);
  const settle = useCallback(() => {
    if (!away.current) scrollToBottom();
  }, [scrollToBottom]);
  return { scrollRef, contentRef, pinned, away, ownTop, arrowShown, isAtBottom, setIsAtBottom, scrollToBottom, settle };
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
    // setIsAtBottom is read through `live`, so a fresh controller is honoured.
    return attachChatScroll({ ...s, setIsAtBottom: (v) => live.current.setIsAtBottom(v) }, el, content);
    // The refs are stable for the life of the controller.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <div
      ref={s.scrollRef}
      data-chat-scroll
      className={cn("h-full w-full overflow-y-auto", scrollClassName)}
      // No scroll anchoring: the browser's own anchoring would fight the pin.
      style={{ overflowAnchor: "none" }}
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
