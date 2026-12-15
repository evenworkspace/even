// Connecting a GitHub account with one click (github_connect in
// src-tauri/src/agent_setup.rs): GitHub's tool is installed if this computer
// has none, then the user signs in on github.com with a short code.
import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { plainError } from "@/lib/plainError";

type Event = { step: "install"; percent: number } | { step: "code"; code: string; url: string };
export type GithubSetup = {
  busy: boolean;
  /** How much of GitHub's tool has been downloaded; null when it is not downloading. */
  percent: number | null;
  /** The code to type on the sign-in page, once there is one. */
  code: string;
  page: string;
  error: string;
};

const IDLE: GithubSetup = { busy: false, percent: null, code: "", page: "", error: "" };
let state = IDLE;
const listeners = new Set<() => void>();
const set = (next: Partial<GithubSetup>) => {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
};

export const useGithubSetup = () =>
  useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => state,
  );

/** What is happening, in a few words. */
export function githubStep(s: GithubSetup): string {
  if (s.code) return "Type this code on the GitHub page";
  if (s.percent !== null) return s.percent >= 100 ? "Installing" : `Downloading, ${s.percent}%`;
  return "Opening GitHub";
}

let listening = false;

/** Resolves true once an account is connected. */
export async function connectGithub(): Promise<boolean> {
  if (state.busy) return false;
  if (!listening) {
    listening = true;
    await listen<Event>("github-setup", ({ payload: p }) => {
      if (!state.busy) return;
      if (p.step === "install") set({ percent: p.percent });
      else set({ percent: null, code: p.code, page: p.url });
    });
  }
  set({ ...IDLE, busy: true });
  try {
    await invoke("github_connect");
    set(IDLE);
    return true;
  } catch (e) {
    set({ ...IDLE, error: String(e) === "cancelled" ? "" : plainError(e) });
    return false;
  }
}

export const cancelGithub = () => void invoke("agent_sign_in_cancel", { id: "github" }).catch(() => {});
export const openGithubPage = () => void invoke("nbrowser_open_external", { url: state.page }).catch(() => {});
