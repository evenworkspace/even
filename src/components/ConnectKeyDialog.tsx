import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { MinimizedPill } from "@/components/MinimizedPill";
import { useOverlayRef } from "@/lib/overlay";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { plainError } from "@/lib/plainError";

// The secure key field of the Even Connect flow (docs/even-connect-design.md
// §3). Raised by an `even-connect-begin` event (agent-initiated via the
// bridge, or the catalog's Connect button). Even opens the service's API-key
// page in the in-app browser beside it; the user pastes the key HERE, so it
// goes straight to the on-device vault and never enters an agent's context,
// a chat transcript, or the page DOM.

type CredentialField = { secret: string; label: string };

type ConnectParam = { name: string; label: string; hint?: string | null; required?: boolean };

type BeginEvent = {
  handle: string;
  service: string;
  name: string;
  url: string;
  steps?: string[];
  keyHint?: string;
  authKind?: string;
  usernameLabel?: string | null;
  keyLabel?: string | null;
  needsBaseUrl?: boolean;
  baseUrlHint?: string | null;
  credentials?: CredentialField[] | null;
  connectParams?: ConnectParam[] | null;
  // OAuth "bring your own app": the user registers their own OAuth app and
  // enters its client id/secret here, so the whole flow stays device-to-provider.
  needsApp?: boolean;
  registerUrl?: string;
  redirectUri?: string;
  provider?: string | null;
  // The account this flow fills ("main" for a first connect), its current or
  // suggested label, whether it is an additional account, and whether the
  // service names accounts itself (Gmail email, Stripe account).
  account?: string;
  accountLabel?: string;
  addAccount?: boolean;
  identity?: boolean;
};

type CatalogEntry = {
  id: string;
  accounts?: { id: string; label: string; default: boolean }[];
};

type StatusEvent = {
  handle: string;
  service: string;
  state: string;
  error?: string | null;
};

export function ConnectKeyDialog() {
  const [flow, setFlow] = useState<BeginEvent | null>(null);
  const [key, setKey] = useState("");
  const [username, setUsername] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  // For `multi` services: one value per credential secret name.
  const [multi, setMulti] = useState<Record<string, string>>({});
  // For `connect_params`: non-secret tenant fields collected at connect time.
  const [connectParamValues, setConnectParamValues] = useState<Record<string, string>>({});
  // OAuth bring-your-own-app fields.
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  // Name for an additional account (blank = the suggested "Account N", or
  // the identity the service reports).
  const [label, setLabel] = useState("");
  // After success: the service's accounts, to offer "Make default".
  const [accounts, setAccounts] = useState<CatalogEntry["accounts"]>([]);
  const [state, setState] = useState<"input" | "verifying" | "verified" | "saved" | "failed">("input");
  const [error, setError] = useState("");
  // Minimized = collapsed to a pill so the user can read the key page in the
  // browser; the dialog stays mounted, so everything typed is preserved.
  const [minimized, setMinimized] = useState(false);

  useEffect(() => {
    const un1 = listen<BeginEvent>("even-connect-begin", (e) => {
      setFlow(e.payload);
      setKey("");
      setUsername("");
      setBaseUrl("");
      setMulti(
        Object.fromEntries((e.payload.credentials ?? []).map((c) => [c.secret, ""])),
      );
      setConnectParamValues(
        Object.fromEntries((e.payload.connectParams ?? []).map((cp) => [cp.name, ""])),
      );
      setClientId("");
      setClientSecret("");
      setLabel("");
      setAccounts([]);
      setState("input");
      setError("");
      setMinimized(false);
      if (e.payload.url) openInEvenBrowser(e.payload.url);
    });
    const un2 = listen<StatusEvent>("even-connect-status", (e) => {
      setFlow((f) => {
        if (!f || e.payload.handle !== f.handle) return f;
        if (e.payload.state === "verified") setState("verified");
        else if (e.payload.state === "saved") {
          setState("saved");
          setError(e.payload.error || "");
        }
        else if (e.payload.state === "failed") {
          setState("failed");
          setError(e.payload.error || "verification failed");
        }
        return f;
      });
      // Let the catalog list refresh its connection dots.
      window.dispatchEvent(new CustomEvent("even-connect-changed"));
    });
    return () => {
      void un1.then((u) => u());
      void un2.then((u) => u());
    };
  }, []);

  // Once connected: load the service's accounts (to offer "Make default"),
  // and reload when Even relabels the account from its identity.
  const done = state === "verified" || state === "saved";
  const service = flow?.service;
  const loadAccounts = useCallback(() => {
    if (!service) return;
    void invoke<CatalogEntry[]>("connect_catalog")
      .then((cat) => setAccounts(cat.find((c) => c.id === service)?.accounts ?? []))
      .catch(() => {});
  }, [service]);
  useEffect(() => {
    if (!done || !flow) return;
    // An OAuth flow's account is registered by the callback, so a typed
    // name is applied now (key flows send it with the key).
    const typed = label.trim();
    const rename =
      typed && flow.authKind === "oauth2" && flow.account
        ? invoke("connect_rename_account", { service: flow.service, account: flow.account, label: typed }).catch(() => {})
        : Promise.resolve();
    void rename.then(loadAccounts);
    const un = listen("even-connect-changed", loadAccounts);
    return () => void un.then((u) => u());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [done, flow?.handle, loadAccounts]);

  const overlayRef = useOverlayRef();
  if (!flow) return null;

  // Closing an unfinished sign-in cancels it: a tab left open in the browser
  // can no longer complete it later, into whatever is going on by then.
  const close = () => {
    if (!done && state !== "verifying") void invoke("connect_cancel", { handle: flow.handle }).catch(() => {});
    setMinimized(false);
    setFlow(null);
  };

  // Collapsed: a resume pill, so the browser (the service's key page) is fully
  // readable. Nothing is discarded; Resume brings the dialog back verbatim.
  if (minimized) {
    return (
      <MinimizedPill
        label={`Connect ${flow.name}`}
        sub={state === "verified" ? "Connected" : state === "saved" ? "Saved (not verified)" : "Resume to paste your key"}
        logo={<Icon icon={Icons.key} size={13} className="text-primary" />}
        onResume={() => setMinimized(false)}
        onClose={close}
      />
    );
  }
  const isOauth = flow.authKind === "oauth2";
  const needsApp = isOauth && flow.needsApp === true;
  const isBasic = flow.authKind === "basic";
  const isMulti = flow.authKind === "multi";
  const submitApp = async () => {
    if (!clientId.trim()) return;
    setError("");
    try {
      // Stores the user's own client id/secret on-device and opens the consent
      // page. A fresh even-connect-begin event switches this dialog to waiting.
      await invoke("connect_oauth_set_app", {
        service: flow.service,
        clientId: clientId.trim(),
        clientSecret: clientSecret.trim() || null,
        account: flow.account ?? null,
        label: label.trim() || null,
      });
      setClientSecret("");
    } catch (e) {
      setState("failed");
      setError(plainError(e));
    }
  };
  const creds = flow.credentials ?? [];
  const cpDefs = flow.connectParams ?? [];
  const ready =
    (isMulti ? creds.every((c) => multi[c.secret]?.trim()) : key.trim()) &&
    (!isBasic || username.trim()) &&
    (!flow.needsBaseUrl || baseUrl.trim()) &&
    cpDefs.every((cp) => !(cp.required !== false) || connectParamValues[cp.name]?.trim());
  const submit = async () => {
    if (!ready) return;
    setState("verifying");
    setError("");
    try {
      await invoke("connect_submit_key", {
        handle: flow.handle,
        key: isMulti ? null : key,
        secrets: isMulti ? multi : null,
        username: isBasic ? username : null,
        baseUrl: flow.needsBaseUrl ? baseUrl : null,
        connectParams: cpDefs.length ? connectParamValues : null,
        label: label.trim() || null,
      });
      setKey("");
      setMulti({}); // credentials leave the webview immediately; keep nothing around
    } catch (e) {
      setState("failed");
      setError(plainError(e));
    }
  };

  // A second (or later) account of the service: it gets a name, and the
  // success view offers to make it the default.
  const additional = flow.addAccount === true || (!!flow.account && flow.account !== "main");
  const labelField = additional ? (
    <label className="flex flex-col gap-1">
      <span className="text-[11px] font-medium text-foreground/70">Account name</span>
      <input
        type="text"
        value={label}
        onChange={(e) => setLabel(e.target.value)}
        placeholder={flow.accountLabel || "Account 2"}
        data-even-ui="connect-account-label"
        autoComplete="off"
        className="h-9 rounded border border-border bg-background px-2 text-sm text-foreground outline-none"
      />
      <span className="text-[10.5px] leading-snug text-muted-foreground/80">
        {flow.identity
          ? `Leave blank to use the account's own name from ${flow.name}.`
          : "How you and your agents tell this account apart."}
      </span>
    </label>
  ) : null;
  const thisAccount = accounts?.find((a) => a.id === flow.account);
  const currentDefault = accounts?.find((a) => a.default);
  const makeDefault = () => {
    if (!flow.account) return;
    void invoke("connect_set_default", { service: flow.service, account: flow.account })
      .then(loadAccounts)
      .catch((e) => setError(plainError(e)));
  };
  const defaultOffer =
    thisAccount && currentDefault && !thisAccount.default ? (
      <div className="flex items-center gap-2 rounded border border-border bg-background/60 px-3 py-2">
        <span className="min-w-0 flex-1 text-[12px] leading-snug text-muted-foreground">
          Agents use {currentDefault.label} unless they name an account.
        </span>
        <Button size="sm" variant="outline" onClick={makeDefault} data-even-ui="connect-make-default">
          Make this the default
        </Button>
      </div>
    ) : null;

  return (
    <div
      ref={overlayRef}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      // A click outside while the consent page waits in the browser puts the
      // dialog aside; only Cancel ends the sign-in.
      onMouseDown={flow.authKind === "oauth2" && flow.needsApp !== true && state === "input" ? () => setMinimized(true) : close}
    >
      <div
        className="flex w-[440px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.key} size={15} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Connect {flow.name}</span>
          {additional && (
            <span className="rounded bg-primary/10 px-1.5 py-0.5 text-[10.5px] text-foreground/70">
              {flow.addAccount ? "another account" : flow.accountLabel}
            </span>
          )}
          <button
            onClick={() => setMinimized(true)}
            title="Minimize to read the key page in the browser"
            className="ml-auto rounded p-1 text-muted-foreground hover:text-foreground"
          >
            <Icon icon={Icons.minimize} size={14} />
          </button>
          <button onClick={close} title="Cancel" className="rounded p-1 text-muted-foreground hover:text-foreground">
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 p-3">
          {done && defaultOffer}
          {state === "verified" ? (
            <div className="flex items-center gap-2 rounded border border-success/30 bg-success/10 px-3 py-2.5 text-sm text-success">
              <Icon icon={Icons.check} size={15} />
              {flow.name} connected{thisAccount && (accounts?.length ?? 0) > 1 ? ` (${thisAccount.label})` : ""}.
              Agents can use it now.
            </div>
          ) : state === "saved" ? (
            <div className="flex items-center gap-2 rounded border border-amber-500/30 bg-amber-500/10 px-3 py-2.5 text-sm text-amber-600">
              <Icon icon={Icons.info} size={15} />
              {flow.name} saved (not verified).{" "}
              {error || "This service has no verification endpoint, so the key was not checked against the API."}
            </div>
          ) : needsApp ? (
            <div className="flex flex-col gap-2.5">
              <p className="text-[12px] leading-snug text-muted-foreground">
                {flow.name} uses OAuth. You bring your own {flow.provider || "OAuth"} app,
                so the whole flow stays between your machine and {flow.provider || flow.name}.
                Nothing is stored on Even's cloud.
              </p>
              {(flow.steps?.length ?? 0) > 0 && (
                <ol className="flex flex-col gap-1 rounded border border-border bg-background/60 px-3 py-2">
                  {flow.steps!.map((s, i) => (
                    <li key={i} className="text-[12px] leading-snug text-foreground/85">
                      <span className="mr-1.5 font-mono text-[10px] text-primary">{i + 1}.</span>
                      {s}
                    </li>
                  ))}
                </ol>
              )}
              {flow.redirectUri && (
                <div className="rounded border border-border bg-background/60 px-3 py-2">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    Redirect URI to register
                  </span>
                  <code className="mt-0.5 block break-all font-mono text-[11px] text-foreground/85">
                    {flow.redirectUri}
                  </code>
                </div>
              )}
              {flow.registerUrl && (
                <button
                  type="button"
                  onClick={() => openInEvenBrowser(flow.registerUrl!)}
                  className="self-start text-[11px] text-primary underline-offset-2 hover:underline"
                >
                  Open the developer console
                </button>
              )}
              <label className="flex flex-col gap-1">
                <span className="text-[11px] font-medium text-foreground/70">Client ID</span>
              <input
                type="text"
                autoFocus
                value={clientId}
                onChange={(e) => setClientId(e.target.value)}
                onKeyDown={(e) => e.key === "Enter" && void submitApp()}
                data-even-ui="connect-oauth-clientid"
                autoComplete="off"
                className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
              />
              </label>
              <label className="flex flex-col gap-1">
                <span className="text-[11px] font-medium text-foreground/70">Client secret (if any)</span>
                <input
                  type="password"
                  value={clientSecret}
                  onChange={(e) => setClientSecret(e.target.value)}
                  onKeyDown={(e) => e.key === "Enter" && void submitApp()}
                  autoComplete="off"
                  className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                />
              </label>
              {labelField}
              {state === "failed" && <p className="text-[12px] leading-snug text-destructive">{error}</p>}
            </div>
          ) : isOauth ? (
            <div className="flex flex-col gap-2 py-1">
              <p className="text-[12px] leading-snug text-muted-foreground">
                Even opened {flow.name}'s authorization page in the browser. Approve
                access there and this will connect automatically. Tokens are stored on
                this device; they never pass through the agent or chat.
              </p>
              {additional && (
                <p className="text-[12px] leading-snug text-muted-foreground">
                  Sign in with the OTHER account you want to add; your other{" "}
                  {flow.name} accounts stay connected.
                </p>
              )}
              {labelField}
              {state === "failed" ? (
                <p className="text-[12px] leading-snug text-destructive">{error}</p>
              ) : (
                <p className="text-[12px] font-medium text-primary">Waiting for authorization...</p>
              )}
            </div>
          ) : (
            <>
              <p className="text-[12px] leading-snug text-muted-foreground">
                {flow.url ? "The key page is open in Even's browser beside this. " : ""}
                Paste the key below: it goes straight to your OS keychain, never
                through the agent or chat.
              </p>
              {labelField}
              {(flow.steps?.length ?? 0) > 0 && (
                <ol className="flex flex-col gap-1 rounded border border-border bg-background/60 px-3 py-2">
                  {flow.steps!.map((s, i) => (
                    <li key={i} className="text-[12px] leading-snug text-foreground/85">
                      <span className="mr-1.5 font-mono text-[10px] text-primary">{i + 1}.</span>
                      {s}
                    </li>
                  ))}
                </ol>
              )}
              {flow.needsBaseUrl && (
                <label className="flex flex-col gap-1">
                  <span className="text-[11px] font-medium text-foreground/70">Instance URL</span>
                  <input
                    type="url"
                    value={baseUrl}
                    onChange={(e) => setBaseUrl(e.target.value)}
                    placeholder={flow.baseUrlHint || "https://your-site.example.com"}
                    autoComplete="off"
                    className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                  />
                </label>
              )}
              {isBasic && (
                <label className="flex flex-col gap-1">
                  <span className="text-[11px] font-medium text-foreground/70">
                    {flow.usernameLabel || "Username"}
                  </span>
                  <input
                    type="text"
                    value={username}
                    onChange={(e) => setUsername(e.target.value)}
                    autoComplete="off"
                    className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                  />
                </label>
              )}
              {isMulti ? (
                creds.map((c, i) => (
                  <label key={c.secret} className="flex flex-col gap-1">
                    <span className="text-[11px] font-medium text-foreground/70">{c.label}</span>
                    <input
                      type="password"
                      autoFocus={i === 0}
                      value={multi[c.secret] ?? ""}
                      onChange={(e) => setMulti((m) => ({ ...m, [c.secret]: e.target.value }))}
                      onKeyDown={(e) => e.key === "Enter" && void submit()}
                      data-even-ui={`connect-cred-${c.secret}`}
                      autoComplete="off"
                      className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                    />
                  </label>
                ))
              ) : (
                <label className="flex flex-col gap-1">
                  {(isBasic || flow.needsBaseUrl) && (
                    <span className="text-[11px] font-medium text-foreground/70">
                      {isBasic ? "Password or API token" : flow.keyLabel || "API key"}
                    </span>
                  )}
                  <input
                    type="password"
                    autoFocus
                    value={key}
                    onChange={(e) => setKey(e.target.value)}
                    onKeyDown={(e) => e.key === "Enter" && void submit()}
                    placeholder={flow.keyHint || "API key"}
                    data-even-ui="connect-key-input"
                    autoComplete="off"
                    className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                  />
                </label>
              )}
              {cpDefs.length > 0 && (
                <div className="flex flex-col gap-2">
                  <span className="text-[11px] font-medium text-foreground/70">Tenant / Account fields</span>
                  {cpDefs.map((cp) => (
                    <label key={cp.name} className="flex flex-col gap-1">
                      <span className="text-[11px] font-medium text-foreground/70">
                        {cp.label}{cp.required !== false ? ' *' : ''}
                      </span>
                      <input
                        type="text"
                        value={connectParamValues[cp.name] ?? ""}
                        onChange={(e) => setConnectParamValues((m) => ({ ...m, [cp.name]: e.target.value }))}
                        placeholder={cp.hint || undefined}
                        data-even-ui={`connect-param-${cp.name}`}
                        autoComplete="off"
                        className="h-9 rounded border border-border bg-background px-2 font-mono text-sm text-foreground outline-none"
                      />
                    </label>
                  ))}
                </div>
              )}
              {state === "failed" && (
                <p className="text-[12px] leading-snug text-destructive">{error}</p>
              )}
            </>
          )}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          {state === "verified" || state === "saved" ? (
            <Button size="sm" onClick={close}>
              Done
            </Button>
          ) : needsApp ? (
            <>
              <Button size="sm" variant="ghost" onClick={close}>
                Cancel
              </Button>
              <Button
                size="sm"
                onClick={() => void submitApp()}
                data-even-ui="connect-key-submit"
                disabled={!clientId.trim() || state === "verifying"}
              >
                {state === "verifying" ? "Opening..." : "Connect and authorize"}
              </Button>
            </>
          ) : isOauth ? (
            <Button size="sm" variant="ghost" onClick={close}>
              {state === "failed" ? "Close" : "Cancel"}
            </Button>
          ) : (
            <>
              <Button size="sm" variant="ghost" onClick={close}>
                Cancel
              </Button>
              <Button size="sm" onClick={() => void submit()} data-even-ui="connect-key-submit" disabled={!ready || state === "verifying"}>
                {state === "verifying" ? "Verifying..." : "Save and verify"}
              </Button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
