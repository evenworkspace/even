import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { SwitchDot } from "@/components/BarMenu";
import { ModePicker } from "@/components/AppearanceControls";
import { SettingsWindow, type SettingGroup } from "@/components/SettingsWindow";
import { outdated, updatesPhrase, useAgentUpdates, watchAgentUpdates } from "@/lib/agentUpdates";
import type { ThemeMode } from "@/lib/theme";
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
import { CodingAgentsDialog, OPEN_CODING_AGENTS } from "@/components/CodingAgentsDialog";
import { VaultDialog } from "@/components/VaultDialog";
import { ScoreboardDialog } from "@/components/ScoreboardDialog";
import { AgentUsageDialog } from "@/components/AgentUsageDialog";
import { EnableIntegrationDialog } from "@/components/EnableIntegrationDialog";
import { useIntegrations, type Integration } from "@/lib/integrations";
import type { AgentInfo } from "@/lib/agents";
import { detectAgents } from "@/lib/agentPackages";
import { setMode } from "@/lib/ea";
import { emitShortcut, onShortcut, useShortcuts, withCombo } from "@/lib/shortcuts";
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

// The gear in the top bar: the Settings window and every dialog it opens.
const OPEN_SETTINGS = "even:open-settings";
/** Open the Settings window at one of its categories. */
export const openSettingsAt = (group: string) => window.dispatchEvent(new CustomEvent(OPEN_SETTINGS, { detail: group }));

export function SettingsMenu({ mode, onMode, textSize }: { mode: ThemeMode; onMode: (m: ThemeMode) => void; textSize: ReactNode }) {
  const [open, setOpen] = useState(false);
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  const [themesOpen, setThemesOpen] = useState(false);
  const [accountOpen, setAccountOpen] = useState(false);
  const [accountSection, setAccountSection] = useState<CloudDialogMode>("account");
  const [pagerOpen, setPagerOpen] = useState(false);
  const [telegramOpen, setTelegramOpen] = useState(false);
  const [auditOpen, setAuditOpen] = useState(false);
  const [passkeysOpen, setPasskeysOpen] = useState(false);
  const [vaultOpen, setVaultOpen] = useState(false);
  const [agentsOpen, setAgentsOpen] = useState(false);
  const [scoreboardOpen, setScoreboardOpen] = useState(false);
  const [usageOpen, setUsageOpen] = useState(false);
  const [pager, setPager] = useState<PagerStatus | null>(null);
  const [telegram, setTelegram] = useState<TelegramStatus | null>(null);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [available, setAvailable] = useState(false);
  const [sync, setSync] = useState<SyncStatus>(syncStatus());
  const agents = useAgentUpdates();
  useEffect(watchAgentUpdates, []);
  const updates = outdated(agents.list).length;

  // The top-bar quick-access palette icon (and anywhere else) opens the Themes
  // gallery through this bus; SettingsMenu owns the single ThemePicker instance.
  useEffect(() => onThemePickerRequest(() => setThemesOpen(true)), []);
  const [openTo, setOpenTo] = useState<string>();
  useEffect(() => {
    const show = (e: Event) => {
      setOpenTo((e as CustomEvent<string>).detail);
      setOpen(true);
    };
    window.addEventListener(OPEN_SETTINGS, show);
    return () => window.removeEventListener(OPEN_SETTINGS, show);
  }, []);
  useEffect(() => {
    if (!open) setOpenTo(undefined);
  }, [open]);
  const integrations = useIntegrations();
  const [managing, setManaging] = useState<Integration | null>(null);
  const [found, setFound] = useState<AgentInfo[]>([]);
  const manage = (i: Integration) =>
    void detectAgents()
      .catch(() => [])
      .then((a) => {
        setFound(a);
        setManaging(i);
      });
  // Likewise the top bar's Coding agents icon.
  useEffect(() => {
    const show = () => setAgentsOpen(true);
    window.addEventListener(OPEN_CODING_AGENTS, show);
    return () => window.removeEventListener(OPEN_CODING_AGENTS, show);
  }, []);

  // And the commands that open any of these (shortcuts, the menu, the palette).
  const shown = useRef<(id: string) => void>(() => {});
  shown.current = (id) => {
    const remote = !pager?.disabled_by_policy;
    switch (id) {
      case "show-settings":
        return setOpen((v) => !v);
      case "show-themes": return setThemesOpen(true);
      case "show-coding-agents": return setAgentsOpen(true);
      case "show-vault": return setVaultOpen(true);
      case "show-passkeys": return setPasskeysOpen(true);
      case "show-audit": return setAuditOpen(true);
      case "show-scoreboard": return setScoreboardOpen(true);
      case "show-usage": return setUsageOpen(true);
      case "show-feedback": return setFeedbackOpen(true);
      case "show-phone": return void (remote && setPagerOpen(true));
      case "show-telegram": return void (remote && setTelegramOpen(true));
      case "show-tour":
        setMode("workspace");
        return startTour();
      case "show-account":
      case "show-sync":
        if (id === "show-sync" && sync.state === "policy-disabled") return;
        setAccountSection(id === "show-sync" ? "sync" : "account");
        return setAccountOpen(true);
    }
  };
  useEffect(() => onShortcut((id) => shown.current(id)), []);
  useShortcuts();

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

  const go = (f: () => void) => () => {
    setOpen(false);
    f();
  };
  const button = (label: string, f: () => void) => (
    <Button variant="outline" size="sm" className="h-7 px-2.5 text-[12px]" onClick={go(f)}>
      {label}
    </Button>
  );
  const command = (label: string, id: string) => button(label, () => emitShortcut(id));

  const remote = !pager?.disabled_by_policy;
  const groups: SettingGroup[] = [
    {
      id: "general", label: "General", icon: Icons.settings,
      rows: [
        { id: "updates", title: "Updates", about: "See if there is a newer version of Even.", words: "version upgrade", control: command("Check", "check-updates") },
        { id: "shortcuts", title: "Keyboard shortcuts", about: "See every shortcut and pick your own keys.", words: "keys hotkeys commands", control: command("Open", "shortcuts-help") },
      ],
    },
    {
      id: "appearance", label: "Appearance", icon: Icons.palette,
      rows: [
        { id: "themes", title: "Themes", about: "Colours, fonts and shapes for the whole app.", words: "colors skin look", control: button("Open", () => setThemesOpen(true)) },
        { id: "mode", title: "Light or dark", about: "Auto follows this computer.", words: "theme mode night system", control: <ModePicker mode={mode} onMode={onMode} /> },
        { id: "text-size", title: "Text size", about: "Makes everything in Even bigger or smaller.", words: "zoom font scale", control: textSize },
      ],
    },
    {
      id: "agents", label: "Agents", icon: Icons.codingAgents, badge: updates,
      rows: [
        { id: "agents", title: "Coding agents", about: "What is installed, and the MCPs and skills each one uses.", words: "claude codex opencode grok gemini update", status: updates ? updatesPhrase(agents.list) : undefined, control: button("Open", () => setAgentsOpen(true)) },
        { id: "usage", title: "Usage", about: "Cost, tokens and plan limits of every agent.", words: "cost tokens limits spend price money quota", control: button("Open", () => setUsageOpen(true)) },
        { id: "memory", title: "Project memory", about: "What agents have learned in your projects. Experimental.", words: "graph context", control: button("Open", () => window.dispatchEvent(new CustomEvent("even-open-memory"))) },
        { id: "scoreboard", title: "Scoreboard", about: "How your agents did on past work.", words: "results stats", control: button("Open", () => setScoreboardOpen(true)) },
      ],
    },
    {
      id: "assistant", label: "Assistant", icon: Icons.assistant,
      rows: [
        { id: "assistant-model", title: "Agent and model", about: "What your assistant runs on.", words: "claude codex opencode", control: command("Choose", "ea-model") },
        { id: "assistant-memory", title: "What it remembers", about: "Facts your assistant keeps about you and your work.", words: "memory forget", control: command("Open", "ea-memory") },
        { id: "assistant-window", title: "Its own window", about: "Keep the assistant beside your work.", words: "detach separate", control: command("Switch", "detach-assistant") },
      ],
    },
    {
      id: "integrations", label: "Integrations", icon: Icons.integrations,
      rows: integrations.items.map((i) => ({
        id: `integration-${i.id}`,
        title: i.name,
        about: i.summary,
        words: `integration connect ${i.categories.join(" ")} ${i.auth.cli?.bin ?? ""}`,
        status: i.enabled ? "On" : undefined,
        control: button(i.enabled ? "Manage" : i.id === "github" ? "Connect" : "Turn on", () => manage(i)),
      })),
    },
    ...(remote
      ? [{
          id: "remote", label: "Phone and Telegram", icon: Icons.chat,
          rows: [
            { id: "phone", title: "Phone", about: "Chat with your assistant and answer approvals from your phone.", words: "pager mobile pair", status: pagerRowLabel(pager), control: button("Set up", () => setPagerOpen(true)) },
            { id: "telegram", title: "Telegram", about: "Use your assistant from a Telegram chat.", words: "bot message", status: telegramRowLabel(telegram), control: button("Set up", () => setTelegramOpen(true)) },
          ],
        }]
      : []),
    {
      id: "privacy", label: "Privacy and security", icon: Icons.key,
      rows: [
        { id: "vault", title: "Vault", about: "Cards, codes and logins your assistant can use without seeing them.", words: "password payment 2fa totp", control: button("Open", () => setVaultOpen(true)) },
        { id: "passkeys", title: "Passkeys", about: "Sign in to websites without a password.", words: "touch id webauthn", control: button("Open", () => setPasskeysOpen(true)) },
        { id: "activity", title: "Activity log", about: "What agents did on this computer.", words: "audit ledger history", control: button("Open", () => setAuditOpen(true)) },
        {
          id: "analytics", title: "Anonymous usage analytics", words: "telemetry tracking data",
          about: `Helps us fix bugs. Never your code, terminal output, prompts, files or web addresses.${available ? "" : " Off in this build."}`,
          control: (
            <button role="switch" aria-checked={!!enabled} aria-label="Anonymous usage analytics" onClick={toggle} className="flex rounded-full outline-none focus-visible:ring-2 focus-visible:ring-ring">
              <SwitchDot on={!!enabled} />
            </button>
          ),
        },
        { id: "collect", title: "What we collect", about: "The full list, on our website.", words: "policy telemetry analytics", control: button("Read", () => openInEvenBrowser("https://eventerm.com/privacy")) },
      ],
    },
    {
      id: "account", label: "Account", icon: Icons.company,
      rows: [
        { id: "account", title: "Account and plan", about: "Sign in, your plan and your organization.", words: "billing subscription login team", control: button("Open", () => (setAccountSection("account"), setAccountOpen(true))) },
        ...(sync.state !== "policy-disabled"
          ? [{ id: "sync", title: "Settings sync", about: "The same settings on all your computers, encrypted.", words: "cloud backup", status: syncRowLabel(sync), control: button("Open", () => (setAccountSection("sync"), setAccountOpen(true))) }]
          : []),
      ],
    },
    {
      id: "help", label: "Help", icon: Icons.info,
      rows: [
        { id: "tour", title: "Take the tour", about: "Four short steps around the workspace.", words: "guide learn", control: button("Start", () => (setMode("workspace"), startTour())) },
        { id: "feedback", title: "Send feedback", about: "Report a problem or share an idea.", words: "bug support contact", control: button("Write", () => setFeedbackOpen(true)) },
      ],
    },
  ];

  return (
    <div className="relative">
      <button
        title={updates ? `Settings (${updatesPhrase(agents.list)})` : withCombo("Settings", "show-settings")}
        aria-label="Settings"
        data-tour="settings"
        data-even-ui="settings-trigger"
        onClick={() => setOpen(true)}
        className="flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
      >
        <Icon icon={Icons.settings} size={17} />
      </button>
      {updates > 0 && (
        <span
          aria-hidden
          className="pointer-events-none absolute -right-0.5 -top-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-primary px-0.5 text-[9.5px] font-semibold leading-none text-primary-foreground"
        >
          {updates}
        </span>
      )}
      <SettingsWindow open={open} onOpenChange={setOpen} groups={groups} openTo={openTo} />
      {managing && (
        <EnableIntegrationDialog
          integration={managing}
          agents={found}
          onClose={() => setManaging(null)}
          onEnable={(ids, auth) => integrations.enable(managing.id, ids, auth)}
          onDisable={() => integrations.disable(managing.id)}
        />
      )}
      <FeedbackDialog open={feedbackOpen} onOpenChange={setFeedbackOpen} />
      <PagerDialog open={pagerOpen} onOpenChange={setPagerOpen} />
      <TelegramDialog open={telegramOpen} onOpenChange={setTelegramOpen} />
      <AuditDialog open={auditOpen} onOpenChange={setAuditOpen} />
      <PasskeysDialog open={passkeysOpen} onOpenChange={setPasskeysOpen} />
      <CodingAgentsDialog open={agentsOpen} onOpenChange={setAgentsOpen} />
      <VaultDialog open={vaultOpen} onOpenChange={setVaultOpen} />
      <ScoreboardDialog open={scoreboardOpen} onOpenChange={setScoreboardOpen} />
      <AgentUsageDialog open={usageOpen} onOpenChange={setUsageOpen} />
      <ThemePicker open={themesOpen} onOpenChange={setThemesOpen} />
      <CloudAccountDialog
        open={accountOpen}
        onOpenChange={setAccountOpen}
        openTo={accountSection}
      />
    </div>
  );
}
