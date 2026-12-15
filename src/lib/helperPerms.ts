import { invoke } from "@tauri-apps/api/core";

// Helper permissions (src-tauri/src/helper_perms.rs): what a helper agent may
// touch, declared when it starts. Field names are camelCase (serde rename).

/** A folder entry meaning "anywhere on disk" (credential paths still denied). */
export const ANYWHERE = "*";

export type HelperPresetId = "research" | "edit" | "full";

export type HelperPerms = {
  /** "research" | "edit" | "full", or "custom" once changed. */
  preset: string;
  read: string[];
  write: string[];
  network: boolean;
  shell: boolean;
  /** Even tool group ids (see TOOL_GROUPS). */
  tools: string[];
};

/** A request: every field optional, missing ones come from the preset. */
export type PermsRequest = {
  preset?: HelperPresetId;
  folders?: string[];
  read?: string[];
  write?: string[];
  network?: boolean;
  shell?: boolean;
  tools?: string[];
};

export type CatalogEntry = { id: string; label: string; description: string };
export type PermsCatalog = { presets: CatalogEntry[]; groups: CatalogEntry[] };

export const helperPermsCatalog = () => invoke<PermsCatalog>("helper_perms_catalog");
export const helperPermsSet = (runId: string, perms: PermsRequest) =>
  invoke<HelperPerms>("helper_perms_set", { runId, perms });

/** The default for a helper that declares nothing (mirrors DEFAULT_PRESET). */
export const DEFAULT_PRESET: HelperPresetId = "edit";

/**
 * Turn a permission set back into a request that reproduces it exactly, with
 * one change applied. Used by the editor, which edits field by field.
 */
export function toRequest(p: HelperPerms, change: Partial<PermsRequest> = {}): PermsRequest {
  return {
    preset: (["research", "edit", "full"].includes(p.preset) ? p.preset : DEFAULT_PRESET) as HelperPresetId,
    read: p.read,
    write: p.write,
    network: p.network,
    shell: p.shell,
    tools: p.tools,
    ...change,
  };
}

/** Toggle one tool group in a list, keeping it duplicate-free. */
export function toggleGroup(tools: string[], group: string): string[] {
  return tools.includes(group) ? tools.filter((t) => t !== group) : [...tools, group];
}

/** Display a folder relative to the helper's own (short, for chips). */
export function folderLabel(folder: string, runCwd: string, home?: string): string {
  if (folder === ANYWHERE) return "anywhere";
  const trim = (s: string) => s.replace(/[/\\]+$/, "");
  if (trim(folder) === trim(runCwd)) return "this folder";
  if (home && folder.startsWith(home)) return "~" + folder.slice(home.length);
  return folder;
}
