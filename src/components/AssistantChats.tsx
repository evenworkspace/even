import { useState, type ReactNode } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Empty, PanelShell, useConfirm } from "@/components/AssistantPanels";
import {
  clearChat,
  compactChat,
  getActiveThread,
  isStreaming,
  peekThread,
  setActiveThread,
  setThreadTitle,
  startThread,
  threadBgTasks,
  threadUnread,
  useActiveThread,
  useChatMeta,
  useThreadList,
} from "@/lib/agentChatStore";
import type { ThreadInfo } from "@/lib/agentThreads";
import { chatsByDay, chatTitle, deleteChat, MAIN_CHAT } from "@/lib/eaChats";
import { EA_ID } from "@/lib/eaId";
import { cn } from "@/lib/utils";

// The side bar's first tab: every chat with the assistant. The main one stays
// on top; the ones the user started for a separate task follow, by day.

const SEARCH_FROM = 8;

/** Open a fresh side chat (none is stored until something is said in it). */
export function newChat() {
  const on = getActiveThread(EA_ID);
  if (on !== EA_ID && !peekThread(on)?.messages.length) return;
  startThread(EA_ID);
}

/** Working, something new, or nothing: the dot before a chat's name. */
function Dot({ id }: { id: string }) {
  const running = isStreaming(id) || (id === EA_ID ? false : threadBgTasks(id).length > 0);
  const label = running ? "Working" : threadUnread(id) ? "New" : "";
  if (!label) return null;
  return (
    <span
      role="img"
      aria-label={label}
      title={label}
      className={cn("h-1.5 w-1.5 shrink-0 rounded-full bg-primary", running && "animate-pulse")}
    />
  );
}

function RowButton({ label, icon, onClick, danger }: { label: string; icon: typeof Icons.edit; onClick: () => void; danger?: boolean }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={onClick}
      className={cn(
        "flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background hover:text-foreground",
        danger && "hover:text-destructive",
      )}
    >
      <Icon icon={icon} size={13} />
    </button>
  );
}

function Row({
  id,
  name,
  on,
  note,
  children,
}: {
  id: string;
  name: string;
  on: boolean;
  note?: string;
  children?: ReactNode;
}) {
  return (
    <div
      data-chat={id}
      className={cn(
        "group flex min-h-8 items-center gap-1 rounded-md pl-2 pr-1 transition-colors hover:bg-muted",
        on && "bg-muted",
      )}
    >
      <button
        type="button"
        data-even-ui="ea-chat-open"
        aria-current={on ? "true" : undefined}
        onClick={() => setActiveThread(EA_ID, id)}
        className="flex min-w-0 flex-1 items-center gap-2 py-1.5 text-left"
      >
        <span className="min-w-0 flex-1">
          <span className={cn("block truncate text-[13px] text-foreground/85", on && "font-medium text-foreground")} title={name}>
            {name}
          </span>
          {note && <span className="block truncate text-[11px] text-muted-foreground">{note}</span>}
        </span>
        <Dot id={id} />
      </button>
      {/* on the open chat, under the pointer, or reached with the keyboard */}
      <span className={cn("flex shrink-0 items-center", !on && "hidden group-focus-within:flex group-hover:flex")}>{children}</span>
    </div>
  );
}

/** Start the next turn fresh, with only the end of the chat. */
function CompactButton({ id }: { id: string }) {
  return (
    <RowButton
      label="Compact: keep only the end of this chat in context"
      icon={Icons.minimize}
      onClick={() => {
        compactChat(id);
        setActiveThread(EA_ID, id);
      }}
    />
  );
}

function SideChatRow({ t, on, confirming, setConfirm }: { t: ThreadInfo; on: boolean; confirming: boolean; setConfirm: (id: string | null) => void }) {
  const [name, setName] = useState<string | null>(null);
  const title = chatTitle(t);
  if (name !== null) {
    const save = () => {
      if (name.trim() && name.trim() !== title) setThreadTitle(t.key, name);
      setName(null);
    };
    return (
      <Input
        autoFocus
        aria-label="Chat name"
        value={name}
        onFocus={(e) => e.target.select()}
        onChange={(e) => setName(e.target.value)}
        onBlur={save}
        onKeyDown={(e) => {
          if (e.key === "Enter") save();
          if (e.key === "Escape") {
            e.preventDefault();
            setName(null);
          }
        }}
        className="h-8 text-[13px]"
      />
    );
  }
  return (
    <Row id={t.key} name={title} on={on}>
      {confirming ? (
        <button
          type="button"
          data-even-ui="ea-chat-delete"
          onClick={() => deleteChat(t.key)}
          className="h-6 rounded px-1.5 text-[11.5px] font-medium text-destructive hover:bg-background"
        >
          {isStreaming(t.key) ? "Stop and delete" : "Delete"}
        </button>
      ) : (
        <>
          {t.messages > 0 && <CompactButton id={t.key} />}
          {t.messages > 0 && <RowButton label="Rename" icon={Icons.edit} onClick={() => setName(title)} />}
          <RowButton label="Delete" icon={Icons.trash} danger onClick={() => (t.messages > 0 ? setConfirm(t.key) : deleteChat(t.key))} />
        </>
      )}
    </Row>
  );
}

export function ChatsPanel() {
  useChatMeta();
  const threads = useThreadList(EA_ID);
  const active = useActiveThread(EA_ID);
  const [q, setQ] = useState("");
  const [confirm, setConfirm] = useConfirm();
  const days = chatsByDay(threads, q);
  const side = chatsByDay(threads).reduce((n, d) => n + d.chats.length, 0);
  const mainShown = !q.trim() || MAIN_CHAT.toLowerCase().includes(q.trim().toLowerCase());
  const main = threads.find((t) => t.key === EA_ID);
  return (
    <PanelShell
      intro="Start a side chat for a separate task. Chats run side by side and share the same memory."
      action={
        <Button size="sm" variant="secondary" data-even-ui="ea-chat-new" className="h-7 w-full text-[12px]" onClick={newChat}>
          <Icon icon={Icons.chatNew} size={13} className="mr-1" /> New chat
        </Button>
      }
      search={q}
      onSearch={setQ}
      showSearch={side >= SEARCH_FROM || !!q}
    >
      {mainShown && (
        <Row id={EA_ID} name={MAIN_CHAT} on={active === EA_ID} note="Telegram, phone and routines arrive here">
          {!!main?.messages &&
            (confirm === EA_ID ? (
              <button
                type="button"
                onClick={() => {
                  clearChat(EA_ID);
                  setConfirm(null);
                }}
                className="h-6 rounded px-1.5 text-[11.5px] font-medium text-destructive hover:bg-background"
              >
                {peekThread(EA_ID)?.streaming ? "Stop and clear" : "Clear"}
              </button>
            ) : (
              <>
                <CompactButton id={EA_ID} />
                <RowButton label="Clear this chat" icon={Icons.trash} danger onClick={() => setConfirm(EA_ID)} />
              </>
            ))}
        </Row>
      )}
      {days.map((d) => (
        <section key={d.label} aria-label={d.label} className="pt-2">
          <h3 className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">{d.label}</h3>
          {d.chats.map((t) => (
            <SideChatRow key={t.key} t={t} on={t.key === active} confirming={confirm === t.key} setConfirm={setConfirm} />
          ))}
        </section>
      ))}
      {!days.length && !mainShown && <Empty text="No chat has that name." />}
    </PanelShell>
  );
}
