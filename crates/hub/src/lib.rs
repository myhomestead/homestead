//! The hub's HTTP API, shaped after the AEP standard (<https://aep.dev>).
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
//! | Types | `GET /v1/types` | |
//!
//! The caller is named by the `X-Homestead-Actor` header for now; real
//! authentication (passkeys, app tokens, guest devices) comes later.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use homestead_core::{collections, Error, ListParams, Resource, Store};
use serde::Deserialize;
use serde_json::{json, Value};

type AppState = Arc<Store>;

pub fn router(store: AppState) -> Router {
    Router::new()
        .route("/v1/types", get(list_types))
        .route("/v1/{collection}", get(list).post(create))
        .route(
            "/v1/{collection}/{id}",
            get(get_one)
                .patch(update)
                .delete(delete)
                .post(custom_method),
        )
        .route("/v1/{collection}/{id}/revisions", get(list_revisions))
        .with_state(store)
}

/// Errors as RFC 9457 problem details.
struct ApiError(Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, title) = match &self.0 {
            Error::InvalidArgument(_) => (StatusCode::BAD_REQUEST, "Invalid argument"),
            Error::NotFound(_) => (StatusCode::NOT_FOUND, "Not found"),
            Error::AlreadyExists(_) => (StatusCode::CONFLICT, "Already exists"),
            Error::FailedPrecondition(_) => {
                (StatusCode::PRECONDITION_FAILED, "Failed precondition")
            }
            Error::Database(_) | Error::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        };
        let body = json!({
            "type": "about:blank",
            "title": title,
            "status": status.as_u16(),
            "detail": self.0.to_string(),
        });
        let mut res = (status, Json(body)).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        res
    }
}

type ApiResult = Result<Response, ApiError>;

fn actor(headers: &HeaderMap) -> String {
    headers
        .get("x-homestead-actor")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("admin")
        .to_string()
}

fn if_match(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn resource_response(status: StatusCode, res: &Resource) -> Response {
    let mut out = (status, Json(res.to_json())).into_response();
    if let Ok(tag) = HeaderValue::from_str(&res.etag()) {
        out.headers_mut().insert(header::ETAG, tag);
    }
    out
}

fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|e| {
        ApiError(Error::invalid(format!(
            "request body is not valid JSON: {e}"
        )))
    })
}

async fn list_types() -> Json<Value> {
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
    State(store): State<AppState>,
    Path(collection): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    let result = store.list(
        &collection,
        &ListParams {
            max_page_size: q.max_page_size,
            page_token: q.page_token,
            filter: q.filter,
            order_by: q.order_by,
            show_deleted: q.show_deleted,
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

async fn create(
    State(store): State<AppState>,
    Path(collection): Path<String>,
    Query(q): Query<CreateQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    let res = store.create(&collection, q.id.as_deref(), body, &actor(&headers))?;
    Ok(resource_response(StatusCode::OK, &res))
}

async fn get_one(
    State(store): State<AppState>,
    Path((collection, id)): Path<(String, String)>,
) -> ApiResult {
    let res = store.get(&collection, &id)?;
    Ok(resource_response(StatusCode::OK, &res))
}

async fn update(
    State(store): State<AppState>,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let patch = parse_json(&body)?;
    let res = store.update(
        &collection,
        &id,
        patch,
        if_match(&headers).as_deref(),
        &actor(&headers),
    )?;
    Ok(resource_response(StatusCode::OK, &res))
}

async fn delete(
    State(store): State<AppState>,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let res = store.delete(
        &collection,
        &id,
        if_match(&headers).as_deref(),
        &actor(&headers),
    )?;
    Ok(resource_response(StatusCode::OK, &res))
}

/// Custom methods (AEP-136) arrive as `POST /v1/{collection}/{id}:{method}`.
async fn custom_method(
    State(store): State<AppState>,
    Path((collection, id_method)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST {collection}/{id_method} needs a method, such as {id_method}:undelete"
        ))));
    };
    match method {
        "undelete" => {
            let res = store.undelete(
                &collection,
                id,
                if_match(&headers).as_deref(),
                &actor(&headers),
            )?;
            Ok(resource_response(StatusCode::OK, &res))
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

async fn list_revisions(
    State(store): State<AppState>,
    Path((collection, id)): Path<(String, String)>,
) -> ApiResult {
    let revisions = store.revisions(&collection, &id)?;
    Ok(Json(json!({ "results": revisions })).into_response())
}
