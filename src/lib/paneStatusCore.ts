export type PaneState = "waiting" | "busy" | "done";

export type ClassifyInput = {
  bellUnanswered: boolean;
  msSinceOutput: number;
  tailLines: string[];
};

function looksLikeInputRequest(line: string): boolean {
  const l = line.trim();
  if (!l) return false;

  if (/\b(y\/n|yes\/no)\b/i.test(l)) return true;
  if (/\[y\/n\]|\(y\/n\)/i.test(l)) return true;
  if (/\bdo you want\b/i.test(l)) return true;
  if (/\bpress enter\b/i.test(l)) return true;
  if (/\bproceed\??\b/i.test(l)) return true;
  if (/^\u276F\s*\d/.test(l)) return true;

  return false;
}

function isBareShellPrompt(line: string): boolean {
  return /^[\w\d\/._~@\-:]*\s*[\$%#\u276F]\s*$/.test(line.trim());
}

export function classifyPaneState(input: ClassifyInput): PaneState {
  if (input.msSinceOutput < 3000) return "busy";
  if (input.bellUnanswered) return "waiting";

  const lines = input.tailLines;
  if (lines.length === 0) return "done";

  if (lines.some((l) => looksLikeInputRequest(l))) return "waiting";

  const lastLine = lines[lines.length - 1].trim();
  if (lastLine.endsWith("?")) return "waiting";

  if (isBareShellPrompt(lastLine)) return "done";

  return "done";
}

export function lastActivityLine(tailLines: string[]): string {
  if (tailLines.length === 0) return "";
  const line = tailLines[tailLines.length - 1].trim().replace(/\s+/g, " ");
  return line.length > 80 ? line.slice(0, 80) : line;
}
