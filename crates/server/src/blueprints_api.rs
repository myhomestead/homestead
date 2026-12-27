//! HTTP endpoints for declarative `homestead.yaml` Blueprints (`/v1/blueprints*`).
//!
//! All Blueprint routes are strictly superuser-only and unconditionally blocked for
//! `actor.is_agent == true`.
//!
//! - `GET /v1/blueprints` — list installed blueprints
//! - `GET /v1/blueprints/{id}` — get one blueprint
//! - `DELETE /v1/blueprints/{id}?prune=false&force_delete_data=false` — remove a blueprint
//! - `POST /v1/blueprints/{id}:detach` — detach a managed resource so it remains unmanaged
//! - `POST /v1/blueprints:plan` — dry-run plan & conflict check for a manifest
//! - `POST /v1/blueprints:apply` — idempotently reconcile a manifest against SQLite
//! - `GET /v1/blueprints:export?blueprint_id=...&include_seed=false&format=yaml|json` — export current DB

use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use homestead_core::{
    parse_manifest, serialize_manifest_yaml, Error, ManifestV1, PlanOptions, Principal, SiteMount,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, parse_json, ApiError, ApiResult, AppState, Hub, StaticSiteConfig};

fn require_blueprint_admin(hub: &Hub, who: &Principal) -> Result<(), ApiError> {
    let actor = hub.store.actor_context(who)?;
    if actor.is_agent {
        return Err(ApiError(Error::PermissionDenied(
            "agents cannot directly apply or delete blueprints; use a blueprint_apply proposal instead".into(),
        )));
    }
    if !who.is_superuser() {
        return Err(ApiError(Error::PermissionDenied(
            "only superusers can manage blueprints".into(),
        )));
    }
    Ok(())
}

/// Read-only blueprint inspection (`GET /v1/blueprints`, `:plan`, `:export` without seed)
/// is allowed for superusers and for callers holding an explicit `schema:read`, `schema:propose`,
/// or `schema:write` scope (never implied by `*:write`).
fn require_blueprint_read(who: &Principal) -> Result<(), ApiError> {
    if who.is_superuser()
        || who.has_exact_scope("schema:read")
        || who.has_exact_scope("schema:propose")
        || who.has_exact_scope("schema:write")
    {
        return Ok(());
    }
    Err(ApiError(Error::PermissionDenied(
        "inspecting or planning blueprints requires superuser or explicit schema:read/propose/write scope".into(),
    )))
}

#[derive(Debug, Deserialize)]
struct PlanOrApplyRequest {
    manifest: Value,
    #[serde(default)]
    options: PlanOptions,
}

fn decode_manifest_field(raw: Value) -> Result<ManifestV1, ApiError> {
    match raw {
        Value::String(s) => parse_manifest(&s).map_err(ApiError),
        other @ Value::Object(_) => {
            let text = serde_json::to_string(&other)
                .map_err(|e| ApiError(Error::invalid(format!("invalid manifest object: {e}"))))?;
            parse_manifest(&text).map_err(ApiError)
        }
        _ => Err(ApiError(Error::invalid(
            "`manifest` must be a YAML/JSON string or JSON object",
        ))),
    }
}

/// `GET /v1/blueprints`
pub async fn list_blueprints(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_blueprint_read(&who)?;
    let blueprints = hub.store.list_blueprints()?;
    ok_json(json!({ "results": blueprints }))
}

/// `GET /v1/blueprints/{id}`
pub async fn get_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_blueprint_read(&who)?;
    let blueprint = hub.store.get_blueprint(&id)?;
    ok_json(serde_json::to_value(blueprint).unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteBlueprintQuery {
    #[serde(default)]
    pub prune: bool,
    #[serde(default)]
    pub force_delete_data: bool,
}

/// `DELETE /v1/blueprints/{id}`
pub async fn delete_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    Query(q): Query<DeleteBlueprintQuery>,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
    let existing = hub.store.get_blueprint(&id)?;
    let result = hub
        .store
        .delete_blueprint(&existing.id, q.prune, q.force_delete_data)?;
    hub.remove_blueprint_site(&existing.id);
    if existing.site_mount == "root" {
        if let Some(cur) = hub.public_site() {
            if cur.blueprint_id.as_deref() == Some(existing.id.as_str()) {
                hub.set_public_site(None);
            }
        }
    }
    hub.notify_tools_changed();
    ok_json(serde_json::to_value(result).unwrap_or_default())
}

#[derive(Debug, Deserialize)]
struct DetachBody {
    resource: String,
}

/// `POST /v1/blueprints/{id}:detach`
pub async fn blueprint_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(raw): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
    let Some((id, method)) = raw.split_once(':') else {
        return Err(ApiError(Error::NotFound(format!(
            "unsupported POST /v1/blueprints/{raw}"
        ))));
    };
    match method {
        "detach" => {
            let val = parse_json(&body)?;
            let input: DetachBody = serde_json::from_value(val)
                .map_err(|e| ApiError(Error::invalid(format!("invalid detach body: {e}"))))?;
            let updated = hub.store.detach_blueprint_resource(id, &input.resource)?;
            ok_json(serde_json::to_value(updated).unwrap_or_default())
        }
        other => Err(ApiError(Error::NotFound(format!(
            "unknown blueprint method :{other}"
        )))),
    }
}

/// `POST /v1/blueprints:plan`
pub async fn plan_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_blueprint_read(&who)?;
    let val = parse_json(&body)?;
    let req: PlanOrApplyRequest = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid blueprint plan request: {e}"))))?;
    let manifest = decode_manifest_field(req.manifest)?;
    let plan = hub.store.plan_blueprint(&manifest, &req.options)?;
    ok_json(serde_json::to_value(plan).unwrap_or_default())
}

/// `POST /v1/blueprints:apply`
pub async fn apply_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let req: PlanOrApplyRequest = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid blueprint apply request: {e}"))))?;
    let manifest = decode_manifest_field(req.manifest)?;
    let actor = hub.store.actor_context(&who)?.path;
    let applied = hub.store.apply_blueprint(&manifest, &req.options, &actor)?;

    // Mount static site live if `resolved_site_dir` was provided and exists on disk.
    if let Some(dir) = &applied.blueprint.site_dir {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            let site_cfg = StaticSiteConfig::new(path)
                .with_spa_fallback(applied.blueprint.site_spa_fallback)
                .with_blueprint_id(applied.blueprint.id.clone());
            match SiteMount::parse(&applied.blueprint.site_mount).unwrap_or(SiteMount::App) {
                SiteMount::Root => hub.set_public_site(Some(site_cfg)),
                SiteMount::App => hub.set_blueprint_site(applied.blueprint.id.clone(), site_cfg),
            }
        }
    }
    hub.notify_tools_changed();
    ok_json(serde_json::to_value(applied).unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    pub blueprint_id: Option<String>,
    #[serde(default)]
    pub include_seed: bool,
    #[serde(default)]
    pub format: Option<String>,
}

/// `GET /v1/blueprints:export`
pub async fn export_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    if q.include_seed {
        require_blueprint_admin(&hub, &who)?;
    } else {
        require_blueprint_read(&who)?;
    }
    let manifest = hub
        .store
        .export_manifest(q.blueprint_id.as_deref(), q.include_seed)?;
    if q.format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("json"))
    {
        return Ok((
            StatusCode::OK,
            axum::Json(serde_json::to_value(manifest).unwrap_or_default()),
        )
            .into_response());
    }
    let yaml = serialize_manifest_yaml(&manifest)?;
    let mut res = (StatusCode::OK, yaml).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/yaml; charset=utf-8"),
    );
    Ok(res)
}

#[derive(Debug, Deserialize)]
struct UpsertMcpPromptRequest {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    arguments: Vec<homestead_core::McpPromptArg>,
    template: String,
}

/// `GET /v1/mcp/prompts`
pub async fn list_mcp_prompts(State(hub): State<AppState>, Auth(_who): Auth) -> ApiResult {
    let prompts = hub.store.list_mcp_prompts()?;
    ok_json(json!({ "results": prompts }))
}

/// `POST /v1/mcp/prompts`
pub async fn upsert_mcp_prompt(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let req: UpsertMcpPromptRequest = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid MCP prompt payload: {e}"))))?;
    let prompt = hub.store.upsert_mcp_prompt(
        &req.name,
        &req.description,
        &req.arguments,
        &req.template,
    )?;
    hub.notify_tools_changed();
    ok_json(serde_json::to_value(prompt).unwrap_or_default())
}

/// `DELETE /v1/mcp/prompts/{name}`
pub async fn delete_mcp_prompt(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(name): Path<String>,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
    hub.store.delete_mcp_prompt(&name)?;
    hub.notify_tools_changed();
    ok_json(json!({ "deleted": true, "name": name }))
}

/// `GET /llms.txt`: dynamically generated Markdown agent context for this running Homestead instance.
///
/// Unauthenticated callers only see public/anonymous-readable collections and standard discovery URLs;
/// authenticated callers see all collections, custom actions, and MCP prompts visible to their principal.
pub async fn llms_txt(
    State(hub): State<AppState>,
    crate::auth::OptionalAuth(who): crate::auth::OptionalAuth,
) -> Result<Response, ApiError> {
    use std::fmt::Write;
    let name = hub
        .store
        .setting("homestead_name")?
        .unwrap_or_else(|| "Homestead".into());
    let origin_raw = hub.origin();
    let origin = origin_raw.trim_end_matches('/');
    let is_auth = !matches!(who, Principal::Anonymous);

    let mut out = String::new();
    let _ = writeln!(out, "# {name} — Homestead Agent Context\n");
    let _ = writeln!(
        out,
        "> Single-binary AEP backend with dynamic SQLite collections, tri-state CEL policies, human-in-the-loop proposals, lifecycle hooks, custom actions, and Streamable HTTP MCP.\n"
    );
    let _ = writeln!(out, "## Endpoints\n");
    let _ = writeln!(out, "- **AEP REST API:** `{origin}/v1/`");
    let _ = writeln!(out, "- **Live OpenAPI 3.1:** `{origin}/v1/openapi.json`");
    let _ = writeln!(out, "- **Live TypeScript Types:** `{origin}/v1/types:typescript`");
    let _ = writeln!(out, "- **MCP Server (Streamable HTTP + SSE):** `{origin}/mcp`");
    let _ = writeln!(out, "- **Runtime Metadata:** `{origin}/__homestead.json`\n");

    let all_colls = hub.collections()?;
    let visible_colls: Vec<_> = all_colls
        .into_iter()
        .filter(|c| {
            if is_auth {
                who.is_superuser()
                    || who.has_exact_scope("schema:read")
                    || who.can(homestead_core::Access::Read, &c.name)
            } else {
                c.policy
                    .as_ref()
                    .and_then(|p| p.read.as_ref())
                    .and_then(|r| r.allow.as_deref())
                    .is_some()
            }
        })
        .collect();

    if !visible_colls.is_empty() {
        let _ = writeln!(out, "## Collections\n");
        for c in &visible_colls {
            let desc = if c.description.trim().is_empty() {
                String::new()
            } else {
                format!(" — {}", c.description.trim())
            };
            let access = if is_auth {
                format!(
                    " (your access: `{}`)",
                    homestead_core::access::effective_collection_access_level(&who, &c.name)
                )
            } else {
                String::new()
            };
            let _ = writeln!(out, "### `{}`{access}{desc}\n", c.name);
            if !c.fields.is_empty() {
                let fields_summary: Vec<String> = c
                    .fields
                    .iter()
                    .map(|f| {
                        let req = if f.required { ", required" } else { "" };
                        let imm = if f.immutable { ", immutable" } else { "" };
                        format!("`{}` ({:?}{req}{imm})", f.name, f.kind)
                    })
                    .collect();
                let _ = writeln!(out, "- **Fields:** {}", fields_summary.join(", "));
            }
            if let Some(pol) = &c.policy {
                let mut notes = Vec::new();
                if let Some(r) = pol.create.as_ref().and_then(|v| v.require_proposal.as_deref()) {
                    notes.push(format!("create requires proposal when `{r}`"));
                }
                if let Some(r) = pol.update.as_ref().and_then(|v| v.require_proposal.as_deref()) {
                    notes.push(format!("update requires proposal when `{r}`"));
                }
                if let Some(r) = pol.delete.as_ref().and_then(|v| v.require_proposal.as_deref()) {
                    notes.push(format!("delete requires proposal when `{r}`"));
                }
                let redacted: Vec<&str> = pol
                    .fields
                    .iter()
                    .filter(|(_, fp)| fp.read.is_some())
                    .map(|(k, _)| k.as_str())
                    .collect();
                if !redacted.is_empty() {
                    notes.push(format!("field read rules on `{}`", redacted.join("`, `")));
                }
                if !notes.is_empty() {
                    let _ = writeln!(out, "- **Policy guardrails:** {}", notes.join("; "));
                }
            }
            let _ = writeln!(out);
        }
    }

    if is_auth {
        if let Ok(actions) = hub.store.list_mcp_actions() {
            if !actions.is_empty() {
                let _ = writeln!(out, "## Custom Actions\n");
                for a in actions {
                    let tool = crate::actions_api::mcp_tool_name_for_action(&a);
                    let desc = if a.description.trim().is_empty() {
                        a.display_name.clone()
                    } else {
                        a.description.clone()
                    };
                    let _ = writeln!(
                        out,
                        "- `{tool}` (`{}`, {}): {}",
                        a.path,
                        a.scope.as_str(),
                        desc
                    );
                }
                let _ = writeln!(out);
            }
        }
        if let Ok(prompts) = hub.store.list_mcp_prompts() {
            if !prompts.is_empty() {
                let _ = writeln!(out, "## MCP Prompts\n");
                for p in prompts {
                    let args_list: Vec<String> = p
                        .arguments
                        .iter()
                        .map(|a| {
                            if a.required {
                                format!("`{}`*", a.name)
                            } else {
                                format!("`{}`", a.name)
                            }
                        })
                        .collect();
                    let args_str = if args_list.is_empty() {
                        String::new()
                    } else {
                        format!(" (args: {})", args_list.join(", "))
                    };
                    let _ = writeln!(out, "- `{}`{args_str}: {}", p.name, p.description);
                }
                let _ = writeln!(out);
            }
        }
    }

    let _ = writeln!(out, "## Agent Protocol Notes\n");
    let _ = writeln!(
        out,
        "- Mutating calls (`POST`/`PATCH`/`DELETE` or MCP write tools) may return HTTP `202 Accepted` with an AEP-151 Operation (`done: false`, `metadata.proposal`) when human review is required."
    );
    let _ = writeln!(
        out,
        "- Active MCP sessions (`Mcp-Session-Id`) are automatically subscribed to `homestead://operations/{{id}}` for push completion updates via `GET /mcp` SSE."
    );
    let _ = writeln!(
        out,
        "- Use `POST /v1/policies:explain` (or MCP `explain_policy` with `actor` omitted) to inspect your own effective permissions, redacted fields, and matched hooks."
    );
    let _ = writeln!(
        out,
        "- Use `homestead typegen --out src/homestead.d.ts` after schema changes to regenerate live TypeScript definitions."
    );

    let mut res = (StatusCode::OK, out).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    Ok(res)
}

/// Restores persisted Blueprint static sites into `hub` on startup.
pub(crate) fn restore_blueprint_sites(hub: &Hub) {
    let Ok(blueprints) = hub.store.list_blueprints() else {
        return;
    };
    for p in blueprints {
        let Some(dir) = p.site_dir else {
            continue;
        };
        let path = PathBuf::from(&dir);
        if !path.is_dir() {
            continue;
        }
        let cfg = StaticSiteConfig::new(path)
            .with_spa_fallback(p.site_spa_fallback)
            .with_blueprint_id(p.id.clone());
        match SiteMount::parse(&p.site_mount).unwrap_or(SiteMount::App) {
            SiteMount::Root => {
                if hub.public_site().is_none() {
                    hub.set_public_site(Some(cfg));
                }
            }
            SiteMount::App => hub.set_blueprint_site(p.id, cfg),
        }
    }
}
