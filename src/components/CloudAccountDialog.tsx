import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Session } from "@supabase/supabase-js";
import {
  Activity,
  BookOpenCheck,
  Boxes,
  Building2,
  Check,
  CircleDollarSign,
  Copy,
  CreditCard,
  ExternalLink,
  Fingerprint,
  FolderSync,
  KeyRound,
  Laptop,
  ListChecks,
  LoaderCircle,
  LogOut,
  Network,
  RefreshCw,
  Shield,
  ShieldCheck,
  Users,
} from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { BrandMark } from "@/components/BrandMark";
import { cn } from "@/lib/utils";
import { useOverlay } from "@/lib/overlay";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import {
  billingPortal,
  checkout,
  cloud,
  controlPlaneHandoff,
  controlState,
  deviceContext,
  memberships,
  pollDesktopAuthentication,
  startDesktopAuthentication,
  syncOrganization,
  type CloudControlState,
  type CloudMembership,
  type CloudSyncResult,
  type DesktopAuthRequest,
} from "@/lib/cloud";
import {
  createDesktopAuthVerifier,
  isDesktopAuthRequestFresh,
  type CloudSection,
} from "@/lib/cloudCore";
import {
  disableSync,
  enableSync,
  onSyncStatus,
  syncNowSettings,
  syncPolicy,
  syncStatus,
  unlockSync,
  type SyncStatus,
} from "@/lib/sync";

export type CloudDialogMode = "account" | "sync" | "organization" | "control" | "plans";
type Mode = CloudDialogMode;

const PLAN_LABELS = {
  free: { name: "Free", price: "$0", note: "Everything local" },
  pro: { name: "Pro", price: "$20", note: "Advanced personal workflows" },
  team: { name: "Team", price: "$500", note: "5 seats included" },
  enterprise: { name: "Enterprise", price: "Custom", note: "SSO, SCIM, SIEM" },
} as const;

const CONTROL_LINKS: Array<{
  section: CloudSection;
  label: string;
  note: string;
  icon: typeof Users;
}> = [
  { section: "people", label: "People & seats", note: "Invite, role and license access", icon: Users },
  { section: "devices", label: "Device fleet", note: "Enrollment and policy convergence", icon: Laptop },
  { section: "policy", label: "Agent policy", note: "Publish signed organization policy", icon: Shield },
  { section: "catalog", label: "Shared catalog", note: "Approve exact packages and versions", icon: Boxes },
  { section: "approvals", label: "Approvals", note: "Review requests and quorum", icon: ListChecks },
  { section: "runs", label: "Live runs", note: "Operational agent state", icon: Activity },
  { section: "audit", label: "Audit ledger", note: "Search metadata and export evidence", icon: BookOpenCheck },
  { section: "billing", label: "Plan & billing", note: "Seats, invoices and payment methods", icon: CircleDollarSign },
  { section: "identity", label: "Identity", note: "SSO and SCIM lifecycle", icon: Network },
];

type BrowserAuthState = DesktopAuthRequest & { verifier: string };

function syncedAgo(iso: string | null): string {
  if (!iso) return "not yet";
  const seconds = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (seconds < 90) return "just now";
  if (seconds < 3600) return `${Math.round(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.round(seconds / 3600)} h ago`;
  return new Date(iso).toLocaleString();
}

const SYNC_SCOPE_COPY =
  "Syncs your theme, custom themes, saved layouts, sidebar preferences, and keyboard shortcut remaps. Never syncs secrets, Even Connect keys, browser cookies or history, or to-dos.";

function SyncPanel() {
  const [status, setStatus] = useState<SyncStatus>(syncStatus());
  const [passphrase, setPassphrase] = useState("");
  const [confirmPassphrase, setConfirmPassphrase] = useState("");
  const [useRecovery, setUseRecovery] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [recoveryCode, setRecoveryCode] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [confirmOff, setConfirmOff] = useState(false);
  const [deleteServer, setDeleteServer] = useState(false);

  useEffect(() => onSyncStatus(setStatus), []);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setNote(null);
    try {
      await action();
    } catch (error) {
      setNote(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const statusLine = (() => {
    switch (status.state) {
      case "ok":
        return status.syncedCount
          ? `Synced ${status.syncedCount} setting${status.syncedCount === 1 ? "" : "s"}, ${syncedAgo(status.lastSyncAt)}.`
          : "Sync is on. Waiting for the first change.";
      case "offline":
        return "Offline. Changes are queued and retry automatically.";
      case "wrong-passphrase":
        return "Sync paused: wrong passphrase on this device.";
      case "locked":
        return "Sync is on for this account. Enter your passphrase to use it here.";
      case "policy-disabled":
        return "Settings sync is turned off by your organization.";
      default:
        return null;
    }
  })();

  if (recoveryCode) {
    return (
      <div className="space-y-5">
        <DialogHeader>
          <DialogTitle>Save your recovery code</DialogTitle>
          <DialogDescription>
            This code can unlock your synced settings if you forget the
            passphrase. It is shown once and never stored anywhere.
          </DialogDescription>
        </DialogHeader>
        <div className="rounded-xl border border-primary/20 bg-primary/5 p-4 text-center">
          <code className="block break-all font-mono text-sm font-semibold tracking-wider text-primary">
            {recoveryCode}
          </code>
        </div>
        <div className="flex gap-2">
          <Button
            variant="outline"
            onClick={() => {
              void navigator.clipboard.writeText(recoveryCode);
              setCopied(true);
            }}
          >
            <Copy size={14} />
            {copied ? "Copied" : "Copy code"}
          </Button>
          <Button onClick={() => setRecoveryCode(null)}>
            I saved it, continue
          </Button>
        </div>
      </div>
    );
  }

  if (status.state === "policy-disabled") {
    return (
      <div className="space-y-5">
        <DialogHeader>
          <DialogTitle>Settings sync</DialogTitle>
          <DialogDescription>{statusLine}</DialogDescription>
        </DialogHeader>
      </div>
    );
  }

  if (!status.accountEnabled) {
    return (
      <div className="space-y-5">
        <DialogHeader>
          <DialogTitle>Settings sync</DialogTitle>
          <DialogDescription>
            Your settings follow you between machines, encrypted on this device
            before anything is uploaded. The server only ever stores ciphertext;
            without your passphrase it cannot read a single setting.
          </DialogDescription>
        </DialogHeader>
        <p className="text-[10px] leading-relaxed text-muted-foreground">{SYNC_SCOPE_COPY}</p>
        <div className="max-w-sm space-y-3">
          <Input
            type="password"
            placeholder="Sync passphrase (at least 8 characters)"
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
          />
          <Input
            type="password"
            placeholder="Repeat the passphrase"
            value={confirmPassphrase}
            onChange={(e) => setConfirmPassphrase(e.target.value)}
          />
          <Button
            disabled={busy || passphrase.length < 8 || passphrase !== confirmPassphrase}
            onClick={() =>
              run(async () => {
                const code = await enableSync(passphrase);
                setPassphrase("");
                setConfirmPassphrase("");
                setCopied(false);
                setRecoveryCode(code);
              })
            }
          >
            <KeyRound size={14} />
            {busy ? "Setting up…" : "Turn on sync"}
          </Button>
          <p className="text-[10px] leading-relaxed text-muted-foreground">
            The passphrase is not your account password. It never leaves this
            device, so nobody can reset it for you. You will get a one-time
            recovery code next.
          </p>
        </div>
        {note && <p className="text-[11px] text-destructive">{note}</p>}
      </div>
    );
  }

  if (status.state === "locked" || status.state === "wrong-passphrase") {
    return (
      <div className="space-y-5">
        <DialogHeader>
          <DialogTitle>Unlock settings sync</DialogTitle>
          <DialogDescription>{statusLine}</DialogDescription>
        </DialogHeader>
        <div className="max-w-sm space-y-3">
          <Input
            type={useRecovery ? "text" : "password"}
            placeholder={useRecovery ? "Recovery code" : "Sync passphrase"}
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
          />
          <Button
            disabled={busy || !passphrase}
            onClick={() =>
              run(async () => {
                await unlockSync(passphrase, useRecovery ? "recovery" : "passphrase");
                setPassphrase("");
              })
            }
          >
            <KeyRound size={14} />
            {busy ? "Checking…" : "Unlock"}
          </Button>
          <button
            className="block text-[10px] text-muted-foreground hover:text-primary"
            onClick={() => setUseRecovery(!useRecovery)}
          >
            {useRecovery ? "Use the passphrase instead" : "Use the recovery code instead"}
          </button>
        </div>
        <p className="text-[10px] leading-relaxed text-muted-foreground">
          A wrong passphrase is detected before anything is downloaded or
          overwritten. Nothing on this machine changes until the key matches.
        </p>
        {note && <p className="text-[11px] text-destructive">{note}</p>}
      </div>
    );
  }

  return (
    <div className="space-y-5">
      <DialogHeader>
        <DialogTitle>Settings sync</DialogTitle>
        <DialogDescription>
          End to end encrypted. The server stores ciphertext only.
        </DialogDescription>
      </DialogHeader>
      <div className="rounded-xl border border-border bg-muted/20 p-4">
        <p className="text-[11px] font-medium">{statusLine}</p>
        <p className="mt-1 text-[10px] leading-relaxed text-muted-foreground">{SYNC_SCOPE_COPY}</p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="outline"
          disabled={busy}
          onClick={() => run(() => syncNowSettings())}
        >
          <RefreshCw size={14} className={busy ? "animate-spin" : ""} />
          Sync now
        </Button>
        {!confirmOff ? (
          <Button variant="outline" disabled={busy} onClick={() => setConfirmOff(true)}>
            Turn off sync
          </Button>
        ) : (
          <div className="flex flex-wrap items-center gap-2 rounded-lg border border-destructive/30 p-2">
            <label className="flex items-center gap-1.5 text-[10px] text-muted-foreground">
              <input
                type="checkbox"
                checked={deleteServer}
                onChange={(e) => setDeleteServer(e.target.checked)}
              />
              Also delete the encrypted server copy
            </label>
            <Button
              size="sm"
              variant="outline"
              className="text-destructive"
              disabled={busy}
              onClick={() =>
                run(async () => {
                  await disableSync(deleteServer);
                  setConfirmOff(false);
                  setDeleteServer(false);
                })
              }
            >
              Turn off
            </Button>
            <Button size="sm" variant="outline" disabled={busy} onClick={() => setConfirmOff(false)}>
              Keep on
            </Button>
          </div>
        )}
      </div>
      {note && <p className="text-[11px] text-destructive">{note}</p>}
    </div>
  );
}

export function CloudAccountDialog({
  open,
  onOpenChange,
  openTo,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Section to land on when the dialog opens (e.g. "sync" from SettingsMenu). */
  openTo?: CloudDialogMode;
}) {
  useOverlay(open);
  const [session, setSession] = useState<Session | null>(null);
  const [ready, setReady] = useState(false);
  const [mode, setMode] = useState<Mode>("account");
  const [syncHidden, setSyncHidden] = useState(false);

  useEffect(() => {
    void syncPolicy().then((policy) => setSyncHidden(!!policy.sync_disabled));
  }, []);

  useEffect(() => {
    if (open && openTo) setMode(openTo);
  }, [open, openTo]);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [createAccount, setCreateAccount] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [orgs, setOrgs] = useState<CloudMembership[]>([]);
  const [organizationId, setOrganizationId] = useState(
    localStorage.getItem("even-cloud-org") ?? "",
  );
  const [state, setState] = useState<CloudControlState | null>(null);
  const [lastSync, setLastSync] = useState<CloudSyncResult | null>(() => {
    try {
      return JSON.parse(
        localStorage.getItem(
          `even-cloud-sync:${localStorage.getItem("even-cloud-org")}`,
        ) ?? "null",
      );
    } catch {
      return null;
    }
  });
  const [seats, setSeats] = useState(5);
  const [browserAuth, setBrowserAuth] = useState<BrowserAuthState | null>(null);
  const browserPollRunning = useRef(false);

  const selected =
    orgs.find((item) => item.organization_id === organizationId) ?? orgs[0];

  const load = useCallback(
    async (activeSession = session) => {
      if (!activeSession) {
        setOrgs([]);
        setState(null);
        return;
      }
      const list = await memberships(activeSession.user);
      setOrgs(list);
      const nextId = list.some(
        (item) => item.organization_id === organizationId,
      )
        ? organizationId
        : list[0]?.organization_id;
      if (nextId) {
        setOrganizationId(nextId);
        localStorage.setItem("even-cloud-org", nextId);
        setState(await controlState(nextId));
      }
    },
    [session, organizationId],
  );

  useEffect(() => {
    void cloud.auth.getSession().then(({ data }) => {
      setSession(data.session);
      setReady(true);
      void load(data.session);
    });
    const { data } = cloud.auth.onAuthStateChange((_event, value) => {
      setSession(value);
      if (value) setBrowserAuth(null);
      setReady(true);
      void load(value);
    });
    return () => data.subscription.unsubscribe();
  }, []);

  useEffect(() => {
    if (session || !browserAuth) return;
    if (!isDesktopAuthRequestFresh(browserAuth.expiresAt)) {
      setBrowserAuth(null);
      setMessage("The browser sign-in request expired. Start a new one.");
      return;
    }
    let active = true;
    const poll = async () => {
      if (!active || browserPollRunning.current) return;
      browserPollRunning.current = true;
      try {
        const result = await pollDesktopAuthentication(
          browserAuth.requestId,
          browserAuth.verifier,
        );
        if (!active || result.status !== "complete") return;
        const { error } = await cloud.auth.verifyOtp({
          token_hash: result.tokenHash,
          type: "magiclink",
        });
        if (error) throw error;
        setBrowserAuth(null);
        setMessage("Signed in securely from Even Control.");
      } catch (error) {
        if (!active) return;
        const text = error instanceof Error ? error.message : String(error);
        if (/expired|already used|not found/i.test(text)) setBrowserAuth(null);
        setMessage(text);
      } finally {
        browserPollRunning.current = false;
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 2_000);
    return () => {
      active = false;
      clearInterval(timer);
      browserPollRunning.current = false;
    };
  }, [session, browserAuth?.requestId, browserAuth?.verifier]);

  useEffect(() => {
    if (!session || !selected) return;
    let active = true;
    let running = false;
    const sync = async () => {
      if (running) return;
      running = true;
      try {
        const result = await syncOrganization(
          session,
          selected.organization_id,
        );
        if (active) {
          setLastSync(result);
          setState(await controlState(selected.organization_id));
        }
      } catch (error) {
        if (active && open)
          setMessage(error instanceof Error ? error.message : String(error));
      } finally {
        running = false;
      }
    };
    const first = window.setTimeout(() => void sync(), 2_000);
    const interval = window.setInterval(() => void sync(), 60_000);
    return () => {
      active = false;
      clearTimeout(first);
      clearInterval(interval);
    };
  }, [session?.access_token, selected?.organization_id]);

  useEffect(() => {
    if (!session || !organizationId) return;
    localStorage.setItem("even-cloud-org", organizationId);
    void controlState(organizationId)
      .then(setState)
      .catch(() => {});
  }, [organizationId]);

  const signIn = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const result = createAccount
        ? await cloud.auth.signUp({
            email,
            password,
            options: { emailRedirectTo: "https://even.dev/admin/" },
          })
        : await cloud.auth.signInWithPassword({ email, password });
      if (result.error) throw result.error;
      if (createAccount && !result.data.session)
        setMessage("Check your email to confirm the account, then sign in here.");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const beginBrowserSignIn = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const verifier = createDesktopAuthVerifier();
      const request = await startDesktopAuthentication(
        verifier,
        await deviceContext(),
      );
      setBrowserAuth({ ...request, verifier });
      openInEvenBrowser(request.verificationUrl);
      setMessage("Confirm the matching code in the Even browser.");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const resetPassword = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const { error } = await cloud.auth.resetPasswordForEmail(email, {
        redirectTo: "https://even.dev/admin/?recovery=1",
      });
      if (error) throw error;
      setMessage("Password reset link sent. Check your inbox.");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const syncNow = async () => {
    if (!session || !selected) return;
    setBusy(true);
    setMessage(null);
    try {
      const result = await syncOrganization(session, selected.organization_id);
      setLastSync(result);
      setState(await controlState(selected.organization_id));
      setMessage(
        "This device is fully synchronized with organization control state.",
      );
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const choosePlan = async (plan: "pro" | "team") => {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      openInEvenBrowser(await checkout(selected.organization_id, plan, seats));
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const openControl = async (section: CloudSection, planIntent?: "team") => {
    if (!session) return;
    setBusy(true);
    setMessage(null);
    try {
      openInEvenBrowser(
        await controlPlaneHandoff(
          selected?.organization_id,
          section,
          planIntent,
        ),
      );
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const manageBilling = async () => {
    if (!selected) return;
    setBusy(true);
    setMessage(null);
    try {
      openInEvenBrowser(await billingPortal(selected.organization_id));
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const enabledEntitlements = useMemo(
    () =>
      Object.entries(state?.entitlements ?? {})
        .filter(([, value]) => value === true)
        .map(([key]) => key.replace(/_/g, " ")),
    [state],
  );
  const plan = (state?.organization.plan_code ??
    selected?.organizations.plan_code ??
    "free") as keyof typeof PLAN_LABELS;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[88vh] overflow-hidden p-0 sm:max-w-4xl">
        <div className="grid min-h-[590px] grid-cols-[190px_1fr] max-sm:grid-cols-1">
          <aside className="border-r border-border bg-muted/20 p-3 max-sm:flex max-sm:border-b max-sm:border-r-0">
            <div className="mb-5 flex items-center gap-2 px-2 py-1 max-sm:mb-0 max-sm:mr-auto">
              <BrandMark size={28} className="text-primary drop-shadow-[0_6px_12px_color-mix(in_srgb,var(--primary)_28%,transparent)]" />
              <div>
                <p className="text-[12px] font-semibold">Even Cloud</p>
                <p className="text-[9px] uppercase tracking-[.15em] text-primary">
                  Control plane
                </p>
              </div>
            </div>
            <nav className="space-y-1 max-sm:flex max-sm:space-x-1 max-sm:space-y-0">
              {(
                [
                  { id: "account", label: "Account", icon: Fingerprint },
                  { id: "sync", label: "Sync", icon: FolderSync },
                  {
                    id: "organization",
                    label: "Organization",
                    icon: Building2,
                  },
                  { id: "control", label: "Manage", icon: ShieldCheck },
                  { id: "plans", label: "Plans", icon: CreditCard },
                ] as const
              )
                .filter(({ id }) => !(id === "sync" && syncHidden))
                .map(({ id, label, icon: Icon }) => (
                <button
                  key={id}
                  onClick={() => {
                    setMode(id);
                    setMessage(null);
                  }}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-md px-2 py-2 text-left text-[11px]",
                    mode === id
                      ? "bg-primary/10 text-foreground"
                      : "text-muted-foreground hover:bg-accent",
                  )}
                >
                  <Icon
                    size={14}
                    className={mode === id ? "text-primary" : ""}
                  />
                  {label}
                </button>
              ))}
            </nav>
            {session && (
              <button
                onClick={() => cloud.auth.signOut()}
                className="mt-auto flex w-full items-center gap-2 rounded-md px-2 py-2 text-[10px] text-muted-foreground hover:bg-destructive/10 hover:text-destructive max-sm:hidden"
              >
                <LogOut size={13} />
                Sign out
              </button>
            )}
          </aside>
          <div className="min-w-0 overflow-y-auto p-6">
            {!ready ? (
              <div className="grid h-full place-items-center">
                <LoaderCircle className="animate-spin text-primary" />
              </div>
            ) : !session ? (
              <div className="mx-auto flex max-w-sm flex-col gap-4 py-6">
                <DialogHeader>
                  <DialogTitle>
                    {createAccount
                      ? "Create your Even account"
                      : "Sign in to Even"}
                  </DialogTitle>
                  <DialogDescription>
                    Local use never requires an account. Sign in to activate
                    Pro, join a team, or enroll this device.
                  </DialogDescription>
                </DialogHeader>
                <Input
                  type="email"
                  placeholder="you@company.com"
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                />
                <Input
                  type="password"
                  minLength={8}
                  placeholder="Password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
                <Button
                  onClick={signIn}
                  disabled={busy || !email || password.length < 8}
                >
                  {busy
                    ? "Working…"
                    : createAccount
                      ? "Create account"
                      : "Sign in"}
                </Button>
                <button
                  className="text-[11px] text-primary hover:underline"
                  onClick={() => setCreateAccount(!createAccount)}
                >
                  {createAccount
                    ? "Already have an account? Sign in"
                    : "New to Even? Create an account"}
                </button>
                {!createAccount && (
                  <button
                    className="text-[10px] text-muted-foreground hover:text-primary"
                    onClick={resetPassword}
                    disabled={busy || !email}
                  >
                    Forgot your password?
                  </button>
                )}
                <div className="flex items-center gap-3 py-1 text-[9px] uppercase tracking-[.14em] text-muted-foreground">
                  <span className="h-px flex-1 bg-border" />
                  Browser sign-in
                  <span className="h-px flex-1 bg-border" />
                </div>
                <Button
                  variant="outline"
                  onClick={beginBrowserSignIn}
                  disabled={busy || !!browserAuth}
                >
                  <ExternalLink size={14} />
                  Continue with magic link or SSO
                </Button>
                {browserAuth && (
                  <div className="rounded-xl border border-primary/20 bg-primary/5 p-4 text-center">
                    <p className="text-[9px] uppercase tracking-[.14em] text-muted-foreground">
                      Confirm this code in Even Control
                    </p>
                    <code className="mt-2 block font-mono text-xl font-semibold tracking-[.14em] text-primary">
                      {browserAuth.userCode}
                    </code>
                    <button
                      className="mt-3 text-[10px] text-muted-foreground hover:text-destructive"
                      onClick={() => setBrowserAuth(null)}
                    >
                      Cancel request
                    </button>
                  </div>
                )}
                {message && (
                  <p
                    className={cn(
                      "text-[11px] leading-relaxed",
                      /sent|confirm|securely/i.test(message)
                        ? "text-success"
                        : "text-destructive",
                    )}
                  >
                    {message}
                  </p>
                )}
              </div>
            ) : (
              <>
                {mode === "account" && (
                  <div className="space-y-5">
                    <DialogHeader>
                      <DialogTitle>Account and device</DialogTitle>
                      <DialogDescription>
                        Your session identifies the person. A key held in the OS
                        keychain identifies this device.
                      </DialogDescription>
                    </DialogHeader>
                    <div className="rounded-xl border border-border bg-muted/20 p-4">
                      <div className="flex items-center gap-3">
                        <div className="grid h-10 w-10 place-items-center rounded-full bg-primary text-sm font-semibold text-primary-foreground">
                          {(session.user.email ?? "?")[0].toUpperCase()}
                        </div>
                        <div>
                          <p className="text-sm font-medium">
                            {session.user.user_metadata.full_name ||
                              session.user.email}
                          </p>
                          <p className="text-[10px] text-muted-foreground">
                            {session.user.email}
                          </p>
                        </div>
                        <span className="ml-auto rounded-full border border-success/20 bg-success/10 px-2 py-1 text-[9px] uppercase text-success">
                          Authenticated
                        </span>
                      </div>
                    </div>
                    <div className="grid grid-cols-2 gap-3">
                      <div className="rounded-xl border border-border p-4">
                        <Laptop size={17} className="text-primary" />
                        <p className="mt-3 text-[11px] font-medium">
                          Device enrollment
                        </p>
                        <p className="mt-1 text-[10px] leading-relaxed text-muted-foreground">
                          {lastSync
                            ? `Last synchronized ${new Date(lastSync.at).toLocaleString()}`
                            : "This device has not synchronized yet."}
                        </p>
                      </div>
                      <div className="rounded-xl border border-border p-4">
                        <ShieldCheck size={17} className="text-primary" />
                        <p className="mt-3 text-[11px] font-medium">
                          Signed policy
                        </p>
                        <p className="mt-1 text-[10px] leading-relaxed text-muted-foreground">
                          {lastSync?.policyVersion
                            ? `Verified organization policy v${lastSync.policyVersion}.`
                            : "No signed organization policy applied."}
                        </p>
                      </div>
                    </div>
                    <Button onClick={syncNow} disabled={busy || !selected}>
                      <RefreshCw
                        size={14}
                        className={busy ? "animate-spin" : ""}
                      />
                      Synchronize now
                    </Button>
                    {message && (
                      <p
                        className={cn(
                          "text-[11px] leading-relaxed",
                          message.includes("fully")
                            ? "text-success"
                            : "text-destructive",
                        )}
                      >
                        {message}
                      </p>
                    )}
                  </div>
                )}
                {mode === "sync" && <SyncPanel />}
                {mode === "organization" && (
                  <div className="space-y-5">
                    <DialogHeader>
                      <DialogTitle>Organization</DialogTitle>
                      <DialogDescription>
                        Choose which signed policy, catalog, approvals, and
                        visibility this device participates in.
                      </DialogDescription>
                    </DialogHeader>
                    <div className="space-y-2">
                      {orgs.map((membership) => (
                        <button
                          key={membership.organization_id}
                          onClick={() =>
                            setOrganizationId(membership.organization_id)
                          }
                          className={cn(
                            "flex w-full items-center gap-3 rounded-xl border p-3 text-left",
                            organizationId === membership.organization_id
                              ? "border-primary/40 bg-primary/5"
                              : "border-border hover:bg-accent/40",
                          )}
                        >
                          <div className="grid h-9 w-9 place-items-center rounded-lg bg-muted text-xs font-semibold text-primary">
                            {membership.organizations.name[0]}
                          </div>
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-[12px] font-medium">
                              {membership.organizations.name}
                            </p>
                            <p className="text-[9px] capitalize text-muted-foreground">
                              {membership.role} ·{" "}
                              {
                                PLAN_LABELS[membership.organizations.plan_code]
                                  .name
                              }
                            </p>
                          </div>
                          {organizationId === membership.organization_id && (
                            <Check size={16} className="text-primary" />
                          )}
                        </button>
                      ))}
                    </div>
                    {selected && state && (
                      <>
                        <div className="rounded-xl border border-border p-4">
                          <div className="flex items-center justify-between">
                            <div>
                              <p className="text-[11px] font-medium">
                                {state.organization.name}
                              </p>
                              <p className="mt-1 text-[9px] text-muted-foreground">
                                {state.organization.slug} · {state.role}
                              </p>
                            </div>
                            <span className="rounded-full bg-primary/10 px-2 py-1 text-[9px] uppercase text-primary">
                              {PLAN_LABELS[plan].name}
                            </span>
                          </div>
                          <div className="mt-4 flex flex-wrap gap-1.5">
                            {enabledEntitlements.slice(0, 10).map((item) => (
                              <span
                                key={item}
                                className="rounded-md border border-border bg-muted/30 px-2 py-1 text-[8px] capitalize text-muted-foreground"
                              >
                                {item}
                              </span>
                            ))}
                          </div>
                        </div>
                        <div className="flex flex-wrap gap-2">
                          <Button
                            variant="outline"
                            onClick={() => openControl("overview")}
                            disabled={busy}
                          >
                            <ExternalLink size={14} />
                            Open organization overview
                          </Button>
                          {!orgs.some(
                            (item) => item.organizations.kind === "team",
                          ) && (
                            <Button
                              variant="outline"
                              onClick={() => openControl("billing", "team")}
                              disabled={busy}
                            >
                              <Building2 size={14} />
                              Create a team
                            </Button>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                )}
                {mode === "control" && (
                  <div className="space-y-5">
                    <DialogHeader>
                      <DialogTitle>Manage {state?.organization.name ?? "your team"}</DialogTitle>
                      <DialogDescription>
                        Open the full control plane in Even’s private browser.
                        Your desktop session creates a one-time sign-in handoff,
                        so you do not enter credentials twice.
                      </DialogDescription>
                    </DialogHeader>
                    <div className="grid grid-cols-2 gap-2 max-sm:grid-cols-1">
                      {CONTROL_LINKS.map(({ section, label, note, icon: Icon }) => (
                        <button
                          key={section}
                          onClick={() => openControl(section)}
                          disabled={busy || !selected}
                          className="group flex min-h-20 items-start gap-3 rounded-xl border border-border p-3 text-left transition-colors hover:border-primary/30 hover:bg-primary/5 disabled:cursor-not-allowed disabled:opacity-50"
                        >
                          <span className="grid h-8 w-8 shrink-0 place-items-center rounded-lg bg-muted text-muted-foreground group-hover:text-primary">
                            <Icon size={15} />
                          </span>
                          <span>
                            <b className="block text-[11px] font-medium">{label}</b>
                            <small className="mt-1 block text-[9px] leading-relaxed text-muted-foreground">
                              {note}
                            </small>
                          </span>
                        </button>
                      ))}
                    </div>
                    <p className="text-[9px] leading-relaxed text-muted-foreground">
                      Source code, prompts, terminal output, paths and secret values
                      remain on this device. Even Control receives operational metadata only.
                    </p>
                    {message && (
                      <p className="text-[11px] text-destructive">{message}</p>
                    )}
                  </div>
                )}
                {mode === "plans" && (
                  <div className="space-y-5">
                    <DialogHeader>
                      <DialogTitle>Choose how you work</DialogTitle>
                      <DialogDescription>
                        The desktop remains one signed binary. Plans unlock
                        control-plane services without moving source code or
                        secrets into Even Cloud.
                      </DialogDescription>
                    </DialogHeader>
                    <div className="grid grid-cols-2 gap-3">
                      {(
                        Object.entries(PLAN_LABELS) as Array<
                          [
                            keyof typeof PLAN_LABELS,
                            (typeof PLAN_LABELS)[keyof typeof PLAN_LABELS],
                          ]
                        >
                      ).map(([code, copy]) => (
                        <div
                          key={code}
                          className={cn(
                            "flex min-h-40 flex-col rounded-xl border p-4",
                            plan === code
                              ? "border-primary/50 bg-primary/5"
                              : "border-border",
                          )}
                        >
                          <div className="flex items-center justify-between">
                            <p className="text-[11px] font-semibold uppercase tracking-wide">
                              {copy.name}
                            </p>
                            {plan === code && (
                              <span className="rounded-full bg-primary px-1.5 py-0.5 text-[8px] text-primary-foreground">
                                Current
                              </span>
                            )}
                          </div>
                          <p className="mt-4 text-xl font-semibold">
                            {copy.price}
                            <small className="ml-1 text-[9px] font-normal text-muted-foreground">
                              {code === "pro" || code === "team"
                                ? "/month"
                                : ""}
                            </small>
                          </p>
                          <p className="mt-1 text-[9px] text-muted-foreground">
                            {copy.note}
                          </p>
                          <div className="mt-auto pt-4">
                            {code === "pro" &&
                              selected?.organizations.kind === "personal" &&
                              plan !== "pro" && (
                                <Button
                                  size="sm"
                                  onClick={() => choosePlan("pro")}
                                  disabled={busy}
                                >
                                  Choose Pro
                                </Button>
                              )}
                            {code === "team" && plan !== "team" && (
                              <div className="flex items-center gap-2">
                                <Input
                                  className="h-8 w-16 text-[10px]"
                                  type="number"
                                  min={5}
                                  value={seats}
                                  onChange={(e) =>
                                    setSeats(Number(e.target.value))
                                  }
                                />
                                <Button
                                  size="sm"
                                  onClick={() => choosePlan("team")}
                                  disabled={busy}
                                >
                                  Choose Team
                                </Button>
                              </div>
                            )}
                            {(code === "pro" || code === "team") &&
                              plan === code && (
                                <Button
                                  size="sm"
                                  variant="outline"
                                  onClick={manageBilling}
                                  disabled={busy}
                                >
                                  Manage billing
                                </Button>
                              )}
                            {code === "enterprise" && (
                              <Button
                                size="sm"
                                variant="outline"
                                onClick={() => openControl("identity")}
                              >
                                Identity & deployment
                              </Button>
                            )}
                          </div>
                        </div>
                      ))}
                    </div>
                    {message && (
                      <p className="text-[11px] text-destructive">{message}</p>
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
