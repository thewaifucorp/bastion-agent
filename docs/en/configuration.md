# Configuration

Bastion separates non-secret configuration from credentials. Commit reviewable behavior in `bastion.toml`; inject tokens and secrets through `.env` or your deployment secret manager.

## Configuration precedence

The binary loads configuration in this order:

1. `bastion.toml` (or the path in `BASTION_CONFIG`)
2. Environment variables with the `BASTION__` prefix and `__` as the nesting separator

For example:

```bash
BASTION__AGENT__DEFAULT_MODEL=your-model-name cargo run -- daemon
BASTION__SESSION__DB_PATH=/data/sessions.db cargo run -- daemon
```

## Portable state (`BASTION_DATA_DIR`)

Bastion's state is not one file — it's four: the session SQLite database
(`session.db_path`, which also holds tasks, credentials, config overrides,
webhook delivery, goals, and belief/memory), the persona directory
(`PersonaRegistry` loads from `.` by default), the companion save file
(`~/.config/bastion/companion.json`), and secrets (`BASTION_SECRETS_DIR`).
Each has its own path convention, and the persona directory in particular is
resolved relative to the process's current working directory — not a fixed
location — which makes it easy to lose track of what to back up or mount when
moving an instance to a new host or container.

Set `BASTION_DATA_DIR` to a single directory and Bastion fills in a default
for each of the four under that root, **unless the more specific variable is
already set** (an explicit `BASTION_SECRETS_DIR`, for example, always wins
over the `BASTION_DATA_DIR` default):

| Under `BASTION_DATA_DIR` | Defaults... | ...unless this is already set |
| --- | --- | --- |
| `bastion.db` | `session.db_path` | `BASTION__SESSION__DB_PATH` |
| `bastion.log` | `logging.log_path` | `BASTION__LOGGING__LOG_PATH` |
| `personas/` | persona load directory | `BASTION_PERSONAS_DIR` |
| `companion.json` | companion save file | `BASTION_COMPANION_PATH` |
| `secrets/` | secret resolver directory | `BASTION_SECRETS_DIR` |

```bash
docker run -v bastion-data:/data -e BASTION_DATA_DIR=/data thewaifucorp/bastion daemon
```

A container started this way can be destroyed and recreated against the same
volume with every subsystem — sessions, tasks, memory/beliefs, personas,
companion, secrets — intact, without hand-editing any config. Omitting
`BASTION_DATA_DIR` leaves every path exactly as it is today (`.bastion/`
relative paths, `.` for personas, `~/.config/bastion/`) — fully backward
compatible.

## Provider and model selection

In the local TUI, use `/connect` to see secure setup steps for a provider and
`/models` to open the searchable picker of recommended models. The selection is
saved beside the daemon session database and is restored on the next start.
`/model` shows the active choice; `/model reset` removes the preference and
returns to `agent.default_model` in `bastion.toml`.

Keys remain outside chat and TOML: configure them in `.env` or the deployment
secret store before selecting that provider.

### ChatGPT subscription (Codex)

A ChatGPT Plus/Pro subscription can serve inference while Bastion keeps its own
loop, memory, tools and approvals. On the daemon console:

1. `/auth connect codex [profile]` — log in; `profile` is an optional label
   (`work`, `personal`) for keeping more than one account.
2. `/model codex/<model>@<profile>` — use it for the next turns.
3. `/model status` — which account and model serve the turn, and what usage is
   actually known.

`/auth status` and `/auth disconnect <profile>` manage the connection. This is
not the TUI's `/connect codex`, which logs the Codex CLI in inside the
container for the `codex_app_server` backend.

How `/auth connect codex` logs in is set in `bastion.toml`:

```toml
[subscriptions.codex]
login = "device"   # default: shows a code to approve on any device
# login = "browser" # opens a URL on this machine; callback on 127.0.0.1:1455
```

Use `device` on a VPS or in a container. `browser` only works when the browser
runs on the same machine as the daemon (or port 1455 is forwarded to it); if
1455 is taken it falls back to 1457, and fails if both are.

The connector is `Experimental`: it works end to end, but it signs in as the
Codex CLI's public OAuth client against an endpoint OpenAI does not document.

### Claude in Bastion's own loop (API key, Bedrock, Vertex)

With a pay-per-token account, Claude serves inference while Bastion keeps the
loop, memory, tools and approvals (unlike the subscription below, where Claude
Code runs the turn). Pick the model with `/model`:

| Account | Model id | Credentials |
| --- | --- | --- |
| Anthropic API | `claude-sonnet-4-5` | `ANTHROPIC_API_KEY` |
| Amazon Bedrock | `bedrock/us.anthropic.claude-sonnet-4-5-20250929-v1:0` | `AWS_REGION`, then a Bedrock API key (`AWS_BEARER_TOKEN_BEDROCK`), `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`, static keys of `AWS_PROFILE` in `~/.aws/credentials`, or an AWS CLI login (SSO, assumed roles) |
| Google Vertex AI | `vertex/claude-sonnet-4-5@20250929` | `ANTHROPIC_VERTEX_PROJECT_ID`, `CLOUD_ML_REGION` (default `global`), then `GOOGLE_APPLICATION_CREDENTIALS` (service-account key), `gcloud auth application-default login`, or the metadata server on Google Cloud |

Any Bedrock model or inference-profile id works after `bedrock/`, any Vertex
model id after `vertex/`. `AWS_ENDPOINT_URL_BEDROCK_RUNTIME` and
`ANTHROPIC_VERTEX_BASE_URL` override the hosts (a VPC endpoint, a proxy).
Tokens are refreshed before they expire and never logged. For the egress
policy both are cloud destinations, like the Anthropic API. `/connect bedrock`
and `/connect vertex` print the same steps.

### Any vendor with an OpenAI-compatible API

Add a vendor in `bastion.toml` and use its models as `<id>/<model>`, for
example `/model maritaca/sabia-4`:

```toml
[[model_endpoints]]
id = "maritaca"
name = "Maritaca"
base_url = "https://chat.maritaca.ai/api"
api_key_env = "MARITACA_API_KEY"   # the NAME of the variable, never the key
models = [
  { name = "sabia-4", context_limit = 128000, capabilities = ["tools", "usage"] },
  { name = "sabiazinho-4", context_limit = 128000, capabilities = ["tools", "usage"] },
]
```

- The key goes in `.env` or `BASTION_SECRETS_DIR`. Without it the vendor shows
  as not connected and its models are refused; the daemon still starts on
  another provider. Changes take effect on restart.
- Only listed models work. A name under a configured id never falls back to
  another vendor.
- `capabilities` accepts `tools`, `structured_output` and `usage`. List only
  what the vendor documents: a call that needs something else is refused before
  it is sent. Streaming is not supported here.
- `base_url` is `https` (`http` only on this machine). For the egress policy the
  vendor is a cloud destination, so local-only content never reaches it.

A paid model also needs a price (see [Model prices](#model-prices-and-budgets)).
Prices are USD per token: divide the price per million by 1,000,000 and, for a
price in reais, by the dollar rate you want to use. For Sabiá 4 (R$ 5.00 in,
R$ 1.25 cached, R$ 20.00 out per million) at an example rate of R$ 5.00:

```json
[{"modelName": "sabia-4", "matchPattern": "(?i)^sabia-4(-[0-9]{4}-[0-9]{2}-[0-9]{2})?$",
  "pricingTiers": [{"name": "Standard", "isDefault": true, "priority": 0, "conditions": [],
    "prices": {"input": 0.000001, "input_cached_tokens": 0.00000025, "output": 0.000004}}]}]
```

### Claude Code subscription

A Claude Pro/Max subscription serves the conversation through Claude Code
itself — the unmodified `claude` binary, under your own login — while Bastion
keeps the permissions, the memory and the record. It is not a model provider:
Bastion never calls Claude with your subscription, never reads `~/.claude`,
never sees or stores the login token, and never runs a login for you. (For
Claude in Bastion's own loop use an API key, Bedrock or Vertex, above.)

1. Install Claude Code where Bastion runs and sign in yourself: `claude auth
   login` (Docker install: `docker compose exec -it core claude auth login`).
2. `bastion connect claude` (or `/connect claude`) checks that it is installed
   and signed in — `claude --version` and `claude auth status`, nothing else.
3. `/backend use claude` (installer option 2 sets it for a new install).

Bastion runs `claude` in its stream-json mode, one process per conversation,
so:

- **It asks before it acts.** Before Claude writes a file or runs a command,
  the turn stops and shows what it wants to do, with the diff. Reply `sim` to
  allow or `não` to deny; any other message denies it and becomes your next
  prompt; with no answer in 10 minutes it is denied. A message from an
  unauthenticated channel never answers it.
- **It keeps its context** for the whole conversation; the Claude session
  closes after 30 minutes idle. The Bastion session is the conversation of
  record: the Claude session is its child, and after a restart Bastion
  reattaches it (`claude --resume`).
- **It reaches Bastion** — memory, personas, goals, capabilities, and your
  Bastion tasks (read-only) — through Bastion's own MCP server, on a loopback
  port with a per-owner token that lives only in the daemon's memory and in a
  private file handed to that session. Every call goes through Bastion's
  capability policy, egress filter and approval queue.
- **It does not load your personal Claude Code setup**: no settings or
  `allow` rules, no hooks, plugins, no MCP servers from your account, no auto
  memory. No `ANTHROPIC_*` variable or other credential reaches it: only your
  login is used, and Bastion warns if Claude Code reports anything else.
- It runs in the sandbox, in `<workspace>/<owner>`, with network (it has to
  reach Anthropic). Each answer ends with a line naming the files it edited.
  Its token usage is recorded as subscription usage, at no metered cost.

`acp_claude` and `acpx_claude` (Claude Code through `claude-agent-acp`, an
Agent SDK application) are no longer offered; a saved selection of either now
uses `claude`.

### Workspace

The one directory Bastion's tools (the git pack, subprocess extensions) and
external agent runtimes (Claude Code, Codex, OpenCode) work in. Each owner gets
`<root>/<owner>` for runtime sessions.

```toml
[workspace]
root = "/home/me/projects/bastion-work"
```

Absent, it is `BASTION_WORKSPACE_DIR`, then `$BASTION_DATA_DIR/workspace`, then
`~/.local/share/bastion/workspace` (`$XDG_DATA_HOME` when set) on Linux or
`~/Library/Application Support/Bastion/workspace` on macOS. Compose sets
`/bastion-data/workspace`, so it persists. It is never the directory the daemon
was started from.

Tools that run a program do not see the daemon's environment. A stdio MCP
server gets `PATH`, `HOME`, `TMPDIR`, `LANG`, `LC_ALL` plus what its table
names (`env = { KEY = "v" }`, `env_passthrough = ["GITHUB_TOKEN"]`, `cwd`). The
git pack gets its own environment with your global git config off and
repository hooks disabled; `git` reads without approval, `git_write` (init,
add, commit, branch) asks for approval on every call.

### Sandbox

Programs the daemon runs — subprocess extensions, the git pack, and the agent
harnesses (Claude Code, Codex, OpenCode) — are confined at the OS level: they
see the system directories, the workspace, and the state directories of their
own CLI (`~/.claude`, `~/.codex`, ...), never the rest of your home directory,
and only the environment variables they were given.

```toml
[sandbox]
mode = "auto"      # default: confine when this host supports it
# mode = "required" # refuse to start without it (recommended for a desktop install)
# mode = "off"
```

The backend is picked at startup and logged (`sandbox_ready`): bubblewrap on
Linux when unprivileged user namespaces work, otherwise Landlock + seccomp
(Ubuntu 24.04+ restricts namespaces), Seatbelt on macOS. Harnesses keep the
network (they must reach their vendor); tools do not. Subprocess extensions
always need a backend and are refused without one; the explicit escape hatch
`BASTION_ALLOW_UNSANDBOXED_SUBPROCESS=true` is forbidden in managed mode.
A granted path is seen at its real location (`BASTION_GRANTED_PATH_<n>` holds
it), and a workspace-scoped extension runs with the workspace as its
directory.

### Model prices and budgets

`agent.daily_budget_usd` (and a task's `max_cost_usd`, and `[reflector]
budget_usd`) are checked against model prices before each call. Prices come
from the Langfuse model table packaged with bastion-core — nothing is fetched at
run time. Every model call is priced by the model that actually answered,
including cached and reasoning tokens; a provider that reports its own cost
(OpenRouter) is charged that cost.

- A metered model the table does not know is **refused before the call**, with
  an error naming the model and this setting. Add it to an override file:

```toml
[pricing]
overrides = "/etc/bastion/model-prices.json"   # same format as Langfuse's default-model-prices.json
# attribute_namespace = "bastion"              # prefix of the cost span attributes
```

```json
[{"modelName": "my-model", "matchPattern": "(?i)^my-model$",
  "pricingTiers": [{"name": "Standard", "isDefault": true, "priority": 0, "conditions": [],
    "prices": {"input": 0.000001, "output": 0.000002}}]}]
```

  Prices are USD per token. Override entries win over the packaged table; a
  missing or invalid override file stops startup.
- Ollama is `local` and ChatGPT (Codex) and Copilot subscriptions are
  `subscription`: they need no price, cost `0` and never consume the daily
  budget. So do agent harnesses (Claude Code, Codex, OpenCode) running on their
  own login; their tokens are still recorded.
- Each model call emits a `chat {model}` span with the GenAI token attributes
  and `<ns>.cost.usd`, `<ns>.cost.price_table` (e.g. `langfuse@868fc7d`, or
  `…+override`), `<ns>.cost.billing` (`metered`, `subscription`, `local`) and
  `<ns>.owner`. The dollars on the span are the dollars charged to the budget.

### Web search and pre-approved tools

`browser` reads one page; `web_search` finds the pages. It sends one Google
query through [SerpAPI](https://serpapi.com) and returns titles, links,
snippets and dates, marked untrusted. Set `SERPAPI_API_KEY` in `.env`; without
it the tool refuses the call. Both tools reach the web, so both stop at the
approval gate on every call.

`[approvals] auto_approve` lets named tools run without asking — for example
a research run that would otherwise need one approval per page:

```toml
[approvals]
auto_approve = ["browser", "web_search"]   # exact names; "*" is refused
```

Only exact names are accepted, so pre-approving one tool never pulls in one
added later. The list is applied once at startup and logged
(`approvals_auto_approve`); a name that matches nothing is logged as
`approvals_auto_approve_missing`. Persona tool lists, egress tiers and the
untrusted marking still apply. Leave tools that act for you — sending
messages, channels, memory deletion, devices — out of the list: their
approval is what stops a page you read from making the agent act.

## Core settings

| Area | Setting | Purpose |
| --- | --- | --- |
| Agent | `agent.default_model` | Provider model name used by the runtime. |
| Agent | `agent.daily_budget_usd` | Daily USD budget; metered model calls are priced from the model table and refused once it is spent. |
| Pricing | `pricing.overrides`, `pricing.attribute_namespace` | Model-price override file and cost span attribute namespace (see above). |
| Models | `model_endpoints` | Vendors with an OpenAI-compatible API (see [above](#any-vendor-with-an-openai-compatible-api)). |
| Session | `session.db_path` | SQLite session database location. |
| Session | `session.autocompact_threshold` | Session compaction threshold. |
| Logging | `logging.log_path` | JSON log file location. |
| TUI | `tui.theme`, `tui.accent` | RGB preset or custom terminal accent. |
| TUI | `tui.mascot`, `tui.animations`, `tui.game`, `tui.pet` | Companion display, progression, and optional pet pack. |
| MCP | `mcp.tool_call_timeout_secs` | Tool-call timeout. |
| Approvals | `approvals.auto_approve` | Tools that run without asking (see [Web search and pre-approved tools](#web-search-and-pre-approved-tools)). |

The checked-in file is a useful starting point, but its values are deployment defaults—not universal advice. Review every enabled service before using it outside local development.

## Secrets and runtime variables

These names are read directly by the product paths shown below. They belong in `.env`, never in a committed TOML file.

| Variable | Used for |
| --- | --- |
| `BASTION_DATA_DIR` | Single root that defaults `session.db_path`, `logging.log_path`, `BASTION_PERSONAS_DIR`, `BASTION_COMPANION_PATH`, and `BASTION_SECRETS_DIR` — see [Portable state](#portable-state-bastion_data_dir) above. |
| `BASTION_SECRETS_DIR` | Directory the file-based `SecretResolver` reads from (mounted-secrets deployments). |
| `BASTION_PERSONAS_DIR` | Directory `PersonaRegistry` loads `SOUL.md` files from; defaults to `.`. |
| `BASTION_COMPANION_PATH` | Companion save-file path; defaults to `~/.config/bastion/companion.json`. |
| `TELEGRAM_BOT_TOKEN` | Telegram channel. |
| `BASTION_PUBLISH_HOST`, `BASTION_HTTP_PORT` | Host interface and port published by Compose; defaults to `127.0.0.1:8080`. |
| `BASTION_WEBHOOK_ADDR` | Container-internal bind address for the webhook/mobile router. |
| `APP_JWT_SECRET` | Webhook and mobile pairing JWT signing; required when that surface is enabled. |
| `BASTION_BOOTSTRAP_TOKEN` | Initial owner-scoped API/TUI access; generated by the installer and intended for rotation after onboarding. |
| `BASTION_INFER_TOKEN` | Authenticates private sidecar calls to the inference gateway. |
| `WHATSAPP_PHONE_NUMBER_ID`, `WHATSAPP_ACCESS_TOKEN`, `WHATSAPP_APP_SECRET`, `WHATSAPP_VERIFY_TOKEN` | WhatsApp Cloud API channel. |
| `DISCORD_BOT_TOKEN` | Discord channel. |
| `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` | Slack Socket Mode channel. |
| `SERPAPI_API_KEY` | `web_search` (SerpAPI). Without it the tool refuses every call. |
| `BASTION_OTEL_STDOUT` | Enables stdout OpenTelemetry exporting when set to `true`. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Enables OTLP/gRPC trace export. |

Provider-specific credentials are resolved by the provider configuration supplied by the `bastion-core` dependencies. Keep those credentials outside Git as well.

## Identities and channels

The `[[identity]]` table maps one canonical `owner_id` to channel-specific identifiers. An unmapped sender is rejected by the channel adapters.

```toml
[[identity]]
owner_id = "mario"
telegram_chat_id = "12345678"
discord_user_id = "111222333444555"
slack_user_id = "U01ABCDEF"
email_address = "mario@example.com"
```

The local webhook is enabled by default; external messaging channels are disabled. A channel starts only when `enabled = true` and its required environment credentials exist. See [Channels](channels.md).

## Compose-specific settings

The Compose deployment keeps using the same `bastion.toml`, overriding local paths and MCP URLs through `BASTION__...` variables. It exposes the core at `8080` and uses `BASTION_UID`/`BASTION_GID` for volume ownership.

## Safe configuration checklist

- Keep `.env` untracked and rotate a value if it is ever committed.
- Map only the people permitted to use each channel.
- Start with one channel and confirm its logs before enabling another.
- Treat public Discord/Slack messages and inbound email as untrusted content.
- Enable telemetry content events only after assessing the privacy impact.
