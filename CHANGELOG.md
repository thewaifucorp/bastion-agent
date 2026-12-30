# Changelog

All notable changes to `bastion-agent` are documented here. Format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versioning is a
product/release number (see
[bastion-core's VERSIONING.md](https://github.com/thewaifucorp/bastion-core/blob/main/docs/VERSIONING.md)
for how that differs from the library crates it depends on).

## [Unreleased]

### Security

- **No slash command runs from untrusted content.** An email, or a message in
  a public Discord/Slack channel, could reach `/contest`, `/backend`, `/task`,
  `/schedule`, `/model` and `/logs` with the mapped owner's authority; only
  `/update` was blocked. All of them are now refused there. Direct messages
  and authenticated channels are unchanged.
- **bastion-core updated to `ef7c172`.** Untrusted content can no longer
  correct a memory in plain language, and after a turn reads outside content
  (a web page, a search result) its tools stay limited until that answer ends;
  the next message starts clean.

### Added

- **`[[model_endpoints]]`.** Any vendor with an OpenAI-compatible API, such as
  Maritaca, configured in `bastion.toml` and used as `<id>/<model>` everywhere a
  model is chosen (`/model`, routing, fallbacks, the web app). The key stays in
  `.env`; a paid model needs a `[pricing] overrides` entry. bastion-core updated
  to `4530e5f`.
- **`web_search`.** Finds the pages `browser` reads: one Google query through
  SerpAPI, returning title, link, snippet and date, marked untrusted. Needs
  `SERPAPI_API_KEY`; asks for approval like `browser`.
- **`[approvals] auto_approve`.** Exact capability names that run without
  asking, applied once at startup and logged. Wildcards are refused; empty by
  default, so nothing changes on upgrade.
- **`extras/model-bench`.** Runs one task through Bastion with several models
  (a fresh instance per run), writes a blind review sheet and scores it:
  verdicts and cost per model, including per-call tool costs.

## [0.5.1] — 2026-10-20

Security fixes from the review of 0.5.0. Patch: nothing to change on upgrade.

### Security

- **Approvals never carry hidden characters.** The invisible-character check
  now covers every default-ignorable and format code point, line and
  paragraph separators, and anything zero-width (combining marks, variation
  selectors). A call containing any of them is never `input_complete`, so no
  surface can approve it; the desktop tray's check uses the same list.
- **TUI approval bar is exact.** It counts as showing the whole call only if
  every wrapped row's drawn width fits the terminal, so an emoji sequence
  wider than its characters can't push part of a call off screen.
- **Bastionizer home is private.** `~/.bastion` is created `0700` with
  owner-only files inside; an existing home and `memory.db` are tightened on
  the next run. Bastionizer 0.1.1.

## [0.5.0] — 2026-10-19

Bastion beyond its own console. **Presence** is one contract every surface
reads and acts on — the TUI, the web app, the mobile app, the desktop tray
and a desk device — and **Bastion mode** lets Claude Code work as your
Bastion, with tool calls you approve from any of those surfaces. The
**Bastionizer** does the opposite: no daemon at all, a set of skills that
makes any agent act as Bastion.

Minor, not patch: a new `[presence]` config section and new
owner-authenticated `/presence/*` routes. Presence is on by
default (`[presence] enabled = false` turns it off); with no
`[[presence.rules]]` and no host plugin installed, nothing changes for
existing setups. Paired devices approve nothing until
`device_approvals = true`.

### Added

- **Bastionizer** (`extras/bastionizer`): makes any agent act as Bastion with no
  daemon. Six agentskills-format skills (`bastion`, `bastion-personas`,
  `bastion-memory`, `bastion-skill-forge`, `bastion-reminders`,
  `bastion-cabinet`) over one standard-library Python CLI: personas in
  Bastion's `SOUL.md` contract with keyword routing and weight history,
  memory in SQLite + FTS5 with the memupalace knowledge graph and soft
  forgetting, reminders with repeats and optional desktop notifications,
  skills the agent writes, logs, versions and rolls back, Cabinet briefs, and
  a status-line companion, and full-text search over past conversations
  (`session search|show|list`). Also a Claude Code plugin (`bastionizer`) whose
  hooks add the session brief and per-prompt routing, memories and due
  reminders, and store each turn for session search. Data in `~/.bastion`; `local-only` memories never reach hooks.
- **Presence** (`docs/en/presence.md`): one contract for every surface —
  `GET /presence/snapshot` (compact, cut to a device's capacity),
  `POST /presence/action` (approve, deny, persona, care, note) and
  `presence.updated` / `approval.*` / `presence.persona` on `/events`.
  Configured by `[presence]`; routes are owner-authenticated like
  `/companion`, and paired devices get their own scoped token.
- **Bastion mode for Claude Code** (`integrations/claude-code`): a plugin whose hooks
  run `bastion hook claude-code`. Claude receives the active persona, core and
  relevant memories and goals (egress-checked: `local_only` never leaves),
  `[[presence.rules]]` decide its tool calls (`allow`/`deny`/`ask`/`remote`),
  a `remote` rule waits for an approval from any surface, sessions feed the
  companion, and each turn leaves a `local_only` journal belief.
- `bastion presence status|persona|approve|deny|pair|devices|unpair`.
- Presence devices: `bastion presence pair <ip> <code>`, snapshot push with a
  heartbeat, and reference firmware for GeekMagic SmallTV Ultra (ESP8266) and
  Pro (ESP32, touch to approve) in `firmware/smalltv`.
- Web Buddy view and mobile app: sessions, approvals with countdown, persona
  switch, devices.
- Terminal UI: agents and approvals from presence — a highlighted bar shows
  the whole pending call (Ctrl+Y approve, Ctrl+N deny; approve only when the
  call is complete and fully on screen), `/agents`, `/approve`, `/deny`.
- Desktop shell (tray): agent status, attention icon, notifications, and
  Approve/Deny menus — or "Review in Bastion…" when a call can't be shown
  whole.
- CI: `firmware` job (PlatformIO) and `linux-binary` artifact for trying a
  branch without a local build;
  `bastionizer` job (Python 3.9 and 3.12).

## [0.4.0] — 2026-10-15

Pins `bastion-core` at `v0.8.0` (`daa1560`): model pricing and metered calls
that fail closed (bastion-types 0.4.0, bastion-runtime 0.5.0), the `claude`
runtime (bastion-agent-runtime 0.4.0), signed extension packs
(bastion-extension-protocol 0.2.0), and the multi-device mesh from `v0.7.0`.

Minor, not patch (bastion-core `docs/VERSIONING.md` §7.2): upgrading is not
transparent — `acp_claude`/`acpx_claude` selections migrate to `claude`,
`bastion connect claude --setup-token`/`--import-host` are gone, a metered
model with no price is now refused before the call (`[pricing] overrides`),
`[devices]`, `[pricing]`, `[sandbox]`, `[workspace]` and `[sidecars]` are new
configuration sections, git writes need approval, and the extension loadout
table gains a `provenance_json` column (migrated in place).

### Added

- **Verified trust tier for extension packs (BEX-03).** A pack may ship
  `pack.toml.sig`, a detached Ed25519 signature over every file in the pack
  directory. It is verified against the `official` keys compiled in from
  `keys/official.pub`: a verifying signature installs the pack (and every
  member extension) as `official`; no signature or a publisher with no known
  key installs as `local`; a malformed or non-verifying signature refuses the
  install before anything is copied (checked at preview and again at commit).
  The permission review and `/extension list` show the tier; the lockfile and
  the persisted loadout record it (new `provenance_json` column, migrated in
  place), so restart, upgrade and rollback keep each version's tier; every
  decision emits an `extension_trust_decision` event. The tier stays
  informational — enforcement never reads it. No official key is published
  yet, so every pack installs as `local` until one is added. Requires
  bastion-core with `bastion-extension-protocol` 0.2.0 (bastion-core#39).

- **Model prices for budgets (`[pricing]`, BUP-01..05).** Budgets
  (`agent.daily_budget_usd`, a task's `max_cost_usd`, `[reflector] budget_usd`)
  are priced per model from the Langfuse table packaged with bastion-core,
  cache and reasoning tokens included. `[pricing] overrides` names a file in the
  same format that wins over it; `[pricing] attribute_namespace` sets the
  prefix of the cost span attributes (default `bastion`). A metered model with
  no price is refused before the call with an error naming the model and the
  override. Every model call of a turn — routing, persona, Cabinet, tool loop,
  compaction — and the Reflector's are traced (`chat {model}` spans with
  `<ns>.cost.usd`/`price_table`/`billing`/`owner`) and charged; Ollama,
  subscriptions (Codex, Copilot) and agent harnesses cost `0` and never consume
  the budget. Adaptive `Pursue` tasks fill `cost_usd` (`0` on a harness
  login). Requires the bastion-core pin that ships `bastion_runtime::pricing`.

- **Claude subscription as a conversation runtime: `/backend use claude`.**
  A Claude Pro/Max subscription is used only through Claude Code itself — the
  installed, unmodified `claude` binary under the user's own login — driven by
  bastion-core's new `ClaudeCodeRuntime` (stream-json, one process per
  conversation). Before Claude writes a file or runs a command the turn stops
  with the diff for the owner's `sim`/`não`; the Claude session is the child
  of the Bastion session and is reattached after a restart; it reaches
  Bastion's memory, personas, goals, capabilities and (read-only) tasks
  through Bastion's own MCP server, every call under Bastion's capability,
  egress and approval policy; its usage is recorded as subscription usage at
  no metered cost. Bastion never calls Claude with the subscription, never
  reads `~/.claude`, never sees the login token, and withholds every
  `ANTHROPIC_*` variable and other credential from the binary. Claude in
  Bastion's own loop keeps using an API key, Bedrock or Vertex.

- **One agent across your devices** (spec `multi-device-brain-and-nodes`). This
  install can be the owner's **primary** or a **node** of it.
  - `bastion node init|pair|run|promote` and a `[devices]` config section.
  - The primary serves `GET /node` (a node dials in, never listens) and a
    `/devices/*` API for pairing, approval, grants, revocation and
    reconciliation conflicts, plus public `GET /devices/primary` discovery.
  - A **Devices** view in the web app: primary status ("primary offline" when
    none answers), enrollment approvals, per-device grants and revocation, and
    the conflict queue. Device administration uses the daemon operator token.
  - A node runs confined primitives — `system.run`, `file.read`, `file.write`,
    and on Windows the UI Automation primitives `ui.snapshot` / `ui.act`
    (scoped to granted apps, approval-gated, out-of-workspace `desktop/uia`
    helper). Each granted capability appears to the model as
    `<device>_<capability>` and still passes persona/egress/approval on the
    primary before it is sent.
  - A replica node keeps the memory event log encrypted at rest (key in the
    system vault); `promote` rebuilds it into a live primary, and a returning
    ex-primary's writes are reconciled (union, with a conflict queue).
  - `desktop/shell` (`bastion-shell`): a Windows tray app embedding the
    primary's web app in a WebView2, with a Stop that cuts the local node and a
    per-user installer.
  - Secrets a node keeps, dormant until promotion (BMD-18, BMD-29..33): the
    owner grants secrets per device (`PUT /devices/{id}/secrets`), the primary
    seals each to the device's own secrets key, the node stores ciphertext only
    and cannot open it while a node; `bastion node promote` with the pairing
    passphrase installs them. A rotation reseals on reconnect; revocation wipes
    them.
  - New Windows CI job for the daemon's device code and the UI helper.
  - Docs: [Devices](docs/en/devices.md) / [Dispositivos](docs/pt-br/dispositivos.md).
- **Claude Code as a governed conversation runtime — `acp_claude`** (superseded
  within this release by the `claude` runtime; see Changed). With the
  `claude` CLI installed and logged in, the runtime registry offers
  `acp_claude`: Bastion speaks ACP to Claude Code directly
  (`claude-agent-acp` on `PATH`, else `npx -y
  @agentclientprotocol/claude-agent-acp@0.81.2`), confined like the other
  harnesses. Every file write or command Claude asks for parks the turn with
  the request and its diff until the owner answers `sim`/`não`; the Claude
  session keeps its context for the conversation; each answer records the
  files edited. The session does not load the operator's Claude Code settings,
  `allow` rules, hooks, plugins, skills, account MCP servers or auto memory.
  Runtime health probes now run concurrently.
- **Harness MCP bridge** (`harness_bridge`, `mcp-server` feature): when an
  `acp_*` runtime is registered, the daemon serves Bastion's MCP server on
  `127.0.0.1:<ephemeral>` with one 256-bit token per owner, minted on first
  use and kept in memory, and hands it to each runtime session. Claude Code
  sees Bastion's capabilities as `mcp__bastion__*`, pre-allowed on the Claude
  side because Bastion's own policy (egress, approval queue) decides each call.
  `tests/harness_bridge.rs` drives it as a standard MCP client;
  `tests/acp_claude_live.rs` (ignored; real Claude Code) proves the parked
  write, the approval, the bridge call and the isolation end to end.

- **Native desktop install — `installer.sh --native`** (Linux, macOS). Builds
  `bastion`, keeps state in `<install>/data`, writes `bastion.native.toml`
  (merged over `bastion.toml` through the new `BASTION_CONFIG_OVERLAY`) with
  `[sandbox] mode = "required"`, installs the sidecars and registers a user
  service (systemd `--user` unit with `NoNewPrivileges`, or a launchd agent).
  `--with-voice` adds the voice sidecar. `bastion connect` logs in with the
  host's own CLI (`BASTION_NATIVE=1`), and `bastion update --apply` updates a
  native install natively, rolling back on a failed health check.
- **Native sidecars on Unix sockets, confined with no network**
  (`[sidecars] enabled`, `src/sidecars.rs`). The daemon supervises memupalace,
  skill-writer, self-improving and voice (restart with backoff, stderr to
  `data/sidecars/logs/`), each under the OS sandbox with the network blocked:
  code and virtualenv read-only, its own data dir writable (skill-writer also
  the skills dir, self-improving reads it), models downloaded at install time.
  Each listens on `<run dir>/<name>.sock` (`MCP_UNIX_SOCKET`; the run dir is
  `BASTION_RUN_DIR`, else `$XDG_RUNTIME_DIR/bastion`, else
  `$TMPDIR/bastion-<uid>` — short, because socket paths are capped at ~104
  bytes; longer paths are refused with a clear error) and reaches
  memupalace and the daemon's `/api/infer` through their sockets
  (`MEMUPALACE_SOCKET`, `CORE_GATEWAY_SOCKET`); the daemon connects with
  `url = "unix:<socket>"`. `/api/infer` listens on `<run dir>/infer.sock` and
  opens TCP only when `BASTION_INFER_ADDR` is set explicitly. Without a
  sandbox no sidecar starts. In a container nothing changes: without those
  variables the sidecars listen on TCP as before.

- **Codex subscription login in the browser.** `[subscriptions.codex] login =
  "browser"` makes `/auth connect codex` print an authorize URL and receive the
  redirect on `127.0.0.1:1455` (falling back to `1457`, the only two ports
  OpenAI accepts), instead of showing a device code. The listener binds
  loopback only, before the URL is shown; a callback is checked against the
  login's state before anything else, stray requests and foreign states are
  answered without ending the login, and a refusal at OpenAI ends it as
  `ReauthRequired` with nothing exchanged. The browser tab shows the real
  outcome, after the exchange. Default stays `device`, which is the only mode
  that works on a VPS or in a container: upgrading changes nothing.
- `docs/{en/configuration.md,pt-br/configuracao.md}` document the subscription
  flow end to end (`/auth connect`, `/model codex/<model>@<profile>`,
  `/model status`) and how it differs from the TUI's `/connect codex`.

### Changed

- **Only the current primary refreshes subscription credentials (BMD-32).**
  On a multi-device installation the subscription service checks the
  primary's epoch fence (`EpochFence::may_refresh`) before every login,
  refresh and upstream revocation: a node never makes them, and an ex-primary
  stops as soon as it learns a newer epoch exists (`RefreshRefused`), so the
  provider's refresh-token reuse detection cannot revoke the new primary's
  token family. `disconnect` on such a device removes the profile locally only.
  Single-device installations are unchanged.
- **`bastion connect claude` and `/connect claude` only check** that Claude
  Code is installed and signed in (`claude --version`, `claude auth status`,
  exit codes only) and say how to sign in (`claude auth login`, or its
  `docker compose exec` form). They no longer run the login; the TUI no
  longer suspends to run it either. Codex and OpenCode are unchanged.
- **Removed `bastion connect claude --setup-token` and `--import-host`.** The
  first minted a long-lived Claude token, the second copied `~/.claude` into
  the container; neither is compatible with using the subscription only
  through the user's own login in the unmodified binary.
- **`acp_claude` and `acpx_claude` are no longer registered.** Both ran
  Claude Code through `claude-agent-acp`, an Agent SDK application, on the
  subscription login. A saved `/backend` selection, `[backend]`
  conversation/task runtime, or `/backend use` naming either resolves to
  `claude`. The installer's Claude option now selects `runtime:claude`.
- The harness MCP bridge token now carries `tasks:read` (`get_task`,
  `list_tasks`); creating, steering and cancelling tasks stay with the owner.
- A runtime session reattached after a restart gets the MCP bridge again
  (bastion-core `ResumeSpec::mcp_bridge`).
- **Core pin advances from `v0.3.3` (`aece48b`) to `v0.8.0`** through `v0.4.0`
  (`ea2ece1`: direct ACP adapter, proposed diffs on permission requests,
  STABLE/VOLATILE prompt caching), `v0.5.0` (`b8073c9`: `bastion-sandbox`,
  confined harnesses, MCP over Unix sockets), `v0.6.0` (`4af1d42`: governed
  runtime-backed conversation, MCP bridge), `v0.6.1` (`c478c0b`: Claude on
  Bedrock/Vertex in the native loop, `memory_store`/`memory_revoke`) and
  `v0.7.0` (`277627b`: multi-device mesh). Test fixtures that build
  `PermissionRequest` now set `edits`.
- **Claude in the native loop through a cloud account.** `/model
  bedrock/<model id>` and `/model vertex/<model id>` (catalog entries for the
  4.5 family; any id works), `/connect bedrock` and `/connect vertex` with the
  credential steps, and the `/connect` overview says whether a Bedrock region
  or Vertex project is set. See Configuration → "Claude in Bastion's own loop".
- **The agent can finally save its identity.** `memory_store` and
  `memory_revoke` are registered: the onboarding had been asking for a tool
  that did not exist, so every agent asked for an identity forever (and a
  harness answered by writing its own memory files). Core beliefs are only
  the identity; revoking asks the owner.
- The direct Anthropic provider no longer prints every token to the daemon's
  stdout and no longer drops server-sent events split across network reads.
- **The installer's Claude Code option and `/connect claude` now point at
  `acp_claude`** (was `acpx_claude`). Existing selections are kept.
- **Bastion MCP server:** a token in the `x-bastion-token` header or
  `Authorization: Bearer` now authenticates (standard MCP clients cannot set
  `_meta`); `bastion://memories` and `bastion://goals` are read as the token's
  owner instead of the daemon's local owner; the HTTP transport lists its
  tools (rmcp's `Router` wrapper used to answer `tools/list` with none).

### Security

- **OS sandbox for everything the daemon runs** (`bastion-sandbox`, new
  `[sandbox] mode = "auto" | "required" | "off"`, default `auto`). The backend
  is detected once at startup (bubblewrap; Landlock + seccomp where Ubuntu
  24.04+ blocks unprivileged namespaces; Seatbelt on macOS) and the `bastion`
  binary is its own helper (`__bastion-sandbox`, forwarded first thing in
  `main`, which now builds the tokio runtime itself).
  - Agent harnesses (`codex_app_server`, `acpx_claude`, `acpx_opencode`) run
    confined to `<workspace>/<owner>` plus their CLI's own state dirs
    (`~/.codex`; `~/.claude`, `~/.claude.json`, `~/.acpx`, `~/.npm`; the
    OpenCode dirs) and only the session's `env.allow`; they keep the network.
    `/backend` reports their sandbox coverage as `Partial`.
  - The git pack runs confined: the workspace is the only writable path, no
    network.
  - Subprocess extensions use the shared sandbox instead of their own
    bubblewrap + seccomp builder, so they now work where bubblewrap cannot
    create namespaces and on macOS. **Breaking for extension authors:**
    `FsScope::WorkspaceRo/Rw` no longer mounts the workspace at `/workspace`
    (the child's cwd is the real workspace), and `FsScope::Paths` grants are
    at their real paths (`BASTION_GRANTED_PATH_<n>` now holds the real path,
    not `/grants/<n>`).
- **Workspace is explicit, never the daemon's current directory.** New
  `[workspace] root` (or `BASTION_WORKSPACE_DIR`), defaulting to
  `$BASTION_DATA_DIR/workspace` or the platform data directory, created `0700`.
  The git pack, `FsScope::Workspace*` subprocess extensions and external agent
  runtimes (via `AgentLoop::with_runtime_workspace_base`) all use it. Before,
  "workspace" was wherever the daemon was launched — `/` in Docker, often
  `$HOME` natively. Compose sets `/bastion-data/workspace`.
- **The git pack no longer inherits the daemon's environment or runs
  repository code.** `CliCapability` clears the child environment (only
  `PATH`/`LANG`/`LC_ALL` plus what the preset declares). The git presets turn
  off system and global git config, point `HOME` at the workspace, fix the
  commit identity, and force `core.hooksPath=/dev/null`, `core.fsmonitor=false`
  and no external diff or pager on every call — a hook committed into a
  repository no longer runs.
- **Breaking: git writes need approval.** `git` keeps `status`/`diff`/`log`
  without approval; the new `git_write` does `init`/`add`/`commit`/`branch`,
  approved per call. `git-capability` 1.1.0 (software-sdlc pack) declares
  both; an install of 1.0.0 keeps working read-only (logged as
  `git_write_not_declared`) until the pack is reinstalled.

### Fixed

- `src/mcp/server.rs`: `check_control_plane_scope` returns `MissingScope`
  instead of a ready-made `CallToolResult`, which trips
  `clippy::result_large_err` on Rust 1.97. `call_tool` builds the same
  `forbidden: <scope>` soft error as before.

## [0.3.0] — 2026-08-06

### Changed

- **Breaking:** the daemon operational probes are now `GET /health` and
  `GET /ready`; Docker, Compose, the installer, TUI and bundled web app now
  use the canonical paths, with no compatibility aliases.

### Added

- **Expansion Packs survive a daemon restart; installed skills load at
  boot (release 0.3.0 gate)** — closes two gaps `extension_command.rs`'s
  own module doc used to disclose:
  - `SqliteExtensionStore` (`src/extension/persistence.rs`) — same
    `spawn_blocking` + WAL pattern already used 3x in this crate. Never a
    second source of truth for WHETHER something is active: it only
    records enough (owner, manifest, a `ReconstructKind` tag) to
    reconstruct the exact same `Arc<dyn ExtensionInstance>`
    `install_one_extension`/`install_git_capability` build live, and
    `reload_persisted` re-`install()`s each row through `ExtensionHost`'s
    own already-atomic path at boot — never a second activation
    mechanism. `/extension install`/`revoke` write through the store at
    the same call site the in-memory operation already succeeds at.
  - `main.rs` calls `SkillsLoader::load_all` once at boot (env
    `SKILLS_DIR`, same convention `SkillReloadObserver` already used for
    a single-file rescan) — `SkillsLoader::load_all` existed, tested, but
    had zero call sites in `main()` before this.
  - `GET /loadout`'s `skills` and `extensions` fields both report what was
    actually found — `extensions` is filled in by a live handle
    `daemon_loop` writes once `reload_persisted` has run (it's constructed
    later in boot than the rest of the snapshot; see
    `loadout::LoadoutState::extensions_live`'s doc comment), not baked into
    the same frozen `Arc` as everything else `GET /loadout` reports.
  - Upgrade/rollback of already-installed packs were already implemented
    and tested (`host.rs`) — not new work here. Remote **signed**
    installation remains out of scope for `0.3.0`, already documented in
    `extension/review.rs`.
  - `revoke_commit` clears the persisted record BEFORE deactivating the
    extension in memory (fail-closed): a persistence failure now blocks
    the whole revoke instead of reporting success while leaving a
    reactivatable record on disk. `reload_persisted` checks each row
    against the SAME fixed permission ceiling the original install used
    (per `ReconstructKind`), not the row's own `manifest.permissions`
    checked against itself — the latter is a no-op check by construction.
  - **A pack's skills are now operationally usable by the agent, not just
    listed at `/loadout`.** Before this, `SkillsLoader::load_all`'s
    boot-time scan only ever fed `GET /loadout`'s display — nothing
    consumed its result to hand the agent anything to act on, so an
    installed skill was observable but never actually reachable in a
    turn (no tool anywhere could read a skill's content; `skill-writer`'s
    own MCP surface only ever exposed `create`/`edit`/`rollback`/`list`,
    never a read). Two new pieces close that: `skill` (`SkillCapability`,
    `src/agent/skills.rs`), a capability the agent calls with a name to
    read that skill's full `SKILL.md` content — registered at boot
    alongside every other capability; and `SkillCatalogProvider`, a
    `TurnContextProvider` that injects validated canonical directory ids
    into every turn's system prompt so the agent knows what's available to
    call `skill` on in the first place. Author-controlled frontmatter name
    and description are deliberately excluded from that prompt block;
    `ContextBlock` is concatenated directly into the system prompt, so
    treating pack metadata as a trusted catalog would create a prompt-
    injection path. Both re-read
    `skills_dir()` fresh on every call (no cache to go stale) — a skill
    installed mid-session is usable on the very next turn, no restart
    needed, unlike almost everything else in this gate. `SkillCapability`
    is explicitly untrusted output (`is_trusted() == false`) despite being
    `is_local()`: skill content is pack-author-supplied text, not
    core-authored, so SEC-04 spotlighting still applies.
  - Docker Compose now gives extension-pack skills their own persistent,
    core-writable `/extension-skills` named volume while retaining `/skills`
    as the read-only skill-writer surface. `SkillsLoader`, the per-turn
    catalog, and the `skill` capability scan both roots in deterministic
    order; operator-managed `/skills` entries win on duplicate ids, so a pack
    cannot shadow them. Native installs keep the historical single-directory
    default unless `EXTENSION_SKILLS_DIR` is explicitly configured.
  - 20 new tests: persistence round-trip/overwrite/remove
    (`extension::persistence`), a full persist→simulated-restart→reload
    proof, revoke clearing the persisted record too, one corrupt sibling
    row never blocking the others from reloading, an authority-escalation-
    on-reload regression test (`extension_command`), and coverage for the
    new `skill` capability/provider — content round-trip, path-traversal
    and unknown-name rejection, trust classification, prompt-safe canonical
    catalog ids, and a pack-install → restart-simulation → agent-read
    integration test (`agent::skills`); plus deterministic store-failure
    coverage for fail-closed revoke and a route-level assertion that
    `/loadout.extensions` overlays the post-reload state.
- **Live end-to-end proof of the subscription-provider flow (release 0.3.0
  gate)** — `tests/providers_e2e_live.rs`, opt-in (`#[ignore]`, `cargo test
  --test providers_e2e_live -- --ignored --nocapture`, same convention as
  `tests/agent_runtime_backend_live.rs`). Connects a real Codex/ChatGPT
  account through `/auth connect` (real device-code flow, needs a human to
  approve in a browser within 15 minutes), runs one real inference turn
  through the resolved subscription-backed provider, checks `/model status`
  reports `ExecutionOwner::Bastion`, simulates a daemon restart by rebuilding
  `SubscriptionAuthService` against the same sqlite file, then confirms
  `/auth status` still reports the credential as ready and `/auth
  disconnect` actually removes it. Exercises the real command glue
  (`src/agent/auth_command.rs`, `src/agent/model_status_command.rs`), not a
  bypass around it. Requires manual approval to run (spends real inference
  tokens); `cargo test --test providers_e2e_live --no-run` and `cargo
  clippy --all-targets` both stay green without running it.
  - The live model defaults to `gpt-5.6-sol`, verified with Codex CLI 0.146.0;
    the previous `gpt-5` default is rejected for ChatGPT-authenticated Codex
    accounts with HTTP 400 before inference starts.
  - **GitHub Copilot stays Core-only for 0.3.0.** Confirmed via a full grep
    of `bastion-agent`: zero references to Copilot outside a single negative
    test assertion (`subscription_auth.rs`, `!service.is_registered("copilot")`).
    The Copilot connector (`bastion-core`'s `feat/copilot-subscription-connector`)
    is not wired into this crate's composition root — agent-side wiring is a
    follow-up, consistent with how Codex's connector shipped first and was
    wired here separately.
- **Installer dry run + sqlite schema audit (release 0.3.0 gate)** — ran
  `installer.sh --prepare-only` against a fresh, isolated clone (not the
  local checkout — `installer.sh`'s own `script_dir()` auto-detection
  silently prefers a local checkout with `Cargo.toml`+`docker-compose.yml`
  over `--dir` when run FROM one, a real footgun worth knowing about when
  testing this script). Clone, `.env` generation (fresh
  `APP_JWT_SECRET`/`BASTION_BOOTSTRAP_TOKEN`/`BASTION_INFER_TOKEN`/
  `BASTION_UPDATER_TOKEN`, `0600`), and the missing-provider-key warning
  all worked cleanly.
  - Audited every `CREATE TABLE` in this crate against the `v0.2.4` tag
    (`git diff v0.2.4` on each store file): zero schema-relevant diff on
    any pre-existing table — every change since 0.2.4 added a brand-new
    table (`codex_token`, `provider_credential_state`,
    `subscription_profile_label`), never altered an existing one. Also
    confirmed no `DROP`/`RENAME` DDL anywhere in this crate or in the
    pinned `bastion-core` crates that share `session.db_path`.
    `bastion-runtime`'s `SqliteMemory` does run real migrations
    (`ALTER TABLE sessions/beliefs ADD COLUMN ...`, best-effort and
    idempotent) — additive-only, same discipline, not a gap.
  - **Fixed**: `BASTION_DATA_DIR` (`src/config.rs::apply_data_dir_defaults`
    — a real, tested, single-portable-state-dir convention that fills in
    `BASTION__SESSION__DB_PATH`/`BASTION__LOGGING__LOG_PATH`/
    `BASTION_SECRETS_DIR`/`BASTION_PERSONAS_DIR`/`BASTION_COMPANION_PATH`)
    was undocumented in `.env.example` — only the granular
    `BASTION__SESSION__DB_PATH` override was shown. Added.

- **Release-gate status, stated plainly — what's automated-verified vs. what
  still needs a human before this ships**: none of the bullets above should
  be read as "gate closed." Specifically:
  - `docs/en/release-surfaces.md`'s manual UAT checklist (onboarding,
    model switching, `/connect` flows, restart recovery, loading/error
    states) **has now been executed by hand against `/app` and the TUI** —
    every item is checked `- [x]` in that document.
  - `tests/providers_e2e_live.rs` is `#[ignore]`d by design (needs a
    human to approve a real device-code login within 15 minutes and
    spends real inference tokens) — a green CI run proves this crate
    compiles against the real command glue, never by itself that the live
    connect→infer→restart→disconnect flow actually completed end to end.
    **Update**: it has now actually been run to completion against a real
    Codex/ChatGPT account, twice — an initial run surfaced a real bug (the
    then-pinned core sent `stream: false`/`max_output_tokens` against a
    backend that's SSE-only, HTTP 400; fixed upstream in
    `thewaifucorp/bastion-core#23`), and the final rerun against released
    `bastion-core v0.3.3` passed outright: device-code connect, real
    inference on `codex/gpt-5.6-sol` (exact marker match), `/model status`
    reporting the right owner/model/profile, a simulated restart
    (`SubscriptionAuthService` rebuilt from the same sqlite file),
    post-restart `/auth status` still `ready`, and `/auth disconnect`
    actually removing it — `1 passed`, ~50s, no credentials left behind
    (temporary database, dropped after). Not run at all for Claude/OpenCode
    subscriptions.
  - The "installer dry run + sqlite schema audit" bullet above is exactly
    that: a fresh-clone dry run plus a table-by-table schema diff against
    `v0.2.4`. Neither is a real `v0.2.4` → `v0.3.0` upgrade: there is no
    reproducible evidence in this release of `installer.sh` run against
    an actual `v0.2.4` deployment with real session/credential/task data,
    confirming that data survives, and confirming `bastion update`'s
    rollback path actually restores a working `v0.2.4` afterward. That
    remains an open item for whoever has a real `v0.2.4` deployment to
    test it against.

- **`cabinet` routing class gains a real model knob (CAB seam, agent-side
  wiring)** — repins `bastion-core` to the commit adding `bastion-personas`
  0.2.1's `PersonaResponder::with_cabinet_provider` (CAB-01..04). `main.rs`
  resolves `routing.rules`' `cabinet` entry once at boot into its own
  `Arc<RwLock<_>>` provider handle (genuinely distinct from the turn's own
  `provider` — never sharing its Arc) and wires it into the
  `PersonaResponder` the composition root builds. `RouteClass::Cabinet`
  moves to `supported: true` on `GET /routing` (next-restart semantics,
  same as `reflection`/`compaction` — not hot). `None` (no rule configured,
  or an unconstructible one) is byte-identical to pre-seam behavior —
  Cabinet keeps using the turn's own provider.

- **`pursue_task` routing class gains a real model knob (SEAM-03/04)** —
  repins `bastion-core` to the commit adding `bastion-agent-runtime`
  0.1.1's `SessionSpec`/`TaskInput::model_hint` (SEAM-01/02). `main.rs`
  resolves `routing.rules`' `pursue_task` entry once at boot into
  `pursue_task_model_hint`, threaded through `daemon_loop` to every
  `RuntimeTaskExecutor` a delegated task spawns
  (`adaptive/exec.rs::coding_cycle`/`run_coding_pursue`/`run_delegated`).
  `RouteClass::PursueTask` moves to `supported: true` on `GET /routing`
  (next-restart semantics, same as `reflection`/`compaction` — not hot).
  `None` (no rule configured) is byte-identical to pre-seam behavior; the
  harness still decides whether to honor a `Some` hint, since not every
  protocol exposes model selection. Corrects the `[0.2.4]` entry below,
  which predates this seam and still lists `pursue_task` as unsupported.

- **`/model <provider_id>/<model_id>[@profile]` — subscription-backed
  providers in the native `AgentLoop`** (BACOMP-01..05, `src/subscription_auth.rs`,
  `src/agent/command.rs`). Closes the gap between "connect an account"
  (`/auth connect`) and actually using it for inference: `SubscriptionModelProvider`
  is the connector-owned counterpart to `SubscriptionLoginFlow` — turns a
  refreshed `ResolvedProviderCredential` into a real `Provider` — and
  `SubscriptionAuthService::resolve_provider` refreshes through the SAME
  lifecycle `/auth connect` already proves works, then hands the connector's
  factory the model id. `/model` hot-swaps into it exactly like any
  API-key model (same `Arc<RwLock<Box<dyn Provider>>>` write `/model`
  already used) — no new session, no restart (BACOMP-04).
  - `<provider_id>` is checked against the REGISTERED connector map
    (`SubscriptionAuthService::is_registered`) before being treated as a
    subscription selection, never guessed from the `/` alone — OpenRouter's
    own `vendor/model` slugs (`meta-llama/llama-3.3-70b-instruct:free`) are
    `/`-shaped too and must keep resolving as API-key models exactly as
    before.
  - A refresh failure (revoked/expired/reauth-required, or any other typed
    lifecycle error) propagates and ends the command there — BACOMP-03:
    this path has no other reference to fall back to.
  - Still connector-agnostic: `bastion-providers::codex`'s concrete adapter
    (implementing both `SubscriptionLoginFlow` and `SubscriptionModelProvider`)
    is not wired into the composition root yet — same external dependency
    `subscription_auth`'s own module doc already discloses (this repo's
    `bastion-providers` pin needs to advance past v0.3.1 first). Until then
    `/model codex/...` falls through to ordinary `resolve_provider` handling
    like any other unregistered prefix.
  - 7 new tests: prefix/profile parsing (including the OpenRouter-slug
    non-collision case), an end-to-end `/model` swap through a fake
    connector, and an unregistered-prefix fallthrough proof.

- **`SqliteCredentialStateStore`** (`src/provider_credential_state.rs`), the
  host-owned implementation of `bastion_runtime::provider_auth::
  CredentialStateStore` — the port `ProviderCredentialLifecycle` (Core PR #7)
  coordinates against but does not implement, since persistence is
  deliberately a host concern. Without it the lifecycle ran in memory only:
  cooldown, the consecutive-failure counter, `ReauthRequired` and `Revoked`
  were all lost on restart — a revoked credential went back to being
  attempted, and a grown backoff reset to its first step.
  - `compare_and_swap` stores the whole `CredentialLifecycleRecord` as one
    JSON column, compared by exact string equality (the type tree has no
    `HashMap`/`HashSet`, so serialization is deterministic): `expected: None`
    is a conditional `INSERT OR IGNORE` (first write wins the primary-key
    race), `expected: Some(record)` is an `UPDATE ... WHERE record_json = ?`
    (a mismatched or deleted row matches zero rows). Exactly one atomic
    SQLite statement per call — no torn writes to recover from, no explicit
    transaction needed.
  - Scoped by the full `ProviderAuthRef` (`owner_id` + `provider_id` +
    `profile_id` together) in the primary key, never `profile_id` alone —
    two owners reusing the same profile name get independent records.
  - Tested directly (8 new unit tests: concurrent CAS races, cross-owner
    isolation, restart survival) AND by driving the real
    `ProviderCredentialLifecycle` engine end to end against it
    (`tests/provider_credential_state_lifecycle.rs`) — including the exact
    regression this closes: a revoked credential is never retried again,
    even across a simulated restart, without ever calling the refresher.

- **`SubscriptionAuthService`** (`src/subscription_auth.rs`) + the `/auth`
  cockpit (`src/agent/auth_command.rs`, `bastion auth connect|list|status|disconnect`) —
  Bastion Agent — oferecer login e gestão de assinaturas (BAAUTH-01..05). Core
  delivers the neutral mechanism (`ProviderCredentialLifecycle` +
  `CredentialStateStore`, above) but conducting an OAuth flow, mapping an
  owner to a credential, and making reauth/revocation legible across
  daemon/TUI/CLI was still missing — this closes that gap.
  - Connector-agnostic by construction: depends only on Core's
    `provider_auth` contracts and a new, local, non-secret label table
    (`subscription_profile_label`, `owner_id`+`provider_id`+`profile_id`
    primary key — same pattern as `provider_credential_state.rs`). A
    connector plugs in as one `ConnectorRegistration` (its
    `SubscriptionLoginFlow` + a `ProviderCredentialLifecycle` wrapping its
    refresher) in the composition root — **no connector is registered yet**
    (`bastion-providers::codex` lives on a separate, not-yet-merged
    `bastion-core` PR; wiring it in once this repo repins past it is a thin
    adapter, not a redesign — see the module doc).
  - `connect` conducts the flow, then proves the credential actually
    resolves (`lifecycle.refresh`) before writing anything — a
    cancelled/denied consent leaves nothing behind to clean up.
  - `disconnect` revokes upstream when the connector is registered and
    supports it, then always removes the local record regardless (BAAUTH-05)
    — local intent wins over vendor support, same contract
    `ProviderCredentialLifecycle::revoke` itself already guarantees.
  - New CLI verb family (`bastion auth ...`) deliberately separate from the
    existing `bastion connect <provider>` (host-CLI-inside-container login,
    an unrelated flow) to avoid silently changing what that verb does.
    `/auth` is console-only in `command_catalog.rs` (same tier as
    `/credential`) — a device-code poll can run for minutes, which has no
    business blocking a webhook/channel request thread.
  - 20 new unit tests: cancelled-consent cleanup, cross-owner isolation,
    restart survival, unregistered-provider error clarity, and a canary-value
    assertion that no returned/persisted record path can ever carry the
    underlying secret material (BAAUTH-01/02).

- **`/schedule add daily` honors named IANA timezones (DST-aware)**
  (`src/adaptive/schedule.rs`, `src/agent/schedule_command.rs`). New syntax
  `/schedule add daily <HH:MM>@<IANA zone> <intent>` (e.g.
  `09:00@America/Sao_Paulo`), alongside the existing fixed-offset form.
  `ScheduleSpec::tz` — persisted since `bastion-agent#16` but never read — is
  now the dispatch key: `None` is byte-for-byte the original fixed-offset
  behavior (`next_daily_fire`), `Some(zone)` resolves against that zone's
  actual DST-aware offset (`next_named_zone_daily_fire`, new dependency
  `chrono-tz`), with an explicit, documented gap/fold rule instead of a
  guess: a **gap** day (the wall-clock time does not exist, e.g. a
  spring-forward jump) is skipped entirely, resuming the next calendar day;
  a **fold** day (the time occurs twice, e.g. fall-back) fires at the
  EARLIEST occurrence. An unrecognized zone name is refused at `add` time
  with a clear error, never silently deferred to the firing loop's
  degenerate-schedule fallback. `/schedule list` renders the zone name
  instead of a numeric offset for these schedules, since a named zone's
  actual offset varies with DST.

- **Per-bundle invoke credential for the extension-UI surface**
  (`src/extension/ui.rs`). `GET /ext-ui/{id}/{*path}` now mints a fresh,
  short-lived credential (`extinv_` prefix, 32 CSPRNG bytes, 30 minute TTL)
  whenever it serves an HTML asset, injected into the page as `<meta
  name="bastion-invoke-token" content="...">` right after `<head>`. A served
  bundle reads that tag and sends it back as `x-bastion-ext-invoke-token` on
  every `POST /ext-ui/{id}/invoke` call; the route now returns `401` before
  ever reaching `ExtensionUiHost::invoke` if the header is missing, unknown,
  expired, or was minted for a DIFFERENT extension id. Closes the gap the
  module's own doc disclosed: sandboxed script runs in an opaque origin and
  cannot be handed the operator's daemon token, so `/invoke` previously had
  no per-request identity check at all beyond the network-level mount gate
  (`[extension_ui] enabled` + `BASTION_DAEMON_TOKEN`) — anyone who could
  reach the mounted router could invoke on behalf of the one fixed owner.
  The credential carries no scope of its own and never widens what
  `/invoke` may do — `PermissionSet.allows_capability` is unchanged and
  remains the sole authority gate. `ExtensionUiHost::deregister` now also
  purges every live credential for that extension id, so
  uninstalling/disabling mid-session invalidates any page still holding
  one.

### Changed

- **`POST /v1/credentials` no longer returns the plaintext token** (breaking
  wire change to this opt-in, off-by-default route). It now returns a
  one-time-use `retrieval_ref` + `retrieval_expires_at` (5 minutes); redeem
  the actual token exactly once via the new `POST /v1/credentials/retrieve`,
  gated by the same operator `BASTION_DAEMON_TOKEN` as issuance. Closes the
  "Still open" gap `docs/en/control-plane-security.md` disclosed: the
  plaintext token used to be only as protected as the transport in front of
  the daemon, with no signed/expiring one-time handoff. Reference
  construction mirrors the token's own (32 CSPRNG bytes, `bcpr_` prefix,
  distinct from the token's `bcp_`); an unknown, already-redeemed, or
  expired reference all return the same `404`. In-memory only
  (`PendingIssuedTokens`), same discipline as `proposals::PendingSecretValues`
  — a daemon restart invalidates every outstanding reference.

- **Core pin advances to `bastion-core` `v0.3.1`** (`75d36982f026240dc2d18a1b6ac21df4d7cc2414`,
  all 11 git dependencies in `Cargo.toml`), up from `v0.3.0` (`8164f3c`). Brings
  `bastion_types::provider_auth`/`bastion_types::provider_catalog` and
  `bastion_runtime::provider_auth::ProviderCredentialLifecycle` into reach for
  the first time — required by the subscription-credential work
  (`CredentialStateStore` and the Codex/ChatGPT connector) that was blocked on
  this pin. `bastion-types` 0.2.0→0.2.2, `bastion-runtime` 0.2.1→0.2.3 (both
  additive on the Core side). No source changes on the agent side beyond the
  pin — `cargo test --lib`: 522 passed, unchanged from before the repin.

- **Core pin advances to `bastion-core` `v0.3.2`** (`0403c5ca683d8ec18c2cd47338f6b56b6fdc5d20`,
  all 11 git dependencies in `Cargo.toml`), up from `v0.3.1`. Brings
  `bastion_providers::codex` (the Codex/ChatGPT subscription connector) into
  reach for the first time, plus streaming/cancellation on the kernel
  `Provider` trait and secret-injected provider constructors
  (`with_api_key`). `bastion-runtime` 0.2.3→0.2.4, `bastion-providers`
  0.2.0→0.2.2 (both additive on the Core side). No source changes on the
  agent side beyond the pin — `cargo test --workspace`: 33 test binaries, 0
  failures, unchanged from before the repin.

- **Core pin advances to `bastion-core` `v0.3.3` (`aece48b55981a1c64b04eaf1f8c9eae3404f9503`)**
  (all 11 git dependencies in `Cargo.toml`), up from `v0.3.2`. Brings
  `bastion-mesh`'s product doc (docs only, no API change), the
  `pursue_task`/`cabinet` routing seams above, and
  `bastion-providers::copilot` (the GitHub Copilot subscription connector —
  not wired into this repo's composition root yet, see the "Providers E2E"
  gate in the `0.3.0` release PR), plus the corrected Codex device-code
  endpoints under `/api/accounts/deviceauth/*` and its SSE-only inference
  wire contract. `bastion-agent-runtime` 0.1.0→0.1.1,
  `bastion-personas` 0.2.0→0.2.1, `bastion-providers` 0.2.2→0.2.4 (all
  additive on the Core side).

## [0.2.4] — 2026-07-27

Closes the open architecture gaps that were declared in code and in
`docs/en/control-plane-security.md` rather than fixed: two of them were
security gaps, two were mechanisms shipped without wiring.

### Added

- **Webhook-subscription management over `/v1`**: `GET
  /v1/webhook-subscriptions` lists this owner's subscriptions (revoked ones
  included, with their `revoked_at`) and `DELETE
  /v1/webhook-subscriptions/{id}` revokes one, both under `webhooks:manage`.
  The store already had both operations and `Scope::WebhooksManage` already
  claimed to cover them; no route reached either, so an operator who
  registered a target could not see it or stop delivery without editing
  SQLite. Revocation is a tombstone (still listed), `409` on a second call
  rather than a silent success, and `404` for another owner's id —
  indistinguishable from an id that never existed. The signing secret is never
  in a list response.
- **Remote credential issuance, opt-in**: `POST /v1/credentials`, mounted only
  when `[control_plane] remote_credential_issuance` is set, issues a
  credential for a named owner/project/scopes and returns the plaintext token
  exactly once. Its authority is the operator's `BASTION_DAEMON_TOKEN`, not a
  Control Plane credential: a credential that could mint credentials would let
  a leaked integration token widen itself and re-mint after revocation. A
  fully-scoped `x-bastion-token` is refused here, and an unset daemon token
  refuses everything even with the route mounted.
- **Extension-UI surface mounted on the daemon**: `extension::ui::router`
  shipped with its isolation contract and adversarial tests but was never
  called; it is now the third pre-built router `serve_with_mesh` merges,
  behind `[extension_ui] enabled` (default false) and the fail-closed
  `BASTION_DAEMON_TOKEN` check (new `operational::require_daemon_access`
  layer). A mounted host starts with zero registered bundles, so it is inert
  until an install path registers one — and the module now states plainly what
  is still missing for a browser consumer (sandboxed script cannot hold the
  operator token, so a per-bundle short-lived invoke credential is the next
  piece).
- **The two core seams from 0.3.0 are wired.** `model_config` approve now
  writes the running loop's fallback ladder through
  `AgentLoop::fallback_models` (the shared handle `main.rs` clones at
  construction), so an approved ladder takes effect on the next turn instead
  of the next restart — the comment claiming this needed a kernel seam was
  stale. And the `compaction` routing class became SUPPORTED: `main.rs` builds
  a dedicated provider from its rule and passes it through
  `with_compaction_provider`, so summarization no longer has to run on the
  turn's conversational provider. Both degrade the same way `chat_turn`
  already did — an unbuildable rule logs and leaves previous behavior intact.
  `pursue_task` and `cabinet` remain unsupported: they wait on seams in
  `bastion-agent-runtime` and `bastion-personas` respectively.
- **Wall-clock daily schedules**: `/schedule add daily <HH:MM[±HH:MM]>
  <intent>` and `ScheduleKind::DailyAt`, resolved through
  `chrono::FixedOffset`. A bare time means UTC, never the host's local zone.
  A missed daily slot never replays per missed day: the backlog collapses to
  at most one fire, and `MissedPolicy::Skip` drops a slot more than a day
  stale. Named IANA zones (DST) remain unsupported — that needs a timezone
  database this build does not carry, and `ScheduleSpec::tz` stays persisted
  and unread until it does.

### Fixed

- **MCP task tools are project-scoped.** The HTTP `/v1/*` routes enforced the
  `project` tag while the MCP path passed an explicit `None` on both ends, so
  MCP-created tasks were never tagged and `list_tasks` never narrowed — the
  filter only ever applied to tasks the HTTP surface created. An MCP token now
  carries `control_plane_project` (`[mcp_server.tokens.<token>]`), resolved
  server-side and threaded into `create_task`/`list_tasks`; a caller-supplied
  value for that reserved key is dropped before the server's own is inserted,
  so it cannot reach another project's tasks. A token with no tag behaves
  exactly as before.
- **Approving a `model_config` proposal resolves a secrets-dir key.** The
  connectivity guard checked the provider's env var only, so a key that
  existed solely as a `BASTION_SECRETS_DIR` file — what a mounted secret looks
  like, and what an approved `secret_set` proposal itself writes — failed with
  "not connected" while `GET /providers` reported the provider as connected.
  The value is now resolved (env first, then the file, same order and
  newline-trimming as the boot-time resolver) and published into the process
  so the provider constructed right after can read it, never overwriting an
  env var that is already set.

### Changed

- Core pin advances to `bastion-core` 0.3.0 (`8164f3c`, tagged `v0.3.0`), which brings the persona contract
  v2 tool-authority gate (Policy 0) — including the `run_provider_fallback`
  path — the hot-swappable fallback ladder and compaction-provider seams,
  persona-tagged stigmergy reinforce/weaken, and the fix for Cabinet personas
  never receiving the actual user question.
- `Scope` owns the wire-name vocabulary (`wire_name`/`from_wire_name`/`ALL`);
  `agent::credential_command` delegates to it instead of keeping a second copy
  the new issuance route would have had to duplicate.
- `docs/en/control-plane-security.md` moves four gaps to closed and corrects a
  stale note: the Control Plane MCP tools already share the HTTP rate limiter.

### Added

- **Extension pack cockpit**: `ExtensionHost` (install/upgrade/rollback/revoke,
  already implemented in `src/extension/host.rs`) is now actually wired into
  the daemon — console-only `/extension install <path> | list | revoke <id>`,
  same tier as `/credential`. v1 activates `Declarative`-kind members with
  empty `provides` (e.g. `bastion/context7-mcp`); copies a pack's personas
  into the operator's persona directory and its skills alongside (noting
  `SkillsLoader::load_all` isn't wired into `main()` yet, a pre-existing gap
  this surfaces). Rejects path traversal/absolute paths in a pack's
  `personas`/`skills` names and refuses to follow symlinks while copying —
  both names come from the pack author, not the operator, and were
  previously joined into filesystem paths unchecked.
- **`CliCapability`** (`src/extension/cli_capability.rs`): a generic
  mechanism wrapping an existing, already-authenticated host CLI binary as a
  workspace-confined capability (subcommand allowlist, no shell, no OAuth/REST
  client to build) — reusable across future CLI-backed capabilities, not
  bespoke per tool. `CliCapability::git` is the first instance, wired as the
  one `native_crate` mapping `/extension install` recognizes
  (`bastion/git-capability`): `init/status/diff/add/commit/branch/log` only,
  no push/remote/fetch/clone. `Dockerfile` gained an opt-in
  `runtime-devtools` stage (git installed) for operators who use it — CI and
  release images both pin `--target runtime` explicitly, so the default image
  is unaffected.
- **`BASTION_DATA_DIR` portable state root**: a single env var that defaults
  `session.db_path`, `logging.log_path`, `BASTION_PERSONAS_DIR`,
  `BASTION_COMPANION_PATH`, and `BASTION_SECRETS_DIR` under one directory,
  unless the more specific variable is already set (explicit always wins).
  `PersonaRegistry` no longer hardcodes `.` as its load directory — it reads
  `BASTION_PERSONAS_DIR` (via `bastion::config::personas_dir()`), falling
  back to `.` unchanged when unset. Companion's `state_path()` reads
  `BASTION_COMPANION_PATH` first, falling back to
  `~/.config/bastion/companion.json` unchanged when unset. Fully
  backward-compatible: omitting `BASTION_DATA_DIR` changes nothing. See
  [Configuration — Portable state](docs/en/configuration.md#portable-state-bastion_data_dir).
- **MCP dependency reconciler for pack members** (`src/extension/mcp_reconciler.rs`):
  a pack member may declare `mcp_dependencies`, reconciled into the operator's
  MCP config at install time. Each entry may carry an `auth_token` field for
  MCP servers gated behind an API key — a REFERENCE resolved from the
  operator's secret backend, never a literal token in the pack.
- **Rate limiting on the Control Plane** (`src/control_plane/rate_limit.rs`):
  fixed window, 60 requests per 60s, keyed by CREDENTIAL rather than IP
  (this is an authenticated API). ONE `RateLimiter` per daemon process,
  shared by the `/v1/*` HTTP routes and the 5 Control Plane MCP tools, so
  both surfaces draw on the same budget per credential. `McpStdio` is a
  separate process and gets its own instance. Deliberately hand-rolled
  rather than pulling a general-purpose rate-limiting crate for a
  single-key-shape v1; a key can burst up to the limit at a window boundary,
  an accepted and documented imprecision.
- **`project` isolation on the Control Plane**: `AuthenticatedCredential.project`
  was accepted, stored and returned but never filtered on. It now rides in
  `business_state` (host-owned opaque JSON, the same convention `external_ref`
  already established — bastion-core's `TaskCase` still has no `project`
  concept, deliberately), and `list_tasks` narrows to the issuing
  credential's project. `/credential issue` gained an optional
  `--project <name>` flag. A credential with no project tag keeps seeing
  everything, so existing deployments are unaffected. **Known gap**: the MCP
  dispatch context (`InvokeCtx`) has no project concept, so tasks created or
  listed through MCP are not project-scoped yet.
- **Interactive prompts in the stdin REPL** (`src/agent/prompt.rs`,
  `src/agent/console_prompt.rs`): a generic pending-prompt primitive — before
  this, every console command was single-shot and no confirm/modal mechanism
  existed anywhere. Two real consumers ship with it: optional persona
  selection during `/extension install` (a pack declaring
  `[personas_selection] required = [...]` presents its optional personas as a
  numbered menu; unmatched tokens in the reply are reported back, never
  silently dropped) and a revoke confirmation. Read-only commands stay
  available while a prompt is pending.
- **`/committee <question>`** (`src/agent/committee.rs`): 2-stage Cabinet
  composition — independent signals from each persona, a second debate round
  restricted to those who actually dissented, then a risk filter and a final
  decision. Outcomes are persisted to a `committee_outcomes` table
  (`src/agent/committee_store.rs`, sharing the session DB file but owned by
  bastion-agent), and `/committee outcome <id> <helpful|harmful|neutral>`
  feeds per-persona stigmergy weighting.

### Fixed

- **`/extension install` never actually loaded a pack's personas**: they were
  copied to the wrong directory, so the registry could not find them even
  after the daemon restart the command told the operator to perform. Covered
  by a new end-to-end install-then-load test.
- **`CliCapability` rejected unlisted subcommands but not unlisted flags** —
  the allowlist is now enforced on both.
- **Path traversal in a pack's `personas`/`skills` names**: those names come
  from the pack author, not the operator, and were joined into filesystem
  paths unchecked. Absolute paths and traversal are rejected, and symlinks
  are not followed while copying.

### Changed

- Pinned `bastion-core` revision bumped, picking up the tool-authority gate on
  `run_provider_fallback` (a persona's `tools:` allowlist was reachable around
  that one dispatch path), the fix for Cabinet personas never receiving the
  user's actual question, and staggered parallel persona provider calls.
- Internal planning references removed from source comments — quoted backlog
  task titles, milestone ids, and pointers to design docs that do not exist in
  this repository. The design rationale those comments carried is unchanged;
  only the unfollowable citation is gone.

### Documentation

- `docs/en/security.md`: the external `/v1/tasks*` Control Plane API is
  documented as live rather than planned, and three previously undisclosed
  gaps are stated outright (no rate limiting, `project` accepted but not
  enforced, webhook subscriptions create-only). The first two close in this
  release.
- `docs/en/personas.md` and `docs/pt-br/personas.md`: the persona contract v2
  is now documented — all seven frontmatter fields, what `validate()`
  requires, and the `tools:` allowlist gating semantics including the
  `tools: []` pitfall (flagged as suspicious by `validate()`, not a clean way
  to express an unrestricted persona).
- New Extensions guide, plus portability notes in the README.

## [0.2.2] — 2026-07-22

### Added

- **Structured persona contract v2 form (C0-P4)**: `web/src/views/Personas.tsx`
  replaces the raw-textarea-only editor with the structured form as the
  PRIMARY way to edit a persona, built from C0-P3's parsed `GET
  /personas/{slug}` `contract`.
  - Fields: name, description, objectives/goals/skills as editable
    add/remove/reorder string lists, an operating scope textarea, a
    privacy-tier select (`local-only`/`cloud-ok`), a weight number input,
    and a tools control that's an explicit two-way toggle — "unrestricted"
    (omits `tools` entirely, contract-v2's `None`) vs. "allowlist" (a
    checklist sourced from `GET /loadout`'s `tools[]`, plus a free-typed
    custom-capability input, since custom ids are legal and the allowlist
    must be non-empty once chosen).
  - On save the form ASSEMBLES the full SOUL.md: a hand-built YAML
    frontmatter (name, description, `bastion:{privacy_tier, weight}`,
    objectives, goals, tools, scope, skills — string scalars double-quoted
    JSON-escaped, which is valid YAML, rather than a bare-word heuristic)
    followed by `---` and the ORIGINAL markdown body recovered from the
    persona's current raw content by mirroring bastion-core's `parse_soul`
    split (strip leading `---`, split at the closing `\n---`, trim leading
    whitespace) — the form edits the frontmatter only, the persona's prose
    is never touched.
  - Client-side validation mirrors `PersonaFront::validate()` (objectives/
    goals non-empty, scope present, a chosen allowlist non-empty) with
    inline field errors shown after the first submit attempt; a 400 from
    `POST /proposals` (C0-P3's `{"problems": [...]}`) is now carried on
    `ApiError.problems` and rendered as the same banner.
  - A legacy persona (parses, but `validate()` problems non-empty) shows an
    "upgrade this persona to contract v2" banner listing what's missing,
    still editable through the same form. An unparseable persona (`contract:
    null`) forces a raw-SOUL.md fallback mode (the structured toggle is
    disabled — there's nothing to seed fields from) so it's still fixable.
    A manual "raw"/"structured" toggle also stays available as an advanced
    escape hatch for any persona.
  - `web/src/api.ts`: `PersonaContract`/`PersonaReadResponse` types for the
    C0-P3 response shape; `ApiError` gained an optional `problems?:
    string[]` populated from a 400 body's `problems` array.
  - Pending-proposal staging UX (the `/proposal approve <id>` note) and the
    `configTick`-driven refresh on `config.change_requested`/
    `config.applied` (wired in `web/src/App.tsx`, matching Providers/Models)
    are unchanged from C0-P3/earlier.

- **Agent-side persona contract v2 validation (C0-P3)**: the web PROPOSES a
  `persona_edit`, but nothing wrote a SOUL.md that fails to parse or
  declares an incomplete contract-v2 (empty `objectives`/`goals`/`scope`, or
  an explicit-but-empty `tools` allowlist) until now — both the web POST and
  the console's approve accepted anything under the size cap.
  - `src/proposals.rs`: `validate_persona_contract(content: &str) ->
    Result<(), Vec<String>>` — the ONE shared gate, built on the pinned
    core's `bastion_personas::persona::parse_soul` +
    `PersonaFront::validate()`. `apply()`'s `PersonaEdit` branch now calls it
    before writing (and before the backup copy): a parse or validate failure
    bails with every problem listed, joined readably, and nothing is
    written.
  - `src/loadout.rs` `proposals_create_handler`'s `persona_edit` arm calls
    the same helper and answers `400` with `{"problems": [...]}` on failure
    — the web gets immediate feedback instead of only discovering the
    rejection when the console tries (and fails) to approve.
  - `GET /personas/{slug}` (`persona_read_handler` / the new pure
    `persona_read_body` helper) now also returns the parsed structured
    contract: `{slug, content, contract: {name, description, objectives,
    goals, tools, scope, skills, privacy_tier, weight} | null, problems:
    string[]}`. A successful parse always populates `contract` (even a
    legacy SOUL.md missing every v2 field) with `validate()`'s problems
    listed alongside it, prompting the P4 web form to offer an upgrade
    rather than silently accepting it; an unparseable file still answers
    `200` with the raw `content`, `contract: null`, and the parse error as
    `problems`' one entry — never a `500`.

- **TUI config-applied notice + companion event HTTP forwarding (A4-U/A5 S6)**:
  closes the two gaps S1-S5 left open — the TUI never reacted to a
  `config.applied` from elsewhere, and `bastion companion event` always
  wrote `companion.json` directly even with a daemon (and its own
  `CompanionEventCapability`) already running as the single writer.
  - TUI (`run_app`'s `AppMsg::SseEvent` arm, `src/tui.rs`): a `config.applied`
    frame whose `key` is `model.selected`, `backend.selected`,
    `model.fallbacks`, or `routing.rules` now surfaces a one-line notice in
    the transcript (`"config updated from <origin>: <key>"`), reusing the
    same `Line::System` mechanism other inline confirmations use. No new
    cache to invalidate: `/model`, `/backend`, `/models`, and `/routing` all
    read the daemon fresh over HTTP on every invocation, so the notice is
    the whole fix. Pure parsing helper `config_applied_notice` mirrors
    `is_companion_updated_event`'s shape (`event`-or-`type`, tolerant of
    malformed/foreign frames).
  - `POST /companion/event` (owner-token, `src/loadout.rs`) `{event,
    source}` — same `session-start | activity | session-stop` kinds and
    `^[A-Za-z0-9._-]+$` (1-32 char) source validation
    `CompanionEventCapability`'s schema already enforces. Routes through the
    SAME `CompanionHandle::record_event` the capability uses, persists,
    broadcasts `companion.updated`, and answers with the updated snapshot
    plus the recorded-event message (the same due-cue-aware text the
    direct-file path always returned).
  - `bastion companion event` (CLI) is now async and mirrors
    `companion_care`'s S5 forward-then-fallback pattern: detects a reachable
    local daemon (`runtime_ready`/`is_local_url`/`local_bootstrap_token`)
    and forwards over HTTP with the local bootstrap token, falling back to
    the direct file read/write on any failure (stderr warning, never a hard
    error). This closes the S5 gap note below — the CLI and
    `CompanionEventCapability` no longer race on `companion.json` while a
    daemon is running.

- **Companion/buddy on the web, shared daemon state (A5 S5)**: the TUI's
  tamagotchi-style companion gets a web view with the daemon as the single
  writer of `companion.json` while it's running.
  - `src/tui/companion.rs`: `CompanionState::snapshot()` — the one place
    level/XP/need-percent/due-cue formulas are computed, reused by both the
    TUI's own `/pet stats` panel and the new HTTP route; `parse_care_action`
    pulled out of the old inline matches (shared by the CLI and the HTTP
    handler, `"rest"` still an alias for `sleep`).
  - `src/tui.rs`: `CompanionHandle` — an `Arc<Mutex<CompanionState>>`
    wrapper that is the daemon's single in-process writer, shared between
    `POST /companion/care` (`src/loadout.rs`) and
    `CompanionEventCapability`'s hook-triggered session events
    (`src/companion_capability.rs`) instead of each independently
    load()/save()-ing the file. Every mutation broadcasts
    `companion.updated` (`event/type`, `reason` — `care`/`event`/
    `level_up`, `level`, `xp`) on `/events`.
  - `GET /companion` (owner-token): `{game_enabled, level, xp,
    successful_turns, needs: {water, food, play, rest}, cues, frame:
    {rows, width}, pack_name}` — `frame` is a static, markup-stripped
    representative portrait (the pack's idle `guard` frame, or a small
    built-in ASCII face when no custom pet pack is loaded); the TUI keeps
    the full tick-animated experience, this is intentionally simpler.
  - `POST /companion/care` (owner-token) `{action}` (`water`/`feed`/
    `play`/`sleep`, `rest` accepted as an alias) — applies care through
    `CompanionHandle`, persists, broadcasts, and answers with the updated
    snapshot.
  - Standalone CLI (`bastion companion care`, always its own short-lived
    process): now async — detects a reachable local daemon with the same
    `runtime_ready`/`is_local_url`/`local_bootstrap_token` mechanism the
    interactive chat client uses to auto-connect, and forwards the action
    over HTTP with the local bootstrap token when one is running instead of
    writing the file out from under it; falls back to the direct file
    read/write (pre-A5 behavior) on any HTTP failure, with a stderr
    warning. `bastion companion event` had no HTTP counterpart yet at this
    slice (no `POST /companion/event` route) — a documented residual race
    with `CompanionEventCapability` when both were used at once, closed in
    S6 above.
  - The interactive TUI (a separate OS process from the daemon — it talks
    HTTP/SSE, never shares memory) reloads its own `CompanionState` from
    disk when an SSE frame carries `companion.updated`, narrowing but not
    closing a residual two-writer race on `companion.json` — documented in
    code, cosmetic-only state (XP/care timers).
  - Web: a "Buddy" sidebar view — monospace pet frame, four need bars,
    Water/Feed/Play/Sleep care buttons (optimistic refresh from the
    daemon's own response), level/XP, a friendly explanation when
    `game_enabled` is `false`, live refresh on `companion.updated`.

- **LLM routing by call-site class (A4.5 S4)**: route model choice by
  deterministic call-site class — `chat_turn`, `pursue_task`, `cabinet`,
  `reflection`, `compaction` — never semantic classification.
  - `src/routing.rs`: `RouteClass` + `RoutingTable` — effective rule per
    class is the config-store `routing.rules` override else the new
    optional `[routing]` bastion.toml table else nothing. Honest v1: a
    class is `supported` only when the agent can reach a knob on the
    pinned core rev — `chat_turn` (hot `SharedProvider` swap, the `/model`
    mechanism) and `reflection` (Reflector model resolved at startup, so
    next-restart). `pursue_task`/`cabinet`/`compaction` have no
    agent-reachable model knob yet (external-runtime `SessionSpec` has no
    model field; Cabinet and compaction run on the loop's own provider
    inside core) — rules for them are validated, persisted and reported
    `supported: false`, with the required core seam documented in code.
  - `GET /routing` (owner-token): all five classes, always — effective
    model, source (`override`/`toml`/null), `supported`.
  - New proposal kind `routing_config { rules }` (web proposes, console
    approves): class names validated against the enum, model ids must be
    non-empty but are never gated on the catalog (custom ids route by
    prefix, like `/model`). Approve persists the whole map as the
    `routing.rules` override (origin `web`) and applies the supported
    knobs — `chat_turn` hot-swaps live with the same connectivity guard as
    `model_config`; `reflection` lands on the next restart.
  - Startup reads the table: a `chat_turn` rule outranks `default_model`
    when constructing the loop provider; a `reflection` rule outranks
    `[reflector].model`. Both degrade with a warning (never abort boot)
    when the rule's provider is disconnected.
  - Web: a "Routing" matrix inside the Models view — one row per class
    with a model dropdown from the catalog, a clear button, source/draft
    chips; unsupported classes rendered disabled with the honest tooltip.
    Stages `routing_config`; pending proposals show the console-approve
    instruction; re-fetches on `config.applied`.

### Changed

- `config.applied` SSE frames now carry BOTH `"event"` and `"type"` fields
  (repo convention is `"event"`; `"type"` kept for existing consumers —
  the web app already checked both).
- `GET /providers` items now include `display_name` and `env_key`
  (null for local/subscription rows) from the daemon's own provider
  whitelist; the web app's mirrored `PROVIDER_META` table is deleted and
  the views consume the new fields.

- **Provider manager web UI (A4 S3)**: the web app grows real Providers and
  Models views on top of the S2 endpoints — both stage-only, mirroring the
  Personas pattern (web proposes, console approves).
  - **Providers** (replaces the Connect command wrapper; `#/connect` deep
    links redirect): one card per `GET /providers` item — kind chip (API
    key / Subscription / Local), connection state with source label, catalog
    model count. Disconnected API-key providers get an inline "add key" flow
    that stages a `secret_set` proposal: password input, value dropped from
    component state before the POST resolves, never echoed anywhere;
    the card then shows the pending proposal id with the console-approve
    instruction and the restart-expiry caveat. Subscription CLIs point at
    console `/connect`.
  - **Models** (replaces the `/model` command wrapper): the merged catalog
    grouped by provider, the effective default badged, the fallback ladder
    numbered with add/remove/reorder (client-capped at 16). Edits build a
    draft; staging sends only the changed halves as a `model_config`
    proposal. Pending model proposals list with the approve instruction.
  - **Audit strip** (shared component on both views): recent
    `GET /config/overrides` rows (key, origin, relative time) — the single
    audited write path made visible.
  - Both views re-fetch on the `config.change_requested` and
    `config.applied` SSE frames, so an approval on the console updates the
    page live. Backends stays a command wrapper by design.
- **Provider manager core (A4 S2)**: the daemon now knows its own model
  catalog and provider status.
  - `src/model_catalog.rs`: a curated static table of current model ids per
    provider kind (anthropic/openai/gemini/groq/openrouter/ollama),
    classified by the SAME prefix rules the provider registry routes with,
    merged with whatever bastion.toml / config-store overrides actually name
    so custom ids always appear.
  - `GET /models` (owner-token): the merged catalog grouped by provider
    kind, plus the EFFECTIVE `default_model`/`fallback_models`
    (config-store override else bastion.toml).
  - `GET /providers` (owner-token): per-provider connection status —
    booleans only, never key material. API-key providers report `source:
    "env" | "secrets_dir" | null` via the same secret resolvers the daemon
    boots with; `[auth.*]` subscription CLIs are live-probed by exit code
    (like `/status`); ollama reports `kind: "local"` with `connected` =
    "some effective model routes to it" (no network probe from a GET).
- **New proposal kinds (web proposes, console approves)**:
  - `model_config { default_model?, fallback_models? }` — apply writes
    through the unified config store (origin `web`, actor = approving
    owner); the default model hot-swaps the live provider exactly like
    `/model`; the fallback ladder is persisted under the new
    `model.fallbacks` key and loaded at the next startup (the running
    loop's ladder is construction-time — hot swap is a bastion-core seam).
  - `secret_set { provider_id, env_key }` — provider API keys by
    REFERENCE. The value is never written to the proposal table: the web
    POST pens it in memory keyed by proposal id; console approve writes
    `BASTION_SECRETS_DIR/<ENV_KEY>` (0600) and drops it. If the daemon
    restarted in between, approve fails with "re-submit from the web".
    Env keys are validated against `^[A-Z][A-Z0-9_]{2,63}$` AND the known
    provider env-key whitelist; the audit trail records only
    `secret.set:<ENV_KEY> = {"set": true}`.

- **Unified config store (A4-U S1)**: runtime config overrides (`/model`,
  `/backend`) now funnel through one audited write path — an append-only
  `config_overrides` SQLite table (key, JSON value, origin
  `console|web|channel|migration`, actor, timestamp) in the session DB. The
  current value of a key is its latest row; every prior row is retained as
  audit history. Each successful apply broadcasts a `config.applied` event
  on `/events`, so every surface hears about changes live. `bastion.toml`
  stays the declarative base; store overrides overlay it at startup exactly
  like the retired `.bastion/model-selection.json` /
  `backend-selection.json` files did — existing files are imported once
  (origin `migration`) and renamed `*.imported`.
- `GET /config/overrides`: the effective override overlay (latest row per
  key, with origin and applied-at provenance), owner-token authenticated
  like `/loadout` and `/proposals`.

- **Control Plane**: an embedded, external-facing HTTP API (`/v1/tasks*`) that
  lets an outside orchestrator (e.g. Paperclip) create, list, and drive
  Bastion's durable `Pursue` tasks — pause/resume/cancel/steer — without
  adopting Bastion's internal Rust types. Authenticated by its own scoped
  bearer credentials (`tasks:read`, `tasks:create`, `tasks:control`,
  `webhooks:manage`), independent from the existing webhook channel's token
  model. Signed, retried outbound webhook delivery notifies subscribers of
  task events, and the frozen `/v1/openapi.yaml` contract is drift-tested
  against its DTOs.
- The same task-store logic is now also reachable as 5 MCP tools
  (`create_task`/`get_task`/`list_tasks`/`steer_task`/`cancel_task`), exposed
  through a registry dedicated to external MCP callers, and demonstrated
  end-to-end by a standalone `integrations/paperclip-adapter/` proof.
- A TypeScript SDK (`sdk/typescript/`) for the Control Plane API.
- A Python SDK (`sdk/python/bastion_control_plane`) mirroring the TypeScript
  SDK field-for-field, zero runtime dependencies (stdlib only), now covered
  by CI (`pytest sdk/python/tests/`, 24 tests).
- Threat model doc: [`docs/en/control-plane-security.md`](docs/en/control-plane-security.md).
- **Web app (`GET /app`)**: a bundled Vite/React app — vigília (live persona
  lanterns + event ledger), tarefas (durable tasks with attempt verdicts and
  pause/resume/steer/cancel), chat (the console's turn over `/webhook`), and
  config, in the site's arcade-terminal visual identity. Embedded into the
  binary at compile time when `web/dist` exists (releases and the Docker
  image build it; a binary without it answers `/app` with build guidance).
- **Observability frontend**: `GET /ui` serves an embedded, offline-capable
  dashboard — live persona lanterns and a turn/task ledger over `/events`,
  plus the durable-task table with pause/resume/steer/cancel over `/v1`.
  `/events` now carries turn/persona/cabinet events (emitted around persona
  routing) and the adaptive loop's task lifecycle events, alongside
  `mesh_sync`. See [`docs/en/observability.md`](docs/en/observability.md).
- `/credential` console command issues/lists/revokes Control Plane bearer
  credentials (token printed once, console only) — the first
  credential-issuance surface.
- Webhook subscribers now receive the spec's remaining two event types:
  `attempt.completed` (every attempt verification) and `task.escalated`,
  emitted from the adaptive execution loop into the same signed delivery
  queue.

### Fixed

- MCP callers invoking the 5 Control Plane tools were gated only by the
  coarse `read_only` boolean — a non-read-only MCP token could invoke all 5
  uniformly. `TokenPermissions` now carries a `control_plane_scopes` allowlist
  checked per-tool (`tasks:read`/`tasks:create`/`tasks:control`) before
  dispatch, matching the scope model the HTTP `/v1/*` routes already
  enforce; the scope check is gated on the same "does this name actually
  resolve to the Control Plane registry" decision used for dispatch, so it
  can't be fooled by a future shared-registry capability sharing a CP tool's
  name.
- `BastionApiError.__init__` (Python SDK) no longer raises `KeyError` on a
  malformed/non-conforming server error body — missing envelope fields now
  default to an empty string instead of masking the real HTTP error.

## [0.2.1] — 2026-07-20

### Added

- **Self-update control plane**: the daemon periodically checks the official
  GitHub Release and exposes `/update` in the TUI and trusted channels. An
  explicit `/update apply` reaches a narrowly-authenticated host helper rather
  than granting the container Docker or checkout-write authority; the local
  installer builds, health-checks, and rolls back failed releases.

- **Procedural-memory feedback for `Pursue`**: before delegating work, Bastion
  selects up to four relevant, `CloudOk` procedural beliefs using learned
  utility/confidence and lexical fit; the runtime receives bounded guidance and
  each attempt stores the exact belief references it used.

### Changed

- Terminal, verified `Pursue` attempts now reinforce or penalize only their
  referenced procedural beliefs. Attribution is persisted once per durable task
  (including delegated child tasks), so restart/resume cannot duplicate credit.
  `LocalOnly` beliefs remain outside delegated-runtime prompts.

## [0.2.0] — 2026-07-20

### Added

- **Adaptive Execution**, a progressive request lifecycle selected without an
  extra LLM call: `Respond` is the cheap, side-effect-free default; `Act`
  permits one bounded effect; and `Pursue` creates a durable, resumable,
  owner-scoped `TaskCase`. Explicit mode overrides take precedence over the
  conservative selector.
- A background `Pursue` driver backed by Bastion Core's task contract. Each
  case retains attempts, evidence, verdicts, usage/budgets, status transitions,
  and its recomputed next decision across restart.
- `/task` cockpit: list tasks, inspect their attempts/evidence/verdicts, pause,
  resume, steer, and cancel them. Every lookup and mutation is owner-scoped.
- Delegated coding execution through registered external `AgentRuntime`s.
  Bastion captures runtime diffs, artifacts, usage, and terminal exit status as
  task evidence; it verifies deterministically before accepting a result,
  retries within the task budget, and escalates rather than looping forever.
- Conservative concurrent delegation for independent `Pursue` objectives:
  child tasks retain parent/child provenance, share the parent's budget, obey a
  parallelism bound, and leave divergent child outcomes inspectable.
- A governed, provider-neutral browser capability with per-owner sessions and a
  functional read-only HTTP backend for navigate, snapshot, and download.
  Snapshots return the resolved source URL and truncated text explicitly marked
  `trusted: false`, so web content is never promoted to an instruction source.
- Browser egress safeguards: approval before fetch, public `http(s)` URL
  validation, private/link-local/metadata-address rejection, redirects disabled,
  no cookies or credentials returned, and downloads restricted to new,
  workspace-relative files to prevent path escape and symlink overwrite.
- Durable owner-scoped `/schedule` commands for one-shot and repeating intents.
  Schedules survive restart, have defined missed-run handling, and re-enter the
  same adaptive path when they fire.
- Mode selection for console input, schedules, and inbound channels. Trusted
  inbound requests may create durable tasks; untrusted email and public-channel
  content is classified only for telemetry and cannot escalate into `Pursue` or
  delegated execution.
- Privacy-conscious per-mode tracing and cost attribution: lifecycle events
  expose only identifiers/status, never prompts or evidence payloads.
- English and Brazilian Portuguese Adaptive Execution guides, plus a README
  introduction to task mode.

### Changed

- Updated all `bastion-*` dependencies to the Core revision that supplies the
  Adaptive Execution task substrate.


## [0.1.3] — 2026-07-17

### Added

- In-TUI subscription backends: `/backend` command and picker to switch the
  conversation runtime between Claude Code, Codex, and opencode subscriptions
  (and back to API-key models) live, without restarting the daemon. The
  selection is persisted and the picker shows each runtime's health and login
  status.
- In-TUI subscription login: `/connect claude|codex|opencode` suspends the TUI
  and runs the provider's login flow inside the core container, then reports the
  refreshed status — no manual `docker compose exec` required.
- `bastion connect` now runs real, provider-correct login verbs
  (`claude auth login`, `--setup-token` for a long-lived token), verifies the
  result, and offers `--import-host` to copy existing host credentials into the
  container so you don't have to log in again.
- `GET /status` endpoint reporting per-runtime CLI presence and login state
  (booleans only), plus startup logs that warn when a selected runtime is not
  logged in.
- Unified command catalog as the single source of truth for command scope,
  TUI autocomplete, the remote allow-list, and `/help`.
- Fuzzy command matching with "did you mean …?" suggestions across the TUI,
  webhook, and console.
- TUI input editing: cursor movement (Left/Right/Home/End/Ctrl+A/Ctrl+E) and
  command history (Up/Down), multibyte-safe.
- Shell completion generation via `bastion completions <shell>`, installed for
  bash by the installer with printed zsh/fish instructions.
- opencode subscription as a selectable backend in the installer.
- Interactive `/pet` subcommands for viewing stats, toggling game mode, caring
  for the companion, putting it to sleep, and selecting a pet pack; completion
  options remain visible after typing `/pet `. Nested menus offer eight foods,
  eight activities, and four rest durations with distinct care effects, while
  the status card visualizes XP and care as progress bars. Emoji-assisted menus
  and a capped human-input momentum reward complement fixed XP for completed AI
  replies without rewarding generated token volume.
- Instant `/theme` switching with named palettes or a custom `#RRGGBB` accent,
  persisted in `~/.config/bastion/tui.json` across sessions.
- Pixel-art Keeper and Patchwork mascot rendering through supported terminal
  graphics protocols, with state-specific faces and seals, automatic text-mode
  fallback, and a `BASTION_TUI_GRAPHICS=off` override.
- Persistent daemon-wide provider/model selection with a local
  recommended-model picker, secure `/connect` setup guidance, and `/model reset`
  to restore the configured default.

### Changed

- `/model` is now the canonical command; `/models` is an alias, and the
  model-browse picker opens for either form.
- Typed CLI arguments (`ValueEnum`) for the `connect` provider and the
  `companion` event/care actions, so invalid values are rejected with the valid
  options instead of failing at runtime.
- The container now persists the whole `/home/bastion` as a Docker volume so all
  CLI auth state (including `~/.claude.json`) survives `--force-recreate`;
  `volume-init` pre-creates and chowns the credential directories, fixing broken
  ownership when the host user id is not 1000.
- The webhook's container-side port is fixed at 8080; only the host-published
  port (`BASTION_HTTP_PORT`) is configurable, removing a silent connectivity
  footgun.

### Fixed

- Command errors (unknown model, missing API key) now surface an actionable
  message instead of a bare `HTTP 500`.
- `bastion connect` resolves the Compose project directory from any working
  directory (`BASTION_COMPOSE_DIR`, ancestor walk, or the install dir).
- First-run startup fails fast with the real error from the daemon log instead
  of polling an unreachable runtime for two minutes.
- Subscription auth is re-verified lazily, so logging in mid-session works
  without restarting the daemon.

## [0.1.2] — 2026-07-16

### Added

- Official `bastion` terminal UI as the default command. It discovers or starts
  the local runtime, waits for readiness, and consumes local bootstrap access
  automatically; `bastion chat` remains the explicit remote form.
- Host CLI installation under `~/.local/bin`, backed by the release binary
  already built in the Docker image.
- Responsive RGB terminal companion with onboarding, guard, build, Cabinet,
  success, and alert states; configurable themes and custom accents.
- Opt-in companion progression and non-punitive feeding, water, play, and rest
  reminders based only on observed active time.
- Declarative, authority-free animated pet packs, a generator/validator skill,
  and CLI/MCP lifecycle event bridges for external coding agents.

### Fixed

- Local Compose publication now binds to `127.0.0.1` by default, avoiding
  false conflicts with services listening on the same port on another host
  interface; publication host and port are configurable.
- The TUI now fails immediately when Compose starts the core without publishing
  its HTTP port instead of polling an unreachable runtime for two minutes.
- First-run local TUI no longer enters the device-pairing flow or requires the
  user to start a separate daemon manually.
- CLI installation now resolves the freshly built core image before any
  Compose containers exist.
- Compose services now use project-scoped names, allowing installed and
  development stacks to coexist without global container-name conflicts.

## [0.1.1] — 2026-07-16

### Added

- Official `bastion chat` terminal UI, with daemon URL, owner, and token
  configuration through CLI flags or `BASTION_*` environment variables.
- Bootstrap-token access for a fresh self-hosted deployment.
- Docker and installer smoke coverage in CI, plus a dedicated Python
  development dependency group for skill suites.
- Explicit memory-system lineage and attribution for the ideas combined from
  Mem0 and MemPalace.

### Changed

- Reworked the project documentation around Bastion as a trustworthy Life OS:
  cross-domain life management, Cabinet reprioritization, adaptive memory,
  proactive assistance, and policy-enforced execution.
- Replaced the legacy installer with an idempotent Docker-first flow using
  `.env`, `bastion.toml`, generated secrets, Compose validation, and health
  checks.
- Rebuilt the agent image as a Debian multi-stage, non-root image. Rust builds
  default to two parallel jobs to remain usable on memory-constrained machines.
- Pinned `bastion-core` crates to a public Git revision so the agent repository
  builds independently from a sibling checkout.
- Moved the mesh E2E stack and node fixtures under `tests/mesh/`.
- Limited onboarding and persona assignment to locally available Bastion
  skills. The optional vulnerability source now uses a generic skill-registry
  contract.
- Updated channel startup to respect each channel's `enabled` setting.

### Fixed

- Pairing tokens now preserve the canonical owner identity separately from
  device metadata.
- Container configuration no longer masks the memory model baked into the
  image, and Compose now injects the current MCP URLs and local paths.
- Remote TUI startup no longer requires a local `bastion.toml`.
- Python skill-test documentation now avoids cross-suite module-name
  collisions.

### Removed

- The Pokedev CLI name, configuration directory, and binary surface.
- Legacy OpenClaw/ClawHub bootstrap, discovery, installation code, manifests,
  migration guides, and stale localized documentation.

## [0.1.0] — 2026-07-15

### Added

Initial release — `bastion-agent` extracted as a standalone repository from
the original `bastion` monorepo, carrying the full development history of
the product:

- The `bastion` daemon (tokio): agent tool-loop, channels (Telegram /
  webhook / HTTP via axum, optional Discord / Slack / Email / local voice),
  MCP server composition, extension host, SQLite session persistence
- `skills/` — MCP-server skills (memory, skill-writer, self-improving, …)
- `mobile/` — Flutter companion app
- `installer.sh`, `Dockerfile`, `docker-compose*.yml` — install & deploy

Depends on [bastion-core](https://github.com/thewaifucorp/bastion-core) for
the runtime substrate (agent loop, capabilities, memory, cognition,
personas, mesh, providers, extension protocol).

[Unreleased]: https://github.com/thewaifucorp/bastion-agent/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/thewaifucorp/bastion-agent/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/thewaifucorp/bastion-agent/compare/v0.2.4...v0.3.0
[0.2.4]: https://github.com/thewaifucorp/bastion-agent/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/thewaifucorp/bastion-agent/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/thewaifucorp/bastion-agent/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/thewaifucorp/bastion-agent/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/thewaifucorp/bastion-agent/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/thewaifucorp/bastion-agent/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/thewaifucorp/bastion-agent/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/thewaifucorp/bastion-agent/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/thewaifucorp/bastion-agent/releases/tag/v0.1.0
