use anyhow::Context;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use std::collections::HashMap;
use std::process::Command as ProcessCommand;
use std::process::Stdio;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use tracing_subscriber::fmt;

use bastion::model_endpoints::resolve_provider;
use bastion_cognition::goal::{GoalEngine, ScoringConfig};
use bastion_cognition::proactive::CronService;
use bastion_mcp::McpClient;
use bastion_memory::sqlite::SqliteMemory;
use bastion_personas::persona::PersonaRegistry;
use bastion_runtime::agent::handle;
use bastion_runtime::agent::loop_::AgentLoop;
use bastion_runtime::provider_auth::{Clock, SystemClock};
use bastion_runtime::session::SessionManager;
use bastion_runtime::task::{SqliteTaskStore, TaskStore};

/// Inicializa o OTel TracerProvider.
///
/// stdout exporter é opt-in via `BASTION_OTEL_STDOUT=true` (off por padrão — não polui o REPL).
/// Se `OTEL_EXPORTER_OTLP_ENDPOINT` estiver setado, adiciona OTLP/gRPC exporter.
///
/// SECURITY: não emite conteúdo de conversa por padrão —
/// `gen_ai.input.messages` só é adicionado se `BASTION_OTEL_CONTENT_EVENTS=true`.
///
/// PITFALL 6: deve ser chamado ANTES de AgentLoop::new() para que spans criados
/// dentro do AgentLoop não sejam descartados em silêncio (no-op tracer).
fn init_otel_provider() -> anyhow::Result<opentelemetry_sdk::trace::SdkTracerProvider> {
    use opentelemetry_sdk::trace::SdkTracerProvider;

    let mut provider_builder = SdkTracerProvider::builder();

    // stdout exporter opt-in — off por padrão p/ não afogar o REPL do daemon.
    // ponytail: era sempre-ligado; agora atrás de BASTION_OTEL_STDOUT=true.
    if std::env::var("BASTION_OTEL_STDOUT").as_deref() == Ok("true") {
        provider_builder =
            provider_builder.with_batch_exporter(opentelemetry_stdout::SpanExporter::default());
    }

    // OTLP exporter opcional — só se endpoint configurado
    let provider = if let Ok(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
        use opentelemetry_otlp::{SpanExporter, WithExportConfig};
        let otlp_exporter = SpanExporter::builder()
            .with_tonic()
            .with_endpoint(&endpoint)
            .build()?;
        provider_builder.with_batch_exporter(otlp_exporter).build()
    } else {
        provider_builder.build()
    };

    Ok(provider)
}

#[derive(Parser)]
#[command(
    name = "bastion",
    about = "Bastion Life OS",
    long_about = "Open the Bastion terminal UI. With no subcommand, Bastion discovers or starts the local runtime automatically.",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the official terminal UI and connect to a Bastion daemon
    Chat {
        /// Base URL of the daemon webhook server
        #[arg(long, env = "BASTION_URL", default_value = "http://127.0.0.1:8080")]
        url: String,
        /// Existing owner token; prefer the BASTION_TOKEN environment variable
        #[arg(long, env = "BASTION_TOKEN")]
        token: Option<String>,
        /// Canonical owner associated with --token
        #[arg(long, env = "BASTION_OWNER_ID", default_value = "_local")]
        owner: String,
        /// Do not start a missing local runtime automatically
        #[arg(long)]
        no_auto_start: bool,
    },
    /// Execute a single-turn agent call and exit
    Agent {
        #[arg(short = 'm', long, help = "Message to send to the agent")]
        message: String,
    },
    /// Start long-running REPL daemon (reads stdin, responds, loops)
    Daemon,
    /// Codex/OpenCode: sign in to the subscription runtime where Bastion
    /// runs. Claude: check that Claude Code is installed and signed in there
    /// (signing in is your own `claude auth login`; Bastion never runs it)
    Connect {
        /// claude | codex | opencode
        provider: SubscriptionProvider,
    },
    /// Check for a published Bastion release; apply it locally with --apply --yes
    Update {
        /// Download/build the latest release and restart the local Compose deployment
        #[arg(long)]
        apply: bool,
        /// Confirm a local deployment update without an interactive prompt
        #[arg(long)]
        yes: bool,
    },
    /// Internal host-only service used by trusted channel update requests
    #[command(hide = true)]
    Updater {
        #[command(subcommand)]
        action: UpdaterAction,
    },
    /// Companion state and agent-session event bridge
    Companion {
        #[command(subcommand)]
        action: CompanionAction,
    },
    /// Bastion mode: run as a host agent's hook (reads the hook payload on
    /// stdin, answers on stdout, always exits 0 so the host never breaks)
    Hook {
        /// The host agent; supported: claude-code
        host: String,
    },
    /// Presence: running agent sessions, approvals, persona, paired devices
    Presence {
        #[command(subcommand)]
        action: PresenceAction,
    },
    /// Generate a shell completion script (Fase 3.6)
    Completions {
        /// bash | zsh | fish | powershell | elvish
        shell: clap_complete::Shell,
    },
    /// Subscription login and profile management (BAAUTH-01..05) — a
    /// subscription used as an inference credential, NOT the host-CLI
    /// session `connect` signs into.
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Start MCP server over stdio (local subprocess transport).
    /// Used by local agents that control lifecycle (Claude Code, opencode, etc.).
    #[cfg(feature = "mcp-server")]
    McpStdio,
    /// Export agent identity, memories, goals, personas, and config to .af file
    Export {
        /// Export mode: full or template
        #[arg(long, default_value = "full")]
        mode: String,
        /// Include identity secrets in full exports
        #[arg(long)]
        with_identity: bool,
        /// Output path for the .af file
        #[arg(short = 'o', long)]
        output: String,
    },
    /// Import agent identity, memories, goals from .af file
    Import {
        /// Input path to the .af file (omit for stdin)
        input: Option<String>,
        /// Apply standalone personas and non-secret config; skills remain reviewable candidates
        #[arg(long)]
        apply_product_state: bool,
    },
    /// Multi-device: set this installation up as the owner's primary or as a
    /// node of it (spec multi-device-brain-and-nodes).
    Node {
        #[command(subcommand)]
        action: NodeAction,
    },
}

#[derive(Subcommand)]
enum NodeAction {
    /// Make this installation the owner's primary (creates the owner key and
    /// a registry with only this device, at epoch 1).
    Init {
        /// Owner id for this brain (default: BASTION_OWNER_ID or "_local").
        #[arg(long)]
        owner: Option<String>,
    },
    /// Pair this installation as a node of a primary.
    Pair {
        /// The primary's base URL, e.g. https://linux-box.tailnet.ts.net:8443
        #[arg(long)]
        primary: String,
        /// A one-time pairing code from `bastion node pairing-code` on the primary.
        #[arg(long)]
        code: String,
    },
    /// Serve the primary as a node until stopped.
    Run,
    /// Promote this node to primary (owner action, done locally).
    Promote,
}

#[derive(Subcommand)]
enum PresenceAction {
    /// Show agent sessions, pending approvals and the active persona
    Status,
    /// Set the persona host agents act as (no name: back to the default)
    Persona { name: Option<String> },
    /// Approve a pending tool call (id from `bastion presence status`)
    Approve { id: String },
    /// Deny a pending tool call
    Deny { id: String },
    /// Pair a presence device with the code on its screen
    Pair {
        /// The device's address, e.g. 192.168.0.42
        addr: String,
        /// The 4-digit code shown on the device
        code: String,
        /// A name for the device
        #[arg(long)]
        name: Option<String>,
    },
    /// List paired presence devices
    Devices,
    /// Remove a paired presence device
    Unpair { id: String },
}

#[derive(Subcommand)]
enum CompanionAction {
    /// Print level, needs, and game-mode status
    Status,
    /// Record an external coding-agent lifecycle event
    Event {
        /// session-start | activity | session-stop
        kind: EventKind,
        /// Event source, for example claude, codex, or opencode
        #[arg(long, default_value = "external")]
        source: String,
    },
    /// Care for the companion: feed | water | play | sleep
    Care { action: CareAction },
}

/// BAAUTH-01..05. `provider` is a plain string, not a `ValueEnum` like
/// `SubscriptionProvider` above: the set of registered connectors is a
/// runtime fact (`SubscriptionAuthService`'s connector map), not one fixed
/// at CLI-parse time — an unregistered name fails with a clear "unknown
/// provider" from the service itself, listing what IS available.
#[derive(Subcommand)]
enum AuthAction {
    /// Start (or resume) a subscription login flow for a provider
    Connect {
        /// e.g. "codex"
        provider: String,
        /// Which of this owner's profiles for that provider (default: "default")
        #[arg(default_value = "default")]
        profile: String,
        /// Human label shown in `auth list`/`auth status`; defaults to the profile id
        #[arg(long)]
        label: Option<String>,
    },
    /// List every connected subscription profile for this owner
    List,
    /// Show one profile — or every provider that has a profile with this id
    Status { profile: Option<String> },
    /// Disconnect a profile: revokes upstream when the connector supports
    /// it, always removes the local record (BAAUTH-05)
    Disconnect {
        /// `<profile>` (if unambiguous for this owner) or `<provider>/<profile>`
        profile: String,
    },
}

#[derive(Subcommand)]
enum UpdaterAction {
    /// Serve authenticated update requests over a Unix socket
    Serve {
        #[arg(long)]
        socket: String,
        #[arg(long)]
        token: String,
    },
}

/// Fase 3.6: typed in place of a stringly-typed `provider: String` — clap
/// validates the value itself (rejecting bad input with a proper "possible
/// values" error) instead of `connect_subscription`'s own runtime `ensure!`.
/// Kebab-case (clap's `ValueEnum` default) for these single-word variants is
/// already exactly the lowercase form `connect_subscription`/`connect_login_args`
/// match on — `as_str()` below is the single point mapping the enum back to
/// that existing `&str` contract, so neither function's signature changes.
#[derive(ValueEnum, Clone, Copy, Debug)]
enum SubscriptionProvider {
    Claude,
    Codex,
    Opencode,
}

impl SubscriptionProvider {
    fn as_str(self) -> &'static str {
        match self {
            SubscriptionProvider::Claude => "claude",
            SubscriptionProvider::Codex => "codex",
            SubscriptionProvider::Opencode => "opencode",
        }
    }
}

/// Fase 3.6: kebab-case (clap's `ValueEnum` default for multi-word variants)
/// already matches `tui.rs::companion_event`'s existing string contract
/// (`"session-start"`/`"activity"`/`"session-stop"`) — `as_str()` is the one
/// place that mapping is spelled out, so `companion_event`'s signature
/// (`kind: &str`) stays unchanged.
#[derive(ValueEnum, Clone, Copy, Debug)]
enum EventKind {
    SessionStart,
    Activity,
    SessionStop,
}

impl EventKind {
    fn as_str(self) -> &'static str {
        match self {
            EventKind::SessionStart => "session-start",
            EventKind::Activity => "activity",
            EventKind::SessionStop => "session-stop",
        }
    }
}

/// Fase 3.6: `#[value(alias = "rest")]` preserves the old free-typed `"rest"`
/// spelling as a synonym for `Sleep` at the clap parsing layer, so
/// `bastion companion care rest` keeps working verbatim even though the
/// canonical value is now `sleep`. `as_str()` always returns the canonical
/// form — `tui.rs::companion_care`'s own `"sleep" | "rest"` match arm still
/// accepts both directly, for any other caller that passes a raw string.
#[derive(ValueEnum, Clone, Copy, Debug)]
enum CareAction {
    Feed,
    Water,
    Play,
    #[value(alias = "rest")]
    Sleep,
}

impl CareAction {
    fn as_str(self) -> &'static str {
        match self {
            CareAction::Feed => "feed",
            CareAction::Water => "water",
            CareAction::Play => "play",
            CareAction::Sleep => "sleep",
        }
    }
}

fn default_chat_command() -> Command {
    let url = std::env::var("BASTION_URL").unwrap_or_else(|_| {
        let port = std::env::var("BASTION_HTTP_PORT").unwrap_or_else(|_| "8080".to_string());
        format!("http://127.0.0.1:{port}")
    });
    Command::Chat {
        url,
        token: std::env::var("BASTION_TOKEN").ok(),
        owner: std::env::var("BASTION_OWNER_ID").unwrap_or_else(|_| "_local".to_string()),
        no_auto_start: false,
    }
}

/// Fase 2.6: `program` and its login-verb-args for `bastion connect
/// <provider>` — kept local to main.rs (the CLI side) since the shared
/// STATUS-verb table lives in `auth_profile_registry::host_cli_status_args`
/// and is a different verb set (login vs. status). Claude has none: for the
/// Claude subscription Bastion only checks the user's own login.
fn connect_login_args(provider: &str) -> anyhow::Result<&'static [&'static str]> {
    match provider {
        "codex" => Ok(&["login"]),
        "opencode" => Ok(&["auth", "login"]),
        "claude" => {
            anyhow::bail!("Bastion does not sign Claude Code in: run `claude auth login` yourself")
        }
        _ => anyhow::bail!(
            "unknown subscription '{provider}'; use: bastion connect claude|codex|opencode"
        ),
    }
}

/// `bastion connect claude`: checks that Claude Code is installed and signed
/// in where Bastion runs (the host for a native install, the `core`
/// container otherwise) — `claude --version` and `claude auth status`, exit
/// codes only. It never starts a login, never reads `~/.claude` and never
/// copies credentials anywhere: the subscription is used only through the
/// unmodified `claude` binary under the user's own login.
fn check_claude_subscription(
    native: bool,
    project_dir: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    use bastion::auth_profile_registry::{claude_connection_message, ClaudeConnection};
    let run = |args: &[&str]| -> Option<bool> {
        let mut command = if native {
            let mut c = ProcessCommand::new("claude");
            c.args(args);
            c
        } else {
            let mut c = ProcessCommand::new("docker");
            c.args(["compose", "exec", "-T", "core", "claude"])
                .args(args);
            if let Some(dir) = project_dir {
                c.current_dir(dir);
            }
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()
            .map(|s| s.success())
    };
    let version_ok = run(&["--version"]);
    let status_ok = if version_ok == Some(true) {
        run(&["auth", "status"])
    } else {
        None
    };
    let connection = ClaudeConnection::from_checks(version_ok, status_ok);
    let login = if native {
        "claude auth login"
    } else {
        "docker compose exec -it core claude auth login"
    };
    let message = claude_connection_message(connection, login);
    if connection == ClaudeConnection::LoggedIn {
        println!("✔ {message}");
        Ok(())
    } else {
        println!("✘ {message}");
        anyhow::bail!("Claude Code is not ready for the subscription runtime")
    }
}

fn connect_subscription(provider: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(provider, "claude" | "codex" | "opencode"),
        "unknown subscription '{provider}'; use: bastion connect claude|codex|opencode"
    );

    // Native install: the CLIs and their logins are the operator's own, on
    // this host — log in directly, no container in between.
    if std::env::var("BASTION_NATIVE").as_deref() == Ok("1") {
        if provider == "claude" {
            return check_claude_subscription(true, None);
        }
        let login_args = connect_login_args(provider)?;
        let status = ProcessCommand::new(provider).args(login_args).status()?;
        anyhow::ensure!(status.success(), "{provider} login exited with {status}");
        let (verify_program, verify_args) =
            bastion::auth_profile_registry::host_cli_status_args(provider)
                .expect("provider already validated as claude|codex|opencode above");
        let verified = ProcessCommand::new(verify_program)
            .args(verify_args)
            .status()
            .is_ok_and(|s| s.success());
        anyhow::ensure!(
            verified,
            "{provider} login finished but its status check failed"
        );
        println!("✔ {provider} autenticado.");
        return Ok(());
    }

    let project_dir = bastion::compose::locate_project_dir().ok_or_else(|| {
        anyhow::anyhow!(
            "could not locate the Bastion docker-compose project; run from the install dir or set BASTION_COMPOSE_DIR"
        )
    })?;

    // Pre-check: `docker compose exec` on a stopped/missing `core` fails with a
    // generic Docker error that doesn't point at the fix. `-q` prints the
    // container ID only (empty output when nothing matches), so this is a
    // reliable running/not-running signal, unlike the table `docker compose ps`
    // prints by default.
    let running = ProcessCommand::new("docker")
        .args(["compose", "ps", "--status", "running", "-q", "core"])
        .current_dir(&project_dir)
        .output();
    let core_running = matches!(&running,
        Ok(output) if output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
    );
    if !core_running {
        eprintln!(
            "◈ hint: the `core` container doesn't look like it's running — try `docker compose up -d` in {}",
            project_dir.display()
        );
    }

    if provider == "claude" {
        return check_claude_subscription(false, Some(&project_dir));
    }

    let login_args = connect_login_args(provider)?;
    let status = ProcessCommand::new("docker")
        .args(["compose", "exec", "-it", "core", provider])
        .args(login_args)
        .current_dir(&project_dir)
        .status()?;
    anyhow::ensure!(status.success(), "{provider} login exited with {status}");

    // Post-login verification — same verb table `auth_profile_registry`'s
    // `AuthResolver` probes against, so `bastion connect` and the daemon can
    // never disagree on what "logged in" means. Runs INSIDE the container
    // (`exec -T`, no tty) since that's where the login just happened.
    let (verify_program, verify_args) =
        bastion::auth_profile_registry::host_cli_status_args(provider)
            .expect("provider already validated as claude|codex|opencode above");
    let verify_status = ProcessCommand::new("docker")
        .args(["compose", "exec", "-T", "core", verify_program])
        .args(verify_args)
        .current_dir(&project_dir)
        .status();
    match verify_status {
        Ok(status) if status.success() => {
            println!("✔ {provider} autenticado.");
            Ok(())
        }
        Ok(status) => {
            println!("✘ {provider} login não confirmado (verificação saiu com {status}).");
            anyhow::bail!("post-login verification failed for {provider}");
        }
        Err(e) => {
            println!("✘ não foi possível verificar o login: {e}");
            Err(e.into())
        }
    }
}

async fn self_update(apply: bool, yes: bool) -> anyhow::Result<()> {
    let snapshot = bastion::update::check_latest().await?;
    println!(
        "{}",
        bastion::update::snapshot_text(&Arc::new(RwLock::new(snapshot.clone()))).await
    );
    if !snapshot.available || !apply {
        return Ok(());
    }
    anyhow::ensure!(yes, "refusing to update without --yes; review the release then rerun `bastion update --apply --yes`");
    let project_dir = bastion::compose::locate_project_dir().ok_or_else(|| {
        anyhow::anyhow!(
            "could not locate the Bastion docker-compose project; run from the install dir or set BASTION_COMPOSE_DIR"
        )
    })?;
    let installer = project_dir.join("installer.sh");
    anyhow::ensure!(
        installer.is_file(),
        "missing installer.sh in {}",
        project_dir.display()
    );
    let tag = snapshot
        .release_tag
        .ok_or_else(|| anyhow::anyhow!("release check did not return a tag"))?;
    let status = ProcessCommand::new("bash")
        .arg(installer)
        .arg("--dir")
        .arg(&project_dir)
        .arg("--update")
        .arg("--release")
        .arg(tag)
        .arg("--non-interactive")
        // A native install updates natively (rebuild, sidecars, service).
        .args((std::env::var("BASTION_NATIVE").as_deref() == Ok("1")).then_some("--native"))
        .status()
        .context("running the Bastion installer")?;
    anyhow::ensure!(status.success(), "Bastion update exited with {status}");
    Ok(())
}

fn main() -> anyhow::Result<()> {
    // First, before the async runtime or any env/config read: this binary is
    // also the sandbox helper every confined tool and harness starts through.
    bastion::sandbox::forward_helper_invocation();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async_main());
    // Bounded: a blocking stdin read (a terminal, a socket) would otherwise
    // keep the runtime — and the process — alive after SIGTERM forever.
    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    result
}

async fn async_main() -> anyhow::Result<()> {
    // Load .env (if present) before any std::env::var read. Real shell env wins.
    dotenvy::dotenv().ok();
    // BASTION_DATA_DIR: fills in BASTION__SESSION__DB_PATH/BASTION__LOGGING__LOG_PATH/
    // BASTION_SECRETS_DIR/BASTION_PERSONAS_DIR/BASTION_COMPANION_PATH defaults for
    // whichever of those aren't already set — must run before any of them is read
    // (config load, personas dir, companion state path all read theirs below).
    bastion::config::apply_data_dir_defaults();

    let cli = Cli::parse();
    let command = cli.command.unwrap_or_else(default_chat_command);
    if let Command::Chat {
        url,
        token,
        owner,
        no_auto_start,
    } = &command
    {
        return bastion::tui::run(url, token.as_deref(), owner, !no_auto_start).await;
    }
    if let Command::Completions { shell } = &command {
        clap_complete::generate(
            *shell,
            &mut Cli::command(),
            "bastion",
            &mut std::io::stdout(),
        );
        return Ok(());
    }
    if let Command::Companion { action } = &command {
        let output = match action {
            CompanionAction::Status => bastion::tui::companion_status(),
            CompanionAction::Event { kind, source } => {
                bastion::tui::companion_event(kind.as_str(), source).await?
            }
            CompanionAction::Care { action } => {
                bastion::tui::companion_care(action.as_str()).await?
            }
        };
        println!("{output}");
        return Ok(());
    }
    if let Command::Hook { host } = &command {
        return bastion::presence::hook::run(host).await;
    }
    if let Command::Presence { action } = &command {
        use bastion::presence::cli;
        let output = match action {
            PresenceAction::Status => cli::status().await?,
            PresenceAction::Persona { name } => cli::persona(name.as_deref()).await?,
            PresenceAction::Approve { id } => cli::answer(id, true).await?,
            PresenceAction::Deny { id } => cli::answer(id, false).await?,
            PresenceAction::Pair { addr, code, name } => {
                cli::pair(addr, code, name.as_deref()).await?
            }
            PresenceAction::Devices => cli::devices().await?,
            PresenceAction::Unpair { id } => cli::unpair(id).await?,
        };
        println!("{output}");
        return Ok(());
    }
    if let Command::Connect { provider } = &command {
        return connect_subscription(provider.as_str());
    }
    if let Command::Update { apply, yes } = &command {
        return self_update(*apply, *yes).await;
    }
    if let Command::Updater {
        action: UpdaterAction::Serve { socket, token },
    } = &command
    {
        #[cfg(unix)]
        return bastion::update::serve_updater(std::path::Path::new(socket), token).await;
        #[cfg(not(unix))]
        anyhow::bail!("the host updater is only supported on Unix hosts");
    }

    // Load bastion.toml config (non-secret config only; secrets stay in .env)
    let config_path = std::env::var("BASTION_CONFIG").unwrap_or_else(|_| "bastion.toml".to_owned());
    let cfg = bastion::config::load_config(&config_path)?;
    let workspace_root = bastion::config::apply_workspace_default(&cfg.workspace)
        .map_err(|e| anyhow::anyhow!("cannot create the workspace directory: {e}"))?;

    // Init structured JSON logging
    std::fs::create_dir_all(
        std::path::Path::new(&cfg.logging.log_path)
            .parent()
            .unwrap_or_else(|| std::path::Path::new(".bastion")),
    )?;
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&cfg.logging.log_path)?;

    fmt()
        .json()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(log_file)
        .init();
    // After logging, so the detected backend (or why none) is recorded.
    bastion::sandbox::init(cfg.sandbox.mode)?;

    // Init SessionManager
    let db_path = cfg.session.db_path.clone();
    let session = SessionManager::new(&db_path);
    session.init_schema().await?;

    // BAAUTH-01..05: `bastion auth ...` is a one-shot CLI action, not the
    // daemon loop — needs `db_path` (just initialized above) but none of the
    // AgentLoop/registry/backend-profile composition below, so it is handled
    // here and returns, mirroring `Command::Connect`/`Command::Update`'s
    // "handled before daemon initialization" shape (just slightly later,
    // since unlike those this one genuinely needs the session db path).
    // Builds its own `SubscriptionAuthService` instance — a fresh process per
    // CLI invocation, never running concurrently with the daemon's own
    // instance (constructed separately in `daemon_loop`), so this is not a
    // second live copy of anything, just the same constructor called twice.
    if let Command::Auth { action } = &command {
        let owner_id = std::env::var("BASTION_OWNER_ID")
            .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());
        // BMD-32: on a multi-device installation only the current primary
        // logs in or refreshes; the role comes from the device state on disk.
        let refresh_authority = if cfg.devices.enabled {
            bastion::devices::refresh::RefreshAuthority::from_state(
                &bastion::devices::state::DeviceState::open(cfg.devices.state_dir())?,
            )?
        } else {
            bastion::devices::refresh::RefreshAuthority::Standalone
        };
        let service = std::sync::Arc::new(
            bastion::subscription_auth::SubscriptionAuthService::new(
                db_path.clone(),
                std::collections::HashMap::new(),
            )
            .with_refresh_authority(refresh_authority),
        );
        service.init_schema().await?;
        let arg = match action {
            AuthAction::Connect {
                provider,
                profile,
                label,
            } => {
                let mut s = format!("connect {provider} {profile}");
                if let Some(label) = label {
                    s.push(' ');
                    s.push_str(label);
                }
                s
            }
            AuthAction::List => "list".to_string(),
            AuthAction::Status { profile } => match profile {
                Some(p) => format!("status {p}"),
                None => "status".to_string(),
            },
            AuthAction::Disconnect { profile } => format!("disconnect {profile}"),
        };
        match bastion::agent::auth_command::handle(&service, Some(&arg), &owner_id).await {
            Ok(msg) => {
                println!("{msg}");
                return Ok(());
            }
            Err(e) => anyhow::bail!(e),
        }
    }

    // Multi-device (spec multi-device-brain-and-nodes): the `node` commands
    // are one-shot CLI actions over the devices state directory, handled here
    // before the daemon composition below (like `auth`). `run`/`promote` need
    // the session db path; `init`/`pair` do not.
    if let Command::Node { action } = &command {
        let devices_cfg = &cfg.devices;
        match action {
            NodeAction::Init { owner } => {
                let owner_id = owner.clone().unwrap_or_else(|| {
                    std::env::var("BASTION_OWNER_ID").unwrap_or_else(|_| {
                        bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string()
                    })
                });
                let state = bastion::devices::state::DeviceState::open(devices_cfg.state_dir())?;
                let device = bastion::devices::state::default_device_id();
                bastion::devices::primary::init_primary(
                    &state,
                    &owner_id,
                    device.clone(),
                    devices_cfg.address.clone(),
                )?;
                println!(
                    "This installation is now the primary for owner {owner_id:?} (device {device}). \
                     Set [devices] enabled = true and restart the daemon to serve nodes."
                );
            }
            NodeAction::Pair { primary, code } => {
                bastion::devices::node_cmd::pair(devices_cfg, primary, code).await?;
            }
            NodeAction::Run => {
                bastion::devices::node_cmd::run(devices_cfg).await?;
            }
            NodeAction::Promote => {
                bastion::devices::node_cmd::promote(devices_cfg, &db_path).await?;
            }
        }
        return Ok(());
    }

    // Adaptive Execution (US-201): durable store for Pursue tasks, sharing the
    // one session DB. Pending tasks enqueued here are drained by the executor.
    let task_store: Arc<dyn TaskStore> = {
        let store = SqliteTaskStore::new(db_path.clone());
        store.init_schema().await?;
        Arc::new(store)
    };

    // `/committee` decision log, same
    // shared-file-different-schema-owner precedent as SqliteTaskStore above.
    bastion::agent::committee_store::init_schema(&db_path).await?;

    // US External Control Plane and SDK, Phase 2: same fail-closed criticality
    // tier as `task_store` above — the `/v1/*` routes' entire auth story rests
    // on this store, so a schema-init failure here refuses to start rather
    // than silently serving with a broken credential table.
    let control_plane_credential_store =
        Arc::new(bastion::control_plane::credential::SqliteCredentialStore::new(db_path.clone()));
    control_plane_credential_store.init_schema().await?;

    // Observability A3: staged configuration proposals (web proposes,
    // console `/proposal` approves) — same fail-closed init tier.
    let proposal_store = Arc::new(bastion::proposals::SqliteProposalStore::new(
        db_path.clone(),
    ));
    proposal_store.init_schema().await?;

    // A4-U S1: unified config-override store — the single write path for
    // runtime config mutations (`model.selected` / `backend.selected`), with
    // append-only audit. Same fail-closed init tier and same DB file as the
    // proposal store above. Legacy `.bastion/*-selection.json` files are
    // imported once (origin `migration`) and renamed `*.imported` so the
    // retired writers can never race the store again.
    let config_store = bastion::config_store::ConfigStore::new(db_path.clone());
    config_store.init_schema().await?;
    config_store
        .migrate_legacy_file(
            bastion::config_store::KEY_MODEL_SELECTED,
            &bastion::config::model_selection_path(&cfg),
        )
        .await?;
    config_store
        .migrate_legacy_file(
            bastion::config_store::KEY_BACKEND_SELECTED,
            &bastion::config::backend_selection_path(&cfg),
        )
        .await?;

    // US External Control Plane and SDK, Phase 4: same fail-closed tier —
    // `POST /v1/webhook-subscriptions` and every mutation route's event
    // emission depend on these two tables existing.
    let control_plane_webhook_subscription_store = Arc::new(
        bastion::control_plane::webhook_subscription::SqliteWebhookSubscriptionStore::new(
            db_path.clone(),
        ),
    );
    control_plane_webhook_subscription_store
        .init_schema()
        .await?;
    let control_plane_webhook_delivery_store = Arc::new(
        bastion::control_plane::webhook_delivery::SqliteWebhookDeliveryStore::new(db_path.clone()),
    );
    control_plane_webhook_delivery_store.init_schema().await?;

    // D-02: auto-resume most recent session, or create new one
    let session_id = match session.load_most_recent_id().await? {
        Some(id) => {
            tracing::info!(event = "session_resumed", session_id = %id);
            id
        }
        None => {
            let id = session.create_session().await?;
            tracing::info!(event = "session_created", session_id = %id);
            id
        }
    };

    // Init MCP client from bastion.toml [mcp.servers] (D-09). connect_from_config handles
    // failed servers gracefully: logs tracing::warn per failed server and continues.
    // (Previously this used the legacy .bastion/mcp-servers.json path, which isn't mounted
    // in the FROM-scratch container — so memupalace/skill-writer tools were silently absent.)
    // Native install: start the sidecars (confined, no network, on Unix
    // sockets) first, and connect to them alongside the configured servers.
    let mut mcp_servers = cfg.mcp.servers.clone();
    if !cfg.sidecars.enabled.is_empty() {
        // Natively the known sidecars are served here or not at all: drop
        // bastion.toml's container/loopback entries for them.
        mcp_servers.retain(|name, _| {
            !bastion::sidecars::KNOWN
                .iter()
                .any(|known| bastion::sidecars::mcp_server_key(known) == *name)
        });
    }
    mcp_servers.extend(bastion::sidecars::start(&cfg.sidecars).await);
    let mut mcp_client = McpClient::connect_from_config(&mcp_servers).await?;

    // SEC-03: Composio OAuth is opt-in — only constructed when COMPOSIO_API_KEY is
    // actually set. ComposioOAuth::new() itself panics on a missing/empty key (a
    // deliberate fail-loud contract for direct callers), so this guard is what keeps
    // the daemon from panicking at startup for deployments that simply don't use
    // Composio at all.
    let composio_oauth: Option<Arc<bastion_mcp::ComposioOAuth>> =
        if std::env::var("COMPOSIO_API_KEY").is_ok_and(|v| !v.trim().is_empty()) {
            let oauth = Arc::new(bastion_mcp::ComposioOAuth::new(&db_path));
            mcp_client = mcp_client.with_composio_oauth(oauth.clone());
            tracing::info!(event = "composio_oauth_enabled");
            Some(oauth)
        } else {
            None
        };
    // M2 (P3 `ToolSource`): shared by-Arc so it can back both the loop's
    // `ToolSource` port AND the Reflector's directly-registered `McpToolAdapter`
    // (below, in `daemon_loop`) — the SAME connected client, never a second
    // connection. Wrapped only after `with_composio_oauth` above, which still
    // needs owned `McpClient`.
    let mcp_client = Arc::new(mcp_client);
    let mcp_for_product = mcp_client.clone();

    // `[[model_endpoints]]`, before the first provider is built.
    let endpoints = bastion::model_endpoints::ModelEndpoints::build(
        &cfg.model_endpoints,
        &bastion::secret::default_secret_resolver(),
    )?;
    for (id, info) in endpoints.iter() {
        tracing::info!(
            event = "model_endpoint_ready",
            provider = id,
            connected = info.connected,
            models = info.models.len(),
        );
    }
    bastion::model_endpoints::install(endpoints)?;

    // The reviewable TOML default can be overridden by a local `/model` choice
    // persisted in the unified config store (A4-U — previously the
    // `model-selection.json` file, migrated above). This makes an interactive
    // provider switch survive a daemon restart without rewriting bastion.toml.
    let default_model = config_store
        .latest(bastion::config_store::KEY_MODEL_SELECTED)
        .await?
        .as_deref()
        .and_then(bastion::config_store::model_from_value_json)
        .unwrap_or_else(|| cfg.agent.default_model.clone());
    // A4.5: the effective routing table (config-store `routing.rules`
    // override else bastion.toml `[routing]`). A `chat_turn` rule outranks
    // `default_model` for the loop's provider — the same knob `/model`
    // hot-swaps. Defensive by design: a rule whose provider can't be
    // constructed here (key gone since it was approved) logs and falls back
    // to the default model instead of failing startup.
    let routing_table = bastion::routing::load_table(&config_store, &cfg.routing.rules).await;
    // SEAM-03: resolved once at boot, same "next restart" semantics as
    // `compaction` below — `RuntimeTaskExecutor` carries this straight
    // through to every delegated-task session it opens (bastion-agent-runtime
    // 0.1.1's `SessionSpec`/`TaskInput::model_hint`). `None` (no rule
    // configured) is byte-identical to pre-seam behavior.
    let pursue_task_model_hint = routing_table
        .model_for(bastion::routing::RouteClass::PursueTask)
        .map(|s| s.to_string());
    let boot_provider = match routing_table.model_for(bastion::routing::RouteClass::ChatTurn) {
        Some(model) => {
            // Same connectivity guard as `proposals::apply_model_config`:
            // some provider constructors PANIC on a missing env key — probe
            // first so a disconnected rule degrades instead of aborting.
            let kind = bastion::model_endpoints::provider_kind(model);
            let connected = bastion::model_catalog::env_key_for_provider(kind)
                .is_none_or(|env_key| std::env::var(env_key).is_ok_and(|v| !v.is_empty()));
            let resolved = if connected {
                resolve_provider(model)
            } else {
                Err(anyhow::anyhow!("provider '{kind}' is not connected"))
            };
            match resolved {
                Ok(p) => {
                    tracing::info!(event = "routing_chat_turn_applied", model = %model);
                    Some(p)
                }
                Err(e) => {
                    tracing::warn!(
                        event = "routing_chat_turn_failed",
                        model = %model,
                        error = %e,
                        "chat_turn routing rule unusable — falling back to the default model",
                    );
                    None
                }
            }
        }
        None => None,
    };
    let provider: bastion_providers::SharedProvider = Arc::new(RwLock::new(match boot_provider {
        Some(p) => p,
        None => resolve_provider(&default_model)?,
    }));
    // CAB-01..04: same resolve-and-connectivity-guard pattern as chat_turn
    // above, but a GENUINELY SEPARATE `Arc<RwLock<_>>` handle — this must
    // never share `provider`'s Arc, or "distinct from the turn's
    // conversational provider" would be a lie. `None` (no rule, or an
    // unconstructible one) leaves Cabinet on the turn's own provider,
    // byte-identical to pre-seam behavior — same fail-closed-to-default
    // discipline `chat_turn` already uses, never a failed startup.
    let cabinet_provider: Option<bastion_providers::SharedProvider> = match routing_table
        .model_for(bastion::routing::RouteClass::Cabinet)
    {
        Some(model) => {
            let kind = bastion::model_endpoints::provider_kind(model);
            let connected = bastion::model_catalog::env_key_for_provider(kind)
                .is_none_or(|env_key| std::env::var(env_key).is_ok_and(|v| !v.is_empty()));
            let resolved = if connected {
                resolve_provider(model)
            } else {
                Err(anyhow::anyhow!("provider '{kind}' is not connected"))
            };
            match resolved {
                Ok(p) => {
                    tracing::info!(event = "routing_cabinet_applied", model = %model);
                    Some(Arc::new(RwLock::new(p)))
                }
                Err(e) => {
                    tracing::warn!(
                        event = "routing_cabinet_failed",
                        model = %model,
                        error = %e,
                        "cabinet routing rule unusable — Cabinet falls back to the turn's own provider",
                    );
                    None
                }
            }
        }
        None => None,
    };
    // A4 S2: the fallback ladder gets the same overlay treatment as
    // `default_model` above — an approved `model_config` proposal persists
    // `model.fallbacks` in the config store, and it is read HERE (the ladder
    // is passed to `AgentLoop::new` at construction, so a persisted change
    // takes effect on the next restart — see `proposals::apply`).
    let fallback_models = config_store
        .latest(bastion::config_store::KEY_MODEL_FALLBACKS)
        .await?
        .as_deref()
        .and_then(bastion::config_store::fallback_models_from_value_json)
        .unwrap_or_else(|| cfg.agent.fallback_models.clone());

    let daily_budget = cfg.agent.daily_budget_usd;
    // BUP-01/02: model prices — the table packaged with bastion-core plus the
    // operator's `[pricing] overrides` file. A configured override that is
    // missing or invalid stops startup: prices the operator set must apply.
    let pricing = std::sync::Arc::new(
        cfg.pricing
            .build()
            .map_err(|e| anyhow::anyhow!("[pricing]: {e}"))?,
    );
    tracing::info!(
        event = "pricing_ready",
        table = pricing.table_version(),
        overrides = ?cfg.pricing.overrides,
    );

    // Init persona registry (load from BASTION_PERSONAS_DIR, defaulting to "./personas/";
    // empty if missing — PERS-07)
    let registry = PersonaRegistry::load_dir(&bastion::config::personas_dir()).await?;
    // M2 (P1 `Responder`): `registry` moves into `PersonaResponder` below — the
    // kernel no longer holds `AgentLoop.registry`. Several product-level
    // consumers (BastionMcpServer's resources, .af export/import) still need a
    // `PersonaRegistry` handle; keep a clone from BEFORE the move, same pattern
    // as `goals_for_product`/`mcp_for_product` above.
    let registry_for_product = registry.clone();
    // Observability: the SSE broadcast channel is created HERE (not in
    // daemon_loop's webhook section anymore) so `ObservedResponder` can emit
    // turn/persona/cabinet events on the same stream `/events` serves. For
    // non-daemon commands nothing ever subscribes and every send is a no-op.
    let (events_tx, _) = tokio::sync::broadcast::channel::<String>(128);
    // A4-U S1: from here on every successful `ConfigStore::apply` broadcasts
    // a `config.applied` event on the same stream `/events` serves (startup
    // migration/reads above ran before any subscriber could exist).
    let config_store = config_store.with_events(events_tx.clone());
    let mut persona_responder =
        bastion_personas::persona::responder::PersonaResponder::new(registry);
    if let Some(cabinet_provider) = cabinet_provider {
        persona_responder = persona_responder.with_cabinet_provider(cabinet_provider);
    }
    let responder: Arc<dyn bastion_runtime::agent::ports::Responder> =
        Arc::new(bastion::observability::ObservedResponder::new(
            Arc::new(persona_responder),
            events_tx.clone(),
        ));

    // Multi-device: if this installation is set up as the owner's primary,
    // load the hub + event log now, so the shared memory below is wrapped to
    // log every belief write for the replica nodes (BMD-16).
    let devices_primary: Option<Arc<bastion::devices::primary::PrimaryDevices>> =
        if cfg.devices.enabled {
            let state = bastion::devices::state::DeviceState::open(cfg.devices.state_dir())?;
            match bastion::devices::primary::PrimaryDevices::load(state, &db_path)? {
                Some(primary) => {
                    tracing::info!(
                        event = "devices_primary_loaded",
                        device = %primary.device(),
                        epoch = primary.hub().epoch()
                    );
                    Some(primary)
                }
                None => {
                    tracing::info!(
                        event = "devices_enabled_as_node",
                        "[devices] enabled but this device is a node; run `bastion node run`"
                    );
                    None
                }
            }
        } else {
            None
        };

    // Init shared memory
    let memory_backend: Box<dyn bastion_memory::Memory> = match &devices_primary {
        Some(primary) => primary.wrap_memory(Box::new(SqliteMemory::new(&db_path))),
        None => Box::new(SqliteMemory::new(&db_path)),
    };
    let memory: bastion_memory::SharedMemory = Arc::new(RwLock::new(memory_backend));
    if let Some(primary) = &devices_primary {
        primary.attach_memory(memory.clone());
    }

    // Init goal engine
    let goals = GoalEngine::new(&db_path, ScoringConfig::default());
    // M2 (P4 `GoalPort`): `agent.goals` becomes `Option<Arc<dyn GoalPort>>` below
    // — the loop only ever needed `list_goals`. Two other product-level
    // consumers still need the concrete `GoalEngine` (out of scope for this
    // cut, not loop internals): `BastionMcpServer` (its own `goals: GoalEngine`
    // field, src/mcp/server.rs) and `CronService` (needs `drift_nudge` too,
    // src/proactive/mod.rs) — both wired inside `daemon_loop`. Keep a plain
    // clone from BEFORE `goals` moves into the loop and thread it through,
    // rather than reaching into `agent.goals` (no longer the right type).
    let goals_for_product = goals.clone();

    // SEAM #4: inicializar OTel TracerProvider ANTES de AgentLoop::new()
    // (Pitfall 6: se chamado depois, spans no AgentLoop usariam no-op tracer)
    // OTel 0.32: SdkTracerProvider shuts down on drop — keep _otel_provider alive until end of main().
    let _otel_provider = init_otel_provider()
        .unwrap_or_else(|e| {
            tracing::warn!(event = "otel_init_failed", error = %e, "OTel init falhou — usando no-op tracer");
            opentelemetry_sdk::trace::SdkTracerProvider::builder().build()
        });
    opentelemetry::global::set_tracer_provider(_otel_provider.clone());

    let agent_identity: Option<Arc<bastion_mesh::identity::age_identity::AgeIdentity>> =
        if let Ok(identity_key) = std::env::var("MESH_IDENTITY_KEY") {
            match bastion_mesh::identity::age_identity::AgeIdentity::from_bech32(&identity_key) {
                Ok(id) => {
                    tracing::info!(event = "agent_identity_enabled");
                    Some(Arc::new(id))
                }
                Err(e) => {
                    // WR-03: route through the sanitizer instead of logging `e` directly —
                    // keeps the public-facing message generic even if a future error
                    // variant here ever carries secret material.
                    let sanitized = bastion_mesh::identity::age_identity::sanitised_identity_error(
                        &e.to_string(),
                    );
                    tracing::warn!(event = "agent_identity_init_failed", error = %sanitized);
                    None
                }
            }
        } else {
            tracing::info!(event = "agent_identity_disabled");
            None
        };

    // M2 step 3b (D2): the composition root builds the `ToolSource` port and
    // the SEAM #2 context providers, and populates the capability registry
    // from the connected MCP tools — the kernel constructor no longer does any
    // of this itself.
    // P3 `ToolSource` port: wraps the SAME Arc<McpClient> shared with the
    // McpToolAdapters registered into capability_registry below.
    let tool_source: std::sync::Arc<dyn bastion_runtime::agent::ports::ToolSource> =
        std::sync::Arc::new(bastion_mcp::McpToolSource::new(mcp_client.clone()));
    let mut agent = AgentLoop::new(
        provider.clone(),
        session,
        tool_source,
        session_id,
        daily_budget,
        responder,
        memory.clone(),
        Some(std::sync::Arc::new(goals)),
        // Effective ladder: config-store `model.fallbacks` override else
        // bastion.toml (computed above, beside `default_model`).
        fallback_models,
        std::sync::Arc::new(bastion_runtime::capability::SqliteApprovalGate::new(
            &db_path,
        )),
        std::sync::Arc::new(bastion_cognition::eval::failure_sink::EvalFailureSink),
        bastion::agent::default_context_providers(&memory),
        // A3 `ProviderResolver`: registry-backed fallback-ladder resolution.
        std::sync::Arc::new(bastion::model_endpoints::EndpointProviderResolver),
        // A1 `PreCompactionFlush`: MEM-09 dream flush, closing over the memory.
        Some(std::sync::Arc::new(
            bastion_cognition::agent::dream::DreamFlush::new(memory.clone()),
        )),
        // A2 `ToolResultObserver`: skill-writer hot-reload signal (D-06/Gap 1).
        Some(std::sync::Arc::new(
            bastion::agent::skills::SkillReloadObserver,
        )),
    );
    // A4.5 `compaction` routing class: point `AutoCompact::compact`'s
    // summarization at its own provider instead of the turn's conversational
    // one (bastion-core 0.3.0's `with_compaction_provider` seam). Same
    // degrade-don't-abort discipline as the `chat_turn` rule above — a rule
    // whose provider cannot be built logs and leaves compaction on the loop's
    // provider, which is byte-identical to the pre-seam behavior.
    if let Some(model) = routing_table.model_for(bastion::routing::RouteClass::Compaction) {
        let kind = bastion::model_endpoints::provider_kind(model);
        let connected = bastion::model_catalog::env_key_for_provider(kind)
            .is_none_or(|env_key| std::env::var(env_key).is_ok_and(|v| !v.is_empty()));
        let resolved = if connected {
            resolve_provider(model)
        } else {
            Err(anyhow::anyhow!("provider '{kind}' is not connected"))
        };
        match resolved {
            Ok(p) => {
                tracing::info!(event = "routing_compaction_applied", model = %model);
                agent = agent
                    .with_compaction_provider(std::sync::Arc::new(tokio::sync::RwLock::new(p)));
            }
            Err(e) => tracing::warn!(
                event = "routing_compaction_failed",
                model = %model,
                error = %e,
                "compaction routing rule unusable — compaction stays on the loop's provider",
            ),
        }
    }
    // BIG-1 (Gap 2): one McpToolAdapter per connected MCP tool, into the SAME
    // registry instance the loop owns (moved verbatim out of `AgentLoop::new`).
    bastion_mcp::registry_setup::register_mcp_tools(&mut agent.capability_registry, &mcp_client);
    // A5 S5 (S6 adds `POST /companion/event`): the daemon's single
    // in-process writer for companion.json — shared by
    // `CompanionEventCapability` (registered right below) and, later,
    // `POST /companion/care` + `POST /companion/event` (`loadout::router`,
    // wired in `daemon_loop`) via the clone threaded through the
    // `daemon_loop(...)` call below. See `tui::CompanionHandle`'s doc
    // comment for what this does and does not make race-free.
    let companion_handle = bastion::tui::CompanionHandle::load(false);
    agent.capability_registry.register(Arc::new(
        bastion::companion_capability::CompanionEventCapability::new(
            companion_handle.clone(),
            events_tx.clone(),
        ),
    ))?;
    // US-204: governed browser (read-only HTTP backend; interaction/screenshot
    // via CDP is backlog). needs_approval=true, so every web reach crosses the
    // Core approval gate; page content is returned marked untrusted.
    agent
        .capability_registry
        .register(Arc::new(bastion::adaptive::BrowserCapability::http(
            std::env::temp_dir().join("bastion-browser"),
        )))?;
    // `web_search`: finds the pages `browser` reads (SerpAPI, key resolved at
    // call time as SERPAPI_API_KEY). Gated like `browser`; results untrusted.
    agent
        .capability_registry
        .register(Arc::new(bastion::adaptive::WebSearchCapability::new(
            Arc::new(bastion::secret::default_secret_resolver()),
        )))?;
    // Gate 1 follow-up: pairs with `SkillCatalogProvider`
    // (`agent::default_context_providers`) — the provider tells the agent
    // which skills exist, this capability is what actually lets it read
    // one's content.
    agent.capability_registry.register(Arc::new(
        bastion::agent::skills::SkillCapability::new_many(bastion::agent::skills::skill_dirs()),
    ))?;
    // The identity onboarding asks the agent to save its identity with
    // `memory_store`; these are the agent's own hands on the belief memory
    // (core only for the identity, revoke behind approval).
    for capability in
        bastion_cognition::agent::memory_tools::memory_capabilities(agent.memory.clone())
    {
        agent.capability_registry.register(capability)?;
    }
    // Multi-device: a remote tool for every capability the owner granted a
    // node (`<device>_<capability>`), so the model can drive the owner's other
    // devices. Each still passes persona/egress/approval at the registry
    // boundary before the hub sends it (BMD-11).
    if let Some(primary) = &devices_primary {
        for capability in primary.remote_capabilities().await {
            let name = capability.name().to_string();
            if let Err(e) = agent.capability_registry.register(capability) {
                tracing::warn!(event = "devices_remote_cap_skipped", name = %name, error = %e);
            }
        }
    }
    // `[approvals] auto_approve`: after every capability above is registered,
    // re-register the owner's pre-approved ones so they skip the approval gate
    // (exact names only; everything else keeps asking).
    let auto_approve = bastion::approval_policy::apply_auto_approve(
        &mut agent.capability_registry,
        &cfg.approvals.auto_approve,
    )?;
    if !auto_approve.applied.is_empty() {
        tracing::warn!(event = "approvals_auto_approve", capabilities = ?auto_approve.applied);
    }
    if !auto_approve.missing.is_empty() {
        tracing::warn!(event = "approvals_auto_approve_missing", capabilities = ?auto_approve.missing);
    }

    // Build the
    // RuntimeRegistry from whatever AgentRuntime adapters are actually
    // healthy on this host RIGHT NOW — conditional registration, an
    // unhealthy adapter never enters the map (an owner who then selects it
    // gets the fail-closed typed error from `RuntimeRegistry::resolve` at
    // turn start, never a silent fallback to Model). Cheap to build even
    // when `[backend]` is entirely absent from bastion.toml: `health()` here
    // is a handful of `--version` subprocess spawns, not a live session.
    let runtime_registry =
        bastion::agent_runtime_registry::build_runtime_registry(&workspace_root).await;

    let mut backend_profile = bastion::config::backend_profile_from_config(&cfg.backend);
    // Fase 2.2: an interactive `/backend use <id>` choice persisted by a
    // PRIOR run (the unified config store's `backend.selected` key — A4-U,
    // previously `.bastion/backend-selection.json`, migrated above) overlays
    // bastion.toml/env at every subsequent startup — user choice wins over
    // the installer's env-var default, exactly like the `model.selected`
    // read already does for `/model`. Reuses `backend_profile_from_config`
    // (not a bespoke mapping here) so the "model"/"runtime:<id>" grammar and
    // the empty-auth-string-to-None fix stay single-sourced.
    if let Some(selection) = config_store
        .latest(bastion::config_store::KEY_BACKEND_SELECTED)
        .await?
        .as_deref()
        .and_then(bastion::config_store::backend_selection_from_value_json)
    {
        backend_profile =
            bastion::config::backend_profile_from_config(&bastion::config::BackendConfig {
                conversation: Some(selection.conversation.clone()),
                task_runtime: selection.task_runtime.clone(),
                auth: selection.auth.clone(),
            });
        tracing::info!(
            event = "backend_selection_loaded",
            conversation = %selection.conversation,
            "overlaying persisted /backend selection on top of bastion.toml/env",
        );
    }
    if let bastion_runtime::agent::backend::ConversationBackend::Runtime(id) =
        &backend_profile.conversation
    {
        match runtime_registry.get(id) {
            // coverage_note is a pass-through of the adapter's own honest
            // declaration (RuntimeDescriptor::policy_coverage) — never
            // invented from the config string.
            Some(rt) => backend_profile.coverage_note = Some(rt.descriptor().policy_coverage),
            None => tracing::warn!(
                event = "backend_conversation_runtime_not_registered",
                runtime_id = %id,
                "configured conversation backend is not in the RuntimeRegistry (missing binary/auth/health) — \
                 the turn will fail closed with a typed error at turn start, never silently fall back to Model",
            ),
        }
    }
    // Fase 2.9: diagnostic-only pass over every REGISTERED runtime's mapped
    // subscription login state. `agent_runtime_registry`'s own doc explains
    // why `health()` is deliberately NOT "am I logged in" — a
    // registered-but-logged-out runtime stays listed/selectable on purpose,
    // so this never gates registration, only surfaces the gap at startup
    // (`runtime_not_logged_in` warn) instead of only at first-turn failure,
    // and escalates to an error when it's the ACTIVE selection (that turn
    // will fail closed the moment it's tried).
    for descriptor in runtime_registry.descriptors() {
        let Some((_, profile)) = bastion::agent::backend_command::RUNTIME_AUTH_PROFILES
            .iter()
            .find(|(runtime_id, _)| *runtime_id == descriptor.id)
        else {
            continue;
        };
        let logged_in = match cfg.auth.profiles.get(*profile) {
            Some(bastion::config::AuthProfileEntry::HostCli { cli }) => {
                bastion::auth_profile_registry::probe_host_cli(cli)
                    .await
                    .is_ok()
            }
            _ => false,
        };
        if logged_in {
            continue;
        }
        let is_selected = matches!(
            &backend_profile.conversation,
            bastion_runtime::agent::backend::ConversationBackend::Runtime(active_id)
                if active_id.as_str() == descriptor.id
        );
        if is_selected {
            tracing::error!(
                event = "runtime_not_logged_in",
                runtime_id = %descriptor.id,
                auth_profile = %profile,
                selected = true,
                "the SELECTED conversation backend's subscription is not logged in — turns \
                 will fail closed until you run `bastion connect <provider>` or `/connect \
                 <provider>`",
            );
        } else {
            tracing::warn!(
                event = "runtime_not_logged_in",
                runtime_id = %descriptor.id,
                auth_profile = %profile,
                selected = false,
                "registered runtime's subscription is not logged in — still listed/selectable \
                 via /backend, just not usable yet",
            );
        }
    }
    // Verify every configured `[auth.<profile>]` entry against the live host
    // (by reference only — no token ever read/
    // logged, see auth_profile_registry.rs) and wire the result as the
    // AuthResolver a runtime-backed turn checks before start/resume. Cheap
    // even with zero `[auth.*]` sections: the loop over an empty map does
    // nothing, and AgentLoop's own NullAuthResolver default (unchanged if
    // this call is ever removed) already preserves the behavior deployments
    // had before `[auth.*]` existed.
    let auth_resolver = bastion::auth_profile_registry::AuthProfileRegistry::build(&cfg.auth).await;

    // Fase 2.9: `/status` (webhook.rs) needs its own handle to the registry
    // to report per-runtime `cli_present`/`logged_in` — cloned BEFORE the
    // move into `with_runtime_registry` below, same pattern as
    // `goals_for_product`/`mcp_for_product` above. `RuntimeRegistry` is
    // `Clone` (cheap — an `Arc<dyn AgentRuntime>` map).
    let runtime_registry_for_product = runtime_registry.clone();

    agent = agent
        .with_pricing(pricing.clone())
        .with_backend_profile(backend_profile)
        .with_runtime_registry(runtime_registry)
        .with_runtime_workspace_base(workspace_root.clone())
        .with_auth_resolver(std::sync::Arc::new(auth_resolver))
        // Owner-scoped, persisted cross-turn permission queue — the same
        // db_path SqliteApprovalGate above already opens. Without this call
        // AgentLoop keeps NullPermissionGate (fail-closed immediate deny);
        // wiring the real gate here is what lets a
        // delegated task's paused PermissionRequest survive to be resolved
        // by a LATER turn instead of denying instantly.
        .with_permission_gate(std::sync::Arc::new(
            bastion_runtime::capability::SqlitePermissionGate::new(&db_path),
        ));

    match command {
        Command::Chat { .. } => unreachable!("chat is handled before daemon initialization"),
        Command::Companion { .. } => {
            unreachable!("companion is handled before daemon initialization")
        }
        Command::Hook { .. } => unreachable!("hook is handled before daemon initialization"),
        Command::Presence { .. } => {
            unreachable!("presence is handled before daemon initialization")
        }
        Command::Connect { .. } => unreachable!("connect is handled before daemon initialization"),
        Command::Auth { .. } => unreachable!("auth is handled before daemon initialization"),
        Command::Node { .. } => unreachable!("node is handled before daemon initialization"),
        Command::Update { .. } => unreachable!("update is handled before daemon initialization"),
        Command::Updater { .. } => unreachable!("updater is handled before daemon initialization"),
        Command::Completions { .. } => {
            unreachable!("completions is handled before daemon initialization")
        }
        Command::Agent { message } => {
            let response = agent.run_turn(&message).await?;
            println!("{}", response);
        }
        Command::Daemon => {
            let secret_resolver: Arc<dyn bastion_types::SecretResolver> =
                Arc::new(bastion::secret::default_secret_resolver());
            // Multi-device: let the primary seal the secrets the owner grants
            // a node from the same resolver the daemon uses (§5.7).
            if let Some(primary) = &devices_primary {
                primary.attach_secrets(secret_resolver.clone());
            }
            daemon_loop(
                &mut agent,
                &cfg,
                agent_identity,
                composio_oauth,
                goals_for_product,
                mcp_for_product,
                registry_for_product,
                secret_resolver,
                runtime_registry_for_product,
                memory.clone(),
                task_store,
                control_plane_credential_store,
                control_plane_webhook_subscription_store,
                control_plane_webhook_delivery_store,
                proposal_store,
                config_store,
                provider.clone(),
                events_tx,
                companion_handle,
                pursue_task_model_hint,
                devices_primary,
            )
            .await?;
        }
        #[cfg(feature = "mcp-server")]
        Command::McpStdio => {
            use rmcp::ServiceExt;

            let token_perms = build_token_perms(&cfg);
            let personas = Arc::new(registry_for_product.clone());
            // US External Control Plane and SDK, Phase 5: the 5 MCP tools
            // (create_task/get_task/list_tasks/steer_task/cancel_task) live
            // in their own registry, never `agent.capability_registry` — see
            // `control_plane::mcp_tools`'s module doc for why.
            let control_plane_mcp_registry =
                Arc::new(bastion::control_plane::mcp_tools::build_registry(
                    bastion::control_plane::core_ops::CoreOpsState {
                        task_store: task_store.clone(),
                        webhook_subscription_store: control_plane_webhook_subscription_store
                            .clone(),
                        webhook_delivery_store: control_plane_webhook_delivery_store.clone(),
                    },
                ));
            // `McpStdio` is its own process (spawned per stdio client), never
            // sharing memory with a `Daemon` process — so this limiter has
            // nothing to share with; it's just this process's own budget.
            let mcp_server = bastion::mcp::server::BastionMcpServer::new(
                Arc::new(agent.capability_registry.clone()),
                control_plane_mcp_registry,
                memory.clone(),
                personas,
                goals_for_product.clone(),
                token_perms,
                bastion::control_plane::rate_limit::RateLimiter::new(),
            );
            let (stdin, stdout) = rmcp::transport::stdio();
            tracing::info!(event = "mcp_stdio_started", "MCP stdio server starting");
            let running = mcp_server
                .serve((stdin, stdout))
                .await
                .map_err(|e| anyhow::anyhow!("MCP stdio server error: {}", e))?;
            running
                .waiting()
                .await
                .map_err(|e| anyhow::anyhow!("MCP stdio server terminated: {}", e))?;
        }
        Command::Export {
            mode,
            with_identity,
            output,
        } => {
            let owner_id = std::env::var("BASTION_OWNER_ID")
                .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());

            let af = match mode.as_str() {
                "full" => {
                    let identity = if with_identity {
                        agent_identity.as_deref()
                    } else {
                        None
                    };
                    bastion_mesh::interop::export::export_full(
                        &memory,
                        &registry_for_product,
                        &goals_for_product,
                        &cfg.agent,
                        identity,
                        &owner_id,
                    )
                    .await?
                }
                "template" => {
                    if with_identity {
                        anyhow::bail!("--with-identity is only valid with --mode full");
                    }
                    bastion_mesh::interop::export::export_template(
                        &registry_for_product,
                        &cfg.agent,
                    )
                    .await?
                }
                other => {
                    anyhow::bail!("Invalid export mode '{}'. Use 'full' or 'template'.", other)
                }
            };

            let json = serde_json::to_string_pretty(&af)?;
            tokio::fs::write(&output, &json).await?;
            // WR-04: --with-identity embeds the age + Ed25519 SECRET keys in plaintext —
            // this file is the trust root for the entire mesh identity. Restrict to
            // owner-read-write before anything else touches it; the process umask alone
            // (commonly 0644) would leave it group/world-readable on a shared host.
            #[cfg(unix)]
            if with_identity {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o600)).await?;
            }
            tracing::info!(event = "export_complete", mode = %mode, output = %output);
            println!("Exported agent to {output}");
        }
        Command::Import {
            input,
            apply_product_state,
        } => {
            let owner_id = std::env::var("BASTION_OWNER_ID")
                .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());

            let json = match input {
                Some(path) => tokio::fs::read_to_string(&path).await?,
                None => {
                    // Read from stdin
                    let mut buf = String::new();
                    use std::io::Read;
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                }
            };
            let af: bastion_mesh::interop::AgentFile = serde_json::from_str(&json)?;
            let managed = std::env::var("BASTION_DEPLOYMENT_MODE")
                .map(|mode| mode.eq_ignore_ascii_case("managed"))
                .unwrap_or(false);
            let product_import = bastion::product_import::PreparedProductImport::prepare(
                &af,
                apply_product_state,
                managed,
                std::path::Path::new(&config_path),
            )?;
            let restored = bastion_mesh::interop::import::import(
                af,
                &memory,
                &registry_for_product,
                &goals_for_product,
                &owner_id,
            )
            .await?;
            product_import.commit()?;
            if let Some(id) = restored {
                let age_secret = id.age_secret_bech32();
                println!("Import complete. Identity restored.");
                println!("Set MESH_IDENTITY_KEY={age_secret} for mesh use.");
            } else {
                println!("Import complete (no identity in file).");
            }
            if managed && apply_product_state {
                println!("Managed deployment: persona, skill, and config blocks were not applied locally.");
            } else if apply_product_state {
                println!("Personas and non-secret config applied; skills staged as reviewable candidates.");
            }
        }
    }

    // SEAM #4: flush e shutdown do OTel para não perder spans buffered.
    // OTel 0.32: SdkTracerProvider::shutdown() flushes all batch processors.
    // _otel_provider is still alive (owns the processors) — explicit shutdown before drop.
    let _ = _otel_provider.shutdown();

    Ok(())
}

/// Whitelist of "read-only" (command, subcommand) console lines safe to run
/// while a `PendingConsolePrompt` is active — checked against
/// `command_catalog.rs`'s own description of each command before being
/// added here, not just "seems harmless." Deliberately narrow: a command
/// only belongs on this list if EVERY listed subcommand form genuinely
/// never mutates state or starts a new multi-step flow of its own (which
/// would have nowhere to go — only one `PendingConsolePrompt` slot exists
/// at a time). `/task`, `/schedule`, `/credential`, `/extension`,
/// `/proposal` all have OTHER subcommands that DO mutate — those forms
/// fall through to the normal (destructive-looking) `/`-while-pending
/// handling, only the exact forms matched here are exempted.
fn is_read_only_while_prompt_pending(line: &str) -> bool {
    let trimmed = line.trim();
    let (cmd, rest) = trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""));
    let rest = rest.trim();
    match cmd {
        "/help" | "/logs" | "/connect" => true,
        "/model" | "/backend" => rest.is_empty(),
        "/update" => rest.is_empty() || rest == "status",
        "/task" => rest == "list" || rest.starts_with("inspect "),
        "/schedule" | "/credential" | "/extension" | "/auth" => rest == "list",
        "/proposal" => rest == "list" || rest.starts_with("show "),
        _ => false,
    }
}

/// REPL daemon loop: stdin line by line, slash commands, graceful shutdown (D-01).
/// Five select arms: stdin, pending_rx (proactive), inbound_rx (channel), SIGTERM, Ctrl-C.
/// All arms serialize through ONE `&mut agent` — single-turn invariant holds (CR-07).
// Wires 8 independent startup dependencies from `main()`; a params struct would be a
// single-call-site bag with no reusable shape (same rationale as `serve_with_mesh` below).
#[allow(clippy::too_many_arguments)]
async fn daemon_loop(
    agent: &mut AgentLoop,
    cfg: &bastion::config::BastionConfig,
    agent_identity: Option<Arc<bastion_mesh::identity::age_identity::AgeIdentity>>,
    // SEC-03: opt-in Composio OAuth client (Some only when COMPOSIO_API_KEY is
    // configured) — wired into both the agent (/connect-app-composio) and the
    // webhook server's /auth/composio/callback route below.
    composio_oauth: Option<Arc<bastion_mcp::ComposioOAuth>>,
    // M2 (P4 `GoalPort`): concrete `GoalEngine` for the two product-level
    // consumers `daemon_loop` wires up (`BastionMcpServer`'s MCP-over-HTTP
    // resources, `CronService`'s heartbeat) that need more than the loop's
    // `list_goals`-only port surface. Same underlying engine `agent.goals`
    // wraps — cloned in `main()` before it moved into the loop.
    goals_for_product: GoalEngine,
    // M2 (P3 `ToolSource`): concrete `Arc<McpClient>` for the Reflector's
    // directly-registered `McpToolAdapter` below — the SAME connected client
    // `agent.tool_source` wraps, shared by-Arc from `main()`.
    mcp_for_product: Arc<McpClient>,
    // M2 (P1 `Responder`): concrete `PersonaRegistry` for `BastionMcpServer`'s
    // resources and `CommandResources` (`/as`/`/cabinet` validation) — the SAME
    // registry `PersonaResponder` wraps, cloned in `main()` before it moved
    // into the responder.
    registry_for_product: PersonaRegistry,
    // The injectable resolver every daemon-level `SecretRef` (currently
    // `APP_JWT_SECRET`, `BASTION_INFER_TOKEN`) is resolved through at boot —
    // env var today, optionally a mounted-secrets directory
    // (`BASTION_SECRETS_DIR`); a hosted operator's own secret manager is a
    // drop-in replacement built in `main()`, never a daemon_loop change.
    secret_resolver: Arc<dyn bastion_types::SecretResolver>,
    // Fase 2.9: cloned BEFORE `agent.with_runtime_registry` moved the
    // original — `/status` (webhook.rs) reports per-runtime
    // `cli_present`/`logged_in` from this handle.
    runtime_registry_for_product: bastion_runtime::agent::backend::RuntimeRegistry,
    // US-201: durable Pursue-task store, shared with the cockpit/executor.
    // Shared procedural memory used to enrich and attribute durable Pursue tasks.
    memory: bastion_memory::SharedMemory,
    task_store: Arc<dyn TaskStore>,
    // US External Control Plane and SDK, Phase 2: backs the `/v1/*` read
    // routes' auth (`resolve_credential_or_401`) — same criticality tier as
    // `task_store` above (constructed fail-closed in `main()`, see its
    // `init_schema` call site), threaded through so `daemon_loop` can build
    // `control_plane::routes::ControlPlaneState` for `serve_with_mesh`.
    control_plane_credential_store: Arc<bastion::control_plane::credential::SqliteCredentialStore>,
    // US External Control Plane and SDK, Phase 4: backs
    // `POST /v1/webhook-subscriptions` and its SSRF gate.
    control_plane_webhook_subscription_store: Arc<
        bastion::control_plane::webhook_subscription::SqliteWebhookSubscriptionStore,
    >,
    // Phase 4: the durable retry queue `run_delivery_loop` (spawned inside
    // this function, below) sweeps. Threaded from `main()` alongside the
    // other two Control Plane stores rather than constructed here so all
    // three share the identical fail-closed-at-boot criticality tier.
    control_plane_webhook_delivery_store: Arc<
        bastion::control_plane::webhook_delivery::SqliteWebhookDeliveryStore,
    >,
    // Observability A3: staged proposals — backs both the web POST
    // /proposals route (built into the loadout router below) and the
    // console `/proposal` cockpit.
    proposal_store: Arc<bastion::proposals::SqliteProposalStore>,
    // A4-U S1: the unified config-override store `/model` and `/backend`
    // write through (audit + `config.applied` SSE) and
    // `GET /config/overrides` reads from. Already carries the `events_tx`
    // sender (attached in `main()`), so every apply here propagates live.
    config_store: bastion::config_store::ConfigStore,
    // A4 S2: the SAME live provider handle the loop runs on (`main()` keeps
    // a clone) — an approved `model_config` proposal hot-swaps it exactly
    // like `/model` does.
    provider: bastion_providers::SharedProvider,
    // Observability: SSE broadcast channel, created in `main()` so the
    // `ObservedResponder` decorator (built there, before this call) shares
    // the exact stream `/events` serves — see `bastion::observability`.
    events_tx: tokio::sync::broadcast::Sender<String>,
    // A5 S5 (S6 adds `POST /companion/event`): the SAME shared handle
    // `CompanionEventCapability` mutates through (registered on
    // `agent.capability_registry` in `main()`, before this call) —
    // `POST /companion/care` / `POST /companion/event` below wire the
    // other end.
    companion_handle: bastion::tui::CompanionHandle,
    // SEAM-03: resolved once at boot from `routing.rules`'s `pursue_task`
    // entry (same `routing_table` `chat_turn`/`compaction` already read from
    // in `main()`) — threaded through to every `RuntimeTaskExecutor` this
    // loop spawns via `run_coding_pursue`/`run_delegated`. `None` (no rule
    // configured) is byte-identical to pre-seam behavior.
    pursue_task_model_hint: Option<String>,
    // Multi-device: `Some` when this installation serves as the owner's
    // primary (loaded in `main()`). It carries the hub, event log, registry
    // and reconciliation; here it mounts the `/node` + `/devices` routes and
    // spawns the replicator/reconciler.
    devices_primary: Option<Arc<bastion::devices::primary::PrimaryDevices>>,
) -> anyhow::Result<()> {
    use bastion::agent::command::{CommandResources, CommandResult};
    use tokio::io::{AsyncBufReadExt, BufReader};

    // Multi-device: start the replicator + reconciler for this primary.
    if let Some(primary) = &devices_primary {
        primary.spawn_background();
    }

    // A4 S2: staged `secret_set` values live ONLY in this in-memory pen
    // between the web POST and the console approve (see
    // `proposals::PendingSecretValues`) — shared by the loadout router
    // (which fills it) and the `/proposal` cockpit (which drains it).
    let pending_secret_values = bastion::proposals::PendingSecretValues::default();
    // Resources an approved proposal's apply step may need. `actor` is
    // stamped per-approve by the cockpit with the approving owner.
    let proposal_apply_resources = bastion::proposals::ApplyResources {
        config_store: Some(config_store.clone()),
        provider: Some(provider.clone()),
        // The loop's OWN ladder handle (not a copy of the config value), so an
        // approved `model_config` reaches the running loop between turns.
        fallback_models: Some(agent.fallback_models.clone()),
        pending_secrets: pending_secret_values.clone(),
        secrets_dir: std::env::var("BASTION_SECRETS_DIR")
            .ok()
            .filter(|d| !d.trim().is_empty())
            .map(std::path::PathBuf::from),
        actor: None,
    };

    // Observability frontend: the one lifecycle observer every adaptive
    // cycle/delegation in this daemon emits through — SSE (`/events`) +
    // Control Plane delivery queue (attempt.completed / task.escalated) +
    // the tracing line TracingObserver used to own.
    let lifecycle_observer: Arc<dyn bastion_runtime::hooks::Observer> =
        bastion::observability::LifecycleObserver::new(
            events_tx.clone(),
            bastion::control_plane::core_ops::CoreOpsState {
                task_store: task_store.clone(),
                webhook_subscription_store: control_plane_webhook_subscription_store.clone(),
                webhook_delivery_store: control_plane_webhook_delivery_store.clone(),
            },
        );
    use tokio::signal::unix::{signal, SignalKind};

    // PROACT-05: take pending_rx out of the agent so we own it in the select! loop.
    // Because select! processes ONE branch per iteration and run_turn fully awaits,
    // a pending message is only picked up BETWEEN turns — this IS the structural guarantee.
    let mut pending_rx = agent
        .pending_rx
        .take()
        .expect("pending_rx must be available at daemon start");

    // Session/memory/
    // provider are guaranteed initialized by the time `daemon_loop` is ever
    // called — `main()` already propagated any of their own init failures
    // before dispatching to `Command::Daemon` — so they're marked ready
    // right here, at the top. `channels` is marked ready only once every
    // configured channel below has finished its spawn attempt, right before
    // the `select!` loop starts (see near the bottom of this function).
    let readiness = bastion::channel::operational::ReadinessState::new();
    readiness.mark_session_ready();
    readiness.mark_memory_ready();
    readiness.mark_provider_ready();
    let lifecycle_auth = bastion::channel::operational::DaemonAccessAuth::new(
        secret_resolver
            .resolve("BASTION_DAEMON_TOKEN")
            .ok()
            .map(|v| v.expose_secret().to_string()),
    );
    // Cloned rather than moved: the same fail-closed bearer check also gates
    // the optional extension-UI surface further down (`extension_ui_routes`).
    let lifecycle = bastion::channel::operational::LifecycleControl::new(lifecycle_auth.clone());
    // Public release discovery is deliberately decoupled from agent readiness:
    // a temporary GitHub outage must never stop a personal runtime. The shared
    // snapshot feeds /status, /update, and the TUI command path.
    let updates = Arc::new(RwLock::new(bastion::update::UpdateSnapshot::current()));
    bastion::update::spawn_checker(updates.clone());

    // M2 (P5 despejo): `otc_store`/`composio_oauth` are no longer `AgentLoop`
    // fields — this replaces `agent.set_otc_store`/`agent.set_composio_oauth`.
    // Declared here (before the webhook-gated block below, which is the only
    // place that ever populates otc_store/composio_oauth — same condition as
    // before) so BOTH select! arms below (`stdin` and `inbound_rx`) that call
    // `agent.handle_command` see the same resources the removed setters used
    // to inject onto `agent`.
    // M2 (P1 `Responder`): `registry` is set unconditionally right away
    // (unlike otc_store/composio_oauth) — `/as`/`/cabinet` validation needs it
    // regardless of whether the webhook channel is running, matching the
    // original `self.registry` field's always-present behavior.
    let mut command_resources = CommandResources {
        registry: registry_for_product.clone(),
        // A4-U S1: `/model` persists through the unified config store (key
        // `model.selected`) instead of the legacy model-selection.json —
        // same store both `/backend` dispatch arms below write through.
        model_selection: Some(bastion::agent::command::ModelSelection {
            store: config_store.clone(),
            default_model: cfg.agent.default_model.clone(),
        }),
        auth: cfg.auth.clone(),
        updates: Some(updates.clone()),
        ..Default::default()
    };

    // CR-07: create AgentHandle + inbound receiver BEFORE the select! loop.
    // Channels (Telegram, webhook) hold clones of `handle` and send messages into `inbound_rx`.
    // The select! arm below serializes all channel turns through the SAME agent as stdin/proactive.
    let (agent_handle, mut inbound_rx) = handle::channel();

    // CHAN-02/D-05: OwnerMaps for ALL 7 channels are now projected from the single
    // `[[identity]]` table (bastion::config::owner_map_for_*) instead of the old
    // scattered per-channel env vars (BASTION_WEBHOOK_OWNERS/BASTION_TELEGRAM_OWNERS).
    // This is the plan 10-09 deliverable that makes CHAN-02's "unified owner-based
    // routing" claim literally true — one mechanism, not N.
    let mut webhook_owner_map = bastion::config::owner_map_for_webhook(&cfg.identity);
    if let Ok(token) = std::env::var("BASTION_BOOTSTRAP_TOKEN") {
        if !token.trim().is_empty() {
            let owner = std::env::var("BASTION_OWNER_ID")
                .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());
            webhook_owner_map.0.insert(token, owner);
        }
    }
    let telegram_owner_map = bastion::config::owner_map_for_telegram(&cfg.identity);
    #[cfg(feature = "channels-extra")]
    let whatsapp_owner_map = bastion::config::owner_map_for_whatsapp(&cfg.identity);
    #[cfg(feature = "channels-extra")]
    let discord_owner_map = bastion::config::owner_map_for_discord(&cfg.identity);
    #[cfg(feature = "channels-extra")]
    let slack_owner_map = bastion::config::owner_map_for_slack(&cfg.identity);
    #[cfg(feature = "channels-extra")]
    let email_owner_map = bastion::config::owner_map_for_email(&cfg.identity);

    // GET /loadout's `extensions` field: `ExtensionHost` isn't constructed
    // until well after the webhook router below (`reload_persisted` runs
    // near the end of this function's boot sequence) — declared here, above
    // the webhook block, so a clone can go into `loadout::router` now and
    // the original still be around later to write the real list into once
    // `reload_persisted` has run. See `loadout::LoadoutState::extensions_live`.
    let extensions_live: std::sync::Arc<std::sync::RwLock<Vec<String>>> =
        std::sync::Arc::new(std::sync::RwLock::new(Vec::new()));

    // A channel starts only when it is enabled in bastion.toml AND its required
    // secret/address is present in the environment.
    if cfg.channels.webhook.enabled {
        if let Ok(addr) = std::env::var("BASTION_WEBHOOK_ADDR") {
            // Kill port footgun: docker-compose.yml publishes host:BASTION_HTTP_PORT to
            // container:8080 unconditionally (the `ports:` mapping there is hardcoded).
            // A BASTION_WEBHOOK_ADDR that doesn't bind :8080 inside the container would
            // silently make the daemon unreachable through the published port.
            if std::path::Path::new("/.dockerenv").exists() && !addr.ends_with(":8080") {
                tracing::warn!(
                    event = "webhook_addr_port_mismatch",
                    addr = %addr,
                    "running inside Docker but BASTION_WEBHOOK_ADDR does not end in :8080 — \
                     the published port mapping in docker-compose.yml hardcodes the \
                     container-side port to 8080; the daemon will bind a port nothing forwards to"
                );
            }
            let h = agent_handle.clone();
            let owner_map = webhook_owner_map;
            // Phase 6: mesh connectivity — load peers from config. The SSE
            // broadcast channel now arrives as the `events_tx` parameter
            // (created in `main()` so `ObservedResponder` shares it).
            let peer_map_initial = bastion::config::load_mesh_peers(cfg);
            let mesh_peer_map = Arc::new(RwLock::new(peer_map_initial));
            // WR-01/CR-04: APP_JWT_SECRET must be set — no insecure fallback. This is the
            // actual `bastion daemon` startup path (serve_with_mesh performs no validation
            // of its own); only `WebhookChannel::run`, which daemon_loop never calls, had
            // the fail-closed check. Fail here instead of silently signing/verifying JWTs
            // with a well-known default that anyone reading this public repo can use to
            // impersonate any owner.
            //
            // Loop 3-D: resolved BY REFERENCE through the injected
            // `SecretResolver` (env var today; a mounted-file/hosted secret
            // manager transparently for an operator that sets
            // `BASTION_SECRETS_DIR` or injects their own resolver in `main()`)
            // rather than reading `std::env::var` directly — same contract as
            // `BASTION_INFER_TOKEN` below.
            let jwt_secret = secret_resolver
                .resolve("APP_JWT_SECRET")
                .map_err(|_| {
                    tracing::error!(
                        event = "webhook_no_jwt_secret",
                        "APP_JWT_SECRET is not set — refusing to start"
                    );
                    anyhow::anyhow!(
                        "APP_JWT_SECRET must be set; refusing to start with a hardcoded default"
                    )
                })?
                .expose_secret()
                .to_string();

            // Phase 6 Wave 2: P2PTransport + MeshSliceProvider when MESH_IDENTITY_KEY is set.
            let (mesh_transport, mesh_slice_store) = if let Ok(identity_key) =
                std::env::var("MESH_IDENTITY_KEY")
            {
                let local_owner = std::env::var("BASTION_OWNER_ID")
                    .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());
                let transport = bastion_mesh::mesh::p2p::P2PTransport::new(
                    local_owner.clone(),
                    identity_key,
                    mesh_peer_map.clone(),
                    events_tx.clone(),
                );
                let shared: bastion_mesh::mesh::SharedMeshTransport = Arc::new(transport);

                // MeshSliceProvider::new returns (provider, store); build the `from_store`
                // provider here (M2 P5 despejo — `add_mesh_slice_provider` is gone from the
                // loop; it only receives an already-built `TurnContextProvider` boxed now).
                let (_, store) = bastion_mesh::mesh::context_provider::MeshSliceProvider::new(
                    local_owner.clone(),
                );
                // WR-06: mirrors the removed `add_mesh_slice_provider`'s OWN owner
                // resolution exactly (BASTION_OWNER_ID, then MESH_OWNER_ID, then
                // DEFAULT_OWNER) — deliberately NOT the outer `local_owner` above (no
                // MESH_OWNER_ID fallback there); preserved verbatim, not reconciled.
                let local_owner_for_mesh_provider = std::env::var("BASTION_OWNER_ID")
                    .or_else(|_| std::env::var("MESH_OWNER_ID"))
                    .unwrap_or_else(|_| bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string());
                let mesh_provider =
                    bastion_mesh::mesh::context_provider::MeshSliceProvider::from_store(
                        local_owner_for_mesh_provider,
                        store.clone(),
                    );
                agent.add_context_provider(Box::new(mesh_provider));
                tracing::info!(
                    event = "mesh_slice_provider_registered",
                    "MeshSliceProvider registered in context_providers (SEAM #2)"
                );

                // Periodic mesh sync (mesh.sync_interval minutes, default 15; 0 = disable)
                let sync_interval = cfg.mesh.sync_interval;
                let _mesh_sync_handle = bastion_mesh::scheduler::cron::spawn_mesh_sync_job(
                    shared.clone(),
                    mesh_peer_map.clone(),
                    agent.memory.clone(),
                    local_owner,
                    sync_interval,
                );
                tracing::info!(
                    event = "mesh_transport_enabled",
                    sync_interval_minutes = sync_interval
                );

                (Some(shared), Some(store))
            } else {
                tracing::info!(
                    event = "mesh_transport_disabled",
                    "MESH_IDENTITY_KEY not set — mesh disabled"
                );
                (None, None)
            };

            // agent_identity was already loaded above (line ~170) — reuse outer scope.
            let agent_name =
                std::env::var("BASTION_AGENT_NAME").unwrap_or_else(|_| "bastion".to_string());

            // ONE rate-limiter instance for this whole daemon process,
            // shared by the `/v1/*`
            // HTTP layer below and (when `mcp-server` is enabled) the 5
            // Control Plane MCP tools, so both surfaces count against the
            // same budget per credential. See `rate_limit.rs`'s module doc
            // for why this is simpler-not-a-fix (HTTP and MCP tokens are
            // separate spaces today, so nothing double-spends either way).
            let rate_limiter = bastion::control_plane::rate_limit::RateLimiter::new();

            // Build MCP Streamable HTTP server if enabled.
            // M3-05: compiled only under the `mcp-server` feature; without it,
            // `mcp_routes` is always `None` (and an enabled config is warned about).
            #[cfg(feature = "mcp-server")]
            let mcp_routes = if cfg.mcp_server.enabled {
                // Clone AgentLoop components that BastionMcpServer needs.
                let cap_registry = Arc::new(agent.capability_registry.clone());
                let mem = agent.memory.clone();
                let personas = Arc::new(registry_for_product.clone());
                let goals = goals_for_product.clone();
                let token_perms = build_token_perms(cfg);
                // WR-06: after CR-01's fail-closed auth fix, an empty token map means the
                // server is enabled but permanently unreachable (no token can ever match) —
                // the safe direction, but still a likely operator mistake worth surfacing
                // instead of a silent "MCP server doesn't work" support report.
                if token_perms.is_empty() {
                    tracing::warn!(
                    event = "mcp_server_no_tokens_configured",
                    "mcp_server.enabled=true but [mcp_server.tokens] is empty — no client can authenticate"
                );
                }
                // Phase 5: same dedicated registry as the McpStdio arm above
                // — see `control_plane::mcp_tools`'s module doc.
                let control_plane_mcp_registry =
                    Arc::new(bastion::control_plane::mcp_tools::build_registry(
                        bastion::control_plane::core_ops::CoreOpsState {
                            task_store: task_store.clone(),
                            webhook_subscription_store: control_plane_webhook_subscription_store
                                .clone(),
                            webhook_delivery_store: control_plane_webhook_delivery_store.clone(),
                        },
                    ));
                let router = bastion::mcp::server::build_mcp_axum_router(
                    cap_registry,
                    control_plane_mcp_registry,
                    mem,
                    personas,
                    goals,
                    std::sync::Arc::new(std::sync::RwLock::new(token_perms)),
                    rate_limiter.clone(),
                    &cfg.mcp_server.mount_path,
                );
                tracing::info!(
                    event = "mcp_server_enabled",
                    mount_path = %cfg.mcp_server.mount_path,
                );
                Some(router)
            } else {
                tracing::info!(event = "mcp_server_disabled");
                None
            };
            #[cfg(not(feature = "mcp-server"))]
            let mcp_routes: Option<axum::Router> = {
                if cfg.mcp_server.enabled {
                    tracing::warn!(
                    event = "mcp_server_not_compiled",
                    "mcp_server.enabled=true but this binary was built without the `mcp-server` feature"
                );
                }
                None
            };

            // Runtime-backed turns reach Bastion's memory, personas and
            // capabilities through an MCP bridge of their own (loopback, one
            // in-memory token per owner) — only when an adapter that can take
            // one (`acp_*`) is registered. Built here, after every capability
            // is registered, because `CapabilityRegistry` clones are snapshots.
            #[cfg(feature = "mcp-server")]
            if runtime_registry_for_product
                .descriptors()
                .iter()
                .any(|d| d.id.starts_with("acp_"))
            {
                match bastion::harness_bridge::HarnessBridge::start(
                    Arc::new(agent.capability_registry.clone()),
                    Arc::new(bastion_runtime::capability::CapabilityRegistry::new()),
                    agent.memory.clone(),
                    Arc::new(registry_for_product.clone()),
                    goals_for_product.clone(),
                )
                .await
                {
                    Ok(bridge) => agent.runtime_mcp_bridge = Some(bridge.as_runtime_bridge()),
                    Err(e) => tracing::warn!(event = "harness_bridge_failed", error = %e),
                }
            }

            // CR-02: create an OtcStore and pass it to serve_with_mesh so skill commands
            // can insert BAST-XXXX codes for /auth/exchange and /mesh/pair.
            // The same Arc is injected into the agent so the /connect-app REPL command
            // writes codes the webhook server reads (06-08 OTC-writer wiring).
            let otc_store = bastion::channel::webhook::new_otc_store();
            command_resources.otc_store = Some(otc_store.clone());

            // SEC-03: mirrors the OTC store wiring above — inject the same ComposioOAuth
            // Arc into both the command dispatch (for /connect-app-composio) and
            // serve_with_mesh (for the /auth/composio/callback route), only when configured.
            if let Some(oauth) = &composio_oauth {
                command_resources.composio_oauth = Some(oauth.clone());
            }

            // WhatsApp (CHAN-01): reuses this same webhook router (10-RESEARCH.md
            // Pattern 1) — no second axum server. `WHATSAPP_PHONE_NUMBER_ID` presence
            // gates whether we attempt to build a sender at all.
            // M3-05: runtime wiring gated under `channels-extra` (the module itself
            // always compiles — its types thread through the webhook router).
            #[cfg(feature = "channels-extra")]
            let whatsapp_config = if cfg.channels.whatsapp.as_ref().is_some_and(|c| c.enabled)
                && std::env::var("WHATSAPP_PHONE_NUMBER_ID").is_ok()
            {
                match bastion::channel::whatsapp::WhatsAppSender::from_env() {
                    Ok(sender) => Some(bastion::channel::whatsapp::WhatsAppConfig {
                        owner_map: whatsapp_owner_map,
                        sender: std::sync::Arc::new(sender),
                    }),
                    Err(e) => {
                        tracing::warn!(event = "whatsapp_start_failed", error = %e);
                        None
                    }
                }
            } else {
                None
            };
            #[cfg(not(feature = "channels-extra"))]
            let whatsapp_config: Option<bastion::channel::whatsapp::WhatsAppConfig> = {
                if std::env::var("WHATSAPP_PHONE_NUMBER_ID").is_ok() {
                    tracing::warn!(
                    event = "whatsapp_not_compiled",
                    "WHATSAPP_PHONE_NUMBER_ID is set but this binary was built without the `channels-extra` feature"
                );
                }
                None
            };

            // Cloned BEFORE the `async move` block below — `readiness`/`lifecycle`
            // are used again later in `daemon_loop` (readiness.mark_channels_ready()
            // right before the select! loop; the shutdown/reload arms inside it),
            // so the ORIGINAL bindings must survive this spawn, not be moved into it.
            let readiness_for_webhook = readiness.clone();
            let lifecycle_for_webhook = lifecycle.clone();
            // Fase 2.9: `/status` needs its own registry handle + the
            // `[auth.*]` table inside the spawned task.
            let runtime_registry_for_webhook = runtime_registry_for_product.clone();
            let auth_for_webhook = cfg.auth.clone();
            let updates_for_webhook = updates.clone();
            // See the `extensions_live` declaration above `if
            // cfg.channels.webhook.enabled` — the ORIGINAL is written to
            // later, after `reload_persisted` runs.
            let extensions_live_for_webhook = extensions_live.clone();
            // Boot-time skills scan (M4.2): `SkillsLoader::load_all` existed
            // but nothing called it from `main()` — a pre-existing gap
            // `extension_command.rs`'s own module doc used to call out.
            // Scan both the operator-managed `SKILLS_DIR` and the optional
            // core-writable `EXTENSION_SKILLS_DIR`; native installs collapse
            // them to one root by default. SkillReloadObserver still handles
            // skill-writer's single-file signals from the primary root.
            // `spawn_blocking`: `load_all` does synchronous directory/file
            // I/O (one read per skill's SKILL.md) — never run inline on the
            // async boot path's worker thread.
            let skills_dirs = bastion::agent::skills::skill_dirs();
            let loaded_skill_names: Vec<String> = match tokio::task::spawn_blocking(move || {
                bastion::agent::skills::SkillsLoader::load_all_from(&skills_dirs)
            })
            .await
            {
                Ok(Ok(skills)) => skills.into_iter().map(|s| s.id).collect(),
                Ok(Err(e)) => {
                    tracing::warn!(event = "skills_load_failed", error = %e);
                    Vec::new()
                }
                Err(e) => {
                    tracing::warn!(event = "skills_load_join_failed", error = %e);
                    Vec::new()
                }
            };
            // Observability A2 (Loadout): boot-time composition snapshot —
            // personas, tools, runtimes, channels, MCP servers — served at
            // GET /loadout for the web app's assembled-pieces view.
            // `extensions` isn't part of this snapshot at all anymore
            // (`loadout::snapshot` no longer even takes it as a param):
            // `ExtensionHost` is constructed later in `daemon_loop`'s boot
            // sequence, so `extensions_live` (declared above the webhook
            // block) carries it instead — `loadout_handler` overlays that
            // live value onto this otherwise-frozen snapshot at request
            // time. See `loadout::LoadoutState::extensions_live`.
            // Presence (docs/en/presence.md): the snapshot/action contract
            // every surface shares, the routes the Bastion-mode pack's hooks
            // call, and the pusher feeding paired devices. Merged into the
            // loadout router below — same owner auth, same listener.
            let presence_routes = if cfg.presence.enabled {
                let service = bastion::presence::PresenceService::new(
                    cfg.presence.clone(),
                    events_tx.clone(),
                    companion_handle.clone(),
                    bastion::presence::context::ContextSources {
                        memory: agent.memory.clone(),
                        personas: Arc::new(registry_for_product.clone()),
                        goals: goals_for_product.clone(),
                    },
                );
                service.start_device_pusher();
                tracing::info!(
                    event = "presence_mounted",
                    rules = cfg.presence.rules.len(),
                    devices = service.devices.all().len(),
                );
                Some(bastion::presence::routes::router(
                    service,
                    owner_map.clone(),
                    jwt_secret.clone(),
                ))
            } else {
                None
            };
            let loadout_routes = Some(bastion::loadout::router(
                bastion::loadout::snapshot(
                    registry_for_product
                        .names()
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    agent
                        .capability_registry
                        .list_names()
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    runtime_registry_for_product
                        .descriptors()
                        .iter()
                        .map(|d| d.id.to_string())
                        .collect(),
                    vec![
                        bastion::loadout::ChannelPiece {
                            id: "webhook",
                            enabled: cfg.channels.webhook.enabled,
                        },
                        bastion::loadout::ChannelPiece {
                            id: "telegram",
                            enabled: cfg.channels.telegram.enabled,
                        },
                        bastion::loadout::ChannelPiece {
                            id: "whatsapp",
                            enabled: cfg.channels.whatsapp.as_ref().is_some_and(|c| c.enabled),
                        },
                        bastion::loadout::ChannelPiece {
                            id: "discord",
                            enabled: cfg.channels.discord.as_ref().is_some_and(|c| c.enabled),
                        },
                        bastion::loadout::ChannelPiece {
                            id: "slack",
                            enabled: cfg.channels.slack.as_ref().is_some_and(|c| c.enabled),
                        },
                        bastion::loadout::ChannelPiece {
                            id: "email",
                            enabled: cfg.channels.email.as_ref().is_some_and(|c| c.enabled),
                        },
                        bastion::loadout::ChannelPiece {
                            id: "voice",
                            enabled: cfg.channels.voice.enabled,
                        },
                    ],
                    cfg.mcp.servers.keys().cloned().collect(),
                    loaded_skill_names,
                ),
                owner_map.clone(),
                jwt_secret.clone(),
                proposal_store.clone(),
                config_store.clone(),
                // A4 S2: bastion.toml model config — the base `GET /models`
                // overlays with the config store's effective overrides.
                bastion::loadout::ModelDefaults {
                    default_model: cfg.agent.default_model.clone(),
                    fallback_models: cfg.agent.fallback_models.clone(),
                },
                // A4 S2: `[auth.*]` for `GET /providers`' subscription rows.
                cfg.auth.clone(),
                pending_secret_values.clone(),
                // A4.5: `[routing]` — the declarative base GET /routing
                // overlays with the store's `routing.rules` override.
                cfg.routing.rules.clone(),
                events_tx.clone(),
                // A5 S5 (S6 adds `POST /companion/event`): same handle
                // `CompanionEventCapability` mutates through — `GET
                // /companion`, `POST /companion/care`,
                // `POST /companion/event`, and the hook-bridge capability
                // all share one in-process writer.
                companion_handle,
                extensions_live_for_webhook,
            ))
            .map(|routes| match presence_routes {
                Some(presence) => routes.merge(presence),
                None => routes,
            });
            // Extension UI: the mechanism (`extension::ui::router`) shipped
            // with its isolation contract already tested, but was never
            // mounted — `provides: Ui` extensions had nowhere to be served
            // from. Mounted here as the third pre-built router
            // `serve_with_mesh` merges, distinct from both `/ui` (dashboard
            // route) and `/app` (embedded SPA).
            //
            // Two gates, because this surface's `POST {mount}/{id}/invoke`
            // reaches the SAME `CapabilityRegistry` the daemon uses:
            //   1. opt-in — `[extension_ui] enabled` (default false) mounts
            //      nothing at all, so no deployment gains a surface by
            //      upgrading;
            //   2. `require_daemon_access` — the same fail-closed bearer check
            //      `/lifecycle/*` uses, so with `BASTION_DAEMON_TOKEN` unset
            //      every request is refused rather than served open.
            //
            // The host starts with zero registered extensions: `register` is
            // the entry point a future `provides: Ui` install path calls, and
            // until something calls it every asset request is a 404 while the
            // invoke bridge answers `NotFound`. That keeps this wiring inert
            // by construction instead of speculatively granting reach.
            let extension_ui_routes = if cfg.extension_ui.enabled {
                let host = bastion::extension::ui::ExtensionUiHost::new(
                    Arc::new(agent.capability_registry.clone()),
                    std::env::var("BASTION_OWNER_ID").unwrap_or_else(|_| {
                        bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string()
                    }),
                );
                let mount_path = cfg.extension_ui.mount_path.clone();
                tracing::info!(event = "extension_ui_mounted", mount_path = %mount_path);
                Some(
                    axum::Router::new()
                        .nest(&mount_path, bastion::extension::ui::router(host))
                        .layer(axum::middleware::from_fn_with_state(
                            lifecycle_auth.clone(),
                            bastion::channel::operational::require_daemon_access,
                        )),
                )
            } else {
                None
            };
            // US External Control Plane and SDK: `/v1/*` routes, built over
            // their own `ControlPlaneState` and merged into the webhook app
            // exactly like `mcp_routes` above.
            let control_plane_routes = Some(bastion::control_plane::routes::router(
                bastion::control_plane::routes::ControlPlaneState {
                    task_store: task_store.clone(),
                    credential_store: control_plane_credential_store.clone(),
                    webhook_subscription_store: control_plane_webhook_subscription_store.clone(),
                    webhook_delivery_store: control_plane_webhook_delivery_store.clone(),
                },
                rate_limiter.clone(),
                // Remote credential issuance is mounted only when the operator
                // asks for it. The route's authority is the daemon token, not a
                // Control Plane credential — see its handler for why minting
                // must not be delegable to an integration token.
                if cfg.control_plane.remote_credential_issuance {
                    tracing::info!(event = "control_plane_remote_credential_issuance_mounted");
                    Some(lifecycle_auth.clone())
                } else {
                    None
                },
            ));
            // Phase 4: background sweep of the durable delivery queue —
            // mirrors how `adaptive::schedule::run_scheduler` is spawned
            // below (search this file for `run_scheduler`). 5s tick: fast
            // enough that a subscriber recovering from an outage sees its
            // backlog drain promptly, cheap enough (one SELECT when the
            // queue is empty, the common case) to run indefinitely.
            let control_plane_delivery_store_for_loop =
                control_plane_webhook_delivery_store.clone();
            tokio::spawn(bastion::control_plane::webhook_delivery::run_delivery_loop(
                control_plane_delivery_store_for_loop,
                std::time::Duration::from_secs(5),
            ));
            // Multi-device: the `/node` WebSocket and the `/devices/*` API,
            // the owner half gated by the daemon token (BMD-08..).
            let device_routes = devices_primary.as_ref().map(|primary| {
                bastion::devices::routes::router(primary.clone(), lifecycle_auth.clone())
            });
            tokio::spawn(async move {
                if let Err(e) = bastion::channel::webhook::serve_with_mesh(
                    h,
                    &addr,
                    owner_map,
                    events_tx,
                    mesh_peer_map,
                    jwt_secret,
                    mesh_transport,
                    mesh_slice_store,
                    otc_store,
                    agent_identity,
                    agent_name,
                    mcp_routes,
                    control_plane_routes,
                    loadout_routes,
                    extension_ui_routes,
                    device_routes,
                    whatsapp_config,
                    composio_oauth.clone(),
                    readiness_for_webhook,
                    lifecycle_for_webhook,
                    runtime_registry_for_webhook,
                    auth_for_webhook,
                    updates_for_webhook,
                )
                .await
                {
                    tracing::error!(event = "webhook_error", error = %e, "webhook channel terminated");
                }
            });
            tracing::info!(event = "webhook_started", addr = %std::env::var("BASTION_WEBHOOK_ADDR").unwrap_or_default());
        } else {
            tracing::warn!(
                event = "webhook_enabled_without_addr",
                "channels.webhook.enabled=true but BASTION_WEBHOOK_ADDR is not set"
            );
        }
    } else {
        #[cfg(feature = "channels-extra")]
        if std::env::var("WHATSAPP_PHONE_NUMBER_ID").is_ok() {
            tracing::warn!(
                event = "whatsapp_requires_webhook_addr",
                "WHATSAPP_PHONE_NUMBER_ID is set but BASTION_WEBHOOK_ADDR is not — WhatsApp mounts on the webhook router and cannot start without it"
            );
        }
    }

    if cfg.channels.telegram.enabled && std::env::var("TELEGRAM_BOT_TOKEN").is_ok() {
        match bastion::channel::telegram::TelegramChannel::from_env() {
            Ok(tg) => {
                let tg = tg.with_owner_map(telegram_owner_map);
                let h = agent_handle.clone();
                tokio::spawn(async move {
                    use bastion::channel::Channel;
                    if let Err(e) = Box::new(tg).run(h).await {
                        tracing::error!(event = "telegram_error", error = %e, "telegram channel terminated");
                    }
                });
                tracing::info!(event = "telegram_started");
            }
            Err(e) => {
                tracing::warn!(event = "telegram_start_failed", error = %e);
            }
        }
    }

    // Spawn Discord channel if DISCORD_BOT_TOKEN is set (CHAN-03).
    // M3-05: compiled only under `channels-extra` (serenity dep).
    #[cfg(feature = "channels-extra")]
    if cfg.channels.discord.as_ref().is_some_and(|c| c.enabled)
        && std::env::var("DISCORD_BOT_TOKEN").is_ok()
    {
        match bastion::channel::discord::DiscordChannel::from_env() {
            Ok(ch) => {
                let ch = ch.with_owner_map(discord_owner_map);
                let h = agent_handle.clone();
                tokio::spawn(async move {
                    use bastion::channel::Channel;
                    if let Err(e) = Box::new(ch).run(h).await {
                        tracing::error!(event = "discord_error", error = %e, "discord channel terminated");
                    }
                });
                tracing::info!(event = "discord_started");
            }
            Err(e) => {
                tracing::warn!(event = "discord_start_failed", error = %e);
            }
        }
    }

    // Spawn Slack channel if SLACK_BOT_TOKEN and SLACK_APP_TOKEN are set (CHAN-03).
    // M3-05: compiled only under `channels-extra` (slack-morphism dep).
    #[cfg(feature = "channels-extra")]
    if cfg.channels.slack.as_ref().is_some_and(|c| c.enabled)
        && std::env::var("SLACK_BOT_TOKEN").is_ok()
        && std::env::var("SLACK_APP_TOKEN").is_ok()
    {
        match bastion::channel::slack::SlackChannel::from_env() {
            Ok(ch) => {
                let ch = ch.with_owner_map(slack_owner_map);
                let h = agent_handle.clone();
                tokio::spawn(async move {
                    use bastion::channel::Channel;
                    if let Err(e) = Box::new(ch).run(h).await {
                        tracing::error!(event = "slack_error", error = %e, "slack channel terminated");
                    }
                });
                tracing::info!(event = "slack_started");
            }
            Err(e) => {
                tracing::warn!(event = "slack_start_failed", error = %e);
            }
        }
    }

    // Spawn Email channel if EMAIL_ADDRESS is set (CHAN-03).
    // M3-05: compiled only under `channels-extra` (lettre/async-imap deps).
    #[cfg(feature = "channels-extra")]
    if cfg.channels.email.as_ref().is_some_and(|c| c.enabled)
        && std::env::var("EMAIL_ADDRESS").is_ok()
    {
        match bastion::channel::email::EmailChannel::from_env() {
            Ok(ch) => {
                let ch = ch.with_owner_map(email_owner_map);
                let h = agent_handle.clone();
                tokio::spawn(async move {
                    use bastion::channel::Channel;
                    if let Err(e) = Box::new(ch).run(h).await {
                        tracing::error!(event = "email_error", error = %e, "email channel terminated");
                    }
                });
                tracing::info!(event = "email_started");
            }
            Err(e) => {
                tracing::warn!(event = "email_start_failed", error = %e);
            }
        }
    }

    // Spawn Voice channel if [channels.voice].enabled (VOICE-01). No secret env var to
    // gate on — voice authenticates via local mic/speaker hardware presence, not a
    // remote credential. `voice_transcribe`/`voice_speak` are already present in the
    // SAME registry AgentLoop::new() populated (auto-classified is_local_override=true
    // by Plan 10-08's [mcp.servers.voice].is_local=true wiring) — no manual
    // registration call is needed here.
    // M3-05: compiled only under `voice` (cpal/hound/rustpotter deps).
    #[cfg(feature = "voice")]
    if cfg.channels.voice.enabled {
        let voice_registry = Arc::new(agent.capability_registry.clone());
        let vc = bastion::channel::voice::VoiceChannel::new(
            voice_registry,
            cfg.channels.voice.voice.clone(),
            cfg.channels.voice.wake_word_enabled,
        );
        let h = agent_handle.clone();
        tokio::spawn(async move {
            use bastion::channel::Channel;
            if let Err(e) = Box::new(vc).run(h).await {
                tracing::error!(event = "voice_error", error = %e, "voice channel terminated");
            }
        });
        tracing::info!(event = "voice_started");
    }
    #[cfg(not(feature = "voice"))]
    if cfg.channels.voice.enabled {
        tracing::warn!(
            event = "voice_not_compiled",
            "channels.voice.enabled=true but this binary was built without the `voice` feature"
        );
    }

    // Spawn /api/infer gateway for Python MCP containers (D-08 / D-09).
    // Port: BASTION_INFER_ADDR env var, default "127.0.0.1:3000" (loopback).
    // Python containers call this endpoint; they never hold raw API keys.
    //
    // SEC (unauthenticated token-minting): this endpoint proxies inference using
    // Bastion's provider credentials, so it MUST NOT be reachable unauthenticated.
    // Defense in depth:
    //   1. Default bind is loopback; widening requires explicit BASTION_INFER_ADDR.
    //   2. BASTION_INFER_TOKEN enforces `Authorization: Bearer <token>` per request.
    //   3. Fail closed: refuse to bind a non-loopback interface without a token.
    // In Docker, the token is injected and the port stays on a private, unpublished
    // network (see plan 03-06).
    {
        // Loop 3-D: resolved BY REFERENCE through the same injected
        // `SecretResolver` as `APP_JWT_SECRET` above — `resolve` already
        // fails closed on an absent/empty value (`EnvSecretResolver`), so
        // `Err` here means exactly what the old `.ok().filter(non_empty)`
        // chain meant: "no usable token configured".
        let infer_token = secret_resolver
            .resolve("BASTION_INFER_TOKEN")
            .ok()
            .map(|v| v.expose_secret().to_string());
        let infer_addr =
            std::env::var("BASTION_INFER_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
        let host = infer_addr
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(&infer_addr);
        let is_loopback =
            host == "127.0.0.1" || host == "::1" || host == "[::1]" || host == "localhost";

        if infer_token.is_none() && !is_loopback {
            tracing::error!(
                event = "infer_gateway_refused",
                addr = %infer_addr,
                "refusing to expose /api/infer on a non-loopback interface without BASTION_INFER_TOKEN (SEC: unauthenticated token-minting)"
            );
        } else {
            if infer_token.is_none() {
                tracing::warn!(
                    event = "infer_gateway_no_auth",
                    addr = %infer_addr,
                    "/api/infer running without BASTION_INFER_TOKEN — loopback-only dev mode"
                );
            }
            let infer_router = bastion::api::infer::router(agent.provider.clone(), infer_token);
            // Native sidecars reach /api/infer over a Unix socket (they have
            // no network); explicit BASTION_INFER_SOCKET wins.
            let infer_socket = std::env::var_os("BASTION_INFER_SOCKET")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    (!cfg.sidecars.enabled.is_empty()).then(bastion::sidecars::infer_socket_path)
                });
            // With the socket in use, TCP only when asked for explicitly: a
            // loopback port is reachable by every local process.
            let serve_tcp =
                infer_socket.is_none() || std::env::var_os("BASTION_INFER_ADDR").is_some();
            if let Some(socket) = infer_socket {
                let router = infer_router.clone();
                tokio::spawn(async move {
                    let _ = std::fs::remove_file(&socket);
                    match tokio::net::UnixListener::bind(&socket) {
                        Ok(listener) => {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = std::fs::set_permissions(
                                    &socket,
                                    std::fs::Permissions::from_mode(0o600),
                                );
                            }
                            tracing::info!(event = "infer_gateway_started", socket = %socket.display());
                            if let Err(e) = axum::serve(listener, router).await {
                                tracing::error!(event = "infer_gateway_error", error = %e);
                            }
                        }
                        Err(e) => tracing::error!(
                            event = "infer_gateway_bind_failed",
                            socket = %socket.display(),
                            error = %e
                        ),
                    }
                });
            }
            if serve_tcp {
                tokio::spawn(async move {
                    match tokio::net::TcpListener::bind(&infer_addr).await {
                        Ok(listener) => {
                            tracing::info!(event = "infer_gateway_started", addr = %infer_addr);
                            if let Err(e) = axum::serve(listener, infer_router).await {
                                tracing::error!(event = "infer_gateway_error", error = %e);
                            }
                        }
                        Err(e) => {
                            tracing::error!(event = "infer_gateway_bind_failed", addr = %infer_addr, error = %e);
                        }
                    }
                });
            }
        }
    }

    // Spawn CronService heartbeat into the pending queue (PROACT-01 / PROACT-02).
    // It feeds goal-drift nudges into pending_tx. On tick the daemon will pick them up
    // between turns via the pending_rx arm.
    {
        let cron = CronService::new(agent.pending_tx.clone(), goals_for_product.clone());
        let owner = bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string();
        // Only spawn heartbeat if there are goals to nudge (fire-and-forget task)
        tokio::spawn(async move {
            cron.run_heartbeat(std::time::Duration::from_secs(86_400), &owner)
                .await;
        });
    }

    // Extension pack cockpit (`/extension install|list|revoke`): in-memory
    // `ExtensionHost` (install/upgrade/rollback/revoke, atomic, zero-orphan —
    // `src/extension/host.rs`), console-only like `/credential`.
    // `SqliteExtensionStore` (`src/extension/persistence.rs`) is what makes
    // this survive a restart: `/extension install`/`revoke` write through it
    // at the same call site the in-memory operation already succeeds at
    // (`extension_command.rs`), and boot reloads every persisted row back
    // into a fresh `ExtensionHost` via `reload_persisted` — reusing the
    // EXACT same `Arc<dyn ExtensionInstance>` construction a live install
    // uses, never a second activation path.
    let mut extension_host = bastion::extension::ExtensionHost::new();
    let extension_store =
        bastion::extension::SqliteExtensionStore::new(cfg.session.db_path.clone());
    if let Err(e) = extension_store.init_schema().await {
        tracing::error!(event = "extension_store_init_failed", error = %e);
    }
    for line in
        bastion::agent::extension_command::reload_persisted(&mut extension_host, &extension_store)
            .await
    {
        tracing::info!(event = "extension_reload", line = %line);
    }
    // Fill in what `GET /loadout`'s snapshot couldn't capture directly (see
    // `extensions_live`'s declaration above the webhook block): now that
    // `reload_persisted` has run, the real post-restart extension list is
    // known — write it once so `loadout_handler` stops reporting an
    // always-empty `extensions` field.
    if let Ok(mut extensions) = extensions_live.write() {
        *extensions = extension_host
            .loadout()
            .extensions
            .into_iter()
            .map(|(id, _version)| id)
            .collect();
    }

    // Bastion Agent — oferecer login e gestão de assinaturas (BAAUTH-03): one
    // `SubscriptionAuthService` instance, shared via `Arc` with the CLI
    // one-shot `bastion auth ...` path (constructed separately there — a
    // fresh process per invocation, not a second live instance) and with
    // both `/auth` dispatch sites below (console stdin + channel inbound)
    // AND `/model <provider_id>/<model_id>[@profile]` (BACOMP-01, wired via
    // `CommandResources::subscription_auth` below) — one instance, four
    // surfaces.
    //
    // The Codex/ChatGPT connector (BACOMP-01..05) is the first (and today
    // only) registered connector: `SqliteCredentialStateStore` persists the
    // lifecycle's state machine (no secret), `codex_connector::SqliteCodexTokenStore`
    // persists the raw refresh token + account id (the ONLY table that does
    // — deliberately separate from the state store, same BAAUTH-01/02
    // discipline `subscription_auth`'s own module doc requires), and
    // `CodexConnector` is the thin adapter over `bastion-providers::codex`'s
    // already-tested device-code/refresh/inference primitives, implementing
    // both `SubscriptionLoginFlow` and `SubscriptionModelProvider`.
    let codex_credential_state_store = Arc::new(
        bastion::provider_credential_state::SqliteCredentialStateStore::new(
            cfg.session.db_path.clone(),
        ),
    );
    if let Err(e) = codex_credential_state_store.init_schema().await {
        tracing::error!(event = "codex_credential_state_store_init_failed", error = %e);
    }
    let codex_token_store = Arc::new(bastion::codex_connector::SqliteCodexTokenStore::new(
        cfg.session.db_path.clone(),
    ));
    if let Err(e) = codex_token_store.init_schema().await {
        tracing::error!(event = "codex_token_store_init_failed", error = %e);
    }
    // One shared config for both the connector and the refresher — building
    // it twice risked the two silently diverging the day either gains a
    // real operator override (client_id/issuer/api_base) instead of the
    // default; a single instance makes that impossible by construction.
    let codex_config = bastion_providers::codex::CodexConfig::default();
    let codex_connector = Arc::new(
        bastion::codex_connector::CodexConnector::new(
            codex_config.clone(),
            codex_token_store.clone() as Arc<dyn bastion_providers::codex::CodexTokenStore>,
        )
        .with_login_mode(cfg.subscriptions.codex.login),
    );
    let codex_refresher = Arc::new(bastion_providers::codex::CodexRefresher::new(
        codex_config,
        codex_token_store as Arc<dyn bastion_providers::codex::CodexTokenStore>,
    ));
    let codex_lifecycle = Arc::new(
        bastion_runtime::provider_auth::ProviderCredentialLifecycle::new(
            codex_credential_state_store,
            codex_refresher as Arc<dyn bastion_runtime::provider_auth::ProviderCredentialRefresher>,
            Arc::new(bastion_runtime::provider_auth::SystemClock),
            Arc::new(bastion_runtime::provider_auth::ExponentialBackoff::new_default()),
        ),
    );
    let mut subscription_connectors = std::collections::HashMap::new();
    subscription_connectors.insert(
        bastion_providers::codex::CODEX_PROVIDER_ID.to_string(),
        bastion::subscription_auth::ConnectorRegistration {
            flow: codex_connector.clone()
                as Arc<dyn bastion::subscription_auth::SubscriptionLoginFlow>,
            lifecycle: codex_lifecycle,
            provider_factory: codex_connector
                as Arc<dyn bastion::subscription_auth::SubscriptionModelProvider>,
        },
    );
    // BMD-32: only the primary of the current epoch refreshes. A loaded
    // primary shares its live fence (closed the moment a node reports a newer
    // epoch); otherwise the role on disk decides (a node never refreshes).
    let refresh_authority = match &devices_primary {
        Some(primary) => {
            bastion::devices::refresh::RefreshAuthority::Primary(primary.fence().clone())
        }
        None if cfg.devices.enabled => bastion::devices::refresh::RefreshAuthority::from_state(
            &bastion::devices::state::DeviceState::open(cfg.devices.state_dir())?,
        )?,
        None => bastion::devices::refresh::RefreshAuthority::Standalone,
    };
    let subscription_auth_service = Arc::new(
        bastion::subscription_auth::SubscriptionAuthService::new(
            cfg.session.db_path.clone(),
            subscription_connectors,
        )
        .with_refresh_authority(refresh_authority),
    );
    if let Err(e) = subscription_auth_service.init_schema().await {
        tracing::error!(event = "subscription_auth_service_init_failed", error = %e);
    }
    command_resources.subscription_auth = Some(subscription_auth_service.clone());

    // US-205: durable personal scheduler. Fires arbitrary authorized intents
    // (one-shot/recurring) through the SAME mode selection an interactive
    // message gets — Pursue enqueues + drives a task, Respond/Act run a turn
    // via the proactive queue. Own SQLite table on the session DB; survives
    // restart.
    let schedule_store = Arc::new(bastion::adaptive::SqliteScheduleStore::new(
        cfg.session.db_path.clone(),
    ));
    if let Err(e) = schedule_store.init_schema().await {
        tracing::error!(event = "schedule_store_init_failed", error = %e);
    }
    {
        use bastion::adaptive;
        let schedule_store = schedule_store.clone();
        let task_store_for_sched = task_store.clone();
        let registry_for_sched = runtime_registry_for_product.clone();
        let memory_for_sched = memory.clone();
        let pending_tx_for_sched = agent.pending_tx.clone();
        let observer_for_sched = lifecycle_observer.clone();
        let pursue_task_model_hint_for_sched = pursue_task_model_hint.clone();
        tokio::spawn(adaptive::run_scheduler(
            schedule_store,
            std::time::Duration::from_secs(30),
            move |spec: adaptive::ScheduleSpec| {
                let store = task_store_for_sched.clone();
                let registry = registry_for_sched.clone();
                let memory = memory_for_sched.clone();
                let tx = pending_tx_for_sched.clone();
                let observer = observer_for_sched.clone();
                let model_hint = pursue_task_model_hint_for_sched.clone();
                async move {
                    let decision = adaptive::select_mode(&spec.intent);
                    if decision.mode == bastion_runtime::task::ExecutionMode::Pursue {
                        match adaptive::enqueue_pursue(
                            &store,
                            &spec.owner,
                            &memory,
                            &spec.intent,
                            decision.reason,
                        )
                        .await
                        {
                            Ok(id) => {
                                let owner = spec.owner.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = adaptive::run_coding_pursue(
                                        &store, &registry, &memory, &owner, &id, &observer,
                                        model_hint,
                                    )
                                    .await
                                    {
                                        tracing::error!(event = "scheduled_pursue_cycle_error", error = %e);
                                    }
                                });
                            }
                            Err(e) => {
                                tracing::error!(event = "scheduled_enqueue_error", error = %e)
                            }
                        }
                    } else {
                        let item = bastion_runtime::agent::loop_::PendingItem::for_owner(
                            spec.owner.as_str(),
                            spec.intent.as_str(),
                        );
                        if let Err(e) = tx.send(item).await {
                            tracing::error!(event = "scheduled_dispatch_error", error = %e);
                        }
                    }
                }
            },
        ));
    }

    // LEARN-02/LEARN-05: spawn the offline Reflector. Budget/interval/model/dedup-cadence
    // come from bastion.toml [reflector] (defaults if absent). Never reachable from a
    // user-facing turn (ADR D-4) — this is a separate tokio::spawn, same idiom as
    // CronService::run_heartbeat and spawn_mesh_sync_job above.
    {
        // Minimal registry scoped to exactly what the Reflector's dedup leg needs
        // (memupalace's memory_embed tool) — avoids refactoring AgentLoop.capability_registry's
        // field type just to share it across a separately-spawned task.
        let mut reflector_registry = bastion_runtime::capability::CapabilityRegistry::new();
        if let Err(e) = reflector_registry.register(Arc::new(
            bastion_mcp::adapters::McpToolAdapter {
                tool_name: "memory_embed".to_string(),
                server_label: "memupalace".to_string(),
                description: "Return the embedding vector for a text (dedup similarity)"
                    .to_string(),
                schema: serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
                mcp: mcp_for_product.clone(),
                // memupalace's memory_embed is NOT local (Plan 10-08) — preserves
                // today's exact behavior unchanged.
                is_local_override: false,
                // memory_embed is a read-only embedding lookup, not destructive —
                // and this minimal reflector registry has no real ApprovalGate
                // wired anyway (bare `CapabilityRegistry::new()` defaults to the
                // fail-closed `NullApprovalGate`), so needs_approval:true here
                // would fail-closed-deny it outright (Plan 11-04).
                needs_approval_override: false,
                trusted_override: false,
            },
        )) {
            tracing::warn!(event = "reflector_registry_register_failed", error = %e);
        }

        // LEARN-05 gap fix: an explicit [reflector].model must actually select the
        // Reflector's provider, not just be threaded through inertly. Unset/empty falls
        // back to the exact same default-agent provider instance (safe pre-fix behavior).
        //
        // A4.5: the routing table's `reflection` class outranks [reflector].model —
        // this startup read IS the class's knob (the spawned Reflector holds its
        // provider privately, so a runtime `routing_config` approval lands on the
        // NEXT restart — documented on GET /routing as supported, not hot).
        let routing_table = bastion::routing::load_table(&config_store, &cfg.routing.rules).await;
        let reflector_model: Option<String> = routing_table
            .model_for(bastion::routing::RouteClass::Reflection)
            .map(str::to_string)
            // Same connectivity probe as the chat_turn boot read: provider
            // constructors may PANIC on a missing env key, and a stale
            // routing rule must never abort the daemon — degrade to
            // [reflector].model / the agent provider instead.
            .filter(|model| {
                let kind = bastion::model_endpoints::provider_kind(model);
                let connected = bastion::model_catalog::env_key_for_provider(kind)
                    .is_none_or(|env_key| std::env::var(env_key).is_ok_and(|v| !v.is_empty()));
                if !connected {
                    tracing::warn!(
                        event = "routing_reflection_disconnected",
                        model = %model,
                        "reflection routing rule names a disconnected provider — ignored",
                    );
                }
                connected
            })
            .or_else(|| cfg.reflector.model.clone());
        // Defensive like the chat_turn boot read: a reflection rule whose
        // provider can't be constructed must not take the daemon down —
        // warn and fall back to the agent's own provider (pre-rule behavior).
        let reflector_provider = match bastion::model_endpoints::resolve_reflector_provider(
            reflector_model.as_deref(),
            &cfg.agent.default_model,
            agent.provider.clone(),
        ) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    event = "routing_reflection_failed",
                    model = ?reflector_model,
                    error = %e,
                    "reflection model unusable — Reflector falls back to the agent provider",
                );
                agent.provider.clone()
            }
        };

        // BUP-01/05: the Reflector's calls are priced, traced and charged to
        // the daily budget like a turn's (background scope, no session), and
        // its per-tick `budget_usd` is checked against the model's price.
        let reflector_meter = Arc::new(
            bastion_runtime::pricing::CostMeter::new(agent.pricing.clone()).with_ledger(
                bastion_runtime::session::SessionManager::new(cfg.session.db_path.clone()),
                cfg.agent.daily_budget_usd,
            ),
        );
        let reflector_provider = bastion_runtime::pricing::MeteredProvider::wrap(
            reflector_provider,
            reflector_meter,
            bastion_runtime::pricing::MeterScope::background(Some(
                bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string(),
            )),
        )
        .await;
        let generator: Arc<dyn bastion_cognition::learn::CandidateGenerator> = Arc::new(
            bastion_cognition::learn::LlmCandidateGenerator::new(
                reflector_provider,
                reflector_model,
                cfg.reflector.allow_cloud,
            )
            .with_pricing(agent.pricing.clone()),
        );

        let reflector = bastion_cognition::learn::Reflector::new(
            agent.memory.clone(),
            generator,
            Arc::new(reflector_registry),
            cfg.reflector.clone(),
            cfg.session.db_path.clone(),
            cfg.logging.log_path.clone(),
        );
        let owner = bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string();
        let interval_hours = cfg.reflector.interval_hours;
        tokio::spawn(async move {
            reflector.run(&owner).await;
        });
        tracing::info!(event = "reflector_scheduled", interval_hours);
    }

    // CONC-1: session mutex per owner — serializes turns from the same owner so a
    // double-tap (two Telegram messages in quick succession) never starts a concurrent
    // turn for that owner. Different owners are NOT blocked by each other.
    // Arc<Mutex<()>> is cheap: lock body is just the run_turn_for call.
    // HashMap grows per unique owner but never shrinks — acceptable for personal use
    // with a small fixed set of owners (T-05-02-03 accepted risk).
    let mut session_locks: HashMap<String, Arc<Mutex<()>>> = HashMap::new();

    // M2 step 3b (D3): the P6 `CommandHandler` implementation, built AFTER the
    // webhook-gated block above (the only place that ever populates
    // `command_resources.otc_store`/`.composio_oauth`) so it closes over the
    // fully-populated resources — the same values the per-call
    // `&command_resources` argument used to carry into `agent.handle_command`.
    let command_handler =
        bastion::agent::command::CockpitCommandHandler::new(command_resources.clone());

    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    // In a detached container (`docker compose up -d`) stdin is closed and returns EOF
    // immediately. The daemon must keep running to serve channels (Telegram), so we track
    // whether stdin is still live and disable that select arm on EOF instead of exiting.
    let mut stdin_open = true;
    let mut sigterm = signal(SignalKind::terminate())?;
    // The console asked something on a previous iteration and is waiting for THIS
    // iteration's line to be the answer, not a new command or chat message.
    // See `agent::console_prompt`'s module doc for the full design;
    // `None` (every iteration before/after a pending prompt) is
    // byte-identical to the console's behavior before this state existed.
    let mut pending_console_prompt: Option<bastion::agent::console_prompt::PendingConsolePrompt> =
        None;

    // Loop 3-D: every configured channel above has finished its spawn
    // attempt (success or logged failure) — `/ready` can now report ready.
    readiness.mark_channels_ready();

    println!("Bastion daemon started. Type a message or /help for commands.");

    loop {
        tokio::select! {
            line = stdin.next_line(), if stdin_open => {
                match line? {
                    None => {
                        tracing::info!(event = "stdin_eof");
                        // Non-interactive / detached: stop polling the (now-dead) stdin arm but
                        // keep serving channels, proactive nudges, and signals. The daemon exits
                        // only on SIGTERM/Ctrl-C — NOT on stdin EOF (D-01 long-running invariant).
                        stdin_open = false;
                        // A pending prompt with stdin now closed simply never resolves — the
                        // daemon keeps running for other channels regardless (same D-01
                        // invariant); nothing to clean up, `pending_console_prompt` just stays
                        // Some forever on this now-dead arm.
                    }
                    // Checked BEFORE the empty-line/`/`-dispatch guards below: a line answering
                    // a pending prompt is consumed here, never treated as a new command or chat
                    // message — including an EMPTY line (a valid "none" reply to a persona-
                    // selection menu) and a line that happens to start with `/`.
                    //
                    // Exception (2026-07-25): a line that's a known READ-ONLY lookup
                    // (`/extension list`, `/task list`, etc. — see
                    // `is_read_only_while_prompt_pending`'s own doc) does NOT match this
                    // guard at all, so it falls through untouched to the normal `/`-dispatch
                    // arm below — the pending prompt is never `.take()`n, stays exactly as
                    // it was, and the operator can still answer it on their next line. Found
                    // via a real UX walkthrough: without this, "just checking something"
                    // (e.g. `/extension list` to see what's already installed before
                    // answering a persona-selection menu) silently threw the menu away.
                    Some(s)
                        if pending_console_prompt.is_some()
                            && !is_read_only_while_prompt_pending(&s) =>
                    {
                        let prompt = pending_console_prompt
                            .take()
                            .expect("checked Some in this arm's guard");
                        let personas_dir = bastion::config::personas_install_dir();
                        let bastion_toml_path = std::env::var("BASTION_CONFIG")
                            .unwrap_or_else(|_| "bastion.toml".to_owned());
                        if s.trim().starts_with('/') {
                            // Decision recorded here (the spec left this open): a new `/`
                            // command while a prompt is pending resolves the prompt with an
                            // implicit "none" (matches the required-only, nothing-optional
                            // outcome) rather than either silently discarding the operator's
                            // command as garbage input to the prompt, or leaving the prompt
                            // dangling forever. The typed command itself is NOT dispatched this
                            // round — the operator re-sends it on the next line.
                            let msg = bastion::agent::console_prompt::resolve(
                                prompt,
                                "none",
                                &mut extension_host,
                                &extension_store,
                                &personas_dir,
                                &bastion_toml_path,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await;
                            println!("{msg}");
                            println!(
                                "(pending prompt auto-resolved with 'none' — resend '{}' now)",
                                s.trim()
                            );
                        } else {
                            let msg = bastion::agent::console_prompt::resolve(
                                prompt,
                                &s,
                                &mut extension_host,
                                &extension_store,
                                &personas_dir,
                                &bastion_toml_path,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await;
                            println!("{msg}");
                        }
                    }
                    Some(s) if s.trim().is_empty() => continue,
                    Some(s) if s.trim().starts_with('/') => {
                        let trimmed = s.trim();
                        let first_token = trimmed.split_whitespace().next().unwrap_or("");
                        // Fase 2.4: `/backend` needs `&mut agent`
                        // (registry.resolve, backend_profile mutation) —
                        // AgentLoop::handle_command's CommandHandler port
                        // doesn't get that, so it's special-cased here,
                        // before the generic router, exactly like the
                        // inbound_rx arm below.
                        if first_token == "/backend" {
                            let backend_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::backend_command::handle(
                                agent,
                                backend_arg,
                                &config_store,
                                &cfg.auth,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // US-202: task cockpit — needs the store, not the
                        // CommandHandler port, so special-cased like /backend.
                        if first_token == "/task" {
                            let task_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::task_command::handle(
                                &task_store,
                                task_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // Observability frontend: credential cockpit — console
                        // only (the plaintext token prints exactly once, to the
                        // operator's terminal; command_catalog Scope::ConsoleOnly
                        // keeps remote channels out).
                        if first_token == "/credential" {
                            let cred_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::credential_command::handle(
                                &control_plane_credential_store,
                                cred_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // Extension pack cockpit — console only (installing a
                        // pack is a trusted-host operation, same tier as
                        // /credential; no remote channel reaches it).
                        if first_token == "/extension" {
                            let ext_arg = trimmed.split_once(' ').map(|x| x.1);
                            let personas_dir = bastion::config::personas_install_dir();
                            let bastion_toml_path = std::env::var("BASTION_CONFIG")
                                .unwrap_or_else(|_| "bastion.toml".to_owned());
                            match bastion::agent::extension_command::handle(
                                &mut extension_host,
                                &extension_store,
                                &personas_dir,
                                &bastion_toml_path,
                                ext_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(bastion::agent::extension_command::HandleOutcome::Done(
                                    msg,
                                )) => println!("{msg}"),
                                Ok(
                                    bastion::agent::extension_command::HandleOutcome::AwaitingPersonaSelection {
                                        report,
                                        pack_dir,
                                        required,
                                        optional,
                                    },
                                ) => {
                                    println!("{report}");
                                    pending_console_prompt = Some(
                                        bastion::agent::console_prompt::PendingConsolePrompt::ExtensionInstallPersonaSelection {
                                            pack_dir,
                                            required,
                                            optional,
                                        },
                                    );
                                }
                                Ok(
                                    bastion::agent::extension_command::HandleOutcome::AwaitingRevokeConfirmation {
                                        report,
                                        id,
                                    },
                                ) => {
                                    println!("{report}");
                                    pending_console_prompt = Some(
                                        bastion::agent::console_prompt::PendingConsolePrompt::ExtensionRevokeConfirmation {
                                            id,
                                        },
                                    );
                                }
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // 2-stage Cabinet composition
                        // (signal gate -> conditional debate ->
                        // Risk Manager -> Portfolio Manager) — console only,
                        // same trusted-host tier as /extension above.
                        if first_token == "/committee" {
                            let committee_arg = trimmed.split_once(' ').map(|x| x.1);
                            // M5: `/committee outcome <id> <helpful|harmful|neutral>` grades a
                            // past run instead of starting a new one — same command prefix,
                            // routed to a different handler before the pipeline's own
                            // (question-required) parsing sees it.
                            let outcome_arg = committee_arg
                                .and_then(|a| a.strip_prefix("outcome"))
                                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
                            if let Some(outcome_arg) = outcome_arg {
                                match bastion::agent::committee::handle_outcome(
                                    &cfg.session.db_path,
                                    agent.memory.clone(),
                                    bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                    Some(outcome_arg.trim()),
                                )
                                .await
                                {
                                    Ok(report) => println!("{report}"),
                                    Err(e) => println!("Erro no comando: {e}"),
                                }
                                continue;
                            }
                            match bastion::agent::committee::handle(
                                &registry_for_product,
                                provider.clone(),
                                &mut agent.capability_registry,
                                committee_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                &cfg.session.db_path,
                                agent.memory.clone(),
                            )
                            .await
                            {
                                Ok(report) => println!("{report}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // Observability A3: staged-proposal cockpit — console
                        // only; the web can only ever stage, never apply.
                        if first_token == "/proposal" {
                            let prop_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::proposal_command::handle(
                                &proposal_store,
                                prop_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                &proposal_apply_resources,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // US-205: schedule cockpit — needs the schedule store.
                        if first_token == "/schedule" {
                            let sched_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::schedule_command::handle(
                                &schedule_store,
                                sched_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // BAAUTH-03: subscription login cockpit — needs the
                        // subscription-auth service.
                        if first_token == "/auth" {
                            let auth_arg = trimmed.split_once(' ').map(|x| x.1);
                            match bastion::agent::auth_command::handle(
                                &subscription_auth_service,
                                auth_arg,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                            )
                            .await
                            {
                                Ok(msg) => println!("{msg}"),
                                Err(e) => println!("Erro no comando: {e}"),
                            }
                            continue;
                        }
                        // M8 (BAUX-01..05): "/model status" needs
                        // `agent.backend_profile`/`agent.provider` — same
                        // reason `/backend` above is special-cased instead
                        // of routed through the generic `handle_command`.
                        // Every other "/model ..." form falls through
                        // unchanged to the match below.
                        if first_token == "/model"
                            && trimmed.split_once(' ').map(|x| x.1.trim()) == Some("status")
                        {
                            let (model_id, provider_id) = {
                                let guard = provider.read().await;
                                (guard.model_name().to_string(), guard.name())
                            };
                            let now = SystemClock.now_nanos();
                            let msg = bastion::agent::model_status_command::handle(
                                &agent.backend_profile,
                                &model_id,
                                provider_id,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                Some(&subscription_auth_service),
                                now,
                            )
                            .await;
                            println!("{msg}");
                            continue;
                        }
                        match agent
                            .handle_command(
                                trimmed,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                &command_handler,
                            )
                            .await?
                        {
                            CommandResult::Stop => break,
                            CommandResult::Handled(msg) => {
                                // Fase 2.10: /model doesn't see `agent.backend_profile`
                                // (handle_command's CommandHandler port doesn't get `&mut
                                // AgentLoop`) — prepend the truthful backend label/warning here,
                                // where `agent` is actually in scope.
                                let msg = if first_token == "/model" {
                                    let bare = trimmed == first_token;
                                    format!(
                                        "{}{msg}",
                                        bastion::agent::backend_command::model_reply_prefix(
                                            &agent.backend_profile,
                                            bare,
                                        )
                                    )
                                } else {
                                    msg
                                };
                                println!("{msg}")
                            }
                            CommandResult::Unknown(cmd) => {
                                // Fase 3.3: "did you mean" hint — same helper the TUI and the
                                // webhook inbound arm below use, so a typo gets the same
                                // suggestion no matter which surface it was typed from.
                                let hint = bastion::command_catalog::did_you_mean_suffix(&cmd);
                                println!("Unknown command: {cmd}.{hint} Type /help.");
                            }
                        }
                    }
                    Some(s) => {
                        // US-201: pick the smallest capable mode (deterministic,
                        // no extra LLM call). Respond/Act run the turn as before;
                        // Pursue also enqueues a durable task the executor drains.
                        let decision = bastion::adaptive::select_mode(&s);
                        // US-208: per-mode telemetry — attributes where a turn's
                        // cost/latency goes. Respond/Act pay nothing durable
                        // (no task, no aux LLM call); only Pursue persists.
                        tracing::info!(
                            target: "bastion::mode",
                            event = "mode_selected",
                            mode = ?decision.mode,
                            source = ?decision.source,
                            reason = decision.reason,
                        );
                        if decision.mode == bastion_runtime::task::ExecutionMode::Pursue {
                            match bastion::adaptive::enqueue_pursue(
                                &task_store,
                                bastion_runtime::agent::loop_::DEFAULT_OWNER,
                                &memory,
                                &s,
                                decision.reason,
                            )
                            .await
                            {
                                Ok(id) => {
                                    println!(
                                        "↳ pursuing as task {id} (why: {}). Say \"só responda\" for a one-off.",
                                        decision.reason
                                    );
                                    // US-203/206: drain the task in the
                                    // background so the conversation stays
                                    // responsive. A decomposable objective fans
                                    // out into independent child tasks
                                    // (delegation); otherwise a single coding
                                    // cycle delegates to a runtime.
                                    let store = task_store.clone();
                                    let registry = runtime_registry_for_product.clone();
                                    let objective = s.clone();
                                    let memory = memory.clone();
                                    let observer = lifecycle_observer.clone();
                                    let owner =
                                        bastion_runtime::agent::loop_::DEFAULT_OWNER.to_string();
                                    let model_hint = pursue_task_model_hint.clone();
                                    tokio::spawn(async move {
                                        match bastion::adaptive::decompose(&objective) {
                                            Some(children) => {
                                                match store.load_case(&owner, &id).await {
                                                    Ok(Some(parent)) => {
                                                        if let Err(e) = bastion::adaptive::run_delegated(
                                                            store, registry, memory, parent,
                                                            children, observer, model_hint,
                                                        )
                                                        .await
                                                        {
                                                            tracing::error!(event = "pursue_delegate_error", task = %id, error = %e);
                                                        }
                                                    }
                                                    _ => tracing::error!(event = "pursue_delegate_load_error", task = %id),
                                                }
                                            }
                                            None => {
                                                if let Err(e) = bastion::adaptive::run_coding_pursue(
                                                    &store, &registry, &memory, &owner, &id,
                                                    &observer, model_hint,
                                                ).await {
                                                    tracing::error!(event = "pursue_cycle_error", task = %id, error = %e);
                                                }
                                            }
                                        }
                                    });
                                }
                                Err(e) => {
                                    tracing::error!(event = "pursue_enqueue_error", error = %e)
                                }
                            }
                        }
                        match agent.run_turn(&s).await {
                            Ok(response) => {
                                println!("{}", response);
                            }
                            Err(e) => {
                                eprintln!("Error: {}", e);
                                tracing::error!(event = "turn_error", error = %e);
                            }
                        }
                    }
                }
            }
            // PROACT-05: proactive messages delivered ONLY between turns.
            // The queued item
            // carries its own owner — route the turn to THAT owner instead
            // of always assuming DEFAULT_OWNER (a delegated task's or a
            // goal-drift nudge's owner may be any owner, not just the local
            // one). `None` (no producer left in this codebase sends that, but
            // the type keeps the fallback honest) still degrades to the exact
            // pre-6d behavior.
            Some(item) = pending_rx.recv() => {
                let owner = item
                    .owner
                    .as_deref()
                    .unwrap_or(bastion_runtime::agent::loop_::DEFAULT_OWNER);
                tracing::info!(event = "proactive_turn", msg_len = item.text.len(), owner = %owner);
                match agent.run_turn_for(&item.text, owner).await {
                    Ok(r) => println!("{r}"),
                    Err(e) => tracing::error!(event = "proactive_turn_error", owner = %owner, error = %e),
                }
            }
            // CR-07: channel inbound arm — serializes Telegram/webhook turns through the SAME
            // agent as stdin/proactive. The trusted owner was resolved by the channel layer.
            // Typed Result propagated back through the oneshot (WR-10).
            //
            // WEB-CMD-01: slash commands reuse the same router the stdin console uses
            // (agent.handle_command), but ALLOWLISTED, not blocklisted — commands are
            // console-only by default. `provider` and `forced_persona` are single fields
            // shared by the whole daemon (not per-owner), so /as lets one remote
            // owner affect every other owner's turns; /connect-app mints a JWT whose `sub`
            // is the caller-chosen device name verbatim — remotely reachable, that's an
            // authentication bypass (mint a code naming ANY owner, then impersonate them).
            // Fase 3.1: `/logs` IS now remote-allowed (command_catalog::Scope::Remote) —
            // deliberately, not an oversight: `read_recent_log_errors`'s extraction
            // contract (see its rustdoc in agent/command.rs) is timestamp/level/message
            // ONLY, never conversation content, so exposing daemon-wide (not owner-scoped)
            // WARN/ERROR entries over a channel is an accepted, reviewed trade-off, not the
            // same class of risk as the identity/impersonation issues above.
            // `/connect` is instructional only. `/models` and `/model` deliberately let an
            // authenticated cockpit choose the daemon-wide provider: that is the purpose of
            // the local TUI's picker, and the selection is persisted beside its local session
            // database. Keep every other stateful command console-only unless its authority
            // and scope are reviewed explicitly.
            Some(req) = inbound_rx.recv() => {
                // CONC-1: acquire per-owner lock before processing turn.
                // Two turns from the same owner cannot run concurrently (double-tap protection).
                // Different owners are independent — their locks do not contend.
                let lock = session_locks
                    .entry(req.owner.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone();
                let _guard = lock.lock().await;
                let trimmed = req.text.trim();
                let command_token = trimmed.split_whitespace().next().filter(|s| s.starts_with('/'));
                // A token can look like a command but not be one (e.g. a Claude-Code-style
                // `/usage` typed out of habit, or a plain typo) — only known daemon commands
                // (Fase 3.1: `command_catalog::is_known`) get the "console-only" verdict;
                // anything else falls through to handle_command's own Unknown-command
                // message, exactly matching what the console would say.
                let is_known_command = command_token
                    .is_some_and(bastion::command_catalog::is_known);
                let res = if let Some(refusal) =
                    bastion::command_catalog::untrusted_refusal(&req.text, req.untrusted)
                {
                    // A public channel/email can carry an attacker-controlled
                    // literal `/update apply`, `/contest 1` or `/backend use x`.
                    // It may ask for normal chat, but no command path below is
                    // reachable: every one of them acts with the owner's authority.
                    Ok(refusal.to_string())
                } else if let Some(cmd) = command_token.filter(|c| {
                    is_known_command && !bastion::command_catalog::is_remote_allowed(c)
                }) {
                    Ok(format!("{cmd} is console-only — not allowed remotely."))
                } else if matches!(command_token, Some("/backend")) {
                    // Fase 2.4: needs `&mut agent` — see the stdin arm's identical
                    // special-case above for why this can't go through `handle_command`.
                    let backend_arg = trimmed.split_once(' ').map(|x| x.1);
                    match bastion::agent::backend_command::handle(
                        agent,
                        backend_arg,
                        &config_store,
                        &cfg.auth,
                        &req.owner,
                    )
                    .await
                    {
                        Ok(msg) => Ok(msg),
                        // Fase 2.8: usage/domain errors from a command become a normal
                        // chat reply (HTTP 200), not an opaque error status — mirrors
                        // handle_command's own Err handling right below. Policy denials
                        // from an actual TURN (the `else` branch further down) are
                        // untouched and keep propagating typed errors/status codes.
                        Err(e) => Ok(format!("Erro no comando: {e}")),
                    }
                } else if matches!(command_token, Some("/task")) {
                    // US-202: owner-scoped task cockpit over channels — the
                    // channel-resolved req.owner only ever sees its own tasks.
                    let task_arg = trimmed.split_once(' ').map(|x| x.1);
                    match bastion::agent::task_command::handle(&task_store, task_arg, &req.owner)
                        .await
                    {
                        Ok(msg) => Ok(msg),
                        Err(e) => Ok(format!("Erro no comando: {e}")),
                    }
                } else if matches!(command_token, Some("/schedule")) {
                    let sched_arg = trimmed.split_once(' ').map(|x| x.1);
                    match bastion::agent::schedule_command::handle(
                        &schedule_store,
                        sched_arg,
                        &req.owner,
                    )
                    .await
                    {
                        Ok(msg) => Ok(msg),
                        Err(e) => Ok(format!("Erro no comando: {e}")),
                    }
                } else if matches!(command_token, Some("/model"))
                    && trimmed.split_once(' ').map(|x| x.1.trim()) == Some("status")
                {
                    // M8 (BAUX-01..05): same reason "/backend" above is
                    // special-cased instead of routed through
                    // `handle_command` — needs `agent.backend_profile`/
                    // `agent.provider`. Every other "/model ..." form falls
                    // through to the generic dispatch below, unchanged.
                    let (model_id, provider_id) = {
                        let guard = provider.read().await;
                        (guard.model_name().to_string(), guard.name())
                    };
                    let now = SystemClock.now_nanos();
                    let msg = bastion::agent::model_status_command::handle(
                        &agent.backend_profile,
                        &model_id,
                        provider_id,
                        &req.owner,
                        Some(&subscription_auth_service),
                        now,
                    )
                    .await;
                    Ok(msg)
                } else if command_token.is_some() {
                    match agent
                        .handle_command(trimmed, &req.owner, &command_handler)
                        .await
                    {
                        Ok(CommandResult::Handled(msg)) => {
                            // Fase 2.10: same truthful-backend prepend as the stdin arm above.
                            Ok(if matches!(command_token, Some("/model")) {
                                let bare = command_token == Some(trimmed);
                                format!(
                                    "{}{msg}",
                                    bastion::agent::backend_command::model_reply_prefix(
                                        &agent.backend_profile,
                                        bare,
                                    )
                                )
                            } else {
                                msg
                            })
                        }
                        Ok(CommandResult::Unknown(cmd)) => {
                            let hint = bastion::command_catalog::did_you_mean_suffix(&cmd);
                            Ok(format!("Unknown command: {cmd}.{hint} Type /help."))
                        }
                        Ok(CommandResult::Stop) => {
                            Ok("/stop is console-only — not allowed remotely.".to_string())
                        }
                        // Fase 2.8: handle_command's own errors are always usage/domain
                        // messages (e.g. "/as requires a persona name"), never a typed
                        // policy denial (those only ever come from the turn path in the
                        // `else` branch below) — surface them as a normal chat reply
                        // instead of an opaque HTTP error status. CR-05 is unaffected:
                        // this is strictly narrower than "denials of policy continue with
                        // status codes", which only ever applied to `run_turn_for_with_trust`.
                        Err(e) => Ok(format!("Erro no comando: {e}")),
                    }
                } else {
                    // US-201: close the inbound gap — channel turns now go through
                    // the same deterministic mode selection the console and
                    // scheduler use (no extra LLM call). Trust is the extra
                    // invariant here: an UNTRUSTED inbound (email, public
                    // Discord/Slack) must never spin up a durable Pursue task or
                    // delegate to a runtime — that is exactly the "authority is not
                    // context" boundary. Untrusted content is classified for
                    // telemetry only, then runs the normal quarantine-aware turn;
                    // only a TRUSTED inbound may enqueue a Pursue and drain it.
                    let decision = bastion::adaptive::select_mode(&req.text);
                    tracing::info!(
                        target: "bastion::mode",
                        event = "mode_selected",
                        surface = "inbound",
                        owner = %req.owner,
                        untrusted = req.untrusted,
                        mode = ?decision.mode,
                        source = ?decision.source,
                        reason = decision.reason,
                    );
                    let pursuing = if decision.mode
                        == bastion_runtime::task::ExecutionMode::Pursue
                        && !req.untrusted
                    {
                        match bastion::adaptive::enqueue_pursue(
                            &task_store,
                            &req.owner,
                            &memory,
                            &req.text,
                            decision.reason,
                        )
                        .await
                        {
                            Ok(id) => {
                                // US-203/206: same background driver as the stdin
                                // arm — a decomposable objective fans out into
                                // child tasks (delegation), otherwise a single
                                // coding cycle delegates to a runtime. The channel
                                // reply stays responsive.
                                let store = task_store.clone();
                                let registry = runtime_registry_for_product.clone();
                                let objective = req.text.clone();
                                let memory = memory.clone();
                                let owner = req.owner.clone();
                                let task_id = id.clone();
                                let observer = lifecycle_observer.clone();
                                let model_hint = pursue_task_model_hint.clone();
                                tokio::spawn(async move {
                                    match bastion::adaptive::decompose(&objective) {
                                        Some(children) => {
                                            match store.load_case(&owner, &task_id).await {
                                                Ok(Some(parent)) => {
                                                    if let Err(e) =
                                                        bastion::adaptive::run_delegated(
                                                            store, registry, memory, parent,
                                                            children, observer, model_hint,
                                                        )
                                                        .await
                                                    {
                                                        tracing::error!(event = "pursue_delegate_error", task = %task_id, error = %e);
                                                    }
                                                }
                                                _ => tracing::error!(event = "pursue_delegate_load_error", task = %task_id),
                                            }
                                        }
                                        None => {
                                            if let Err(e) = bastion::adaptive::run_coding_pursue(
                                                &store, &registry, &memory, &owner, &task_id,
                                                &observer, model_hint,
                                            ).await {
                                                tracing::error!(event = "pursue_cycle_error", task = %task_id, error = %e);
                                            }
                                        }
                                    }
                                });
                                Some(id)
                            }
                            Err(e) => {
                                tracing::error!(event = "pursue_enqueue_error", owner = %req.owner, error = %e);
                                None
                            }
                        }
                    } else {
                        None
                    };
                    // SEC-05: threads the channel-resolved trust classification
                    // (email always untrusted; public-channel Discord/Slack
                    // untrusted; DMs and every other pre-existing channel
                    // trusted) into the quarantine-aware turn entry point.
                    let turn = agent
                        .run_turn_for_with_trust(&req.text, &req.owner, req.untrusted)
                        .await;
                    match (pursuing, turn) {
                        // Mirror the console's honest one-line notice so a channel
                        // user knows the objective became a durable task.
                        (Some(id), Ok(answer)) => Ok(format!(
                            "↳ pursuing as task {id} (why: {}). Reply \"só responda\" for a one-off.\n{answer}",
                            decision.reason
                        )),
                        (_, other) => other,
                    }
                };
                if let Err(ref e) = res {
                    tracing::warn!(
                        event = "channel_turn_error",
                        owner = %req.owner,
                        error = %e,
                        "channel turn failed"
                    );
                }
                let _ = req.reply.send(res);
            }
            _ = sigterm.recv() => {
                tracing::info!(event = "sigterm_received");
                println!("Shutting down (SIGTERM).");
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!(event = "ctrl_c_received");
                println!("\nShutting down (Ctrl-C).");
                break;
            }
            // The SAME
            // graceful-shutdown path as SIGTERM/Ctrl-C, triggered instead by
            // an authenticated `POST /lifecycle/stop`.
            _ = lifecycle.shutdown.notified() => {
                tracing::info!(event = "http_lifecycle_stop_received");
                println!("Shutting down (HTTP /lifecycle/stop).");
                break;
            }
            // `POST /lifecycle/reload` reloads the persona registry from
            // disk into `command_resources` (the copy `/as`/`/cabinet`
            // slash-command validation reads). Deliberately honest about
            // scope: this does NOT hot-swap the turn-dispatch
            // `PersonaResponder`'s own registry — that would need a
            // Responder-level hot-reload port, out of scope for this loop
            // (`PersonaResponder` holds its `PersonaRegistry` by value, not
            // behind a swappable handle; changing that shape is a kernel
            // contract change this cycle does not make).
            _ = lifecycle.reload.notified() => {
                let personas_dir = bastion::config::personas_dir();
                match bastion_personas::persona::PersonaRegistry::load_dir(&personas_dir).await {
                    Ok(fresh) => {
                        command_resources.registry = fresh;
                        tracing::info!(
                            event = "http_lifecycle_reload_applied",
                            scope = "command_resources.registry",
                            "persona registry reloaded from disk for /as and /cabinet validation \
                             — the turn-dispatch responder's own registry is NOT hot-swapped by this call",
                        );
                    }
                    Err(e) => {
                        tracing::error!(event = "http_lifecycle_reload_failed", error = %e);
                    }
                }
            }
        }
    }
    Ok(())
}

/// The Control Plane scopes a configured MCP token gets when
/// `control_plane_scopes` is left unset in bastion.toml — preserves every
/// existing deployment's behavior byte-for-byte from before this field
/// existed: a non-read-only token could reach all 5 Control Plane tools, a
/// read_only token could reach none (it can't invoke ANY tool at all, see
/// `call_tool`'s own `read_only` check).
fn default_control_plane_scopes(read_only: bool) -> bastion::control_plane::scope::ScopeSet {
    if read_only {
        bastion::control_plane::scope::ScopeSet::default()
    } else {
        bastion::control_plane::scope::ScopeSet::new([
            bastion::control_plane::scope::Scope::TasksRead,
            bastion::control_plane::scope::Scope::TasksCreate,
            bastion::control_plane::scope::Scope::TasksControl,
            bastion::control_plane::scope::Scope::WebhooksManage,
        ])
    }
}

/// Build token permissions map from config (shared between daemon and mcp-stdio paths).
#[cfg(feature = "mcp-server")]
fn build_token_perms(
    cfg: &bastion::config::BastionConfig,
) -> HashMap<String, bastion::mcp::server::TokenPermissions> {
    cfg.mcp_server
        .tokens
        .iter()
        .map(|(token, t)| {
            let control_plane_scopes = match &t.control_plane_scopes {
                Some(scopes) => {
                    bastion::control_plane::scope::ScopeSet::new(scopes.iter().copied())
                }
                None => default_control_plane_scopes(t.read_only),
            };
            (
                token.clone(),
                bastion::mcp::server::TokenPermissions {
                    read_only: t.read_only,
                    owner_id: t.owner_id.clone(),
                    privacy_tier: if t.cloud_ok {
                        bastion_memory::PrivacyTier::CloudOk
                    } else {
                        bastion_memory::PrivacyTier::LocalOnly
                    },
                    control_plane_scopes,
                    control_plane_project: t.control_plane_project.clone(),
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn read_only_while_pending_accepts_exactly_the_listed_forms() {
        for line in [
            "/help",
            "/logs",
            "/connect",
            "/connect gemini",
            "/model",
            "/backend",
            "/update",
            "/update status",
            "/task list",
            "/task inspect abc123",
            "/schedule list",
            "/credential list",
            "/extension list",
            "/proposal list",
            "/proposal show abc123",
        ] {
            assert!(
                is_read_only_while_prompt_pending(line),
                "{line} should be treated as read-only"
            );
        }
    }

    #[test]
    fn read_only_while_pending_rejects_mutating_forms() {
        for line in [
            "/model gemini-2.5-flash",
            "/backend use claude",
            "/update apply",
            "/task cancel abc123",
            "/task pause abc123",
            "/schedule cancel abc123",
            "/credential issue foo",
            "/credential revoke abc123",
            "/extension install /some/path",
            "/extension revoke acme/pack",
            "/proposal approve abc123",
            "/as some-persona",
            "/cabinet fundamentalist",
            "/stop",
            "/committee something",
            "chat message, not a command",
        ] {
            assert!(
                !is_read_only_while_prompt_pending(line),
                "{line} must NOT be treated as read-only"
            );
        }
    }

    #[test]
    fn default_control_plane_scopes_matches_pre_existing_read_only_semantics() {
        // Backward compatibility pin: an operator's already-deployed
        // bastion.toml has no `control_plane_scopes` key at all, and must
        // keep behaving exactly as it did before this field existed.
        use bastion::control_plane::scope::Scope;

        let read_write = default_control_plane_scopes(false);
        for scope in [
            Scope::TasksRead,
            Scope::TasksCreate,
            Scope::TasksControl,
            Scope::WebhooksManage,
        ] {
            assert!(
                read_write.has(scope),
                "non-read-only token must keep full access to {scope:?}"
            );
        }

        let read_only = default_control_plane_scopes(true);
        assert!(
            !read_only.has(Scope::TasksRead),
            "read_only tokens can't invoke any tool at all (see call_tool's own check) — empty is correct"
        );
    }

    #[test]
    fn bare_bastion_selects_default_tui_flow() {
        let cli = Cli::try_parse_from(["bastion"]).unwrap();
        assert!(cli.command.is_none());
        assert!(matches!(default_chat_command(), Command::Chat { .. }));
    }

    #[test]
    fn explicit_subcommands_remain_available() {
        let cli = Cli::try_parse_from(["bastion", "daemon"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Daemon)));

        let cli = Cli::try_parse_from(["bastion", "update", "--apply", "--yes"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Update {
                apply: true,
                yes: true
            })
        ));

        let cli = Cli::try_parse_from([
            "bastion",
            "chat",
            "--url",
            "https://example.test",
            "--no-auto-start",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Chat {
                no_auto_start: true,
                ..
            })
        ));

        let cli = Cli::try_parse_from([
            "bastion",
            "companion",
            "event",
            "activity",
            "--source",
            "codex",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Companion {
                action: CompanionAction::Event { kind: EventKind::Activity, ref source }
            }) if source == "codex"
        ));
    }

    #[test]
    fn hook_and_presence_subcommands_parse() {
        let cli = Cli::try_parse_from(["bastion", "hook", "claude-code"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Hook { ref host }) if host == "claude-code"));
        let cli =
            Cli::try_parse_from(["bastion", "presence", "pair", "192.168.0.42", "4827"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Presence {
                action: PresenceAction::Pair { ref addr, ref code, name: None }
            }) if addr == "192.168.0.42" && code == "4827"
        ));
        let cli = Cli::try_parse_from(["bastion", "presence", "persona"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Presence {
                action: PresenceAction::Persona { name: None }
            })
        ));
    }

    #[test]
    fn connect_provider_is_validated_by_clap() {
        let cli = Cli::try_parse_from(["bastion", "connect", "claude"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Connect {
                provider: SubscriptionProvider::Claude,
                ..
            })
        ));
        // clap rejects an unknown provider outright — no more hand-rolled
        // `ensure!` needed in `connect_subscription` for this case.
        assert!(Cli::try_parse_from(["bastion", "connect", "bogus"]).is_err());
    }

    #[test]
    fn care_action_accepts_rest_as_a_sleep_alias() {
        let cli = Cli::try_parse_from(["bastion", "companion", "care", "rest"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Companion {
                action: CompanionAction::Care {
                    action: CareAction::Sleep
                }
            })
        ));
    }

    #[test]
    fn completions_subcommand_parses() {
        let cli = Cli::try_parse_from(["bastion", "completions", "zsh"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Completions { .. })));
    }
}
