//! The hub's HTTP API, shaped after the AEP standard (<https://aep.dev>).
//!
//! Records (every core collection):
//!
//! | Method | Route | AEP |
//! | --- | --- | --- |
//! | List | `GET /v1/{collection}` | 132, 158, 160 |
//! | Create | `POST /v1/{collection}?id=` | 133 |
//! | Get | `GET /v1/{collection}/{id}` | 131 |
//! | Update | `PATCH /v1/{collection}/{id}` (JSON Merge Patch, `If-Match`) | 134, 154 |
//! | Delete | `DELETE /v1/{collection}/{id}` (soft) | 135, 164 |
//! | Undelete | `POST /v1/{collection}/{id}:undelete` | 136, 164 |
//! | List revisions | `GET /v1/{collection}/{id}/revisions` | 162 |
//!
//! Sign-in, apps, invites and devices are in [`auth`]. Every route except
//! setup, passkey sign-in and invite claims needs `Authorization: Bearer`.

pub mod auth;
pub mod blobs;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use homestead_core::{collections, Access, Error, ListParams, Principal, Resource};
use serde::Deserialize;
use serde_json::{json, Value};

use auth::Auth;
pub use auth::{Config, Hub};

pub type AppState = Arc<Hub>;

/// Bundles arrive as base64 JSON, about a third bigger than their files.
const BUNDLE_BODY_LIMIT: usize = homestead_core::app::MAX_BUNDLE_BYTES * 3 / 2;

pub fn router(hub: Hub) -> Router {
    Router::new()
        .route("/v1/homestead", get(auth::get_homestead))
        .route("/v1/types", get(list_types))
        .route("/v1/auth-events", get(auth::list_auth_events))
        .route(
            "/v1/blobs",
            get(blobs::list)
                .post(blobs::upload)
                .layer(DefaultBodyLimit::max(homestead_core::blob::MAX_BLOB_BYTES)),
        )
        .route("/v1/blobs/{id}", get(blobs::get).delete(blobs::delete))
        .route("/v1/sessions/{id}", get(auth::get_session))
        .route("/v1/apps", get(auth::list_apps).post(auth::create_app))
        .route(
            "/v1/apps:install",
            post(auth::install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/apps:previewInstall",
            post(auth::preview_install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route("/v1/apps/{id}/versions", get(auth::list_app_versions))
        .route(
            "/v1/apps/{id}",
            get(auth::get_app)
                .delete(auth::delete_app)
                .post(auth::app_method),
        )
        .route(
            "/v1/invites",
            get(auth::list_invites).post(auth::create_invite),
        )
        .route(
            "/v1/invites/{id}",
            delete(auth::revoke_invite).post(auth::invite_method),
        )
        .route("/v1/people/{person}/devices", get(auth::list_devices))
        .route(
            "/v1/people/{person}/devices/{id}",
            delete(auth::remove_device),
        )
        .route("/v1/people/{person}/passkeys", get(auth::list_passkeys))
        .route(
            "/v1/people/{person}/passkeys/{id}",
            delete(auth::delete_passkey),
        )
        .route("/v1/{collection}", get(list).post(create))
        .route(
            "/v1/{collection}/{id}",
            get(get_one)
                .patch(update)
                .delete(delete_one)
                .post(custom_method),
        )
        .route("/v1/{collection}/{id}/revisions", get(list_revisions))
        .with_state(Arc::new(hub))
}

/// Errors as RFC 9457 problem details.
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, title) = match &self.0 {
            Error::InvalidArgument(_) => (StatusCode::BAD_REQUEST, "Invalid argument"),
            Error::Unauthenticated(_) => (StatusCode::UNAUTHORIZED, "Unauthenticated"),
            Error::PermissionDenied(_) => (StatusCode::FORBIDDEN, "Permission denied"),
            Error::NotFound(_) => (StatusCode::NOT_FOUND, "Not found"),
            Error::AlreadyExists(_) => (StatusCode::CONFLICT, "Already exists"),
            Error::ResourceExhausted(_) => (StatusCode::TOO_MANY_REQUESTS, "Too many requests"),
            Error::FailedPrecondition(_) => {
                (StatusCode::PRECONDITION_FAILED, "Failed precondition")
            }
            Error::Database(_) | Error::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        };
        let detail = match &self.0 {
            // Don't leak database details to callers.
            Error::Database(e) => {
                eprintln!("database error: {e}");
                "something went wrong in your Homestead".to_string()
            }
            Error::Internal(e) => {
                eprintln!("internal error: {e}");
                "something went wrong in your Homestead".to_string()
            }
            other => other.to_string(),
        };
        let body = json!({
            "type": "about:blank",
            "title": title,
            "status": status.as_u16(),
            "detail": detail,
        });
        let mut res = (status, Json(body)).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if status == StatusCode::UNAUTHORIZED {
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        res
    }
}

pub type ApiResult = Result<Response, ApiError>;

pub(crate) fn if_match(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn resource_response(res: &Resource) -> Response {
    let mut out = Json(res.to_json()).into_response();
    if let Ok(tag) = HeaderValue::from_str(&res.etag()) {
        out.headers_mut().insert(header::ETAG, tag);
    }
    out
}

pub(crate) fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError(Error::invalid(format!(
            "request body is not valid JSON: {e}"
        )))
    })
}

pub(crate) fn ok_json(value: impl serde::Serialize) -> ApiResult {
    Ok(Json(value).into_response())
}

async fn list_types(Auth(_): Auth) -> Json<Value> {
    Json(json!({ "results": collections() }))
}

#[derive(Deserialize, Default)]
struct ListQuery {
    max_page_size: Option<i64>,
    page_token: Option<String>,
    filter: Option<String>,
    order_by: Option<String>,
    #[serde(default)]
    show_deleted: bool,
}

async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(collection): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    who.check(Access::Read, &collection, None)?;
    let result = hub.store.list(
        &collection,
        &ListParams {
            max_page_size: q.max_page_size,
            page_token: q.page_token,
            filter: q.filter,
            order_by: q.order_by,
            show_deleted: q.show_deleted,
            owners: who.visible_owners(),
        },
    )?;
    let mut body = json!({
        "results": result.results.iter().map(Resource::to_json).collect::<Vec<_>>(),
    });
    if let Some(token) = result.next_page_token {
        body["next_page_token"] = token.into();
    }
    Ok(Json(body).into_response())
}

#[derive(Deserialize)]
struct CreateQuery {
    id: Option<String>,
}

/// `POST /v1/{collection}` creates a record, or runs a collection-level
/// custom method such as `sessions:startPasskeySignIn`.
async fn create(
    State(hub): State<AppState>,
    Path(collection): Path<String>,
    Query(q): Query<CreateQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    if let Some((coll, method)) = collection.split_once(':') {
        return auth::collection_method(&hub, &headers, coll, method, body);
    }
    let who = auth::require(&hub, &headers)?;
    let owner = body
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or("household");
    who.check(Access::Write, &collection, Some(owner))?;
    who.check_ext(&body)?;
    let res = hub
        .store
        .create(&collection, q.id.as_deref(), body, &who.path())?;
    Ok(resource_response(&res))
}

/// Reads a record the caller is allowed to use. Records owned by someone the
/// caller can't see answer "not found", so their existence doesn't leak.
fn visible(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource, ApiError> {
    who.check(access, collection, None)?;
    let res = hub.store.get(collection, id)?;
    if !who.can_see_owner(&res.owner) {
        return Err(ApiError(Error::NotFound(format!(
            "{collection}/{id} not found"
        ))));
    }
    Ok(res)
}

async fn get_one(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
) -> ApiResult {
    Ok(resource_response(&visible(
        &hub,
        &who,
        &collection,
        &id,
        Access::Read,
    )?))
}

async fn update(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    visible(&hub, &who, &collection, &id, Access::Write)?;
    let patch = parse_json(&body)?;
    who.check_ext(&patch)?;
    if let Some(owner) = patch.get("owner").and_then(Value::as_str) {
        who.check(Access::Write, &collection, Some(owner))?;
    }
    let res = hub.store.update(
        &collection,
        &id,
        patch,
        if_match(&headers).as_deref(),
        &who.path(),
    )?;
    Ok(resource_response(&res))
}

async fn delete_one(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    visible(&hub, &who, &collection, &id, Access::Write)?;
    let res = hub
        .store
        .delete(&collection, &id, if_match(&headers).as_deref(), &who.path())?;
    Ok(resource_response(&res))
}

/// Custom methods (AEP-136) arrive as `POST /v1/{collection}/{id}:{method}`.
async fn custom_method(
    State(hub): State<AppState>,
    Path((collection, id_method)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST {collection}/{id_method} needs a method, such as {id_method}:undelete"
        ))));
    };
    let who = auth::require(&hub, &headers)?;
    let body = parse_json(&body)?;
    match (collection.as_str(), method) {
        (_, "undelete") => {
            visible(&hub, &who, &collection, id, Access::Write)?;
            let res =
                hub.store
                    .undelete(&collection, id, if_match(&headers).as_deref(), &who.path())?;
            Ok(resource_response(&res))
        }
        ("people", m) => auth::person_method(&hub, &who, id, m, body),
        (_, other) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

async fn list_revisions(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
) -> ApiResult {
    visible(&hub, &who, &collection, &id, Access::Read)?;
    let revisions = hub.store.revisions(&collection, &id)?;
    Ok(Json(json!({ "results": revisions })).into_response())
}
