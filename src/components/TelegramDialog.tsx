import { useCallback, useEffect, useState } from "react";
import { Send, ShieldAlert, Trash2 } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import { usePins } from "@/lib/pins";
import {
  telegramAllowPayments,
  telegramCanApprove,
  telegramClearToken,
  telegramPairBegin,
  telegramSetEnabled,
  telegramSetFolder,
  telegramSetToken,
  telegramStatus,
  telegramTest,
  telegramUnpair,
  type TelegramPair,
  type TelegramStatus,
} from "@/lib/telegram";
import { plainError } from "@/lib/plainError";

// The codebase has no ui/switch primitive; this matches the one SettingsMenu
// hand-rolls so the two settings surfaces look identical.
function Toggle({
  checked,
  onChange,
  uiId,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  uiId?: string;
}) {
  return (
    <button
      role="switch"
      data-even-ui={uiId}
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={cn(
        "inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors",
        checked ? "bg-primary" : "bg-muted-foreground/40"
      )}
    >
      <span
        className={cn(
          "inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm ring-1 ring-black/5 transition-transform",
          checked ? "translate-x-[15px]" : "translate-x-0.5"
        )}
      />
    </button>
  );
}

// Telegram surface settings: bot token, pairing, and the folder allowlist.
//
// The allowlist is the point of this dialog. Telegram is not end-to-end
// encrypted the way the phone pager is, so nothing is reachable until the user
// names the folders they are willing to expose — and the warning below is the
// one place that trade-off is stated plainly.
export function TelegramDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [status, setStatus] = useState<TelegramStatus | null>(null);
  const [token, setToken] = useState("");
  const [pair, setPair] = useState<TelegramPair | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [canApprove, setCanApprove] = useState<boolean | null>(null);
  const { pins } = usePins();
  useOverlay(open);

  const refresh = useCallback(() => {
    telegramStatus().then(setStatus).catch(() => {});
    telegramCanApprove().then(setCanApprove).catch(() => setCanApprove(null));
  }, []);

  useEffect(() => {
    if (!open) return;
    setError(null);
    setNotice(null);
    setPair(null);
    refresh();
  }, [open, refresh]);

  // While a pair code is outstanding, poll so the dialog flips to "paired"
  // as soon as the phone redeems it.
  useEffect(() => {
    if (!open || !pair || status?.paired) return;
    const t = setInterval(refresh, 2000);
    return () => clearInterval(t);
  }, [open, pair, status?.paired, refresh]);

  const run = async (fn: () => Promise<void>) => {
    setError(null);
    setNotice(null);
    setBusy(true);
    try {
      await fn();
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(false);
      refresh();
    }
  };

  const saveToken = () =>
    run(async () => {
      const username = await telegramSetToken(token.trim());
      setToken("");
      setNotice(username ? `Connected to @${username}.` : "Bot token saved.");
    });

  const beginPair = () =>
    run(async () => {
      setPair(await telegramPairBegin());
    });

  const enabled = status?.enabled ?? false;
  const hasToken = status?.has_token ?? false;
  const paired = status?.paired ?? false;
  const folders = status?.folders ?? [];
  const isOn = (path: string) =>
    folders.some((f) => f.replace(/\/$/, "") === path.replace(/\/$/, ""));

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-md" data-even-private="pairing">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Send size={16} className="text-primary" />
            Telegram
          </DialogTitle>
          <DialogDescription>
            Launch an agent, chat with it, and approve its actions from Telegram.
          </DialogDescription>
        </DialogHeader>

        <div className="flex flex-col gap-3">
          <div className="flex gap-2 rounded-md border border-destructive/30 bg-destructive/5 px-3 py-2">
            <ShieldAlert size={15} className="mt-0.5 shrink-0 text-destructive" />
            <p className="text-[11px] leading-relaxed text-muted-foreground">
              <span className="font-medium text-foreground">Not end-to-end encrypted.</span>{" "}
              Unlike phone approvals, everything an agent prints here, including source,
              diffs, file paths and terminal output, is readable by Telegram and by anyone
              holding the bot token. Credential-shaped strings are masked on the way out,
              but treat that as a safety net, not a guarantee. Only enable folders you
              accept that for.
            </p>
          </div>

          {/* 1. Bot token */}
          {hasToken ? (
            <div className="flex items-center gap-2 rounded-md border border-border px-3 py-2">
              <Send size={14} className="text-muted-foreground" />
              <span className="text-[13px] font-medium">
                {status?.bot_username ? `@${status.bot_username}` : "Bot connected"}
              </span>
              <button
                title="Remove bot token"
                onClick={() => run(async () => void (await telegramClearToken()))}
                className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-destructive"
              >
                <Trash2 size={13} />
              </button>
            </div>
          ) : (
            <div className="flex flex-col gap-1.5">
              <Input
                value={token}
                onChange={(e) => setToken(e.currentTarget.value)}
                data-even-ui="telegram-token"
                placeholder="Bot token from @BotFather"
                spellCheck={false}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && token.trim()) saveToken();
                }}
              />
              <p className="text-[11px] leading-relaxed text-muted-foreground">
                Message @BotFather on Telegram, send /newbot, and paste the token it gives
                you. It is stored in your OS keychain.
              </p>
              <Button
                data-even-ui="telegram-connect"
                onClick={saveToken}
                disabled={busy || !token.trim()}
              >
                Connect bot
              </Button>
            </div>
          )}

          {/* 2. Master switch */}
          {hasToken && (
            <label className="flex items-center gap-2.5 rounded-md border border-border px-3 py-2">
              <Toggle
                uiId="telegram-enable"
                checked={enabled}
                onChange={(v) => run(async () => void (await telegramSetEnabled(v)))}
              />
              <span className="text-[13px]">Enable Telegram surface</span>
            </label>
          )}

          {/* 3. Pair a chat */}
          {hasToken && enabled && (
            paired ? (
              <div className="flex items-center gap-2 rounded-md border border-border px-3 py-2">
                <Icon icon={Icons.check} size={13} className="text-success" />
                <span className="text-[13px]">
                  Paired with {status?.chat_label || "Telegram"}
                </span>
                <button
                  title="Unpair"
                  onClick={() => run(async () => void (await telegramUnpair()))}
                  className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-destructive"
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ) : pair ? (
              <div className="flex flex-col items-center gap-2 rounded-md border border-border p-3">
                <button
                  data-even-ui="telegram-pair-code"
                  title="Copy pair code"
                  onClick={() => {
                    void navigator.clipboard?.writeText(pair.code);
                    setNotice("Pair code copied.");
                  }}
                  className="rounded px-2 py-0.5 font-mono text-[18px] font-semibold tracking-[0.2em] hover:bg-accent"
                >
                  {pair.code}
                </button>
                {pair.link && (
                  <a
                    href={pair.link}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[12px] text-primary underline-offset-2 hover:underline"
                  >
                    Open the bot and pair
                  </a>
                )}
                <p className="text-center text-[11px] leading-relaxed text-muted-foreground">
                  Or send <code>/pair {pair.code}</code> to your bot. Waiting...
                </p>
              </div>
            ) : (
              <Button data-even-ui="telegram-pair" onClick={beginPair} disabled={busy}>
                Pair a Telegram chat
              </Button>
            )
          )}

          {hasToken && enabled && paired && canApprove === false && (
            <div className="flex items-center gap-2 rounded-md border border-border px-3 py-2">
              <p className="text-[12px] leading-relaxed text-muted-foreground">
                This chat cannot approve payments or saved details. Allow it only if you are the
                one who reads it. If an agent has used Telegram in Even, restart Even first.
              </p>
              <Button
                size="sm"
                variant="outline"
                className="ml-auto"
                disabled={busy}
                onClick={() => run(telegramAllowPayments)}
              >
                Allow
              </Button>
            </div>
          )}

          {/* 4. Folder allowlist */}
          {hasToken && enabled && paired && (
            <div className="flex flex-col gap-1.5">
              <p className="text-[11px] font-medium text-muted-foreground">
                Folders Telegram may reach
              </p>
              {pins.length === 0 ? (
                <p className="text-[12px] leading-relaxed text-muted-foreground">
                  Pin a folder in Even first, then enable it here.
                </p>
              ) : (
                pins.map((p) => (
                  <label
                    key={p.path}
                    className="flex items-center gap-2.5 rounded-md border border-border px-3 py-1.5"
                  >
                    <Toggle
                      uiId={`telegram-folder-${p.path}`}
                      checked={isOn(p.path)}
                      onChange={(v) =>
                        run(async () => {
                          const next = await telegramSetFolder(p.path, v);
                          setStatus((s) => (s ? { ...s, folders: next } : s));
                        })
                      }
                    />
                    <span className="truncate text-[13px]">{p.name}</span>
                  </label>
                ))
              )}
            </div>
          )}

          {paired && (
            <Button
              variant="outline"
              onClick={() => run(async () => {
                await telegramTest();
                setNotice("Test message sent.");
              })}
              disabled={busy}
            >
              Send a test message
            </Button>
          )}

          {notice && (
            <p className="flex items-center gap-1.5 text-[12px] text-success">
              <Icon icon={Icons.check} size={13} />
              {notice}
            </p>
          )}
          {error && <p className="text-[12px] leading-relaxed text-destructive">{error}</p>}

          <p className="text-[11px] leading-relaxed text-muted-foreground">
            In Telegram, send <code>/new</code> to launch an agent, then just type to talk to
            it. <code>/status</code> shows what is running and <code>/stop</code> closes the
            chat. Approval gates from these folders arrive as Approve/Deny cards.
          </p>
        </div>

        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
