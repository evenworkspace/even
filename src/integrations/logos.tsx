import { Icon, Icons } from "@/components/icons";
import { navColor } from "@/lib/themes/navColors";

// Real brand marks for integrations, keyed by integration id. GitHub and Even
// LLMs are monochrome (take the current text color); Docker keeps its brand blue.
// Unknown ids fall back to a generic glyph. Add a case here when adding an
// integration to the catalog.

type Logo = { viewBox: string; node: React.ReactNode; colored?: boolean };

const GITHUB =
  "M12 2A10 10 0 0 0 8.8 21.5c.5.1.7-.2.7-.5v-1.7c-2.8.6-3.4-1.3-3.4-1.3-.5-1.2-1.1-1.5-1.1-1.5-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.3 1.1 2.9.8.1-.7.3-1.1.6-1.4-2.2-.3-4.6-1.1-4.6-5a3.9 3.9 0 0 1 1-2.7 3.6 3.6 0 0 1 .1-2.6s.8-.3 2.7 1a9.3 9.3 0 0 1 5 0c1.9-1.3 2.7-1 2.7-1 .5 1.4.2 2.4.1 2.6a3.9 3.9 0 0 1 1 2.7c0 3.9-2.3 4.7-4.6 5 .4.3.7.9.7 1.8v2.6c0 .3.2.6.7.5A10 10 0 0 0 12 2Z";

const DOCKER =
  "M13.983 11.078h2.119a.186.186 0 00.186-.185V9.006a.186.186 0 00-.186-.186h-2.119a.185.185 0 00-.185.185v1.888c0 .102.083.185.185.185m-2.954-5.43h2.118a.186.186 0 00.186-.186V3.574a.186.186 0 00-.186-.185h-2.118a.185.185 0 00-.185.185v1.888c0 .102.082.185.185.185m0 2.716h2.118a.187.187 0 00.186-.186V6.29a.186.186 0 00-.186-.185h-2.118a.185.185 0 00-.185.185v1.887c0 .102.082.185.185.186m-2.93 0h2.12a.186.186 0 00.184-.186V6.29a.185.185 0 00-.185-.185H8.1a.185.185 0 00-.185.185v1.887c0 .102.083.185.185.186m-2.964 0h2.119a.186.186 0 00.185-.186V6.29a.185.185 0 00-.185-.185H5.136a.186.186 0 00-.186.185v1.887c0 .102.084.185.186.186m5.893 2.715h2.118a.186.186 0 00.186-.185V9.006a.186.186 0 00-.186-.186h-2.118a.185.185 0 00-.185.185v1.888c0 .102.082.185.185.185m-2.93 0h2.12a.185.185 0 00.184-.185V9.006a.185.185 0 00-.184-.186h-2.12a.185.185 0 00-.184.185v1.888c0 .102.083.185.185.185m-2.964 0h2.119a.185.185 0 00.185-.185V9.006a.185.185 0 00-.184-.186h-2.12a.186.186 0 00-.186.186v1.887c0 .102.084.185.186.185m-2.92 0h2.12a.185.185 0 00.184-.185V9.006a.185.185 0 00-.184-.186h-2.12a.185.185 0 00-.184.185v1.888c0 .102.082.185.185.185M23.763 9.89c-.065-.051-.672-.51-1.954-.51-.338.001-.676.03-1.01.087-.248-1.7-1.653-2.53-1.716-2.566l-.344-.199-.226.327c-.284.438-.49.922-.612 1.43-.23.97-.09 1.882.403 2.661-.595.332-1.55.413-1.744.42H.751a.751.751 0 00-.75.748 11.376 11.376 0 00.692 4.062c.545 1.428 1.355 2.48 2.41 3.124 1.18.723 3.1 1.137 5.275 1.137.983.003 1.963-.086 2.93-.266a12.248 12.248 0 003.823-1.389c.98-.567 1.86-1.288 2.61-2.136 1.252-1.418 1.998-2.997 2.553-4.4h.221c1.372 0 2.215-.549 2.68-1.009.309-.293.55-.65.707-1.046l.098-.288z";

const LOGOS: Record<string, Logo> = {
  github: { viewBox: "0 0 24 24", node: <path d={GITHUB} /> },
  docker: { viewBox: "0 0 24 24", colored: true, node: <path fill="#2496ED" d={DOCKER} /> },
  // Even LLMs: the Even mark (three skewed rounded bars) in the brand green,
  // with a bold "AI" subscript in the lower-right. Each Even mark's subscript has
  // its own colour (navColors.ts), fitted to the theme like the sidebar icons.
  llms: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8.8) skewX(-13) translate(0,-8.8)" fill={navColor("mark")}>
          <rect x="2" y="2.1" width="12" height="3.2" rx="1.6" />
          <rect x="2" y="7.2" width="12" height="3.2" rx="1.6" />
          <rect x="2" y="12.3" width="12" height="3.2" rx="1.6" />
        </g>
        <text
          x="18.7"
          y="22.4"
          textAnchor="middle"
          fontSize="8.4"
          fontWeight={800}
          letterSpacing="-0.4"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("llms")}
        >
          AI
        </text>
      </>
    ),
  },
  // Even Stacks: the Even mark (three skewed green bars, which already read as a
  // stack) with a bold "Stacks" subscript. Owns the
  // one-click self-hosted services + stacks experience.
  stacks: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8) skewX(-13) translate(0,-8)" fill={navColor("mark")}>
          <rect x="2" y="1.6" width="12" height="3" rx="1.5" />
          <rect x="2" y="6.4" width="12" height="3" rx="1.5" />
          <rect x="2" y="11.2" width="12" height="3" rx="1.5" />
        </g>
        <text
          x="12"
          y="22.2"
          textAnchor="middle"
          fontSize="5.2"
          fontWeight={800}
          letterSpacing="-0.3"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("stacks")}
        >
          Stacks
        </text>
      </>
    ),
  },
  // Even Computer: the Even mark with a bold "Computer" subscript, the matching member of the Stacks / LLMs / Connect family.
  computers: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8) skewX(-13) translate(0,-8)" fill={navColor("mark")}>
          <rect x="2" y="1.6" width="12" height="3" rx="1.5" />
          <rect x="2" y="6.4" width="12" height="3" rx="1.5" />
          <rect x="2" y="11.2" width="12" height="3" rx="1.5" />
        </g>
        <text
          x="12"
          y="22.2"
          textAnchor="middle"
          fontSize="4.1"
          fontWeight={800}
          letterSpacing="-0.3"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("computers")}
        >
          Computer
        </text>
      </>
    ),
  },
  // Even Connect: the same Even mark (three skewed green bars) with a bold
  // "Connect" subscript — the matching member of the
  // Stacks / LLMs / Agents family for the one-key SaaS connector experience.
  connect: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8) skewX(-13) translate(0,-8)" fill={navColor("mark")}>
          <rect x="2" y="1.6" width="12" height="3" rx="1.5" />
          <rect x="2" y="6.4" width="12" height="3" rx="1.5" />
          <rect x="2" y="11.2" width="12" height="3" rx="1.5" />
        </g>
        <text
          x="12"
          y="22.2"
          textAnchor="middle"
          fontSize="4.6"
          fontWeight={800}
          letterSpacing="-0.3"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("connect")}
        >
          Connect
        </text>
      </>
    ),
  },
  // Even Bot: the user's executive assistant. The Even mark with a bold "Bot"
  // subscript, the matching member of the family.
  bot: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8) skewX(-13) translate(0,-8)" fill={navColor("mark")}>
          <rect x="2" y="1.6" width="12" height="3" rx="1.5" />
          <rect x="2" y="6.4" width="12" height="3" rx="1.5" />
          <rect x="2" y="11.2" width="12" height="3" rx="1.5" />
        </g>
        <text
          x="12"
          y="22.4"
          textAnchor="middle"
          fontSize="6.6"
          fontWeight={800}
          letterSpacing="-0.3"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("bot")}
        >
          Bot
        </text>
      </>
    ),
  },
  // Even Agents: the same Even mark (three skewed green bars) with a bold
  // "Agents" subscript — the matching member of the
  // Stacks / LLMs family for the curated agent-package experience.
  agents: {
    viewBox: "0 0 24 24",
    colored: true,
    node: (
      <>
        <g transform="translate(0,8) skewX(-13) translate(0,-8)" fill={navColor("mark")}>
          <rect x="2" y="1.6" width="12" height="3" rx="1.5" />
          <rect x="2" y="6.4" width="12" height="3" rx="1.5" />
          <rect x="2" y="11.2" width="12" height="3" rx="1.5" />
        </g>
        <text
          x="12"
          y="22.2"
          textAnchor="middle"
          fontSize="5.2"
          fontWeight={800}
          letterSpacing="-0.3"
          fontFamily="ui-sans-serif, system-ui, -apple-system, sans-serif"
          fill={navColor("agents")}
        >
          Agents
        </text>
      </>
    ),
  },
};

export function IntegrationLogo({
  id,
  size = 16,
  className,
}: {
  id: string;
  size?: number;
  className?: string;
}) {
  const l = LOGOS[id];
  if (!l) return <Icon icon={Icons.globe} size={size} className={className} />;
  return (
    <svg
      viewBox={l.viewBox}
      width={size}
      height={size}
      className={className}
      fill={l.colored ? undefined : "currentColor"}
      aria-hidden="true"
    >
      {l.node}
    </svg>
  );
}
