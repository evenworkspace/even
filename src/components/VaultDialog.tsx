import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { CreditCard, Fingerprint, KeyRound, Lock, MousePointerClick, ShieldCheck, Timer, UserRound } from "lucide-react";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Button } from "@/components/ui/button";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";
import {
  BRAND_LABEL,
  KEYCHAIN_BLOCKED,
  brandOf,
  cardProblem,
  digitsOf,
  emptyAddress,
  formatCardNumber,
  formatMinor,
  limitsSummary,
  luhnOk,
  parseExpiry,
  toMinor,
  unlockVerb,
  saveUnlocked,
  UNLOCK_AGAIN,
  vault,
  type Address,
  type AuditRow,
  type CardView,
  type Grant,
  type Identity,
  type Limits,
  type VaultOverview,
} from "@/lib/vault";
import { plainError } from "@/lib/plainError";

// The Assistant Vault screen (src-tauri/src/vault). Lists show labels and
// last fours only. Adding, editing, revealing and removing need the OS unlock
// (Touch ID, Windows Hello, the system password, or an Even passphrase where
// the OS has no keyring); the unlock lasts two minutes. Values are
// write-only: editing a card never reads its number or code back. The whole dialog carries
// data-even-private, so agents driving Even's own UI cannot click into it.

const field =
  "h-8 w-full rounded-md border border-border bg-background px-2.5 text-[12px] outline-none";
const label = "mb-1 block text-[11px] font-medium text-muted-foreground";
const row = "flex items-center gap-3 border-b border-border/60 py-2.5 last:border-0";
// Keep password managers and the page autofill away from these inputs.
const noFill = { autoComplete: "off", "data-1p-ignore": "true", "data-lpignore": "true", spellCheck: false } as const;

const when = (ms: number) =>
  new Date(ms).toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });

function L({ text, children }: { text: string; children: ReactNode }) {
  return (
    <label className="block">
      <span className={label}>{text}</span>
      {children}
    </label>
  );
}

function Empty({ children }: { children: ReactNode }) {
  return <p className="py-6 text-center text-[12px] leading-relaxed text-muted-foreground">{children}</p>;
}

function Toggle({ on, onChange, children }: { on: boolean; onChange: (v: boolean) => void; children: ReactNode }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      onClick={() => onChange(!on)}
      className="flex w-full items-center justify-between gap-3 py-1 text-left text-[12px]"
    >
      <span>{children}</span>
      <span
        className={cn(
          "inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors",
          on ? "bg-primary" : "bg-muted-foreground/40"
        )}
      >
        <span
          className={cn(
            "inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm ring-1 ring-black/5 transition-transform",
            on ? "translate-x-[15px]" : "translate-x-0.5"
          )}
        />
      </span>
    </button>
  );
}

function AddressFields({ value, onChange }: { value: Address; onChange: (a: Address) => void }) {
  const set = (k: keyof Address) => (e: React.ChangeEvent<HTMLInputElement>) => onChange({ ...value, [k]: e.target.value });
  return (
    <div className="grid grid-cols-6 gap-2">
      <div className="col-span-6">
        <L text="Address">
          <input className={field} value={value.line1} onChange={set("line1")} {...noFill} />
        </L>
      </div>
      <div className="col-span-6">
        <input className={field} value={value.line2} onChange={set("line2")} placeholder="Apartment, suite (optional)" {...noFill} />
      </div>
      <div className="col-span-3">
        <L text="City">
          <input className={field} value={value.city} onChange={set("city")} {...noFill} />
        </L>
      </div>
      <div className="col-span-3">
        <L text="State / region">
          <input className={field} value={value.region} onChange={set("region")} {...noFill} />
        </L>
      </div>
      <div className="col-span-3">
        <L text="Postal code">
          <input className={field} value={value.postal} onChange={set("postal")} {...noFill} />
        </L>
      </div>
      <div className="col-span-3">
        <L text="Country (2 letters)">
          <input
            className={field}
            value={value.country}
            maxLength={2}
            onChange={(e) => onChange({ ...value, country: e.target.value.toUpperCase() })}
            {...noFill}
          />
        </L>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- cards

/** `unlock` re-confirms (Touch ID etc.) when the two-minute unlock ran out
 * while the form was being filled in; it returns at once if still unlocked. */
type Unlock = () => Promise<boolean>;

function CardForm({ card, unlock, onDone, onCancel }: { card?: CardView; unlock: Unlock; onDone: () => void; onCancel: () => void }) {
  const [name, setName] = useState(card?.label ?? "");
  const [number, setNumber] = useState("");
  const [expiry, setExpiry] = useState(card ? `${String(card.expMonth).padStart(2, "0")}/${String(card.expYear).slice(2)}` : "");
  const [cvc, setCvc] = useState("");
  const [holder, setHolder] = useState("");
  const [billing, setBilling] = useState<Address>(emptyAddress());
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  // Editing: load only the holder name + billing address (already unlocked).
  // The number and security code are write-only and never read back here.
  useEffect(() => {
    if (!card) return;
    vault
      .cardProfile(card.id)
      .then((s) => {
        setHolder(s.name);
        setBilling(s.billing);
      })
      .catch(() => {});
  }, [card]);

  const d = digitsOf(number);
  const brand = brandOf(d);
  const numberState = d.length < 13 ? "" : luhnOk(d) ? "ok" : "bad";

  const save = async () => {
    setErr("");
    const changingNumber = !card || d.length > 0 || cvc.length > 0;
    const exp = parseExpiry(expiry);
    if (changingNumber) {
      const p = cardProblem(number, expiry, cvc);
      if (p) return setErr(p);
    } else if (!exp) {
      return setErr("Enter the expiry as MM/YY.");
    }
    if (!name.trim()) return setErr("Give the card a name, like “Work Visa”.");
    setBusy(true);
    try {
      const saved = await saveUnlocked(unlock, () => vault.saveCard({
        id: card?.id,
        label: name.trim(),
        number: changingNumber ? d : undefined,
        cvc: changingNumber ? cvc.trim() : undefined,
        expMonth: exp![0],
        expYear: exp![1],
        name: holder.trim(),
        billing,
      }));
      if (!saved) return setErr(UNLOCK_AGAIN);
      setNumber("");
      setCvc("");
      onDone();
    } catch (e) {
      setErr(plainError(String(e).replace(KEYCHAIN_BLOCKED, "")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted/20 p-3">
      <div className="grid grid-cols-6 gap-2">
        <div className="col-span-6">
          <L text="Name in Even">
            <input className={field} value={name} onChange={(e) => setName(e.target.value)} placeholder="Work Visa" {...noFill} />
          </L>
        </div>
        <div className="col-span-6">
          <L text={card ? `Card number (leave empty to keep •••• ${card.last4})` : "Card number"}>
            <div className="relative">
              <input
                placeholder={card ? `•••• •••• •••• ${card.last4}` : ""}
                className={cn(field, "pr-28 font-mono tracking-wide", numberState === "bad" && "border-destructive")}
                value={formatCardNumber(number)}
                onChange={(e) => setNumber(e.target.value)}
                inputMode="numeric"
                {...noFill}
              />
              <span
                className={cn(
                  "pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 text-[11px]",
                  numberState === "bad" ? "text-destructive" : "text-muted-foreground"
                )}
              >
                {d.length ? BRAND_LABEL[brand] : ""}
                {numberState === "ok" && " ✓"}
                {numberState === "bad" && " · check digits"}
              </span>
            </div>
          </L>
        </div>
        <div className="col-span-2">
          <L text="Expiry">
            <input className={field} value={expiry} onChange={(e) => setExpiry(e.target.value)} placeholder="MM/YY" {...noFill} />
          </L>
        </div>
        <div className="col-span-2">
          <L text={brand === "amex" ? "Security code (4)" : "Security code"}>
            <input
              className={cn(field, "font-mono")}
              value={cvc}
              onChange={(e) => setCvc(digitsOf(e.target.value).slice(0, 4))}
              inputMode="numeric"
              type="password"
              placeholder={card ? "•••" : ""}
              {...noFill}
            />
          </L>
        </div>
        <div className="col-span-2">
          <L text="Name on card">
            <input className={field} value={holder} onChange={(e) => setHolder(e.target.value)} {...noFill} />
          </L>
        </div>
      </div>
      <details className="text-[12px]">
        <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
          Billing address
        </summary>
        <div className="mt-2">
          <AddressFields value={billing} onChange={setBilling} />
        </div>
      </details>
      {err && <p className="text-[12px] text-destructive">{err}</p>}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
        <Button size="sm" onClick={() => void save()} disabled={busy}>
          {card ? "Save card" : "Add card"}
        </Button>
      </div>
    </div>
  );
}

function LimitsForm({ card, unlock, onDone, onCancel }: { card: CardView; unlock: Unlock; onDone: () => void; onCancel: () => void }) {
  const l = card.limits;
  const [cur, setCur] = useState(l.currency || "USD");
  const [sites, setSites] = useState(l.allowedSites.join(", "));
  const [max, setMax] = useState(l.maxPerUse != null ? formatMinor(l.maxPerUse, l.currency).split(" ")[0] : "");
  const [cap, setCap] = useState(l.monthlyCap != null ? formatMinor(l.monthlyCap, l.currency).split(" ")[0] : "");
  const [oneTime, setOneTime] = useState(l.oneTime);
  const [alwaysAsk, setAlwaysAsk] = useState(l.alwaysAsk);
  const [err, setErr] = useState("");

  const save = async () => {
    setErr("");
    const c = cur.trim().toUpperCase();
    const maxM = toMinor(max, c);
    const capM = toMinor(cap, c);
    if (Number.isNaN(maxM) || Number.isNaN(capM)) return setErr("Amounts must be plain numbers like 50 or 49.99.");
    const limits: Limits = {
      allowedSites: sites.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean),
      maxPerUse: maxM,
      monthlyCap: capM,
      currency: c,
      oneTime,
      alwaysAsk,
    };
    try {
      if (!(await saveUnlocked(unlock, () => vault.setLimits(card.id, limits)))) return setErr(UNLOCK_AGAIN);
      onDone();
    } catch (e) {
      setErr(plainError(String(e).replace(KEYCHAIN_BLOCKED, "")));
    }
  };

  const tight = sites.trim() && max.trim();
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted/20 p-3">
      <L text="Only on these sites (empty = any site)">
        <input className={field} value={sites} onChange={(e) => setSites(e.target.value)} placeholder="amazon.com, stripe.com" {...noFill} />
      </L>
      <div className="grid grid-cols-3 gap-2">
        <L text="Max per use">
          <input className={field} value={max} onChange={(e) => setMax(e.target.value)} placeholder="no limit" inputMode="decimal" {...noFill} />
        </L>
        <L text="Monthly cap">
          <input className={field} value={cap} onChange={(e) => setCap(e.target.value)} placeholder="no limit" inputMode="decimal" {...noFill} />
        </L>
        <L text="Currency">
          <input className={field} value={cur} maxLength={3} onChange={(e) => setCur(e.target.value.toUpperCase())} {...noFill} />
        </L>
      </div>
      <Toggle on={oneTime} onChange={setOneTime}>
        One-time card (refused after its first use)
      </Toggle>
      <Toggle on={alwaysAsk} onChange={setAlwaysAsk}>
        Ask me before this card is used
      </Toggle>
      {alwaysAsk && (
        <p className="text-[11px] leading-relaxed text-muted-foreground">
          When Even asks, you can also allow the same agent, site and amount for 15 minutes. That covers up to 3 uses.
        </p>
      )}
      {!alwaysAsk && (
        <p className="text-[11px] leading-relaxed text-muted-foreground">
          {tight
            ? "Even fills this card on these sites without asking when the agent gives an amount under the per-use limit. Even cannot check what the site charges. Everything else is refused."
            : "Even still asks until you set both the sites and a per-use limit."}
        </p>
      )}
      {err && <p className="text-[12px] text-destructive">{err}</p>}
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] text-muted-foreground">
          {card.month && `Used ${formatMinor(card.monthSpent, card.limits.currency || cur)} in ${card.month}`}
          {card.used && " · one-time card used"}
        </span>
        <div className="flex gap-2">
          {(card.monthSpent > 0 || card.used) && (
            <Button variant="ghost" size="sm" onClick={() => void vault.resetUsage(card.id).then(onDone).catch((e) => setErr(plainError(String(e).replace(KEYCHAIN_BLOCKED, ""))))}>
              Reset usage
            </Button>
          )}
          <Button variant="ghost" size="sm" onClick={onCancel}>
            Cancel
          </Button>
          <Button size="sm" onClick={() => void save()}>
            Save limits
          </Button>
        </div>
      </div>
    </div>
  );
}

/** Fill a card with the user's help, for a form Even does not recognise. */
function GuidedForm({ card, unlock, onStarted, onCancel }: { card: CardView; unlock: Unlock; onStarted: () => void; onCancel: () => void }) {
  const [amount, setAmount] = useState("");
  const [cur, setCur] = useState(card.limits.currency || "USD");
  const [merchant, setMerchant] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  // The bar above the page takes over once Even is ready for the first click.
  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void listen<unknown>("vault-guided", (e) => e.payload && onStarted()).then((f) => (alive ? (off = f) : f()));
    return () => {
      alive = false;
      off?.();
    };
  }, [onStarted]);

  const start = async () => {
    setErr("");
    if (!(await unlock())) return;
    setBusy(true);
    try {
      const r = await vault.guidedStart(card.id, amount.trim(), cur.trim().toUpperCase(), merchant.trim());
      if (!r.filled) setErr(r.reason);
    } catch (e) {
      setErr(plainError(String(e).replace(KEYCHAIN_BLOCKED, "")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted/20 p-3">
      <p className="text-[12px] leading-relaxed text-muted-foreground">
        For a payment page Even cannot read. Open the page in Even's browser, start here, then click each card box on the
        page. Even shows whose box it is before it fills it.
      </p>
      <div className="grid grid-cols-3 gap-2">
        <L text="Amount (0 for a card check)">
          <input className={field} value={amount} onChange={(e) => setAmount(e.target.value)} placeholder="49.99" inputMode="decimal" {...noFill} />
        </L>
        <L text="Currency">
          <input className={field} value={cur} maxLength={3} onChange={(e) => setCur(e.target.value.toUpperCase())} {...noFill} />
        </L>
        <L text="Who you are paying">
          <input className={field} value={merchant} onChange={(e) => setMerchant(e.target.value)} placeholder="Acme Store" {...noFill} />
        </L>
      </div>
      {err && <p className="text-[12px] text-destructive">{err}</p>}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
        <Button size="sm" disabled={busy || !amount.trim() || !merchant.trim()} onClick={() => void start()}>
          {busy ? "Starting..." : "Start"}
        </Button>
      </div>
    </div>
  );
}

function Revealed({ lines, onHide }: { lines: [string, string][]; onHide: () => void }) {
  useEffect(() => {
    const t = setTimeout(onHide, 30_000);
    return () => clearTimeout(t);
  }, [onHide]);
  return (
    <div className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 rounded-md border border-border bg-muted/30 p-2 text-[12px]">
      {lines.map(([k, v]) => (
        <div key={k} className="contents">
          <span className="text-muted-foreground">{k}</span>
          <span className="select-all font-mono">{v}</span>
        </div>
      ))}
      <span className="col-span-2 text-[10px] text-muted-foreground">
        Hides in 30 seconds. Screen recorders and clipboard managers can keep what you show or copy.
      </span>
    </div>
  );
}

// ---------------------------------------------------------------- dialog

export function VaultDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (v: boolean) => void }) {
  const [ov, setOv] = useState<VaultOverview | null>(null);
  const [audit, setAudit] = useState<AuditRow[]>([]);
  const [error, setError] = useState("");
  const [tab, setTab] = useState("cards");
  const [editing, setEditing] = useState<string | null>(null); // "new" | card id | "limits:<id>"
  const [revealed, setRevealed] = useState<{ id: string; lines: [string, string][] } | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [otpUri, setOtpUri] = useState("");
  const [otpLabel, setOtpLabel] = useState("");
  const [otpSite, setOtpSite] = useState("");
  const [identity, setIdentity] = useState<Identity | null>(null);
  const [q, setQ] = useState("");
  const [grants, setGrants] = useState<Grant[]>([]);
  // Passphrase unlock (Linux without a keyring or polkit): an inline prompt
  // that resolves the pending unlock.
  const [askPass, setAskPass] = useState(false);
  const [pass, setPass] = useState("");
  const [pass2, setPass2] = useState("");
  const passWaiter = useRef<((v: string | null) => void) | null>(null);
  // The keychain refused (Deny, or no login keychain): Retry, or, when there
  // is no vault yet, lock it with an Even passphrase instead.
  const [kcBlocked, setKcBlocked] = useState(false);
  const [kcPass, setKcPass] = useState("");
  const [kcPass2, setKcPass2] = useState("");
  const [hostEdit, setHostEdit] = useState<{ name: string; hosts: string; strict: boolean } | null>(null);
  const [keyAdd, setKeyAdd] = useState<{ name: string; value: string; hosts: string; strict: boolean } | null>(null);

  const load = useCallback(() => {
    vault
      .overview()
      .then((v) => {
        setOv(v);
        setKcBlocked(v.keychainBlocked);
        setError(v.keychainBlocked ? "" : (v.error ?? ""));
      })
      .catch((e) => setError(plainError(e)));
    vault.audit(200).then(setAudit).catch(() => {});
    vault.grants().then(setGrants).catch(() => {});
  }, []);

  useEffect(() => {
    if (!open) {
      setRevealed(null);
      setEditing(null);
      setIdentity(null);
      return;
    }
    load();
    const un = listen("vault-changed", load);
    return () => {
      void un.then((f) => f());
      // Closing the screen ends the unlock.
      void vault.close().catch(() => {});
    };
  }, [open, load]);

  const askPassphrase = () =>
    new Promise<string | null>((resolve) => {
      setPass("");
      setPass2("");
      setAskPass(true);
      passWaiter.current = resolve;
    });
  const answerPass = (v: string | null) => {
    setAskPass(false);
    passWaiter.current?.(v);
    passWaiter.current = null;
  };

  /** The OS unlock (or the Even passphrase) before anything that shows or changes a secret. */
  const unlocked = async (): Promise<boolean> => {
    try {
      let passphrase: string | undefined;
      if (ov?.unlockMethod === "passphrase" && !ov.unlocked) {
        const p = await askPassphrase();
        if (p === null) return false;
        passphrase = p;
      }
      const ok = await vault.unlock(passphrase);
      if (!ok)
        setError(
          ov?.unlockMethod === "passphrase"
            ? "Not unlocked. That passphrase did not match."
            : `Not unlocked. Confirm with ${ov?.unlockLabel ?? "your device"} to continue.`
        );
      else {
        setOv((v) => (v ? { ...v, unlocked: true, passphraseUnset: false } : v));
        if (passphrase) load();
      }
      return ok;
    } catch (e) {
      setError(plainError(e));
      return false;
    }
  };
  const showError = (e: unknown) => {
    const m = String(e);
    if (m.startsWith(KEYCHAIN_BLOCKED)) {
      setKcBlocked(true);
      setError("");
    } else setError(m);
  };
  const guarded = async (f: () => Promise<void> | void) => {
    setError("");
    if (await unlocked()) {
      try {
        await f();
      } catch (e) {
        showError(e);
      }
    }
  };
  const usePassphrase = async () => {
    if (kcPass.length < 10) return setError("Use a passphrase of at least 10 characters.");
    if (kcPass !== kcPass2) return setError("The two passphrases do not match.");
    try {
      await vault.usePassphrase(kcPass);
      setKcPass("");
      setKcPass2("");
      setKcBlocked(false);
      setError("");
      load();
    } catch (e) {
      setError(plainError(e));
    }
  };

  const reveal = (c: CardView) =>
    guarded(async () => {
      const s = await vault.revealCard(c.id);
      setRevealed({ id: c.id, lines: [["Number", s.number], ["Security code", s.cvc], ["Name", s.name || "(none)"]] });
    });

  const addOtp = (image?: string) =>
    guarded(async () => {
      const sites = otpSite.split(/[\s,]+/).filter(Boolean);
      if (image) await vault.addTotpQr(image, otpLabel, sites);
      else await vault.addTotp(otpUri, otpLabel, sites);
      setOtpUri("");
      setOtpLabel("");
      setOtpSite("");
      setEditing(null);
    });

  const pickQr = () => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/*";
    input.onchange = () => {
      const f = input.files?.[0];
      if (!f) return;
      const r = new FileReader();
      r.onload = () => void addOtp(String(r.result));
      r.readAsDataURL(f);
    };
    input.click();
  };

  const logins = useMemo(() => {
    const s = q.trim().toLowerCase();
    const all = ov?.logins ?? [];
    return s ? all.filter((l) => `${l.host} ${l.username}`.toLowerCase().includes(s)) : all;
  }, [ov, q]);

  const blankIdentity = (): Identity => ({
    id: "",
    label: "",
    givenName: "",
    familyName: "",
    email: "",
    phone: "",
    address: emptyAddress(),
    sites: [],
    createdMs: 0,
  });

  const removeBtn = (key: string, what: string, run: () => Promise<void>) =>
    confirm === key ? (
      <div className="flex shrink-0 items-center gap-1.5">
        <button
          onClick={() => void guarded(async () => (await run(), setConfirm(null)))}
          className="rounded-md bg-destructive px-2 py-1 text-[11px] font-medium text-destructive-foreground hover:bg-destructive/90"
        >
          Remove
        </button>
        <button onClick={() => setConfirm(null)} className="rounded-md px-2 py-1 text-[11px] text-muted-foreground hover:bg-accent">
          Keep
        </button>
      </div>
    ) : (
      <button
        onClick={() => setConfirm(key)}
        aria-label={`Remove ${what}`}
        title="Remove"
        className="shrink-0 rounded p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground"
      >
        <Icon icon={Icons.trash} size={13} />
      </button>
    );

  const iconBtn = (title: string, onClick: () => void, children: ReactNode) => (
    <button
      onClick={onClick}
      title={title}
      aria-label={title}
      className="shrink-0 rounded p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground"
    >
      {children}
    </button>
  );

  // The rest happens on the page, with the bar above it.
  const closeForGuided = useCallback(() => {
    setEditing(null);
    onOpenChange(false);
  }, [onOpenChange]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl sm:max-w-2xl" data-even-private="vault">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            Vault
            <span
              className={cn(
                "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium",
                ov?.unlocked ? "bg-success/15 text-success" : "bg-muted text-muted-foreground"
              )}
            >
              {ov?.unlocked ? <ShieldCheck size={11} /> : <Lock size={11} />}
              {ov?.unlocked ? "Unlocked" : "Locked"}
            </span>
          </DialogTitle>
          <DialogDescription>
            Cards, codes and details your assistant and agents can ask Even to fill in. They get names and the last
            four digits, not the values. The site you fill gets the values, and it decides what it charges, so check
            the total. Viewing or changing anything here needs {ov?.unlockLabel ?? "your device unlock"}.
          </DialogDescription>
        </DialogHeader>
        {error && <p className="text-[12px] text-destructive">{error}</p>}
        {kcBlocked && (
          <div className="flex flex-col gap-2 rounded-lg border border-destructive/40 bg-destructive/5 p-3 text-[12px]">
            <p className="font-medium">Even could not use the keychain</p>
            <p className="text-muted-foreground">
              Either Deny was clicked on the keychain prompt or this computer has no login keychain. Nothing was saved,
              and nothing was written in plain text.
            </p>
            <div className="flex gap-2">
              <Button size="sm" onClick={() => (setKcBlocked(false), load())}>
                Retry
              </Button>
            </div>
            {ov && !ov.vaultExists && ov.unlockMethod !== "passphrase" && (
              <div className="mt-1 flex flex-col gap-2 border-t border-border pt-2">
                <p className="text-muted-foreground">
                  Or lock the vault with an Even passphrase. Even keeps the vault key in a file only your user account
                  can read (mode 0600), encrypted with this passphrase. It is never stored in plain text, and Even cannot
                  recover it if you forget it.
                </p>
                <input
                  className={field}
                  type="password"
                  value={kcPass}
                  onChange={(e) => setKcPass(e.target.value)}
                  placeholder="Passphrase (10+ characters)"
                  {...noFill}
                />
                <input
                  className={field}
                  type="password"
                  value={kcPass2}
                  onChange={(e) => setKcPass2(e.target.value)}
                  placeholder="Same passphrase again"
                  {...noFill}
                />
                <div className="flex justify-end">
                  <Button size="sm" variant="outline" onClick={() => void usePassphrase()}>
                    Use a passphrase instead
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}
        {ov && !ov.fillSupported && (
          <p className="rounded-md border border-border bg-muted/30 px-3 py-2 text-[11px] leading-relaxed text-muted-foreground">
            {ov.fillNote || "Even cannot fill web pages on this computer."}
          </p>
        )}
        {askPass && (
          <form
            className="flex flex-col gap-2 rounded-lg border border-border bg-muted/20 p-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (ov?.passphraseUnset) {
                if (pass.length < 10) return setError("Use a passphrase of at least 10 characters.");
                if (pass !== pass2) return setError("The two passphrases do not match.");
              }
              setError("");
              answerPass(pass);
            }}
          >
            <p className="text-[12px] text-muted-foreground">
              {ov?.passphraseUnset
                ? "This system has no keyring Even can use, so your vault is locked with a passphrase you choose. Even cannot recover it if you forget it."
                : "Enter your Even passphrase to unlock the vault."}
            </p>
            <input
              className={field}
              type="password"
              autoFocus
              value={pass}
              onChange={(e) => setPass(e.target.value)}
              placeholder="Passphrase"
              {...noFill}
            />
            {ov?.passphraseUnset && (
              <input
                className={field}
                type="password"
                value={pass2}
                onChange={(e) => setPass2(e.target.value)}
                placeholder="Same passphrase again"
                {...noFill}
              />
            )}
            <div className="flex justify-end gap-2">
              <Button type="button" variant="ghost" size="sm" onClick={() => answerPass(null)}>
                Cancel
              </Button>
              <Button type="submit" size="sm">
                {ov?.passphraseUnset ? "Set passphrase" : "Unlock"}
              </Button>
            </div>
          </form>
        )}
        <Tabs className="min-w-0" value={tab} onValueChange={(v) => (setTab(v), setEditing(null), setConfirm(null))}>
          <TabsList className="w-full">
            <TabsTrigger value="cards">Cards</TabsTrigger>
            <TabsTrigger value="codes">Codes</TabsTrigger>
            <TabsTrigger value="details">Details</TabsTrigger>
            <TabsTrigger value="logins">Logins</TabsTrigger>
            <TabsTrigger value="keys">Keys</TabsTrigger>
            <TabsTrigger value="activity">Activity</TabsTrigger>
          </TabsList>

          <div className="mt-3 max-h-[58vh] min-w-0 overflow-y-auto overflow-x-hidden pr-1">
            <TabsContent value="cards" className="m-0">
              {ov?.cards.length === 0 && editing !== "new" && (
                <Empty>
                  No cards yet. Add one here. Agents get only its name and last four digits, and Even asks you before
                  it fills the card, unless you allow a site yourself in the card's limits.
                </Empty>
              )}
              {ov?.cards.map((c) => (
                <div key={c.id} className="border-b border-border/60 py-2.5 last:border-0">
                  <div className="flex items-center gap-3">
                    <CreditCard size={16} className="shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] font-medium">
                        {c.label}{" "}
                        <span className="font-normal text-muted-foreground">
                          {BRAND_LABEL[c.brand] ?? "Card"} •••• {c.last4} · {String(c.expMonth).padStart(2, "0")}/
                          {String(c.expYear).slice(2)}
                        </span>
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">{limitsSummary(c.limits)}</div>
                      {c.recheck && (
                        <p className="text-[11px] leading-relaxed text-destructive">
                          The vault file was replaced by an older copy, so this card's limits and spending may be out of
                          date. Agents cannot use it until you open Limits and save them again.
                        </p>
                      )}
                    </div>
                    {iconBtn("Show number", () => (revealed?.id === c.id ? setRevealed(null) : void reveal(c)), <Icon icon={revealed?.id === c.id ? Icons.eyeOff : Icons.eye} size={13} />)}
                    {ov.fillSupported &&
                      iconBtn("Fill on this page", () => void guarded(() => setEditing(`guided:${c.id}`)), <MousePointerClick size={13} />)}
                    {iconBtn("Limits", () => void guarded(() => setEditing(`limits:${c.id}`)), <Timer size={13} />)}
                    {iconBtn("Edit", () => void guarded(() => setEditing(c.id)), <Icon icon={Icons.edit} size={13} />)}
                    {removeBtn(`card:${c.id}`, c.label, () => vault.deleteCard(c.id))}
                  </div>
                  {revealed?.id === c.id && <Revealed lines={revealed.lines} onHide={() => setRevealed(null)} />}
                  {editing === c.id && (
                    <div className="mt-2">
                      <CardForm card={c} unlock={unlocked} onDone={() => (setEditing(null), load())} onCancel={() => setEditing(null)} />
                    </div>
                  )}
                  {editing === `guided:${c.id}` && (
                    <div className="mt-2">
                      <GuidedForm card={c} unlock={unlocked} onStarted={closeForGuided} onCancel={() => setEditing(null)} />
                    </div>
                  )}
                  {editing === `limits:${c.id}` && (
                    <div className="mt-2">
                      <LimitsForm card={c} unlock={unlocked} onDone={() => (setEditing(null), load())} onCancel={() => setEditing(null)} />
                    </div>
                  )}
                </div>
              ))}
              {editing === "new" ? (
                <div className="mt-2">
                  <CardForm unlock={unlocked} onDone={() => (setEditing(null), load())} onCancel={() => setEditing(null)} />
                </div>
              ) : (
                <Button className="mt-3" size="sm" variant="outline" onClick={() => void guarded(() => setEditing("new"))}>
                  <Fingerprint size={13} /> Add a card
                </Button>
              )}
            </TabsContent>

            <TabsContent value="codes" className="m-0">
              {ov?.totp.length === 0 && editing !== "otp" && (
                <Empty>No one-time codes yet. Add a site's 2FA setup link or QR code so agents can sign in for you.</Empty>
              )}
              {ov?.totp.map((t) => (
                <div key={t.id} className="border-b border-border/60 py-2.5 last:border-0">
                  <div className="flex items-center gap-3">
                    <KeyRound size={15} className="shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] font-medium">{t.label}</div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {[t.account, t.sites.join(", ")].filter(Boolean).join(" · ")}
                      </div>
                    </div>
                    {iconBtn("Show code", () =>
                      revealed?.id === t.id
                        ? setRevealed(null)
                        : void guarded(async () => {
                            const c = await vault.revealTotp(t.id);
                            setRevealed({ id: t.id, lines: [["Code", c.code], ["Valid for", `${c.secondsLeft}s`]] });
                          }),
                      <Icon icon={revealed?.id === t.id ? Icons.eyeOff : Icons.eye} size={13} />
                    )}
                    {removeBtn(`otp:${t.id}`, t.label, () => vault.deleteTotp(t.id))}
                  </div>
                  {revealed?.id === t.id && <Revealed lines={revealed.lines} onHide={() => setRevealed(null)} />}
                </div>
              ))}
              {editing === "otp" ? (
                <div className="mt-2 flex flex-col gap-2 rounded-lg border border-border bg-muted/20 p-3">
                  <L text="Setup link (otpauth://...) or setup key">
                    <input className={field} value={otpUri} onChange={(e) => setOtpUri(e.target.value)} type="password" {...noFill} />
                  </L>
                  <div className="grid grid-cols-2 gap-2">
                    <L text="Name">
                      <input className={field} value={otpLabel} onChange={(e) => setOtpLabel(e.target.value)} placeholder="GitHub" {...noFill} />
                    </L>
                    <L text="Site">
                      <input className={field} value={otpSite} onChange={(e) => setOtpSite(e.target.value)} placeholder="github.com" {...noFill} />
                    </L>
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    Even fills this code only on the site you name here.
                  </p>
                  <div className="flex justify-end gap-2">
                    <Button variant="ghost" size="sm" onClick={() => setEditing(null)}>
                      Cancel
                    </Button>
                    <Button variant="outline" size="sm" onClick={pickQr}>
                      <Icon icon={Icons.image} size={13} /> From QR image
                    </Button>
                    <Button size="sm" onClick={() => void addOtp()} disabled={!otpUri.trim()}>
                      Add code
                    </Button>
                  </div>
                </div>
              ) : (
                <Button className="mt-3" size="sm" variant="outline" onClick={() => void guarded(() => setEditing("otp"))}>
                  <Fingerprint size={13} /> Add a code
                </Button>
              )}
            </TabsContent>

            <TabsContent value="details" className="m-0">
              {ov?.identities.length === 0 && !identity && (
                <Empty>Save your name, email, phone and address once; Even fills them into forms when an agent asks. The site you fill sees them.</Empty>
              )}
              {!identity &&
                ov?.identities.map((i) => (
                  <div key={i.id} className={row}>
                    <UserRound size={15} className="shrink-0 text-muted-foreground" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] font-medium">{i.label}</div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {i.fields.length} fields{i.sites.length ? ` · allowed on ${i.sites.join(", ")}` : ""}
                      </div>
                    </div>
                    {iconBtn("Edit", () => void guarded(async () => setIdentity(await vault.getIdentity(i.id))), <Icon icon={Icons.edit} size={13} />)}
                    {removeBtn(`id:${i.id}`, i.label, () => vault.deleteIdentity(i.id))}
                  </div>
                ))}
              {identity ? (
                <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted/20 p-3">
                  <div className="grid grid-cols-2 gap-2">
                    <L text="Name in Even">
                      <input className={field} value={identity.label} onChange={(e) => setIdentity({ ...identity, label: e.target.value })} placeholder="Home" {...noFill} />
                    </L>
                    <L text="Email">
                      <input className={field} value={identity.email} onChange={(e) => setIdentity({ ...identity, email: e.target.value })} {...noFill} />
                    </L>
                    <L text="First name">
                      <input className={field} value={identity.givenName} onChange={(e) => setIdentity({ ...identity, givenName: e.target.value })} {...noFill} />
                    </L>
                    <L text="Last name">
                      <input className={field} value={identity.familyName} onChange={(e) => setIdentity({ ...identity, familyName: e.target.value })} {...noFill} />
                    </L>
                    <L text="Phone">
                      <input className={field} value={identity.phone} onChange={(e) => setIdentity({ ...identity, phone: e.target.value })} {...noFill} />
                    </L>
                    <L text="Allowed without asking on">
                      <input
                        className={field}
                        value={identity.sites.join(", ")}
                        onChange={(e) => setIdentity({ ...identity, sites: e.target.value.split(/[\s,]+/).filter(Boolean) })}
                        placeholder="Asks on every new site"
                        {...noFill}
                      />
                    </L>
                  </div>
                  <AddressFields value={identity.address} onChange={(address) => setIdentity({ ...identity, address })} />
                  <div className="flex justify-end gap-2">
                    <Button variant="ghost" size="sm" onClick={() => setIdentity(null)}>
                      Cancel
                    </Button>
                    <Button size="sm" onClick={() => void guarded(async () => (await vault.saveIdentity(identity), setIdentity(null)))}>
                      Save details
                    </Button>
                  </div>
                </div>
              ) : (
                <Button className="mt-3" size="sm" variant="outline" onClick={() => void guarded(() => setIdentity(blankIdentity()))}>
                  <Fingerprint size={13} /> Add details
                </Button>
              )}
            </TabsContent>

            <TabsContent value="logins" className="m-0">
              <p className="mb-2 text-[11px] leading-relaxed text-muted-foreground">
                Logins saved in Even's browser or imported from Chrome. Agents type them in with even_login_fill without
                seeing the password.
              </p>
              {(ov?.logins.length ?? 0) > 8 && (
                <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search sites and accounts" className={cn(field, "mb-2")} {...noFill} />
              )}
              {ov?.logins.length === 0 && <Empty>No saved logins yet.</Empty>}
              {logins.map((l) => {
                const key = `login:${l.host}:${l.username}`;
                return (
                  <div key={key} className="border-b border-border/60 py-2 last:border-0">
                    <div className="flex items-center gap-3">
                      <Icon icon={Icons.globe} size={14} className="shrink-0 text-muted-foreground" />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[13px] font-medium">{l.host}</div>
                        <div className="truncate text-[11px] text-muted-foreground">{l.username}</div>
                      </div>
                      {iconBtn("Show password", () =>
                        revealed?.id === key
                          ? setRevealed(null)
                          : void guarded(async () => setRevealed({ id: key, lines: [["Password", await vault.revealLogin(l.host, l.username)]] })),
                        <Icon icon={revealed?.id === key ? Icons.eyeOff : Icons.eye} size={13} />
                      )}
                      {removeBtn(key, l.host, () => vault.deleteLogin(l.host, l.username))}
                    </div>
                    {revealed?.id === key && <Revealed lines={revealed.lines} onHide={() => setRevealed(null)} />}
                  </div>
                );
              })}
            </TabsContent>

            <TabsContent value="keys" className="m-0">
              <p className="mb-2 text-[11px] leading-relaxed text-muted-foreground">
                API keys and tokens. Agents use them by name with even_secret_request; Even makes the call and the key
                never reaches the agent. Keys from Even Connect show here too.
              </p>
              <p className="mb-2 text-[11px] leading-relaxed text-muted-foreground">
                Each key can list the hosts it may be sent to. Listed hosts go through without asking; other hosts ask
                you first, or are refused when the key is strict.
              </p>
              {!keyAdd && (
                <div className="mb-2 flex justify-end">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => void guarded(() => setKeyAdd({ name: "", value: "", hosts: "", strict: true }))}
                  >
                    <Icon icon={Icons.key} size={13} /> Add key
                  </Button>
                </div>
              )}
              {keyAdd && (
                <div className="mb-3 flex flex-col gap-2 rounded-lg border border-border bg-muted/20 p-3">
                  <L text="Name (capital letters, digits and _)">
                    <input
                      className={cn(field, "font-mono")}
                      value={keyAdd.name}
                      onChange={(e) => setKeyAdd({ ...keyAdd, name: e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_") })}
                      placeholder="MY_SERVICE_KEY"
                      {...noFill}
                    />
                  </L>
                  <L text="Key">
                    <input
                      type="password"
                      className={cn(field, "font-mono")}
                      value={keyAdd.value}
                      onChange={(e) => setKeyAdd({ ...keyAdd, value: e.target.value })}
                      placeholder="Paste the key"
                      {...noFill}
                    />
                  </L>
                  <L text="Allowed hosts, one per line (*.example.com for subdomains)">
                    <textarea
                      className={cn(field, "h-16 py-1.5 font-mono")}
                      value={keyAdd.hosts}
                      onChange={(e) => setKeyAdd({ ...keyAdd, hosts: e.target.value })}
                      placeholder="api.example.com"
                      {...noFill}
                    />
                  </L>
                  <Toggle on={keyAdd.strict} onChange={(v) => setKeyAdd({ ...keyAdd, strict: v })}>
                    Strict: refuse any other host without asking
                  </Toggle>
                  <div className="flex justify-end gap-2">
                    <Button variant="ghost" size="sm" onClick={() => setKeyAdd(null)}>
                      Cancel
                    </Button>
                    <Button
                      size="sm"
                      disabled={!keyAdd.name || !keyAdd.value}
                      onClick={() =>
                        void guarded(async () => {
                          await vault.addApiKey(
                            keyAdd.name,
                            keyAdd.value,
                            keyAdd.hosts.split(/[\s,]+/).filter(Boolean),
                            keyAdd.strict
                          );
                          setKeyAdd(null);
                          load();
                        })
                      }
                    >
                      Save key
                    </Button>
                  </div>
                </div>
              )}
              {ov?.apiKeys.length === 0 && <Empty>No stored keys.</Empty>}
              {ov?.apiKeys.map((k) => {
                const h = ov.secretHosts[k];
                return (
                  <div key={k} className="border-b border-border/60 py-2.5 last:border-0">
                    <div className="flex items-center gap-3">
                      <Icon icon={Icons.key} size={14} className="shrink-0 text-muted-foreground" />
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-mono text-[12px]">{k}</div>
                        <div className="truncate text-[11px] text-muted-foreground">
                          {h?.hosts.length ? h.hosts.join(", ") : "No hosts listed"}
                          {h?.strict ? " · strict" : " · asks for others"}
                        </div>
                      </div>
                      {iconBtn(
                        "Allowed hosts",
                        () =>
                          void guarded(() =>
                            setHostEdit({ name: k, hosts: (h?.hosts ?? []).join("\n"), strict: h?.strict ?? false })
                          ),
                        <Icon icon={Icons.edit} size={13} />
                      )}
                      {iconBtn(
                        "Remove key",
                        () =>
                          void guarded(async () => {
                            if (!window.confirm(`Remove ${k}? Agents will no longer be able to use it.`)) return;
                            await vault.removeApiKey(k);
                            load();
                          }),
                        <Icon icon={Icons.trash} size={13} />
                      )}
                    </div>
                    {hostEdit?.name === k && (
                      <div className="mt-2 flex flex-col gap-2 rounded-lg border border-border bg-muted/20 p-3">
                        <L text="Allowed hosts, one per line (*.example.com for subdomains)">
                          <textarea
                            className={cn(field, "h-20 py-1.5 font-mono")}
                            value={hostEdit.hosts}
                            onChange={(e) => setHostEdit({ ...hostEdit, hosts: e.target.value })}
                            placeholder="api.example.com"
                            {...noFill}
                          />
                        </L>
                        <Toggle on={hostEdit.strict} onChange={(v) => setHostEdit({ ...hostEdit, strict: v })}>
                          Strict: refuse any other host without asking
                        </Toggle>
                        <div className="flex justify-end gap-2">
                          <Button variant="ghost" size="sm" onClick={() => setHostEdit(null)}>
                            Cancel
                          </Button>
                          <Button
                            size="sm"
                            onClick={() =>
                              void guarded(async () => {
                                await vault.setSecretHosts(
                                  k,
                                  hostEdit.hosts.split(/[\s,]+/).filter(Boolean),
                                  hostEdit.strict
                                );
                                setHostEdit(null);
                                load();
                              })
                            }
                          >
                            Save hosts
                          </Button>
                        </div>
                      </div>
                    )}
                  </div>
                );
              })}
            </TabsContent>

            <TabsContent value="activity" className="m-0">
              {grants.length > 0 && (
                <div className="mb-3 rounded-lg border border-border p-2.5">
                  <div className="mb-1 text-[11px] font-medium text-muted-foreground">Active payment approvals</div>
                  {grants.map((g) => (
                    <div key={g.id} className="flex items-center gap-3 py-1.5 text-[12px]">
                      <div className="min-w-0 flex-1">
                        <div className="truncate">
                          <span className="font-medium">{g.agent}</span> may use {g.itemLabel} on {g.site}
                        </div>
                        <div className="truncate text-[11px] text-muted-foreground">
                          up to {formatMinor(g.cap, g.currency)} each · {g.usesLeft} {g.usesLeft === 1 ? "use" : "uses"} left ·
                          until {new Date(g.expiresMs).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })}
                        </div>
                      </div>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => void vault.revokeGrant(g.id).then(load)}
                      >
                        Revoke
                      </Button>
                    </div>
                  ))}
                </div>
              )}
              {audit.length === 0 && <Empty>Nothing yet. Every list, fill, approval and change shows up here.</Empty>}
              {audit.map((a, i) => (
                <div key={`${a.ts}-${i}`} className="flex items-start gap-3 border-b border-border/60 py-2 text-[12px] last:border-0">
                  <span className="w-28 shrink-0 text-[11px] text-muted-foreground">{when(a.ts)}</span>
                  <div className="min-w-0 flex-1">
                    <div className="truncate">
                      <span className="font-medium">{a.action}</span> {a.item}
                      {a.amount ? ` · ${a.amount}` : ""}
                    </div>
                    <div className="truncate text-[11px] text-muted-foreground" title={a.detail ?? ""}>
                      {[a.actor, a.site, a.detail].filter(Boolean).join(" · ")}
                    </div>
                  </div>
                  <span
                    className={cn(
                      "shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium",
                      a.outcome === "allowed" || a.outcome === "ok"
                        ? "bg-success/15 text-success"
                        : a.outcome === "denied"
                          ? "bg-destructive/15 text-destructive"
                          : "bg-muted text-muted-foreground"
                    )}
                  >
                    {a.outcome}
                  </span>
                </div>
              ))}
            </TabsContent>
          </div>
        </Tabs>
        {ov && (
          <p className="text-[10px] leading-relaxed text-muted-foreground">
            Encrypted on this device; the key is kept in {ov.storeBackend}. {unlockVerb(ov)} to view or change.
          </p>
        )}
        {ov && (
          <p className="rounded-md border border-border bg-muted/30 px-3 py-2 text-[11px] leading-relaxed text-muted-foreground">
            {ov.limitsNote}
          </p>
        )}
        {ov?.unlocked && (
          <div className="flex justify-end">
            <button
              onClick={() => void vault.lock().then(load)}
              className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
            >
              <Lock size={11} /> Lock now
            </button>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
