// The real logo of each coding agent, shown beside its name.
// Art: @lobehub/icons-static-svg 1.107.0 (MIT). The marks belong to their owners.
import { useId, useMemo } from "react";
import { Icon, Icons } from "@/components/icons";
import { agentSpec } from "@/lib/codingAgents";
import { cn } from "@/lib/utils";

const files = import.meta.glob<string>("../assets/agent-logos/*.svg", {
  query: "?raw",
  import: "default",
  eager: true,
});

/** The logo's SVG for an agent id or alias, if we have one. */
export function agentLogoSvg(id: string): string | undefined {
  return files[`../assets/agent-logos/${agentSpec(id)?.id ?? id}.svg`];
}

/** Gradient ids made unique per use: a repeated id paints from the first copy on the page, even a hidden one. */
export function withOwnIds(svg: string, own: string): string {
  return svg.replace(/(\bid="|url\(#)/g, `$1${own}`);
}

/** Decorative: the agent's name is always next to it. */
export function AgentLogo({ id, size = 16, className }: { id: string; size?: number; className?: string }) {
  const own = useId().replace(/[^a-zA-Z0-9]/g, "");
  const svg = agentLogoSvg(id);
  const html = useMemo(
    () => (svg ? { __html: withOwnIds(svg.replace(/<title>.*?<\/title>/, ""), own) } : null),
    [svg, own],
  );
  if (!html) return <Icon icon={Icons.codingAgents} size={size} className={cn("shrink-0", className)} />;
  return (
    <span
      aria-hidden="true"
      className={cn("inline-flex shrink-0 items-center justify-center leading-none", className)}
      style={{ width: size, height: size, fontSize: size }}
      dangerouslySetInnerHTML={html}
    />
  );
}
