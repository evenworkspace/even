import { useEffect, useState } from "react";
import { AgentLogo } from "@/components/AgentLogo";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cancelSignIn, checkSetup, openSignInPage, sendSignInCode, setUpAgent, SIGNS_IN, stepLabel, useAgentSetup } from "@/lib/agentSetup";
import { plainError } from "@/lib/plainError";
import { cn } from "@/lib/utils";

const CHOICES = [
  {
    id: "opencode",
    title: "Start free",
    text: "No account needed. Uses OpenCode with a free model that doesn't keep or train on your chats.",
  },
  { id: "claude", title: "Use my Claude account", text: "Needs a paid Claude plan. You sign in in your browser." },
  { id: "codex", title: "Use my ChatGPT account", text: "Runs on OpenAI's Codex. You sign in in your browser." },
];

/** Looks whether the assistant has an agent that can answer, and looks again
 *  when the user comes back to Even without one (they may have installed or
 *  signed in elsewhere). */
export function useSetupCheck() {
  const { ready, busy } = useAgentSetup();
  useEffect(() => void checkSetup(), []);
  useEffect(() => {
    if (ready !== false || busy) return;
    const look = () => void checkSetup();
    window.addEventListener("focus", look);
    return () => window.removeEventListener("focus", look);
  }, [ready, busy]);
  return ready;
}

/** Where the sign-in stands, for an agent that waits for its browser page. */
function SigningIn({ id }: { id: string }) {
  const { page } = useAgentSetup();
  const [reopened, setReopened] = useState(false);
  const [code, setCode] = useState("");
  const [err, setErr] = useState("");
  return (
    <div className="flex flex-col gap-2 pl-9 pt-2">
      <p className="text-[12.5px] leading-relaxed text-muted-foreground">
        Finish signing in on the page that opened, then come back here.
      </p>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="secondary"
          className="h-7 px-2.5 text-[12px]"
          disabled={!page}
          onClick={() => {
            openSignInPage();
            setReopened(true);
          }}
        >
          Open the page again
        </Button>
        <Button size="sm" variant="ghost" className="h-7 px-2.5 text-[12px]" onClick={cancelSignIn}>
          Cancel
        </Button>
      </div>
      {/* Claude's page shows a code when it can't come back by itself. */}
      {reopened && id === "claude" && (
        <form
          className="flex items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            setErr("");
            sendSignInCode(code).then(() => setCode(""), (x: unknown) => setErr(plainError(x)));
          }}
        >
          <Input
            value={code}
            onChange={(e) => setCode(e.target.value)}
            aria-label="Code from the sign-in page"
            placeholder="If the page shows a code, paste it here"
            autoComplete="off"
            className="h-8 text-[12.5px]"
          />
          <Button size="sm" type="submit" className="h-8 px-2.5 text-[12px]" disabled={!code.trim()}>
            Continue
          </Button>
        </form>
      )}
      {err && <p role="alert" className="text-[12px] text-destructive">{err}</p>}
    </div>
  );
}

/** The assistant's first question when nothing on this computer can answer
 *  yet: what should it run on? */
export function AgentSetup({ onSkip, className }: { onSkip: () => void; className?: string }) {
  const { agents, busy, step, percent, errors } = useAgentSetup();
  return (
    <section aria-label="Choose what powers your assistant" data-even-ui="agent-setup" className={cn("w-full", className)}>
      <div className="overflow-hidden rounded-xl border border-border bg-card">
        {CHOICES.map((c, i) => {
          const here = busy === c.id;
          const found = agents.find((a) => a.id === c.id);
          const label = found?.installed ? (SIGNS_IN.has(c.id) && found.signed_in === false ? "Sign in" : "Use this") : "Set up";
          return (
            <div key={c.id} className={cn("px-4 py-3.5", i > 0 && "border-t border-border")}>
              <div className="flex items-center gap-3">
                <AgentLogo id={c.id} size={24} />
                <div className="min-w-0 flex-1">
                  <div className="text-[14px] font-medium text-foreground">{c.title}</div>
                  <div aria-live="polite" className="text-[12.5px] leading-relaxed text-muted-foreground">
                    {here ? `${stepLabel(step, percent)}…` : c.text}
                  </div>
                </div>
                {here ? (
                  <Icon icon={Icons.reload} size={16} className="shrink-0 animate-spin text-muted-foreground motion-reduce:animate-none" />
                ) : (
                  <Button
                    size="sm"
                    variant={i === 0 ? "default" : "secondary"}
                    className="h-8 shrink-0 px-3 text-[12.5px]"
                    aria-label={`${c.title}: ${label}`}
                    disabled={!!busy}
                    onClick={() => void setUpAgent(c.id, true)}
                  >
                    {label}
                  </Button>
                )}
              </div>
              {here && step === "sign-in" && <SigningIn id={c.id} />}
              {errors[c.id] && !here && (
                <p role="alert" className="pl-9 pt-1.5 text-[12.5px] leading-relaxed text-destructive">{errors[c.id]}</p>
              )}
            </div>
          );
        })}
      </div>
      <div className="flex items-center justify-between gap-3 px-1 pt-2.5 text-[12px] text-muted-foreground">
        <span>You can switch any time, next to the message box.</span>
        <button type="button" onClick={onSkip} disabled={!!busy} className="shrink-0 rounded hover:text-foreground disabled:opacity-40">
          Skip for now
        </button>
      </div>
    </section>
  );
}
