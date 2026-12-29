# Changelog

All notable changes to CC Switch CLI will be documented in this file.

**Note:** This is a CLI fork of the original [CC-Switch](https://github.com/farion1231/cc-switch) project, maintained by [saladday](https://github.com/saladday).

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [5.13.1] - 2026-12-28

### Added

- **WebDAV / S3 / Encryption**: Support CC Switch desktop v4.0.47 cloud data encryption. Restore encrypted WebDAV and S3 snapshots uploaded by the desktop app, fixing `artifact db.sql size mismatch (expected: 163570, got: 163629)`, and upload snapshots the desktop app can read with the same key. Snapshots use the desktop format (AES-256-GCM, PBKDF2-HMAC-SHA256 key derivation) and manifest key check. Set the key with `config webdav set --encryption-key <KEY>` or `config s3 set --encryption-key <KEY>`, clear it with `--clear-encryption-key`, or use the masked TUI field. The key is never displayed. Uploads and restores with a mismatched key are refused before remote data changes. Replacing encrypted remote data with plaintext requires `upload --allow-plaintext-overwrite`, or confirming the S3 TUI prompt.

### Fixed

- Turning on **proxy takeover or automatic failover** preserves saved provider credentials. Codex failover uses the credentials of the selected provider. [#646](https://github.com/SaladDay/cc-switch-cli/pull/646)
- Saving CLI preferences preserves **shared desktop settings**, including nested sync options. The CLI leaves malformed settings files untouched. [#647](https://github.com/SaladDay/cc-switch-cli/pull/647)
- **WebDAV and S3 uploads** stop before writing plaintext if local or remote encryption is enabled. They also stop if the CLI cannot validate the remote manifest. [#648](https://github.com/SaladDay/cc-switch-cli/pull/648)
- **MCP operations** now use the selected configuration paths for Claude Code, Gemini CLI and OpenCode. New Claude profiles no longer inherit a copy of your personal settings. OpenCode also removes providers from the selected file. [#648](https://github.com/SaladDay/cc-switch-cli/pull/648)

## [5.13.0] - 2026-12-10

### Added

- **Antigravity (`agy`) Full CLI & TUI Support**: Add first-class Antigravity management (`--app agy` / `--app antigravity`), including provider CRUD, live config projection, TUI/CLI UI parity, configurable Antigravity config directory overrides, and isolated temporary launches (`cc-switch start agy`). Includes [#623](https://github.com/SaladDay/cc-switch-cli/pull/623) and [#626](https://github.com/SaladDay/cc-switch-cli/pull/626), addressing [#596](https://github.com/SaladDay/cc-switch-cli/issues/596) and [#278](https://github.com/SaladDay/cc-switch-cli/issues/278).
- **Antigravity MCP, Skills, Prompts & Deeplinks**: Support Antigravity (`enabled_agy`) across MCP servers, Skills, Prompts, backup/migration, and `ccswitch://` deeplink imports. Includes [#624](https://github.com/SaladDay/cc-switch-cli/pull/624).
- **Antigravity Proxy, Effort Rewrite, Failover & Takeover**: Add Antigravity proxy routes, `@effort-*` / `-max` model effort rewriting, auto-failover, hot-switching, and live proxy takeover/restore. Includes [#625](https://github.com/SaladDay/cc-switch-cli/pull/625).
- **Antigravity Sessions & Usage Tracking**: Add Antigravity conversation session discovery, transcript parsing, and session usage importing with cross-source deduplication. Includes [#626](https://github.com/SaladDay/cc-switch-cli/pull/626).
- **Project-Local E2E Verification Skill**: Add `.agents/skills/verify-cc-switch/` with automated release-binary E2E verification suites and `repo_invariants` contract checks. Includes [#629](https://github.com/SaladDay/cc-switch-cli/pull/629).

### Fixed

- **Antigravity Audit Hardening**: Fix proxy hot-switch, header authentication, failover persistence, non-GET forwarding, failed-log request IDs, cross-source fresh-input usage deduplication, cost backfill, transcript step-order deduplication and WAL fingerprinting, MCP SSE pre-mutation validation, deeplink merging, non-interactive/interactive provider editing, `CommonSnippet` rejection, `AgyConfigDir` parity, and Linux build warning cleanliness. Includes [#628](https://github.com/SaladDay/cc-switch-cli/pull/628).

### Changed

- **Sponsors**: Update README sponsor listings (add Swiftproxy and NekoCode, remove 88API and APIMart). Includes [#622](https://github.com/SaladDay/cc-switch-cli/pull/622).

## [5.12.1] - 2026-12-08

### Changed

- **Instant CLI & TUI Startup**: Lazy-initialize the HTTP client, build `AppState` in a single pass with deferred background startup checks, and speed up interactive TUI and CLI cold boot. Includes [#614](https://github.com/SaladDay/cc-switch-cli/pull/614).
- **Session Cold & Warm Loading**: Add bounded head/tail readers, cold cache bypass, and in-memory manifest publication to accelerate `sessions` queries and TUI session loading. Includes [#615](https://github.com/SaladDay/cc-switch-cli/pull/615).
- **Usage & Statistics Engine**: Add O(1) prefix deduplication probes, gate full startup backfill, and consolidate TUI usage queries. Includes [#616](https://github.com/SaladDay/cc-switch-cli/pull/616).
- **Non-blocking TUI & Service I/O**: Keep UI data reloads responsive off the render path, add zero-Tokio `SnapshotOnly` proxy snapshot reads, consolidate OpenClaw/Skills/Proxy I/O with single-read config loading and bounded daily memory previews, and bound concurrent version checks. Includes [#617](https://github.com/SaladDay/cc-switch-cli/pull/617).
- **Single-Transaction DB Persistence & CLI State Reuse**: Consolidate multi-app DB persistence into a single diff-skipping transaction, batch `provider_endpoints` and live MCP sync with canonical no-op write skipping, reuse `startup_state` across CLI subcommands, skip eager DB initialization for read-only/offline commands, and replace `is_app_takeover_active_blocking` with a zero-Tokio synchronous path. Includes [#618](https://github.com/SaladDay/cc-switch-cli/pull/618).
- **Session Usage Importers**: Preload `session_log_sync` states once per sync cycle across Codex/Gemini/Pi, use streaming narrow deserializers for Codex and Gemini chat logs (eliminating O(N*M) `substr()` archive scans), and reuse single file handles, `PricingCache`, and `prepare_cached` statements in the Pi importer. Includes [#619](https://github.com/SaladDay/cc-switch-cli/pull/619).

## [5.12.0] - 2026-12-08

### Added

- **Windows / Installer**: Add Windows PowerShell installer (`install.ps1`). Includes [#579](https://github.com/SaladDay/cc-switch-cli/pull/579).
- **Windows / Start**: Support `cc-switch start` on Windows. Includes [#580](https://github.com/SaladDay/cc-switch-cli/pull/580).
- **Sponsors**: Add Proxy-Seller as the fourth README sponsor across English, Chinese and Japanese documentation.

### Changed

- **Upstream Backend & Database Compatibility (Schema v27–v31)**: Align backend logic, security hardening and database migrations through schema v31 with CC Switch desktop v4.0.34 through v4.0.50, preserving upstream MCP/Skills flags (`enabled_qoder`, CodeBuddy, ZCode) and Antigravity `proxy_config` rows across migrations and WebDAV/S3 round-trips. Align skill repo host handling for non-GitHub rows and keep existing custom prices intact. Includes [#578](https://github.com/SaladDay/cc-switch-cli/pull/578), [#581](https://github.com/SaladDay/cc-switch-cli/pull/581), [#594](https://github.com/SaladDay/cc-switch-cli/pull/594) and [#602](https://github.com/SaladDay/cc-switch-cli/pull/602), addressing [#576](https://github.com/SaladDay/cc-switch-cli/issues/576).
- **Performance**: Eliminate `O(N^2)` SSE buffer drains (`iter_sse_blocks` / amortized compaction), add coherent in-memory `model_pricing` snapshot caching with SQLite hook/version invalidation, and switch i18n language lookup to lock-free `AtomicU8`. Includes [#603](https://github.com/SaladDay/cc-switch-cli/pull/603).
- **Presets / Sponsors**: Migrate 88API website, signup (`aff=TeNl`) and API base URLs to `88api.net` / `api.88api.net`, and bump relay/aggregator default GPT model to `gpt-6.2-sol` (retaining historical `gpt-6.1-sol` pricing seeds). Includes [#609](https://github.com/SaladDay/cc-switch-cli/pull/609).
- **Codebase & Verification**: Collapse i18n/schema boilerplate and eliminate all `--all-targets` warnings ([#605](https://github.com/SaladDay/cc-switch-cli/pull/605)), add 22 deterministic shrinking property tests ([#606](https://github.com/SaladDay/cc-switch-cli/pull/606)), add 10 Z3 SMT-LIB2 formal invariant specifications with Rust counterexample reproductions ([#607](https://github.com/SaladDay/cc-switch-cli/pull/607)), and prune agent instructions via blinded ablation with CI invariant checks ([#601](https://github.com/SaladDay/cc-switch-cli/pull/601)).

### Fixed

- **WebDAV / S3 / Skills Sync**: Retry idempotent WebDAV `PUT` once after an incomplete HTTP response, scale transfer timeouts dynamically with 120s idle stall detection, surface underlying transport error causes, tolerate `MKCOL 400`, preserve safe Unix executable permissions in `skills.zip`, skip unresolvable symlinks during archive/backup, and keep pre-import recovery snapshots when rollback fails. Includes [#608](https://github.com/SaladDay/cc-switch-cli/pull/608).
- **Proxy & Protocol Translation**: Preserve `max` reasoning effort for supported GPT models ([#586](https://github.com/SaladDay/cc-switch-cli/pull/586)), extract GitHub Copilot `reasoning_text` in Chat-to-Responses conversion ([#608](https://github.com/SaladDay/cc-switch-cli/pull/608)), harden `usage_script`/SQL import/upstream/browser guards, and align streaming/SSE framing, Gemini schema translation and model-pricing cleanup idempotency ([#602](https://github.com/SaladDay/cc-switch-cli/pull/602), [#606](https://github.com/SaladDay/cc-switch-cli/pull/606)).
- **Codex / Start / Quota**: Advertise Codex OAuth client version `0.169.0` for GPT-6.2 ([#573](https://github.com/SaladDay/cc-switch-cli/pull/573)), neutralize missing global Claude keys during temporary `start` launches ([#584](https://github.com/SaladDay/cc-switch-cli/pull/584)), recognize the OpenCode Go inference URL ([#569](https://github.com/SaladDay/cc-switch-cli/pull/569)), normalize bare/empty entries in provider model fetching ([#608](https://github.com/SaladDay/cc-switch-cli/pull/608)), and isolate unit/integration tests from the real home directory ([#582](https://github.com/SaladDay/cc-switch-cli/pull/582), [#593](https://github.com/SaladDay/cc-switch-cli/pull/593)).

### Upgrade notes

- Upgrade all CLI devices and containers before sharing a schema-31 database. CLI v5.11.4 and earlier cannot open it. Databases newer than schema 31 remain rejected.
- Schema compatibility preserves upstream columns for desktop-only apps (Antigravity, CodeBuddy, ZCode, Qoder) without adding CLI management for those apps.
- Run `cc-switch update`, or use `brew upgrade cc-switch-cli` for Homebrew installations once the formula is updated.

## [5.11.4] - 2026-11-17

### Added

- **Codex / Official Accounts**: Select a managed ChatGPT account in the OpenAI Official provider form, or keep the native Codex login. Account activation preserves the previous native login and follows upstream credential ownership and refresh behavior. Includes [#550](https://github.com/SaladDay/cc-switch-cli/pull/550), fixing [#547](https://github.com/SaladDay/cc-switch-cli/issues/547).
- **Sponsors**: Add IPWO to the sixth README sponsor position across the English, Chinese and Japanese documentation.

### Changed

- **Claude / Configuration Editing**: Edit the complete Claude configuration, saving provider fields to the provider record and global settings to the live configuration, with conflict handling for external changes. Legacy Claude common snippets remain readable but are no longer merged at runtime or newly written. Includes [#536](https://github.com/SaladDay/cc-switch-cli/pull/536), addressing [#530](https://github.com/SaladDay/cc-switch-cli/issues/530).
- **Presets / Pricing**: Refresh bundled model templates, model capabilities and pricing seeds against upstream. Existing custom prices are preserved; historical built-in prices are repaired only when they still match known defaults. Includes [#548](https://github.com/SaladDay/cc-switch-cli/pull/548).

### Fixed

- **Database / Compatibility**: Support upstream database schemas 23 through 26 for local startup and WebDAV/S3 restore, including snapshots from CC Switch desktop v4.0.33. Preserve upstream MCP/Skills enablement flags and session parser state through migrations, edits and sync round-trips. Includes [#549](https://github.com/SaladDay/cc-switch-cli/pull/549), fixing [#553](https://github.com/SaladDay/cc-switch-cli/issues/553) and addressing [#564](https://github.com/SaladDay/cc-switch-cli/issues/564).
- **WebDAV / Skills**: Preserve each file symlink's own name in skills archives, avoiding duplicate ZIP entries such as `CLAUDE.md -> AGENTS.md`. Directory cycle detection and outside-root restrictions remain intact. Includes [#559](https://github.com/SaladDay/cc-switch-cli/pull/559).
- **TUI / Terminal Hangup**: Exit the Unix TUI when its terminal disconnects, preventing an input polling loop from consuming a CPU core. Normal connected-terminal exits still restore terminal state. Includes [#558](https://github.com/SaladDay/cc-switch-cli/pull/558), fixing [#555](https://github.com/SaladDay/cc-switch-cli/issues/555).
- **Windows / Sessions**: Release child lock handles before publishing or retiring session snapshot directories, fixing `Access is denied (os error 5)` while preserving reader protection. Includes [#552](https://github.com/SaladDay/cc-switch-cli/pull/552), fixing [#542](https://github.com/SaladDay/cc-switch-cli/issues/542).
- **Claude / Proxy Authentication**: Use `ANTHROPIC_AUTH_TOKEN` for ordinary proxy-route placeholders and clear stale `ANTHROPIC_API_KEY` values, avoiding custom-key confirmation and conflicting credential warnings. Includes [#556](https://github.com/SaladDay/cc-switch-cli/pull/556), fixing [#554](https://github.com/SaladDay/cc-switch-cli/issues/554).
- **Proxy / Responses**: Emit `response.incomplete` for incomplete converted Codex responses and retain their usage and Chat history, so truncated turns are not reported as successful completions. Includes [#551](https://github.com/SaladDay/cc-switch-cli/pull/551), fixing [#546](https://github.com/SaladDay/cc-switch-cli/issues/546).
- **Proxy / Prompt Caching**: Keep mid-conversation system messages in their original positions during Anthropic-to-Chat conversion, preserving stable prompt prefixes across turns. Includes [#527](https://github.com/SaladDay/cc-switch-cli/pull/527).
- **Codex / Configuration**: Preserve explicit authentication settings and existing bearer credentials when editing provider forms. Omit the unsupported MCP `type` field from generated Codex TOML. Includes [#535](https://github.com/SaladDay/cc-switch-cli/pull/535) and [#512](https://github.com/SaladDay/cc-switch-cli/pull/512), addressing [#532](https://github.com/SaladDay/cc-switch-cli/issues/532) and [#496](https://github.com/SaladDay/cc-switch-cli/issues/496).
- **Codex OAuth / Quotas**: Use the bound account's native quota query for managed OAuth providers and hide the conflicting generic usage-template control in the Claude provider form. Existing automatic and manual refresh behavior is preserved. Includes [#534](https://github.com/SaladDay/cc-switch-cli/pull/534), fixing [#533](https://github.com/SaladDay/cc-switch-cli/issues/533).

### Upgrade notes

- Upgrade all CLI devices and containers before sharing a schema-26 database. CLI v5.11.3 and earlier cannot open it. Existing pre-migration backups remain in place; databases newer than schema 26, including upstream development schema 27, are still rejected.
- Database compatibility does not add CLI management for Oh My Pi, DeepSeek Harness, GitHub Copilot CLI or WorkBuddy.
- Managed ChatGPT accounts are not supported by isolated launches (`start`, TUI temporary launch or `--shared-sessions`). Switch to the bound official provider first, then run `codex`.
- Claude global settings should be edited through the complete configuration editor. Codex and Gemini common-snippet behavior is unchanged. Incomplete Codex responses can now surface a truncation or refusal error instead of silently completing.
- Run `cc-switch update`, or use `brew upgrade cc-switch-cli` for Homebrew installations once the formula is updated.

### Thanks

Thank you to everyone who opened an issue or pull request, shared diagnostics, reviewed code, or joined a discussion. The list below covers issues and pull requests active since v5.11.3, including earlier participants in those discussions and commit co-authors. Contributions that remain open or were not merged are included in these thanks, not in the release's feature list.

| Contributor | Issues and pull requests |
| --- | --- |
| [@3aKHP](https://github.com/3aKHP) | [#496](https://github.com/SaladDay/cc-switch-cli/issues/496) |
| [@Alemax067](https://github.com/Alemax067) | [#547](https://github.com/SaladDay/cc-switch-cli/issues/547) |
| [@AloneAtWar](https://github.com/AloneAtWar) | [#135](https://github.com/SaladDay/cc-switch-cli/pull/135) |
| [@AtaraxiaEpiphany](https://github.com/AtaraxiaEpiphany) | [#522](https://github.com/SaladDay/cc-switch-cli/pull/522) |
| [@badcodebuilder](https://github.com/badcodebuilder) | [#554](https://github.com/SaladDay/cc-switch-cli/issues/554) |
| [@bytemain](https://github.com/bytemain) | [#467](https://github.com/SaladDay/cc-switch-cli/pull/467) |
| [@claude](https://github.com/claude) | [#551](https://github.com/SaladDay/cc-switch-cli/pull/551) |
| [@CodeCatMeow](https://github.com/CodeCatMeow) | [#403](https://github.com/SaladDay/cc-switch-cli/issues/403) |
| [@cxwx](https://github.com/cxwx) | [#526](https://github.com/SaladDay/cc-switch-cli/issues/526) |
| [@Cyclonekid](https://github.com/Cyclonekid) | [#530](https://github.com/SaladDay/cc-switch-cli/issues/530) |
| [@feicai922](https://github.com/feicai922) | [#516](https://github.com/SaladDay/cc-switch-cli/issues/516) |
| [@fengyunzaidushi](https://github.com/fengyunzaidushi) | [#8](https://github.com/SaladDay/cc-switch-cli/issues/8), [#532](https://github.com/SaladDay/cc-switch-cli/issues/532) |
| [@GalaxyKW](https://github.com/GalaxyKW) | [#514](https://github.com/SaladDay/cc-switch-cli/pull/514) |
| [@GOTOgxy](https://github.com/GOTOgxy) | [#564](https://github.com/SaladDay/cc-switch-cli/issues/564) |
| [@hao-lin-lwh](https://github.com/hao-lin-lwh) | [#525](https://github.com/SaladDay/cc-switch-cli/issues/525) |
| [@HappyLiang12](https://github.com/HappyLiang12) | [#539](https://github.com/SaladDay/cc-switch-cli/issues/539) |
| [@heydryft](https://github.com/heydryft) | [#545](https://github.com/SaladDay/cc-switch-cli/pull/545) |
| [@Holmestime](https://github.com/Holmestime) | [#8](https://github.com/SaladDay/cc-switch-cli/issues/8) |
| [@jiwei-dot](https://github.com/jiwei-dot) | [#546](https://github.com/SaladDay/cc-switch-cli/issues/546) |
| [@kelvkhiu](https://github.com/kelvkhiu) | [#403](https://github.com/SaladDay/cc-switch-cli/issues/403), [#526](https://github.com/SaladDay/cc-switch-cli/issues/526), [#553](https://github.com/SaladDay/cc-switch-cli/issues/553) |
| [@kimjinzhan](https://github.com/kimjinzhan) | [#562](https://github.com/SaladDay/cc-switch-cli/issues/562) |
| [@laughmaker2024](https://github.com/laughmaker2024) | [#555](https://github.com/SaladDay/cc-switch-cli/issues/555) |
| [@lztxwd6666](https://github.com/lztxwd6666) | [#563](https://github.com/SaladDay/cc-switch-cli/pull/563) |
| [@RGB-loop](https://github.com/RGB-loop) | [#496](https://github.com/SaladDay/cc-switch-cli/issues/496), [#512](https://github.com/SaladDay/cc-switch-cli/pull/512), [#521](https://github.com/SaladDay/cc-switch-cli/pull/521), [#551](https://github.com/SaladDay/cc-switch-cli/pull/551) |
| [@SaladDay](https://github.com/SaladDay) | [#8](https://github.com/SaladDay/cc-switch-cli/issues/8), [#467](https://github.com/SaladDay/cc-switch-cli/pull/467), [#496](https://github.com/SaladDay/cc-switch-cli/issues/496), [#512](https://github.com/SaladDay/cc-switch-cli/pull/512), [#516](https://github.com/SaladDay/cc-switch-cli/issues/516), [#526](https://github.com/SaladDay/cc-switch-cli/issues/526), [#527](https://github.com/SaladDay/cc-switch-cli/pull/527), [#530](https://github.com/SaladDay/cc-switch-cli/issues/530), [#531](https://github.com/SaladDay/cc-switch-cli/pull/531), [#532](https://github.com/SaladDay/cc-switch-cli/issues/532), [#534](https://github.com/SaladDay/cc-switch-cli/pull/534), [#535](https://github.com/SaladDay/cc-switch-cli/pull/535), [#536](https://github.com/SaladDay/cc-switch-cli/pull/536), [#537](https://github.com/SaladDay/cc-switch-cli/issues/537), [#539](https://github.com/SaladDay/cc-switch-cli/issues/539), [#540](https://github.com/SaladDay/cc-switch-cli/issues/540), [#541](https://github.com/SaladDay/cc-switch-cli/issues/541), [#542](https://github.com/SaladDay/cc-switch-cli/issues/542), [#545](https://github.com/SaladDay/cc-switch-cli/pull/545), [#546](https://github.com/SaladDay/cc-switch-cli/issues/546), [#547](https://github.com/SaladDay/cc-switch-cli/issues/547), [#548](https://github.com/SaladDay/cc-switch-cli/pull/548), [#549](https://github.com/SaladDay/cc-switch-cli/pull/549), [#550](https://github.com/SaladDay/cc-switch-cli/pull/550), [#551](https://github.com/SaladDay/cc-switch-cli/pull/551), [#552](https://github.com/SaladDay/cc-switch-cli/pull/552), [#553](https://github.com/SaladDay/cc-switch-cli/issues/553), [#554](https://github.com/SaladDay/cc-switch-cli/issues/554), [#555](https://github.com/SaladDay/cc-switch-cli/issues/555), [#556](https://github.com/SaladDay/cc-switch-cli/pull/556), [#557](https://github.com/SaladDay/cc-switch-cli/pull/557), [#558](https://github.com/SaladDay/cc-switch-cli/pull/558), [#559](https://github.com/SaladDay/cc-switch-cli/pull/559), [#560](https://github.com/SaladDay/cc-switch-cli/pull/560), [#561](https://github.com/SaladDay/cc-switch-cli/pull/561), [#564](https://github.com/SaladDay/cc-switch-cli/issues/564) |
| [@SanAntonio021](https://github.com/SanAntonio021) | [#523](https://github.com/SaladDay/cc-switch-cli/pull/523), [#524](https://github.com/SaladDay/cc-switch-cli/pull/524), [#531](https://github.com/SaladDay/cc-switch-cli/pull/531) |
| [@sermady](https://github.com/sermady) | [#541](https://github.com/SaladDay/cc-switch-cli/issues/541) |
| [@stan-lei](https://github.com/stan-lei) | [#549](https://github.com/SaladDay/cc-switch-cli/pull/549), [#553](https://github.com/SaladDay/cc-switch-cli/issues/553) |
| [@SunriseOrient](https://github.com/SunriseOrient) | [#135](https://github.com/SaladDay/cc-switch-cli/pull/135) |
| [@Super-Dian](https://github.com/Super-Dian) | [#554](https://github.com/SaladDay/cc-switch-cli/issues/554) |
| [@tao-deng](https://github.com/tao-deng) | [#498](https://github.com/SaladDay/cc-switch-cli/pull/498) |
| [@usufu](https://github.com/usufu) | [#540](https://github.com/SaladDay/cc-switch-cli/issues/540) |
| [@Xiao-Maker-droid](https://github.com/Xiao-Maker-droid) | [#527](https://github.com/SaladDay/cc-switch-cli/pull/527) |
| [@xiaoma404](https://github.com/xiaoma404) | [#538](https://github.com/SaladDay/cc-switch-cli/pull/538) |
| [@xuyinkui](https://github.com/xuyinkui) | [#8](https://github.com/SaladDay/cc-switch-cli/issues/8) |
| [@ycwfs](https://github.com/ycwfs) | [#537](https://github.com/SaladDay/cc-switch-cli/issues/537) |
| [@zczsyqxl](https://github.com/zczsyqxl) | [#542](https://github.com/SaladDay/cc-switch-cli/issues/542), [#543](https://github.com/SaladDay/cc-switch-cli/issues/543) |
| [@zydo](https://github.com/zydo) | [#403](https://github.com/SaladDay/cc-switch-cli/issues/403), [#533](https://github.com/SaladDay/cc-switch-cli/issues/533), [#534](https://github.com/SaladDay/cc-switch-cli/pull/534), [#544](https://github.com/SaladDay/cc-switch-cli/pull/544), [#548](https://github.com/SaladDay/cc-switch-cli/pull/548) |

Thanks also to IPWO and our other sponsors, everyone supporting and using the project, and the CC-Switch maintainers and contributors whose upstream work underpins these improvements.

## [5.11.3] - 2026-10-22

### Fixed

- **Database / Compatibility**: Support database schemas 21 and 22, fixing startup failures when opening a database created by a newer CC Switch desktop version. Align the migration steps and MCP/Skills fields with the shared schema, preserving existing data and application enablement flags through upgrades, edits, and WebDAV sync. Includes [#528](https://github.com/SaladDay/cc-switch-cli/pull/528), fixing [#526](https://github.com/SaladDay/cc-switch-cli/issues/526).

### Upgrade notes

- If startup reports database version 21 or 22 as unsupported, update to v5.11.3. The existing pre-migration backup runs before upgrading older databases; databases newer than schema 22 are still rejected.
- This release adds database compatibility, not CLI management for Antigravity or Kimi Code. After migration to schema 22, older CLI versions cannot open the upgraded database.
- Run `cc-switch update`, or use `brew upgrade cc-switch-cli` for Homebrew installations once the formula is updated.

### Thanks

Thank you to everyone who reported problems, proposed changes, shared diagnostics, reviewed code, or joined the discussions. The list below covers issues and pull requests active since v5.11.2, including earlier participants in those discussions and contributions that have not been merged. Being listed here does not mean a proposed feature is included in this release.

| Contributor | Issues and pull requests |
| --- | --- |
| [@AtaraxiaEpiphany](https://github.com/AtaraxiaEpiphany) | [#517](https://github.com/SaladDay/cc-switch-cli/pull/517), [#522](https://github.com/SaladDay/cc-switch-cli/pull/522) |
| [@claude](https://github.com/claude) | [#517](https://github.com/SaladDay/cc-switch-cli/pull/517), [#521](https://github.com/SaladDay/cc-switch-cli/pull/521), [#522](https://github.com/SaladDay/cc-switch-cli/pull/522) |
| [@hao-lin-lwh](https://github.com/hao-lin-lwh) | [#525](https://github.com/SaladDay/cc-switch-cli/issues/525) |
| [@kelvkhiu](https://github.com/kelvkhiu) | [#526](https://github.com/SaladDay/cc-switch-cli/issues/526) |
| [@RGB-loop](https://github.com/RGB-loop) | [#481](https://github.com/SaladDay/cc-switch-cli/issues/481), [#521](https://github.com/SaladDay/cc-switch-cli/pull/521) |
| [@SaladDay](https://github.com/SaladDay) | [#528](https://github.com/SaladDay/cc-switch-cli/pull/528) |
| [@SanAntonio021](https://github.com/SanAntonio021) | [#523](https://github.com/SaladDay/cc-switch-cli/pull/523), [#524](https://github.com/SaladDay/cc-switch-cli/pull/524) |
| [@stone-w4tch3r](https://github.com/stone-w4tch3r) | [#481](https://github.com/SaladDay/cc-switch-cli/issues/481) |
| [@Xiao-Maker-droid](https://github.com/Xiao-Maker-droid) | [#527](https://github.com/SaladDay/cc-switch-cli/pull/527) |

Thanks also to our sponsors, everyone supporting and using the project, and the CC-Switch maintainers and contributors whose shared migration implementations underpin this fix.

## [5.11.2] - 2026-10-16

### Added

- **Presets / APIMart**: Add APIMart as the second sponsor preset with protocol-specific endpoints for supported applications. Update the English, Chinese and Japanese README sponsor sections with the supplied banner and registration link. Includes [#518](https://github.com/SaladDay/cc-switch-cli/pull/518).

### Changed

- **Presets / Ordering**: Keep PatewayAI available for Claude and Codex in the penultimate sponsor position, while removing its README sponsorship entry. Existing provider records remain unchanged. Includes [#518](https://github.com/SaladDay/cc-switch-cli/pull/518).
- **Documentation / Japanese**: Synchronize the Japanese README with current project documentation. Includes [#511](https://github.com/SaladDay/cc-switch-cli/pull/511).

### Fixed

- **Claude / Default Model Context**: Add an independent **Default model 1M** toggle immediately after the default-model field in the TUI. `ANTHROPIC_MODEL` takes precedence over role aliases in direct sessions, so enabling 1M only on role rows could leave the active default model at a smaller context window. The new control preserves its declaration when renaming, disables it when clearing the model, and keeps role settings independent. Contextual help explains the priority. Includes [#519](https://github.com/SaladDay/cc-switch-cli/pull/519), fixing [#507](https://github.com/SaladDay/cc-switch-cli/issues/507).

### Upgrade notes

- If your default Claude model supports 1M context, enable **Default model 1M** in the provider form, save, and restart Claude Code. Role-model 1M toggles do not automatically enable it for the default model. The declaration does not verify provider capability.
- Existing provider settings are not automatically rewritten. The APIMart presets configure supported text protocols; this release does not add image/video task APIs to the CLI.
- For Homebrew installations, use `brew upgrade cc-switch-cli` once the formula is updated.

### Thanks

Thank you to everyone who reported problems, proposed changes, shared diagnostics, reviewed code, or joined the discussions. The list below covers issues and pull requests active since v5.11.1, including earlier participants in those discussions and contributions that have not been merged. Being listed here does not mean a proposed feature is included in this release.

| Contributor | Issues and pull requests |
| --- | --- |
| [@AtaraxiaEpiphany](https://github.com/AtaraxiaEpiphany) | [#517](https://github.com/SaladDay/cc-switch-cli/pull/517) |
| [@claude](https://github.com/claude) | [#517](https://github.com/SaladDay/cc-switch-cli/pull/517) |
| [@denghongcai](https://github.com/denghongcai) | [#507](https://github.com/SaladDay/cc-switch-cli/issues/507) |
| [@feicai922](https://github.com/feicai922) | [#516](https://github.com/SaladDay/cc-switch-cli/issues/516) |
| [@GalaxyKW](https://github.com/GalaxyKW) | [#514](https://github.com/SaladDay/cc-switch-cli/pull/514) |
| [@jellyjelly814](https://github.com/jellyjelly814) | [#511](https://github.com/SaladDay/cc-switch-cli/pull/511) |
| [@lijiawei0305-pixel](https://github.com/lijiawei0305-pixel) | [#507](https://github.com/SaladDay/cc-switch-cli/issues/507) |
| [@RGB-loop](https://github.com/RGB-loop) | [#512](https://github.com/SaladDay/cc-switch-cli/pull/512) |
| [@SaladDay](https://github.com/SaladDay) | [#507](https://github.com/SaladDay/cc-switch-cli/issues/507), [#511](https://github.com/SaladDay/cc-switch-cli/pull/511), [#513](https://github.com/SaladDay/cc-switch-cli/issues/513), [#516](https://github.com/SaladDay/cc-switch-cli/issues/516), [#518](https://github.com/SaladDay/cc-switch-cli/pull/518), [#519](https://github.com/SaladDay/cc-switch-cli/pull/519) |
| [@TaichiLi](https://github.com/TaichiLi) | [#515](https://github.com/SaladDay/cc-switch-cli/issues/515) |
| [@xiaojueshi](https://github.com/xiaojueshi) | [#513](https://github.com/SaladDay/cc-switch-cli/issues/513) |

Thanks also to APIMart and our other sponsors, everyone supporting and using the project, and the CC-Switch maintainers and contributors whose shared implementations underpin these improvements.

## [5.11.1] - 2026-10-12

### Added

- **Presets**: Add 88API presets and align the preset ordering with README sponsors, keeping former sponsors available at the end of the list. Includes [#504](https://github.com/SaladDay/cc-switch-cli/pull/504).
- **Documentation**: Add a Japanese README. Includes [#502](https://github.com/SaladDay/cc-switch-cli/pull/502).

### Changed

- **Configuration / Provider Switching**: Replace provider-owned routing, authentication, and model fields while preserving other live settings. Claude and Gemini switching, proxy restoration, and temporary Claude launches use the shared key-field write mechanism; Codex includes the top-level `base_url` compatibility fix. Interrupted writes use durable recovery. Includes [#506](https://github.com/SaladDay/cc-switch-cli/pull/506).

### Fixed

- **Codex / Shared Workspace Accounts**: Keep members of the same ChatGPT workspace in separate managed accounts instead of overwriting credentials. Targeted reauthentication preserves the local account ID and provider bindings, and proxy, model, and quota requests use the selected member's credentials and workspace. Includes [#509](https://github.com/SaladDay/cc-switch-cli/pull/509), fixing [#493](https://github.com/SaladDay/cc-switch-cli/issues/493).
- **Proxy / Daemon Shutdown**: Stop daemon-owned proxy workers even when runtime metadata is missing, allowing WebDAV restore to proceed. Includes [#508](https://github.com/SaladDay/cc-switch-cli/pull/508), fixing [#497](https://github.com/SaladDay/cc-switch-cli/issues/497).
- **macOS / Build Compatibility**: Restore daemon linking on Apple targets with libc 0.2.190. Includes [#505](https://github.com/SaladDay/cc-switch-cli/pull/505), fixing [#499](https://github.com/SaladDay/cc-switch-cli/issues/499).

### Upgrade notes

- Existing managed Codex OAuth accounts require reauthentication after upgrading. Use **Reauthenticate** in the account menu or `cc-switch auth login --account-id <id>` with the original user and workspace to preserve provider bindings. Accounts requiring reauthentication cannot supply credentials until confirmed.
- Ordinary provider switching preserves live user settings and no longer replays saved common snippets or reprojects MCP configuration. Explicit common-config editing remains available.
- For Homebrew installations, use `brew upgrade cc-switch-cli` once the formula is updated.

### Thanks

Thank you to everyone who reported problems, proposed changes, shared diagnostics, reviewed code, or joined the discussions. The list below covers issues and pull requests active since v5.11.0, including earlier participants in those discussions and contributions that have not been merged. Being listed here does not mean a proposed feature is included in this release.

| Contributor | Issues and pull requests |
| --- | --- |
| [@3aKHP](https://github.com/3aKHP) | [#496](https://github.com/SaladDay/cc-switch-cli/issues/496) |
| [@denghongcai](https://github.com/denghongcai) | [#507](https://github.com/SaladDay/cc-switch-cli/issues/507) |
| [@genmlite](https://github.com/genmlite) | [#497](https://github.com/SaladDay/cc-switch-cli/issues/497) |
| [@jellyjelly814](https://github.com/jellyjelly814) | [#502](https://github.com/SaladDay/cc-switch-cli/pull/502), [#503](https://github.com/SaladDay/cc-switch-cli/pull/503) |
| [@kelvkhiu](https://github.com/kelvkhiu) | [#495](https://github.com/SaladDay/cc-switch-cli/issues/495) |
| [@liuyang8903](https://github.com/liuyang8903) | [#499](https://github.com/SaladDay/cc-switch-cli/issues/499) |
| [@mosongnan](https://github.com/mosongnan) | [#493](https://github.com/SaladDay/cc-switch-cli/issues/493) |
| [@neverdie0710](https://github.com/neverdie0710) | [#451](https://github.com/SaladDay/cc-switch-cli/pull/451) |
| [@RGB-loop](https://github.com/RGB-loop) | [#481](https://github.com/SaladDay/cc-switch-cli/issues/481), [#496](https://github.com/SaladDay/cc-switch-cli/issues/496) |
| [@SaladDay](https://github.com/SaladDay) | [#451](https://github.com/SaladDay/cc-switch-cli/pull/451), [#464](https://github.com/SaladDay/cc-switch-cli/issues/464), [#493](https://github.com/SaladDay/cc-switch-cli/issues/493), [#496](https://github.com/SaladDay/cc-switch-cli/issues/496), [#497](https://github.com/SaladDay/cc-switch-cli/issues/497), [#502](https://github.com/SaladDay/cc-switch-cli/pull/502), [#504](https://github.com/SaladDay/cc-switch-cli/pull/504), [#505](https://github.com/SaladDay/cc-switch-cli/pull/505), [#506](https://github.com/SaladDay/cc-switch-cli/pull/506), [#507](https://github.com/SaladDay/cc-switch-cli/issues/507), [#508](https://github.com/SaladDay/cc-switch-cli/pull/508), [#509](https://github.com/SaladDay/cc-switch-cli/pull/509) |
| [@sean0407](https://github.com/sean0407) | [#505](https://github.com/SaladDay/cc-switch-cli/pull/505) |
| [@stone-w4tch3r](https://github.com/stone-w4tch3r) | [#481](https://github.com/SaladDay/cc-switch-cli/issues/481) |
| [@tao-deng](https://github.com/tao-deng) | [#498](https://github.com/SaladDay/cc-switch-cli/pull/498) |
| [@timeuser4](https://github.com/timeuser4) | [#500](https://github.com/SaladDay/cc-switch-cli/pull/500), [#501](https://github.com/SaladDay/cc-switch-cli/issues/501) |
| [@wongsinglam](https://github.com/wongsinglam) | [#494](https://github.com/SaladDay/cc-switch-cli/issues/494) |
| [@ybin2024](https://github.com/ybin2024) | [#464](https://github.com/SaladDay/cc-switch-cli/issues/464) |

Thanks also to our sponsors, everyone supporting and using the project, and the CC-Switch maintainers and contributors whose shared implementations underpin these improvements.

## [5.11.0] - 2026-10-07

### Added

- **Codex / Reset Credits**: Inspect and redeem rate-limit reset credits from auth and provider quota commands. Confirmation commands pin the selected managed account and credit; inspection failures are distinguished from empty results, and a failed refresh after redemption does not invite a second redemption. Includes [#475](https://github.com/SaladDay/cc-switch-cli/pull/475) and [#477](https://github.com/SaladDay/cc-switch-cli/pull/477).

### Changed

- **Database / Compatibility**: Align schema and migrations with CC-Switch schema v20, including shared MCP/Skills fields. Databases at v18 and v19 migrate forward; v20 databases work with local startup and SQL/WebDAV import. Includes [#484](https://github.com/SaladDay/cc-switch-cli/pull/484), addressing [#472](https://github.com/SaladDay/cc-switch-cli/issues/472).
- **Codex / Configuration and Authentication**: Align provider switching, native-login preservation, configuration projection, and interrupted-write recovery with the shared implementation. Third-party keys are written to the provider's TOML bearer token, and switching back to OpenAI Official restores the native login without retaining the third-party key. Includes [#486](https://github.com/SaladDay/cc-switch-cli/pull/486), addressing [#480](https://github.com/SaladDay/cc-switch-cli/issues/480) and [#473](https://github.com/SaladDay/cc-switch-cli/issues/473).
- **OpenCode / V2 Storage**: Support OpenCode 2.x session and message tables for session browsing, transcripts, deletion, and usage collection, while retaining V1 support and handling mixed databases. Includes [#485](https://github.com/SaladDay/cc-switch-cli/pull/485), fixing [#483](https://github.com/SaladDay/cc-switch-cli/issues/483).

### Fixed

- **Codex / Compressed Requests**: Decode compressed Codex requests before proxy processing. Includes [#487](https://github.com/SaladDay/cc-switch-cli/pull/487), fixing [#469](https://github.com/SaladDay/cc-switch-cli/issues/469).
- **Codex / Tool Declarations**: Collect supported `additional_tools` declarations from input carriers for Chat Completions conversion. Includes [#488](https://github.com/SaladDay/cc-switch-cli/pull/488), fixing [#466](https://github.com/SaladDay/cc-switch-cli/issues/466).
- **Codex / Reasoning and Tools**: Preserve reasoning across mixed tool-call turns and combine commentary with tool output where required by the conversion path. Includes [#491](https://github.com/SaladDay/cc-switch-cli/pull/491), fixing [#458](https://github.com/SaladDay/cc-switch-cli/issues/458).
- **Codex / OAuth Identity**: Use consistent Codex client identity headers for OAuth requests and model discovery, matching client version 0.159.0. Includes [#465](https://github.com/SaladDay/cc-switch-cli/pull/465).
- **Proxy / Empty Legacy Tool Calls**: Ignore legacy `function_call` payloads in Chat-to-Anthropic streaming, preventing empty placeholders from creating invalid tool blocks. Includes [#438](https://github.com/SaladDay/cc-switch-cli/pull/438), addressing [#437](https://github.com/SaladDay/cc-switch-cli/issues/437). See the compatibility note below.
- **Hermes / Custom Home**: Honor custom Hermes home directories. Includes [#489](https://github.com/SaladDay/cc-switch-cli/pull/489), fixing [#464](https://github.com/SaladDay/cc-switch-cli/issues/464).
- **Configuration / Symlinked Home**: Support symlinked home-directory ancestors, including Synology layouts, while retaining protections for managed paths. Includes [#490](https://github.com/SaladDay/cc-switch-cli/pull/490), fixing [#457](https://github.com/SaladDay/cc-switch-cli/issues/457).
- **TUI / Build Reliability**: Prevent visibility sentinel functions from being folded together. Includes [#462](https://github.com/SaladDay/cc-switch-cli/pull/462).
- **Tests / Portability**: Handle the single-parser-worker completion-order case and skip the non-UTF8 filename case on macOS. Includes [#470](https://github.com/SaladDay/cc-switch-cli/pull/470) and [#463](https://github.com/SaladDay/cc-switch-cli/pull/463).

### Upgrade notes

- Database schema advances from v18 to v20. Back up your configuration before upgrading; older clients that only support v18 cannot open a migrated database. Schema versions newer than v20 remain rejected.
- Normal Codex provider switching preserves live settings and MCP configuration rather than replaying saved common snippets or resynchronizing MCP. Explicit common-config editing remains available.
- Streamed tool invocations must use modern `tool_calls`. Legacy-only `function_call` payloads are now ignored, including nonempty payloads; the existing finish-reason mapping is retained. See the [compatibility details](https://github.com/SaladDay/cc-switch-cli/blob/v5.11.0/docs/maintenance/legacy-function-call-streaming.md).
- For Homebrew installations, use `brew upgrade cc-switch-cli`.

### Thanks

Thank you to everyone who reported problems, proposed changes, shared diagnostics, reviewed code, or joined the discussions. The list below covers issues and pull requests active since v5.10.5 and their linked discussions, including earlier participants and contributions that have not been merged. Being listed here does not mean a proposed feature is included in this release.

| Contributor | Issues and pull requests |
| --- | --- |
| [@1753135250](https://github.com/1753135250) | [#252](https://github.com/SaladDay/cc-switch-cli/issues/252) |
| [@525300887039](https://github.com/525300887039) | [#476](https://github.com/SaladDay/cc-switch-cli/pull/476) |
| [@alario-tang](https://github.com/alario-tang) | [#472](https://github.com/SaladDay/cc-switch-cli/issues/472) |
| [@bryango](https://github.com/bryango) | [#462](https://github.com/SaladDay/cc-switch-cli/pull/462), [#463](https://github.com/SaladDay/cc-switch-cli/pull/463), [#470](https://github.com/SaladDay/cc-switch-cli/pull/470) |
| [@bytemain](https://github.com/bytemain) | [#467](https://github.com/SaladDay/cc-switch-cli/pull/467), [#475](https://github.com/SaladDay/cc-switch-cli/pull/475), [#477](https://github.com/SaladDay/cc-switch-cli/pull/477) |
| [@CCE-Li](https://github.com/CCE-Li) | [#130](https://github.com/SaladDay/cc-switch-cli/issues/130) |
| [@CodeCatMeow](https://github.com/CodeCatMeow) | [#403](https://github.com/SaladDay/cc-switch-cli/issues/403) |
| [@cyberElar](https://github.com/cyberElar) | [#468](https://github.com/SaladDay/cc-switch-cli/issues/468), [#469](https://github.com/SaladDay/cc-switch-cli/issues/469) |
| [@Devin-Pi](https://github.com/Devin-Pi) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358), [#446](https://github.com/SaladDay/cc-switch-cli/pull/446) |
| [@dividduang](https://github.com/dividduang) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@GOTOgxy](https://github.com/GOTOgxy) | [#472](https://github.com/SaladDay/cc-switch-cli/issues/472) |
| [@haai-team](https://github.com/haai-team) | [#130](https://github.com/SaladDay/cc-switch-cli/issues/130) |
| [@HappyLiang12](https://github.com/HappyLiang12) | [#466](https://github.com/SaladDay/cc-switch-cli/issues/466) |
| [@JM-FRANK](https://github.com/JM-FRANK) | [#478](https://github.com/SaladDay/cc-switch-cli/pull/478) |
| [@Josh00-Lu](https://github.com/Josh00-Lu) | [#473](https://github.com/SaladDay/cc-switch-cli/issues/473) |
| [@JounQin](https://github.com/JounQin) | [#457](https://github.com/SaladDay/cc-switch-cli/issues/457) |
| [@kelvkhiu](https://github.com/kelvkhiu) | [#403](https://github.com/SaladDay/cc-switch-cli/issues/403), [#444](https://github.com/SaladDay/cc-switch-cli/issues/444), [#474](https://github.com/SaladDay/cc-switch-cli/pull/474), [#479](https://github.com/SaladDay/cc-switch-cli/issues/479) |
| [@kiwiflydream](https://github.com/kiwiflydream) | [#334](https://github.com/SaladDay/cc-switch-cli/issues/334) |
| [@l2yyd5](https://github.com/l2yyd5) | [#472](https://github.com/SaladDay/cc-switch-cli/issues/472) |
| [@LJY-emperor](https://github.com/LJY-emperor) | [#480](https://github.com/SaladDay/cc-switch-cli/issues/480) |
| [@MainRedstoner](https://github.com/MainRedstoner) | [#482](https://github.com/SaladDay/cc-switch-cli/issues/482) |
| [@MALossov](https://github.com/MALossov) | [#472](https://github.com/SaladDay/cc-switch-cli/issues/472) |
| [@moonjoke001](https://github.com/moonjoke001) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@msuadOf](https://github.com/msuadOf) | [#130](https://github.com/SaladDay/cc-switch-cli/issues/130) |
| [@neverdie0710](https://github.com/neverdie0710) | [#451](https://github.com/SaladDay/cc-switch-cli/pull/451) |
| [@qiufuyu123](https://github.com/qiufuyu123) | [#465](https://github.com/SaladDay/cc-switch-cli/pull/465) |
| [@RainyPixel](https://github.com/RainyPixel) | [#449](https://github.com/SaladDay/cc-switch-cli/pull/449) |
| [@RuoChen5251](https://github.com/RuoChen5251) | [#471](https://github.com/SaladDay/cc-switch-cli/issues/471) |
| [@ruolin1314](https://github.com/ruolin1314) | [#483](https://github.com/SaladDay/cc-switch-cli/issues/483) |
| [@Sakulakime](https://github.com/Sakulakime) | [#472](https://github.com/SaladDay/cc-switch-cli/issues/472) |
| [@SaladDay](https://github.com/SaladDay) | [#334](https://github.com/SaladDay/cc-switch-cli/issues/334), [#358](https://github.com/SaladDay/cc-switch-cli/issues/358), [#434](https://github.com/SaladDay/cc-switch-cli/pull/434), [#438](https://github.com/SaladDay/cc-switch-cli/pull/438), [#444](https://github.com/SaladDay/cc-switch-cli/issues/444), [#446](https://github.com/SaladDay/cc-switch-cli/pull/446), [#449](https://github.com/SaladDay/cc-switch-cli/pull/449), [#451](https://github.com/SaladDay/cc-switch-cli/pull/451), [#457](https://github.com/SaladDay/cc-switch-cli/issues/457), [#458](https://github.com/SaladDay/cc-switch-cli/issues/458), [#461](https://github.com/SaladDay/cc-switch-cli/issues/461), [#462](https://github.com/SaladDay/cc-switch-cli/pull/462), [#463](https://github.com/SaladDay/cc-switch-cli/pull/463), [#464](https://github.com/SaladDay/cc-switch-cli/issues/464), [#465](https://github.com/SaladDay/cc-switch-cli/pull/465), [#466](https://github.com/SaladDay/cc-switch-cli/issues/466), [#467](https://github.com/SaladDay/cc-switch-cli/pull/467), [#468](https://github.com/SaladDay/cc-switch-cli/issues/468), [#469](https://github.com/SaladDay/cc-switch-cli/issues/469), [#470](https://github.com/SaladDay/cc-switch-cli/pull/470), [#471](https://github.com/SaladDay/cc-switch-cli/issues/471), [#472](https://github.com/SaladDay/cc-switch-cli/issues/472), [#473](https://github.com/SaladDay/cc-switch-cli/issues/473), [#475](https://github.com/SaladDay/cc-switch-cli/pull/475), [#476](https://github.com/SaladDay/cc-switch-cli/pull/476), [#477](https://github.com/SaladDay/cc-switch-cli/pull/477), [#478](https://github.com/SaladDay/cc-switch-cli/pull/478), [#479](https://github.com/SaladDay/cc-switch-cli/issues/479), [#480](https://github.com/SaladDay/cc-switch-cli/issues/480), [#484](https://github.com/SaladDay/cc-switch-cli/pull/484), [#485](https://github.com/SaladDay/cc-switch-cli/pull/485), [#486](https://github.com/SaladDay/cc-switch-cli/pull/486), [#487](https://github.com/SaladDay/cc-switch-cli/pull/487), [#488](https://github.com/SaladDay/cc-switch-cli/pull/488), [#489](https://github.com/SaladDay/cc-switch-cli/pull/489), [#490](https://github.com/SaladDay/cc-switch-cli/pull/490), [#491](https://github.com/SaladDay/cc-switch-cli/pull/491) |
| [@SoFarSoGoodya](https://github.com/SoFarSoGoodya) | [#334](https://github.com/SaladDay/cc-switch-cli/issues/334) |
| [@suntory1](https://github.com/suntory1) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@SyaJask](https://github.com/SyaJask) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@tangjunyi1](https://github.com/tangjunyi1) | [#458](https://github.com/SaladDay/cc-switch-cli/issues/458) |
| [@tianzhuwei](https://github.com/tianzhuwei) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@tony](https://github.com/tony) | [#434](https://github.com/SaladDay/cc-switch-cli/pull/434) |
| [@Tonystarkw12](https://github.com/Tonystarkw12) | [#434](https://github.com/SaladDay/cc-switch-cli/pull/434) |
| [@u1544096979](https://github.com/u1544096979) | [#437](https://github.com/SaladDay/cc-switch-cli/issues/437), [#438](https://github.com/SaladDay/cc-switch-cli/pull/438) |
| [@unive3sal](https://github.com/unive3sal) | [#130](https://github.com/SaladDay/cc-switch-cli/issues/130) |
| [@wangsiqidahaoren](https://github.com/wangsiqidahaoren) | [#461](https://github.com/SaladDay/cc-switch-cli/issues/461) |
| [@ybin2024](https://github.com/ybin2024) | [#464](https://github.com/SaladDay/cc-switch-cli/issues/464) |
| [@zhiquanchi](https://github.com/zhiquanchi) | [#130](https://github.com/SaladDay/cc-switch-cli/issues/130) |

Thanks also to the CC-Switch maintainers and contributors whose shared implementations underpin the compatibility fixes in this release.

## [5.10.5] - 2026-09-15

### Added

- **Codex / Shared Sessions**: Add opt-in `cc-switch start codex <provider> --shared-sessions` on macOS/Linux. Providers keep separate credentials and configuration while sharing persistent native session history and session locks. Includes [#440](https://github.com/SaladDay/cc-switch-cli/pull/440), addressing [#436](https://github.com/SaladDay/cc-switch-cli/issues/436).
- **Codex / Per-Model Reasoning**: Expose supported reasoning levels and a default for each model in both TUI model-catalog editors, with the existing Auto behavior and contextual help. Includes [#442](https://github.com/SaladDay/cc-switch-cli/pull/442), addressing [#441](https://github.com/SaladDay/cc-switch-cli/issues/441).
- **Providers / PatewayAI**: Add the PatewayAI sponsor preset and its provider setup support.

### Changed

- **Quota / Reset Times**: Show quota reset timestamps in the local timezone, with UTC offsets and remaining time in CLI text; add compact reset countdowns to the TUI. Raw JSON timestamps and upstream quota calculations retain their existing semantics. Includes [#456](https://github.com/SaladDay/cc-switch-cli/pull/456), fixing [#445](https://github.com/SaladDay/cc-switch-cli/issues/445).
- **Pricing / GPT-6 Astra**: Add standard prices per million tokens: $10 input, $50 output, $1 cached input, and $12.50 cache writes. Missing entries are added without replacing user-customized prices or restoring user-deleted entries. Includes [#460](https://github.com/SaladDay/cc-switch-cli/pull/460), fixing [#459](https://github.com/SaladDay/cc-switch-cli/issues/459).

### Fixed

- **Codex / Model Mapping Persistence**: Preserve stored model catalogs and per-model reasoning settings during provider switches and temporary-launch capture. Fixes [#447](https://github.com/SaladDay/cc-switch-cli/issues/447).
- **Codex / User-Owned Catalogs**: Preserve custom `model_catalog_json` paths when generating a cc-switch catalog. Includes [#454](https://github.com/SaladDay/cc-switch-cli/pull/454).
- **Codex / OpenCode Go Reasoning**: Recognize the OpenCode Zen gateway before applying model-vendor reasoning defaults, and constrain effort to the model's catalog settings. Fixes [#443](https://github.com/SaladDay/cc-switch-cli/issues/443).
- **Proxy / Chat Completions Compatibility**: Convert null or missing message content to an empty string when translating Responses requests to Chat Completions, preserving tool payloads and multimodal content. Fixes the Azure compatibility issue in [#448](https://github.com/SaladDay/cc-switch-cli/issues/448).
- **Windows / Session Scanning**: Open existing session-cache files with the access required for synchronization, avoiding `Access denied (os error 5)` without truncating their contents. Includes [#455](https://github.com/SaladDay/cc-switch-cli/pull/455), fixing [#450](https://github.com/SaladDay/cc-switch-cli/issues/450).
- **Configuration / SQL Import**: Acquire the sync lock before synchronous import and live-config projection to avoid a nested-executor panic when importing or restoring SQL backups. Fixes [#453](https://github.com/SaladDay/cc-switch-cli/issues/453).
- **TUI / Claude Quick Config**: Correct the displayed item total in the quick-configuration menu. Fixes [#435](https://github.com/SaladDay/cc-switch-cli/issues/435).

### Upgrade notes

- The database schema remains at v18; upgrading from v5.10.4 requires no schema migration.
- Shared Codex sessions are opt-in and limited to macOS/Linux. Keep the persistent `.cc-switch-launches/` directories, allow only one shared launch per provider, and close a session before continuing it through another provider. See the [shared-session usage notes](https://github.com/SaladDay/cc-switch-cli/blob/v5.10.5/README.md) for argument restrictions and cross-provider limitations.
- GPT-6 Astra uses the existing standard-rate calculator. Long-context and service-tier pricing are outside this release's pricing change.

### Thanks

Thank you to everyone who opened an issue or pull request, shared diagnostics, reviewed a change, or joined a discussion. This list covers issues and pull requests active since v5.10.4, including participants in their earlier discussions.

| Contributor | Issues and pull requests |
| --- | --- |
| [@6UOOON9](https://github.com/6UOOON9) | [#447](https://github.com/SaladDay/cc-switch-cli/issues/447) |
| [@ChanthMiao](https://github.com/ChanthMiao) | [#409](https://github.com/SaladDay/cc-switch-cli/pull/409) |
| [@Curious-r](https://github.com/Curious-r) | [#441](https://github.com/SaladDay/cc-switch-cli/issues/441), [#443](https://github.com/SaladDay/cc-switch-cli/issues/443) |
| [@czfhhh](https://github.com/czfhhh) | [#454](https://github.com/SaladDay/cc-switch-cli/pull/454) |
| [@Devin-Pi](https://github.com/Devin-Pi) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358), [#446](https://github.com/SaladDay/cc-switch-cli/pull/446) |
| [@dividduang](https://github.com/dividduang) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@GMOogway](https://github.com/GMOogway) | [#433](https://github.com/SaladDay/cc-switch-cli/issues/433) |
| [@HappyLiang12](https://github.com/HappyLiang12) | [#448](https://github.com/SaladDay/cc-switch-cli/issues/448) |
| [@jinjiwu](https://github.com/jinjiwu) | [#436](https://github.com/SaladDay/cc-switch-cli/issues/436), [#445](https://github.com/SaladDay/cc-switch-cli/issues/445) |
| [@JounQin](https://github.com/JounQin) | [#457](https://github.com/SaladDay/cc-switch-cli/issues/457) |
| [@kelvkhiu](https://github.com/kelvkhiu) | [#444](https://github.com/SaladDay/cc-switch-cli/issues/444) |
| [@moonjoke001](https://github.com/moonjoke001) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@netcatty](https://github.com/netcatty) | [#450](https://github.com/SaladDay/cc-switch-cli/issues/450) |
| [@neverdie0710](https://github.com/neverdie0710) | [#451](https://github.com/SaladDay/cc-switch-cli/pull/451) |
| [@odup](https://github.com/odup) | [#453](https://github.com/SaladDay/cc-switch-cli/issues/453) |
| [@paopjian](https://github.com/paopjian) | [#439](https://github.com/SaladDay/cc-switch-cli/issues/439) |
| [@RainyPixel](https://github.com/RainyPixel) | [#449](https://github.com/SaladDay/cc-switch-cli/pull/449) |
| [@SaladDay](https://github.com/SaladDay) | [#440](https://github.com/SaladDay/cc-switch-cli/pull/440), [#442](https://github.com/SaladDay/cc-switch-cli/pull/442), [#455](https://github.com/SaladDay/cc-switch-cli/pull/455), [#456](https://github.com/SaladDay/cc-switch-cli/pull/456), [#460](https://github.com/SaladDay/cc-switch-cli/pull/460) |
| [@suntory1](https://github.com/suntory1) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@SyaJask](https://github.com/SyaJask) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@tangjunyi1](https://github.com/tangjunyi1) | [#458](https://github.com/SaladDay/cc-switch-cli/issues/458) |
| [@TheBoYang](https://github.com/TheBoYang) | [#432](https://github.com/SaladDay/cc-switch-cli/issues/432) |
| [@tianzhuwei](https://github.com/tianzhuwei) | [#358](https://github.com/SaladDay/cc-switch-cli/issues/358) |
| [@Tonystarkw12](https://github.com/Tonystarkw12) | [#434](https://github.com/SaladDay/cc-switch-cli/pull/434) |
| [@u1544096979](https://github.com/u1544096979) | [#437](https://github.com/SaladDay/cc-switch-cli/issues/437), [#438](https://github.com/SaladDay/cc-switch-cli/pull/438) |
| [@wangsiqidahaoren](https://github.com/wangsiqidahaoren) | [#459](https://github.com/SaladDay/cc-switch-cli/issues/459) |
| [@wbbo](https://github.com/wbbo) | [#435](https://github.com/SaladDay/cc-switch-cli/issues/435) |
| [@xiaoshidebug](https://github.com/xiaoshidebug) | [#452](https://github.com/SaladDay/cc-switch-cli/issues/452) |

We also thank [@farion1231](https://github.com/farion1231) and upstream CC-Switch contributors, including [@zayokami](https://github.com/zayokami) for the [OpenCode Zen reasoning fix](https://github.com/farion1231/cc-switch/pull/6123), and [@misaka-myu](https://github.com/misaka-myu) for the [user-owned catalog fix](https://github.com/farion1231/cc-switch/pull/6087).

Some acknowledged reports and proposals remain open or are not included in this release; a thank-you does not imply that an issue is fixed or a pull request is merged.

## [5.10.4] - 2026-08-30

### Added

- **Pi / First-Class App Support**: Add Pi across CLI and TUI provider management, prompts, MCP, Skills, session history, usage import, configuration, launch, and visibility workflows. Includes [#431](https://github.com/SaladDay/cc-switch-cli/pull/431) and resolves the Pi portion of [#358](https://github.com/SaladDay/cc-switch-cli/issues/358); OMP remains outside this release.
- **Providers / Built-In Presets**: Add Pi presets and selected upstream built-in Claude and Codex presets for DeepSeek, Zhipu GLM, ModelScope, MiniMax, Xiaomi MiMo, OpenCode Go, and OpenRouter without importing promotional or referral content.
- **Usage / OpenCode Go**: Query OpenCode Go subscription windows through its token-plan endpoint and expose them through the existing usage-query UI.

### Changed

- **Database / Desktop v3.20.1 Compatibility**: Advance the database from schema v17 to v18 and align Claude session-log synchronization with the upstream byte cursor and SHA-256 tail fingerprint. Legacy line cursors convert without replaying history, including files whose last recorded line has no trailing newline. Truncation and non-append rewrites pin the cursor to the current file end instead of re-importing pruned usage. Fixes [#432](https://github.com/SaladDay/cc-switch-cli/issues/432).

### Fixed

- **Providers / Live Projection**: Keep edits to the active provider projected to its live configuration while preserving takeover and backup ownership rules.
- **Sessions / TUI Refresh**: Refresh session data when entering the Sessions view so the list does not remain stale after activity outside the TUI.
- **Pi / Usage Import Performance**: Index Pi session deduplication lookups used during local usage imports.

### Upgrade notes

- The database migrates from schema v17 to v18 after creating the normal pre-migration backup. The migration adds nullable byte-cursor and tail-fingerprint columns without rebuilding usage data.
- Devices that exchange database snapshots through WebDAV or S3 should all be upgraded before syncing a v18 snapshot. Older releases reject newer database schemas by design.
- Existing v17 Claude line cursors are converted on the next changed-file scan. The converter follows the upstream byte-counting behavior and does not replay already-counted history.
- Pi is now available as a managed app. Existing app visibility, provider, prompt, MCP, and Skills settings keep their current values.

### Thanks

Thank you to everyone who reported a problem, tested behavior, followed up in a discussion, or worked on a pull request during this release cycle:

- Pi requests and follow-up: [@dividduang](https://github.com/dividduang), [@moonjoke001](https://github.com/moonjoke001), [@suntory1](https://github.com/suntory1), [@SyaJask](https://github.com/SyaJask), and [@tianzhuwei](https://github.com/tianzhuwei) ([#358](https://github.com/SaladDay/cc-switch-cli/issues/358)).
- Database compatibility report: [@TheBoYang](https://github.com/TheBoYang) ([#432](https://github.com/SaladDay/cc-switch-cli/issues/432)).
- Pull requests, implementation, and follow-up work: [@SaladDay](https://github.com/SaladDay) ([#431](https://github.com/SaladDay/cc-switch-cli/pull/431)) and [@ChanthMiao](https://github.com/ChanthMiao) ([#409](https://github.com/SaladDay/cc-switch-cli/pull/409)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and all CC-Switch contributors whose schema-v18 session cursor, provider preset, and compatibility work was adapted here.

Some acknowledged work remains open or was not merged into this release; inclusion here is a thank-you, not a change in its status.

## [5.10.3] - 2026-08-25

### Added

- **Network / Global Outbound Proxy**: Add persistent HTTP, HTTPS, and SOCKS5 proxy settings across the CLI, TUI, daemon, updater, provider checks, authentication, discovery, and cloud-sync clients. Resolves [#419](https://github.com/SaladDay/cc-switch-cli/issues/419) and provides the supported global alternative discussed in [#420](https://github.com/SaladDay/cc-switch-cli/issues/420).
- **Skills / Storage and Deployment**: Let users keep managed Skills in either CC Switch storage or the shared `~/.agents/skills` directory, migrate managed content safely between them, and choose symlink or copy deployment from the TUI. Addresses [#413](https://github.com/SaladDay/cc-switch-cli/issues/413) and incorporates the original proposal and implementation work from [#414](https://github.com/SaladDay/cc-switch-cli/pull/414).
- **Library Embedding / Optional CLI Surface**: Make CLI-only dependencies optional behind the default `cli` feature so Rust and napi-rs consumers can build the library with `default-features = false`, with structural Linux and Windows CI checks protecting that boundary. Includes [#421](https://github.com/SaladDay/cc-switch-cli/pull/421).

### Changed

- **TUI / Provider Templates**: Replace the overflowing horizontal template chip row with a focused field and grouped picker that keeps every preset reachable and restores focus predictably. Fixes [#416](https://github.com/SaladDay/cc-switch-cli/issues/416).
- **Skills / Upstream Alignment**: Align repository metadata, deleted-default preservation, deployment reconciliation, managed-directory validation, update/install behavior, and configuration/cloud-restore projection with upstream CC-Switch while keeping the CLI/TUI interaction model.
- **Sponsors / Documentation**: Remove the RunAPI sponsor listing from the English and Chinese READMEs while retaining its provider preset.

### Fixed

- **Skills / State Safety**: Prevent stale snapshots and unsafe managed paths from corrupting or overwriting Skills state during install, update, uninstall, repository changes, storage migration, app projection, and backup or cloud restore operations. New-install projection failures now roll back their database row, and restored managed directories retain secure permissions.
- **Android / Session Usage**: Use Android's available `flock(2)` path for the cross-process session-usage lock instead of the unsupported standard-library file-lock implementation. Fixes [#426](https://github.com/SaladDay/cc-switch-cli/issues/426).
- **Library Builds / Feature Boundary**: Keep CLI-only exports and database helpers behind the correct feature gates, and add positive-control CI checks so library-only builds cannot silently regain CLI dependencies.

### Upgrade notes

- The database schema remains at v17; no database migration is required.
- Existing Skills storage and deployment settings are preserved. Switching to `~/.agents/skills` is explicit and migrates only database-managed Skills; conflicting or unmanaged target directories are not claimed or overwritten.
- No outbound proxy is saved by default. When no saved proxy exists, standard proxy environment variables remain effective; if none are set, requests go directly. A saved proxy takes precedence over those variables. Existing provider-specific endpoint and authentication settings are unchanged.
- This patch is recommended for users of Skills, Android/Termux session usage, embedded library builds, provider templates, or outbound proxies.

### Thanks

Thank you to everyone who reported an issue, shared diagnostics, continued a discussion, proposed a change, or opened a pull request during this patch cycle:

- Issue reports, requests, and follow-up testing: [@LeonardoTan19](https://github.com/LeonardoTan19) ([#416](https://github.com/SaladDay/cc-switch-cli/issues/416)), [@Wq-dd](https://github.com/Wq-dd) ([#419](https://github.com/SaladDay/cc-switch-cli/issues/419)), [@wildoranges](https://github.com/wildoranges) ([#420](https://github.com/SaladDay/cc-switch-cli/issues/420)), [@whyseu](https://github.com/whyseu) ([#425](https://github.com/SaladDay/cc-switch-cli/issues/425)), [@Merilune](https://github.com/Merilune) ([#426](https://github.com/SaladDay/cc-switch-cli/issues/426)), and [@Gis-Code](https://github.com/Gis-Code) ([#427](https://github.com/SaladDay/cc-switch-cli/issues/427)).
- Pull requests and code proposals: [@ShatterDusk](https://github.com/ShatterDusk) ([#414](https://github.com/SaladDay/cc-switch-cli/pull/414)), [@Lingrui98](https://github.com/Lingrui98) ([#417](https://github.com/SaladDay/cc-switch-cli/pull/417)), [@SomSamantray](https://github.com/SomSamantray) ([#418](https://github.com/SaladDay/cc-switch-cli/pull/418)), [@cindyrui71](https://github.com/cindyrui71) and [@bytemain](https://github.com/bytemain) ([#421](https://github.com/SaladDay/cc-switch-cli/pull/421)), and [@bytemain](https://github.com/bytemain) ([#423](https://github.com/SaladDay/cc-switch-cli/pull/423)).
- Continued issue and pull-request discussions: [@moonjoke001](https://github.com/moonjoke001), [@dividduang](https://github.com/dividduang), and [@suntory1](https://github.com/suntory1) ([#358](https://github.com/SaladDay/cc-switch-cli/issues/358)); [@evelyn-jialin-zhang](https://github.com/evelyn-jialin-zhang) ([#408](https://github.com/SaladDay/cc-switch-cli/issues/408)); and [@ChanthMiao](https://github.com/ChanthMiao) ([#409](https://github.com/SaladDay/cc-switch-cli/pull/409)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and all upstream CC-Switch contributors whose work was adapted here, especially [@yovinchen](https://github.com/yovinchen) ([upstream #596](https://github.com/farion1231/cc-switch/pull/596)) for the global proxy foundation, and [@makoMakoGo](https://github.com/makoMakoGo) ([#4153](https://github.com/farion1231/cc-switch/pull/4153)), [@allenxu09](https://github.com/allenxu09) ([#5356](https://github.com/farion1231/cc-switch/pull/5356)), [@zayokami](https://github.com/zayokami) ([#5811](https://github.com/farion1231/cc-switch/pull/5811), [#6119](https://github.com/farion1231/cc-switch/pull/6119)), and [@YUZHEthefool](https://github.com/YUZHEthefool) ([#6119](https://github.com/farion1231/cc-switch/pull/6119), [#6147](https://github.com/farion1231/cc-switch/pull/6147)) for the Skills behavior and consistency work aligned in this release.

Some acknowledged reports and proposals remain open, were superseded, or were not merged; inclusion here is a thank-you, not a change in their status.

## [5.10.2] - 2026-08-18

### Added

- **Skills / Manual Updates**: Add CLI and TUI flows to check repository-backed skills for updates, update one skill, or update every detected skill while preserving managed metadata and app enablement. Implements [#407](https://github.com/SaladDay/cc-switch-cli/issues/407).
- **Providers / OpenModel**: Add an OpenModel sponsor preset for Claude, Codex, Gemini, OpenCode, Hermes, and OpenClaw with protocol-appropriate endpoints and model defaults.

### Changed

- **Database / Upstream Compatibility**: Advance the database to upstream schema v17 with the persistent session-usage deduplication ledger, and refresh the built-in model-price catalog and aliases to match upstream CC-Switch v3.20.
- **Backup and Cloud Sync / Recovery Safety**: Align SQL export/import fidelity, restore validation, preserved-table handling, automatic migration backups, and the shared WebDAV/S3 process lock with upstream behavior.
- **Sponsors / Documentation**: Add OpenModel to the sponsor documentation and refresh sponsor presentation.

### Fixed

- **TUI / Provider Quick Configuration**: Persist provider common-config membership and quick settings when editing and saving providers, including inherited Claude/Codex values and common-snippet validation. Fixes [#410](https://github.com/SaladDay/cc-switch-cli/issues/410).

### Upgrade notes

- The database migrates from schema v16 to v17 after creating the normal pre-migration backup. The migration adds the usage-deduplication ledger without rebuilding or deleting existing usage logs.
- Installations that exchange database snapshots through WebDAV or S3 should all be upgraded before syncing a v17 snapshot; older versions reject newer database schemas by design.
- Built-in pricing now includes the upstream v3.20 catalog and corrections, including current GPT, Gemini, DeepSeek, Kimi, MiniMax, GLM, Qwen, and Grok entries and aliases.
- This patch is recommended for users of skills, provider quick configuration, usage imports, backups, or cloud sync.

### Thanks

Thank you to everyone who reported an issue, shared diagnostics, continued a discussion, proposed a change, or opened a pull request during this patch cycle:

- Issue reports, requests, and follow-up testing: [@DoubleLT](https://github.com/DoubleLT) ([#415](https://github.com/SaladDay/cc-switch-cli/issues/415)), [@ShatterDusk](https://github.com/ShatterDusk) ([#413](https://github.com/SaladDay/cc-switch-cli/issues/413)), [@PawnMa](https://github.com/PawnMa) ([#410](https://github.com/SaladDay/cc-switch-cli/issues/410)), [@evelyn-jialin-zhang](https://github.com/evelyn-jialin-zhang) ([#408](https://github.com/SaladDay/cc-switch-cli/issues/408)), [@MartinaBarton6](https://github.com/MartinaBarton6) ([#407](https://github.com/SaladDay/cc-switch-cli/issues/407)), [@Wizard-one](https://github.com/Wizard-one) ([#406](https://github.com/SaladDay/cc-switch-cli/issues/406)), [@Kurayuri](https://github.com/Kurayuri) ([#405](https://github.com/SaladDay/cc-switch-cli/issues/405)), [@coderyangyangyang](https://github.com/coderyangyangyang) ([#404](https://github.com/SaladDay/cc-switch-cli/issues/404)), [@CodeCatMeow](https://github.com/CodeCatMeow) ([#403](https://github.com/SaladDay/cc-switch-cli/issues/403)), and [@TaichiLi](https://github.com/TaichiLi) ([#402](https://github.com/SaladDay/cc-switch-cli/issues/402)).
- Continued issue discussions: [@maxwell-feng](https://github.com/maxwell-feng) ([#370](https://github.com/SaladDay/cc-switch-cli/issues/370)), [@Jerrrry666](https://github.com/Jerrrry666) ([#278](https://github.com/SaladDay/cc-switch-cli/issues/278)), and [@AkaChou](https://github.com/AkaChou) ([#89](https://github.com/SaladDay/cc-switch-cli/issues/89)).
- Pull requests and code proposals: [@ShatterDusk](https://github.com/ShatterDusk) ([#414](https://github.com/SaladDay/cc-switch-cli/pull/414)), [@XiaoHuo888-hue](https://github.com/XiaoHuo888-hue) ([#412](https://github.com/SaladDay/cc-switch-cli/pull/412)), [@brushax](https://github.com/brushax) ([#411](https://github.com/SaladDay/cc-switch-cli/pull/411)), [@ChanthMiao](https://github.com/ChanthMiao) ([#409](https://github.com/SaladDay/cc-switch-cli/pull/409)), [@wplct](https://github.com/wplct) ([#399](https://github.com/SaladDay/cc-switch-cli/pull/399), [#400](https://github.com/SaladDay/cc-switch-cli/pull/400), [#401](https://github.com/SaladDay/cc-switch-cli/pull/401)), [@louisneal](https://github.com/louisneal) ([#297](https://github.com/SaladDay/cc-switch-cli/pull/297)), [@zhangyang-crazy-one](https://github.com/zhangyang-crazy-one) ([#277](https://github.com/SaladDay/cc-switch-cli/pull/277)), [@tangaac](https://github.com/tangaac) ([#105](https://github.com/SaladDay/cc-switch-cli/pull/105)), and [@hitsmaxft](https://github.com/hitsmaxft) ([#94](https://github.com/SaladDay/cc-switch-cli/pull/94)).
- Review and discussion participation: [@ToDayL](https://github.com/ToDayL) ([#297](https://github.com/SaladDay/cc-switch-cli/pull/297)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and all upstream CC-Switch contributors, especially [@Komikawayi](https://github.com/Komikawayi) ([upstream #5951](https://github.com/farion1231/cc-switch/pull/5951)), [@mhy1227](https://github.com/mhy1227) ([upstream #6053](https://github.com/farion1231/cc-switch/pull/6053)), [@zayokami](https://github.com/zayokami) ([upstream #6122](https://github.com/farion1231/cc-switch/pull/6122)), and [@YUZHEthefool](https://github.com/YUZHEthefool) ([upstream #6146](https://github.com/farion1231/cc-switch/pull/6146), [#6147](https://github.com/farion1231/cc-switch/pull/6147)) for the database, pricing, backup, and sync behavior adapted in this release.

Some acknowledged reports and proposals remain open or were not merged; inclusion here is a thank-you, not a change in their status.

## [5.10.1] - 2026-08-06

### Added

- **Android / Termux (Experimental)**: Add a manual ARM64 Bionic build workflow and use `termux-open` for directory actions on Android. Android remains an experimental, separately built target and is not included in the standard release assets. Addresses [#370](https://github.com/SaladDay/cc-switch-cli/issues/370).

### Changed

- **Sponsors / Provider Presets**: Feature AICodeMirror in the sponsor documentation, update its registration link, and place its preset first across supported apps.

### Fixed

- **Updater / Linux libc Safety**: Keep Linux `auto` and `musl` updates on the static musl build, require an explicit `CC_SWITCH_LINUX_LIBC=glibc` opt-in for glibc assets, and report the asset that is actually selected without silently crossing the libc boundary. A failed download now leaves the installed binary unchanged and reports the error clearly. Fixes [#398](https://github.com/SaladDay/cc-switch-cli/issues/398).
- **Database / Large SQL Imports**: Batch exported `INSERT` statements and restore sync-preserved tables in one transaction, reducing statement and commit overhead for large backup imports. Fixes [#391](https://github.com/SaladDay/cc-switch-cli/issues/391).
- **Proxy / Responses Streaming**: Handle failed, cancelled, incomplete, terminal-only, and final unterminated Responses events consistently, while reporting truncated streams and request outcomes accurately. Addresses [#390](https://github.com/SaladDay/cc-switch-cli/issues/390).
- **Proxy / OpenAI-compatible Authentication**: Always use bearer authentication for Claude providers configured with OpenAI Chat Completions or Responses format, even when the key is stored in the Anthropic API-key field. Native Anthropic authentication behavior is unchanged. Fixes [#330](https://github.com/SaladDay/cc-switch-cli/issues/330).

### Upgrade notes

- The database schema remains at v16; no migration is required.
- Android/Termux support remains experimental and is available through the manual Android workflow rather than the standard installer, updater, or release assets.
- This patch is recommended for Linux updater users, large backup imports, Responses streaming routes, and OpenAI-compatible Claude providers.

### Thanks

Thank you to everyone who reported an issue, shared diagnostics, followed up on a fix, proposed a change, or opened a pull request during this patch cycle:

- Issue reports and follow-up testing: [@jiangxianfengge](https://github.com/jiangxianfengge) and [@nmbtwzt](https://github.com/nmbtwzt) ([#330](https://github.com/SaladDay/cc-switch-cli/issues/330)), [@maxwell-feng](https://github.com/maxwell-feng) ([#370](https://github.com/SaladDay/cc-switch-cli/issues/370)), [@wildoranges](https://github.com/wildoranges) ([#390](https://github.com/SaladDay/cc-switch-cli/issues/390)), [@Huasushis](https://github.com/Huasushis) ([#391](https://github.com/SaladDay/cc-switch-cli/issues/391)), and [@Golden-Pigeon](https://github.com/Golden-Pigeon) ([#398](https://github.com/SaladDay/cc-switch-cli/issues/398)).
- Pull requests and proposals: [@huzhongyyuan](https://github.com/huzhongyyuan) ([#395](https://github.com/SaladDay/cc-switch-cli/issues/395), [#396](https://github.com/SaladDay/cc-switch-cli/pull/396)) and [@edabchann](https://github.com/edabchann) ([#397](https://github.com/SaladDay/cc-switch-cli/issues/397)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and all upstream CC-Switch contributors whose provider, proxy, backup, and platform behavior helped shape this release.

Some acknowledged reports and proposals remain open or await user verification; inclusion here does not mark them as fixed or merged.

## [5.10.0] - 2026-08-02

### Added

- **Home / 30-day Usage Overview**: Add a responsive per-app dashboard with daily model activity, cost-ranked model totals, input/output/cache token details, live proxy state, and background refresh. The useful model summary remains available when narrow layouts cannot fit the chart. Includes [#384](https://github.com/SaladDay/cc-switch-cli/pull/384).
- **Sessions / Complete History and Cost**: Page through the complete local session history, copy resume commands from the TUI, and show token/cost details for the visible page without blocking metadata, navigation, or refresh. Claude, Codex, Gemini, OpenCode, and Hermes use bounded source-specific projections.
- **Codex / Anthropic-compatible Providers**: Add end-to-end support for Codex providers that expose the Anthropic Messages API, including request/response conversion, streaming, tools, media, model capabilities, failover, and provider forms. Addresses [#378](https://github.com/SaladDay/cc-switch-cli/issues/378).
- **MCP / Authenticated Remote Servers**: Add TUI support for structured HTTP/SSE headers, including bearer authentication, preserve them through CLI/import/sync paths, and keep stdio environment editing in the same reusable key/value workflow. Implements [#383](https://github.com/SaladDay/cc-switch-cli/issues/383).
- **Codex / Scriptable Auth Preservation**: Add CLI settings for preserving official Codex login state while managed third-party providers are active. Addresses [#385](https://github.com/SaladDay/cc-switch-cli/issues/385).

### Changed

- **Sessions / Bounded Architecture**: Replace retired full-list production scans and progressive-preview compatibility paths with paged manifests, bounded visible-page work, stale-result cancellation, and fail-soft background projection. Includes [#386](https://github.com/SaladDay/cc-switch-cli/pull/386).
- **Codex / Unified History**: Align official and managed-provider session routing, add complete history paging, and keep resume actions available as copyable commands.
- **Usage / Shared Refresh**: Reuse one background refresh projection across Home, Sessions, and Usage, move managed-proxy polling off the UI thread, and make automatic usage sync configurable.
- **Providers / Models and Credentials**: Synchronize role-model presets and the built-in pricing catalog, preserve provider-owned model choices across switch/takeover/failover, and display configured credentials consistently. Resolves [#389](https://github.com/SaladDay/cc-switch-cli/issues/389) and incorporates the pricing report from [#382](https://github.com/SaladDay/cc-switch-cli/pull/382).
- **Codex / Official Subscription Queries**: Align subscription-query behavior across CLI and TUI while preserving explicit user settings. Addresses [#388](https://github.com/SaladDay/cc-switch-cli/issues/388).
- **Configuration / Permissions**: Stop attempting automatic permission repair during ordinary startup and validation.

### Fixed

- **Codex / Fork-heavy Import Performance**: Cache one parsed parent-rollout snapshot per file instead of reparsing it for every child cutoff. The release benchmark improved the 20-child case from 2.14 seconds to 51 milliseconds (41.7×). Includes [#384](https://github.com/SaladDay/cc-switch-cli/pull/384).
- **TLS / Native Trust Stores**: Trust operating-system certificate roots with bundled WebPKI roots as a portable fallback, and reuse proxy HTTP clients. Fixes [#379](https://github.com/SaladDay/cc-switch-cli/issues/379).
- **Codex / Active Provider Resolution**: Resolve the active `base_url` from the selected provider instead of matching commented or inactive entries, and refresh auth data during forced provider sync. Fixes [#376](https://github.com/SaladDay/cc-switch-cli/issues/376).
- **Usage / Zhipu Quota Windows**: Classify hour, day, week, and month quota windows from the provider response instead of labeling every window as five-hour usage. Fixes [#375](https://github.com/SaladDay/cc-switch-cli/issues/375) and incorporates [#381](https://github.com/SaladDay/cc-switch-cli/pull/381).
- **WebDAV / Collection URLs**: Preserve trailing collection slashes during normalization and synchronization.
- **TUI / Reliability and Layout**: Avoid a lazy-i18n settings deadlock, deduplicate action hints and empty-state actions, keep session titles readable in narrow layouts, and prevent background refreshes from stalling the event loop.

### Upgrade notes

- **Upgrade recommended for everyone.** This release touches provider compatibility, session history, usage reporting, MCP authentication, TLS, and TUI responsiveness; all users should update even if they do not use the new dashboard.
- The database schema remains at v16. Existing v5.9.x databases do not require a new schema migration.
- Home usage auto-sync defaults to enabled and can be disabled in Settings.

### Thanks

Thank you to everyone who filed an issue, shared diagnostics, tested edge cases, or opened a pull request during this release cycle:

- Reports and requests: [@Forget-Remember](https://github.com/Forget-Remember) ([#369](https://github.com/SaladDay/cc-switch-cli/issues/369)), [@maxwell-feng](https://github.com/maxwell-feng) ([#370](https://github.com/SaladDay/cc-switch-cli/issues/370), [#371](https://github.com/SaladDay/cc-switch-cli/issues/371)), [@edabchann](https://github.com/edabchann) ([#372](https://github.com/SaladDay/cc-switch-cli/issues/372)), [@CottonCandy2k](https://github.com/CottonCandy2k) ([#373](https://github.com/SaladDay/cc-switch-cli/issues/373)), [@genmlite](https://github.com/genmlite) ([#374](https://github.com/SaladDay/cc-switch-cli/issues/374)), [@wbbo](https://github.com/wbbo) ([#375](https://github.com/SaladDay/cc-switch-cli/issues/375)), [@mingzhao2019](https://github.com/mingzhao2019) ([#376](https://github.com/SaladDay/cc-switch-cli/issues/376)), [@Bjorne1](https://github.com/Bjorne1) ([#377](https://github.com/SaladDay/cc-switch-cli/issues/377)), [@lilinjie2](https://github.com/lilinjie2) ([#378](https://github.com/SaladDay/cc-switch-cli/issues/378)), and [@Cyclonekid](https://github.com/Cyclonekid) ([#379](https://github.com/SaladDay/cc-switch-cli/issues/379)).
- More reports and requests: [@totoCZ](https://github.com/totoCZ) ([#383](https://github.com/SaladDay/cc-switch-cli/issues/383)), [@xjr353171020](https://github.com/xjr353171020) ([#385](https://github.com/SaladDay/cc-switch-cli/issues/385)), [@Haosonn](https://github.com/Haosonn) ([#387](https://github.com/SaladDay/cc-switch-cli/issues/387)), [@Kurayuri](https://github.com/Kurayuri) ([#388](https://github.com/SaladDay/cc-switch-cli/issues/388)), [@Autsunset](https://github.com/Autsunset) ([#389](https://github.com/SaladDay/cc-switch-cli/issues/389)), [@wildoranges](https://github.com/wildoranges) ([#390](https://github.com/SaladDay/cc-switch-cli/issues/390)), [@Huasushis](https://github.com/Huasushis) ([#391](https://github.com/SaladDay/cc-switch-cli/issues/391)), and [@Aestas16](https://github.com/Aestas16) ([#392](https://github.com/SaladDay/cc-switch-cli/issues/392)).
- Pull requests and code proposals: [@wbbo](https://github.com/wbbo) ([#381](https://github.com/SaladDay/cc-switch-cli/pull/381)) and [@octo-patch](https://github.com/octo-patch) ([#382](https://github.com/SaladDay/cc-switch-cli/pull/382)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and all upstream CC-Switch contributors whose provider, authentication, pricing, and session behavior helped shape this release.

Some reports above remain open or are still being investigated; acknowledgement here does not mark them as fixed.

## [5.9.3] - 2026-07-24

### Added

- **Providers / Full URL Mode**: Press `f` on the Claude or Codex API URL field to use the exact upstream request URL through the local proxy. The form shows an inline `Full URL` indicator and warns when the proxy is required. Includes [#360](https://github.com/SaladDay/cc-switch-cli/pull/360).
- **Codex / Prompt Cache Routing**: Add Auto, Enabled, and Disabled controls for `prompt_cache_key` when the proxy converts Responses requests to Chat Completions. Auto mode sends the key only to known-compatible upstreams. Includes [#361](https://github.com/SaladDay/cc-switch-cli/pull/361).
- **Codex Desktop / Remote Projects**: Add a setting that preserves an existing official ChatGPT login while third-party providers or proxy takeover use a key from `config.toml`. The proxy now serves the active managed model catalog at `/models` and `/v1/models`, and the TUI prompts users to restart Codex or reconnect an SSH project after switching. Addresses [#364](https://github.com/SaladDay/cc-switch-cli/issues/364).

### Changed

- **CLI / Per-Terminal Launches**: Document `cc-switch start claude|codex <provider>` and the TUI `o` shortcut for launching one session with a provider without changing the global selection. Addresses [#363](https://github.com/SaladDay/cc-switch-cli/issues/363).
- **Database / Upstream Compatibility**: Advance the local database to schema v16, including upstream-compatible fields and the Codex usage rebuild migration. Addresses [#366](https://github.com/SaladDay/cc-switch-cli/issues/366).

### Fixed

- **Usage / Codex Forks**: Align the Codex session importer with upstream parent-rollout token-prefix matching, so copied history in forked and subagent sessions is not counted again. Session imports are serialized and emit one refresh notification per cycle.

### Upgrade notes

- Schema v16 rebuilds only `codex_session` usage from source JSONL after making the normal pre-migration backup. History whose source log was already deleted cannot be reconstructed.
- Forks whose parent rollout is missing are deferred instead of guessed; restoring the parent log and using the Usage page's Codex rebuild action imports them later.
- Existing proxy-source rows are intentionally left untouched.

### Thanks

Thanks to everyone who filed an issue, shared diagnostics, or contributed code during this release cycle:

- PRs: [@kingxzq](https://github.com/kingxzq) ([#360](https://github.com/SaladDay/cc-switch-cli/pull/360)) and [@bigshezhang](https://github.com/bigshezhang) ([#361](https://github.com/SaladDay/cc-switch-cli/pull/361)).
- Reports and workflow feedback: [@ymj68520](https://github.com/ymj68520) ([#362](https://github.com/SaladDay/cc-switch-cli/issues/362)), [@limm-max](https://github.com/limm-max) ([#363](https://github.com/SaladDay/cc-switch-cli/issues/363)), [@LawrentChen](https://github.com/LawrentChen) ([#364](https://github.com/SaladDay/cc-switch-cli/issues/364)), [@moetayuko](https://github.com/moetayuko) ([#366](https://github.com/SaladDay/cc-switch-cli/issues/366)), [@gabornju](https://github.com/gabornju) ([#367](https://github.com/SaladDay/cc-switch-cli/issues/367)), and [@genmlite](https://github.com/genmlite) ([#368](https://github.com/SaladDay/cc-switch-cli/issues/368)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and the upstream contributors whose behavior was adapted here, especially [@yovinchen](https://github.com/yovinchen) for full URL routing, [@codeasier](https://github.com/codeasier) for Codex OAuth preservation, and [@CSberlin](https://github.com/CSberlin) for the Codex model reachability endpoint.

## [5.9.2] - 2026-07-18

### Added

- **Sync / S3**: Add S3-compatible cloud sync, including endpoint, region, bucket, credentials, path-style access, encrypted uploads, conflict checks, and TUI/CLI configuration. Implements [#267](https://github.com/SaladDay/cc-switch-cli/issues/267).
- **TUI / External Editor**: Add an external-editor setting that lists editors already installed on the machine and lets the user choose one explicitly.
- **Claude / Model Mapping**: Add dedicated 1M-context controls for Sonnet and Opus while keeping the existing `[1M]` storage format. Implements [#332](https://github.com/SaladDay/cc-switch-cli/issues/332).
- **Sessions / Codex Titles**: Show renamed Codex thread titles in session history.

### Changed

- **Proxy / Failover**: Align provider commit, retry, and takeover behavior with upstream, and streamline the TUI queue workflow. Implements [#252](https://github.com/SaladDay/cc-switch-cli/issues/252).
- **TUI / Interaction**: Use Enter consistently for form toggles and edits, simplify persistent key hints, group settings and configuration actions with compact dividers, and improve manual usage refresh feedback.

### Fixed

- **Codex / Session History**: Use the stable `custom` provider bucket for managed third-party providers, migrate legacy history and saved templates, and keep official unified-session routing live-only. Live writes, backfill, takeover backups, failover caches, restore paths, MCP projection, and upgrade recovery now follow upstream semantics without changing the database schema. Fixes [#353](https://github.com/SaladDay/cc-switch-cli/issues/353) and includes [#359](https://github.com/SaladDay/cc-switch-cli/pull/359).
- **Proxy / Streaming**: Ignore an empty `reasoning_content` field exactly as upstream does, preventing DeepSeek-compatible streams from alternating thinking and text blocks for every token. Fixes [#336](https://github.com/SaladDay/cc-switch-cli/issues/336).
- **Providers / Takeover Editing**: Update the active takeover backup when a provider is edited so the editor and live application configuration no longer diverge. Fixes [#357](https://github.com/SaladDay/cc-switch-cli/issues/357).
- **MCP / Validation**: Reject duplicate server IDs during creation instead of silently replacing an existing entry.

### Thanks

Thanks to everyone who reported an issue, shared diagnostics, joined a design discussion, or submitted a PR during this release cycle:

- Direct reports and requests: [@1753135250](https://github.com/1753135250) ([#252](https://github.com/SaladDay/cc-switch-cli/issues/252)), [@czyt](https://github.com/czyt) ([#267](https://github.com/SaladDay/cc-switch-cli/issues/267)), [@shaoyucheng](https://github.com/shaoyucheng) ([#332](https://github.com/SaladDay/cc-switch-cli/issues/332)), [@ChengguanYu](https://github.com/ChengguanYu) and [@EMinsight](https://github.com/EMinsight) ([#336](https://github.com/SaladDay/cc-switch-cli/issues/336)), [@palering](https://github.com/palering) ([#353](https://github.com/SaladDay/cc-switch-cli/issues/353)), and [@KortanZ](https://github.com/KortanZ) ([#357](https://github.com/SaladDay/cc-switch-cli/issues/357)).
- PRs and proposals: [@fjh1997](https://github.com/fjh1997) ([#359](https://github.com/SaladDay/cc-switch-cli/pull/359)), [@mydelren](https://github.com/mydelren) ([#339](https://github.com/SaladDay/cc-switch-cli/pull/339)), [@lao-der](https://github.com/lao-der) ([#341](https://github.com/SaladDay/cc-switch-cli/pull/341)), [@coder-movers](https://github.com/coder-movers) ([#348](https://github.com/SaladDay/cc-switch-cli/pull/348)), and [@binyangzhu000-sudo](https://github.com/binyangzhu000-sudo) ([#354](https://github.com/SaladDay/cc-switch-cli/pull/354)).
- Community questions and workflow feedback: [@Noodle05](https://github.com/Noodle05) ([#253](https://github.com/SaladDay/cc-switch-cli/issues/253)), [@mattmok](https://github.com/mattmok) ([#331](https://github.com/SaladDay/cc-switch-cli/issues/331)), [@lsg328](https://github.com/lsg328) ([#352](https://github.com/SaladDay/cc-switch-cli/issues/352)), [@quinnxiao](https://github.com/quinnxiao) ([#355](https://github.com/SaladDay/cc-switch-cli/issues/355)), [@potoo0](https://github.com/potoo0) ([#356](https://github.com/SaladDay/cc-switch-cli/issues/356)), and [@dividduang](https://github.com/dividduang) ([#358](https://github.com/SaladDay/cc-switch-cli/issues/358)).
- Upstream credit: [@farion1231](https://github.com/farion1231) and the upstream contributors whose work was adapted here, especially [@AdJIa](https://github.com/AdJIa) for the original [streaming fix](https://github.com/farion1231/cc-switch/pull/4869) and [@keithyt06](https://github.com/keithyt06) for the S3 sync foundation.

## [5.9.1] - 2026-07-15

### Added

- **Proxy / Request Overrides**: Add provider-level User-Agent, header, and JSON body overrides. Overrides run after protocol transforms, reject protected transport/auth headers, and let OpenAI Responses providers set fields such as `store: false`. Fixes [#304](https://github.com/SaladDay/cc-switch-cli/issues/304) and [#335](https://github.com/SaladDay/cc-switch-cli/issues/335).
- **TUI / Inline Editing**: Edit provider, MCP, prompt, and configuration values in place instead of opening a second modal. Long values stay bounded to the terminal, secrets remain visible while editing, and disabled rows no longer carry an extra status marker.
- **Sessions / Project Scope**: Filter session history by project directory, keep the selected scope while paging and searching, and place unknown projects after named projects. Implements [#350](https://github.com/SaladDay/cc-switch-cli/issues/350).

### Changed

- **Database / Upstream Compatibility**: Move to schema v13 token semantics so cached input, cache reads, and cache writes remain consistent across proxy logs, rollups, backups, imports, and WebDAV sync. Implements [#346](https://github.com/SaladDay/cc-switch-cli/issues/346).
- **TUI / Form Controls**: Keep secondary navigation keys in help instead of the persistent key bar, remove redundant apply-and-move shortcuts, and simplify long-value rendering across provider and configuration forms.

### Fixed

- **Codex / Tool Calls**: Preserve custom tool metadata, cached tool-call fields, streamed call IDs, and the order of parallel calls when routing between Responses and Chat Completions. This prevents later deltas from overwriting an accumulated tool call and addresses [#340](https://github.com/SaladDay/cc-switch-cli/issues/340) and the investigation in [#341](https://github.com/SaladDay/cc-switch-cli/pull/341).
- **TUI / Version Checks**: Run local application discovery and version checks in background workers, so a slow or missing Hermes installation no longer delays the first TUI frame. Addresses [#344](https://github.com/SaladDay/cc-switch-cli/issues/344).
- **Usage / Codex**: Add GPT-5.6 Sol/Terra/Luna pricing and aliases, backfill existing zero-cost rows, keep Token/Request trends visible when Cost is zero, and show unavailable Codex/Gemini cache-write data as `N/A` instead of a real zero.
- **Database / Startup Backups**: Remove the backup throttle from startup and migration paths while retaining rotating, integrity-checked safety backups.

### Performance

- **TUI / Long Lists**: Replace eager session and usage list materialization with bounded paging; session scans and searches use disk-backed manifests. Reaching the end now waits for an explicit next-page action, so fast wheel scrolling cannot trap the event loop on large histories.

### Thanks

Thanks to everyone who filed an issue, shared diagnostics, or submitted a PR during this release cycle:

- Code and release work: [@SaladDay](https://github.com/SaladDay)
- Reports and requests: [@HasonHuang](https://github.com/HasonHuang) ([#304](https://github.com/SaladDay/cc-switch-cli/issues/304)), [@meichuanyi](https://github.com/meichuanyi) ([#312](https://github.com/SaladDay/cc-switch-cli/issues/312)), [@leetomlee123](https://github.com/leetomlee123) ([#313](https://github.com/SaladDay/cc-switch-cli/issues/313)), [@Liam0205](https://github.com/Liam0205) ([#335](https://github.com/SaladDay/cc-switch-cli/issues/335)), [@ChengguanYu](https://github.com/ChengguanYu) ([#336](https://github.com/SaladDay/cc-switch-cli/issues/336)), [@mydelren](https://github.com/mydelren) ([#338](https://github.com/SaladDay/cc-switch-cli/issues/338)), [@TuRan-H](https://github.com/TuRan-H) ([#340](https://github.com/SaladDay/cc-switch-cli/issues/340)), [@lonelymeko](https://github.com/lonelymeko) ([#342](https://github.com/SaladDay/cc-switch-cli/issues/342)), [@lilinjie2](https://github.com/lilinjie2) ([#343](https://github.com/SaladDay/cc-switch-cli/issues/343)), [@yycyyyc321](https://github.com/yycyyyc321) ([#344](https://github.com/SaladDay/cc-switch-cli/issues/344)), [@sirnple](https://github.com/sirnple) ([#345](https://github.com/SaladDay/cc-switch-cli/issues/345)), [@nianlee-official](https://github.com/nianlee-official) ([#346](https://github.com/SaladDay/cc-switch-cli/issues/346)), [@coder-movers](https://github.com/coder-movers) ([#347](https://github.com/SaladDay/cc-switch-cli/issues/347)), [@bxhzzx](https://github.com/bxhzzx) ([#350](https://github.com/SaladDay/cc-switch-cli/issues/350)), and [@Molly12123254](https://github.com/Molly12123254) ([#351](https://github.com/SaladDay/cc-switch-cli/issues/351)).
- PR submissions and patch proposals (not merged into this release): [@felinae98](https://github.com/felinae98) ([#337](https://github.com/SaladDay/cc-switch-cli/pull/337)), [@mydelren](https://github.com/mydelren) ([#339](https://github.com/SaladDay/cc-switch-cli/pull/339)), [@lao-der](https://github.com/lao-der) ([#341](https://github.com/SaladDay/cc-switch-cli/pull/341)), and [@coder-movers](https://github.com/coder-movers) ([#348](https://github.com/SaladDay/cc-switch-cli/pull/348)).
- Thanks [@farion1231](https://github.com/farion1231) for the upstream schema-v13 migration and GPT-5.6 usage-pricing work adapted in this release.

## [5.9.0] - 2026-07-08

### Added

- **TUI / Session Search**: Add full-content deep search that matches inside every session (not just titles) and an all-providers session view. [#324](https://github.com/SaladDay/cc-switch-cli/pull/324)
- **TUI / Light Theme**: Add a light color theme with a Settings toggle and terminal-background auto-detection, including a pinned ansi256 degradation for terminals without truecolor.
- **TUI / Icons**: Add an icon-mode fallback so emoji never break border alignment on terminals that render them double-width or blank, plus a Settings › Icons row to switch icon mode (emoji / ASCII).
- **TUI / Navigation**: Add breadcrumb titles on sub-pages, keep page key bars visible while the nav pane has focus, and show guidance on empty MCP / prompt / skill lists.
- **TUI / Import Progress**: Show live progress while session usage imports and fill the sessions list progressively during a full scan, instead of blocking on the first paint.
- **Proxy / Logging**: Add trace-level logging for JSONL resume decisions, sidecar-cache revalidation, and fallbacks so silent degradations in the session/usage importer are observable.

### Changed

- **TUI / Internals**: Migrate the Providers, MCP, Prompts, Skills, Usage, and Sessions pages onto a shared keymap registry and shared page/overlay frames, so key bindings, help sheets, breadcrumb titles, and body padding stay consistent across screens. The help sheet is now generated from the keymap, so it can no longer drift from the actual page bindings.

### Fixed

- **Proxy / Streaming (GLM, empty choices)**: Tolerate an explicitly empty `choices` array in both the OpenAI→Anthropic and Codex Chat→Responses transforms instead of failing the whole request with a 502 "Empty choices array" — NVIDIA NIM's `z-ai/glm-5.2` intermittently returns a usage-only body with `choices: []`. A missing `choices` field is still rejected. Fixes [#325](https://github.com/SaladDay/cc-switch-cli/issues/325).
- **Proxy / Streaming (framing + usage)**: OpenAI-compatible Claude `/v1/messages` streaming now parses CRLF-delimited and split-multibyte SSE frames via the shared SSE helpers, injects `stream_options.include_usage` and folds in the trailing usage-only chunk so token counts are no longer all-zero, and records only the first `finish_reason` so a later chunk cannot downgrade `tool_use` to `end_turn`. This also stops the segmented-output / repeating-request loop seen against reverse-engineered GLM endpoints. Fixes [#323](https://github.com/SaladDay/cc-switch-cli/issues/323) and [#326](https://github.com/SaladDay/cc-switch-cli/issues/326).
- **Proxy / Billing**: Report fresh (cache-subtracted) `input_tokens` in every Claude-billed transform so cached tokens are no longer billed twice once streaming usage is forwarded correctly. [#323](https://github.com/SaladDay/cc-switch-cli/issues/323)
- **Proxy / OpenCode Auth**: Derive the Claude auth strategy from the env var name (`ANTHROPIC_AUTH_TOKEN` → `Authorization: Bearer`, `ANTHROPIC_API_KEY` → `x-api-key`) and stop emitting both headers, which broke strict Anthropic-protocol endpoints such as OpenCode Go (`opencode.ai/zen/go`) with a 401. Fixes [#330](https://github.com/SaladDay/cc-switch-cli/issues/330) and [#329](https://github.com/SaladDay/cc-switch-cli/issues/329).
- **Codex / Auth**: Stop non-official (API-key) Codex providers from inheriting a stray ChatGPT OAuth login from `~/.codex/auth.json`. The pollution left switching to a third-party provider authenticating via OAuth against the wrong endpoint; providers are now reduced to key-only auth at every capture/write path, and already-polluted databases are auto-repaired. Fixes [#328](https://github.com/SaladDay/cc-switch-cli/issues/328).
- **Codex / Deeplink**: Restore the provider `name` field (and correct the `requires_openai_auth` / reasoning fields) in deeplink-imported Codex config, which Codex otherwise refused to load with "provider name must not be empty". Fixes [#333](https://github.com/SaladDay/cc-switch-cli/issues/333).
- **Database / Growth**: Enable `auto_vacuum=INCREMENTAL` on the local `cc-switch.db` (new databases, plus a one-time migrating `VACUUM` with a safety backup for existing `NONE` databases) so pruned proxy-log pages are returned to the OS instead of growing the file without bound (~1.1GB reported), and preserve the pragma across SQL import / WebDAV download. This also un-hangs WebDAV downloads that were copying the whole bloated file. Fixes [#327](https://github.com/SaladDay/cc-switch-cli/issues/327).
- **TUI / Session Deletes**: Purge deleted sessions from the scan cache (by session id, on both TUI and CLI deletes) and tombstone them against in-flight scans, so a deleted session no longer reappears in the list. Related to [#321](https://github.com/SaladDay/cc-switch-cli/issues/321).
- **Sessions / Usage Correctness**: Harden the incremental importer — verify file identity by inode before a byte-offset resume, re-check files whose incomplete tail may complete in place, resolve `created_at` at parse time rather than at deferred write, count `OR IGNORE` conflicts as skipped rather than imported, and converge on files whose final line never gets a trailing newline.

### Performance

- **Sessions / Usage Scan**: Replace the full re-scan on every launch with a sidecar metadata cache and a byte-offset resume driver, batch session-log imports into per-file transactions on a dedicated import connection, reuse compiled dedup statements, and set `PRAGMA synchronous=NORMAL` for the bulk import cycle. The sessions list is now painted stale-while-revalidate, so large histories (first scans previously ran for over two minutes and blocked startup) load immediately and subsequent syncs stay incremental.

### Thanks

Thanks to everyone who helped land this release:

- Code & PRs: [@fjh1997](https://github.com/fjh1997) (full-content session search), [@SaladDay](https://github.com/SaladDay)
- Reports & diagnosis: [@moonjoke001](https://github.com/moonjoke001) (GLM empty-choices 502), [@abcabc0330](https://github.com/abcabc0330) (OpenAI→Anthropic streaming usage), [@leetomlee123](https://github.com/leetomlee123) (GLM/codebuddy segmented streaming + retry loop), [@jiangxianfengge](https://github.com/jiangxianfengge) (OpenCode 401 auth), [@nianzhibai](https://github.com/nianzhibai) (Codex third-party OAuth pollution), [@keepanote](https://github.com/keepanote) (DB growth / WebDAV download hang), [@unive3sal](https://github.com/unive3sal) (Codex deeplink provider name), [@Jerry-Hunger](https://github.com/Jerry-Hunger) (deleted agent sessions lingering), [@kiwiflydream](https://github.com/kiwiflydream)
- Thanks [@farion1231](https://github.com/farion1231) for the upstream cc-switch fixes this release ports — empty-choices tolerance, SSE framing, streaming usage/billing parity, the auth-strategy header fix, the Codex OAuth and deeplink-config fixes, and incremental `auto_vacuum`.
- Thanks to every contributor who reported issues, tested the TUI/proxy changes, reviewed behavior, or helped diagnose problems.

## [5.8.7] - 2026-07-02

### Added

- **Providers / Sponsors**: Add the Qiniu (七牛云 AI) and Fenno.ai sponsor presets across the supported apps (Claude, Codex, Gemini/OpenCode/OpenClaw/Hermes as applicable), wired into both the flag-driven CLI (`provider add --template qiniu|fenno`) and the TUI add-provider form.
- **CLI / Provider Add**: Make `provider add` fully non-interactive and flag-driven (`--name`, `--id`, `--base-url`, `--api-key`, `--model`, `--config`/`--config-file`, `--api-format`, `--common-config`, `--account-id`, and more). Interactive add now lives only in the TUI.
- **TUI / Claude Quick Config**: Collapse the Claude quick toggles into a "快捷配置菜单" sub-page with hide-AI-attribution, Teammates 模式 (`CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS`), 启用 Tool Search (`ENABLE_TOOL_SEARCH`), and 禁用自动升级 (`DISABLE_AUTOUPDATER`) toggles.
- **TUI / Codex Quick Config**: Add a Codex "快捷配置菜单" sub-page with 启用 Goal mode (`[features] goals`) and 启用远程压缩 toggles, both written via format-preserving `toml_edit`.
- **TUI / Claude Advanced Options**: Add an always-visible advanced-options section with a 默认兜底模型 (`ANTHROPIC_MODEL`) row, a relabeled 模型映射 sub-page limited to the four role models, and per-row help.
- **Codex / Provider Form**: Decouple the upstream format (Chat Completions vs native Responses) from model mapping and reasoning, add a working native Responses model catalog, and edit the model-mapping catalog inline.

### Changed

- **TUI / Provider List**: Remove the separate provider detail view; Enter now opens the edit form directly (respecting read-only).
- **Providers / Sponsor Order**: Reorder sponsor presets — Cubence now appears before PackyCode, and RunAPI sits right after Fenno.ai — across the README sponsor tables and the provider-add chip lists.

### Fixed

- **Proxy / Streaming**: Emit a spec-complete `message_start` snapshot (`content: []`, `stop_reason: null`, `stop_sequence: null`) across all six transform paths (OpenAI Chat, OpenAI Responses, Gemini). Omitting these fields crashed the official `@anthropic-ai/sdk` stream accumulator, forcing clients into per-turn non-streaming fallback (double billing) or silently terminating agent sessions mid-task. [#320](https://github.com/SaladDay/cc-switch-cli/pull/320)
- **TUI / Terminal Colors**: Prefer Ansi256 for a bare `TERM=xterm` with no truecolor signal (e.g. Xshell 8), so terminals that do not reliably support 24-bit color no longer render wrong colors. `xterm-256color`, explicit `COLORTERM=truecolor`/`24bit`, and the `CC_SWITCH_COLOR_MODE` override stay on the truecolor path. Fixes [#314](https://github.com/SaladDay/cc-switch-cli/issues/314) and [#60](https://github.com/SaladDay/cc-switch-cli/issues/60). [#319](https://github.com/SaladDay/cc-switch-cli/pull/319)
- **TUI / Provider Form**: Restrict `Ctrl+S` save to the outermost form page (sub-pages no longer submit early), replace confusing "open" value cells with an "按 Enter 打开…" help hint, and place the Codex 快捷配置菜单 below the common-config controls to match the Claude layout.

### Thanks

Thanks to everyone who helped land this release:

- Code & PRs: [@lishuceo](https://github.com/lishuceo) (proxy streaming `message_start` fix), [@mvanhorn](https://github.com/mvanhorn) (terminal color detection), [@SaladDay](https://github.com/SaladDay)
- Reports & diagnosis: [@QQuan930](https://github.com/QQuan930), [@zenpuhls](https://github.com/zenpuhls) (TUI display corruption on remote terminals), [@leetomlee123](https://github.com/leetomlee123) (intermittent mid-session drops)
- Thanks [@farion1231](https://github.com/farion1231) for the upstream cc-switch direction that the Claude/Codex quick-config, advanced-options, and provider-form reworks follow.
- Thanks Qiniu (七牛云 AI) and Fenno.ai for sponsoring the project.
- Thanks to every contributor who reported issues, tested the TUI/proxy changes, reviewed behavior, or helped diagnose problems.

## [5.8.6] - 2026-06-29

### Added

- **Skills / Marketplace**: Add upstream-aligned skill marketplace discovery, including repository discovery with disk caching, `skills.sh` search, install-state detection, CLI market search, and TUI source switching.
- **Providers / CLI**: Allow provider selection by name in `cc-switch use` and provider switch flows. [#317](https://github.com/SaladDay/cc-switch-cli/pull/317)
- **Environment Check**: Improve local environment diagnostics with clearer tool status details.
- **TUI / App Switching**: Support Chinese bracket keys for app switching.

### Fixed

- **Proxy / Managed Sessions**: Avoid per-app port collisions on the default proxy port by falling back safely when a worker port is already in use. Fixes [#290](https://github.com/SaladDay/cc-switch-cli/issues/290). [#305](https://github.com/SaladDay/cc-switch-cli/pull/305)
- **TUI / Proxy**: Refresh the home-page proxy snapshot asynchronously so switching between proxy and non-proxy apps stays responsive.

### Performance

- **TUI / Startup**: Pre-seed lightweight app snapshots, defer usage/pricing aggregation, managed-auth status, and session-usage sync until needed, and keep large session lists responsive.
- **Session Usage**: Batch Claude session sync-state lookups to avoid thousands of per-file database queries on large histories.

### Thanks

Thanks to everyone who helped land this release:

- Code & PRs: [@mvanhorn](https://github.com/mvanhorn), [@SaladDay](https://github.com/SaladDay)
- Reports, feature requests & diagnosis: [@fangyuan99](https://github.com/fangyuan99), [@Orangee511](https://github.com/Orangee511), [@Jony1211-lab](https://github.com/Jony1211-lab), [@QQuan930](https://github.com/QQuan930), [@leetomlee123](https://github.com/leetomlee123), [@meichuanyi](https://github.com/meichuanyi), [@shijunti19](https://github.com/shijunti19), [@HasonHuang](https://github.com/HasonHuang), [@zenpuhls](https://github.com/zenpuhls), [@sakuralost](https://github.com/sakuralost), [@jackjie330](https://github.com/jackjie330)
- Thanks to every contributor who reported issues, tested the TUI/proxy changes, reviewed behavior, or helped diagnose performance problems.

## [5.8.5] - 2026-06-25

### Changed

- **Provider / Live Config**: Reworked how provider switching writes the live config. The on-switch config merge added in 5.8.4 is gone — switching now writes the selected provider's config directly and no longer pops "Live configuration conflicts" prompts on a normal switch. Shared, non-provider settings (Claude `hooks` / `permissions` / `statusLine`, Codex shared TOML tables, Gemini proxy env) are carried through the common-config snippet instead of a per-switch merge. Codex `auth.json` keeps its preserve/write/delete handling so switching to a third-party provider no longer clobbers a ChatGPT login cache, and Gemini `settings.json` keeps user `mcpServers`.

### Added

- **Provider / Common Config**: Auto-seed common config snippets from existing live files on first setup for Claude, Codex, and Gemini, so shared settings carry across provider switches out of the box. Skipped once a snippet exists or has been explicitly cleared. [#276](https://github.com/SaladDay/cc-switch-cli/pull/276)
- **Deeplink**: Add the `deeplink` command to import providers, MCP servers, prompts, and skills via `ccswitch://v1/import?...`. [#226](https://github.com/SaladDay/cc-switch-cli/pull/226)
- **Codex / TUI**: Add a unified Codex session history setting.

### Fixed

- **Provider / Codex**: Fix config corruption when switching Codex providers, where the previous provider's API URL/key leaked into the newly selected provider's config. Fixes [#303](https://github.com/SaladDay/cc-switch-cli/issues/303), and the spurious "Live configuration conflicts" prompt on a normal switch. Fixes [#287](https://github.com/SaladDay/cc-switch-cli/issues/287).
- **Provider / Claude**: Stop CC-Switch internal-only fields (`api_format` and friends) from leaking into Claude Code's live `settings.json`.
- **Proxy / Takeover**: Refresh the takeover backup on hot-switch. [#295](https://github.com/SaladDay/cc-switch-cli/pull/295)
- **Stream Check / Codex**: Probe Codex chat providers by reachability. [#288](https://github.com/SaladDay/cc-switch-cli/pull/288)

### Docs

- **Proxy**: Document the Windows managed-session limitation. [#299](https://github.com/SaladDay/cc-switch-cli/pull/299)

### Performance

- **TUI**: Show the shell before the full data refresh, and move session usage sync off TUI startup for a faster launch.

### Thanks

Thanks to everyone who helped land this release:

- Code & PRs: [@jiawei666](https://github.com/jiawei666), [@LeonardoTan19](https://github.com/LeonardoTan19), [@hutiefang76](https://github.com/hutiefang76), [@unive3sal](https://github.com/unive3sal), [@louisneal](https://github.com/louisneal)
- Reports & diagnosis behind the provider-switch rework: [@Mang30](https://github.com/Mang30), [@zhongwangninja](https://github.com/zhongwangninja), [@KiBlazer](https://github.com/KiBlazer), [@zj1123581321](https://github.com/zj1123581321), [@xyooz](https://github.com/xyooz), [@louisneal](https://github.com/louisneal)

## [5.8.4] - 2026-06-19

### Added

- **Providers / ClaudeAPI**: Add the ClaudeAPI sponsor preset, logo, and README sponsor copy, with a Claude-only base URL preset at `https://gw.claudeapi.com`.
- **Codex / Sessions**: Add the upstream-aligned unified Codex session history toggle. When enabled, official Codex subscription sessions can share the `custom` provider bucket with third-party providers, with backup-backed migration and restore support. The setting remains off by default.

### Changed

- **Provider / Live Config**: Merge live provider config updates safely instead of overwriting unrelated local changes, preserving app-specific semantics across Claude, Codex, Gemini, OpenCode, Hermes, and OpenClaw. [#283](https://github.com/SaladDay/cc-switch-cli/pull/283)
- **OpenCode / Providers**: Preserve and edit provider-level `modalities`, including image-capable provider config blocks. Fixes [#241](https://github.com/SaladDay/cc-switch-cli/issues/241). [#285](https://github.com/SaladDay/cc-switch-cli/pull/285)
- **TUI / Proxy Settings**: Align proxy listen-port editing with active workers so app-specific ports can be changed while other app proxy workers are running. [#270](https://github.com/SaladDay/cc-switch-cli/pull/270)

### Fixed

- **Auth / Codex OAuth**: Run `cc-switch auth login` polling sleeps inside the Tokio runtime, fixing the `there is no reactor running` panic while waiting for device authorization. Fixes [#271](https://github.com/SaladDay/cc-switch-cli/issues/271).
- **Proxy / OpenAI Compatibility**: Strip unsupported `cache_control` fields during Anthropic-to-OpenAI conversion, omit `tool_choice` when no tools are sent, and handle truncated Codex chat streams without masking incomplete responses. Closes [#257](https://github.com/SaladDay/cc-switch-cli/issues/257). [#262](https://github.com/SaladDay/cc-switch-cli/pull/262)

### Commits (since v5.8.3)

- 9e77dfca Add ClaudeAPI sponsor preset
- 15ba2f1d feat(opencode): preserve and edit provider modalities field (#285)
- e5aaf50a feat(provider): merge live config updates safely (#283)
- c106a11b fix(tui): align proxy listen port editing with active workers (#270)
- caf2b240 fix(proxy): strip cache_control from OpenAI conversion, guard tool_choice, handle truncated streams (#262)
- f661ab1c feat(codex): add unified session history toggle
- 4008b2b9 fix(auth): run Codex login polling sleep in runtime

### Thanks

- Thanks `@mvanhorn` for the OpenCode modalities support in [#285](https://github.com/SaladDay/cc-switch-cli/pull/285).
- Thanks `@unive3sal` for the live config merge work in [#283](https://github.com/SaladDay/cc-switch-cli/pull/283).
- Thanks `@paigeman` for the proxy listen-port TUI alignment in [#270](https://github.com/SaladDay/cc-switch-cli/pull/270).
- Thanks `@thedavidweng` for the proxy OpenAI conversion and truncated-stream fixes in [#262](https://github.com/SaladDay/cc-switch-cli/pull/262).
- Thanks `@pantlive` and `@cjpc222` for reporting and confirming the Codex OAuth login panic in [#271](https://github.com/SaladDay/cc-switch-cli/issues/271).
- Thanks `@farion1231` for the upstream Codex unified-session-history direction this release follows.
- Thanks ClaudeAPI for sponsoring the project, and thanks `@SaladDay` for the sponsor preset integration, upstream alignment work, issue triage, and release coordination.
- Thanks to everyone who reviewed PRs, tested provider/proxy flows, reported edge cases, and helped keep this release window moving.

## [5.8.3] - 2026-06-17

### Changed

- **Database / WebDAV**: Raise the supported SQLite schema to v11 so CLI installs can open and sync databases created by the newer CC Switch line. Fixes [#281](https://github.com/SaladDay/cc-switch-cli/issues/281).
- **Database / Backups**: Tighten file permissions for the cc-switch database and backup files, including migration and recovery paths.
- **Release Notes**: Keep the generated release body focused on assets and update metadata while GitHub renders the contributor list.

### Fixed

- **Database / Migration**: Add the v10 -> v11 migration for `proxy_request_logs.pricing_model` and the expanded `usage_daily_rollups` key with `request_model` and `pricing_model`.
- **WebDAV / Import**: Accept current-schema v11 sync exports instead of treating them as future databases, while still rejecting schemas newer than this build before restore work starts.
- **Usage Logs**: Preserve the request model and pricing model dimensions when usage rows are rolled up or restored from sync snapshots.

### Commits (since v5.8.2)

- f620fd3b Secure cc-switch database and backup file permissions (#221)
- 663174ff chore(release): simplify release notes body

### Thanks

- Thanks `@Lei-fly` for opening [#281](https://github.com/SaladDay/cc-switch-cli/issues/281) and spelling out the v5.8.2 to schema v11 compatibility failure.
- Thanks `@FeiYehua` for the database permission hardening and the schema v11 compatibility work in [#221](https://github.com/SaladDay/cc-switch-cli/pull/221).
- Thanks `@SaladDay` for the release workflow cleanup and release coordination.
- Thanks to every contributor who has worked on CC Switch CLI, reported issues, reviewed changes, tested releases, or helped users diagnose upgrade problems.

## [5.8.2] - 2026-06-11

### Added

- **Providers / RunAPI**: Add a RunAPI sponsor preset for provider creation in the CLI and TUI, with matching README sponsor details.
- **CI / Benchmarks**: Add a benchmark workflow and a blocking release benchmark gate so release tags fail before publishing if key TUI paths regress.
- **Release Notes**: Enable GitHub-generated release notes so published releases show the Contributors section with avatars.

### Changed

- **TUI / Performance**: Improve startup responsiveness, provider refresh, and route-opening paths, with benchmark coverage for the flows that were tuned.
- **Benchmarks / CI**: Stabilize benchmark provider selection, fail-fast behavior, and threshold reporting for release and CI runs.
- **README / Release Metadata**: Refresh the README version badges for 5.8.2.

### Fixed

- **Codex / Reasoning Cache**: Restore cross-turn reasoning context for `custom_tool_call` and `tool_search_call`, matching the existing `function_call` handling and fixing missing reasoning errors from Kimi/Moonshot and DeepSeek. Fixes [#258](https://github.com/SaladDay/cc-switch-cli/issues/258). [#263](https://github.com/SaladDay/cc-switch-cli/pull/263)
- **Codex / Model Catalog**: Write `model_catalog_json` as the relative file name `cc-switch-model-catalog.json`, matching Codex's own catalog references and keeping configs more portable. Fixes [#260](https://github.com/SaladDay/cc-switch-cli/issues/260). [#265](https://github.com/SaladDay/cc-switch-cli/pull/265)
- **Codex / Sessions**: Scan `archived_sessions/` alongside active Codex sessions so archived sessions appear in the TUI and CLI session browser. Fixes [#260](https://github.com/SaladDay/cc-switch-cli/issues/260). [#265](https://github.com/SaladDay/cc-switch-cli/pull/265)
- **Proxy / Daemon**: Preserve daemon worker runtime status when proxy state is refreshed.
- **TUI / Tests**: Isolate header layout tests so UI assertions do not leak state between cases.

### Commits (since v5.8.1)

- 580af34d ci: include generated release contributors
- c5d89ede fix(codex): generalize cross-turn reasoning cache to all tool call types (#263)
- e84e5053 fix(codex): use relative filename for catalog path and include archived sessions (#265)
- 6650f36d Gate releases with blocking benchmarks
- 926994fa Stabilize TUI benchmark provider selection
- 85f0558d Stabilize benchmark CI fail-fast
- ae2d90c8 Add benchmark CI gate
- 94a882d3 Fix header layout test isolation
- 1ecfad44 Optimize TUI route open benchmarks
- 7f8f0010 Optimize TUI provider refresh path
- 7384434c Improve TUI startup responsiveness
- 3d8e7c23 Update RunAPI sponsor readmes
- 635964ca Add RunAPI sponsor preset
- a56057e5 fix(proxy): preserve daemon worker runtime status

### Thanks

- Thanks `@thedavidweng` for reporting and fixing the Codex reasoning-cache gap, the relative model catalog path, and archived-session discovery in PRs [#263](https://github.com/SaladDay/cc-switch-cli/pull/263) and [#265](https://github.com/SaladDay/cc-switch-cli/pull/265).
- Thanks `@SaladDay` for the TUI responsiveness work, benchmark release gate, RunAPI sponsor preset, daemon proxy-status fix, release notes integration, and release coordination.
- Thanks to everyone who tested the 5.8.x line and helped keep the release path tight.

## [5.8.1] - 2026-06-07

### Added

- **Codex / TUI**: Add a managed Codex OAuth accounts page under Settings, with account listing, details, login actions, and a persistent login toast that requires confirmation before cancellation.
- **Codex / DeepSeek**: Add an upstream-aligned DeepSeek Codex preset for CLI and TUI provider creation, including model catalog entries for `deepseek-v4-flash` and `deepseek-v4-pro`, reasoning metadata, icon metadata, and the expected Codex TOML shape. Fixes [#250](https://github.com/SaladDay/cc-switch-cli/issues/250).
- **Providers / TUI**: Add provider badges and detail labels for proxy requirements, localized as `Needs Proxy` / `No Proxy Support` and `需要代理` / `不支持代理`.
- **Docs / Agents**: Add root `AGENTS.md` instructions for Codex and other coding agents.

### Changed

- **TUI / Hot Refresh**: Route fast refreshes through read-only snapshot state so background app-data, usage/pricing, quota, proxy, skills, and OpenClaw provider reads do not silently write or repair persistent state.
- **Docs / README**: Refresh README positioning around dual TUI/CLI workflows, managed ChatGPT/Codex OAuth accounts, session history, token/cost usage statistics, and OpenAI-compatible proxy routing.
- **Docs / Maintenance**: Prune stale design notes, old release-note drafts, and refactor plans from `docs/`, keeping the published changelog mirrored under `docs/CHANGELOG.md`.
- **README / Release Metadata**: Refresh the README version badges for 5.8.1.

### Fixed

- **Codex / Chat Bridge**: Build Codex Responses-to-Chat bridge URLs from the configured provider base URL instead of forcing `/v1`, fixing DeepSeek proxy requests that should go to `/chat/completions`. Fixes [#242](https://github.com/SaladDay/cc-switch-cli/issues/242).
- **Codex / Auth Docs**: Clarify that 5.8.0 introduced managed-account plumbing, while the 5.8.1 TUI account page is the first user-facing Codex OAuth account-management screen.
- **TUI / Snapshot Reads**: Avoid clearing invalid runtime session state, creating default proxy rows, rewriting default cost multipliers, persisting OpenClaw live-only providers, or clearing invalid current-provider settings during snapshot-only refreshes.

### Commits (since v5.8.0)

- 1e835c3d chore: add Codex agent instructions (#249)
- 51871934 chore(docs): prune stale documentation (#248)
- 6624869f fix(codex): add DeepSeek preset and chat bridge base handling (#247)
- 8b0ec1c1 feat(tui): label provider proxy requirements (#246)
- e0f8748d docs: highlight dual TUI and CLI workflows (#245)
- 2d2cdd98 fix(tui): use readonly snapshots for hot refresh (#244)
- 8c208420 feat(tui): add Codex OAuth account manager (#243)
- 386d9f50 docs(release): clarify Codex auth scope

### Thanks

- Thanks `@Noodle05` for reporting the missing DeepSeek Codex model catalog and model-switching gap.
- Thanks `@WangHaoZhe` for the DeepSeek proxy base URL report and reproduction details.
- Thanks `@hui-shao` for the detailed proxy dashboard token-counter investigation; that issue remains open while the daemon status path gets a fuller fix.
- Thanks `@fcying` for the OpenCode modalities request now tracked for a later release.
- Thanks `@SaladDay` for the Codex OAuth TUI, DeepSeek preset, proxy requirement labels, read-only refresh path, documentation cleanup, and release integration.
- Thanks to everyone who opened issues, tested 5.8.0, reviewed PRs, and helped narrow compatibility gaps during this patch cycle.

## [5.8.0] - 2026-06-06

### Added

- **Usage Statistics / TUI**: Add a dedicated Usage Statistics page in the main TUI, with day/month/custom ranges, overview metrics, a trend chart, cache hit-rate display, model/provider/request-log tabs, and non-blocking loading for slow usage and pricing queries. Fixes [#230](https://github.com/SaladDay/cc-switch-cli/issues/230).
- **Model Pricing / TUI**: Add Model Pricing as a child page under Usage Statistics, with recent usage context, inline editing through Enter, deletion support, and cost backfill when pricing becomes available.
- **Usage Analytics / Database**: Add SQL-backed usage aggregation, daily rollups, model pricing storage, request-log cost recovery, and session usage import paths for Claude, Codex, Gemini, and OpenCode.
- **Codex / Local Routing**: Expose Codex local routing configuration in the TUI, including API format metadata, model mapping, model fetching, add/delete/edit support, and upstream-aligned persistence. [#235](https://github.com/SaladDay/cc-switch-cli/pull/235)
- **Codex / Auth**: Improve managed-account plumbing for Codex provider flows, including safer token handling and live model fetching when a provider already carries a managed-auth binding. Full Codex official multi-account management remains tracked separately.
- **Providers / CLI**: Add provider shortcut commands, provider start dry-run support, live config commands, provider quota commands, additive provider-key prompts, provider add templates, editable provider duplication, and one-off model fetching.
- **App Config / CLI**: Add settings commands, config directory open commands, OpenClaw config commands, and provider configuration flows for OpenClaw, Hermes, and OpenCode.
- **Proxy / Protocols**: Add Codex Chat routing, Gemini native protocol conversion, GitHub Copilot provider support, Copilot model normalization, managed Copilot auth, and Copilot request optimization.
- **Sessions / TUI**: Add session message filters and improve session spatial navigation. [#214](https://github.com/SaladDay/cc-switch-cli/pull/214)
- **TUI / Help**: Add contextual help overlays for provider fields, Usage Query, Codex Local Routing, proxy details, and global help. [#237](https://github.com/SaladDay/cc-switch-cli/pull/237)

### Changed

- **TUI / Performance**: Move app-switch data loading and usage/pricing refreshes onto async worker paths, keeping normal app switching responsive while heavy usage SQL and pricing SQL run in the background.
- **Update / Homebrew**: Improve Homebrew update handling and refresh README installation guidance. [#219](https://github.com/SaladDay/cc-switch-cli/pull/219)
- **Tests / CI**: Split unit and integration test loops, isolate filesystem state during parallel tests, and add CI coverage for the expanded test set. [#232](https://github.com/SaladDay/cc-switch-cli/pull/232)
- **README / Release Metadata**: Refresh the README version badges for 5.8.0.

### Fixed

- **Proxy / Read Tool**: Drop empty `pages` arguments from streamed and non-streamed `Read` tool payloads before forwarding them, covering the argument snapshot delta path as well as complete tool calls. [#217](https://github.com/SaladDay/cc-switch-cli/pull/217)
- **Proxy / OpenAI Compatibility**: Inject `stream_options.include_usage` where needed, canonicalize OpenAI tool payloads, preserve merged system cache control, preserve redacted thinking placeholders, and normalize native Anthropic tool-thinking blocks.
- **Proxy / Codex Compatibility**: Align Codex proxy auth preservation, request header guards, encoding handling, upstream chat SSE fallback, provider identity migration, and Responses-to-Chat bridging.
- **Provider Config Preservation**: Preserve Claude API key fields, Codex settings siblings, and Gemini settings siblings when editing or switching providers.
- **Provider Templates**: Align Codex sponsor template `apiFormat` metadata between CLI seeding and the TUI serializer. [#238](https://github.com/SaladDay/cc-switch-cli/pull/238)
- **Database / Usage Logs**: Repair request-log schema state before creating usage indexes so older databases can upgrade cleanly.
- **TUI / Usage**: Tighten usage overview spacing, keep cache hit-rate and trend visuals readable across small terminals, stabilize custom range loading, and remove stale shortcut text from nested usage pages.

### Commits (since v5.7.0)

- 368edb05 test(tui): stabilize pricing key bar assertions
- 1b7410ba Merge remote-tracking branch 'origin/main' into codex/session-usage-sync
- 47b0ecb2 feat(tui): edit model pricing inline
- 0715282a feat(tui): nest pricing under usage
- 36bd7d8b feat(tui): show non-blocking usage loading state
- 55f7ff02 fix(tui): tighten usage overview vertical spacing
- c386572b fix(tui): compact usage overview layout
- 638d7148 fix(tui): tighten usage overview metric spacing
- b5796593 fix(tui): align usage overview and trend chart
- c502710a fix(tui): add secondary usage overview metrics
- 576ab85d fix(tui): simplify usage overview layout
- 6cefa359 fix(tui): refine usage overview visuals
- 171da2ca fix(tui): add custom usage range
- d31538da fix(tui): let usage trend chart fill panel
- 68491936 fix(tui): refine usage overview metrics
- 71f2b092 fix(tui): use tab for usage metric switching
- 8cf94dee refactor(tui): move usage details into tabbed page
- ec1cbd0a perf(tui): load app switch data asynchronously
- 3135877e feat(tui): add contextual help (#237)
- 16edfca8 fix(cli): align codex sponsor template metadata (#238)
- 4aaa4eb0 feat(tui): add usage and pricing dashboards
- fff5a530 test(tui): cover Claude API key field loading (#228)
- dcc673f3 feat(codex): expose local routing config (#168) (#235)
- 999302f7 feat(cli): add provider shortcut and start dry run (#234)
- d819bf23 feat(tui): add session message filters (#214)
- 42bf9a6c fix(tui): improve sessions spatial navigation
- b71eefd3 Fix all failed test cases and add into CI loop (#232)
- 42054ce4 fix(database): repair request log schema before indexes
- 894d27ee feat(cli): edit openclaw lists by position
- b6042257 feat(cli): fetch models from one-off config
- 3a3db081 feat(cli): fetch codex oauth provider models
- 3d4f0848 fix(cli): allow hermes memory from fresh config
- c3f65b20 feat(cli): add update check mode
- d8571132 feat(cli): add config directory open commands
- 9cfbf13e fix(proxy): enable copilot request optimizer
- 929afd0b fix(proxy): align model suffix and read pages handling
- 81e447b6 fix(proxy): canonicalize openai tool payloads
- 408c26f5 fix(proxy): preserve merged system cache control
- 119e81ef fix(proxy): normalize native anthropic tool thinking
- 50a9d976 fix(proxy): resolve copilot protocol format
- 1a03de4c fix(proxy): preserve redacted thinking placeholder
- 079832ff fix(proxy): map anthropic tool choice for chat
- cf837839 fix(proxy): preserve codex chat tool identity
- 48f0b132 fix(provider): preserve claude api key field
- 547e2783 fix(cli): preserve gemini settings siblings
- 3051ef9c fix(cli): preserve codex settings siblings
- c2752a42 feat(cli): prompt claude reasoning model
- 2daa33b1 fix(proxy): align claude managed-account takeover
- 485745a0 feat(cli): configure codex oauth provider binding
- fd4f9270 feat(cli): add claude hide attribution prompt
- c3a905fb feat(cli): add editable provider duplicate
- ded77bb1 fix(cli): guard current hermes remove-from-config
- 4de46595 feat(cli): add usage query custom variable hints
- 3cc3ec60 feat(cli): prompt additive provider keys
- 72fbdc19 feat(cli): add provider add templates
- d463498e feat(proxy): align gemini native protocol conversion
- c35f2caa feat(cli): configure opencode providers
- ecfcac6c feat(cli): configure hermes providers
- f269e637 feat(cli): configure openclaw providers
- b0b83c9f feat(cli): add usage query configuration
- 30675761 feat(cli): add prompt live import commands
- 9929c91b feat(cli): add provider quota command
- 5f1f09dc feat(cli): align mcp and skills app matrices
- 25f74ad4 feat(cli): add provider live config commands
- 3069c2d0 feat(cli): add settings commands
- deb50136 feat(cli): add openclaw config commands
- 93147fd9 feat(cli): add codex oauth account commands
- 2c62e964 feat(cli): add session management commands
- aed72529 Update README for homebrew and Improve Homebrew update handling (#219)
- 31b8b53a fix(codex): align proxy auth preservation semantics
- 9b5ca795 fix(codex): align proxy request header guards
- 99f34ae1 fix(codex): align proxy encoding handling
- 81b7dd40 fix(codex): handle upstream chat sse fallback
- 0c856589 fix(codex): project model catalog for live config
- a7607d28 fix(codex): bridge responses to chat providers
- 43af39af fix(codex): align provider identity migration
- 7f30e018 fix(proxy): handle Read argument snapshot deltas (#217)

### Thanks

- Thanks `@feiyehua` for improving Homebrew update handling and keeping the release install path easier to maintain.
- Thanks `@qingliu` for adding session message filters in the TUI.
- Thanks `@unive3sal` for the test isolation work, CI loop improvements, and continued review around proxy behavior.
- Thanks `@thedavidweng` for covering Claude API key field loading in TUI tests.
- Thanks `@SaladDay` for the Usage Statistics and Model Pricing pages, Codex local routing work, CLI/provider expansion, proxy compatibility fixes, and release integration.
- Thanks to everyone who opened issues, tested prerelease builds, reviewed the TUI changes, and reported compatibility gaps during this cycle.

## [5.7.0] - 2026-05-28

### Added

- **Sessions / TUI**: Add session management to the TUI so saved sessions can be browsed and managed from the terminal interface. [#206](https://github.com/SaladDay/cc-switch-cli/pull/206)
- **Providers / TUI**: Add provider duplication, including localized success feedback and copy-state handling through form rebuilds. [#202](https://github.com/SaladDay/cc-switch-cli/pull/202)
- **Providers / Presets**: Add Cubence sponsor copy, logo, and provider presets across Claude Code, Codex, Gemini, OpenCode, Hermes, and OpenClaw. [#209](https://github.com/SaladDay/cc-switch-cli/pull/209)
- **Proxy / Codex**: Add managed proxy support for Codex.

### Changed

- **Model Picker / TUI**: Improve model filling and restore overlay state after model picker interactions. [#195](https://github.com/SaladDay/cc-switch-cli/pull/195)
- **Docs / Agents**: Add Claude Code agent documentation. [#203](https://github.com/SaladDay/cc-switch-cli/pull/203)
- **Rust / Maintenance**: Clean up dead code warnings by removing unused helpers, trimming unused fields, and marking currently dormant paths explicitly. [#210](https://github.com/SaladDay/cc-switch-cli/pull/210)
- **README / Release Metadata**: Refresh the README version badges for 5.7.0.

### Fixed

- **Proxy / GPT Compatibility**: Sanitize empty `Read` pages from GPT responses before forwarding them through the proxy. [#199](https://github.com/SaladDay/cc-switch-cli/pull/199)
- **TUI / App Detection**: Avoid version checks during app detection, preventing detection from doing unnecessary release lookups.
- **Windows / Build**: Keep Unix daemon-only proxy status mapping out of Windows builds while Windows proxy remains unsupported.

### Commits (since v5.6.1)

- 50f47bc0 chore(rust): clean up dead code warnings (#210)
- 05685328 feat: add Cubence sponsor preset (#209)
- 18ad9321 feat: improve model filling and overlay restore in model picker (#195)
- 798977e9 feat: duplicate provider configuration (#202)
- ec15936e fix(tui): avoid version checks during app detection
- 1cd7eb55 feat(proxy): add codex managed proxy support
- 459cc03d feat: add session management tui (#206)
- 5e9f7164 fix(proxy): sanitize empty Read pages from GPT responses (#199)
- b18615b5 docs: add agent doc for claude-code (#203)

### Thanks

- Thanks `@Paulkm2006` for improving model filling and overlay restore behavior in the TUI model picker.
- Thanks `@feiyehua` for adding provider duplication and the follow-up localization/state fixes around that flow.
- Thanks `@unive3sal` for the proxy compatibility fix and the Claude Code agent documentation.
- Thanks `@SaladDay` for the session management TUI, Cubence preset integration, Codex managed proxy support, app-detection fix, Rust warning cleanup, and release integration.
- Thanks to Cubence for sponsoring the project.

## [5.6.1] - 2026-05-24

### Fixed

- **Proxy / Upgrade Compatibility**: Clean up trusted legacy managed proxy sessions before daemon startup and avoid rebinding daemon-known worker ports, fixing proxy enable failures after upgrading from the pre-daemon proxy runtime. Fixes [#200](https://github.com/SaladDay/cc-switch-cli/issues/200).

## [5.6.0] - 2026-05-21

### Added

- **Proxy / Daemon**: Add a daemon-managed proxy process for CLI and TUI proxy workflows, including worker startup, status checks, restart handling, and shutdown commands.
- **Proxy / Apps**: Add per-app proxy workers and default listen ports so Claude Code, Codex, and Gemini can run through separate local proxy endpoints.
- **Usage Query / TUI**: Add the TUI Usage Query configuration page with upstream-aligned templates, field visibility, validation behavior, and result display.
- **Prompts / CLI / TUI**: Move prompt management onto the SQLite prompt service, add prompt identity editing, and confirm before importing over existing prompt files.
- **Codex / Config**: Add `CODEX_HOME` support for Codex installations outside the default config directory.
- **TUI / Editing**: Add readline-style text editing and normalize vim-style navigation across forms and overlays.

### Changed

- **Proxy / Database Compatibility**: Keep the database schema at v10 and store CLI-only proxy preferences in the settings KV entry `proxy_preferences_cli_only`, preserving upstream/WebDAV database compatibility.
- **Proxy / Process Safety**: Replace process-name matching with daemon-owned worker tracking and status proof before stopping existing proxy workers.
- **Provider / Common Config**: Align common config snippets, editor reuse, confirmation flow, Codex extraction, and CLI commands across provider workflows.
- **TUI / Providers**: Refine provider actions, provider empty states, failover proxy UX, Skills page layout, footer shortcuts, and space-toggle behavior.
- **README / Release Metadata**: Refresh the README version badges for 5.6.0.

### Fixed

- **WebDAV / Sync**: Avoid upload readback checks that could fail in compatible WebDAV environments.
- **Database / Compatibility**: Improve the future-schema error path so newer databases fail clearly instead of being modified by older binaries.
- **Failover / Tests**: Stabilize failover proxy setup coverage around the updated proxy workflow.

### Commits (since v5.5.0)

- 23b81d47 refactor: add daemon-managed proxy process (#189)
- 0b1304dd (chore) ignore local review skill
- 26360ae3 feat(tui) normalize vim-style navigation across forms and overlays (#188)
- 64cbca79 (docs) update RightCode rebate to 5%
- 14856f68 feat(tui) add vim-style navigation in form handler (#183)
- a1dd240a (tui)add usage query configuration
- 73b7c3c1 fix(webdav): avoid upload readback checks
- d3c240c5 feat: add CODEX_HOME support (#179)
- d160b168 (tui)streamline common config snippets
- 8e311ee4 (cli)align common config commands
- fa96c245 (provider)persist common config notice confirmation
- a5914cdd (provider)align codex common extraction
- ee155e69 (provider)reuse editor for common config snippets
- 65c4dc75 (provider)align common config handling
- 4a292849 (tui)use space for app toggles
- 564558a2 (test)fix failover e2e proxy setup
- 3fa27235 (prompt)confirm before importing existing prompt
- 50fcb8cd (prompt)toggle prompts with space
- 371f4222 (prompt)stabilize prompt list order
- d3810be2 (prompt)unify prompt add edit
- 8afd9075 (prompts)edit prompt identity
- 6ff4f888 (prompts)use sqlite prompt service
- e3ff1689 (tui)align prompt shortcuts
- 253ce370 (tui)align skills page with mcp style
- d36070bf (tui)refine footer shortcuts
- 83307151 Improve failover proxy UX
- 0c6f9a65 Add provider empty state
- f80a0695 Refine provider TUI actions
- 92ab4425 fix(database): improve future schema error
- e7725913 feat(tui): add readline text editing shortcuts

### Thanks

- Thanks to all developers and contributors who worked on this release, reviewed the proxy changes, tested the TUI flows, and kept the CLI fork aligned with upstream compatibility.
- Special thanks to `@unive3sal` for the daemon-managed proxy process, `CODEX_HOME` support, and the careful follow-up work around multi-user proxy safety.
- Thanks `@feiyehua` for the vim-style navigation work across TUI forms and overlays.
- Thanks `@saladday` for Usage Query, prompt management, common config alignment, WebDAV/database fixes, TUI polish, and release integration across this cycle.

## [5.5.0] - 2026-05-10

### Added

- **Provider Failover**: Add failover management across CLI and TUI, including provider controls and proxy status visibility.
- **Prompts / CLI / TUI**: Add prompt create and rename flows so prompt libraries can be managed without manual file edits.
- **Claude / Config**: Respect `CLAUDE_CONFIG_DIR` for Claude Code installations that keep settings outside the default directory.
- **Packaging**: Add Nix flake packaging for reproducible builds and downstream packaging workflows.

### Changed

- **Claude / TUI**: Add a hide-attribution toggle for Claude provider configuration.
- **Startup / Providers**: Import live provider snapshots during startup to keep stored state aligned with on-disk configuration.
- **CI**: Trigger Rust CI for fork pull requests through `pull_request_target`.
- **README / Release Metadata**: Refresh the README version badges for 5.5.0.

### Fixed

- **Proxy / Streaming**: Emit valid tool stream events without usage payloads and strip Anthropic billing headers from OpenAI-compatible prompts.
- **Proxy / Failover**: Fix proxy failover status output.
- **Codex / Auth**: Persist official temporary auth snapshots and keep Codex session history stable across provider switches.
- **Models / Compatibility**: Improve DeepSeek model and reasoning compatibility.
- **Docs**: Fix broken internal documentation links.

### Commits (since v5.4.0)

- ca1a76b fix(proxy): emit valid tool stream events without usage (#146)
- bccd85a fix(codex): keep history stable across provider switches
- 49b7142 feat(proxy): strip Anthropic billing header from OpenAI prompts (#149)
- 8018bba feat(tui): add Claude hide attribution toggle
- 5a809aa Import live providers on startup
- 27a1c12 feat: respect CLAUDE_CONFIG_DIR env var for Claude Code (#152)
- 0f8c638 ci(workflow): trigger CI on fork PRs via pull_request_target
- 54ae40e style(config): fix cargo fmt formatting
- c0f5cb5 feat(tui): add failover controls (#155)
- f2daf4e feat(prompts): add create and rename flows for CLI and TUI (#160)
- 103f341 fix(codex): persist official temp auth snapshots (#159)
- 6aebff3 build: add Nix flake packaging for cc-switch (#156)
- 84495e3 Fix proxy failover status output (#144)
- af3b291 feat(cli): add failover management commands (#165)
- 5c6d373 Fix broken internal documentation links (#167)
- 397741c (fix) improve DeepSeek model and reasoning compatibility

### Thanks

- Thanks `@unive3sal` for the proxy streaming, Anthropic billing-header, and provider failover contributions across this cycle.
- Thanks `@LuJiansen` for adding `CLAUDE_CONFIG_DIR` support for Claude Code.
- Thanks `@brushax` for the prompt create and rename flows across CLI and TUI.
- Thanks `@haoxianhan` for adding Nix flake packaging.
- Thanks `@TMYTiMidlY` for fixing Codex official login and temporary auth persistence.
- Thanks `@apple-ouyang` for the proxy failover status output fix.
- Thanks `@aqilaziz` for cleaning up broken internal documentation links.
- Thanks `@saladday` for Codex history stability, live provider import, Claude attribution controls, CI updates, DeepSeek compatibility, and release integration across this minor release.

## [5.4.0] - 2026-04-29

### Added

- **Provider / Quota**: Add official provider quota checks so supported first-party accounts can surface quota status directly from cc-switch.
- **MCP / TUI**: Add `stdio` / `http` / `sse` transport selection to the TUI MCP form, including URL-based remote MCP creation and editing.

### Changed

- **MCP / TUI**: Align the MCP add/edit form with the upstream remote-MCP fields while keeping the existing table, keybar, and overlay picker design language.
- **README / Release Metadata**: Refresh the README version badges for 5.4.0.

### Fixed

- **Provider / Common Config**: Preserve Codex runtime trust tables and additive saved-only edits when switching providers, so user-local runtime state is not overwritten by common config extraction.
- **OpenCode / TUI**: Keep OpenCode provider config state aligned when editing provider forms.
- **Proxy / Streaming**: End transformed proxy streams on terminal events so OpenAI-compatible proxy calls do not stall after tool/function-call completion.
- **MCP / Codex Sync**: Write remote MCP headers to Codex as `http_headers` without duplicating the legacy `headers` table.

### Commits (since v5.3.4)

- 8eeb191 fix(tui): support remote MCP server form
- b58caeb fix(proxy): end transformed streams on terminal events
- 8ab7916 feat: add official provider quota checks
- 23f1fd0 test(config): align common config CLI semantics (#123)
- 11df8b6 fix(provider): preserve additive saved-only edits
- 5fcc903 fix(tui): align OpenCode provider config state
- 0f510eb fix(provider): unify common config live handling (#123)
- 83657d7 fix(provider): preserve Codex runtime trust on switch

### Thanks

- Thanks `@iCoresen` for reporting that the TUI MCP form could not add remote URL-based MCP servers.
- Thanks `@unive3sal` for the OpenAI proxy function-call stall report and follow-up validation.
- Thanks `@mushengLenzer` for the Codex `config.toml` trust/common-config report that drove the provider preservation fixes.
- Thanks `@yudar1024` for the OpenCode provider state report that helped tighten provider form handling.
- Thanks `@saladday` for the quota checks, MCP TUI implementation, proxy streaming fix, provider preservation work, and release integration across this cycle.

## [5.3.4] - 2026-04-22

### Changed

- **README / Release Metadata**: Refresh the README version badge for 5.3.4, remove the README patch-highlight section entirely, and link the About section directly to the changelog for release details.

### Fixed

- **WebDAV / Restore**: Keep restore flows from clobbering device-local proxy runtime state and sync active prompt files back into live app directories after restore/download paths.
- **Database / Sync**: Accept upstream schema v10 databases through staged `v8 -> v9 -> v10` migrations, keep WebDAV `db-v6` compatibility intact, refresh the upstream pricing catalog, and create a pre-migration backup before startup upgrades.
- **MCP / Database**: Preserve upstream Hermes MCP enablement when synced databases are loaded and saved locally, so round-tripping MCP entries no longer clears the v10 compatibility flag.
- **Temp Launch / CLI**: Fix temporary-launch model setting switches, align Codex custom defaults and validation, and lower the shell completion activation barrier for the updated command flow.

### Commits (since v5.3.3)

- 8a2a850 Preserve temporary provider launches without leaking native CLI control
- 94c2b13 Trim patch-note links from the README release summaries
- e38a32f Keep WebDAV restore from clobbering local proxy state
- 3284b02 Keep CI green after the WebDAV sync fix
- 5e98f4f （feat）Lower the shell completion activation barrier for issue #113
- 4c2cfed （test）Seed provider state into the test database
- 390cfd3 (fix)sync active prompt files after restore flows (#115)
- 88fa583 (fix)align codex custom defaults and validation
- 7476f2a Fix model settings not switching during temp launch (#117)
- 3bc6c39 (fix)align db v10 migration with upstream sync

### Thanks

- Thanks `@yuanzidev` for the temp-launch follow-up that fixed provider model settings during runtime switching.
- Thanks `@farion1231` for the upstream schema/WebDAV direction that this sync-compatibility release aligns with.
- Thanks `@saladday` for the WebDAV restore hardening, schema v10 migration work, and release integration across this patch cycle.
- Thanks `@aldev814`, `@Hatiaa`, and `@hitsmaxft` for the earlier migration reports that continued to inform the database compatibility follow-up.

## [5.3.3] - 2026-04-13

### Fixed

- **Update / Startup Gate**: Allow `cc-switch update` to bypass startup database initialization so older installed binaries can still self-update even when the local database schema is newer than they support.

### Commits (since v5.3.2)

- 43a952b (update) allow self-update to bypass startup database gates

### Thanks

- Thanks `@saladday` for closing the self-update blocker and pushing the startup-gate fix across the finish line.
- Thanks `@huanghuoguoguo` and `@KKfhfv` for the recent provider and CLI iteration that helped surface and pressure-test this patch cycle.

## [5.3.2] - 2026-04-13

### Added

- **Providers / CLI**: Add `provider export` so Claude provider settings can be exported to a standalone `settings.local.json` path with either the default project-local destination or an explicit output override.
- **Sponsors / Presets**: Expose DDS as a sponsor entry and one-click preset in the provider template flow.

### Changed

- **Rust / CI**: Pin the Rust toolchain to 1.91.1, align release builds to the same compiler baseline, and add a dedicated Rust CI workflow that enforces `cargo fmt --check`.
- **README**: Carry the current patch highlights forward to 5.3.2 by updating the README version badge and `What's New` title without rewriting the existing section body.

### Fixed

- **Codex OAuth / Backend**: Keep managed multi-account Codex OAuth token resolution, provider-bound account routing, and quota lookup aligned in the backend request path.
- **Provider / CLI**: Remove the temporary `provider usage` query command path so the CLI surface stays clean and the Rust fmt CI gate no longer fails on that code path.

### Commits (since v5.3.1)

- c0b370b (auth) preserve Codex OAuth account isolation across provider requests
- b2b0ebc (build) pin Rust formatting and compiler checks to a reproducible baseline
- bad1d44 Feat/issue 97 provider export (#110)
- 7f2811c Expose DDS as a sponsor entry and one-click preset
- 4a1141d (ci) restore Rust fmt checks for provider CLI commands

### Thanks

- Thanks `@huanghuoguoguo` for shipping the provider export workflow in this patch cycle.
- Thanks `@KKfhfv` for the fast CLI/provider follow-up work and iteration around the usage-query path.
- Thanks `@saladday` for the Codex OAuth backend alignment, release hardening, and DDS preset work that rounded out this patch release.

## [5.3.1] - 2026-04-12

### Changed

- **README / Release Notes**: Refresh the README patch highlights for 5.3.1 and add dedicated patch release notes for this release.

### Fixed

- **Codex / Provider Editing**: Preserve official Codex auth snapshots during provider edits and avoid recreating official providers as third-party endpoint configs.
- **Database / Import**: Accept schema v8 databases, add the v6 -> v7 -> v8 migration path, and keep corrected pricing data aligned between migrated and newly created databases.
- **Proxy / Provider Switching**: Update the active proxy target immediately while takeover is running so provider switches no longer require a manual proxy restart to take effect.

### Commits (since v5.3.0)

- c0a01ec fix(proxy): switch running proxy targets without restart (#95)
- b18e8b7 fix(database): support schema v8 imports and staged migrations (#106)
- 81cd431 fix(codex): preserve official auth snapshots during provider edits (#102)

### Thanks

- Thanks `@saladday` for pushing the backend/database compatibility work across this patch cycle.
- Thanks `@aldev814`, `@Hatiaa`, and `@hitsmaxft` for the issue reports that surfaced the migration, proxy switching, and Codex official-provider regressions early.

## [5.3.0] - 2026-04-03

### Added

- **Claude / Codex / CLI**: Add temporary start commands so you can launch Claude or Codex with a selected provider without switching the global current provider.
- **TUI / MCP**: Add overlay-based MCP env editing with dedicated env rows, cleaner summaries, and duplicate-key validation.
- **OpenClaw / TUI**: Add OpenClaw config-dir override support in the TUI.
- **Sponsors / Presets**: Add AICodeMirror sponsor presets and refresh supporting README copy.

### Changed

- **README / Release Notes**: Refresh the README release highlights for 5.3.0 around multi-window temporary launch, MCP env editing, and runtime polish.
- **Runtime / TUI**: Align temporary-launch affordances with real platform support so Unix-only features are routed and advertised consistently.
- **TUI / Forms**: Tighten dirty-form exit confirms and MCP env interaction flows for a more predictable editing experience.

### Fixed

- **Claude / TUI**: Fix temporary launch routing so Claude provider launches dispatch through the Claude runtime handler instead of silently no-oping.
- **MCP / TUI**: Reject duplicate env keys after trimming input and stabilize picker/editing behavior across the env editor flow.
- **Proxy / Runtime**: Publish the managed proxy session after takeover setup and continue aligning runtime behavior with upstream expectations.

### Commits (since v5.2.1)

- 74da3b6 Keep temporary-launch UX aligned with actual platform support
- 71c2757 docs: refine README sponsor copy
- 51077a8 feat: add AICodeMirror sponsor presets
- 7425652 feat(cli): add codex temporary start command
- 86e6c30 feat(tui): add codex temporary launch handoff
- d924dc5 Merge branch 'feat/upstream-runtime-align'
- cdaf60f fix: align upstream runtime behavior
- f750c9b feat(cli): add temporary claude start command
- aa48594 Merge branch 'feature/provider-mcp-unsaved-exit-confirm'
- d9cda98 feat(tui): unify dirty form exit confirms
- 87fa16f fix(tui): tighten Claude temp launch handoff
- f91bdd7 fix(tui): preflight Claude temp launch platform support
- 1d6cc61 fix(tui): secure Claude temp launch settings
- 8314338 fix(tui): guard and recover Claude temp launch
- 377d80e feat(tui): launch Claude with a temporary provider
- 417849f test(tui): cover provider detail launch temp key hint
- 96d31e5 feat(tui): show Claude temporary launch hint
- 07f3b80 test(tui): add provider detail non-claude o-key noop coverage
- bdfa11e feat(tui): add Claude temporary launch action
- 5066c85 docs: add Claude temporary launch design
- d37238e docs: add unsaved form exit confirm spec
- 446da43 feat(openclaw): support config dir override in tui
- 35d8838 test(mcp): lock env import and sync regressions
- b56dcba fix(tui): reject MCP env duplicates with trimmed key comparison
- 541939b fix(tui): tighten MCP env editor esc and add-flow tests
- d6bc552 fix(tui): keep MCP env picker selection stable
- 706a81a feat(tui): add MCP env overlay editor
- 5c0a15e fix(tui): align MCP env hint copy and split env form tests
- fb0853d fix(tui): wire MCP env field summary into form UI
- 2e807c3 feat(tui): add MCP env rows to form state
- caf62e1 docs: add MCP env list editor design
- 12fc7d1 merge: fix managed proxy readiness timeout
- e9c1aee fix(proxy): publish managed session after takeover setup
- 7f26487 docs: add Trendshift badge to README

### Thanks

- Thanks `@saladday` for leading the 5.3.0 cycle across temporary launch, MCP env editing, TUI polish, sponsor integrations, and release/docs updates.
- Thanks `@XyzenSun`, `@1-bytes`, and `@opposj` for the recent fixes and improvements that helped stabilize the current release line.

## [5.2.1] - 2026-03-24

### Changed

- **OpenClaw / TUI**: Refine readability across the OpenClaw config routes, including clearer file-status copy, cleaner config-page hierarchy, and a more readable agents flow.
- **README**: Carry the 5.2.x release highlights forward to 5.2.1 without rewriting the existing What's New section.
- **Docs**: Capture the shared header-summary design principles so future OpenClaw and OpenCode UI changes can reuse the same reasoning.

### Fixed

- **Header / OpenClaw / OpenCode**: Stop rendering unsupported proxy capability as `Proxy: Off`, keep the rightmost status badge focused on each app's real summary field, and make the OpenClaw default-model state easier to read.

### Commits (since v5.2.0)

- 17c32b3 docs: capture header summary design principles
- 48b9186 fix(openclaw): clarify header status badges
- 722c842 fix(openclaw): improve config route readability
- 3941cfc docs: update openclaw agents readability guidance
- ba65a76 fix(openclaw): improve agents config readability
- 71f4951 fix(openclaw): align Exists/Missing status labels in workspace files list

### Thanks

- Thanks `@saladday` for the OpenClaw readability pass across config routes, header summaries, and release docs.
- Thanks to everyone who sent feedback on the OpenClaw config flow and header wording.

## [5.2.0] - 2026-03-23

### Added

- **OpenClaw / Workspace**: Add OpenClaw workspace management across the TUI and CLI, including file actions, daily memory flows, and dedicated config routes for `Workspace`, `Env`, `Tools`, and `Agents` work.
- **Install Script**: Add version selection support so the installer can target a specific release.

### Changed

- **OpenClaw / TUI**: Expand OpenClaw support from basic provider switching into a fuller workspace and config workflow.
- **Docs**: Refresh the README release highlights for 5.2.0 and add an OpenClaw config interaction guideline for follow-up work.
- **Install Script**: Auto-prefix bare version strings with `v` during install selection.

### Fixed

- **TUI**: Remove duplicate meta key handling that could break provider edit saves.
- **Provider**: Clean up stale meta config and fix duplicate common-config field serialization.

### Commits (since v5.1.1)

- 6f349dd Merge branch 'feat/openclaw-workspace-management'
- 998287a docs: add OpenClaw TUI config interaction guidelines
- 3df5baf feat(openclaw): complete workspace management and config flows
- 927411b fix(install): add trailing newline and auto-prefix version with v
- 478f53f feat: add version select support for install script (#72)
- 9a4a475 fix(tui): remove duplicate meta key causing provider edit save failure (#71) (#74)
- a2227df feat:support-version-selection-in-install.sh
- afe1219 Merge pull request #70 from 1-bytes/fix/common-config-alias-cleanup
- 9e73b72 Fix common config alias duplication in provider meta
- a65031d Merge pull request #69 from opposj/main
- c1fe307 fix(provider): remove staled meta config
- 386ff92 docs(readme): revise v5.1.1 highlights
- 7079e29 docs(readme): add OpenClaw emoji to v5.1.1 notes

### Thanks

- Thanks `@saladday` for shipping the OpenClaw workspace and config release, tightening the install flow, and keeping the docs current.
- Thanks `@XyzenSun` for the version-select installer work in PR #72.
- Thanks `@1-bytes` for fixing duplicate common-config field serialization in PR #70.
- Thanks `@opposj` for removing stale provider meta config in PR #69.

## [5.1.1] - 2026-03-20

### Added

- **TUI Settings**: Add a visible apps picker so you can choose which apps appear in the interactive interface, and persist those choices across restarts.

### Changed

- **TUI Navigation**: Apply visible app settings consistently during startup, in the header tabs, and while switching or cycling between apps.

### Fixed

- **Terminal / Header**: Rebalance header tab spacing and keep truecolor rendering in `xterm-256color` terminals, including Termius-style sessions.
- **OpenClaw**: Align provider removal behavior more closely with upstream handling.

### Commits (since v5.1.0)

- b1311cd Merge branch 'feat/tui-app-visibility-settings'
- 5f3beab feat(tui): apply visible app settings across header and switching
- 8db0dff fix(openclaw): align provider removal with upstream
- 16e8a41 feat(tui): add visible apps picker in settings
- 565aaa7 feat(tui): honor visible apps in startup and key cycling
- 6bf3912 feat(tui): persist visible app settings
- 7d0c51f Merge branch 'fix-termius-truecolor-detection'
- 0b0f14f fix(tui): keep truecolor for xterm-256color terminals
- acc8066 fix(tui): rebalance header tab layout

### Thanks

- Thanks `@saladday` for tightening the visible-app flow across the TUI, polishing terminal rendering, and keeping OpenClaw behavior aligned with upstream.

## [5.1.0] - 2026-03-20

### Added

- **OpenClaw**: Add first-class OpenClaw support with upstream-aligned provider flows, additive `~/.openclaw/openclaw.json` sync, default model management, prompt support, and dedicated TUI entries for `Env`, `Tools`, `Agents Defaults`, and config health warnings.

### Changed

- **Provider / Config**: Align OpenClaw provider boundaries, config import/update/remove behavior, and common snippet live-sync handling more closely with upstream behavior.
- **Proxy**: Align Claude backend behavior with upstream and split oversized proxy modules for easier maintenance without changing the release surface.

### Fixed

- **OpenClaw / TUI**: Close remaining live-config parity gaps, improve the ratatui flow, and restore provider add/save after JSON edits.
- **Terminal Compatibility**: Improve ansi256 and `TERM=*-256color` fallback behavior, including SSH xterm sessions.
- **WebDAV**: Reject false-positive sync success results instead of reporting a misleading successful sync.

### Docs & Chore

- **Docs / Repo Hygiene**: Remove branch-only OpenClaw planning notes from the PR payload and ignore the superpowers docs workspace.
- **Internal Refactor**: Split oversized provider, i18n, and Claude proxy modules without intended behavior changes.

### Commits (since v5.0.1)

- 1aca886 feat(openclaw): add upstream-aligned provider support
- dccb70d docs: remove openclaw plan notes from pr
- 5f5c0c9 refactor: split oversized modules without behavior changes
- b6d6564 fix(tui): honor TERM 256color fallbacks
- b42e569 test(tui): isolate test terminals from real tty
- da9298e fix(tui): fallback SSH xterm sessions to ansi256
- 126d082 chore(git): ignore docs superpowers workspace
- 3088a6b fix(tui): unblock provider add save after JSON edits
- c4409be fix(provider): align common snippets with live sync
- 56f8af7 fix(proxy): align Claude backend behavior with upstream
- 4a8dd7c refactor(proxy): split Claude proxy modules and tests
- 078deaf feat(openclaw): align config and provider parity flows
- 969dcd0 feat(openclaw): align upstream provider boundaries
- c4cce7c fix(webdav): reject false-positive sync success
- cdb6c5a fix(openclaw): align live-config parity and TUI behavior

### Thanks

- Thanks `@saladday` for landing OpenClaw support, tightening provider/live-config parity, and cleaning up the upstream alignment work across the proxy and TUI layers.

## [5.0.1] - 2026-03-15

### Added

- **Claude / Codex (TUI)**: Add first-switch safety prompts that detect existing live configs, offer import-before-overwrite, and show a one-time common-config tip after the first real provider switch.

### Fixed

- **Update**: Align self-update target resolution with upstream release metadata, harden signed self-update and installer upgrades, and avoid noisy archive extraction locale issues in the install script.
- **TUI**: Preserve the v5 palette across terminal capabilities, including ansi256 fallback paths such as Apple Terminal compatibility mode.
- **Codex**: Allow importing the current live config when `config.toml` exists without `auth.json`, while still avoiding first-use prompts for auth-only states.

### Docs

- **README**: Refresh the version badges and add a short 5.0.1 highlights section in both English and Chinese docs.

### Commits (since v5.0.0)

- 3ee87c4 fix: align update flow with upstream release resolution
- a0ebe7f fix(tui): preserve v5 colors across terminal capabilities
- 060cd7a fix(update): harden signed self-update and installer upgrades
- d3ff0a7 feat(tui): add Claude provider switch safety prompts
- 5a8d227 feat(tui): add Codex provider switch safety prompts

### Thanks

- Thanks `@saladday` for the 5.0.1 self-update hardening, terminal color compatibility work, and Claude/Codex switch safety UX.

## [5.0.0] - 2026-03-13

### Added

- **OpenCode**: Add first-class provider support plus TUI MCP and skills flows.
- **Proxy (TUI)**: Add multi-app proxy management, token telemetry on the dashboard, and restore the local proxy settings flow.
- **TUI**: Add an external editor shortcut for prompt, provider, and MCP editing.
- **Claude**: Align API format support with upstream.

### Changed

- **TUI**: Remove the legacy TUI and consolidate the interactive experience around the ratatui flow, including shared visual tokens, overlay rules, footer blocks, and connection card spacing.
- **Skills / MCP**: Refine dialogs and align skill import and scan behavior with upstream.
- **Stream Check**: Split the backend module for cleaner maintenance.

### Fixed

- **TUI**: Unify MCP and skill import UX, stop showing the restart notice after provider switch, and polish the Claude API format picker.
- **i18n**: Localize the remaining Chinese TUI copy.
- **Claude / Sync**: Align official provider behavior, db-v6 schema, and WebDAV format with upstream.

### Docs & Chore

- **Repo Hygiene**: Ignore local agent artifacts, worktrees, and workspace docs.
- **Docs / Tests**: Refresh agent guidance, move homepage gifs, and align proxy waveform assertions with baseline rendering.

### Commits (since v4.8.0)

- cb7e878 refactor(tui): unify visual style tokens and overlay rules
- b8a2d3a feat(tui): add external editor shortcut
- 64637f2 refactor(stream-check): split backend module
- 64da960 feat(provider): add OpenCode support
- 65d63c9 feat(opencode): add MCP and skills support to TUI
- e6ab625 feat(tui): refine skill and mcp dialogs
- a107593 fix(tui): unify mcp and skill import ux
- 7eabc5e feat(skill): align import and scan with upstream
- 1d6c54b chore: ignore local agent artifacts
- a20adbb chore: ignore worktrees and lock Chinese TUI copy
- 8c39a3d feat(proxy): add multi-app proxy management to TUI
- 1613650 fix(i18n): localize remaining Chinese TUI copy
- e925eec feat(proxy): add token telemetry to the TUI dashboard
- 2817ba1 refactor(cli): remove legacy TUI and align CLI with interactive flows
- 338e621 test(proxy): align waveform assertions with baseline rendering
- a7b593c fix(claude): align official provider behavior with upstream
- 0438577 fix(sync): align db-v6 schema and WebDAV format with upstream
- 9b6ea26 fix(tui): stop showing restart notice after provider switch
- e2c1cc8 feat(claude): align api format support with upstream
- 55792bb feat(tui): redesign footer with NAV/ACT color blocks and add provider Online indicator
- 0b9c077 style(tui): add top padding before connection info card
- 54baf70 fix(tui): polish claude api format picker ux
- 43e634f feat(tui): restore local proxy settings flow and proxy-required switch notice
- c8c86a5 docs: refresh agent guidance and move homepage gifs
- 4235820 chore: stop tracking local workspace docs

### Thanks

- Thanks `@saladday` for driving the v5.0.0 TUI consolidation, multi-app proxy workflow, and OpenCode support.

## [4.8.0] - 2026-02-28

### Added

- **Install Script**: One-liner `curl | sh` installation for macOS and Linux. (#41)
- **TUI**: Claude VSCode plugin takeover toggle and sync. (#47)
- **TUI**: Model auto-fetch picker with search filtering. (#45)

### Changed

- **Docs**: Revamp installation section with quick install as primary method, manual install in collapsible details.
- **Docs**: Update code structure to reflect current architecture (tui, database, ui directory).
- **Docs**: Fix `skills search` → `skills discover` command name.

### Commits (since v4.7.4)

- bedd43e docs: fix skills search -> discover in README
- a5ce614 feat: add install.sh for one-liner curl | sh installation (#41)
- 3249c29 merge: issue #47 Claude VSCode plugin takeover
- 83212f0 feat(tui): add Claude VSCode plugin takeover toggle and sync
- 20e81a7 feat(tui): add model auto-fetch picker with search filtering (#45)

## [4.7.4] - 2026-02-28

### Added

- **WebDAV Sync**: Add automatic V1 -> V2 migration with legacy artifact cleanup.

### Changed

- **WebDAV Sync**: Align sync protocol implementation with upstream v2.
- **Codex**: Migrate legacy config at startup instead of runtime compatibility fallback.
- **Sponsors**: Update RightCode offer to 25% bonus pay-as-you-go credits and update affiliate link.
- **Docs**: Refresh WebDAV compatibility notes and remove duplicated sponsor descriptions.

### Fixed

- **WebDAV Sync**: Sync live config files after WebDAV download, backup restore, and config import.
- **Codex**: Align provider keys with upstream `model_provider` + `model_providers` format.
- **MCP**: Skip MCP sync when target app is not installed. (#43)
- **Deeplink/Codex**: Fix missing `requires_openai_auth`, strip loop bug, and deduplicate `clean_codex_provider_key`.
- **WebDAV Sync**: Correct `webdav_status_error` parameter order in `delete_collection`.

### Commits (since v4.7.3)

- 16b556f fix: update RightCode affiliate link to ccswitch-cli
- b883a28 feat: update RightCode promotion to 25% bonus credits, remove promo code
- 67f8262 fix: sync live config files after WebDAV download, backup restore, and config import
- faab17f fix: align Codex config with upstream model_provider + model_providers format
- 29b9bb3 fix: skip MCP sync when target app is not installed (#43)
- 5ac3fa5 refactor: align WebDAV sync with upstream v2 protocol
- 6a8ca50 feat: add V1 → V2 WebDAV sync migration with automatic detection and cleanup
- df0fb0e Update README.md
- 5d48583 Update README with WebDAV sync compatibility
- 2c1cfe5 refactor: migrate legacy Codex config at startup instead of runtime compat
- a5d1de9 fix: deeplink missing requires_openai_auth, strip loop bug, dedup clean_codex_provider_key
- 53d5139 fix: correct webdav_status_error param order in delete_collection
- 81eec41 docs: remove duplicate PackyCode README descriptions

## [4.7.3] - 2026-02-24

### Fixed

- **TUI**: Normalize Ctrl+H to Backspace for SSH terminal compatibility (e.g. Xshell sends `\x08` instead of `\x7F`). Fixes #38.

### Changed

- **Providers (TUI)**: Promote RightCode from built-in template to sponsor preset with partner meta, now available for all app types (Claude/Codex/Gemini) with `* ` prefix.
- **Docs**: Add RightCode sponsor section to README (EN/ZH).

## [4.7.2] - 2026-02-08

### Added

- **Settings (TUI)**: Add self-update check/download/apply flow in Settings.

### Fixed

- **Settings (TUI)**: Make update-check cancelable; use ←/→ to switch Update/Cancel; improve update overlay layout and key hints.

## [4.7.1] - 2026-02-07

### Added

- **Providers (TUI)**: Add RightCode provider template.

### Changed

- **TUI**: Tighten layout spacing and reduce list left padding.
- **Codex (TUI)**: Split auth/config previews for clearer navigation.
- **Docs**: Update home screenshots (EN/ZH).

### Fixed

- **Codex**: Align provider config and auth handling with upstream.
- **TUI**: Add left padding between nav border and icons.

## [4.7.0] - 2026-02-07

### Added

- **WebDAV Sync (TUI)**: Add WebDAV sync workflow with TUI controls and home status.
- **CLI**: Add hardened self-update command.
- **Settings**: Add Claude Code onboarding skip toggle.
- **Providers (TUI)**: Add Claude model popup config in provider form.

### Changed

- **Providers (TUI)**: Improve provider JSON editor and modal UX.

### Fixed

- **TUI**: Fix general config editor scroll offset; align editor cursor under soft-wrap; use ASCII PackyCode chip label.
- **Codex**: Stabilize OpenAI auth switching; use TOML snippets and avoid `auth.json`.
- **CLI**: Remove unused global `--json` flag.
- **i18n**: Codex snippet prompt uses TOML.

### Commits (since v4.6.2)

- ec78dad fix(tui): use ASCII PackyCode chip label
- f6ba975 feat(provider): support notes field across cli and tui
- 2f1e516 feat(tui): add Claude model popup config in provider form
- be05cbf feat(tui): improve provider JSON editor and modal UX
- 01897e3 feat(settings): add Claude Code onboarding skip toggle
- 71374dd Merge pull request #25 from SaladDay/sync-upstream-skip-claude-onboarding
- 64dbff8 fix(cli): remove unused global --json flag
- 672299c fix(codex): stabilize OpenAI auth switching
- ada90fc fix(tui): align editor cursor under soft-wrap
- b69ced1 feat(cli): add hardened self-update command
- 108e291 feat(webdav): add sync workflow, tui controls, and home status
- 0624d01 Merge pull request #26 from SaladDay/bugfix-general-config-editor-scroll-offset
- 50fbe19 fix(codex): use TOML snippets and avoid auth.json
- 590c461 fix(i18n): codex snippet prompt uses TOML
- a9d63b5 Merge pull request #27 from skyswordw/codex/add-self-update-command-clean-upstream
- b3cd0ef Merge origin/main into feat/webdav-sync-v1
- 1114997 Merge pull request #28 from SaladDay/feat/webdav-sync-v1

## [4.6.2] - 2026-02-05

### Changed

- **Providers (TUI/CLI)**: Hide the `Notes` field from add/edit flows; optional fields now only include sort index.
- **TUI**: Shorten the Website URL label (remove "(optional)") to avoid layout truncation.

## [4.6.1] - 2026-02-05

### Added

- **Providers (TUI)**: Add sponsor provider presets (PackyCode) for Claude/Codex/Gemini in the "Add Provider" form.
- **Docs**: Add PackyCode sponsor section to README (EN/ZH), including website, registration link, and promo code `cc-switch-cli` (10% off).

## [4.6.0] - 2026-02-05

### Added

- **Interactive (TUI)**: Home now includes a local environment check for installed tool versions (Claude/Codex/Gemini/OpenCode), with `r` to refresh.
- **Providers (TUI)**: Gemini provider forms now support configuring `GEMINI_MODEL` (API Key auth).

### Changed

- **Release**: Publish versionless GitHub Release assets; README download links updated accordingly.
- **Storage**: Align SQLite store implementation with upstream for parity.

### Fixed

- **Codex**: Support provider configs that contain a full `config.toml` (extract provider settings from `model_provider`/`model_providers`).

## [4.5.0] - 2026-02-01

### Added

- **Interactive (TUI)**: New provider/MCP add & edit forms (templates + fields + JSON preview).
- **Providers (TUI)**: Per-provider toggle to attach (or skip) the common config snippet when applying.

### Changed

- **Interactive (TUI)**: API keys are shown in add/edit forms (masked only in provider detail view).
- **Interactive (TUI)**: JSON preview hides cc-switch internal metadata fields.

### Fixed

- **Interactive (TUI)**: Switching from an official template back to Custom now clears template-filled values.

## [4.4.0] - 2026-01-31

### Added

- **Interactive (TUI)**: New ratatui-based TUI (recommended).
- **Interactive (MCP)**: Multi-app selector (`m`) to enable/disable MCP servers per app.
- **Sync**: Safe auto live-sync policy (skip live writes/deletes when the target app is uninitialized).
- **Skills**: Align SSOT skills system with upstream; auto-migrate SSOT on list.

### Changed

- **Alignment**: Upstream backend parity Phase 1/2 (Provider + MCP behavior and data model alignment).

### Fixed

- **Deeplink**: Validate endpoints and homepage during provider import.

## [4.3.1] - 2026-01-29

### Fixed

- **Codex**: Fix provider switching where `base_url` could be lost and `wire_api` could reset to `chat` after switching providers multiple times. Fixes #15.

## [4.3.0] - 2026-01-17

### Added

- **Interactive**: Search/filter functionality for menus:
  - Main menu: Press `/` to enter search mode, filter menu items by keyword
  - All select menus (providers, MCP servers, prompts): Type to filter (fuzzy matching enabled)
  - Help text updated to inform users about filtering capability
  - Esc clears active filter before exiting

## [4.2.11] - 2026-01-17

### Fixed

- **Interactive**: Enable paste functionality in provider add/edit prompts by disabling bracketed paste mode. Fixes issue where paste appeared broken in terminals with bracketed paste enabled (zsh/fish, tmux/zellij).

## [4.2.10] - 2026-01-08

### Added

- **Interactive**: Per-app theme colors in TUI: Codex (green), Claude (cyan), Gemini (magenta), including submenu prompts.

## [4.2.9] - 2026-01-08

### Fixed

- **Codex**: Update the default model to `gpt-5.2-codex` (aligns with latest Codex config docs).

## [4.2.8] - 2026-01-08

### Fixed

- **Providers**: The “Official provider” add mode is now Codex-only (Claude Code uses third-party flow only).
- **Codex (Official provider)**: Skip prompts for website URL / model / wire API; uses `requires_openai_auth = true` and `wire_api = "responses"` by default.

## [4.2.7] - 2026-01-08

### Added

- **Providers (Codex/Claude)**: Under `➕ Add Provider`, add a submenu to choose **Official** vs **Third-Party** providers.

## [4.2.6] - 2026-01-08

### Fixed

- **Codex**: Allow switching providers when `~/.codex/auth.json` is absent (credential store / keyring mode).

## [4.2.5] - 2026-01-08

### Added

- **Interactive**: Use `←/→` on the main menu to switch the current application.

## [4.2.4] - 2026-01-06

### Added

- **Interactive**: Press `Esc` to go back to the previous step (no more “Selection cancelled” errors).

## [4.2.3] - 2026-01-06

### Fixed

- **Interactive**: Clear the terminal between screens/menus to prevent ghosting (“拖影”) and keep the UI clean.

## [4.2.2] - 2026-01-06

### Fixed

- **Interactive**: The common config snippet editor now uses the same external editor flow as provider JSON editing (opens your `$EDITOR` via external editor). Fixes #11.

## [4.2.1] - 2026-01-06

### Added

- **Interactive**: Add a JSON editor in `⚙️ Configuration Management → 🧩 Common Config Snippet` to edit/apply per-app common config snippets (Claude use-case: shared env like `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`). Fixes #11.

## [4.2.0] - 2026-01-06

### Added

- **Common Config Snippet**: Add `cc-switch config common` to manage per-app common config snippets (useful for shared Claude settings like `env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` and `includeCoAuthoredBy`). Fixes #11.

### Changed

- **Claude**: Merge the common config snippet into the live `~/.claude/settings.json` when switching providers.
- **Claude**: Strip values matching the common snippet when backfilling provider snapshots, so common settings stay global across providers.

## [4.1.4] - 2026-01-06

### Fixed

- **Providers (Interactive)**: When adding the first provider for an app, auto-set it as the current provider (prevents “current provider is empty” and unlocks switching). Fixes #10.

## [4.1.3] - 2026-01-06

### Fixed

- **Codex (0.63+)**: Avoid writing `env_key = "OPENAI_API_KEY"` into `~/.codex/config.toml` by default (prevents `Missing environment variable: OPENAI_API_KEY`).
- **Codex**: Generate provider config using `requires_openai_auth = true` for OpenAI-auth flows; interactive provider add/edit now lets you choose auth mode.

## [4.1.0] - 2025-11-25

### Added

- **Interactive Provider Management**: Complete implementation of add/edit provider flows in interactive mode
  - Full-featured provider creation with validation
  - In-place provider editing with current values pre-filled
  - ID column display in provider tables for easier reference
- **Port Testing**: Added endpoint connectivity testing for API providers
  - Test reachability of API endpoints before switching
  - Validates base URLs and ports are accessible
- **Prompts Deactivate Command**: New `prompts deactivate` command to disable active prompts
  - Supports multi-app deactivation (Claude/Codex/Gemini)
  - Removes active prompt files from app directories
- **Toggle Prompt Mode**: Added ability to switch between prompt switching modes
  - Configure how prompts are activated and managed
  - Interactive mode support for toggling settings
- **Environment Management Commands**: Full implementation of environment variable detection
  - `env check`: Detect conflicting API keys in system environment
  - `env list`: List all relevant environment variables by app
  - Helps identify issues when provider switching doesn't take effect
- **Delete Commands for Prompts**: Multi-app support for deleting prompts
  - Delete prompts from all configured apps at once
  - Proper cleanup of prompt files and configuration

### Changed

- **Interactive Mode Refactoring**: Reorganized into modular structure (~1,254 lines reorganized)
  - Split into 6 focused submodules: `provider.rs`, `mcp.rs`, `prompts.rs`, `config.rs`, `settings.rs`, `utils.rs`
  - Improved code maintainability and separation of concerns
  - Better error handling and user feedback
- **Command Output Enhancement**: Improved formatting and alignment in command mode
  - Better table formatting for command-line output
  - Consistent status indicators and color coding
- **Backup Management**: Enhanced interactive backup selection and management
  - Improved backup listing with timestamps
  - Better restore flow with confirmation prompts

### Fixed

- Command mode table alignment issues in provider display
- ID column visibility in interactive provider lists
- Provider add/edit validation edge cases

### Removed

- Environment variable set/unset features (removed for safety)
  - Users must manually manage environment variables
  - Tool now focuses on detection only to prevent accidental overwrites

### Technical

- 15 commits since v4.0.1
- Cargo.toml version updated to 4.1.0
- Core business logic preserved at 100%
- All changes maintain backward compatibility with existing configs

---

## [4.0.2-cli] - 2025-11-24

### Changed

- **Interactive CLI Refactoring**: Reorganized interactive mode into modular structure (~1,254 lines)
  - Split functionality into 6 focused submodules: `provider.rs`, `mcp.rs`, `prompts.rs`, `config.rs`, `settings.rs`, `utils.rs`
  - Improved code maintainability and separation of concerns
- **Provider Display Enhancement**: Replaced "Category" field with "API URL" in interactive mode
  - Provider list now shows actual API endpoints instead of category labels
  - Detail view displays full API URL with app-specific extraction logic
  - Added support for Claude (`ANTHROPIC_BASE_URL`), Codex (`base_url` from TOML), Gemini (`GEMINI_BASE_URL`)

### Added

- Configuration management menu with 8 operations (export, import, backup, restore, validate, reset, show full, show path)
- Enhanced MCP management options (delete, enable/disable servers, import from live config, validate command)
- Extended prompts management (view full content, delete prompts, view current prompt)
- ~395 lines of new i18n strings for configuration, MCP, and prompts operations

### Removed

- Category selection prompt in "Add Provider" interactive flow
- Category column from provider list tables in interactive mode

---

## [4.0.1-cli] - 2025-11-24

### Fixed

- Documentation updates and corrections

---

## [4.0.0-cli] - 2025-11-23 (CLI Edition Fork)

### Overview

Complete migration from Tauri GUI application to standalone CLI tool. This is a **CLI-focused fork** of the original CC-Switch project.

### Breaking Changes

- Removed Tauri GUI (desktop window, React frontend, WebView runtime)
- Removed system tray menu, auto-updater, deep link protocol (`ccswitch://`)
- Users must transition to command-line or interactive mode

### New Features

- **Dual Interface Modes**: Command-line mode + Interactive TUI mode
- **Default Interactive Mode**: Run `cc-switch` without arguments to enter interactive mode
- **Provider Management**: list, add, edit, delete, switch, duplicate, speedtest
- **MCP Server Management**: list, add, edit, delete, enable/disable, sync, import/export
- **Prompts Management**: list, activate, show, create, edit, delete
- **Configuration Management**: show, export, import, backup, restore, validate, reset
- **Utilities**: shell completions (bash/zsh/fish/powershell), env check, app switch

### Removed

- Complete React 18 + TypeScript frontend (~50,000 lines)
- Tauri 2.8 desktop runtime and all GUI-specific features
- 200+ npm dependencies

### Preserved

- 100% core business logic (ProviderService, McpService, PromptService, ConfigService)
- Configuration format and file locations
- Multi-app support (Claude/Codex/Gemini)

### Technical

- **New Stack**: clap v4.5, inquire v0.7, comfy-table v7.1, colored v2.1
- **Binary Size**: ~5-8 MB (vs ~15-20 MB GUI)
- **Startup Time**: <50ms (vs 500-1000ms GUI)
- **Dependencies**: ~20 Rust crates (vs 200+ npm + 50+ Rust)

### Credits

- Original Project: [CC-Switch](https://github.com/farion1231/cc-switch) by Jason Young
- CLI Fork Maintainer: saladday

---

## [3.7.1] - 2025-11-22

### Fixed

- Skills third-party repository installation (#268)
- Gemini configuration persistence
- Dialog overlay click protection

### Added

- Gemini configuration directory support (#255)
- ArchLinux installation support (#259)

### Improved

- Skills error messages i18n (28+ messages)
- Download timeout extended to 60s

---

## [3.7.0] - 2025-11-19

### Major Features

- **Gemini CLI Integration** - Third major application support
- **MCP v3.7.0 Unified Architecture** - Single interface for Claude/Codex/Gemini
- **Claude Skills Management System** - GitHub repository integration
- **Prompts Management** - Multi-preset system prompts
- **Deep Link Protocol** - `ccswitch://` URL scheme
- **Environment Variable Conflict Detection**

### New Features

- Provider presets: DouBaoSeed, Kimi For Coding, BaiLing
- Common config migration to `config.json`
- macOS native design color scheme

### Statistics

- 85 commits, 152 files changed
- Skills: 2,034 lines, Prompts: 1,302 lines, Gemini: ~1,000 lines

---

## [3.6.0] - 2025-11-07

### New Features

- Provider Duplicate
- Edit Mode Toggle
- Custom Endpoint Management
- Usage Query Enhancements
- Auto-sync on Directory Change
- New Provider Presets: DMXAPI, Azure Codex, AnyRouter, AiHubMix, MiniMax

### Technical Improvements

- Backend: 5-phase refactoring (error handling, commands, services, concurrency)
- Frontend: 4-stage refactoring (tests, hooks, components, cleanup)
- Hooks unit tests 100% coverage

---

## [3.5.0] - 2025-01-15

### Breaking Changes

- Tauri commands only accept `app` parameter (values: `claude`/`codex`)
- Frontend type unified to `AppId`

### New Features

- MCP (Model Context Protocol) Management
- Configuration Import/Export
- Endpoint Speed Testing

---

## [3.4.0] - 2025-10-01

### Features

- Internationalization (i18next) with Chinese default
- Claude plugin sync
- Extended provider presets
- Portable mode and single instance enforcement

---

## [3.3.0] - 2025-09-22

### Features

- VS Code integration for provider sync _(Removed in 3.4.x)_
- Codex provider wizard enhancements
- Shared common config snippets

---

## [3.2.0] - 2025-09-13

### New Features

- System tray provider switching
- Built-in update flow via Tauri Updater
- Single source of truth for provider configs
- One-time migration from v1 to v2

---

## [3.1.0] - 2025-09-01

### New Features

- **Codex application support** - Manage auth.json and config.toml
- Multi-app config v2 structure
- Automatic v1→v2 migration

---

## [3.0.0] - 2025-08-27

### Major Changes

- **Complete migration from Electron to Tauri 2.0**
- 90% reduction in bundle size (~150MB → ~15MB)
- Significantly improved startup performance

---

## [2.0.0] - Previous Electron Release

- Multi-provider configuration management
- Quick provider switching
- Import/export configurations

---

## [1.0.0] - Initial Release

- Basic provider management
- Claude Code integration
