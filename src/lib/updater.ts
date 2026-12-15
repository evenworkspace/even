import { useCallback, useEffect, useRef, useState } from "react";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { plainError } from "@/lib/plainError";

// Managed policy (IT-deployed): when `disable_update` is set, the in-app
// updater is turned off entirely so the fleet is updated out-of-band. Read once
// and cached; a missing policy file resolves to all-false (unmanaged).
type Policy = { disable_update: boolean; managed: boolean };
let policyPromise: Promise<Policy> | null = null;
function managedPolicy(): Promise<Policy> {
  if (!policyPromise) {
    policyPromise = invoke<Policy>("policy_get").catch(
      () => ({ disable_update: false, managed: false }) as Policy
    );
  }
  return policyPromise;
}

export type UpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "current" // checked, already on the latest version
  | "downloading"
  | "installing"
  | "managed" // the organisation updates Even, not this card
  | "check-failed"
  | "install-failed";

/** What has arrived of the download, in bytes; `total` is 0 when the server did not say. */
export type Progress = { got: number; total: number };

/** "0.0.39" of "0.0.39-beta.1": the part a person compares. */
export const shortVersion = (v: string) => v.trim().replace(/^v/i, "").replace(/[-+].*$/, "");

/** Old and new version for the card. Two builds of one number keep their endings. */
export function versionPair(from: string, to: string): [string, string] {
  const [a, b] = [shortVersion(from), shortVersion(to)];
  return a === b ? [from.replace(/^v/i, ""), to.replace(/^v/i, "")] : [a, b];
}

/** Release notes as short points. They are written as a few sentences or as a
 *  list; a build without notes says only its own name, which is nothing to show. */
export function notePoints(body: string | undefined | null): string[] {
  const text = (body ?? "").replace(/\r/g, "").trim();
  if (!text || /^even\s+v?[\d.]+[\w.-]*\.?$/i.test(text)) return [];
  const plain = (l: string) => l.replace(/^\s*(?:[-*•]|\d+[.)])\s+/, "").replace(/^#+\s*/, "").replace(/\*\*|__|`/g, "").replace(/\[([^\]]+)\]\([^)]+\)/g, "$1").trim();
  const lines = text.split("\n").map(plain).filter(Boolean);
  if (lines.length > 1) return lines;
  return lines[0].split(/(?<=[a-z0-9)][.!?])\s+(?=[A-Z])/).map((l) => l.trim()).filter(Boolean);
}

const MB = 1024 * 1024;
/** "42 of 118 MB", or "42 MB so far". */
export function progressText({ got, total }: Progress): string {
  const mb = (n: number) => Math.round(n / MB);
  if (!got && !total) return "Starting…";
  return total > 0 ? `${Math.min(mb(got), mb(total))} of ${mb(total)} MB` : `${mb(got)} MB so far`;
}

// How often the running app re-checks for an update in the background, so a
// long-lived session learns about a release without a manual check or relaunch.
const POLL_MS = 3 * 60 * 60 * 1000; // every 3 hours

// Checks on launch and then periodically (per the chosen UX: detect, then ask
// before installing). The download is signature-verified (minisign) by the
// updater plugin before it is applied; we just drive the UI + relaunch.
export function useUpdater() {
  const [update, setUpdate] = useState<Update | null>(null);
  const [status, setStatus] = useState<UpdateStatus>("idle");
  const [progress, setProgress] = useState<Progress>({ got: 0, total: 0 });
  const [version, setVersion] = useState("");
  const [error, setError] = useState("");
  const at = useRef(status);
  at.current = status;

  useEffect(() => {
    let cancelled = false;
    // Silent background check: surface the banner only when an update is found
    // AND we're idle — never interrupt an in-flight download/install or clobber
    // a result the user is currently looking at.
    const probe = async () => {
      try {
        if ((await managedPolicy()).disable_update) return; // IT-managed: no in-app updates
        const u = await check();
        if (cancelled || !u) return;
        if (at.current !== "idle") return;
        setUpdate(u);
        setStatus("available");
      } catch {
        /* offline / no endpoint / dev build — stay idle, retry next tick */
      }
    };
    void getVersion().then((v) => !cancelled && setVersion(v)).catch(() => {});
    void probe(); // on launch
    const id = window.setInterval(probe, POLL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, []);

  const install = useCallback(async () => {
    if (!update) return;
    setError("");
    setProgress({ got: 0, total: 0 });
    setStatus("downloading");
    try {
      let total = 0;
      let got = 0;
      await update.downloadAndInstall((e) => {
        if (e.event === "Started") {
          total = e.data.contentLength ?? 0;
          setProgress({ got, total });
        } else if (e.event === "Progress") {
          got += e.data.chunkLength;
          setProgress({ got, total });
        } else if (e.event === "Finished") {
          setStatus("installing");
        }
      });
      await relaunch();
    } catch (e) {
      setError(plainError(e));
      setStatus("install-failed");
    }
  }, [update]);

  const dismiss = useCallback(() => {
    setStatus("idle");
    setUpdate(null);
  }, []);

  // Manual "Check for Updates" (from the app menu): re-check and surface the
  // result — banner if there's an update, "up to date" otherwise.
  const recheck = useCallback(async () => {
    if (at.current === "downloading" || at.current === "installing") return; // an update on its way keeps its card
    setError("");
    if ((await managedPolicy()).disable_update) {
      // IT-managed: updates are handled out-of-band.
      setStatus("managed");
      return;
    }
    setUpdate(null);
    setStatus("checking");
    try {
      const u = await check();
      if (u) {
        setUpdate(u);
        setStatus("available");
      } else {
        setStatus("current");
      }
    } catch (e) {
      setError(plainError(e));
      setStatus("check-failed");
    }
  }, []);

  return { update, status, progress, version, error, install, dismiss, recheck };
}
