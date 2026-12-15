type Row = { title: string; about: string; words?: string };
type Group<R extends Row> = { label: string; rows: R[] };

/** The rows every typed word is found in, in their groups. A group whose own
 *  name matches keeps all its rows. Nothing typed finds nothing. */
export function findSettings<R extends Row, G extends Group<R>>(groups: (G & { rows: R[] })[], query: string): (G & { rows: R[] })[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const has = (text: string) => words.every((w) => text.toLowerCase().includes(w));
  return groups
    .map((g) => ({ ...g, rows: has(g.label) ? g.rows : g.rows.filter((r) => has(`${g.label} ${r.title} ${r.about} ${r.words ?? ""}`)) }))
    .filter((g) => g.rows.length > 0);
}
