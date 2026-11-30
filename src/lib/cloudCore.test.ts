import { describe, expect, it, vi } from "vitest";
import {
  controlPlaneUrl,
  createDesktopAuthVerifier,
  isDesktopAuthRequestFresh,
  requestCloudFunction,
  withEffectivePlan,
} from "./cloudCore";

describe("requestCloudFunction", () => {
  it("sends the authenticated JSON request expected by Supabase Edge", async () => {
    const fetcher = vi.fn(async (_input: string | URL | Request, _init?: RequestInit) =>
      new Response(JSON.stringify({ url: "https://checkout.example" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );
    await expect(
      requestCloudFunction<{ url: string }>({
        fetcher,
        supabaseUrl: "https://project.supabase.co/",
        publishableKey: "public-key",
        accessToken: "access-token",
        name: "billing-checkout",
        body: { organizationId: "org-1" },
      }),
    ).resolves.toEqual({ url: "https://checkout.example" });
    expect(fetcher).toHaveBeenCalledWith(
      "https://project.supabase.co/functions/v1/billing-checkout",
      expect.objectContaining({
        method: "POST",
        headers: expect.objectContaining({
          apikey: "public-key",
          Authorization: "Bearer access-token",
          "Content-Type": "application/json",
        }),
        body: JSON.stringify({ organizationId: "org-1" }),
      }),
    );
  });

  it("supports public device-authorization calls without a bearer token", async () => {
    const fetcher = vi.fn(async (_input: string | URL | Request, _init?: RequestInit) =>
      new Response(JSON.stringify({ status: "pending" }), { status: 200 }),
    );
    await requestCloudFunction({
      fetcher,
      supabaseUrl: "https://project.supabase.co",
      publishableKey: "public-key",
      name: "desktop-auth",
      body: { action: "start" },
    });
    const headers = (fetcher.mock.calls[0][1] as RequestInit).headers as Record<
      string,
      string
    >;
    expect(headers.Authorization).toBeUndefined();
  });

  it("surfaces an Edge error instead of the generic transport message", async () => {
    const fetcher = vi.fn(async (_input: string | URL | Request, _init?: RequestInit) =>
      new Response(JSON.stringify({ error: "organization not found" }), {
        status: 404,
      }),
    );
    await expect(
      requestCloudFunction({
        fetcher,
        supabaseUrl: "https://project.supabase.co",
        publishableKey: "public-key",
        accessToken: "token",
        name: "billing-checkout",
        body: {},
      }),
    ).rejects.toThrow("organization not found");
  });

  it("rejects a malformed function name before making a request", async () => {
    const fetcher = vi.fn();
    await expect(
      requestCloudFunction({
        fetcher,
        supabaseUrl: "https://project.supabase.co",
        publishableKey: "public-key",
        name: "../secrets",
        body: {},
      }),
    ).rejects.toThrow("Invalid cloud function name");
    expect(fetcher).not.toHaveBeenCalled();
  });
});

describe("desktop control-plane links", () => {
  it("builds an organization-scoped admin link", () => {
    expect(
      controlPlaneUrl({
        section: "identity",
        organizationId: "org-1",
      }),
    ).toBe("https://even.dev/admin/?section=identity&org=org-1");
  });

  it("includes the explicit team-create intent", () => {
    expect(controlPlaneUrl({ section: "billing", plan: "team" })).toContain(
      "plan=team",
    );
  });
});

describe("organization plan hydration", () => {
  it("uses the server-enforced subscription plan in membership cards", () => {
    expect(
      withEffectivePlan({ id: "org-1", plan_code: "free" }, "team"),
    ).toEqual({ id: "org-1", plan_code: "team" });
  });

  it("retains the base plan when no effective value is returned", () => {
    expect(withEffectivePlan({ plan_code: "free" }, null).plan_code).toBe(
      "free",
    );
  });
});

describe("desktop authorization primitives", () => {
  it("creates a 256-bit base64url verifier", () => {
    const verifier = createDesktopAuthVerifier((array) => array.fill(255));
    expect(verifier).toMatch(/^[A-Za-z0-9_-]{43}$/);
  });

  it("accepts only unexpired authorization requests", () => {
    expect(isDesktopAuthRequestFresh("2026-07-10T12:01:00Z", Date.parse("2026-07-10T12:00:00Z"))).toBe(true);
    expect(isDesktopAuthRequestFresh("2026-07-10T11:59:00Z", Date.parse("2026-07-10T12:00:00Z"))).toBe(false);
    expect(isDesktopAuthRequestFresh("not-a-date")).toBe(false);
  });
});
