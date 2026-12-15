import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import { marketList, marketPublish, publisherGet, publisherClaim, type MarketSkill } from "@/lib/market";
import type { SkillEntry } from "@/lib/agents";
import { plainError } from "@/lib/plainError";

const inputCls =
  "h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none";

const slugify = (s: string) =>
  s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64);

const handleify = (s: string) => s.toLowerCase().replace(/[^a-z0-9_-]/g, "").slice(0, 32);

// Publish a local skill to the marketplace. Publishing is tied to an anonymous
// publisher handle (a local token + a chosen, unique name); the author is the
// verified handle, set server-side. No account or email.
export function PublishSkillDialog({
  skill,
  onClose,
}: {
  skill: SkillEntry;
  onClose: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  // undefined = loading, null = no handle yet, string = claimed handle.
  const [handle, setHandle] = useState<string | null | undefined>(undefined);
  const [editingHandle, setEditingHandle] = useState(false);
  const [handleDraft, setHandleDraft] = useState("");
  const [claiming, setClaiming] = useState(false);

  const [slug, setSlug] = useState(slugify(skill.name));
  const [name, setName] = useState(skill.name);
  const [description, setDescription] = useState(skill.description ?? "");
  const [tags, setTags] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const [market, setMarket] = useState<MarketSkill[]>([]);

  useEffect(() => {
    publisherGet()
      .then((p) => setHandle(p.handle))
      .catch(() => setHandle(null));
    // Know whether this slug is already published (by me = update, by someone
    // else = blocked), so the user doesn't accidentally re-publish a duplicate.
    marketList().then(setMarket).catch(() => {});
  }, []);

  const claim = async () => {
    const h = handleify(handleDraft);
    if (!h) return;
    setClaiming(true);
    setErr("");
    try {
      const saved = await publisherClaim(h);
      setHandle(saved);
      setEditingHandle(false);
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setClaiming(false);
    }
  };

  // Is this slug already in the marketplace? mine → Manage/Update; theirs → block.
  const existing = market.find((s) => s.slug === slug.trim());
  const mine = !!existing && !!handle && existing.owner?.handle === handle;
  const takenByOther = !!existing && !mine;
  const canSubmit = !!handle && !!slug.trim() && !!name.trim() && !takenByOther;

  const submit = async () => {
    if (!canSubmit) return;
    setBusy(true);
    setErr("");
    try {
      const content = await invoke<string>("read_text_file", { path: skill.doc });
      await marketPublish({
        slug: slug.trim(),
        name: name.trim(),
        description: description.trim(),
        content,
        tags: tags
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
      });
      setDone(true);
    } catch (e) {
      setErr(plainError(e));
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.skill} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">{mine ? "Manage skill" : "Publish skill"}</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        {done ? (
          <div className="flex flex-col items-center gap-3 p-6 text-center">
            <div className="flex h-10 w-10 items-center justify-center rounded-full bg-primary/15 text-primary">
              <Icon icon={Icons.check} size={18} />
            </div>
            <p className="text-sm text-foreground">
              {mine ? "Updated" : "Published"} <b>{name}</b> as <b>@{handle}</b>.
            </p>
            <p className="text-[12px] text-muted-foreground">
              Anyone can now find and install it. Installs are safety-reviewed first.
            </p>
            <Button size="sm" onClick={onClose}>
              Done
            </Button>
          </div>
        ) : (
          <>
            <div className="flex flex-col gap-3 p-4">
              {/* Publisher identity */}
              <div className="rounded-lg border border-border bg-background/50 p-2.5">
                {handle && !editingHandle ? (
                  <div className="flex items-center gap-2">
                    <span className="text-[11px] text-muted-foreground">Publishing as</span>
                    <span className="text-sm font-medium text-foreground">@{handle}</span>
                    <button
                      onClick={() => {
                        setHandleDraft(handle);
                        setEditingHandle(true);
                      }}
                      className="ml-auto text-[11px] text-muted-foreground hover:text-foreground"
                    >
                      Change
                    </button>
                  </div>
                ) : (
                  <div className="flex flex-col gap-1.5">
                    <span className="text-[11px] text-muted-foreground">
                      {handle ? "Change your handle (once every 7 days)" : "Choose a publisher handle"}
                    </span>
                    <div className="flex items-center gap-2">
                      <span className="text-sm text-muted-foreground">@</span>
                      <input
                        autoFocus
                        value={handleDraft}
                        onChange={(e) => setHandleDraft(handleify(e.target.value))}
                        onKeyDown={(e) => e.key === "Enter" && claim()}
                        placeholder="your-handle"
                        spellCheck={false}
                        className={inputCls + " flex-1"}
                      />
                      <Button size="sm" onClick={claim} disabled={claiming || !handleDraft}>
                        {claiming ? "…" : handle ? "Update" : "Claim"}
                      </Button>
                      {handle && (
                        <Button variant="ghost" size="sm" onClick={() => setEditingHandle(false)}>
                          Cancel
                        </Button>
                      )}
                    </div>
                    <span className="text-[10px] text-muted-foreground">
                      Unique, 2-32 chars: letters, numbers, - or _. It becomes your verified author name.
                    </span>
                  </div>
                )}
              </div>

              <p className="text-[12px] leading-relaxed text-muted-foreground">
                {mine ? (
                  <>
                    You already published this as <b>@{handle}</b>. Updating re-uploads its SKILL.md and details
                    to the same listing (no duplicate).
                  </>
                ) : (
                  <>
                    Share <b>{skill.name}</b> on the public marketplace. Its SKILL.md is uploaded as-is.
                  </>
                )}
              </p>
              {takenByOther && (
                <p className="text-[11px] leading-relaxed text-warning">
                  The slug <b>{slug.trim()}</b> is already taken by @{existing?.owner?.handle}. Pick a different
                  slug to publish.
                </p>
              )}
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Slug (the marketplace id)
                <input
                  value={slug}
                  onChange={(e) => setSlug(slugify(e.target.value))}
                  placeholder="e.g. pdf-extract"
                  spellCheck={false}
                  className={inputCls}
                />
              </label>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Name
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  spellCheck={false}
                  className={inputCls}
                />
              </label>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Description
                <input
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder="One line on what it does and when to use it"
                  spellCheck={false}
                  className={inputCls}
                />
              </label>
              <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                Tags (comma-separated)
                <input
                  value={tags}
                  onChange={(e) => setTags(e.target.value)}
                  placeholder="git, workflow"
                  spellCheck={false}
                  className={inputCls}
                />
              </label>
              {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
              <Button variant="ghost" size="sm" onClick={onClose}>
                Cancel
              </Button>
              <Button size="sm" onClick={submit} disabled={busy || !canSubmit} title={!handle ? "Claim a handle first" : ""}>
                {busy ? (mine ? "Updating…" : "Publishing…") : mine ? "Update" : "Publish"}
              </Button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
