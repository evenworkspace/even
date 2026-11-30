import type { FC } from "react";
import { GithubCiSurface } from "@/integrations/github/CiSurface";

// Native-surface registry: integrations contribute UI at named mount points.
// A mount point (e.g. the Git panel) asks for the surfaces of the ENABLED
// integrations and renders them. This is the extension point for Tier-2
// integrations — add a row here + a component, no host-component changes.

export type MountPoint = "git-panel" | "sidebar-section" | "topbar-badge";

export type IntegrationSurface = {
  id: string; // e.g. "github.ci"
  integration: string; // the integration that must be enabled to show it
  mount: MountPoint;
  Component: FC<{ repoCwd?: string }>;
};

export const SURFACES: IntegrationSurface[] = [
  { id: "github.ci", integration: "github", mount: "git-panel", Component: GithubCiSurface },
];

export const surfacesFor = (mount: MountPoint, enabled: Set<string>) =>
  SURFACES.filter((s) => s.mount === mount && enabled.has(s.integration));
