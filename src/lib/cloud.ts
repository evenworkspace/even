import { createClient, type Session, type User } from "@supabase/supabase-js";
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { agentList, displayStatus } from "@/lib/agentRuns";
import { approvalsPending, auditTail } from "@/lib/agentPackages";
import {
  controlPlaneUrl,
  requestCloudFunction,
  withEffectivePlan,
  type CloudSection,
} from "@/lib/cloudCore";

export const SUPABASE_URL = "https://gpefxaloebfbnfhdbuuk.supabase.co";
export const SUPABASE_PUBLISHABLE_KEY =
  "sb_publishable_l3NHb528rY75gV7XM5HHTA_WCUEKW5M";

export const cloud = createClient(SUPABASE_URL, SUPABASE_PUBLISHABLE_KEY, {
  auth: {
    persistSession: true,
    autoRefreshToken: true,
    detectSessionInUrl: false,
    storageKey: "even-cloud-auth",
  },
});

export type CloudOrganization = {
  id: string;
  name: string;
  slug: string;
  kind: "personal" | "team";
  plan_code: "free" | "pro" | "team" | "enterprise";
  subscription_status: string;
  current_period_end?: string | null;
};

export type CloudMembership = {
  organization_id: string;
  role: "owner" | "admin" | "approver" | "auditor" | "member";
  status: string;
  organizations: CloudOrganization;
};

export type DeviceContext = {
  install_id: string;
  name: string;
  os: string;
  arch: string;
  app_version: string;
  public_key: string;
};

export type CloudControlState = {
  profile: { id: string; email: string; full_name?: string | null };
  organization: CloudOrganization;
  role: CloudMembership["role"];
  entitlements: Record<string, unknown>;
  policy?: {
    version: number;
    enterprise_mode: boolean;
    policy: Record<string, unknown>;
    signed_document?: Record<string, unknown> | null;
    signer_key_id?: string | null;
    published_at?: string | null;
  } | null;
  catalog: unknown[];
};

export type CloudSyncResult = {
  deviceId: string;
  policyVersion: number;
  grants: number;
  runs: number;
  audit: number;
  approvals: number;
  at: string;
};

export type DesktopAuthRequest = {
  requestId: string;
  userCode: string;
  verificationUrl: string;
  expiresAt: string;
};

export type DesktopAuthPoll =
  | { status: "pending" | "approved" }
  | { status: "complete"; tokenHash: string };

async function currentAccessToken(required = true): Promise<string | null> {
  const {
    data: { session },
    error,
  } = await cloud.auth.getSession();
  if (error || (required && !session?.access_token)) {
    throw new Error("Your Even session has expired. Sign in again and retry.");
  }
  return session?.access_token ?? null;
}

export async function cloudInvoke<T>(
  name: string,
  body: Record<string, unknown>,
): Promise<T> {
  return requestCloudFunction<T>({
    fetcher: fetch,
    supabaseUrl: SUPABASE_URL,
    publishableKey: SUPABASE_PUBLISHABLE_KEY,
    accessToken: await currentAccessToken(),
    name,
    body,
  });
}

async function cloudPublicInvoke<T>(
  name: string,
  body: Record<string, unknown>,
): Promise<T> {
  return requestCloudFunction<T>({
    fetcher: fetch,
    supabaseUrl: SUPABASE_URL,
    publishableKey: SUPABASE_PUBLISHABLE_KEY,
    accessToken: await currentAccessToken(false),
    name,
    body,
  });
}

export const deviceContext = () =>
  tauriInvoke<DeviceContext>("cloud_device_context");

export async function memberships(user: User): Promise<CloudMembership[]> {
  const { data, error } = await cloud
    .from("organization_members")
    .select(
      "organization_id,role,status,organizations!inner(id,name,slug,kind,plan_code,subscription_status,current_period_end)",
    )
    .eq("user_id", user.id)
    .eq("status", "active");
  if (error) throw error;
  return Promise.all(
    (data ?? []).map(async (row: any) => {
      const organization = Array.isArray(row.organizations)
        ? row.organizations[0]
        : row.organizations;
      const { data: effectivePlan, error: planError } = await cloud.rpc(
        "effective_plan_code",
        { target_org: row.organization_id },
      );
      if (planError) throw planError;
      return {
        ...row,
        organizations: withEffectivePlan(organization, effectivePlan),
      } as CloudMembership;
    }),
  );
}

export async function controlState(
  organizationId: string,
): Promise<CloudControlState> {
  const { data, error } = await cloud.rpc("get_my_control_plane", {
    target_org: organizationId,
  });
  if (error) throw error;
  return data as CloudControlState;
}

export async function checkout(
  organizationId: string,
  plan: "pro" | "team",
  seats = 5,
): Promise<string> {
  const data = await cloudInvoke<{ url: string }>("billing-checkout", {
    organizationId,
    plan,
    seats,
  });
  if (!data.url) throw new Error("Stripe Checkout is unavailable.");
  return data.url;
}

export async function billingPortal(organizationId: string): Promise<string> {
  const data = await cloudInvoke<{ url: string }>("billing-portal", {
    organizationId,
  });
  if (!data.url) throw new Error("Stripe billing is unavailable.");
  return data.url;
}

export async function updateTeamSeats(
  organizationId: string,
  seats: number,
): Promise<number> {
  const data = await cloudInvoke<{ seats: number }>("billing-update-seats", {
    organizationId,
    seats,
  });
  return data.seats;
}

export async function startDesktopAuthentication(
  verifier: string,
  context: DeviceContext,
): Promise<DesktopAuthRequest> {
  const data = await cloudPublicInvoke<{
    requestId: string;
    userCode: string;
    expiresAt: string;
  }>("desktop-auth", {
    action: "start",
    verifier,
    deviceName: context.name,
    deviceOs: context.os,
    appVersion: context.app_version,
  });
  return {
    ...data,
    verificationUrl: controlPlaneUrl({
      desktopAuth: data.requestId,
      code: data.userCode,
    }),
  };
}

export async function pollDesktopAuthentication(
  requestId: string,
  verifier: string,
): Promise<DesktopAuthPoll> {
  return cloudPublicInvoke<DesktopAuthPoll>("desktop-auth", {
    action: "poll",
    requestId,
    verifier,
  });
}

export async function controlPlaneHandoff(
  organizationId: string | undefined,
  section: CloudSection,
  plan?: "team",
): Promise<string> {
  const data = await cloudInvoke<{ url: string }>("desktop-auth", {
    action: "handoff",
    organizationId,
    section,
    plan,
  });
  if (!data.url) throw new Error("Even Control handoff is unavailable.");
  return data.url;
}

function safeUuidSource(value: string): Promise<string> {
  return crypto.subtle
    .digest("SHA-256", new TextEncoder().encode(value))
    .then((digest) => {
      const bytes = new Uint8Array(digest).slice(0, 16);
      bytes[6] = (bytes[6] & 0x0f) | 0x50;
      bytes[8] = (bytes[8] & 0x3f) | 0x80;
      const hex = [...bytes]
        .map((byte) => byte.toString(16).padStart(2, "0"))
        .join("");
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    });
}

async function syncRuns(
  organizationId: string,
  userId: string,
  deviceId: string,
): Promise<number> {
  const now = Date.now();
  const runs = await agentList();
  if (!runs.length) return 0;
  const rows = runs.map((run) => {
    const status = displayStatus(run, now);
    return {
      organization_id: organizationId,
      user_id: userId,
      device_id: deviceId,
      source_run_id: run.run_id,
      agent: run.agent_id,
      status:
        status === "live"
          ? "running"
          : status === "ended"
            ? "completed"
            : status,
      // Deliberately omit task text, paths, workspace names, and branches. Team visibility
      // receives operational state only unless a future explicit sharing control opts in.
      task_summary: null,
      workspace_label: null,
      branch: null,
      started_at: new Date(run.started_at).toISOString(),
      last_heartbeat_at: new Date(run.last_activity || now).toISOString(),
      finished_at:
        status === "ended"
          ? new Date(run.last_activity || now).toISOString()
          : null,
      metadata: { orchestrator: run.orchestrator },
    };
  });
  const { error } = await cloud.from("agent_runs").upsert(rows, {
    onConflict: "organization_id,device_id,source_run_id",
  });
  if (error) throw error;
  return rows.length;
}

async function syncAudit(
  organizationId: string,
  deviceId: string,
  installId: string,
): Promise<number> {
  const entries = await auditTail(250);
  if (!entries.length) return 0;
  const events = await Promise.all(
    entries.map(async (entry) => ({
      event_id: await safeUuidSource(`${installId}:${entry.entry_hash}`),
      device_id: deviceId,
      kind:
        typeof entry.kind === "object"
          ? String(entry.kind.kind ?? "agent_event")
          : "agent_event",
      decision: entry.decision ?? "info",
      summary: entry.reason_code
        ? `${entry.component}: ${entry.reason_code}`
        : entry.component,
      occurred_at: new Date(entry.ts_unix_ms).toISOString(),
      payload: {
        seq: entry.seq,
        entry_hash: entry.entry_hash,
        package_id: entry.package_id ?? null,
        policy_version: entry.policy_version ?? null,
      },
    })),
  );
  const { data, error } = await cloud.rpc("record_audit_batch", {
    target_org: organizationId,
    events,
  });
  if (error) throw error;
  return Number(data ?? 0);
}

async function syncApprovalRequests(
  organizationId: string,
  userId: string,
  deviceId: string,
): Promise<number> {
  const pending = await approvalsPending();
  if (!pending.length) return 0;
  const rows = pending.map((request) => ({
    organization_id: organizationId,
    requested_by: userId,
    device_id: deviceId,
    local_request_id: request.request_id,
    kind: request.scope.kind,
    scope: request.scope,
    tier: request.tier,
    status: "pending",
    reason: request.reason,
    requested_at: new Date(request.requested_at * 1000).toISOString(),
    expires_at: new Date(
      (request.requested_at + 24 * 60 * 60) * 1000,
    ).toISOString(),
  }));
  const { error } = await cloud
    .from("organization_approval_requests")
    .upsert(rows, {
      onConflict: "organization_id,device_id,local_request_id",
      ignoreDuplicates: true,
    });
  if (error) throw error;
  return rows.length;
}

export async function syncOrganization(
  session: Session,
  organizationId: string,
): Promise<CloudSyncResult> {
  const [context, state] = await Promise.all([
    deviceContext(),
    controlState(organizationId),
  ]);
  if (state.organization.id !== organizationId) {
    throw new Error("The control-plane response did not match this organization.");
  }
  const { data: enrolled, error: deviceError } = await cloud.rpc(
    "upsert_device",
    {
      target_org: organizationId,
      target_install_id: context.install_id,
      target_name: context.name,
      target_os: context.os,
      target_arch: context.arch,
      target_app_version: context.app_version,
      target_public_key: context.public_key,
      target_metadata: { sync_version: 1 },
    },
  );
  if (deviceError) throw deviceError;
  const device = enrolled as any;
  if (!device?.id) throw new Error("The control plane did not enroll this device.");

  const { data: approved, error: grantError } = await cloud
    .from("organization_approval_requests")
    .select("grant_document")
    .eq("organization_id", organizationId)
    .eq("status", "approved")
    .gt("expires_at", new Date().toISOString())
    .not("grant_document", "is", null);
  if (grantError) throw grantError;
  const grants = (approved ?? []).map((row) =>
    JSON.stringify(row.grant_document),
  );
  let appliedVersion = 0;
  if (state.policy?.signed_document) {
    const applied = await tauriInvoke<{ policy_version: number }>(
      "cloud_apply_control_state",
      {
        signedPolicyJson: JSON.stringify(state.policy.signed_document),
        grantJsons: grants,
      },
    );
    appliedVersion = applied.policy_version;
  }

  const [runs, audit, approvals] = await Promise.all([
    state.entitlements.team_runs
      ? syncRuns(organizationId, session.user.id, device.id)
      : Promise.resolve(0),
    state.entitlements.central_audit
      ? syncAudit(organizationId, device.id, context.install_id)
      : Promise.resolve(0),
    state.entitlements.approval_workflows
      ? syncApprovalRequests(organizationId, session.user.id, device.id)
      : Promise.resolve(0),
  ]);
  const { error: heartbeatError } = await cloud
    .from("devices")
    .update({
      policy_version: appliedVersion,
      catalog_version: state.policy?.version ?? 0,
      last_seen_at: new Date().toISOString(),
    })
    .eq("id", device.id);
  if (heartbeatError) throw heartbeatError;

  const result = {
    deviceId: device.id,
    policyVersion: appliedVersion,
    grants: grants.length,
    runs,
    audit,
    approvals,
    at: new Date().toISOString(),
  };
  localStorage.setItem(
    `even-cloud-sync:${organizationId}`,
    JSON.stringify(result),
  );
  return result;
}
