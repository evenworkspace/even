import * as Sentry from "@sentry/browser";
import { telemetryStatus } from "@/lib/telemetry";

// Frontend error capture, release-tagged and gated by the same telemetry consent
// as the backend. The DSN (a public client key) is baked in at build time by
// vite; absent DSN or opted-out consent makes this a clean no-op.
const env = import.meta.env as unknown as Record<string, string>;
const DSN = env.EVEN_SENTRY_DSN || "";
const VERSION = env.EVEN_APP_VERSION || "";

export async function initSentry() {
  if (!DSN) return;
  try {
    const { enabled } = await telemetryStatus();
    if (!enabled) return;
  } catch {
    return; // backend not ready / unavailable: stay silent
  }
  Sentry.init({
    dsn: DSN,
    release: VERSION ? `even@${VERSION}` : undefined,
    environment: import.meta.env.MODE, // "development" vs "production", filterable in Sentry
    sendDefaultPii: false,
    // Privacy: strip anything that could carry content or identity. We capture
    // the error + stack only, never request bodies, URLs, or the host name.
    beforeSend(event) {
      delete event.request;
      delete event.server_name;
      // Drop Vite HMR transients in dev: while a hot update is mid-flight, a
      // stale module can reference an identifier that was just renamed in
      // another module, throwing a ReferenceError that can never occur in a
      // production bundle (there is no HMR there). Real errors still flow in
      // both modes; only this dev-only hot-reload class is dropped.
      if (import.meta.env.DEV) {
        const ex = event.exception?.values?.[0];
        if (ex && ex.type === "ReferenceError" && /can't find variable|is not defined/i.test(ex.value || "")) {
          return null;
        }
      }
      return event;
    },
  });
}

// Let the consent toggle stop sending immediately without a restart.
export async function setSentryEnabled(enabled: boolean) {
  const client = Sentry.getClient();
  if (client) {
    client.getOptions().enabled = enabled;
  } else if (enabled) {
    await initSentry();
  }
}
