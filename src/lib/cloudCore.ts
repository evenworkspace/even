export const EVEN_CONTROL_ORIGIN = "https://even.dev";

export type CloudSection =
  | "overview"
  | "people"
  | "devices"
  | "policy"
  | "catalog"
  | "approvals"
  | "runs"
  | "audit"
  | "billing"
  | "identity";

export type CloudFunctionFetch = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export async function requestCloudFunction<T>({
  fetcher,
  supabaseUrl,
  publishableKey,
  accessToken,
  name,
  body,
}: {
  fetcher: CloudFunctionFetch;
  supabaseUrl: string;
  publishableKey: string;
  accessToken?: string | null;
  name: string;
  body: Record<string, unknown>;
}): Promise<T> {
  if (!/^[a-z0-9-]+$/.test(name)) throw new Error("Invalid cloud function name.");
  const response = await fetcher(
    `${supabaseUrl.replace(/\/$/, "")}/functions/v1/${name}`,
    {
      method: "POST",
      headers: {
        apikey: publishableKey,
        ...(accessToken ? { Authorization: `Bearer ${accessToken}` } : {}),
        "Content-Type": "application/json",
      },
      body: JSON.stringify(body),
    },
  );
  const payload = (await response.json().catch(() => ({}))) as T & {
    error?: string;
  };
  if (!response.ok || payload.error) {
    throw new Error(
      payload.error ?? `Even Cloud returned HTTP ${response.status}.`,
    );
  }
  return payload;
}

export function controlPlaneUrl({
  section = "overview",
  organizationId,
  plan,
  desktopAuth,
  code,
}: {
  section?: CloudSection;
  organizationId?: string;
  plan?: "team";
  desktopAuth?: string;
  code?: string;
} = {}): string {
  const url = new URL("/admin/", EVEN_CONTROL_ORIGIN);
  url.searchParams.set("section", section);
  if (organizationId) url.searchParams.set("org", organizationId);
  if (plan) url.searchParams.set("plan", plan);
  if (desktopAuth) url.searchParams.set("desktop_auth", desktopAuth);
  if (code) url.searchParams.set("code", code);
  return url.toString();
}

export function createDesktopAuthVerifier(
  randomize: (bytes: Uint8Array) => Uint8Array = (bytes) =>
    crypto.getRandomValues(bytes),
): string {
  const bytes = randomize(new Uint8Array(32));
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

export function isDesktopAuthRequestFresh(
  expiresAt: string,
  now = Date.now(),
): boolean {
  const expires = new Date(expiresAt).getTime();
  return Number.isFinite(expires) && expires > now;
}

export function withEffectivePlan<T extends { plan_code: string }>(
  organization: T,
  effectivePlan: unknown,
): T {
  return {
    ...organization,
    plan_code:
      typeof effectivePlan === "string" && effectivePlan
        ? effectivePlan
        : organization.plan_code,
  };
}
