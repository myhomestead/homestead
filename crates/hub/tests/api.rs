use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use homestead_core::Store;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Hub(axum::Router);

impl Hub {
    fn new() -> Self {
        Hub(homestead_hub::router(Arc::new(
            Store::open_in_memory().unwrap(),
        )))
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, Option<String>, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .0
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let etag = res
            .headers()
            .get("etag")
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, etag, json)
    }
}

fn costco() -> Value {
    json!({
        "merchant": "Costco",
        "purchase_time": "2026-10-09T10:30:00-07:00",
        "total": {"amount": 412.88, "currency_code": "USD"},
        "ext": {"shopping": {"list": "Weekly groceries"}}
    })
}

#[tokio::test]
async fn full_receipt_lifecycle() {
    let hub = Hub::new();

    let (status, etag, created) = hub
        .call(
            "POST",
            "/v1/receipts?id=costco-oct-9",
            &[("x-homestead-actor", "shopping")],
            Some(costco()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["path"], "receipts/costco-oct-9");
    assert_eq!(created["purchase_time"], "2026-10-09T17:30:00Z");
    assert_eq!(etag.as_deref(), Some("\"r1\""));

    let (status, _, updated) = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            &[("if-match", "\"r1\""), ("x-homestead-actor", "finance")],
            Some(json!({"ext": {"finance": {"category": "Groceries"}}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["ext"]["shopping"]["list"], "Weekly groceries");
    assert_eq!(updated["ext"]["finance"]["category"], "Groceries");

    let (status, _, problem) = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            &[("if-match", "\"r1\"")],
            Some(json!({"merchant": "Sam's"})),
        )
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(problem["status"], 412);

    let (status, _, _) = hub
        .call("DELETE", "/v1/receipts/costco-oct-9", &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, listed) = hub.call("GET", "/v1/receipts", &[], None).await;
    assert_eq!(listed["results"].as_array().unwrap().len(), 0);

    let (status, _, restored) = hub
        .call("POST", "/v1/receipts/costco-oct-9:undelete", &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(restored.get("delete_time").is_none());

    let (_, _, revs) = hub
        .call("GET", "/v1/receipts/costco-oct-9/revisions", &[], None)
        .await;
    let actors: Vec<_> = revs["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["actor"].as_str().unwrap())
        .collect();
    assert_eq!(actors, ["admin", "admin", "finance", "shopping"]);
}

#[tokio::test]
async fn list_with_cel_filter_and_paging() {
    let hub = Hub::new();
    for (amount, when) in [
        (214.37, "2026-11-14T18:00:00Z"),
        (412.88, "2026-10-09T17:30:00Z"),
        (89.10, "2026-09-01T00:00:00Z"),
    ] {
        let mut body = costco();
        body["total"]["amount"] = amount.into();
        body["purchase_time"] = when.into();
        hub.call("POST", "/v1/receipts", &[], Some(body)).await;
    }
    let filter = "merchant%20==%20%22Costco%22%20%26%26%20total.amount%20%3E%20100";
    let (status, _, page) = hub
        .call(
            "GET",
            &format!("/v1/receipts?filter={filter}&order_by=-purchase_time&max_page_size=1"),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["results"][0]["total"]["amount"], 214.37);
    let token = page["next_page_token"].as_str().unwrap();
    let (_, _, page2) = hub
        .call("GET", &format!("/v1/receipts?filter={filter}&order_by=-purchase_time&max_page_size=1&page_token={token}"), &[], None)
        .await;
    assert_eq!(page2["results"][0]["total"]["amount"], 412.88);
    assert!(page2.get("next_page_token").is_none());
}

#[tokio::test]
async fn errors_are_problem_details() {
    let hub = Hub::new();
    let (status, _, p) = hub.call("GET", "/v1/receipts/nope", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(p["title"], "Not found");

    let (status, _, p) = hub
        .call(
            "POST",
            "/v1/receipts",
            &[],
            Some(json!({"merchant": "Costco", "category": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(p["detail"].as_str().unwrap().contains("category"));

    let (status, _, _) = hub.call("GET", "/v1/widgets", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = hub
        .call("POST", "/v1/receipts?id=Bad_ID", &[], Some(costco()))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
