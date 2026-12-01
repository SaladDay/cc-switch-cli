# CC-Switch agent plugin

Skills that teach coding agents when and how to drive the `cc-switch` CLI/TUI for provider switching, MCP/prompts/skills, local proxy routes, sync, and environment checks across Claude Code, Codex, Gemini, OpenCode, Hermes, OpenClaw, and Pi.

Primary marketplace entry: [`.agents/plugins/marketplace.json`](../../.agents/plugins/marketplace.json). Claude Code and Codex manifests are included for those agents. This plugin does not ship an MCP server.

## Install

```sh
# Agents marketplace (reads .agents/plugins/marketplace.json)
# add SaladDay/cc-switch-cli, then install cc-switch@cc-switch

claude plugin marketplace add SaladDay/cc-switch-cli
claude plugin install cc-switch@cc-switch

codex plugin marketplace add SaladDay/cc-switch-cli
codex plugin add cc-switch@cc-switch
```

Manual: copy the folders under [`skills/`](./skills/) into your agent's skills directory.
