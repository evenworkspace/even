// Files the assistant sent (ea_attach / ea_notify) as stage items: each
// image an image item, the other files one list item. A click opens the kept
// copy; the folder button shows it in Finder/Explorer. Previews (images,
// video frames, PDF first pages) are made by the backend.

import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icons } from "@/components/icons";
import { ImageView } from "@/components/stage/MediaViews";
import { ListView } from "@/components/stage/KindViews";
import { StageActions } from "@/components/stage/ActivityView";
import type { SentFile } from "@/lib/sentFiles";
import { sentFileItems, sentFileLabel } from "@/lib/stageActivity";
import { cn } from "@/lib/utils";
import { plainError } from "@/lib/plainError";

const previewCache = new Map<string, string | null>();

const wantsPreview = (f: SentFile) => f.kind === "image" || f.kind === "video" || f.kind === "pdf";

function usePreviews(files: SentFile[]): ReadonlyMap<string, string | null> {
  const [, bump] = useState(0);
  const ids = files.map((f) => f.id).join(",");
  useEffect(() => {
    let alive = true;
    for (const f of files) {
      if (!wantsPreview(f) || previewCache.has(f.id)) continue;
      invoke<string | null>("ea_attachment_preview", { id: f.id })
        .then((url) => previewCache.set(f.id, url ?? null))
        .catch(() => previewCache.set(f.id, null))
        .finally(() => alive && bump((n) => n + 1));
    }
    return () => {
      alive = false;
    };
  }, [ids]);
  const out = new Map<string, string | null>();
  for (const f of files) {
    if (!wantsPreview(f)) out.set(f.id, null);
    else if (previewCache.has(f.id)) out.set(f.id, previewCache.get(f.id) ?? null);
  }
  return out;
}

export function SentFilesStage({ files, scope, className }: { files: SentFile[]; scope: string; className?: string }) {
  const previews = usePreviews(files);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const key = [...previews.entries()].map(([k, v]) => `${k}:${v ? 1 : 0}`).join(",");
  const built = useMemo(() => sentFileItems(scope, files, previews), [scope, files, key]);
  if (!files.length) return null;
  const run = (cmd: "ea_attachment_open" | "ea_attachment_reveal", id: string) =>
    void invoke(cmd, { id })
      .then(() => setErrors((e) => (e[id] ? { ...e, [id]: "" } : e)))
      .catch((err: unknown) => setErrors((e) => ({ ...e, [id]: plainError(err) })));
  const actions = (f: SentFile) => [
    { key: "open", label: "Open", text: true, hint: `Open ${f.name}`, onClick: () => run("ea_attachment_open", f.id) },
    {
      key: "reveal",
      label: `Show ${f.name} in folder`,
      hint: "Show in folder",
      icon: Icons.folderOpen,
      onClick: () => run("ea_attachment_reveal", f.id),
    },
  ];
  const byId = new Map(files.map((f) => [f.id, f]));
  const list = built.list?.list
    ? {
        items: built.list.list.items.map((it, i) => {
          const err = errors[built.fileIds[i]];
          return err ? { ...it, subtitle: err } : it;
        }),
      }
    : null;
  return (
    <div data-even-ui="ea-sent-files" className={cn("my-2 flex max-w-md flex-col gap-2", className)}>
      {built.images.map(({ item, file }) => (
        <div key={item.id} data-stage-kind="image">
          {item.image && <ImageView image={item.image} openLabel={`Open ${file.name}`} onOpen={() => run("ea_attachment_open", file.id)} />}
          <div className="mt-1 flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate text-[12px] text-muted-foreground">{errors[file.id] || sentFileLabel(file)}</span>
            <StageActions actions={actions(file)} />
          </div>
        </div>
      ))}
      {list && (
        <div data-stage-kind="list">
          <ListView
            list={list}
            onRow={(i) => run("ea_attachment_open", built.fileIds[i])}
            rowTitle={(i) => `Open ${byId.get(built.fileIds[i])?.name ?? "file"}`}
            rowEnd={(i) => {
              const f = byId.get(built.fileIds[i]);
              return f ? <StageActions actions={actions(f).filter((a) => a.key === "reveal")} /> : null;
            }}
          />
        </div>
      )}
    </div>
  );
}
