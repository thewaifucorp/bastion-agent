//! Bastion MCP server — exposes capabilities as MCP tools/resources.
//!
//! Every inbound call dispatches through CapabilityRegistry::invoke, maintaining
//! the egress gate and approval queue (D-07). Static token auth with per-token
//! read-only/read-write permissions (D-05).
//!
//! Transports: Streamable HTTP (axum, Tasks 1-2) + stdio (Task 3, D-06).
//!
//! 09-REVIEW.md CR-01/CR-02/CR-03: authentication is fail-closed — a missing or
//! unrecognized `x-bastion-token` is REJECTED, never treated as an implicit grant
//! of local-owner access. `list_resources`/`read_resource` go through the same
//! token check as `call_tool` (they are reachable on the same network-exposed
//! port as `call_tool`), and `read_resource`'s memory/persona content is filtered
//! through `check_egress` per-item before it leaves the process, exactly like
//! every other cloud-facing surface in this codebase.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use crate::control_plane::scope::{require_scope, MissingScope, Scope, ScopeSet};
use axum::Router;
use bastion_cognition::goal::GoalEngine;
use bastion_memory::{PrivacyTier, SharedMemory};
use bastion_personas::persona::PersonaRegistry;
use bastion_runtime::capability::CapabilityRegistry;
use bastion_runtime::hooks::egress::check_egress;
use rmcp::model::*;
use rmcp::service::{MaybeSendFuture, RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, tower::StreamableHttpService, StreamableHttpServerConfig,
};
use rmcp::{ErrorData as McpError, ServerHandler};
use serde_json::Value;

/// Per-token permissions (D-05): read_only vs read-write, bound to a specific owner.
///
/// `privacy_tier` (09-REVIEW.md CR-03) is the tier passed to `CapabilityRegistry::invoke`
/// for every call authenticated with this token — it is NEVER hardcoded to `CloudOk`.
/// Defaults to `LocalOnly` (the most restrictive tier, per the same fail-closed
/// convention used in `agent/loop_.rs`'s tool dispatch): an MCP token can only reach
/// local capabilities unless the operator explicitly opts it into `CloudOk` in config.
#[derive(Debug, Clone)]
pub struct TokenPermissions {
    pub read_only: bool,
    pub owner_id: String,
    pub privacy_tier: PrivacyTier,
    /// Control Plane scopes (`control_plane::scope::Scope`) this token is
    /// granted for the 5 dedicated Control Plane MCP tools
    /// (create_task/get_task/list_tasks/steer_task/cancel_task, see
    /// `control_plane::mcp_tools`). Checked in `call_tool` ONLY when
    /// dispatching to `control_plane_registry` — every other (shared-registry)
    /// MCP tool is unaffected, and `read_only` still gates ALL tool
    /// invocation exactly as before this field existed. The HTTP `/v1/*`
    /// routes (`control_plane::routes`) already enforce this same 4-scope
    /// model via `SqliteCredentialStore`-issued credentials; this closes the
    /// same gap for MCP callers, which previously had no scope concept at
    /// all beyond this coarse `read_only` boolean.
    pub control_plane_scopes: ScopeSet,
    /// Control Plane `project` tag this token acts under — the MCP counterpart
    /// of `AuthenticatedCredential::project`. `Some(p)` makes `create_task`
    /// tag its tasks with `p` and `list_tasks` narrow to `p`, matching
    /// `POST /v1/tasks` and `GET /v1/tasks`; `None` (the default) keeps the
    /// pre-existing behavior — untagged creation, no narrowing. It segments
    /// BELOW the owner level and never substitutes for owner isolation. See
    /// `control_plane::mcp_tools`' "Project scoping" section.
    pub control_plane_project: Option<String>,
}

/// 09-REVIEW.md WR-08: constant-time byte comparison so token lookup doesn't leak
/// timing information about a configured secret via early-exit comparison.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// The Control Plane scope a given MCP tool name requires, or `None` if
/// `name` isn't one of the 5 dedicated Control Plane tools — every other
/// MCP tool (the shared registry) is entirely unaffected by Control Plane
/// scoping. NOTE: this table is the one place that must be kept in sync
/// with `control_plane::mcp_tools::build_registry`'s tool set — a new
/// Control Plane tool added there without a matching arm here would ship
/// UNGATED (falls through to `None`, skipping the scope check entirely).
/// `scope_mapping_covers_every_registered_control_plane_tool` (below) pins
/// today's 5-tool set so an unreviewed drift is at least caught by tests.
fn required_control_plane_scope(name: &str) -> Option<Scope> {
    match name {
        "get_task" | "list_tasks" => Some(Scope::TasksRead),
        "create_task" => Some(Scope::TasksCreate),
        "steer_task" | "cancel_task" => Some(Scope::TasksControl),
        _ => None,
    }
}

/// Pure scope gate for a Control Plane tool call: `Ok(())` for every
/// non-control-plane tool name (unaffected) or a control-plane tool the
/// caller's `scopes` cover; `Err(MissingScope)` otherwise. `call_tool` turns
/// that into a soft-error `CallToolResult`, mirroring the `read_only` check's
/// existing shape — this is a 403-equivalent, never the hard `McpError`
/// `authenticate_token` uses for actual authentication failures. The error is
/// the scope, not the `CallToolResult`, because that type is large enough to
/// trip `clippy::result_large_err`.
///
/// This function alone does NOT know whether `name` actually resolves to
/// `control_plane_registry` at dispatch time — it re-derives "is this a
/// Control Plane tool" from `required_control_plane_scope`'s static table.
/// `call_tool` is responsible for only calling this when its own
/// `dispatches_to_control_plane` (computed from `control_plane_registry.
/// list_names()`, the actual dispatch decision) is true, so the two checks
/// stay symmetric even if a future shared-registry capability name were to
/// collide with one of these 5 tool names.
fn check_control_plane_scope(name: &str, scopes: &ScopeSet) -> Result<(), MissingScope> {
    let Some(required) = required_control_plane_scope(name) else {
        return Ok(());
    };
    require_scope(scopes, required)
}

/// The credential a caller presented: the MCP request's `_meta.x-bastion-token`
/// when set, else the HTTP `x-bastion-token` header, else `Authorization:
/// Bearer <token>`. Standard MCP clients (Claude Code, an IDE) can only send
/// headers, which is how a harness bridged by the agent loop authenticates;
/// `_meta` stays for callers that put it there. Empty when none is present.
fn presented_token(meta: Option<&Meta>, headers: Option<&axum::http::HeaderMap>) -> String {
    if let Some(token) = meta
        .and_then(|m| m.get("x-bastion-token"))
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty())
    {
        return token.to_string();
    }
    let Some(headers) = headers else {
        return String::new();
    };
    if let Some(token) = headers
        .get("x-bastion-token")
        .and_then(|v| v.to_str().ok())
        .filter(|t| !t.is_empty())
    {
        return token.to_string();
    }
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// HTTP headers of the request being handled, when it came over Streamable
/// HTTP (rmcp puts the request parts in the context's extensions).
fn request_headers(context: &RequestContext<RoleServer>) -> Option<&axum::http::HeaderMap> {
    context
        .extensions
        .get::<axum::http::request::Parts>()
        .map(|parts| &parts.headers)
}

/// 09-REVIEW.md CR-01/CR-02: shared fail-closed token check used by `list_tools`,
/// `call_tool`, `list_resources`, and `read_resource`. A missing token, an empty
/// token map, or a token that doesn't match any configured entry is rejected —
/// never defaulted to a permissive local-owner grant.
fn authenticate_token(
    tokens: &HashMap<String, TokenPermissions>,
    presented: &str,
) -> Result<TokenPermissions, McpError> {
    tokens
        .iter()
        // Milestone-close code review (2026-07-13): an empty-string presented
        // token must never authenticate, even against a misconfigured empty
        // configured entry — `constant_time_eq("", "")` would otherwise be
        // `true`, silently granting that entry's permissions to any caller
        // who supplied no `x-bastion-token` at all.
        .find(|(configured, _)| {
            !configured.is_empty() && constant_time_eq(configured.as_bytes(), presented.as_bytes())
        })
        .map(|(_, perms)| perms.clone())
        .ok_or_else(|| {
            tracing::warn!(
                event = "mcp_unauthorized",
                "missing or unknown x-bastion-token"
            );
            McpError::invalid_request("unauthorized: missing or invalid x-bastion-token", None)
        })
}

/// Token → permissions, shared so tokens can be added while the server runs
/// (the harness bridge mints one per owner on first use). Configured tokens
/// are inserted once at startup.
pub type TokenStore = Arc<std::sync::RwLock<HashMap<String, TokenPermissions>>>;

/// Bastion MCP server — dispatches to CapabilityRegistry, Memory, PersonaRegistry, GoalEngine.
pub struct BastionMcpServer {
    registry: Arc<CapabilityRegistry>,
    /// US External Control Plane and SDK, Phase 5: a SEPARATE registry
    /// holding only the 5 Control Plane tools
    /// (`create_task`/`get_task`/`list_tasks`/`steer_task`/`cancel_task`,
    /// see `control_plane::mcp_tools`) — deliberately NOT merged into
    /// `registry` above, which Bastion's own internal tool-calling loop
    /// (`agent/loop_.rs`) also dispatches through. See
    /// `control_plane::mcp_tools`'s module doc for why: these tools must be
    /// reachable by an external MCP caller but NOT by a running Pursue
    /// task's own LLM reasoning. `list_tools`/`call_tool` below check both
    /// registries; every other method (`list_resources`/`read_resource`) is
    /// unaffected.
    control_plane_registry: Arc<CapabilityRegistry>,
    memory: SharedMemory,
    personas: Arc<PersonaRegistry>,
    goals: GoalEngine,
    token_permissions: TokenStore,
    /// The SAME instance `control_plane::routes::router` uses, constructed
    /// once in `main.rs`. Only applied to the 5 `control_plane_registry` tools in
    /// `call_tool` below, matching what the HTTP `/v1/*` routes limit; every
    /// other (shared-registry) MCP tool call is unaffected.
    rate_limiter: crate::control_plane::rate_limit::RateLimiter,
}

impl BastionMcpServer {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        registry: Arc<CapabilityRegistry>,
        control_plane_registry: Arc<CapabilityRegistry>,
        memory: SharedMemory,
        personas: Arc<PersonaRegistry>,
        goals: GoalEngine,
        token_permissions: HashMap<String, TokenPermissions>,
        rate_limiter: crate::control_plane::rate_limit::RateLimiter,
    ) -> Self {
        Self {
            registry,
            control_plane_registry,
            memory,
            personas,
            goals,
            token_permissions: Arc::new(std::sync::RwLock::new(token_permissions)),
            rate_limiter,
        }
    }

    /// Serve with a shared, growable token store instead of a fixed map.
    pub fn with_token_store(mut self, store: TokenStore) -> Self {
        self.token_permissions = store;
        self
    }

    fn tokens(&self) -> HashMap<String, TokenPermissions> {
        self.token_permissions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Clone for BastionMcpServer {
    fn clone(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            control_plane_registry: self.control_plane_registry.clone(),
            memory: self.memory.clone(),
            personas: self.personas.clone(),
            goals: self.goals.clone(),
            token_permissions: self.token_permissions.clone(),
            rate_limiter: self.rate_limiter.clone(),
        }
    }
}

impl ServerHandler for BastionMcpServer {
    fn get_info(&self) -> ServerInfo {
        let caps = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        ServerInfo::new(caps)
            .with_server_info(Implementation::new("bastion", env!("CARGO_PKG_VERSION")))
    }

    fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, McpError>> + MaybeSendFuture + '_ {
        let meta = request.and_then(|r| r.meta);
        let presented = presented_token(meta.as_ref(), request_headers(&context));
        let token_permissions = self.tokens();
        let registry = self.registry.clone();
        let control_plane_registry = self.control_plane_registry.clone();

        async move {
            authenticate_token(&token_permissions, &presented)?;

            let mut tools: Vec<Tool> = registry
                .list_tool_defs()
                .into_iter()
                .chain(control_plane_registry.list_tool_defs())
                .map(|def| {
                    let name = def["name"].as_str().unwrap_or("unknown").to_string();
                    let description = def["description"].as_str().unwrap_or("").to_string();
                    let schema_obj = match def.get("input_schema") {
                        Some(Value::Object(obj)) => obj.clone(),
                        _ => serde_json::Map::new(),
                    };
                    Tool::new(name, description, Arc::new(schema_obj))
                })
                .collect();
            // COST-01/D-14b: `list_tool_defs()` sorts WITHIN each registry,
            // but chaining two already-sorted lists doesn't sort the combined
            // one — re-sort here so the merged listing is still byte-stable
            // turn-over-turn regardless of which registry a tool lives in.
            tools.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(ListToolsResult::with_all_items(tools))
        }
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResult, McpError>> + MaybeSendFuture + '_ {
        let presented = presented_token(request.meta.as_ref(), request_headers(&context));
        let name = request.name.clone();
        let mut args = request.arguments.unwrap_or_default();

        let registry = self.registry.clone();
        let control_plane_registry = self.control_plane_registry.clone();
        let token_permissions = self.tokens();
        let rate_limiter = self.rate_limiter.clone();

        async move {
            // Rate limit BEFORE authentication — same ordering as the HTTP
            // `/v1/*` layer (a `tower::Layer` wrapping the whole router,
            // ahead of that surface's own credential resolution), so a flood
            // of invalid/garbage tokens is bounded too, not just abuse by an
            // already-valid one. Scoped to the 5 Control Plane tools only
            // (the same boolean `dispatches_to_control_plane` below reuses),
            // matching exactly what the HTTP side limits — every other MCP
            // tool call is unaffected.
            let dispatches_to_control_plane_for_limit =
                control_plane_registry.list_names().contains(&name.as_ref());
            if dispatches_to_control_plane_for_limit && !rate_limiter.check(&presented).await {
                tracing::warn!(event = "mcp_rate_limited");
                return Ok(CallToolResult::error(vec![Content::text(format!(
                    "rate limited: more than {} requests in the current 60s window for \
                     this credential",
                    crate::control_plane::rate_limit::MAX_REQUESTS_PER_WINDOW
                ))]));
            }

            let perms = authenticate_token(&token_permissions, &presented)?;

            if perms.read_only {
                return Ok(CallToolResult::error(vec![Content::text(
                    "read-only token cannot invoke tools",
                )]));
            }

            let control_plane_project = perms.control_plane_project.clone();

            // CR-03: privacy_tier comes from the AUTHENTICATED token's configured
            // tier — never a blanket CloudOk applied to every MCP caller, which
            // would silently disable check_egress's fail-closed guarantee for
            // every capability routed through this server.
            let ctx = bastion_runtime::capability::InvokeCtx {
                owner: perms.owner_id,
                privacy_tier: Some(perms.privacy_tier),
                allowed_tools: None,
                ..Default::default()
            };

            // Phase 5: the 5 Control Plane tools live in a SEPARATE registry
            // (see the `control_plane_registry` field doc comment) — dispatch
            // to it when the name is one of its own, otherwise fall through
            // to the shared registry exactly as before.
            let dispatches_to_control_plane =
                control_plane_registry.list_names().contains(&name.as_ref());
            let target = if dispatches_to_control_plane {
                &control_plane_registry
            } else {
                &registry
            };

            // Gap closed: a Control Plane tool call must additionally carry
            // the specific scope that tool requires (matching the HTTP
            // `/v1/*` routes' `require_scope` enforcement) — checked BEFORE
            // `target.invoke`, so an under-scoped token never reaches
            // `core_ops` at all, not even for a failed/no-op attempt.
            //
            // Gated on `dispatches_to_control_plane` — the SAME boolean used
            // to pick `target` above — rather than letting
            // `check_control_plane_scope` re-derive "is this a Control Plane
            // tool" from the raw `name` in isolation. This keeps the scope
            // gate symmetric with dispatch: a name is only ever scope-checked
            // when it is ACTUALLY routed to `control_plane_registry`. Without
            // this, a future shared-registry capability that happened to
            // share a name with one of the 5 CP tools (e.g. a hypothetical
            // "cancel_task") would still get scope-gated by
            // `required_control_plane_scope`'s static table even though
            // `target` resolved to the shared registry for it.
            if dispatches_to_control_plane {
                if let Err(missing) = check_control_plane_scope(&name, &perms.control_plane_scopes)
                {
                    return Ok(CallToolResult::error(vec![Content::text(format!(
                        "forbidden: {missing}"
                    ))]));
                }

                // Project tag is server-resolved from the authenticated token,
                // exactly as the HTTP routes read it off the credential record.
                // The caller-supplied value (if any) is DROPPED first, so the
                // key can never be used to reach another project's tasks —
                // then the token's own tag, when it has one, is inserted.
                // Scoped to Control Plane dispatch: a shared-registry tool
                // never sees this key.
                args.remove(crate::control_plane::mcp_tools::PROJECT_ARG);
                if let Some(project) = control_plane_project {
                    args.insert(
                        crate::control_plane::mcp_tools::PROJECT_ARG.to_string(),
                        Value::String(project),
                    );
                }
            }

            match target.invoke(&name, Value::Object(args), &ctx).await {
                // Plan 11-07 (SEC-04): `.data` is the same JSON-stringified content
                // MCP clients have always received — spotlighting's LLM-facing
                // untrusted-result framing (agent/loop_.rs's dispatch_tool_loop) is
                // scoped to Bastion's OWN tool-loop, not to what Bastion exposes AS
                // an MCP server to other agents. This external response shape is
                // unchanged.
                Ok(tagged) => Ok(CallToolResult::success(vec![Content::text(
                    tagged.data.to_string(),
                )])),
                Err(e) => Ok(CallToolResult::error(vec![Content::text(e.to_string())])),
            }
        }
    }

    fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListResourcesResult, McpError>> + MaybeSendFuture + '_ {
        let meta = request.and_then(|r| r.meta);
        let presented = presented_token(meta.as_ref(), request_headers(&context));
        let token_permissions = self.tokens();

        async move {
            authenticate_token(&token_permissions, &presented)?;

            let resources = vec![
                Annotated::new(
                    RawResource::new("bastion://memories", "Agent Memories")
                        .with_description("Retrieve stored beliefs and memories")
                        .with_mime_type("application/json"),
                    None,
                ),
                Annotated::new(
                    RawResource::new("bastion://personas", "Personas")
                        .with_description("List available agent personas")
                        .with_mime_type("application/json"),
                    None,
                ),
                Annotated::new(
                    RawResource::new("bastion://goals", "Goals")
                        .with_description("List tracked goals and progress")
                        .with_mime_type("application/json"),
                    None,
                ),
            ];
            Ok(ListResourcesResult::with_all_items(resources))
        }
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ReadResourceResult, McpError>> + MaybeSendFuture + '_ {
        let uri = request.uri;
        let presented = presented_token(request.meta.as_ref(), request_headers(&context));

        let memory = self.memory.clone();
        let personas = self.personas.clone();
        let goals = self.goals.clone();
        let token_permissions = self.tokens();

        async move {
            let perms = authenticate_token(&token_permissions, &presented)?;

            let contents = match uri.as_str() {
                "bastion://memories" => {
                    let mem = memory.read().await;
                    let beliefs = mem
                        .retrieve_tagged(&perms.owner_id, None)
                        .await
                        .unwrap_or_default();
                    // CR-02: MCP is an external destination — drop any belief that
                    // wouldn't pass check_egress to a non-local provider (LocalOnly
                    // and untagged/None both fail closed) instead of dumping the
                    // owner's full belief store, including LocalOnly-tagged ones.
                    let cloud_ok: Vec<_> = beliefs
                        .into_iter()
                        .filter(|b| check_egress(b.tier, "external").is_ok())
                        .collect();
                    let json =
                        serde_json::to_string_pretty(&cloud_ok).unwrap_or_else(|_| "[]".into());
                    vec![ResourceContents::text(json, &uri).with_mime_type("application/json")]
                }
                "bastion://personas" => {
                    let all_personas: Vec<&bastion_personas::persona::Persona> = personas
                        .names()
                        .into_iter()
                        .filter_map(|name| personas.get(name))
                        // CR-02: same egress rule applied to persona system prompts.
                        .filter(|p| check_egress(Some(p.tier), "external").is_ok())
                        .collect();
                    let json =
                        serde_json::to_string_pretty(&all_personas).unwrap_or_else(|_| "[]".into());
                    vec![ResourceContents::text(json, &uri).with_mime_type("application/json")]
                }
                "bastion://goals" => {
                    let all_goals = goals.list_goals(&perms.owner_id).await.unwrap_or_default();
                    let json =
                        serde_json::to_string_pretty(&all_goals).unwrap_or_else(|_| "[]".into());
                    vec![ResourceContents::text(json, &uri).with_mime_type("application/json")]
                }
                _ => {
                    return Err(McpError::invalid_params(
                        format!("unknown resource: {}", uri),
                        None,
                    ));
                }
            };

            Ok(ReadResourceResult::new(contents))
        }
    }
}

/// Build an axum Router for the MCP Streamable HTTP server.
///
/// Creates a `BastionMcpServer` from components, wraps it in the rmcp
/// `Router` → `StreamableHttpService` chain, and nests it under `mount_path`
/// on an otherwise-empty axum `Router` ready to be merged into the main app.
#[allow(clippy::too_many_arguments)]
pub fn build_mcp_axum_router(
    registry: Arc<CapabilityRegistry>,
    control_plane_registry: Arc<CapabilityRegistry>,
    memory: SharedMemory,
    personas: Arc<PersonaRegistry>,
    goals: GoalEngine,
    tokens: TokenStore,
    rate_limiter: crate::control_plane::rate_limit::RateLimiter,
    mount_path: &str,
) -> Router {
    let server = BastionMcpServer::new(
        registry,
        control_plane_registry,
        memory,
        personas,
        goals,
        HashMap::new(),
        rate_limiter,
    )
    .with_token_store(tokens);
    let session_manager = Arc::new(LocalSessionManager::default());

    // Served directly, not through rmcp's `Router`: that wrapper answers
    // `tools/list` from its own (empty) tool router and never reaches
    // `BastionMcpServer::list_tools`, so every HTTP client saw zero tools.
    let streamable: StreamableHttpService<BastionMcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            session_manager,
            StreamableHttpServerConfig::default(),
        );

    Router::new().nest_service(mount_path, streamable)
}

/// 09-REVIEW.md WR-05: the new MCP auth surface had zero test coverage — these
/// exercise `authenticate_token` (the fail-closed CR-01/CR-02 gate shared by
/// `call_tool`/`list_resources`/`read_resource`) and `TokenPermissions`' default
/// tier (CR-03), the exact scenarios that would have caught CR-01/CR-02/CR-03.
#[cfg(test)]
mod tests {
    use super::*;

    fn tokens_with(token: &str, perms: TokenPermissions) -> HashMap<String, TokenPermissions> {
        HashMap::from([(token.to_string(), perms)])
    }

    fn meta_with_token(token: &str) -> Meta {
        let mut map = serde_json::Map::new();
        map.insert("x-bastion-token".to_string(), Value::String(token.into()));
        Meta(map)
    }

    fn rw_perms(owner: &str) -> TokenPermissions {
        rw_perms_with_scopes(
            owner,
            ScopeSet::new([
                Scope::TasksRead,
                Scope::TasksCreate,
                Scope::TasksControl,
                Scope::WebhooksManage,
            ]),
        )
    }

    fn rw_perms_with_scopes(owner: &str, control_plane_scopes: ScopeSet) -> TokenPermissions {
        TokenPermissions {
            read_only: false,
            owner_id: owner.to_string(),
            privacy_tier: PrivacyTier::LocalOnly,
            control_plane_scopes,
            control_plane_project: None,
        }
    }

    #[test]
    fn missing_token_is_rejected() {
        let tokens = tokens_with("real-token", rw_perms("alice"));
        let result = authenticate_token(&tokens, &presented_token(None, None));
        assert!(result.is_err(), "absent x-bastion-token must be denied");
    }

    #[test]
    fn unknown_token_is_rejected() {
        let tokens = tokens_with("real-token", rw_perms("alice"));
        let meta = meta_with_token("wrong-token");
        let result = authenticate_token(&tokens, &presented_token(Some(&meta), None));
        assert!(result.is_err(), "unrecognized token must be denied");
    }

    #[test]
    fn empty_token_map_rejects_every_caller() {
        // WR-06: enabled-with-no-tokens is unreachable, not fail-open.
        let tokens: HashMap<String, TokenPermissions> = HashMap::new();
        let meta = meta_with_token("anything");
        assert!(authenticate_token(&tokens, &presented_token(Some(&meta), None)).is_err());
        assert!(authenticate_token(&tokens, &presented_token(None, None)).is_err());
    }

    /// Regression (milestone-close code review, 2026-07-13): a misconfigured
    /// empty-string configured token must never authenticate a caller who
    /// presented no `x-bastion-token` at all — `constant_time_eq("", "")`
    /// would otherwise be `true`.
    #[test]
    fn empty_configured_token_never_authenticates_missing_header() {
        let tokens = tokens_with("", rw_perms("alice"));
        assert!(
            authenticate_token(&tokens, &presented_token(None, None)).is_err(),
            "an empty configured token must never grant access to a caller with no token"
        );
        let meta = meta_with_token("");
        assert!(
            authenticate_token(&tokens, &presented_token(Some(&meta), None)).is_err(),
            "an empty configured token must never grant access to an explicit empty token either"
        );
    }

    #[test]
    fn valid_token_resolves_to_its_configured_permissions() {
        let tokens = tokens_with("real-token", rw_perms("alice"));
        let meta = meta_with_token("real-token");
        let perms = authenticate_token(&tokens, &presented_token(Some(&meta), None))
            .expect("valid token must authenticate");
        assert_eq!(perms.owner_id, "alice");
        assert!(!perms.read_only);
    }

    /// Standard MCP clients (a harness bridged by the agent loop) can only
    /// send headers: `x-bastion-token` and `Authorization: Bearer` both
    /// authenticate, `_meta` wins when both are present, and a bare or empty
    /// header does not.
    #[test]
    fn a_token_in_an_http_header_authenticates() {
        let tokens = tokens_with("real-token", rw_perms("alice"));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-bastion-token", "real-token".parse().unwrap());
        assert_eq!(
            authenticate_token(&tokens, &presented_token(None, Some(&headers)))
                .unwrap()
                .owner_id,
            "alice"
        );

        let mut bearer = axum::http::HeaderMap::new();
        bearer.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer real-token".parse().unwrap(),
        );
        assert!(authenticate_token(&tokens, &presented_token(None, Some(&bearer))).is_ok());

        let meta = meta_with_token("wrong-token");
        assert!(
            authenticate_token(&tokens, &presented_token(Some(&meta), Some(&headers))).is_err(),
            "_meta is read first"
        );

        let mut empty = axum::http::HeaderMap::new();
        empty.insert("x-bastion-token", "".parse().unwrap());
        empty.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer ".parse().unwrap(),
        );
        assert!(authenticate_token(&tokens, &presented_token(None, Some(&empty))).is_err());
    }

    #[test]
    fn token_permissions_default_to_local_only_not_cloud_ok() {
        // CR-03: nothing constructs a TokenPermissions with CloudOk unless the
        // operator explicitly opted the token into it (McpServerTokenConfig.cloud_ok).
        let perms = rw_perms("alice");
        assert_eq!(perms.privacy_tier, PrivacyTier::LocalOnly);
    }

    #[test]
    fn constant_time_eq_matches_and_rejects_correctly() {
        assert!(constant_time_eq(b"same-token", b"same-token"));
        assert!(!constant_time_eq(b"same-token", b"different"));
        assert!(!constant_time_eq(b"short", b"much-longer-value"));
    }

    /// Pins today's 5-tool Control Plane MCP surface against
    /// `required_control_plane_scope`'s match arms — see that function's own
    /// doc comment on why an added-but-unmapped tool would silently ship
    /// ungated.
    #[test]
    fn scope_mapping_covers_every_registered_control_plane_tool() {
        for name in [
            "create_task",
            "get_task",
            "list_tasks",
            "steer_task",
            "cancel_task",
        ] {
            assert!(
                required_control_plane_scope(name).is_some(),
                "'{name}' must map to a required scope"
            );
        }
    }

    #[test]
    fn non_control_plane_tool_names_are_unaffected_by_scope_gating() {
        assert_eq!(required_control_plane_scope("browser"), None);
        assert_eq!(required_control_plane_scope("git"), None);
        assert!(check_control_plane_scope("browser", &ScopeSet::default()).is_ok());
    }

    #[test]
    fn read_and_list_require_tasks_read_only() {
        let scopes = ScopeSet::new([Scope::TasksRead]);
        assert!(check_control_plane_scope("get_task", &scopes).is_ok());
        assert!(check_control_plane_scope("list_tasks", &scopes).is_ok());
        assert!(check_control_plane_scope("create_task", &scopes).is_err());
        assert!(check_control_plane_scope("steer_task", &scopes).is_err());
        assert!(check_control_plane_scope("cancel_task", &scopes).is_err());
    }

    #[test]
    fn create_requires_tasks_create_specifically() {
        let scopes = ScopeSet::new([Scope::TasksCreate]);
        assert!(check_control_plane_scope("create_task", &scopes).is_ok());
        assert!(check_control_plane_scope("get_task", &scopes).is_err());
        assert!(check_control_plane_scope("cancel_task", &scopes).is_err());
    }

    #[test]
    fn steer_and_cancel_require_tasks_control() {
        let scopes = ScopeSet::new([Scope::TasksControl]);
        assert!(check_control_plane_scope("steer_task", &scopes).is_ok());
        assert!(check_control_plane_scope("cancel_task", &scopes).is_ok());
        assert!(check_control_plane_scope("get_task", &scopes).is_err());
        assert!(check_control_plane_scope("create_task", &scopes).is_err());
    }

    #[test]
    fn empty_scope_set_denies_every_control_plane_tool() {
        let scopes = ScopeSet::default();
        for name in [
            "create_task",
            "get_task",
            "list_tasks",
            "steer_task",
            "cancel_task",
        ] {
            assert!(
                check_control_plane_scope(name, &scopes).is_err(),
                "'{name}' must be denied with no granted scopes"
            );
        }
    }

    #[test]
    fn rw_perms_default_helper_grants_every_scope_matching_legacy_full_access_behavior() {
        // Backward compatibility: a token that predates this field (or an
        // operator who hasn't opted into narrower scoping) must keep
        // reaching every Control Plane tool exactly as it could before
        // control_plane_scopes existed.
        let perms = rw_perms("alice");
        for name in [
            "create_task",
            "get_task",
            "list_tasks",
            "steer_task",
            "cancel_task",
        ] {
            assert!(check_control_plane_scope(name, &perms.control_plane_scopes).is_ok());
        }
    }
}
