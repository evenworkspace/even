import { useEffect, useRef, useState } from "react";
import { Cloud, FolderSync, Send, Smartphone } from "lucide-react";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { telemetryStatus, telemetrySetConsent } from "@/lib/telemetry";
import { setSentryEnabled } from "@/lib/sentry";
import { startTour } from "@/lib/tour";
import { FeedbackDialog } from "@/components/FeedbackDialog";
import { ThemePicker } from "@/components/ThemePicker";
import { CloudAccountDialog, type CloudDialogMode } from "@/components/CloudAccountDialog";
import { PagerDialog } from "@/components/PagerDialog";
import { TelegramDialog } from "@/components/TelegramDialog";
import { AuditDialog } from "@/components/AuditDialog";
import { PasskeysDialog } from "@/components/PasskeysDialog";
import { ScoreboardDialog } from "@/components/ScoreboardDialog";
import { onThemePickerRequest } from "@/lib/themePickerBus";
import {
  pagerRowLabel,
  pagerStatus,
  startPagerRealtime,
  type PagerStatus,
} from "@/lib/pager";
import { telegramRowLabel, telegramStatus, type TelegramStatus } from "@/lib/telegram";
import {
  onSyncStatus,
  startSettingsSync,
  syncStatus,
  type SyncStatus,
} from "@/lib/sync";

function syncRowLabel(status: SyncStatus): string {
  switch (status.state) {
    case "ok":
      return status.syncedCount
        ? `On, ${status.syncedCount} setting${status.syncedCount === 1 ? "" : "s"}`
        : "On";
    case "offline":
      return "On, offline";
    case "locked":
      return "Locked";
    case "wrong-passphrase":
      return "Paused";
    case "policy-disabled":
      return "Managed";
    default:
      return "Off";
  }
}

// Top-bar settings dropdown. Currently the home for the anonymous-telemetry
// opt-out (disclosed at download, on by default). Room to grow.
export function SettingsMenu() {
  const [open, setOpen] = useState(false);
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  const [themesOpen, setThemesOpen] = useState(false);
  const [accountOpen, setAccountOpen] = useState(false);
  const [accountSection, setAccountSection] = useState<CloudDialogMode>("account");
  const [pagerOpen, setPagerOpen] = useState(false);
  const [telegramOpen, setTelegramOpen] = useState(false);
  const [auditOpen, setAuditOpen] = useState(false);
  const [passkeysOpen, setPasskeysOpen] = useState(false);
  const [scoreboardOpen, setScoreboardOpen] = useState(false);
  const [pager, setPager] = useState<PagerStatus | null>(null);
  const [telegram, setTelegram] = useState<TelegramStatus | null>(null);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [available, setAvailable] = useState(false);
  const [sync, setSync] = useState<SyncStatus>(syncStatus());
  const menuRef = useRef<HTMLDivElement>(null);
  useOverlay(open, menuRef);

  // The top-bar quick-access palette icon (and anywhere else) opens the Themes
  // gallery through this bus; SettingsMenu owns the single ThemePicker instance.
  useEffect(() => onThemePickerRequest(() => setThemesOpen(true)), []);

  // SettingsMenu is always mounted in the top bar, so it hosts the E2E
  // settings-sync engine start (idempotent) and mirrors its status.
  useEffect(() => {
    startSettingsSync();
    // Same hosting trick for memory sync: its scheduler lives in Rust and has
    // no session of its own, so the current access token is relayed from here
    // on sign-in and on every refresh. Does nothing while signed out.
    return onSyncStatus(setSync);
  }, []);

  // Same hosting trick for the Agent Pager realtime fast path: SettingsMenu
  // is always mounted, so phone answers arrive even with every dialog closed.
  useEffect(() => {
    startPagerRealtime();
    pagerStatus().then(setPager).catch(() => {});
    telegramStatus().then(setTelegram).catch(() => {});
  }, []);

  useEffect(() => {
    if (!open) return;
    pagerStatus().then(setPager).catch(() => {});
    telegramStatus().then(setTelegram).catch(() => {});
    telemetryStatus()
      .then((s) => {
        setEnabled(s.enabled);
        setAvailable(s.available);
      })
      .catch(() => {});
  }, [open]);

  const toggle = async () => {
    const next = !enabled;
    setEnabled(next);
    try {
      await telemetrySetConsent(next);
      await setSentryEnabled(next);
    } catch {
      /* reflected on next open */
    }
  };

  return (
    <div className="relative">
      <button
        title="Settings"
        data-tour="settings"
        data-even-ui="settings-trigger"
        onClick={() => setOpen((v) => !v)}
        className={
          "flex h-7 w-7 items-center justify-center rounded hover:bg-accent " +
          (open ? "text-primary" : "text-muted-foreground hover:text-foreground")
        }
      >
        <Icon icon={Icons.settings} size={17} />
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 w-72 rounded border border-border bg-popover p-1 shadow-xl"
          >
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">Appearance</div>
            <button
              data-even-ui="settings-themes"
              onClick={() => {
                setOpen(false);
                setThemesOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.palette} size={13} className="text-muted-foreground" />
              Themes
            </button>

            <div className="my-1 h-px bg-border" />
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">
              Experimental
            </div>
            <button
              data-even-ui="settings-memory"
              onClick={() => {
                setOpen(false);
                window.dispatchEvent(new CustomEvent("even-open-memory"));
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.brain} size={13} className="text-muted-foreground" />
              Memory
              <span className="ml-auto rounded border border-border/70 px-1 py-px text-[9px] uppercase tracking-wide text-muted-foreground">
                Experimental
              </span>
            </button>

            <div className="my-1 h-px bg-border" />
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">Activity</div>
            <button
              onClick={() => {
                setOpen(false);
                setAuditOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.eye} size={13} className="text-muted-foreground" />
              Audit ledger
            </button>
            <button
              onClick={() => {
                setOpen(false);
                setScoreboardOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.star} size={13} className="text-muted-foreground" />
              Scoreboard
            </button>

            <div className="my-1 h-px bg-border" />
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">Account</div>
            <button
              onClick={() => {
                setOpen(false);
                setAccountSection("account");
                setAccountOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Cloud size={13} className="text-muted-foreground" />
              Account, plans & organization
            </button>
            {sync.state !== "policy-disabled" && (
              <button
                onClick={() => {
                  setOpen(false);
                  setAccountSection("sync");
                  setAccountOpen(true);
                }}
                className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
              >
                <FolderSync size={13} className="text-muted-foreground" />
                Settings sync
                <span className="ml-auto text-[10px] text-muted-foreground">
                  {syncRowLabel(sync)}
                </span>
              </button>
            )}
            {!pager?.disabled_by_policy && (
              <button
                onClick={() => {
                  setOpen(false);
                  setPagerOpen(true);
                }}
                className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
              >
                <Smartphone size={13} className="text-muted-foreground" />
                Phone approvals
                <span className="ml-auto text-[10px] text-muted-foreground">
                  {pagerRowLabel(pager)}
                </span>
              </button>
            )}
            {!pager?.disabled_by_policy && (
              <button
                onClick={() => {
                  setOpen(false);
                  setTelegramOpen(true);
                }}
                data-even-ui="settings-telegram"
                className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
              >
                <Send size={13} className="text-muted-foreground" />
                Telegram
                <span className="ml-auto text-[10px] text-muted-foreground">
                  {telegramRowLabel(telegram)}
                </span>
              </button>
            )}

            <div className="my-1 h-px bg-border" />
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">Privacy</div>
            <button
              data-even-ui="settings-passkeys"
              onClick={() => {
                setOpen(false);
                setPasskeysOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.key} size={14} className="text-muted-foreground" />
              Passkeys
            </button>
            <div className="px-2 pb-1.5 pt-1">
              <div className="flex items-center justify-between gap-3">
                <span className="text-[12px] font-medium">Anonymous usage analytics</span>
                <button
                  role="switch"
                  aria-checked={!!enabled}
                  onClick={toggle}
                  className={cn(
                    "inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors",
                    enabled ? "bg-primary" : "bg-muted-foreground/40"
                  )}
                >
                  <span
                    className={cn(
                      "inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm ring-1 ring-black/5 transition-transform",
                      enabled ? "translate-x-[15px]" : "translate-x-0.5"
                    )}
                  />
                </button>
              </div>
              <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
                Helps us fix bugs and see which features are used. No code, terminal output, prompts, file
                contents, or URLs are ever collected.
                {!available && " (inactive in this build.)"}
              </p>
              <button
                onClick={() => {
                  openInEvenBrowser("https://eventerm.com/privacy");
                  setOpen(false);
                }}
                className="mt-1.5 text-[11px] text-primary hover:underline"
              >
                What we collect
              </button>
            </div>

            <div className="my-1 h-px bg-border" />
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">
              Help
            </div>
            <button
              onClick={() => {
                setOpen(false);
                startTour();
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.star} size={13} className="text-muted-foreground" />
              Take the tour
            </button>
            <button
              onClick={() => {
                setOpen(false);
                setFeedbackOpen(true);
              }}
              className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-[12px] text-foreground hover:bg-accent"
            >
              <Icon icon={Icons.board} size={13} className="text-muted-foreground" />
              Send feedback
            </button>
          </div>
        </>
      )}
      <FeedbackDialog open={feedbackOpen} onOpenChange={setFeedbackOpen} />
      <PagerDialog open={pagerOpen} onOpenChange={setPagerOpen} />
      <TelegramDialog open={telegramOpen} onOpenChange={setTelegramOpen} />
      <AuditDialog open={auditOpen} onOpenChange={setAuditOpen} />
      <PasskeysDialog open={passkeysOpen} onOpenChange={setPasskeysOpen} />
      <ScoreboardDialog open={scoreboardOpen} onOpenChange={setScoreboardOpen} />
      <ThemePicker open={themesOpen} onOpenChange={setThemesOpen} />
      <CloudAccountDialog
        open={accountOpen}
        onOpenChange={setAccountOpen}
        openTo={accountSection}
      />
    </div>
  );
}
