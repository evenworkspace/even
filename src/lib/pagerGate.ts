// A pending approval inside a phone chat (usePagerChat, useEaRemote).

export type ChatGate = {
  gate_id: string;
  tool: string;
  command: string;
  description?: string;
  cwd?: string;
  kind?: string;
  /** The explanation of a Vault request, without its facts. */
  note?: string;
};

type Gate = { gateId: string; tool: string; command: string; description?: string; cwd?: string; kind?: string };

const VAULT_KINDS = ["card", "vault", "card-desk"];

/** What the phone gets. The facts of a Vault request (site, amount, card, where
 * it goes) are in `command`; a phone that leads with `description` must still
 * show them first (src-tauri/src/pager.rs `gate_payload` does the same). */
export function chatGate(g: Gate): ChatGate {
  const vault = VAULT_KINDS.includes(g.kind ?? "");
  return {
    gate_id: g.gateId,
    tool: g.tool,
    command: g.command,
    description: vault ? `${g.command}\n\n${g.description ?? ""}` : g.description,
    cwd: g.cwd,
    kind: g.kind,
    ...(vault ? { note: g.description ?? "" } : {}),
  };
}
