import { useEffect, useState } from "react";
import { GithubConnect } from "@/components/GithubConnect";
import { EnableIntegrationDialog } from "@/components/EnableIntegrationDialog";
import { Icon, Icons } from "@/components/icons";
import type { AgentInfo } from "@/lib/agents";
import { detectAgents } from "@/lib/agentPackages";
import { githubAccounts, githubRepo, useIntegrations } from "@/lib/integrations";

const DISMISSED = "even.github.offerDismissed";
const dismissed = () => {
  try {
    return localStorage.getItem(DISMISSED) === "1";
  } catch {
    return false;
  }
};

/** In a project that lives on GitHub, offer to connect the account, until the
 *  user connects it or says no. */
export function GithubOffer({ root }: { root: string }) {
  const { items, enable, disable } = useIntegrations();
  const [hidden, setHidden] = useState(dismissed);
  const [repo, setRepo] = useState<string | null>(null);
  const [signedIn, setSignedIn] = useState(false);
  const [choosing, setChoosing] = useState(false);
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  useEffect(() => {
    if (hidden) return;
    let live = true;
    setRepo(null);
    githubRepo(root).then((r) => live && setRepo(r), () => {});
    githubAccounts().then((r) => live && setSignedIn(r.accounts.length > 0), () => {});
    return () => void (live = false);
  }, [root, hidden]);
  const github = items.find((i) => i.id === "github");
  if (hidden || !repo || !github) return null;
  // Which agents get the account is the user's choice, so ask before it is on.
  const choose = () =>
    void detectAgents().then((a) => {
      setAgents(a);
      setChoosing(true);
    });
  return (
    <div className="mx-2.5 my-1.5 flex flex-col gap-2 rounded-md border border-border p-2.5 text-[11px]" data-even-ui="github-offer">
      <div className="flex items-start gap-2">
        <p className="min-w-0 flex-1 leading-relaxed text-muted-foreground">
          This project is on GitHub. Connect your account to see its checks and pull requests here.
        </p>
        <button
          aria-label="Don't offer this again"
          title="Don't offer this again"
          onClick={() => {
            try {
              localStorage.setItem(DISMISSED, "1");
            } catch {
              /* asked again next time */
            }
            setHidden(true);
          }}
          className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.close} size={11} />
        </button>
      </div>
      {signedIn ? (
        <button data-even-ui="github-connect" onClick={choose} className="self-start rounded-md bg-primary px-2.5 py-1 text-[12px] font-medium text-primary-foreground hover:bg-primary/90">
          Connect GitHub
        </button>
      ) : (
        <GithubConnect onDone={choose} />
      )}
      {choosing && (
        <EnableIntegrationDialog
          integration={github}
          agents={agents}
          onClose={() => setChoosing(false)}
          onEnable={(ids, auth) => enable("github", ids, auth)}
          onDisable={() => disable("github")}
        />
      )}
    </div>
  );
}
