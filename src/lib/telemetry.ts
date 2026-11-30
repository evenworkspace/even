import { invoke } from "@tauri-apps/api/core";

// Frontend bridge to the Rust telemetry pipe. UI-only events go through here;
// backend/agent actions are instrumented directly in Rust. Props must be
// content-free (no paths, URLs, code, prompts, or secrets).

export type TelemetryStatus = {
  enabled: boolean; // consent
  available: boolean; // a PostHog key is baked in
};

export const telemetryStatus = () => invoke<TelemetryStatus>("telemetry_status");
export const telemetrySetConsent = (enabled: boolean) =>
  invoke<void>("telemetry_set_consent", { enabled });

/** Fire-and-forget UI event. No-op in the backend when telemetry is off. */
export function track(event: string, props?: Record<string, unknown>) {
  invoke("telemetry_track", { event, props: props ?? null }).catch(() => {});
}
