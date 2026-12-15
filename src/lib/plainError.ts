// One place that turns whatever was thrown into a sentence a person can act on.
//
// Most backend errors already are sentences; those pass through tidied. Known
// machine errors (network, disk, permissions) get a plain sentence. Anything
// else that only a developer could read is replaced, and its text is kept so it
// can be attached to feedback.

export type KeptError = { text: string; at: number };
let last: KeptError | null = null;

/** The newest error whose text was replaced, for the feedback dialog. */
export const lastRawError = (): KeptError | null => last;

const OFFLINE = "Could not reach the internet. Check your connection and try again.";
const SLOW = "That took too long. Try again in a moment.";
const FALLBACK = "Something went wrong. Try again, and send feedback from Settings if it keeps happening.";

// First match wins, so the specific ones come first.
const KNOWN: [RegExp, string][] = [
  [/cannot connect to the docker daemon|docker daemon is not running|docker\.sock/i, "Docker is not running. Start it, then try again."],
  [/port is already allocated|address already in use|EADDRINUSE|os error 48\b|os error 98\b/i, "Another program is already using that port."],
  [/(localhost|127\.0\.0\.1)\S*.*(connection refused|ECONNREFUSED|os error (61|111|10061))/i, "That service is not running on this computer. Start it, then try again."],
  [/dns fail|dns error|failed to lookup address|ENOTFOUND|getaddrinfo|network is unreachable|no route to host|failed to fetch|load failed$|networkerror|connection refused|connection reset|ECONNREFUSED|ECONNRESET|os error (50|51|54|60|61)\b/i, OFFLINE],
  [/certificate|tls handshake|unknownissuer/i, "Could not make a secure connection. Check this computer's date and network, then try again."],
  [/timed out|timeout|ETIMEDOUT|deadline (has )?elapsed/i, SLOW],
  [/no space left|os error 28\b|ENOSPC|disk full|os error 112\b/i, "The disk is full. Free some space, then try again."],
  [/read-only file ?system|os error 30\b/i, "That disk is read-only, so Even could not save there."],
  [/permission denied|EACCES|EPERM|operation not permitted|access is denied|os error (1|5|13)\b/i, "Even is not allowed to do that here. Check the permissions of the file or folder."],
  [/no such file or directory|ENOENT|cannot find the (file|path)|os error (2|3)\b/i, "That file or folder is no longer there."],
  [/not a git repository/i, "This folder is not a git repository yet."],
  [/\b(status(?: code)?:? ?|returned |http )401\b|unauthorized/i, "You are signed out, or the key is no longer valid. Sign in again."],
  [/\b(status(?: code)?:? ?|returned |http )403\b|\bforbidden\b/i, "That account is not allowed to do this."],
  [/\b(status(?: code)?:? ?|returned |http )404\b/i, "That could not be found. It may have been moved or removed."],
  [/\b(status(?: code)?:? ?|returned |http )429\b|too many requests|rate limit/i, "Too many requests. Wait a minute, then try again."],
  [/\b(status(?: code)?:? ?|returned |http )5\d\d\b/i, "The service is having trouble right now. Try again in a few minutes."],
];

// Text only a developer can use: code, stack traces, parser positions, internals.
const MACHINE =
  /is not a function|undefined|cannot read propert|null is not|\bpanicked\b|JoinError|os error \d|at line \d+ column|expected value|invalid type:|missing field|unexpected (token|end of)|unknown variant|\bserde|0x[0-9a-f]{4,}|^\s*[{[]|\n\s+at |\w::\w|missing '|\bmutex\b|state not managed|command \w+ not found|invalid args/i;
/** Node-style codes (EPIPE, ECONNABORTED). Case matters: "exists" is a word. */
const CODE = /\bE[A-Z]{4,}\b/;

const textOf = (e: unknown): string => {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  if (e && typeof e === "object" && typeof (e as { message?: unknown }).message === "string") return (e as { message: string }).message;
  return String(e);
};

/** `e` as a sentence for the screen. Never throws, never returns "". */
export function plainError(e: unknown): string {
  const raw = textOf(e).trim();
  const keep = (said: string) => {
    last = { text: raw.slice(0, 4000), at: Date.now() };
    console.warn("[even]", raw);
    return said;
  };
  for (const [is, said] of KNOWN) if (is.test(raw)) return keep(said);
  const text = raw.replace(/^((uncaught|fatal|error|typeerror|exception):?\s+)+/i, "").trim();
  if (!text || text === "[object Object]" || MACHINE.test(raw) || CODE.test(raw)) return keep(FALLBACK);
  // A path, a `name` or a flag at the start keeps its own case.
  const first = text.split(/\s/, 1)[0];
  const tidy = /^[a-z][a-z'’-]*[,:]?$/.test(first) ? text[0].toUpperCase() + text.slice(1) : text;
  return /[.!?…:)"”`]$/.test(tidy) || tidy.includes("\n") ? tidy : `${tidy}.`;
}
