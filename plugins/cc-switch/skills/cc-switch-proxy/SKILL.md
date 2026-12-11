---
name: cc-switch-proxy
description: Operate CC-Switch local multi-app proxy routes, daemon workers, foreground serve/takeover, and automatic failover queues for Claude, Codex, and Gemini. Use when enabling proxy routes, fixing port conflicts, or configuring provider failover.
---

# CC-Switch proxy and failover

Proxy takeover targets are Claude, Codex, and Gemini only (`--app` defaults to `claude`). Other apps error on proxy enable. Confirm with `cc-switch proxy --help` and `cc-switch failover --help`.

## Inspect and configure routes

```bash
cc-switch proxy show
cc-switch --app claude proxy config --listen-port 15721
cc-switch --app codex proxy config --listen-port 15722
cc-switch --app gemini proxy config --listen-port <port>
cc-switch proxy config --listen-address <addr>
```

## Enable / disable (daemon-managed)

On macOS/Linux, enable/disable go through the Unix supervisor daemon. The daemon auto-starts when the first route is enabled and exits when none remain.

```bash
cc-switch proxy enable
cc-switch --app codex proxy enable
cc-switch --app gemini proxy disable
```

On Windows, `proxy enable` / `proxy disable` and the `daemon` subcommand are unavailable. Use foreground serve instead:

```bash
cc-switch proxy serve --takeover claude
cc-switch proxy serve --takeover claude --takeover codex
```

`proxy serve` is also the Unix debug path; it is refused while daemon-managed routes are already active.

## Daemon controls (Unix)

```bash
cc-switch daemon status
cc-switch daemon logs
cc-switch daemon start [--detach]
cc-switch daemon stop
```

## Failover queues

Failover is supported for Claude, Codex, and Gemini.

```bash
cc-switch failover show
cc-switch failover enable
cc-switch failover disable
cc-switch failover list
cc-switch failover available
cc-switch failover add <id>
cc-switch failover remove <id>
cc-switch failover move <id> up|down
cc-switch failover clear --yes
```

## Troubleshooting

- **Address already in use**: `cc-switch proxy show` for the configured port, then find the listener (`lsof` / `ps`) and stop stale `cc-switch daemon` or `proxy serve` processes before restarting.
- **Wrong provider behind the proxy**: confirm the app's current provider (`cc-switch --app <app> provider current`) and that the proxy route for that app is enabled.
- **Capability check**: the local proxy can adapt OpenAI Responses/Chat Completions and Anthropic Messages-compatible upstreams for supported apps; do not claim support for apps outside Claude/Codex/Gemini takeover.
