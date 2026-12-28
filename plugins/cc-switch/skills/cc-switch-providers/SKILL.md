---
name: cc-switch-providers
description: Switch, add, export, and diagnose CC-Switch providers; manage ChatGPT/Codex OAuth accounts; launch Claude or Codex with a provider for one session via cc-switch start. Use when changing API endpoints/keys, OAuth accounts, quotas, model lists, or per-terminal provider launches.
---

# CC-Switch providers and accounts

Target an app with global `--app` (`claude` default; also `codex`, `gemini`, `opencode`, `hermes`, `openclaw`, `pi`). Confirm flags with `cc-switch provider --help` and `cc-switch auth --help`.

## List and switch

```bash
cc-switch provider list
cc-switch provider current
cc-switch provider switch <id>
cc-switch use <id>
cc-switch --app codex provider switch <id>
```

Additive apps (OpenCode, Hermes, OpenClaw, Pi) keep live membership rather than a single swapped current provider. Useful extras:

```bash
cc-switch provider import-live
cc-switch provider remove-from-config <id>   # additive live removal without deleting the saved provider
cc-switch provider set-default <id> [--model <model>]
```

## Add / edit / delete

```bash
cc-switch provider add                  # non-interactive; TUI is better for guided add
cc-switch provider edit <id>
cc-switch provider duplicate <id> [--edit]
cc-switch provider delete <id>
```

`provider add` accepts field-mode flags such as `--name`, `--base-url`, `--api-key`, `--model`, Claude role models (`--haiku-model`, `--sonnet-model`, `--opus-model`, …), `--api-format`, `--template`, `--account-id` (Codex OAuth template), or raw `--config` / `--config-file`. Prefer `--help` over inventing fields.

## Diagnostics

```bash
cc-switch provider speedtest <id>
cc-switch provider stream-check <id>
cc-switch provider fetch-models <id>
cc-switch provider fetch-models --base-url <url> [--api-key <key>] [--auth bearer|anthropic|google-api-key]
cc-switch provider quota <id> [--json] [--reset --confirm] [--credit-id <id>]
cc-switch provider usage-query --help
```

## Claude export and one-off start

```bash
cc-switch provider export <id>
cc-switch provider export <id> --output ~/.claude/settings-demo.json

cc-switch start claude <selector> [--dry-run] [-- <native claude args>]
cc-switch start codex <selector> [--dry-run] [--shared-sessions] [-- <native codex args>]
```

`<selector>` matches exact provider ID first, then exact Name. `start` does **not** change the global current provider. `--shared-sessions` is macOS/Linux only and shares Codex history across providers under the configured Codex home.

## Managed ChatGPT / Codex OAuth

```bash
cc-switch auth status [--json]
cc-switch auth list [--json]
cc-switch auth login [--account-id <id>] [--json]
cc-switch auth default <account-id>
cc-switch auth remove <account-id> [--yes]
cc-switch auth logout [--yes]
cc-switch auth reset-quota [--account-id <id>] [--credit-id <id>] [--confirm] [--json]
```

Older managed accounts may need reauthentication: `auth list`, then `auth login --account-id <id>`.

## Config that often accompanies providers

```bash
cc-switch --app claude config common show
cc-switch --app codex config common set --snippet 'model_reasoning_effort = "high"'
cc-switch --app codex config common clear
cc-switch env check --app claude
cc-switch env list --app claude
```

If a switch seems ignored, initialize the target CLI once, then check env conflicts (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, and similar) with `env check` / `env list`.
