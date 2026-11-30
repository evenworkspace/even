// Transport rules for MCP servers, shared by the add-MCP dialog and its tests.
//
// An MCP server is reached either by running a command (stdio) or by connecting
// to a URL (http). The URL rule below mirrors `validate_http_url` in
// src-tauri/src/agents.rs — this copy exists so the dialog can show the problem
// as you type; the Rust side is still the one that enforces it.

export type McpTransport = "stdio" | "http";

/// A host that may legitimately be reached over plain `http://`: a server on
/// this machine, where there is no network hop to eavesdrop on.
function isLoopbackHost(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, "");
  return (
    host === "localhost" ||
    host === "127.0.0.1" ||
    host === "::1" ||
    host.endsWith(".localhost")
  );
}

/// "" when the URL is acceptable, otherwise the reason to show the user. HTTPS is
/// required because a bearer token on a cleartext hop to a remote host is a
/// credential handed to anyone on the path.
export function httpUrlError(raw: string): string {
  const url = raw.trim();
  if (!url) return "";
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return "That is not a valid URL.";
  }
  if (parsed.protocol === "https:") return "";
  if (parsed.protocol !== "http:") return "The URL must start with https://.";
  if (isLoopbackHost(parsed.hostname)) return "";
  return `http:// is only allowed for localhost — use https:// for ${parsed.hostname}.`;
}
