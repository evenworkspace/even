// Leaf name of a path, handling both POSIX "/" and Windows "\" separators.
export function basename(p: string): string {
  return p.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || p;
}
