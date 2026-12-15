// One icon per stage kind, used in the stage header, the stack list, the
// saved list and the inline cards. No two kinds share an icon.

import { Icons } from "@/components/icons";
import type { StageItem, StageKind } from "@/lib/stage";

type IconRef = (typeof Icons)[keyof typeof Icons];

export const KIND_ICON: Record<StageKind, IconRef> = {
  table: Icons.table,
  chart: Icons.chart,
  confirm: Icons.confirm,
  audio: Icons.volume,
  video: Icons.play,
  file: Icons.fileCode,
  app: Icons.apps,
  image: Icons.image,
  doc: Icons.doc,
  code: Icons.code,
  stats: Icons.stats,
  checklist: Icons.checklist,
  progress: Icons.progress,
  timeline: Icons.timeline,
  list: Icons.list,
  diff: Icons.diff,
  form: Icons.form,
  link: Icons.link,
  embed: Icons.embed,
};

/** The kind's icon. A pie or donut chart shows a pie. */
export function kindIcon(kind: StageKind, item?: StageItem | null): IconRef {
  if (kind === "chart" && (item?.chart?.type === "pie" || item?.chart?.type === "donut")) return Icons.pie;
  return KIND_ICON[kind] ?? Icons.layouts;
}
