import { invoke } from "@tauri-apps/api/core";

export interface Project {
  name: string;
  path: string;
  sessions: number;
  last_active: number;
}

export interface SessionDto {
  id: string;
  source: string;
  title: string;
  cwd: string;
  first_prompt: string;
  model: string | null;
  git_branch: string | null;
  msg_count: number;
  started_at: number;
  last_active: number;
  bypass: boolean;
}

export interface ResumeCmd {
  cmd: string;
  cwd: string;
  source: string;
  title: string;
}

export interface PostDto {
  id: number;
  author: string | null;
  kind: string;
  body: string;
  at: number;
}

export interface FsEntry {
  name: string;
  path: string;
  is_dir: boolean;
}

export interface DirHit {
  path: string;
  name: string;
  /** Parent dir for display (home collapsed to ~). */
  parent: string;
}

/** Somebody else (an agent, mostly) wrote the file since it was read. */
export const CHANGED_ON_DISK = "changed-on-disk";

export const api = {
  projects: () => invoke<Project[]>("projects"),
  sessions: (cwd: string) => invoke<SessionDto[]>("sessions", { cwd }),
  board: (cwd: string) => invoke<PostDto[]>("board", { cwd }),
  homeDir: () => invoke<string>("home_dir"),
  listDir: (path: string) => invoke<FsEntry[]>("list_dir", { path }),
  createFolder: (parent: string, name: string) => invoke<string>("create_folder", { parent, name }),
  readTextFile: (path: string) => invoke<string>("read_text_file", { path }),
  // Read a binary file (e.g. an image) as standard base64, for a data: URL.
  readFileBase64: (path: string) => invoke<string>("read_file_base64", { path }),
  /** `base`: what the file held when the edit began. When it holds something
   *  else now, nothing is written and this fails with CHANGED_ON_DISK. */
  saveTextFile: (path: string, content: string, base: string | null) =>
    invoke<void>("save_text_file", { path, content, base }),
  resumeCommand: (id: string) => invoke<ResumeCmd>("resume_command", { id }),
  // Deep folder search for the pin-a-folder finder. `extra` = known folders
  // (pins + recent projects) that are always considered.
  dirSearch: (query: string, extra: string[]) =>
    invoke<DirHit[]>("dir_search", { query, extra }),
  dirIndexWarm: () => invoke<void>("dir_index_warm"),
  // Resolve a site's real favicon to a data: URL (backend fetch, cached on disk).
  // null when the site has no usable favicon.
  favicon: (url: string) => invoke<string | null>("favicon", { url }),
  // Built-in ad blocker (WKContentRuleList).
  adblockStatus: () => invoke<{ enabled: boolean; chunks: number }>("adblock_status"),
  adblockSetEnabled: (enabled: boolean) => invoke<void>("adblock_set_enabled", { enabled }),
  adblockUpdate: () => invoke<number>("adblock_update"),
  // Shields per site: `host` is the site key the toggle covers (null: not a web page).
  adblockSiteStatus: (url: string) =>
    invoke<{ host: string | null; off: boolean }>("adblock_site_status", { url }),
  adblockSiteSet: (url: string, enabled: boolean) =>
    invoke<{ host: string | null; off: boolean }>("adblock_site_set", { url, enabled }),
  // Installed coding agents (id/label/present) — drives the inline-edit picker.
  agentsDetect: () =>
    invoke<import("@/lib/agents").AgentInfo[]>("agents_detect"),
  // Cmd+K inline edit: a chosen agent rewrites the selected region; returns the
  // replacement text the editor applies to the range.
  agentInlineEdit: (a: {
    agentId: string;
    instruction: string;
    selection: string;
    language: string;
    filePath: string;
    fileContext: string;
    selStartLine: number;
    selEndLine: number;
  }) => invoke<string>("agent_inline_edit", a),
};
