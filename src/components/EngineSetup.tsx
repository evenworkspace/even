import { useState } from "react";
import { Button } from "@/components/ui/button";
import { sendToEa, setMode } from "@/lib/ea";
import { runInNewTerminal } from "@/lib/terminal";

/** Shown in a section whose engine isn't on this computer yet: hand the job to
 *  the assistant, or take the command and do it yourself. */
export function EngineSetup({ about, ask, command, hint }: { about: string; ask: string; command?: string; hint?: string }) {
  const [own, setOwn] = useState(false);
  return (
    <div className="space-y-1.5 px-2.5 py-1 text-[11px] leading-relaxed text-muted-foreground" data-even-ui="engine-setup">
      <p>{about}</p>
      <div className="flex flex-wrap items-center gap-1.5">
        <Button
          size="sm"
          className="h-6 px-2 text-[11px]"
          onClick={() => {
            setMode("assistant");
            sendToEa(ask);
          }}
        >
          Set it up for me
        </Button>
        {command && (
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" aria-expanded={own} onClick={() => setOwn((v) => !v)}>
            Do it myself
          </Button>
        )}
      </div>
      {own && command && (
        <>
          <button
            onClick={() => runInNewTerminal(command)}
            title="Run this in a new terminal"
            className="block w-full break-all rounded border border-border bg-background px-2 py-1 text-left font-mono text-[10px] text-foreground/80 hover:bg-accent"
          >
            {command}
          </button>
          {hint && <p>{hint}</p>}
        </>
      )}
    </div>
  );
}
