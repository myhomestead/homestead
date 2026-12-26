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
            "agents cannot manage blueprints or declarative manifests".into(),
        )));
    }
    if !who.is_superuser() {
        return Err(ApiError(Error::PermissionDenied(
            "only superusers can manage blueprints".into(),
        )));
    }
    Ok(())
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
    require_blueprint_admin(&hub, &who)?;
    let blueprints = hub.store.list_blueprints()?;
    ok_json(json!({ "results": blueprints }))
}

/// `GET /v1/blueprints/{id}`
pub async fn get_blueprint(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_blueprint_admin(&hub, &who)?;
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
    require_blueprint_admin(&hub, &who)?;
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
    require_blueprint_admin(&hub, &who)?;
    let manifest = hub
        .store
        .export_manifest(q.blueprint_id.as_deref(), q.include_seed)?;
    if q.format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("json"))
    {
        return Ok(
            (StatusCode::OK, axum::Json(serde_json::to_value(manifest).unwrap_or_default()))
                .into_response(),
        );
    }
    let yaml = serialize_manifest_yaml(&manifest)?;
    let mut res = (StatusCode::OK, yaml).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/yaml; charset=utf-8"),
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
