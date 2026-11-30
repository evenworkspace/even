import { useCallback, useEffect, useState } from "react";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { invoke } from "@tauri-apps/api/core";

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
  | "error";

// How often the running app re-checks for an update in the background, so a
// long-lived session learns about a release without a manual check or relaunch.
const POLL_MS = 3 * 60 * 60 * 1000; // every 3 hours

// Checks on launch and then periodically (per the chosen UX: detect, then ask
// before installing). The download is signature-verified (minisign) by the
// updater plugin before it is applied; we just drive the UI + relaunch.
export function useUpdater() {
  const [update, setUpdate] = useState<Update | null>(null);
  const [status, setStatus] = useState<UpdateStatus>("idle");
  const [pct, setPct] = useState(0);
  const [error, setError] = useState("");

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
        setStatus((s) => (s === "idle" ? "available" : s));
        setUpdate((prev) => prev ?? u);
      } catch {
        /* offline / no endpoint / dev build — stay idle, retry next tick */
      }
    };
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
    setStatus("downloading");
    try {
      let total = 0;
      let got = 0;
      await update.downloadAndInstall((e) => {
        if (e.event === "Started") {
          total = e.data.contentLength ?? 0;
        } else if (e.event === "Progress") {
          got += e.data.chunkLength;
          setPct(total ? Math.min(100, Math.round((got / total) * 100)) : 0);
        } else if (e.event === "Finished") {
          setStatus("installing");
        }
      });
      await relaunch();
    } catch (e) {
      setError(String(e));
      setStatus("error");
    }
  }, [update]);

  const dismiss = useCallback(() => {
    setStatus("idle");
    setUpdate(null);
  }, []);

  // Manual "Check for Updates" (from the app menu): re-check and surface the
  // result — banner if there's an update, "up to date" otherwise.
  const recheck = useCallback(async () => {
    setError("");
    if ((await managedPolicy()).disable_update) {
      // IT-managed: updates are handled out-of-band; report as up to date.
      setStatus("current");
      return;
    }
    setStatus("checking");
    try {
      const u = await check();
      if (u) {
        setUpdate(u);
        setStatus("available");
      } else {
        setUpdate(null);
        setStatus("current");
      }
    } catch (e) {
      setError(String(e));
      setStatus("error");
    }
  }, []);

  return { update, status, pct, error, install, dismiss, recheck };
}
