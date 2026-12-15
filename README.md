# Even

**The agent-native workspace.** A native terminal, a real browser agents can drive, one-click self-hosted services, and local AI models, all in one window.

Even is a desktop app where you and your AI agents work side by side. Agents get the same tools you use, not a chat box bolted onto an editor. They run commands in real terminal panes, navigate and fill in a real browser, launch services, and call 1000+ SaaS APIs as tools. All of it runs under a deny-by-default policy with a tamper-evident audit trail.

[![Claude Code, Codex, OpenCode and Grok working side by side in four Even terminal panes](docs/media/even-launch.webp)](https://even.dev/media/even-launch-720.mp4)

[Watch the one minute demo](https://even.dev/media/even-launch-720.mp4)

- Website: [even.dev](https://even.dev)
- Download: [even.dev/download](https://even.dev/download) (macOS, Windows, Linux)
- X: [@evenworkspace](https://x.com/evenworkspace)

## What ships in the box

- **A native terminal, shared with agents.** Claude Code, Codex, OpenCode, Grok, Gemini CLI, Antigravity, GitHub Copilot CLI, Kilo and Qwen Code run in real panes next to yours. Watch them work, take over, or launch more agents into isolated folders.
- **A real browser agents can drive.** A full tabbed browser (WKWebView/WebView2) with workspaces, downloads, ad blocking, and camera/mic support. Agents navigate, click, fill forms, and take screenshots through MCP tools.
- **An assistant.** One conversation on your desktop, phone and Telegram. It remembers what you tell it, runs routines on a schedule, starts other agents, and asks before it sends, pays or deletes.
- **The Vault.** Cards, two-step codes and personal details, encrypted on your computer. Even fills them into the page, so agents can use them without seeing them. Read [what is not protected](docs/assistant-vault.md#what-is-not-protected) first.
- **Even Connect.** 1000+ SaaS services exposed to every agent. Keys stay in an on-device vault, and calls go straight from your machine to each API. No cloud proxy, no per-action billing.
- **Even Stacks.** One-click self-hosted services on Docker: n8n, Postgres, Grafana, Ollama, Qdrant and more.
- **Local AI models.** Models built on llama.cpp for fully offline agent work, with recommendations based on your machine.
- **Computers.** Local virtual machines that agents can see and operate.
- **Governance by default.** Signed agent packages, deny-by-default capabilities, per-agent git worktree isolation, brokered secrets, and a hash-chained audit ledger.

## Status

Open beta (0.0.x). macOS and Windows builds ship from CI and update themselves. Linux builds are newer, so expect rough edges.

## Building from source

Prerequisites: Node 20+, Rust (stable), Xcode Command Line Tools on macOS, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS.

```bash
npm install
npm run tauri:dev        # runs "Even Dev" alongside an installed Even
```

Tests:

```bash
npm test                 # vitest (frontend logic)
npm run connect:test     # Even Connect manifests + runtime
npm run build            # typecheck + vite build
cd src-tauri && cargo test --lib
```

Builds from source are unsigned and do not auto-update. Signed, auto-updating releases come from [even.dev/download](https://even.dev/download).

## Repository layout

```
src/             React frontend (panes, browser UI, sidebar, agent chat)
src-tauri/       Rust backend (terminal, native browser, bridge, agents, vault, audit)
  src/even_agents/   signed packages, secrets broker, installer, audit ledger
  src/integrations/  GitHub, Docker, local LLMs, Computers, Even Connect host
even-connect/    connector manifests, shared runtime, tests, schema
even-browser/    the MCP server agents use to drive Even
even-memory/     the read-only memory MCP server
themes/          the theme corpus and build scripts
docs/            design and security docs
```

## What is open and what is hosted

The whole desktop app is in this repository. A few optional services run on Even's servers and are not part of this repo: the Agent Pager phone relay, cross-device sync, the even.dev agent marketplace and its signing, and team features (central audit, admin, SSO). The app works fully without them.

## Contributing

Start with [CONTRIBUTING.md](CONTRIBUTING.md). Security issues go through [SECURITY.md](SECURITY.md), not public issues.

## License

Even is licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE.md) (FSL-1.1-ALv2). You can use, modify, and redistribute it for anything except offering a product that competes with Even. Each release automatically becomes available under Apache 2.0 two years after it is published.

"Even" and the Even logo are trademarks. See [TRADEMARKS.md](TRADEMARKS.md). Third-party licenses: [licenses.md](licenses.md).
