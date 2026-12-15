import { useEffect, useState } from "react";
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
import { Textarea } from "@/components/ui/textarea";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";
import { useOverlay } from "@/lib/overlay";
import { sendFeedback, type FeedbackCategory } from "@/lib/feedback";
import { lastRawError, plainError } from "@/lib/plainError";

const CATEGORIES: { id: FeedbackCategory; label: string }[] = [
  { id: "bug", label: "Bug" },
  { id: "idea", label: "Idea" },
  { id: "other", label: "Other" },
];

// In-app feedback / bug report. A message, an optional reply email, and a
// category; submits via the `send_feedback` backend command (PostHog channel,
// with a local-file fallback) and shows a success state.
export function FeedbackDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [message, setMessage] = useState("");
  const [email, setEmail] = useState("");
  const [category, setCategory] = useState<FeedbackCategory>("bug");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  // The newest error Even showed in plain words: its technical text, if they agree.
  const [details, setDetails] = useState("");
  const [attach, setAttach] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Native browser / app webviews paint over the DOM; register a full-screen
  // overlay so they step aside (frozen snapshot) while the modal is open.
  useOverlay(open);

  // Reset to a clean form each time it opens.
  useEffect(() => {
    if (open) {
      setMessage("");
      setEmail("");
      setCategory("bug");
      setBusy(false);
      setDone(false);
      setDetails(lastRawError()?.text ?? "");
      setAttach(false);
      setError(null);
    }
  }, [open]);

  const submit = async () => {
    if (!message.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      await sendFeedback({ message: attach && details ? `${message}\n\nLast error: ${details}` : message, email, category });
      setDone(true);
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {done ? (
          <>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                <Icon icon={Icons.check} size={17} className="text-success" />
                Thank you
              </DialogTitle>
              <DialogDescription>
                Your feedback was sent. We read every message.
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button onClick={() => onOpenChange(false)}>Done</Button>
            </DialogFooter>
          </>
        ) : (
          <>
            <DialogHeader>
              <DialogTitle>Send feedback</DialogTitle>
              <DialogDescription>
                Found a bug or have an idea? Tell us. Adding your email is optional.
              </DialogDescription>
            </DialogHeader>

            <div className="flex flex-col gap-3">
              <div className="flex items-center gap-1.5">
                {CATEGORIES.map((c) => (
                  <button
                    key={c.id}
                    type="button"
                    onClick={() => setCategory(c.id)}
                    className={cn(
                      "rounded-md border px-3 py-1 text-[12px] font-medium transition-colors",
                      category === c.id
                        ? "border-primary bg-primary/15 text-foreground"
                        : "border-border text-muted-foreground hover:bg-accent/40"
                    )}
                  >
                    {c.label}
                  </button>
                ))}
              </div>

              <Textarea
                autoFocus
                value={message}
                onChange={(e) => setMessage(e.target.value)}
                placeholder={
                  category === "bug"
                    ? "What happened? What did you expect?"
                    : "What's on your mind?"
                }
                className="min-h-28 text-sm"
              />

              <Input
                type="email"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                placeholder="Email (optional, so we can reply)"
                className="text-sm"
              />

              {details && (
                <label className="flex items-start gap-2 text-[12px] text-muted-foreground">
                  <input type="checkbox" checked={attach} onChange={(e) => setAttach(e.target.checked)} className="mt-0.5 accent-[var(--primary)]" />
                  <span className="min-w-0">
                    Include the details of the last error
                    <span className="mt-0.5 line-clamp-3 block break-all font-mono text-[10.5px]">{details}</span>
                  </span>
                </label>
              )}

              {error && <p className="text-[12px] leading-relaxed text-destructive">{error}</p>}
            </div>

            <DialogFooter>
              <Button variant="ghost" onClick={() => onOpenChange(false)} disabled={busy}>
                Cancel
              </Button>
              <Button onClick={submit} disabled={busy || !message.trim()}>
                {busy ? "Sending…" : "Send feedback"}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
