# Documentation

Gentle Shell GPUI is a desktop app in Rust ([GPUI](https://www.gpui.rs) + gpui-kit) that gives [Gentle Shell](https://github.com/Gentleman-Programming/gentle-shell)'s agents a native interface: each agent tab launches `gentle-shell --mode rpc`, or [your own Claude Code or Antigravity](features.md#claude-and-gemini-by-subscription--two-providers-more), and talks to it over JSONL. This folder explains how it is built, how it integrates and how to work on it.

## What to read for what you're doing

| You're going to… | Read |
| --- | --- |
| Understand how the code is organized and where something new goes | [`architecture.md`](architecture.md) |
| Build or change a screen, a component or an animation | [`design-system.md`](design-system.md) |
| Change a pane, toolbar, sidebar, tabs, breakpoints or responsive layout | [`design-system.md#responsive-layout`](design-system.md#responsive-layout) |
| Talk to Gentle Shell, read or write its configuration, or add an outside service | [`integrations.md`](integrations.md) |
| Run agents on another machine (a headless `gentle-shell-server`, Tailscale, a pairing link), or pair devices with this machine's server | [`remote.md`](remote.md) |
| Build, test without touching your real app, open a PR or publish a release | [`development.md`](development.md) |
| Review a pull request, add a dependency, or change CI | [`security.md`](security.md) |
| Know why something was decided | [`adr/`](adr/) |
| Install the app | [`install.md`](install.md) |
| See what the app sends over the network, or how releases get signed | [`privacy.md`](privacy.md), [`code-signing-policy.md`](code-signing-policy.md) |
| Lead every agent from one screen, on this computer, your other machines and the phone | [`features.md#command-center`](features.md#command-center) |
| Know everything the app does, screen by screen | [`features.md`](features.md) |

## Quick map

```text
crates/
├── app/       # the gentle-shell-gpui binary: GPUI, screens, effects (files, processes, network)
│   └── src/
│       ├── main.rs, app/, cli.rs   # startup and composition root
│       ├── features/<name>/        # one folder per feature (session, workspace, welcome, …)
│       ├── platform/               # single instance, per-OS icons
│       └── shared/                 # ui.rs (design system), themes, banner, assets, …
├── core/      # gentle-core: pure logic, no GPUI or IO; rule and parser tests live here
├── pi-rpc/    # Gentle Shell launcher, homes, JSONL client, provider sign-in, remote relay and connections
└── server/    # gentle-shell-server: headless agent sessions reached over SSH, Tailscale or paired devices (docs: remote.md)
```

## Current decisions

| ADR | In one line |
| --- | --- |
| [0001](adr/0001-modular-monolith.md) | One binary organized by feature, with explicit boundaries. |
| [0002](adr/0002-incremental-pure-core.md) | Pure logic lives in `gentle-core` and grows one complete behavior at a time. |
| [0003](adr/0003-behavior-preserving-refactors.md) | Refactors don't change behavior; fixes go in separate commits. |
| [0004](adr/0004-native-mermaid-rendering.md) | Mermaid diagrams are drawn with merman's CLI, downloaded only when someone asks for it. |

For an AI agent or someone new, the short entry point is [`../AGENTS.md`](../AGENTS.md).
