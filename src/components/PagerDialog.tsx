import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { Smartphone, Trash2 } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { currentThemePalette, qrUrlWithTheme } from "@/lib/pagerTheme";
import {
  pagerAllowPayments,
  pagerApprovers,
  pagerPairBegin,
  pagerPairCancel,
  pagerPairPoll,
  pagerSetCapability,
  pagerStatus,
  pagerTest,
  pagerUnpair,
  type PagerStatus,
  type PairBegin,
} from "@/lib/pager";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { plainError } from "@/lib/plainError";

// Phone approvals (Agent Pager): pair a phone by QR, list paired phones,
// send a test notification, unpair. The QR carries a one-time pair code and
// the end-to-end key; the key rides in the URL fragment, which never reaches
// a server, so the relay only ever sees ciphertext.
export function PagerDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [status, setStatus] = useState<PagerStatus | null>(null);
  const [pairing, setPairing] = useState<PairBegin | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [approvers, setApprovers] = useState<string[] | null>(null);
  const pollTimer = useRef<ReturnType<typeof setInterval> | null>(null);
  const pairingRef = useRef<PairBegin | null>(null);
  useOverlay(open);

  const refresh = useCallback(() => {
    pagerStatus().then(setStatus).catch(() => {});
    pagerApprovers().then(setApprovers).catch(() => setApprovers(null));
  }, []);

  const stopPairing = useCallback((cancelRemote: boolean) => {
    if (pollTimer.current) {
      clearInterval(pollTimer.current);
      pollTimer.current = null;
    }
    if (cancelRemote && pairingRef.current) {
      void pagerPairCancel(pairingRef.current.pairing_id).catch(() => {});
    }
    pairingRef.current = null;
    setPairing(null);
    setQrDataUrl(null);
  }, []);

  useEffect(() => {
    if (open) {
      setError(null);
      setNotice(null);
      refresh();
    } else {
      stopPairing(true);
    }
    return () => stopPairing(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const beginPairing = async () => {
    setError(null);
    setNotice(null);
    setBusy(true);
    try {
      const begin = await pagerPairBegin();
      pairingRef.current = begin;
      setPairing(begin);
      // Carry the desktop's current theme in the QR so the phone matches it.
      const qrUrl = qrUrlWithTheme(begin.qr_url, currentThemePalette());
      setQrDataUrl(
        await QRCode.toDataURL(qrUrl, {
          errorCorrectionLevel: "M",
          margin: 1,
          width: 240,
          color: { dark: "#000000", light: "#ffffff" },
        })
      );
      pollTimer.current = setInterval(async () => {
        const current = pairingRef.current;
        if (!current) return;
        try {
          const poll = await pagerPairPoll(current.pairing_id);
          if (poll.redeemed) {
            stopPairing(false);
            setNotice(`Paired with ${poll.label || "your phone"}.`);
            refresh();
          }
        } catch (e) {
          stopPairing(false);
          setError(plainError(e));
        }
      }, 2000);
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(false);
    }
  };

  const unpair = async (pairingId: string) => {
    setError(null);
    setNotice(null);
    try {
      await pagerUnpair(pairingId);
      refresh();
    } catch (e) {
      setError(plainError(e));
    }
  };

  const sendTest = async () => {
    setError(null);
    setNotice(null);
    setBusy(true);
    try {
      const delivered = await pagerTest();
      setNotice(
        delivered === 1
          ? "Test notification sent to 1 phone."
          : `Test notification sent to ${delivered} phones.`
      );
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(false);
    }
  };

  const [localCaps, setLocalCaps] = useState<Record<string, string>>({});

  const setCap = useCallback(
    (pairingId: string, capability: string) => {
      setLocalCaps((prev) => ({ ...prev, [pairingId]: capability }));
      pagerSetCapability(pairingId, capability as "approvals" | "full").catch(() => {
        setLocalCaps((prev) => {
          const next = { ...prev };
          delete next[pairingId];
          return next;
        });
        refresh();
      });
    },
    [refresh],
  );

  const disabled = status?.disabled_by_policy ?? false;
  const pairings = status?.pairings ?? [];

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md" data-even-private="pairing">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Smartphone size={17} className="text-primary" />
            Phone approvals
          </DialogTitle>
          <DialogDescription>
            Approve or deny agent actions from your phone. Requests are encrypted on this
            machine with a key only your devices hold: the relay never sees your commands.
          </DialogDescription>
        </DialogHeader>

        {disabled ? (
          <p className="text-[13px] leading-relaxed text-muted-foreground">
            Phone approvals are disabled by your organization's policy.
          </p>
        ) : (
          <div className="flex flex-col gap-3">
            {pairings.length > 0 && (
              <div className="flex flex-col gap-1.5">
                {pairings.map((p) => {
                  const cap = localCaps[p.pairing_id] ?? p.capability ?? "approvals";
                  return (
                    <div
                      key={p.pairing_id}
                      className="flex flex-col gap-1.5 rounded-md border border-border px-3 py-2"
                    >
                      <div className="flex items-center gap-2">
                        <Smartphone size={14} className="text-muted-foreground" />
                        <span className="text-[13px] font-medium">{p.label || "Phone"}</span>
                        <span className="ml-auto text-[11px] text-muted-foreground">
                          {new Date(p.created_at).toLocaleDateString()}
                        </span>
                        <button
                          title="Unpair"
                          onClick={() => unpair(p.pairing_id)}
                          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-destructive"
                        >
                          <Trash2 size={13} />
                        </button>
                      </div>
                      <div className="flex flex-col gap-1">
                        <Select
                          value={cap}
                          onValueChange={(v) => setCap(p.pairing_id, v)}
                        >
                          <SelectTrigger className="h-7 w-[130px] text-[11px]">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent data-even-private="pairing">
                            <SelectItem value="approvals">Approvals only</SelectItem>
                            <SelectItem value="full">Full control</SelectItem>
                          </SelectContent>
                        </Select>
                        <p className="text-[11px] leading-relaxed text-muted-foreground">
                          Full control lets this phone send prompts, watch output, and stop agents.
                        </p>
                        {approvers && !approvers.includes(p.pairing_id) && (
                          <div className="flex items-center gap-2">
                            <p className="text-[11px] leading-relaxed text-muted-foreground">
                              This phone cannot approve payments or saved details yet.
                            </p>
                            <Button
                              size="sm"
                              variant="outline"
                              className="ml-auto h-7 text-[11px]"
                              onClick={() =>
                                void pagerAllowPayments(p.pairing_id)
                                  .then(refresh)
                                  .catch((e) => setError(plainError(e)))
                              }
                            >
                              Allow
                            </Button>
                          </div>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}

            {pairing ? (
              <div className="flex flex-col items-center gap-3 rounded-md border border-border p-4">
                {qrDataUrl && (
                  <img
                    src={qrDataUrl}
                    alt="Pairing QR code"
                    className="h-56 w-56 rounded bg-white p-2"
                  />
                )}
                <p className="text-center text-[12px] leading-relaxed text-muted-foreground">
                  Scan with your phone's camera. It opens even.dev/pager and pairs this
                  computer. Waiting for the phone...
                </p>
                <Button variant="ghost" size="sm" onClick={() => stopPairing(true)}>
                  Cancel pairing
                </Button>
              </div>
            ) : (
              <Button onClick={beginPairing} disabled={busy}>
                {pairings.length > 0 ? "Pair another phone" : "Pair a phone"}
              </Button>
            )}

            {pairings.length > 0 && !pairing && (
              <Button variant="outline" onClick={sendTest} disabled={busy}>
                Send a test notification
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
              When an agent hits an approval gate, every paired phone gets a notification.
              The first answer wins, from a phone or from this computer, and remote
              decisions are recorded in the audit ledger.
            </p>
          </div>
        )}

        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
