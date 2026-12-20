use axum::body::Body;
use axum::http::{Request, StatusCode};
use homestead_core::Store;
use homestead_apps::{Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

const ORIGIN: &str = "http://localhost:8787";
const SETUP_CODE: &str = "test-setup-code";

struct TestHub(axum::Router);

struct Reply {
    status: StatusCode,
    etag: Option<String>,
    body: Value,
}

impl TestHub {
    fn new() -> Self {
        Self::with(ORIGIN, false)
    }

    fn with(origin: &str, flat: bool) -> Self {
        let hub = Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: origin.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap();
        hub.set_flat_app_hosts(flat);
        TestHub(homestead_apps::router(hub))
    }

    /// A Homestead that's set up, with Alex as admin. Returns Alex's token.
    async fn set_up() -> (Self, String) {
        let hub = Self::new();
        let r = hub
            .call(
                "POST",
                "/v1/homestead:setup",
                None,
                &[],
                Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let token = r.body["token"].as_str().unwrap().to_string();
        (hub, token)
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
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
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        Reply { status, etag, body }
    }

    /// Creates an app with scopes and returns its token.
    async fn app(&self, admin: &str, id: &str, scopes: &[&str]) -> String {
        let r = self
            .call(
                "POST",
                &format!("/v1/apps?id={id}"),
                Some(admin),
                &[],
                Some(json!({"display_name": id, "scopes": scopes})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let r = self
            .call(
                "POST",
                &format!("/v1/apps/{id}:issueToken"),
                Some(admin),
                &[],
                None,
            )
            .await;
        r.body["token"].as_str().unwrap().to_string()
    }

    /// Adds a person and signs them in on a device through an invite.
    async fn person(&self, admin: &str, id: &str, role: &str) -> String {
        let r = self
            .call(
                "POST",
                &format!("/v1/people?id={id}"),
                Some(admin),
                &[],
                Some(json!({"display_name": id, "role": role})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let r = self
            .call(
                "POST",
                "/v1/invites",
                Some(admin),
                &[],
                Some(json!({"person": format!("people/{id}")})),
            )
            .await;
        let invite = r.body["id"].as_str().unwrap();
        let secret = r.body["secret"].as_str().unwrap();
        let r = self
            .call(
                "POST",
                &format!("/v1/invites/{invite}:claim"),
                None,
                &[],
                Some(json!({"secret": secret})),
            )
            .await;
        r.body["token"].as_str().unwrap().to_string()
    }

    /// Registers one or more test-only collections via `POST /v1/types`.
    /// Auto-registers `"places"` first if `"events"` or `"photos"` is requested.
    async fn register_types(&self, admin: &str, names: &[&str]) {
        let mut order: Vec<&str> = Vec::new();
        let needs_places = names.iter().any(|n| *n == "events" || *n == "photos");
        if needs_places {
            order.push("places");
        }
        for &name in names {
            if !order.contains(&name) {
                order.push(name);
            }
        }
        for name in order {
            let r = self
                .call(
                    "POST",
                    "/v1/types",
                    Some(admin),
                    &[],
                    Some(test_collection_json(name)),
                )
                .await;
            assert!(
                r.status == StatusCode::OK || r.status == StatusCode::CONFLICT,
                "register {name}: {} {}",
                r.status,
                r.body
            );
        }
    }
}

fn test_collection_json(name: &str) -> Value {
    match name {
        "places" => json!({
            "name": "places",
            "type_name": "place",
            "id_prefix": "pl",
            "fields": [
                {"name": "display_name", "kind": "string", "required": true},
                {"name": "address", "kind": "string"},
                {"name": "latitude", "kind": "number"},
                {"name": "longitude", "kind": "number"}
            ]
        }),
        "photos" => json!({
            "name": "photos",
            "type_name": "photo",
            "id_prefix": "ph",
            "fields": [
                {"name": "blob", "kind": "reference", "collection": "blobs", "required": true},
                {"name": "capture_time", "kind": "timestamp"},
                {"name": "caption", "kind": "string"},
                {"name": "people", "kind": "array", "of": {"kind": "reference", "collection": "people"}},
                {"name": "place", "kind": "reference", "collection": "places"}
            ]
        }),
        "events" => json!({
            "name": "events",
            "type_name": "event",
            "id_prefix": "ev",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "start_time", "kind": "timestamp", "required": true},
                {"name": "end_time", "kind": "timestamp"},
                {"name": "place", "kind": "reference", "collection": "places"},
                {"name": "attendees", "kind": "array", "of": {"kind": "reference", "collection": "people"}}
            ]
        }),
        "receipts" => json!({
            "name": "receipts",
            "type_name": "receipt",
            "id_prefix": "rc",
            "fields": [
                {"name": "merchant", "kind": "string", "required": true},
                {"name": "purchase_time", "kind": "timestamp", "required": true},
                {"name": "total", "kind": "money", "required": true},
                {"name": "tax", "kind": "money"},
                {"name": "line_item_count", "kind": "number"},
                {"name": "attachment", "kind": "reference", "collection": "blobs"}
            ]
        }),
        "transactions" => json!({
            "name": "transactions",
            "type_name": "transaction",
            "id_prefix": "tx",
            "fields": [
                {"name": "description", "kind": "string", "required": true},
                {"name": "post_time", "kind": "timestamp", "required": true},
                {"name": "amount", "kind": "money", "required": true},
                {"name": "account", "kind": "string"}
            ]
        }),
        "tasks" => json!({
            "name": "tasks",
            "type_name": "task",
            "id_prefix": "tk",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "list", "kind": "string"},
                {"name": "done", "kind": "bool"},
                {"name": "due_time", "kind": "timestamp"},
                {"name": "complete_time", "kind": "timestamp"},
                {"name": "assignees", "kind": "array", "of": {"kind": "reference", "collection": "people"}},
                {"name": "notes", "kind": "string"}
            ]
        }),
        "documents" => json!({
            "name": "documents",
            "type_name": "document",
            "id_prefix": "dc",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "blob", "kind": "reference", "collection": "blobs"},
                {"name": "kind", "kind": "string"}
            ]
        }),
        other => panic!("unknown test collection: {other}"),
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

fn ids(r: &Reply) -> Vec<Value> {
    r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].clone())
        .collect()
}

#[tokio::test]
async fn setup_needs_the_code_and_runs_once() {
    let hub = TestHub::new();
    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["setup_complete"], false);

    let mut body = json!({"setup_code": "wrong", "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"});
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    body["setup_code"] = SETUP_CODE.into();
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[], Some(body))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["display_name"], "Ellis Homestead");
    assert_eq!(r.body["setup_complete"], true);
}

#[tokio::test]
async fn passkey_registration_and_sign_in() {
    let (hub, setup_token) = TestHub::set_up().await;
    let origin = Url::parse(ORIGIN).unwrap();
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));

    let r = hub
        .call(
            "POST",
            "/v1/people/alex:startPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"display_name": "MacBook"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: CreationChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let credential = authenticator
        .do_registration(origin.clone(), options)
        .unwrap();
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:finishPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"ceremony_id": r.body["ceremony_id"], "credential": credential})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["display_name"], "MacBook");
    assert!(
        r.body.get("data").is_none(),
        "credential data must not leak"
    );

    let r = hub
        .call(
            "POST",
            "/v1/sessions:signOut",
            Some(&setup_token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&setup_token), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = hub
        .call(
            "POST",
            "/v1/sessions:startPasskeySignIn",
            None,
            &[],
            Some(json!({"person": "people/alex"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: RequestChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let assertion = authenticator.do_authentication(origin, options).unwrap();
    let ceremony = r.body["ceremony_id"].clone();
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(
                json!({"ceremony_id": ceremony, "credential": assertion, "device_name": "MacBook"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let session = r.body["token"].as_str().unwrap().to_string();

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&session), &[], None)
        .await;
    assert_eq!(r.body["principal"], "people/alex");
    assert_eq!(r.body["role"], "admin");

    // A ceremony can't be replayed.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(json!({"ceremony_id": ceremony, "credential": assertion})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    let r = hub
        .call("GET", "/v1/people/alex/devices", Some(&session), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn records_need_sign_in_and_record_who_changed_them() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "transactions"]).await;
    let r = hub.call("GET", "/v1/receipts", None, &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let shopping = hub.app(&admin, "shopping", &["receipts:write"]).await;
    let finance = hub
        .app(&admin, "finance", &["receipts:write", "transactions:write"])
        .await;

    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=costco-oct-9",
            Some(&shopping),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["path"], "receipts/costco-oct-9");
    assert_eq!(r.etag.as_deref(), Some("\"r1\""));

    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            Some(&finance),
            &[("if-match", "\"r1\"")],
            Some(json!({"ext": {"finance": {"category": "Groceries"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["ext"]["shopping"]["list"], "Weekly groceries");

    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/costco-oct-9",
            Some(&shopping),
            &[("if-match", "\"r1\"")],
            Some(json!({"merchant": "Sam's"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    hub.call(
        "DELETE",
        "/v1/receipts/costco-oct-9",
        Some(&admin),
        &[],
        None,
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts/costco-oct-9:undelete",
        Some(&admin),
        &[],
        None,
    )
    .await;

    let r = hub
        .call(
            "GET",
            "/v1/receipts/costco-oct-9/revisions",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let actors: Vec<_> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["actor"].as_str().unwrap())
        .collect();
    assert_eq!(
        actors,
        [
            "people/alex",
            "people/alex",
            "apps/finance",
            "apps/shopping"
        ]
    );
}

#[tokio::test]
async fn apps_only_touch_what_their_scopes_allow() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let reader = hub.app(&admin, "budget", &["receipts:read"]).await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let mut mine = costco();
    mine["owner"] = "people/alex".into();
    hub.call("POST", "/v1/receipts?id=r2", Some(&admin), &[], Some(mine))
        .await;

    let r = hub
        .call("GET", "/v1/receipts", Some(&reader), &[], None)
        .await;
    assert_eq!(ids(&r), [json!("r1")], "apps see household records only");

    let r = hub
        .call("GET", "/v1/receipts/r2", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = hub
        .call("POST", "/v1/receipts", Some(&reader), &[], Some(costco()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/photos", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub.call("GET", "/v1/apps", Some(&reader), &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    hub.call("DELETE", "/v1/apps/budget", Some(&admin), &[], None)
        .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&reader), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn guests_claim_invites_on_a_few_devices() {
    let (hub, admin) = TestHub::set_up().await;
    hub.call(
        "POST",
        "/v1/people?id=june",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Grandma June", "role": "guest"})),
    )
    .await;
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june", "max_devices": 2})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_string();
    let secret = r.body["secret"].as_str().unwrap().to_string();
    assert_eq!(
        r.body["invite_link"].as_str().unwrap(),
        format!("{ORIGIN}/i/{id}#{secret}")
    );

    let claim = |s: &str, device: &str| json!({"secret": s, "device_name": device});
    let url = format!("/v1/invites/{id}:claim");
    let r = hub
        .call("POST", &url, None, &[], Some(claim("nope", "x")))
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    let phone = hub
        .call("POST", &url, None, &[], Some(claim(&secret, "iPhone")))
        .await;
    assert_eq!(phone.status, StatusCode::OK);
    let phone = phone.body["token"].as_str().unwrap().to_string();
    hub.call("POST", &url, None, &[], Some(claim(&secret, "iPad")))
        .await;
    let r = hub
        .call("POST", &url, None, &[], Some(claim(&secret, "forwarded")))
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&phone), &[], None)
        .await;
    assert_eq!(r.body["role"], "guest");
    let r = hub
        .call("GET", "/v1/receipts", Some(&phone), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "guests only see shared pages"
    );

    let r = hub
        .call("GET", "/v1/people/june/devices", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
    hub.call(
        "POST",
        "/v1/people/june:revokeAllAccess",
        Some(&admin),
        &[],
        None,
    )
    .await;
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&phone), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn members_share_one_set_of_records() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let maya = hub.person(&admin, "maya", "member").await;
    hub.call(
        "POST",
        "/v1/receipts?id=shared",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&maya), &[], None)
        .await;
    assert_eq!(ids(&r), [json!("shared")]);

    // Members can own private records (`people/maya`), cannot claim someone else's owner,
    // and invalid owner prefixes are rejected with 400.
    let mut hers = costco();
    hers["owner"] = "people/maya".into();
    let r = hub
        .call("POST", "/v1/receipts", Some(&maya), &[], Some(hers))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut bad = costco();
    bad["owner"] = "strangers/bob".into();
    let r = hub
        .call("POST", "/v1/receipts", Some(&maya), &[], Some(bad.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = hub
        .call("POST", "/v1/receipts", Some(&admin), &[], Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/shared",
            Some(&maya),
            &[],
            Some(json!({"owner": "people/alex"})),
        )
        .await;
    assert_ne!(r.status, StatusCode::OK);
    let r = hub
        .call(
            "POST",
            "/v1/people",
            Some(&maya),
            &[],
            Some(json!({"display_name": "Friend", "role": "admin"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "members can't add people");
    let r = hub
        .call("GET", "/v1/people/alex/devices", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/people/maya/devices", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn list_with_cel_filter_and_paging() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    for (amount, when) in [
        (214.37, "2026-11-14T18:00:00Z"),
        (412.88, "2026-10-09T17:30:00Z"),
        (89.10, "2026-09-01T00:00:00Z"),
    ] {
        let mut body = costco();
        body["total"]["amount"] = amount.into();
        body["purchase_time"] = when.into();
        hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(body))
            .await;
    }
    let filter = "merchant%20==%20%22Costco%22%20%26%26%20total.amount%20%3E%20100";
    let base = format!("/v1/receipts?filter={filter}&order_by=-purchase_time&max_page_size=1");
    let page = hub.call("GET", &base, Some(&admin), &[], None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.body["results"][0]["total"]["amount"], 214.37);
    let token = page.body["next_page_token"].as_str().unwrap();
    let page2 = hub
        .call(
            "GET",
            &format!("{base}&page_token={token}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(page2.body["results"][0]["total"]["amount"], 412.88);
    assert!(page2.body.get("next_page_token").is_none());
}

#[tokio::test]
async fn errors_are_problem_details() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let r = hub
        .call("GET", "/v1/receipts/nope", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body["title"], "Not found");

    let r = hub
        .call(
            "POST",
            "/v1/receipts",
            Some(&admin),
            &[],
            Some(json!({"merchant": "Costco", "category": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body["detail"].as_str().unwrap().contains("category"));

    let r = hub
        .call("GET", "/v1/widgets", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=Bad_ID",
            Some(&admin),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = hub
        .call("GET", "/v1/receipts", Some("hss_not-a-token"), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn access_changes_are_logged_and_attempts_are_limited() {
    let (hub, admin) = TestHub::set_up().await;
    hub.app(&admin, "finance", &["receipts:read"]).await;
    let r = hub
        .call("GET", "/v1/auth-events", Some(&admin), &[], None)
        .await;
    let actions: Vec<_> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["app.token_issue", "app.create", "homestead.setup"]
    );

    for _ in 0..10 {
        hub.call(
            "POST",
            "/v1/invites/nope:claim",
            None,
            &[],
            Some(json!({"secret": "x"})),
        )
        .await;
    }
    let r = hub
        .call(
            "POST",
            "/v1/invites/nope:claim",
            None,
            &[],
            Some(json!({"secret": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);

    let r = hub
        .call(
            "PATCH",
            "/v1/people/alex",
            Some(&admin),
            &[],
            Some(json!({"role": "member"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::PRECONDITION_FAILED,
        "the last admin stays"
    );
}

#[tokio::test]
async fn files_upload_and_download() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["photos"]).await;
    let photos = hub
        .app(&admin, "photos", &["blobs:write", "photos:write"])
        .await;

    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {photos}"))
        .header("content-type", "image/png")
        .body(Body::from(&b"\x89PNG fake"[..]))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let blob: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let path = blob["path"].as_str().unwrap().to_string();

    let r = hub
        .call(
            "POST",
            "/v1/photos",
            Some(&photos),
            &[],
            Some(json!({"blob": path, "caption": "Beach"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let req = Request::builder()
        .uri(format!("/v1/{path}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"\x89PNG fake");

    // HTML never renders on the hub's origin.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "text/html")
        .body(Body::from("<script>alert(1)</script>"))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    let html: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let req = Request::builder()
        .uri(format!("/v1/{}:download", html["path"].as_str().unwrap()))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.headers()["content-disposition"], "attachment");
    assert_eq!(res.headers()["content-type"], "application/octet-stream");

    // Private blobs owned by `people/alex` succeed and stay hidden from apps without a grant,
    // while malformed owner prefixes return 400.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs?owner=people/alex")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "image/png")
        .body(Body::from("x"))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs?owner=invalid/alex")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "image/png")
        .body(Body::from("x"))
        .unwrap();
    let res = hub.0.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let r = hub.call("GET", "/v1/blobs", Some(&photos), &[], None).await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn apps_only_write_their_own_extension_fields() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let shopping = hub.app(&admin, "shopping", &["receipts:write"]).await;
    let finance = hub.app(&admin, "finance", &["receipts:write"]).await;
    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=r1",
            Some(&shopping),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/r1",
            Some(&finance),
            &[],
            Some(json!({"ext": {"shopping": null}})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "finance can't erase shopping's fields"
    );
    let r = hub
        .call(
            "PATCH",
            "/v1/receipts/r1",
            Some(&finance),
            &[],
            Some(json!({"ext": {"finance": {"category": "Groceries"}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut bad = costco();
    bad["ext"] = json!({"finance": {"x": 1}});
    let r = hub
        .call("POST", "/v1/receipts", Some(&shopping), &[], Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

pub fn bundle(id: &str, version: &str, manifest_extra: Value, files: &[(&str, &str)]) -> Value {
    use base64::Engine;
    let mut manifest = json!({
        "manifest_version": 1, "id": id, "display_name": id, "version": version,
    });
    for (k, v) in manifest_extra.as_object().unwrap() {
        manifest[k] = v.clone();
    }
    let enc = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    let mut out = serde_json::Map::new();
    out.insert(
        "manifest.json".into(),
        enc(manifest.to_string().as_bytes()).into(),
    );
    for (path, content) in files {
        out.insert(path.to_string(), enc(content.as_bytes()).into());
    }
    json!({"files": out})
}

#[tokio::test]
async fn admins_install_upgrade_roll_back_and_uninstall_apps() {
    let (hub, admin) = TestHub::set_up().await;
    let v1 = bundle(
        "chores",
        "1.0.0",
        json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}}),
        &[("index.html", "v1")],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["permissions"][0], "Read events");

    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&member),
            &[],
            Some(v1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "only admins install");

    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(v1))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["version"], "1.0.0");

    let v2 = bundle(
        "chores",
        "1.1.0",
        json!({"permissions": ["events:write"], "pages": {"entry": "index.html"}}),
        &[("index.html", "v2")],
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v2.clone()),
        )
        .await;
    assert_eq!(r.body["new_scopes"], json!(["events:write"]));
    hub.call("POST", "/v1/apps:install", Some(&admin), &[], Some(v2))
        .await;

    let r = hub
        .call("GET", "/v1/apps/chores/versions", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"][0]["version"], "1.1.0");
    assert_eq!(r.body["results"][0]["current"], true);
    assert!(r.body["results"][0]["signature"].as_str().unwrap().len() > 40);

    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:rollback",
            Some(&admin),
            &[],
            Some(json!({"version": "1.0.0"})),
        )
        .await;
    assert_eq!(r.body["version"], "1.0.0");

    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert!(r.body["bundle_public_key"].as_str().unwrap().len() > 20);

    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:uninstall",
            Some(&admin),
            &[],
            Some(json!({"data": "delete"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let bad = bundle(
        "broken",
        "1.0.0",
        json!({"pages": {"entry": "missing.html"}}),
        &[],
    );
    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(bad))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

async fn install(hub: &TestHub, admin: &str, bundle: Value) {
    let r = hub
        .call("POST", "/v1/apps:install", Some(admin), &[], Some(bundle))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn handlers_run_on_demand_with_the_apps_permissions() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "events"]).await;
    let handler = r#"
        function run(event) {
          const { results } = homestead.records.list("receipts", { filter: "total.amount > 100" });
          homestead.log("big receipts:", results.length);
          const ev = homestead.records.create("events", {
            title: "Review " + results.length + " receipts",
            start_time: "2026-12-01T17:00:00Z",
            ext: { tally: { source: event.input.source } },
          });
          return { count: results.length, created: ev.path };
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "tally",
            "1.0.0",
            json!({"permissions": ["receipts:read", "events:write"], "handlers": [{"id": "count", "file": "count.js"}]}),
            &[("count.js", handler)],
        ),
    )
    .await;
    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;

    let r = hub
        .call(
            "POST",
            "/v1/apps/tally:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "count", "input": {"source": "test"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["status"], "succeeded", "{}", r.body);
    assert_eq!(r.body["result"]["count"], 1);
    assert_eq!(r.body["logs"][0], "big receipts: 1");

    let path = r.body["result"]["created"].as_str().unwrap().to_string();
    let r = hub
        .call(
            "GET",
            &format!("/v1/{path}/revisions"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["actor"], "apps/tally");

    let r = hub
        .call("GET", "/v1/apps/tally/runs", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn triggers_fire_when_records_change() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let handler = r#"
        function run(event) {
          homestead.records.update(event.path, { ext: { tagger: { big: event.record.total.amount > 100 } } });
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "tagger",
            "1.0.0",
            json!({"permissions": ["receipts:write"], "handlers": [{"id": "tag", "file": "tag.js", "triggers": [{"collection": "receipts", "on": ["create"]}]}]}),
            &[("tag.js", handler)],
        ),
    )
    .await;
    let r = hub
        .call(
            "POST",
            "/v1/receipts?id=r1",
            Some(&admin),
            &[],
            Some(costco()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let mut tagged = Value::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = hub
            .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
            .await;
        if !r.body["ext"]["tagger"].is_null() {
            tagged = r.body["ext"]["tagger"].clone();
            break;
        }
    }
    assert_eq!(tagged, json!({"big": true}));
    // The app's own update didn't trigger it again.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let r = hub
        .call("GET", "/v1/apps/tagger/runs", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    assert_eq!(r.body["results"][0]["event_type"], "record.create");
}

#[tokio::test]
async fn app_pages_are_served_on_their_own_origin() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}, "handlers": [{"id": "h", "file": "secret.js"}]}),
            &[("index.html", "<h1>Chores</h1>"), ("app.js", "console.log(1)"), ("secret.js", "function run(){}")],
        ),
    )
    .await;
    let get = |host: &'static str, path: &'static str| {
        let router = hub.0.clone();
        async move {
            let req = Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        }
    };
    let res = get("chores.apps.localhost:8787", "/").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/html; charset=utf-8");
    assert!(res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'self'"));
    assert!(res.headers().contains_key("x-homestead-bundle-signature"));
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"<h1>Chores</h1>");

    assert_eq!(
        get("chores.apps.localhost:8787", "/app.js").await.status(),
        StatusCode::OK
    );
    let sdk = get("chores.apps.localhost:8787", "/_homestead/sdk.js").await;
    assert_eq!(sdk.status(), StatusCode::OK);
    assert_eq!(
        sdk.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        get("chores.apps.localhost:8787", "/secret.js")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("chores.apps.localhost:8787", "/manifest.json")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("localhost:8787", "/index.html").await.status(),
        StatusCode::OK,
        "the hub's own root is the console"
    );
    assert_eq!(
        get("nope.apps.localhost:8787", "/").await.status(),
        StatusCode::NOT_FOUND
    );
}

async fn raw(hub: &TestHub, req: Request<Body>) -> axum::response::Response {
    hub.0.clone().oneshot(req).await.unwrap()
}

async fn upload(hub: &TestHub, token: &str, bytes: &'static [u8]) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "image/png")
        .body(Body::from(bytes))
        .unwrap();
    let res = raw(hub, req).await;
    let v: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    v["path"].as_str().unwrap().to_string()
}

fn fragment_token(location: &str) -> String {
    location
        .split("#homestead_token=")
        .nth(1)
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn guests_go_from_invite_link_to_a_shared_page() {
    let (hub, admin) = TestHub::set_up().await;
    let publish = r#"
        function run(event) {
          return homestead.surfaces.publish("weekly", {
            people: ["people/june"],
            data: { title: "This week", photos: event.input.photos },
            files: event.input.photos,
          });
        }
    "#;
    let check =
        r#"function run(event) { return homestead.surfaces.get(event.input.share).responses; }"#;
    install(
        &hub,
        &admin,
        bundle(
            "digest",
            "1.0.0",
            json!({
                "permissions": ["photos:read", "blobs:read"],
                "handlers": [{"id": "publish", "file": "publish.js"}, {"id": "check", "file": "check.js"}],
                "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}]
            }),
            &[("publish.js", publish), ("check.js", check), ("weekly.html", "<h1>Weekly</h1>")],
        ),
    )
    .await;
    hub.call(
        "POST",
        "/v1/people?id=june",
        Some(&admin),
        &[],
        Some(json!({"display_name": "June", "role": "guest"})),
    )
    .await;
    let shared = upload(&hub, &admin, b"shared photo").await;
    let private = upload(&hub, &admin, b"not shared").await;

    let r = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "publish", "input": {"photos": [shared]}})),
        )
        .await;
    assert_eq!(r.body["status"], "succeeded", "{}", r.body);
    let share = r.body["result"]["path"].as_str().unwrap().to_string();
    let share_id = share.strip_prefix("shares/").unwrap().to_string();

    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june", "share": share})),
        )
        .await;
    let invite = r.body["id"].as_str().unwrap().to_string();
    let secret = r.body["secret"].as_str().unwrap().to_string();

    // The landing page waits for a tap and runs only its own script.
    let res = raw(
        &hub,
        Request::builder()
            .uri(format!("/i/{invite}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let csp = res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("script-src 'nonce-"));
    let html =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("Ellis Homestead invited you"));

    // Tapping Open claims the invite with a cookie.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/invites/{invite}:claim"))
        .header("content-type", "application/json")
        .header("x-homestead-request", "1")
        .body(Body::from(
            json!({"secret": secret, "set_cookie": true}).to_string(),
        ))
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();
    let body: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["share"], share);

    // A cookie alone can't make changes.
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/shares/{share_id}:respond"))
        .header("cookie", &cookie)
        .header("content-type", "application/json")
        .body(Body::from(json!({"response": "x"}).to_string()))
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::FORBIDDEN);

    // Opening the share goes to the app's own origin with a share token.
    let req = Request::builder()
        .uri(format!("/v1/shares/{share_id}:open"))
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    assert!(location.starts_with(&format!(
        "http://digest.apps.localhost:8787/weekly.html?share={share_id}#homestead_token=hsv_"
    )));
    let token = fragment_token(&location);

    let r = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}:content"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["data"]["title"], "This week");
    assert_eq!(r.body["display_name"], "This week's photos");

    let dl = |path: String, t: String| {
        let router = hub.0.clone();
        async move {
            let req = Request::builder()
                .uri(format!("/v1/{path}:download?access_token={t}"))
                .body(Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap().status()
        }
    };
    assert_eq!(dl(shared.clone(), token.clone()).await, StatusCode::OK);
    assert_eq!(
        dl(private.clone(), token.clone()).await,
        StatusCode::FORBIDDEN
    );
    let r = hub
        .call("GET", "/v1/receipts", Some(&token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "a share token reads only its share"
    );

    let r = hub
        .call(
            "POST",
            &format!("/v1/shares/{share_id}:respond"),
            Some(&token),
            &[],
            Some(json!({"response": {"heart": true}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "check", "input": {"share": share}})),
        )
        .await;
    assert_eq!(r.body["result"][0]["person"], "people/june");
    assert_eq!(r.body["result"][0]["response"]["heart"], true);

    // Revoking ends it.
    hub.call(
        "DELETE",
        &format!("/v1/shares/{share_id}"),
        Some(&admin),
        &[],
        None,
    )
    .await;
    let r = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}:content"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn app_pages_get_tokens_that_act_for_the_signed_in_person() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["receipts:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    hub.call(
        "POST",
        "/v1/receipts?id=shared",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let maya = hub.person(&admin, "maya", "member").await;

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html%3Fv%3D1")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    assert!(
        location
            .starts_with("http://chores.apps.localhost:8787/index.html?v=1#homestead_token=hsp_"),
        "{location}"
    );
    let page = fragment_token(&location);

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&page), &[], None)
        .await;
    assert_eq!(r.body["principal"], "apps/chores");
    assert_eq!(r.body["acting_for"], "people/maya");
    let r = hub
        .call("GET", "/v1/receipts", Some(&page), &[], None)
        .await;
    let mut seen: Vec<String> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().into())
        .collect();
    seen.sort();
    assert_eq!(seen, ["shared"], "the app sees the household's records");
    let r = hub
        .call("POST", "/v1/receipts", Some(&page), &[], Some(costco()))
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "and only reads, as the app was granted"
    );

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=//evil.example")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sandboxes_are_separate_homesteads_with_sample_data() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["events", "receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["events:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&member), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let builder = hub
        .app(&admin, "builder", &["sandboxes:write", "schema:read"])
        .await;
    let r = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&builder),
            &[],
            Some(json!({"copy_apps": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap().to_string();
    let token = r.body["token"].as_str().unwrap().to_string();
    assert_eq!(r.body["copied_apps"], json!(["apps/chores"]));
    assert_eq!(r.body["sample_data"]["receipts"], 8);

    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sid}/v1/receipts"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 8);
    let r = hub
        .call("GET", "/v1/receipts", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.body["results"].as_array().unwrap().len(),
        0,
        "the real Homestead is untouched"
    );
    let r = hub
        .call("GET", "/v1/receipts", Some(&token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "sandbox tokens don't work on the real Homestead"
    );

    let req = Request::builder()
        .uri("/")
        .header("host", format!("chores--{sid}.apps.localhost:8787"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"<h1>Chores</h1>");

    let r = hub
        .call("GET", "/v1/sandboxes", Some(&builder), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);
    hub.call(
        "DELETE",
        &format!("/v1/sandboxes/{sid}"),
        Some(&builder),
        &[],
        None,
    )
    .await;
    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sid}/v1/receipts"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

async fn mcp(hub: &TestHub, token: &str, method: &str, params: Value) -> Value {
    let r = hub
        .call(
            "POST",
            "/mcp",
            Some(token),
            &[],
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.body
}

async fn tool(hub: &TestHub, token: &str, name: &str, args: Value) -> (bool, Value) {
    let r = mcp(
        hub,
        token,
        "tools/call",
        json!({"name": name, "arguments": args}),
    )
    .await;
    let text = r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    let is_error = r["result"]["isError"].as_bool().unwrap();
    (
        is_error,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

#[tokio::test]
async fn a_builder_agent_builds_and_validates_in_a_sandbox_over_mcp() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let agent = hub
        .app(&admin, "claude", &["schema:read", "sandboxes:write"])
        .await;

    let r = hub
        .call(
            "POST",
            "/mcp",
            None,
            &[],
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let init = mcp(&hub, &agent, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test"}})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let r = hub
        .call(
            "POST",
            "/mcp",
            Some(&agent),
            &[],
            Some(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let list = mcp(&hub, &agent, "tools/list", json!({})).await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 36);

    let (err, docs) = tool(&hub, &agent, "read_docs", json!({})).await;
    assert!(!err && docs.as_str().unwrap().contains("the agent's guide"));
    let (err, shape) = tool(&hub, &agent, "describe_homestead", json!({})).await;
    assert!(!err, "{shape}");
    assert!(shape["core_types"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "receipts"));

    let (err, sb) = tool(&hub, &agent, "create_sandbox", json!({})).await;
    assert!(!err, "{sb}");
    assert!(
        sb.get("token").is_none(),
        "the sandbox token stays on the hub"
    );
    let sandbox = sb["id"].as_str().unwrap().to_string();

    let manifest = json!({
        "manifest_version": 1, "id": "spend", "display_name": "Spending", "version": "0.1.0",
        "permissions": ["receipts:read"], "pages": {"entry": "index.html"},
        "handlers": [{"id": "total", "file": "total.js"}]
    })
    .to_string();
    let handler = "function run() { const { results } = homestead.records.list('receipts', { max_page_size: 100 }); \
                   return results.reduce((s, r) => s + r.total.amount, 0); }";
    let files =
        json!({"manifest.json": manifest, "total.js": handler, "index.html": "<h1>Spending</h1>"});
    let (err, installed) = tool(
        &hub,
        &agent,
        "sandbox_install",
        json!({"sandbox": sandbox, "files": files}),
    )
    .await;
    assert!(!err, "{installed}");
    let preview = installed["preview_url"].as_str().unwrap();
    assert!(preview.starts_with(&format!("http://spend--{sandbox}.apps.")));
    // The link is signed in, and the page's calls go to the sandbox.
    let page_token = fragment_token(preview);
    assert!(page_token.starts_with("hsp_"));
    let r = hub
        .call(
            "GET",
            &format!("/sandboxes/{sandbox}/v1/receipts"),
            Some(&page_token),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call("GET", "/v1/receipts", Some(&page_token), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "not on the real Homestead"
    );

    let (err, run) = tool(
        &hub,
        &agent,
        "sandbox_run_handler",
        json!({"sandbox": sandbox, "app": "spend", "handler": "total"}),
    )
    .await;
    assert!(!err, "{run}");
    assert_eq!(run["status"], "succeeded", "{run}");
    let total = run["result"].as_f64().unwrap();
    assert!(
        (total - 932.7).abs() < 0.01,
        "all eight sample receipts: {run}"
    );

    let (_, call) = tool(&hub, &agent, "sandbox_call", json!({"sandbox": sandbox, "method": "GET", "path": "receipts?filter=merchant%20%3D%3D%20%22Costco%22"})).await;
    assert_eq!(call["body"]["results"].as_array().unwrap().len(), 2);

    // Members see every receipt; a guest sees none.
    let (_, maya) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/maya"}),
    )
    .await;
    assert_eq!(maya["status"], 200, "{maya}");
    assert_eq!(
        maya["body"]["results"].as_array().unwrap().len(),
        8,
        "{maya}"
    );
    let (_, sam) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/sam"}),
    )
    .await;
    assert_eq!(sam["body"]["results"].as_array().unwrap().len(), 8, "{sam}");
    let (_, guest) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({"sandbox": sandbox, "method": "GET", "path": "receipts", "as": "people/june"}),
    )
    .await;
    assert_eq!(guest["status"], 403, "{guest}");
    // Headers pass through, so an agent can test If-Match.
    let first = call["body"]["results"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, stale) = tool(
        &hub,
        &agent,
        "sandbox_call",
        json!({
        "sandbox": sandbox, "method": "PATCH", "path": first,
        "body": {"notes": "x"}, "headers": {"If-Match": "\"r99\""}}),
    )
    .await;
    assert_eq!(stale["status"], 412, "{stale}");

    let (err, page) = tool(
        &hub,
        &agent,
        "sandbox_preview",
        json!({"sandbox": sandbox, "app": "spend"}),
    )
    .await;
    assert!(!err, "{page}");
    assert_eq!(page["content"], "<h1>Spending</h1>");
    assert!(page["url"]
        .as_str()
        .unwrap()
        .contains("#homestead_token=hsp_"));

    let (err, check) = tool(&hub, &agent, "validate_app", json!({"files": files})).await;
    assert!(!err, "{check}");
    assert_eq!(check["permissions"][0], "Read receipts");

    let r = hub
        .call("GET", "/v1/apps/spend", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "sandbox install does not touch the real Homestead"
    );

    let reader = hub.app(&admin, "reader", &["receipts:read"]).await;
    let (err, msg) = tool(&hub, &reader, "create_sandbox", json!({})).await;
    assert!(err, "{msg}");
}

#[tokio::test]
async fn the_desktop_app_signs_in_locally_and_manages_the_homestead() {
    let hub = Hub::new(
        Store::open_in_memory().unwrap(),
        Config {
            origin: ORIGIN.into(),
            setup_code: Some(SETUP_CODE.into()),
            sandbox: None,
            local_key: Some("local-key-123".into()),
        },
    )
    .unwrap();
    let hub = TestHub(homestead_apps::router(hub));
    hub.call(
        "POST",
        "/v1/homestead:setup",
        None,
        &[],
        Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
    )
    .await;

    let sign_in = |peer: &str, key: &str, header: bool| {
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/sessions:localSignIn")
            .header("content-type", "application/json");
        if header {
            req = req.header("x-homestead-peer", "loopback");
        }
        let mut req = req
            .body(Body::from(
                json!({"key": key, "person": "people/alex"}).to_string(),
            ))
            .unwrap();
        let addr: std::net::SocketAddr = peer.parse().unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));
        req
    };
    let res = raw(&hub, sign_in("192.168.1.20:5000", "local-key-123", true)).await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "a spoofed peer header is stripped"
    );
    let res = raw(&hub, sign_in("127.0.0.1:5000", "wrong", false)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = raw(&hub, sign_in("127.0.0.1:5000", "local-key-123", false)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("set-cookie").is_some());
    let body: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let admin = body["token"].as_str().unwrap().to_string();
    hub.register_types(&admin, &["receipts"]).await;

    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"display_name": "The Ellises", "remote_access": "tailscale"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["display_name"], "The Ellises");
    assert_eq!(r.body["remote_access"], "tailscale");
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"remote_access": "carrier-pigeon"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({"remote_access": "relay"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "the front door needs settings first"
    );
    let fp = "a".repeat(64);
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "www", "fingerprint": fp}})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "reserved name");
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "ellis"}})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "fingerprint required");
    let r = hub
        .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(json!({"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "ellis", "fingerprint": fp}})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["front_door"]["origin"],
        "https://ellis.front.example"
    );
    assert_eq!(r.body["front_door"]["fingerprint"], fp);
    assert_eq!(
        r.body["front_door"]["status"]["state"], "off",
        "until the hub restarts"
    );

    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;
    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["collections"]["receipts"], 1);
    assert_eq!(r.body["collections"]["people"], 1);
    let member = hub.person(&admin, "maya", "member").await;
    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&member), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&member),
            &[],
            Some(json!({"display_name": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

async fn page_token(hub: &TestHub, app: &str, session: &str) -> String {
    let req = Request::builder()
        .uri(format!(
            "/v1/apps/{app}:authorizePage?return_to=/index.html"
        ))
        .header("cookie", format!("hs_session={session}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    fragment_token(res.headers()["location"].to_str().unwrap())
}

#[tokio::test]
async fn apps_get_tasks_state_and_page_runs() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["tasks"]).await;
    let handler = r#"
        function run(event) {
          const n = (homestead.state.get().runs || 0) + 1;
          homestead.state.update({ runs: n });
          const { results } = homestead.records.list("tasks", { filter: 'done == false', order_by: "title" });
          return { runs: n, open: results.map((t) => t.title), person: event.person || null };
        }
    "#;
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(bundle(
                "chores",
                "1.0.0",
                json!({"permissions": ["tasks:extend", "blobs:read"], "pages": {"entry": "index.html"},
                       "handlers": [{"id": "open", "file": "open.js", "from_pages": true}]}),
                &[("open.js", handler), ("index.html", "<h1>Chores</h1>")],
            )),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    let summary: Vec<&str> = preview.body["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        summary,
        [
            "Read tasks and add notes of its own to them",
            "Read files",
            "Keep its own fields on records (chores)",
            "Let people run \"open\" from its pages",
        ]
    );
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:extend", "blobs:read"], "pages": {"entry": "index.html"},
                   "handlers": [{"id": "open", "file": "open.js", "from_pages": true}]}),
            &[("open.js", handler), ("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Tasks are a core type.
    for (id, title, owner) in [
        ("milk", "Milk", "household"),
        ("call", "Call the bank", "household"),
    ] {
        hub.call(
            "POST",
            &format!("/v1/tasks?id={id}"),
            Some(&admin),
            &[],
            Some(json!({"title": title, "list": "Groceries", "done": false, "owner": owner})),
        )
        .await;
    }
    let maya = hub.person(&admin, "maya", "member").await;

    // `extend` lets an app add its own fields, nothing more.
    let app = hub
        .call(
            "POST",
            "/v1/apps/chores:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    let app = app.body["token"].as_str().unwrap().to_string();
    let r = hub
        .call(
            "PATCH",
            "/v1/tasks/milk",
            Some(&app),
            &[],
            Some(json!({"ext": {"chores": {"points": 2}}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call(
            "PATCH",
            "/v1/tasks/milk",
            Some(&app),
            &[],
            Some(json!({"done": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = hub
        .call(
            "POST",
            "/v1/tasks",
            Some(&app),
            &[],
            Some(json!({"title": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // A page runs a from_pages handler for the person signed in.
    let page = page_token(&hub, "chores", &maya).await;
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&page),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["result"],
        json!({"runs": 1, "open": ["Call the bank", "Milk"], "person": "people/maya"})
    );
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&maya),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "members can't call it directly"
    );

    // State is shared between pages and handlers.
    let r = hub
        .call("GET", "/v1/apps/chores/state", Some(&page), &[], None)
        .await;
    assert_eq!(r.body["values"], json!({"runs": 1}));
    let r = hub
        .call(
            "PATCH",
            "/v1/apps/chores/state",
            Some(&page),
            &[],
            Some(json!({"values": {"theme": "green"}})),
        )
        .await;
    assert_eq!(r.body["values"], json!({"runs": 1, "theme": "green"}));
    let r = hub
        .call("GET", "/v1/apps/chores/state", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Without a page, the app sees the same household tasks.
    let r = hub
        .call(
            "POST",
            "/v1/apps/chores:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "open"})),
        )
        .await;
    assert_eq!(r.body["result"]["open"], json!(["Call the bank", "Milk"]));
}

#[tokio::test]
async fn failing_triggers_retry_once() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    install(
        &hub,
        &admin,
        bundle(
            "flaky",
            "1.0.0",
            json!({"permissions": ["receipts:read"], "extensions": [],
                   "handlers": [{"id": "boom", "file": "boom.js", "triggers": [{"collection": "receipts", "on": ["create"]}]}]}),
            &[("boom.js", "function run(event) { throw new Error('the tax API is down'); }")],
        ),
    )
    .await;
    hub.call("POST", "/v1/receipts", Some(&admin), &[], Some(costco()))
        .await;
    let mut runs = Vec::new();
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let r = hub
            .call("GET", "/v1/apps/flaky/runs", Some(&admin), &[], None)
            .await;
        runs = r.body["results"].as_array().cloned().unwrap_or_default();
        if runs.len() >= 2 {
            break;
        }
    }
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|r| r["status"] == "failed"), "{runs:?}");
    assert!(
        runs[0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("the tax API is down"),
        "{runs:?}"
    );
}

#[tokio::test]
async fn the_console_is_served_at_the_root_but_not_on_app_origins() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    for (host, path, want) in [
        ("localhost:8787", "/", "<title>Your Homestead</title>"),
        ("localhost:8787", "/console/app.js", "Your Homestead"),
        ("chores.apps.localhost:8787", "/", "<h1>Chores</h1>"),
    ] {
        let req = Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap();
        let res = raw(&hub, req).await;
        assert_eq!(res.status(), StatusCode::OK, "{host}{path}");
        if host == "localhost:8787" {
            let csp = res.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .to_string();
            assert!(csp.contains("script-src 'self'"), "{csp}");
        }
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(
            String::from_utf8_lossy(&body).contains(want),
            "{host}{path}"
        );
    }
    let req = Request::builder()
        .uri("/console/nope.js")
        .header("host", "localhost:8787")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn recovery_keys_backups_and_moving_to_a_new_computer() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let member = hub.person(&admin, "maya", "member").await;

    let r = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(
        r.status,
        StatusCode::PRECONDITION_FAILED,
        "a backup needs a recovery key: {}",
        r.body
    );
    let r = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&member),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.body["recovery_key"].as_str().unwrap().to_string();

    // Lost every device: the recovery key signs the admin back in.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:recover",
            None,
            &[],
            Some(json!({"recovery_key": "WRONG-WRONG"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/sessions:recover",
            None,
            &[],
            Some(json!({"recovery_key": key.to_lowercase()})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let recovered = r.body["token"].as_str().unwrap().to_string();
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&recovered), &[], None)
        .await;
    assert_eq!(r.body["principal"], "people/alex");

    let r = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let name = r.body["name"].as_str().unwrap().to_string();
    let r = hub
        .call("GET", "/v1/backups", Some(&admin), &[], None)
        .await;
    assert_eq!(r.body["results"][0]["name"], name.as_str());
    let req = Request::builder()
        .uri(format!("/v1/backups/{name}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let backup = res.into_body().collect().await.unwrap().to_bytes();
    assert!(backup.starts_with(b"HSBK1\n"));
    let req = Request::builder()
        .uri("/v1/backups/..%2Fhome.db:download")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    // Encoded path traversal is rejected at the perimeter (400) before reaching route handlers.
    assert_eq!(raw(&hub, req).await.status(), StatusCode::BAD_REQUEST);

    // A new computer, not set up yet.
    let fresh = TestHub::new();
    let restore = |code: &str, key: &str| {
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", code)
            .header("x-recovery-key", key)
            .body(Body::from(backup.clone()))
            .unwrap()
    };
    assert_eq!(
        raw(&fresh, restore("nope", &key)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        raw(&fresh, restore(SETUP_CODE, "AAAA-BBBB")).await.status(),
        StatusCode::FORBIDDEN
    );
    let res = raw(&fresh, restore(SETUP_CODE, &key)).await;
    assert_eq!(res.status(), StatusCode::OK);
    // Everything came along, sign-ins included.
    let r = fresh
        .call("GET", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = fresh.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.body["setup_complete"], true);
    assert_eq!(
        raw(&fresh, restore(SETUP_CODE, &key)).await.status(),
        StatusCode::PRECONDITION_FAILED,
        "only once"
    );
}

#[tokio::test]
async fn native_apps_sync_from_the_change_feed() {
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts", "places"]).await;
    let app = hub.app(&admin, "phone", &["receipts:read"]).await;
    let start = hub.call("GET", "/v1/changes", Some(&app), &[], None).await;
    let cursor = start.body["next_cursor"].as_str().unwrap().to_string();

    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let mut mine = costco();
    mine["owner"] = "people/alex".into();
    hub.call("POST", "/v1/receipts?id=r2", Some(&admin), &[], Some(mine))
        .await;
    hub.call(
        "POST",
        "/v1/places?id=p1",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Home"})),
    )
    .await;

    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let results = r.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "household receipts only: {}", r.body);
    assert_eq!(results[0]["op"], "upsert");
    assert_eq!(results[0]["path"], "receipts/r1");
    let cursor = r.body["next_cursor"].as_str().unwrap().to_string();

    // Deleted: the app should drop it.
    hub.call("DELETE", "/v1/receipts/r1", Some(&admin), &[], None)
        .await;
    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["op"], "remove", "{}", r.body);
    let cursor = r.body["next_cursor"].as_str().unwrap().to_string();

    // Waiting picks up a change made meanwhile.
    let h2 = TestHub(hub.0.clone());
    let a2 = admin.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        h2.call("POST", "/v1/receipts?id=r3", Some(&a2), &[], Some(costco()))
            .await;
    });
    let r = hub
        .call(
            "GET",
            &format!("/v1/changes?since={cursor}&wait=5"),
            Some(&app),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["path"], "receipts/r3", "{}", r.body);

    // The access log shows what the app read.
    let r = hub
        .call("GET", "/v1/access-log", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    hub.call("GET", "/v1/receipts", Some(&app), &[], None).await;
    let r = hub
        .call(
            "GET",
            "/v1/access-log?principal=apps/phone",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["results"][0]["collection"], "receipts", "{}", r.body);
    assert_eq!(r.body["results"][0]["reads"], 1);
}

#[tokio::test]
async fn behind_cloudflare_apps_use_flat_names() {
    let hub = TestHub::with("https://ellis.example.com", true);
    let r = hub
        .call("POST", "/v1/homestead:setup", None, &[],
            Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})))
        .await;
    let admin = r.body["token"].as_str().unwrap().to_string();
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({"permissions": ["tasks:read"], "pages": {"entry": "index.html"}}),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    let get = |host: &str, path: &str| {
        Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap()
    };
    let res = raw(&hub, get("chores--ellis.example.com", "/index.html")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("Chores"));

    // Sign-in sends the page back to its flat origin.
    let session = hub
        .call(
            "POST",
            "/v1/apps/chores:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(session.status, StatusCode::OK);
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("host", "ellis.example.com")
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    let location = res
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    assert!(
        location.starts_with("https://chores--ellis.example.com/index.html#"),
        "{location}"
    );

    // Sandboxes hand out flat preview names too.
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap();
    assert_eq!(
        r.body["preview_origin"],
        format!("https://<app>--{sid}--ellis.example.com")
    );
}

/// A bundle from one of the example apps in `examples/`.
fn example(name: &str) -> Value {
    use base64::Engine;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    let mut files = serde_json::Map::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                files.insert(
                    rel,
                    base64::engine::general_purpose::STANDARD
                        .encode(std::fs::read(&p).unwrap())
                        .into(),
                );
            }
        }
    }
    json!({"files": files})
}

#[tokio::test]
async fn the_example_apps_install_and_work_on_sample_data() {
    let (hub, admin) = TestHub::set_up().await;

    // A brand-new Homestead starts with only the built-in `people` primitive.
    let initial_types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(initial_types.status, StatusCode::OK, "{}", initial_types.body);
    let initial_names: Vec<&str> = initial_types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(initial_names, vec!["people"]);

    // Starter apps declare their own schemas and pass steward review
    // cleanly with zero warnings on a fresh Homestead.
    for name in ["grocery-list", "recipes"] {
        let r = hub
            .call(
                "POST",
                "/v1/apps:previewInstall",
                Some(&admin),
                &[],
                Some(example(name)),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{name}: {}", r.body);
        let warnings: Vec<&Value> = r.body["review"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["level"] == "warning")
            .collect();
        assert!(
            warnings.is_empty(),
            "{name} should pass the steward's review: {warnings:?}"
        );
        let r = hub
            .call(
                "POST",
                "/v1/apps:install",
                Some(&admin),
                &[],
                Some(example(name)),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{name}: {}", r.body);
    }

    // Installing the starter apps dynamically created all of their collections.
    let after_types = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(after_types.status, StatusCode::OK, "{}", after_types.body);
    let type_names: Vec<&str> = after_types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in ["people", "grocery_items", "recipes"] {
        assert!(
            type_names.contains(&expected),
            "expected dynamically registered collection {expected}, got {type_names:?}"
        );
    }

    // Admin app detail exposes declared collections & schema_version, and
    // bindings list exposes active collection connections.
    let app_detail = hub
        .call("GET", "/v1/apps/grocery-list", Some(&admin), &[], None)
        .await;
    assert_eq!(app_detail.status, StatusCode::OK, "{}", app_detail.body);
    assert_eq!(app_detail.body["schema_version"], 1);
    assert_eq!(app_detail.body["collections"][0]["name"], "grocery_items");

    // Create a sandbox copying the installed apps and seeding sample data into
    // their dynamically created collections.
    let r = hub
        .call("POST", "/v1/sandboxes", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sid = r.body["id"].as_str().unwrap().to_string();
    let sb = r.body["token"].as_str().unwrap().to_string();
    let base = format!("/sandboxes/{sid}/v1");

    // Grocery List's page is served (using /_homestead/ui.css), and its
    // grocery_items records flow through CRUD and the /v1/changes live feed.
    let req = Request::builder()
        .uri("/index.html")
        .header("host", format!("grocery-list--{sid}.apps.localhost:8787"))
        .body(Body::empty())
        .unwrap();
    let page_res = raw(&hub, req).await;
    assert_eq!(page_res.status(), StatusCode::OK);
    let page_html = String::from_utf8(
        axum::body::to_bytes(page_res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(page_html.contains("/_homestead/ui.css"));

    let cursor_before = hub
        .call("GET", &format!("{base}/changes"), Some(&sb), &[], None)
        .await
        .body["next_cursor"]
        .as_str()
        .unwrap()
        .to_string();
    let created = hub
        .call(
            "POST",
            &format!("{base}/grocery_items"),
            Some(&sb),
            &[],
            Some(json!({"item": "Oat milk", "aisle": "Dairy", "quantity": "1 carton", "checked": false})),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let feed = hub
        .call(
            "GET",
            &format!("{base}/changes?since={cursor_before}"),
            Some(&sb),
            &[],
            None,
        )
        .await;
    assert_eq!(feed.status, StatusCode::OK, "{}", feed.body);
    assert!(
        feed.body["results"].as_array().unwrap().iter().any(|c| {
            c["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("grocery_items/"))
                && c["record"]["item"] == "Oat milk"
        }),
        "expected grocery_items change in feed: {}",
        feed.body
    );
}

#[tokio::test]
async fn agents_get_the_guide_examples_resources_and_prompts() {
    let (hub, admin) = TestHub::set_up().await;
    let agent = hub
        .app(&admin, "claude", &["schema:read", "sandboxes:write"])
        .await;

    let init = mcp(
        &hub,
        &agent,
        "initialize",
        json!({"protocolVersion": "2025-06-18"}),
    )
    .await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("read_docs") && instructions.contains("get_example"),
        "{instructions}"
    );
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    let (err, guide) = tool(&hub, &agent, "read_docs", json!({})).await;
    assert!(!err);
    assert!(guide.as_str().unwrap().contains("Before you deploy"));
    let (_, reference) = tool(&hub, &agent, "read_docs", json!({"topic": "reference"})).await;
    assert!(reference.as_str().unwrap().contains("## Manifest"));

    let (_, list) = tool(&hub, &agent, "get_example", json!({})).await;
    assert_eq!(
        list["examples"],
        json!([
            "documents",
            "grocery-list",
            "people",
            "receipts",
            "recipes"
        ])
    );
    let (_, ex) = tool(
        &hub,
        &agent,
        "get_example",
        json!({"name": "grocery-list"}),
    )
    .await;
    assert!(ex["files"]["manifest.json"]
        .as_str()
        .unwrap()
        .contains("\"grocery-list\""));
    assert!(ex["files"]["handlers/categorize.js"].is_string());

    let res = mcp(&hub, &agent, "resources/list", json!({})).await;
    let uris: Vec<&str> = res["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"homestead://docs/guide"));
    assert!(uris.contains(&"homestead://examples/grocery-list/handlers/categorize.js"));
    let read = mcp(
        &hub,
        &agent,
        "resources/read",
        json!({"uri": "homestead://examples/grocery-list/handlers/categorize.js"}),
    )
    .await;
    assert!(read["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("AISLES"));
    let missing = mcp(
        &hub,
        &agent,
        "resources/read",
        json!({"uri": "homestead://examples/../../etc/passwd"}),
    )
    .await;
    assert!(missing["error"].is_object());

    let prompts = mcp(&hub, &agent, "prompts/list", json!({})).await;
    assert_eq!(prompts["result"]["prompts"][0]["name"], "build_app");
    let p = mcp(
        &hub,
        &agent,
        "prompts/get",
        json!({"name": "build_app", "arguments": {"idea": "a chore chart"}}),
    )
    .await;
    assert!(p["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("a chore chart"));
}

#[test]
fn the_built_in_examples_match_the_examples_folder() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut on_disk = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                on_disk.push(
                    p.strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    on_disk.sort();
    let mut built_in: Vec<String> = homestead_apps::examples::EXAMPLES
        .iter()
        .map(|(a, p, _)| format!("{a}/{p}"))
        .collect();
    built_in.sort();
    assert_eq!(
        built_in, on_disk,
        "regenerate crates/hub/src/examples.rs after changing examples/"
    );
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| {
            let enc: String = v
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect();
            format!("{k}={enc}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_form(hub: &TestHub, path: &str, body: String) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let res = raw(hub, req).await;
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn agents_connect_by_signing_in_with_oauth() {
    use base64::Engine;
    use sha2::Digest;
    let (hub, admin) = TestHub::set_up().await;
    hub.register_types(&admin, &["receipts"]).await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;
    let get = |path: &str, host: &str| {
        Request::builder()
            .uri(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap()
    };

    // An MCP client with no token is told where to sign in.
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "localhost:8787")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        ))
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let challenge = res.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        challenge,
        "Bearer resource_metadata=\"http://localhost:8787/.well-known/oauth-protected-resource/mcp\", scope=\"build\""
    );

    let res = raw(
        &hub,
        get(
            "/.well-known/oauth-protected-resource/mcp",
            "localhost:8787",
        ),
    )
    .await;
    let prm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(prm["resource"], "http://localhost:8787/mcp");
    assert_eq!(
        prm["authorization_servers"],
        json!(["http://localhost:8787"])
    );
    let res = raw(
        &hub,
        get("/.well-known/oauth-authorization-server", "localhost:8787"),
    )
    .await;
    let asm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(asm["issuer"], "http://localhost:8787");
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));

    // Registration refuses redirects that aren't this computer or HTTPS.
    let r = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({"client_name": "Evil", "redirect_uris": ["http://evil.example/cb"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let redirect = "http://127.0.0.1:43123/callback";
    let r = hub
        .call(
            "POST",
            "/oauth/register",
            None,
            &[],
            Some(json!({"client_name": "Claude Code", "redirect_uris": [redirect]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let client = r.body["client_id"].as_str().unwrap().to_string();

    let verifier = "v".repeat(64);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let authorize = |client: &str, redirect: &str| {
        format!(
            "/oauth/authorize?response_type=code&client_id={client}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256&state=xyz&scope=build&resource={}",
            redirect.replace(':', "%3A").replace('/', "%2F"),
            "http%3A%2F%2Flocalhost%3A8787%2Fmcp"
        )
    };
    // A mismatched redirect never gets sent anywhere.
    let res = raw(
        &hub,
        get(
            &authorize(&client, "http://127.0.0.1:1/other"),
            "localhost:8787",
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = raw(&hub, get(&authorize(&client, redirect), "localhost:8787")).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    let request = location
        .strip_prefix("http://localhost:8787/#/authorize/")
        .unwrap()
        .to_string();

    // The approval page: guests can't, members can.
    let r = hub
        .call(
            "GET",
            &format!("/v1/oauth-requests/{request}"),
            Some(&maya),
            &[],
            None,
        )
        .await;
    assert_eq!(r.body["client_name"], "Claude Code");
    assert_eq!(r.body["redirect_host"], "this computer");
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{request}:approve"),
            Some(&june),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            &format!("/v1/oauth-requests/{request}:approve"),
            Some(&maya),
            &[],
            Some(json!({"read": ["receipts"], "read_seconds": 3600})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let back = r.body["redirect_uri"].as_str().unwrap().to_string();
    assert!(back.starts_with(&format!("{redirect}?code=hsc_")), "{back}");
    assert!(
        back.contains("&iss=http%3A%2F%2Flocalhost%3A8787") && back.ends_with("&state=xyz"),
        "{back}"
    );
    let code = back
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();

    let (status, tokens) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &client),
            ("redirect_uri", redirect),
            ("code_verifier", &verifier),
            ("resource", "http://localhost:8787/mcp"),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["expires_in"], 3600);
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();

    // It builds, and for now it may read household receipts, nothing else.
    let (err, _) = tool(&hub, &access, "describe_homestead", json!({})).await;
    assert!(!err);
    hub.call(
        "POST",
        "/v1/receipts?id=r1",
        Some(&admin),
        &[],
        Some(costco()),
    )
    .await;
    let r = hub
        .call("GET", "/v1/receipts", Some(&access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = hub
        .call("GET", "/v1/events", Some(&access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&access),
            &[],
            Some(example("grocery-list")),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "agents only propose");

    // Refreshing rotates the refresh token; the old one ends the connection.
    let (status, again) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_ne!(again["refresh_token"], tokens["refresh_token"]);

    // Maya sees her agent; an admin sees everyone's and can disconnect it.
    let r = hub
        .call("GET", "/v1/agent-connections", Some(&maya), &[], None)
        .await;
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1, "{}", r.body);
    assert_eq!(r.body["results"][0]["client_name"], "Claude Code");
    let path = r.body["results"][0]["path"].as_str().unwrap().to_string();
    let r = hub
        .call("DELETE", &format!("/v1/{path}"), Some(&june), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("DELETE", &format!("/v1/{path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let new_access = again["access_token"].as_str().unwrap();
    let r = hub
        .call("GET", "/v1/receipts", Some(new_access), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let (status, _) = post_form(
        &hub,
        "/oauth/token",
        form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", again["refresh_token"].as_str().unwrap()),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Through the front door, addresses are the Homestead's own.
    let mut fd_req = get(
        "/.well-known/oauth-authorization-server",
        "ellis.example.com",
    );
    fd_req
        .extensions_mut()
        .insert(homestead_apps::frontdoor::FrontDoorClient(
            "203.0.113.10".into(),
        ));
    let res = raw(&hub, fd_req).await;
    let asm: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(asm["issuer"], ORIGIN);
}

#[tokio::test]
async fn invites_include_qr_svg_and_starter_apps_install_in_one_click() {
    let (hub, admin) = TestHub::set_up().await;
    let _ = hub.person(&admin, "june", "member").await;

    // Invites return a scannable QR SVG directly.
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body["qr_svg"].as_str().unwrap_or("").contains("<svg"),
        "{}",
        r.body
    );
    assert_eq!(r.body["phones_can_reach"], false);

    // Built-in starter apps can be listed and installed in one click.
    let r = hub
        .call("GET", "/v1/examples", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let examples = r.body["results"].as_array().unwrap();
    assert!(examples.len() >= 2);
    assert!(examples
        .iter()
        .any(|e| e["id"] == "grocery-list" && e["installed"] == false));

    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "grocery-list"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "grocery-list");

    let r = hub
        .call("GET", "/v1/examples", Some(&admin), &[], None)
        .await;
    assert!(r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == "grocery-list" && e["installed"] == true));
}

#[tokio::test]
async fn members_discover_installed_apps_and_urls_respect_flat_hosts() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;

    // 1. Page app with description.
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "description": "Weekly household chores",
                "permissions": ["receipts:read"],
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // 2. Headless (handler-only) app without pages.
    install(
        &hub,
        &admin,
        bundle(
            "worker",
            "1.0.0",
            json!({
                "display_name": "Background Worker",
                "permissions": ["receipts:read"],
                "handlers": [{"id": "run", "file": "run.js"}],
            }),
            &[("run.js", "function run() { return {}; }")],
        ),
    )
    .await;

    // 3. Token-only app.
    hub.call(
        "POST",
        "/v1/apps?id=script",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Backup Script", "scopes": ["receipts:read"]})),
    )
    .await;

    // Admins see every app with hub-computed launch metadata.
    let r = hub.call("GET", "/v1/apps", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let results = r.body["results"].as_array().unwrap();
    let chores = results.iter().find(|a| a["id"] == "chores").unwrap();
    assert_eq!(chores["has_pages"], true);
    assert_eq!(chores["url"], "http://chores.apps.localhost:8787/");
    assert_eq!(chores["description"], "Weekly household chores");
    let worker = results.iter().find(|a| a["id"] == "worker").unwrap();
    assert_eq!(worker["has_pages"], false);
    assert!(worker.get("url").is_none());
    let script = results.iter().find(|a| a["id"] == "script").unwrap();
    assert_eq!(script["has_pages"], false);
    assert!(script.get("url").is_none());

    // Single-app GET for admins includes the same launch metadata.
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["has_pages"], true);
    assert_eq!(r.body["url"], "http://chores.apps.localhost:8787/");
    assert_eq!(r.body["description"], "Weekly household chores");

    // Members see installed apps with pages (and no admin-only fields).
    let r = hub.call("GET", "/v1/apps", Some(&maya), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let member_apps = r.body["results"].as_array().unwrap();
    assert_eq!(member_apps.len(), 1, "{}", r.body);
    assert_eq!(member_apps[0]["id"], "chores");
    assert_eq!(member_apps[0]["display_name"], "Chores");
    assert_eq!(member_apps[0]["description"], "Weekly household chores");
    assert_eq!(member_apps[0]["has_pages"], true);
    assert_eq!(member_apps[0]["url"], "http://chores.apps.localhost:8787/");
    assert!(member_apps[0].get("scopes").is_none());

    // Admin detail routes remain admin-only; guests cannot list apps.
    let r = hub
        .call("GET", "/v1/apps/chores", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub.call("GET", "/v1/apps", Some(&june), &[], None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Flat app hosts (Cloudflare / shared relay style) compute `--` URLs.
    let flat_hub = TestHub::with("https://ellis.example.com", true);
    let r = flat_hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let flat_admin = r.body["token"].as_str().unwrap().to_string();
    install(
        &flat_hub,
        &flat_admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let r = flat_hub
        .call("GET", "/v1/apps/chores", Some(&flat_admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["url"], "https://chores--ellis.example.com/");
}

#[tokio::test]
async fn guests_and_members_discover_their_active_shares_only() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let june = hub.person(&admin, "june", "guest").await;

    // sessions/current includes display_name for greeting people in the console.
    let r = hub
        .call("GET", "/v1/sessions/current", Some(&june), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["display_name"], "june");

    let handler = r#"
        function run(event) {
          const s1 = homestead.surfaces.publish("weekly", {
            people: ["people/june", "people/maya"],
            data: { secret: "family-photos" },
          });
          const s2 = homestead.surfaces.publish("weekly", {
            people: ["people/maya"],
            data: { secret: "maya-only" },
          });
          const s3 = homestead.surfaces.publish("weekly", {
            people: ["people/june"],
            data: { secret: "to-revoke" },
          });
          return { s1: s1.id, s2: s2.id, s3: s3.id };
        }
    "#;
    install(
        &hub,
        &admin,
        bundle(
            "digest",
            "1.0.0",
            json!({
                "display_name": "Photo Digest",
                "handlers": [{"id": "pub", "file": "pub.js"}],
                "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}],
            }),
            &[("pub.js", handler), ("weekly.html", "<h1>Photos</h1>")],
        ),
    )
    .await;

    let run = hub
        .call(
            "POST",
            "/v1/apps/digest:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "pub"})),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    let s1 = run.body["result"]["s1"].as_str().unwrap().to_string();
    let s3 = run.body["result"]["s3"].as_str().unwrap().to_string();

    // Revoke s3 so June should no longer see it.
    let r = hub
        .call("DELETE", &format!("/v1/shares/{s3}"), Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // Guest sees only her active share with display metadata, without other recipients or snapshot data.
    let r = hub.call("GET", "/v1/shares", Some(&june), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let june_shares = r.body["results"].as_array().unwrap();
    assert_eq!(june_shares.len(), 1, "{}", r.body);
    assert_eq!(june_shares[0]["id"], s1);
    assert_eq!(june_shares[0]["display_name"], "This week's photos");
    assert_eq!(june_shares[0]["app_display_name"], "Photo Digest");
    assert_eq!(
        june_shares[0]["open_link"],
        format!("{ORIGIN}/v1/shares/{s1}:open")
    );
    assert!(june_shares[0].get("people").is_none());
    assert!(june_shares[0].get("data").is_none());

    // Guest cannot query someone else's shares.
    let r = hub
        .call(
            "GET",
            "/v1/shares?person=people/maya",
            Some(&june),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Member sees both shares open to her.
    let r = hub.call("GET", "/v1/shares", Some(&maya), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn unauthenticated_app_and_share_links_redirect_to_signin() {
    let (hub, admin) = TestHub::set_up().await;
    let june = hub.person(&admin, "june", "guest").await;

    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Unauthenticated browser hitting :authorizePage bounces to /#/signin?next=...
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html%3Fv%3D1")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let loc = res.headers()["location"].to_str().unwrap();
    assert_eq!(
        loc,
        "/#/signin?next=%2Fv1%2Fapps%2Fchores%3AauthorizePage%3Freturn_to%3D%252Findex.html%253Fv%253D1"
    );

    // Unsafe return_to is still rejected before redirecting.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=//evil.example")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::BAD_REQUEST);

    // API clients asking for JSON still get 401.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::UNAUTHORIZED);

    // Guests cannot mint household app page tokens.
    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("cookie", format!("hs_session={june}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&hub, req).await.status(), StatusCode::FORBIDDEN);

    // Unauthenticated browser hitting shares/{id}:open bounces to /#/signin?next=...
    let req = Request::builder()
        .uri("/v1/shares/sh123:open")
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        res.headers()["location"].to_str().unwrap(),
        "/#/signin?next=%2Fv1%2Fshares%2Fsh123%3Aopen"
    );

    // Claiming a general invite lands on the Homestead home page instead of a dead end.
    let req = Request::builder()
        .uri("/i/inv123")
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("location.href = (base || \"\") + \"/\""), "{body}");
}

#[tokio::test]
async fn usernameless_discoverable_passkey_sign_in_works() {
    let (hub, setup_token) = TestHub::set_up().await;
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let origin = Url::parse(ORIGIN).unwrap();

    // Register Alex's passkey.
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:startPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"display_name": "iPhone"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let options: CreationChallengeResponse =
        serde_json::from_value(r.body["options"].clone()).unwrap();
    let user_handle = options.public_key.user.id.clone();
    let cred = authenticator
        .do_registration(origin.clone(), options)
        .unwrap();
    let cred_id = cred.id.clone();
    let r = hub
        .call(
            "POST",
            "/v1/people/alex:finishPasskeyRegistration",
            Some(&setup_token),
            &[],
            Some(json!({"ceremony_id": r.body["ceremony_id"], "credential": cred})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Start passkey sign-in WITHOUT providing a username / person field.
    let r = hub
        .call(
            "POST",
            "/v1/sessions:startPasskeySignIn",
            None,
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut options_json = r.body["options"].clone();
    let initial: RequestChallengeResponse = serde_json::from_value(options_json.clone()).unwrap();
    assert!(
        initial.public_key.allow_credentials.is_empty(),
        "discoverable sign-in must not require allowCredentials"
    );
    // SoftPasskey is a non-resident test mock: tell it which registered key
    // to sign the real discoverable challenge with, and include user_handle
    // just as a real browser/device passkey authenticator does.
    options_json["publicKey"]["allowCredentials"] = json!([{"type": "public-key", "id": cred_id}]);
    let options: RequestChallengeResponse = serde_json::from_value(options_json).unwrap();
    let mut assertion = authenticator.do_authentication(origin, options).unwrap();
    assertion.response.user_handle = Some(user_handle);
    let r = hub
        .call(
            "POST",
            "/v1/sessions:finishPasskeySignIn",
            None,
            &[],
            Some(json!({
                "ceremony_id": r.body["ceremony_id"],
                "credential": assertion,
                "device_name": "iPhone",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let session = r.body["token"].as_str().unwrap().to_string();

    let r = hub
        .call("GET", "/v1/sessions/current", Some(&session), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["principal"], "people/alex");
    assert_eq!(r.body["role"], "admin");
}

#[tokio::test]
async fn pwa_manifests_icons_and_service_worker_are_served_for_console_and_apps() {
    let (hub, admin) = TestHub::set_up().await;
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "description": "Weekly chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;

    // Hub console PWA manifest, icon, and service worker.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["name"], "Ellis Homestead");
    assert_eq!(manifest["display"], "standalone");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let icon = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(icon.contains("<svg") && icon.contains(">E<"), "{icon}");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/sw.js")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    // Installed app origin gets auto-generated PWA manifest, icon, and SDK home bar.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let app_manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(app_manifest["name"], "Chores");
    assert_eq!(app_manifest["description"], "Weekly chores");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let app_icon = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(app_icon.contains(">C<"), "{app_icon}");

    let res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/sdk.js")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let sdk = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sdk.contains("homestead-nav-bar"));

    // App origins serve the platform-controlled offline service worker and apple-touch-icon fallback.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/sw.js")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("service-worker-allowed")
            .and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let app_sw = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(app_sw.contains("homestead-app-shell-"));
    assert!(app_sw.contains("/v1/"));

    let res = raw(
        &hub,
        Request::builder()
            .uri("/apple-touch-icon.png")
            .header("host", "chores.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
}

#[tokio::test]
async fn home_wifi_lan_mode_computes_mdns_urls_qr_codes_and_tailscale_is_admin_only() {
    let hub_inner = Hub::new(
        Store::open_in_memory().unwrap(),
        Config {
            origin: ORIGIN.into(),
            setup_code: Some(SETUP_CODE.into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    hub_inner.set_lan_info(std::net::Ipv4Addr::new(192, 168, 1, 42), 8787);
    let hub = TestHub(homestead_apps::router(hub_inner));

    let r = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Ellis Homestead",
                "admin_id": "alex",
                "display_name": "Alex",
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let admin = r.body["token"].as_str().unwrap().to_string();
    let maya = hub.person(&admin, "maya", "member").await;

    // GET /v1/homestead advertises Home Wi-Fi mDNS origin, direct LAN IP origin, and LAN IP.
    let r = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["lan_origin"], "http://ellis-homestead.local:8787");
    assert_eq!(r.body["lan_ip_origin"], "http://192.168.1.42:8787");
    assert_eq!(r.body["lan_ip"], "192.168.1.42");

    // Invites and connectCode include scannable Home Wi-Fi QR codes (both .local and direct IP).
    let r = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/maya"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body["lan_invite_link"]
            .as_str()
            .unwrap_or("")
            .starts_with("http://ellis-homestead.local:8787/i/"),
        "{}",
        r.body
    );
    assert!(r.body["lan_qr_svg"].as_str().unwrap_or("").contains("<svg"));
    assert!(
        r.body["lan_ip_invite_link"]
            .as_str()
            .unwrap_or("")
            .starts_with("http://192.168.1.42:8787/i/"),
        "{}",
        r.body
    );
    assert!(r.body["lan_ip_qr_svg"]
        .as_str()
        .unwrap_or("")
        .contains("<svg"));

    let r = hub
        .call("GET", "/v1/homestead:connectCode", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["lan_url"], "http://ellis-homestead.local:8787");
    assert!(r.body["lan_svg"].as_str().unwrap_or("").contains("<svg"));
    assert_eq!(r.body["lan_ip_url"], "http://192.168.1.42:8787");
    assert!(r.body["lan_ip_svg"].as_str().unwrap_or("").contains("<svg"));

    // Over Home Wi-Fi `.local` host, apps get single-label flat mDNS origins.
    install(
        &hub,
        &admin,
        bundle(
            "chores",
            "1.0.0",
            json!({
                "display_name": "Chores",
                "pages": {"entry": "index.html"},
            }),
            &[("index.html", "<h1>Chores</h1>")],
        ),
    )
    .await;
    let r = hub
        .call(
            "GET",
            "/v1/apps",
            Some(&maya),
            &[("host", "ellis-homestead.local:8787")],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.body["results"][0]["url"],
        "http://chores--ellis-homestead.local:8787/"
    );

    let req = Request::builder()
        .uri("/v1/apps/chores:authorizePage?return_to=/index.html")
        .header("host", "ellis-homestead.local:8787")
        .header("cookie", format!("hs_session={maya}"))
        .body(Body::empty())
        .unwrap();
    let res = raw(&hub, req).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert!(
        res.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("http://chores--ellis-homestead.local:8787/index.html#homestead_token="),
        "{:?}",
        res.headers()["location"]
    );

    // Tailscale status endpoint is admin-only.
    let r = hub
        .call("GET", "/v1/homestead/tailscale", Some(&maya), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = hub
        .call("GET", "/v1/homestead/tailscale", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.get("installed").and_then(Value::as_bool).is_some());
}

#[tokio::test]
async fn fresh_homestead_types_only_lists_people_and_admin_registers_custom_collection() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Fresh Homestead starts with ONLY `people` in /v1/types.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let types = r.body["results"].as_array().unwrap();
    assert_eq!(types.len(), 1, "{types:?}");
    assert_eq!(types[0]["name"], "people");

    // Non-admin cannot register types.
    let recipe_spec = json!({
        "name": "recipes",
        "type_name": "recipe",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "author", "kind": "reference", "collection": "people"},
            {"name": "photo", "kind": "reference", "collection": "blobs"},
            {
                "name": "meta",
                "kind": "object",
                "fields": [
                    {"name": "cooked_time", "kind": "timestamp"},
                    {"name": "cost", "kind": "money"}
                ]
            },
            {
                "name": "ingredients",
                "kind": "array",
                "of": {
                    "kind": "object",
                    "fields": [
                        {"name": "item", "kind": "string", "required": true},
                        {"name": "quantity", "kind": "string"}
                    ]
                }
            }
        ]
    });
    let r = hub
        .call("POST", "/v1/types", Some(&maya), &[], Some(recipe_spec.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Reserved names (including every SERVICE_SCOPES entry, notably "schema") are rejected with 400.
    for reserved in [
        "people",
        "bindings",
        "apps",
        "blobs",
        "sandboxes",
        "proposals",
        "schema",
    ] {
        let r = hub
            .call(
                "POST",
                "/v1/types",
                Some(&admin),
                &[],
                Some(json!({"name": reserved, "type_name": "x", "fields": []})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{reserved}: {}", r.body);
    }

    // Service scopes like "schema" cannot use the record-only `:extend` access level.
    let r = hub
        .call(
            "POST",
            "/v1/apps",
            Some(&admin),
            &[],
            Some(json!({"display_name": "Bad Scope", "scopes": ["schema:extend"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Unknown top-level keys (e.g. typo "feilds") are rejected with 400.
    let r = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({"name": "notes", "feilds": [{"name": "body", "kind": "string"}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Admin registers custom `recipes` collection; `id_prefix` auto-derived as "re".
    let r = hub
        .call("POST", "/v1/types", Some(&admin), &[], Some(recipe_spec.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["name"], "recipes");
    assert_eq!(r.body["id_prefix"], "re");
    assert_eq!(r.body["description"], "Family recipes");

    // Duplicate registration returns 409 Conflict.
    let r = hub
        .call("POST", "/v1/types", Some(&admin), &[], Some(recipe_spec))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // GET /v1/types now returns `people` and `recipes`.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK);
    let names: Vec<&str> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["people", "recipes"]);

    // Full HTTP CRUD + nested timestamp normalization + CEL filter + ETag + delete/undelete + revisions + changes + stats.
    let blob_path = upload(&hub, &admin, b"chili-photo").await;
    let r = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Chili",
                "author": "people/alex",
                "photo": blob_path,
                "meta": {
                    "cooked_time": "2026-10-09T10:30:00-07:00",
                    "cost": {"amount": 24.50, "currency_code": "USD"}
                },
                "ingredients": [
                    {"item": "beans", "quantity": "2 cans"},
                    {"item": "tomatoes"}
                ]
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let recipe_id = r.body["id"].as_str().unwrap().to_string();
    assert!(recipe_id.starts_with("re"));
    assert_eq!(r.etag.as_deref(), Some("\"r1\""));
    assert_eq!(r.body["meta"]["cooked_time"], "2026-10-09T17:30:00Z");

    let r = hub
        .call(
            "GET",
            "/v1/recipes?filter=meta.cost.amount%20%3E%2020",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 1);

    let r = hub
        .call(
            "PATCH",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[("if-match", "\"r1\"")],
            Some(json!({"title": "Spicy Chili"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Spicy Chili");
    assert_eq!(r.etag.as_deref(), Some("\"r2\""));

    let r = hub
        .call(
            "DELETE",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[("if-match", "\"r2\"")],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = hub
        .call(
            "POST",
            &format!("/v1/recipes/{recipe_id}:undelete"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = hub
        .call(
            "GET",
            &format!("/v1/recipes/{recipe_id}/revisions"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["results"].as_array().unwrap().len(), 4);

    let r = hub
        .call("GET", "/v1/changes?since=0", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let expected_path = format!("recipes/{recipe_id}");
    assert!(
        r.body["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == expected_path),
        "{}",
        r.body
    );

    let r = hub
        .call("GET", "/v1/homestead/stats", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["collections"]["recipes"], 1);

    // Backup & restore preserves dynamic `recipes` schema and record.
    let key = hub
        .call(
            "POST",
            "/v1/homestead:createRecoveryKey",
            Some(&admin),
            &[],
            None,
        )
        .await
        .body["recovery_key"]
        .as_str()
        .unwrap()
        .to_string();
    let backup_info = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], None)
        .await;
    assert_eq!(backup_info.status, StatusCode::OK, "{}", backup_info.body);
    let backup_name = backup_info.body["name"].as_str().unwrap();
    let backup_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{backup_name}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(backup_res.status(), StatusCode::OK);
    let backup_bytes = backup_res.into_body().collect().await.unwrap().to_bytes();

    let fresh = TestHub::new();
    let restore_res = raw(
        &fresh,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(backup_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(restore_res.status(), StatusCode::OK);

    let r = fresh
        .call("GET", "/v1/types", Some(&admin), &[], None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let restored_names: Vec<&str> = r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(restored_names, ["people", "recipes"]);

    let r = fresh
        .call(
            "GET",
            &format!("/v1/recipes/{recipe_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Spicy Chili");
}

#[tokio::test]
async fn app_schema_manifests_preview_collision_resolution_and_uninstall() {
    let (hub, admin) = TestHub::set_up().await;

    let recipes_coll = json!({
        "name": "recipes",
        "type_name": "recipe",
        "id_prefix": "rp",
        "description": "Family recipes",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "servings", "kind": "number"},
            {"name": "author", "kind": "reference", "collection": "people"}
        ]
    });

    // App 1 declares `recipes`.
    let app1 = bundle(
        "recipe-book",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["recipes:write", "people:read"],
            "collections": [recipes_coll],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Recipes</h1>")],
    );

    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(app1.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["schema_version"], 1);
    assert_eq!(r.body["new_collections"], json!(["recipes"]));
    assert_eq!(r.body["overlapping_collections"], json!([]));
    assert_eq!(r.body["collections"][0]["status"], "create");
    assert_eq!(r.body["collections"][0]["default_target"], "recipes");

    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app1))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // `recipes` is now registered in /v1/types.
    let r = hub.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "recipes"));

    // App 2 also declares `recipes` (colliding!) plus `meal_plans` referencing `recipes`.
    let app2 = bundle(
        "meal-planner",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["recipes:write", "meal_plans:write"],
            "collections": [
                recipes_coll,
                {
                    "name": "meal_plans",
                    "type_name": "meal_plan",
                    "fields": [
                        {"name": "day", "kind": "string", "required": true},
                        {"name": "recipe", "kind": "reference", "collection": "recipes"}
                    ]
                }
            ],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Meals</h1>")],
    );

    let r = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(app2.clone()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["new_collections"], json!(["meal_plans"]));
    assert_eq!(r.body["overlapping_collections"], json!(["recipes"]));
    assert_eq!(r.body["collections"][0]["status"], "existing");
    assert_eq!(r.body["collections"][0]["existing_collection"], "recipes");
    assert_eq!(r.body["collections"][0]["default_target"], "recipes");
    assert_eq!(r.body["collections"][1]["status"], "create");

    // Installing App 2 shares `recipes` and registers `meal_plans`.
    let r = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app2))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Create a household recipe record with extension data from recipe-book and another app.
    let rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Sourdough",
                "servings": 6,
                "ext": {
                    "recipe_book": {"pinned": true},
                    "chef_notes": {"stars": 5}
                }
            })),
        )
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let rec_id = rec.body["id"].as_str().unwrap();

    // Uninstalling recipe-book with data: "delete" strips ext.recipe_book
    // while preserving the household `recipes` collection and record.
    let r = hub
        .call(
            "POST",
            "/v1/apps/recipe-book:uninstall",
            Some(&admin),
            &[],
            Some(json!({"data": "delete"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["records_cleaned"], 1);

    let r = hub
        .call(
            "GET",
            &format!("/v1/recipes/{rec_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["title"], "Sourdough");
    assert!(r.body["ext"].get("recipe_book").is_none());
    assert_eq!(r.body["ext"]["chef_notes"]["stars"], 5);
}

#[tokio::test]
async fn reactive_bridge_links_actor_and_trigger_loop_protection() {
    let (hub, admin) = TestHub::set_up().await;

    // Register dynamic collections: meal_plans, grocery_items, secrets, ping, pong.
    for spec in [
        json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "ingredients", "kind": "array", "of": {"kind": "string"}}
            ]
        }),
        json!({
            "name": "grocery_items",
            "type_name": "grocery_item",
            "fields": [
                {"name": "name", "kind": "string", "required": true},
                {"name": "done", "kind": "bool"}
            ]
        }),
        json!({
            "name": "secrets",
            "type_name": "secret",
            "fields": [
                {"name": "note", "kind": "string", "required": true}
            ]
        }),
        json!({
            "name": "pings",
            "type_name": "ping",
            "fields": [
                {"name": "hop", "kind": "number", "required": true}
            ]
        }),
        json!({
            "name": "pongs",
            "type_name": "pong",
            "fields": [
                {"name": "hop", "kind": "number", "required": true}
            ]
        }),
    ] {
        let r = hub
            .call("POST", "/v1/types", Some(&admin), &[], Some(spec))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    // 1. Install least-privilege reactive Bridge app: meal_plans:read + grocery_items:write.
    let bridge_js = r#"
        function run(event) {
          const wanted = event.record.ingredients || [];
          const existingLinks = homestead.links.list(event.path, {
            relation: "generates",
            direction: "from",
          });
          const byName = {};
          const keptPaths = {};
          for (const lk of existingLinks) {
            const item = homestead.records.get(lk.to_path);
            byName[item.name] = lk.to_path;
          }
          for (const ing of wanted) {
            if (byName[ing]) {
              keptPaths[byName[ing]] = true;
            } else {
              const created = homestead.records.create("grocery_items", { name: ing, done: false });
              homestead.links.create(event.path, "generates", created.path);
              keptPaths[created.path] = true;
            }
          }
          // Remove links & grocery items for removed ingredients.
          for (const lk of existingLinks) {
            if (!keptPaths[lk.to_path]) {
              homestead.links.delete(event.path, "generates", lk.to_path);
              homestead.records.delete(lk.to_path);
            }
          }
          const finalLinks = homestead.links.list(event.path, {
            relation: "generates",
            direction: "from",
          });
          return {
            actor: event.actor,
            type: event.type,
            link_count: finalLinks.length,
            all_visible_links: homestead.links.list(event.path),
          };
        }
    "#;
    let bridge = bundle(
        "meal-grocery-bridge",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "grocery_items:write"],
            "handlers": [{
                "id": "sync",
                "file": "sync.js",
                "triggers": [{"collection": "meal_plans", "on": ["create", "update"]}]
            }]
        }),
        &[("sync.js", bridge_js)],
    );
    install(&hub, &admin, bridge).await;

    // Create a meal plan -> Bridge creates 2 linked grocery_items.
    let meal = hub
        .call(
            "POST",
            "/v1/meal_plans?id=mp1",
            Some(&admin),
            &[],
            Some(json!({"title": "Tacos", "ingredients": ["Tortillas", "Salsa"]})),
        )
        .await;
    assert_eq!(meal.status, StatusCode::OK, "{}", meal.body);

    let mut run_count = 0usize;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let runs = hub
            .call(
                "GET",
                "/v1/apps/meal-grocery-bridge/runs",
                Some(&admin),
                &[],
                None,
            )
            .await;
        let list = runs.body["results"].as_array().unwrap();
        if !list.is_empty() {
            run_count = list.len();
            assert_eq!(list[0]["status"], "succeeded", "{}", list[0]);
            assert!(
                list[0]["result"]["actor"]
                    .as_str()
                    .unwrap()
                    .starts_with("people/"),
                "expected event.actor to be people/..., got: {}",
                list[0]["result"]
            );
            assert_eq!(list[0]["result"]["link_count"], 2);
            break;
        }
    }
    assert_eq!(run_count, 1);

    let items = hub
        .call("GET", "/v1/grocery_items", Some(&admin), &[], None)
        .await;
    assert_eq!(items.body["results"].as_array().unwrap().len(), 2);

    // Create a secret record and link it directly in Store; Bridge (no secrets:read) must NOT see it.
    hub.call(
        "POST",
        "/v1/secrets?id=sec1",
        Some(&admin),
        &[],
        Some(json!({"note": "private"})),
    )
    .await;
    let secret_linker = bundle(
        "secret-linker",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "secrets:write"],
            "handlers": [{"id": "link", "file": "link.js"}]
        }),
        &[(
            "link.js",
            r#"function run() { return homestead.links.create("meal_plans/mp1", "secret_ref", "secrets/sec1"); }"#,
        )],
    );
    install(&hub, &admin, secret_linker).await;
    let sl = hub
        .call(
            "POST",
            "/v1/apps/secret-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "link"})),
        )
        .await;
    assert_eq!(sl.status, StatusCode::OK, "{}", sl.body);
    assert_eq!(sl.body["status"], "succeeded", "{}", sl.body);

    // Update meal plan: keep "Salsa", drop "Tortillas", add "Avocado".
    let upd = hub
        .call(
            "PATCH",
            "/v1/meal_plans/mp1",
            Some(&admin),
            &[],
            Some(json!({"ingredients": ["Salsa", "Avocado"]})),
        )
        .await;
    assert_eq!(upd.status, StatusCode::OK, "{}", upd.body);

    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let runs = hub
            .call(
                "GET",
                "/v1/apps/meal-grocery-bridge/runs",
                Some(&admin),
                &[],
                None,
            )
            .await;
        let list = runs.body["results"].as_array().unwrap();
        if list.len() >= 2 {
            assert_eq!(list[0]["status"], "succeeded", "{}", list[0]);
            assert_eq!(list[0]["result"]["link_count"], 2);
            // Secret link must be filtered out of `all_visible_links`!
            let all_vis = list[0]["result"]["all_visible_links"].as_array().unwrap();
            assert_eq!(all_vis.len(), 2, "secret link must be hidden: {all_vis:?}");
            assert!(all_vis
                .iter()
                .all(|l| !l["to_path"].as_str().unwrap().starts_with("secrets/")));
            break;
        }
    }
    let items2 = hub
        .call("GET", "/v1/grocery_items", Some(&admin), &[], None)
        .await;
    let mut names: Vec<&str> = items2.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["Avocado", "Salsa"],
        "must update without duplicates and remove deleted ingredient"
    );

    // 2. Verify unauthorized app gets PermissionDenied on homestead.links.create & delete.
    let ro_app = bundle(
        "readonly-linker",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "grocery_items:read"],
            "handlers": [{"id": "try-link", "file": "try.js"}]
        }),
        &[(
            "try.js",
            r#"function run() {
              const g = homestead.records.list("grocery_items").results[0];
              homestead.links.create("meal_plans/mp1", "bad", g.path);
            }"#,
        )],
    );
    install(&hub, &admin, ro_app).await;
    let ro_run = hub
        .call(
            "POST",
            "/v1/apps/readonly-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "try-link"})),
        )
        .await;
    assert_eq!(ro_run.status, StatusCode::OK, "{}", ro_run.body);
    assert_eq!(ro_run.body["status"], "failed", "{}", ro_run.body);
    assert!(
        ro_run.body["error"]
            .as_str()
            .unwrap()
            .contains("write or extend permission"),
        "{}",
        ro_run.body
    );

    // 3. Verify direct homestead.links.{create, list, delete}.
    let direct_linker = bundle(
        "direct-linker",
        "1.0.0",
        json!({
            "permissions": ["meal_plans:read", "grocery_items:write"],
            "handlers": [{"id": "check", "file": "check.js"}]
        }),
        &[(
            "check.js",
            r#"function run() {
              const g = homestead.records.create("grocery_items", { name: "Lime" });
              const created = homestead.links.create("meal_plans/mp1", "garnish", g.path);
              const listed = homestead.links.list("meal_plans/mp1", { relation: "garnish", direction: "from" });
              const deleted = homestead.links.delete("meal_plans/mp1", "garnish", g.path);
              const after = homestead.links.list("meal_plans/mp1", { relation: "garnish", direction: "from" });
              return { created, listed, deleted, after };
            }"#,
        )],
    );
    install(&hub, &admin, direct_linker).await;
    let bl_run = hub
        .call(
            "POST",
            "/v1/apps/direct-linker:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "check"})),
        )
        .await;
    assert_eq!(bl_run.status, StatusCode::OK, "{}", bl_run.body);
    assert_eq!(bl_run.body["status"], "succeeded", "{}", bl_run.body);
    let listed = bl_run.body["result"]["listed"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["from_path"], "meal_plans/mp1");
    assert!(listed[0]["to_path"]
        .as_str()
        .unwrap()
        .starts_with("grocery_items/"));
    assert_eq!(bl_run.body["result"]["after"].as_array().unwrap().len(), 0);

    // 4. Verify self-skip + cross-app loop protection at MAX_TRIGGER_DEPTH = 4.
    let bridge_a = bundle(
        "bridge-a",
        "1.0.0",
        json!({
            "permissions": ["pings:write", "pongs:write"],
            "handlers": [{
                "id": "on-ping",
                "file": "a.js",
                "triggers": [{"collection": "pings", "on": ["create", "update"]}]
            }]
        }),
        &[(
            "a.js",
            r#"function run(e) {
              // Also update own triggered collection to confirm self-skip doesn't re-trigger bridge-a!
              homestead.records.update(e.path, { hop: e.record.hop });
              homestead.records.create("pongs", { hop: e.record.hop + 1 });
              return { actor: e.actor, hop: e.record.hop };
            }"#,
        )],
    );
    let bridge_b = bundle(
        "bridge-b",
        "1.0.0",
        json!({
            "permissions": ["pings:write", "pongs:write"],
            "handlers": [{
                "id": "on-pong",
                "file": "b.js",
                "triggers": [{"collection": "pongs", "on": ["create", "update"]}]
            }]
        }),
        &[(
            "b.js",
            r#"function run(e) {
              homestead.records.create("pings", { hop: e.record.hop + 1 });
              return { actor: e.actor, hop: e.record.hop };
            }"#,
        )],
    );
    install(&hub, &admin, bridge_a).await;
    install(&hub, &admin, bridge_b).await;

    // Seed one ping at depth 0 -> depth 1 (bridge-a) -> depth 2 (bridge-b) -> depth 3 (bridge-a) -> depth 4 (bridge-b) -> STOP!
    let seed = hub
        .call(
            "POST",
            "/v1/pings?id=p0",
            Some(&admin),
            &[],
            Some(json!({"hop": 0})),
        )
        .await;
    assert_eq!(seed.status, StatusCode::OK, "{}", seed.body);

    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let ra = hub
            .call("GET", "/v1/apps/bridge-a/runs", Some(&admin), &[], None)
            .await;
        let rb = hub
            .call("GET", "/v1/apps/bridge-b/runs", Some(&admin), &[], None)
            .await;
        if ra.body["results"].as_array().unwrap().len() >= 2
            && rb.body["results"].as_array().unwrap().len() >= 2
        {
            break;
        }
    }
    // Wait extra time to prove the loop genuinely halted at MAX_TRIGGER_DEPTH = 4.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    let runs_a = hub
        .call("GET", "/v1/apps/bridge-a/runs", Some(&admin), &[], None)
        .await;
    let runs_b = hub
        .call("GET", "/v1/apps/bridge-b/runs", Some(&admin), &[], None)
        .await;
    let list_a = runs_a.body["results"].as_array().unwrap();
    let list_b = runs_b.body["results"].as_array().unwrap();
    assert_eq!(
        list_a.len(),
        2,
        "bridge-a must run exactly twice (depths 1 and 3): {list_a:?}"
    );
    assert_eq!(
        list_b.len(),
        2,
        "bridge-b must run exactly twice (depths 2 and 4): {list_b:?}"
    );
    // Verify actor propagation along the chain (runs are newest-first).
    assert_eq!(list_b[0]["result"]["actor"], "apps/bridge-a");
    assert_eq!(list_a[0]["result"]["actor"], "apps/bridge-b");
    assert_eq!(list_b[1]["result"]["actor"], "apps/bridge-a");
    assert!(list_a[1]["result"]["actor"]
        .as_str()
        .unwrap()
        .starts_with("people/"));
}

#[tokio::test]
async fn dynamic_sdk_typescript_and_ui_kit_served_on_app_origins_and_types_endpoint() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    let pantry_app = bundle(
        "pantry",
        "1.0.0",
        json!({
            "schema_version": 1,
            "permissions": ["pantry_items:write", "people:read"],
            "collections": [
                {
                    "name": "pantry_items",
                    "type_name": "pantry_item",
                    "description": "Items stocked in the kitchen",
                    "fields": [
                        {"name": "name", "kind": "string", "required": true, "description": "Item name"},
                        {"name": "aisle", "kind": "enum", "values": ["produce", "dairy", "bakery"]},
                        {"name": "quantity", "kind": "number"},
                        {"name": "stocked", "kind": "bool", "required": true},
                        {"name": "bought_time", "kind": "timestamp"},
                        {"name": "cost", "kind": "money"},
                        {"name": "added_by", "kind": "reference", "collection": "people"},
                        {
                            "name": "tags",
                            "kind": "array",
                            "of": {"kind": "enum", "values": ["organic", "sale"]}
                        },
                        {
                            "name": "details",
                            "kind": "object",
                            "fields": [
                                {"name": "brand", "kind": "string", "required": true},
                                {"name": "unit_price", "kind": "money"}
                            ]
                        }
                    ]
                }
            ],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Pantry</h1>")],
    );
    install(&hub, &admin, pantry_app).await;

    // 1. Dynamic `/_homestead/sdk.d.ts` on app origin contains base SDK + generated interfaces.
    let res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/sdk.d.ts")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain"));
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let sdk_dts = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
        .unwrap();
    assert!(sdk_dts.contains("listAll<"), "{sdk_dts}");
    assert!(sdk_dts.contains("watch<"), "{sdk_dts}");
    assert!(sdk_dts.contains("undelete("), "{sdk_dts}");
    assert!(sdk_dts.contains("downloadText("), "{sdk_dts}");
    assert!(sdk_dts.contains("actor: string"), "{sdk_dts}");
    assert!(sdk_dts.contains("links:"), "{sdk_dts}");
    assert!(sdk_dts.contains("/** Items stocked in the kitchen */"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("export interface PantryItem extends Resource {"),
        "{sdk_dts}"
    );
    assert!(sdk_dts.contains("name: string;"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("aisle?: \"produce\" | \"dairy\" | \"bakery\";"),
        "{sdk_dts}"
    );
    assert!(sdk_dts.contains("quantity?: number;"), "{sdk_dts}");
    assert!(sdk_dts.contains("stocked: boolean;"), "{sdk_dts}");
    assert!(sdk_dts.contains("bought_time?: string;"), "{sdk_dts}");
    assert!(sdk_dts.contains("cost?: Money;"), "{sdk_dts}");
    assert!(sdk_dts.contains("added_by?: PersonPath;"), "{sdk_dts}");
    assert!(
        sdk_dts.contains("export type PantryItemPath = ResourcePath<\"pantry_items\">;"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("export interface CollectionPathMap {"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("tags?: (\"organic\" | \"sale\")[];"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("details?: { brand: string; unit_price?: Money; };"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("export interface Person extends Resource {"),
        "{sdk_dts}"
    );
    assert!(
        sdk_dts.contains("export interface CollectionRecordMap {"),
        "{sdk_dts}"
    );

    // 2. Alias `/_homestead/homestead.d.ts` serves the exact same dynamic response.
    let alias_res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/homestead.d.ts")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(alias_res.status(), StatusCode::OK);
    let alias_dts =
        String::from_utf8(alias_res.into_body().collect().await.unwrap().to_bytes().to_vec())
            .unwrap();
    assert_eq!(alias_dts, sdk_dts);

    // 3. Shared optional UI stylesheet `/_homestead/ui.css` on app origin.
    let css_res = raw(
        &hub,
        Request::builder()
            .uri("/_homestead/ui.css")
            .header("host", "pantry.apps.localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(css_res.status(), StatusCode::OK);
    assert!(css_res.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/css"));
    assert_eq!(css_res.headers()["x-content-type-options"], "nosniff");
    let ui_css = String::from_utf8(
        css_res
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    for needle in [
        "--ground: #F6F7F4",
        "--card: #FFFFFF",
        "--accent: #2f6f4e",
        "--line: #E2E5DF",
        "--ink: #1C2328",
        "--muted: #5A6470",
        ".hs-page",
        ".hs-card",
        ".hs-row",
        ".hs-stack",
        ".hs-btn",
        ".hs-btn-primary",
        ".hs-btn-danger",
        ".hs-field",
        ".hs-list",
        ".hs-empty",
        ".hs-pill",
        "min-height: 44px",
    ] {
        assert!(ui_css.contains(needle), "missing {needle} in ui.css");
    }

    // 4. `GET /v1/types:typescript` requires auth and returns live generated types.
    let unauth = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let admin_ts = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(admin_ts.status(), StatusCode::OK);
    assert!(admin_ts.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain"));
    let admin_ts_body = String::from_utf8(
        admin_ts
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(admin_ts_body.contains("export interface PantryItem extends Resource {"));
    assert!(admin_ts_body.contains("export interface Person extends Resource {"));

    let pantry_page = page_token(&hub, "pantry", &maya).await;
    let app_ts = raw(
        &hub,
        Request::builder()
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {pantry_page}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(app_ts.status(), StatusCode::OK);
    let app_ts_body = String::from_utf8(
        app_ts
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(app_ts_body.contains("export interface PantryItem extends Resource {"));
}

#[tokio::test]
async fn page_callable_publish_surface_enforces_permissions_and_boundaries() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;
    let _june = hub.person(&admin, "june", "guest").await;
    let blob_path = upload(&hub, &admin, b"family-photo").await;

    // App with blobs:read + declared surface.
    install(
        &hub,
        &admin,
        bundle(
            "announcer",
            "1.0.0",
            json!({
                "permissions": ["blobs:read", "people:read"],
                "pages": {"entry": "index.html"},
                "surfaces": [{"id": "card", "display_name": "Family Card", "page": "card.html"}]
            }),
            &[("index.html", "<h1>Announcer</h1>"), ("card.html", "<h1>Card</h1>")],
        ),
    )
    .await;

    // App WITHOUT blobs:read.
    install(
        &hub,
        &admin,
        bundle(
            "no-blobs",
            "1.0.0",
            json!({
                "permissions": ["people:read"],
                "pages": {"entry": "index.html"},
                "surfaces": [{"id": "card", "display_name": "No Blobs Card", "page": "card.html"}]
            }),
            &[("index.html", "<h1>No Blobs</h1>"), ("card.html", "<h1>Card</h1>")],
        ),
    )
    .await;

    let announcer_page = page_token(&hub, "announcer", &maya).await;
    let no_blobs_page = page_token(&hub, "no-blobs", &maya).await;
    let standalone_app_token = hub
        .call(
            "POST",
            "/v1/apps/announcer:issueToken",
            Some(&admin),
            &[],
            None,
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Authorized app page can publish a declared surface (with attached blob) and fetch it.
    let pub_res = hub
        .call(
            "POST",
            "/v1/apps/announcer:publishSurface",
            Some(&announcer_page),
            &[],
            Some(json!({
                "surface": "card",
                "people": ["people/june"],
                "data": {"headline": "Sunday dinner"},
                "files": [blob_path]
            })),
        )
        .await;
    assert_eq!(pub_res.status, StatusCode::OK, "{}", pub_res.body);
    let share_id = pub_res.body["id"].as_str().unwrap().to_string();
    assert!(pub_res.body["open_link"]
        .as_str()
        .unwrap()
        .contains(&share_id));

    let get_share = hub
        .call(
            "GET",
            &format!("/v1/shares/{share_id}"),
            Some(&announcer_page),
            &[],
            None,
        )
        .await;
    assert_eq!(get_share.status, StatusCode::OK, "{}", get_share.body);
    assert_eq!(get_share.body["id"], share_id);
    assert!(get_share.body["open_link"].as_str().is_some());
    assert!(get_share.body["responses"].is_array());

    // 2. Undeclared surface -> 400.
    let bad_surface = hub
        .call(
            "POST",
            "/v1/apps/announcer:publishSurface",
            Some(&announcer_page),
            &[],
            Some(json!({"surface": "unknown", "people": ["people/june"], "data": {}})),
        )
        .await;
    assert_eq!(bad_surface.status, StatusCode::BAD_REQUEST, "{}", bad_surface.body);

    // 3. App page WITHOUT blobs:read can publish text-only surface but gets 403 when attaching files.
    let ok_no_files = hub
        .call(
            "POST",
            "/v1/apps/no-blobs:publishSurface",
            Some(&no_blobs_page),
            &[],
            Some(json!({"surface": "card", "people": ["people/june"], "data": {"ok": true}})),
        )
        .await;
    assert_eq!(ok_no_files.status, StatusCode::OK, "{}", ok_no_files.body);

    let denied_files = hub
        .call(
            "POST",
            "/v1/apps/no-blobs:publishSurface",
            Some(&no_blobs_page),
            &[],
            Some(json!({
                "surface": "card",
                "people": ["people/june"],
                "data": {},
                "files": [blob_path]
            })),
        )
        .await;
    assert_eq!(denied_files.status, StatusCode::FORBIDDEN, "{}", denied_files.body);

    // 4. Cross-app calls and non-page callers (admin, standalone app token) are rejected with 403.
    for (uri, tok, payload) in [
        (
            "/v1/apps/no-blobs:publishSurface",
            announcer_page.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
        (
            "/v1/apps/announcer:publishSurface",
            admin.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
        (
            "/v1/apps/announcer:publishSurface",
            standalone_app_token.as_str(),
            json!({"surface": "card", "people": ["people/june"], "data": {}}),
        ),
    ] {
        let r = hub.call("POST", uri, Some(tok), &[], Some(payload)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {}", r.body);
    }
}

#[tokio::test]
async fn undo_app_changes_endpoint_lifecycle_and_permissions() {
    let (hub, admin) = TestHub::set_up().await;
    let member = hub.person(&admin, "maya", "member").await;

    // Register a dynamic `notes` collection and install a bundled app with `notes:write`.
    let notes_schema = json!({
        "name": "notes",
        "type_name": "note",
        "id_prefix": "nt",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "tag", "kind": "string"}
        ]
    });
    let app_bundle = bundle(
        "note-helper",
        "1.0.0",
        json!({
            "display_name": "Note Helper",
            "schema_version": 1,
            "collections": [notes_schema],
            "permissions": ["notes:write"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>Notes</h1>")],
    );
    let inst = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(app_bundle))
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    let tok_res = hub
        .call(
            "POST",
            "/v1/apps/note-helper:issueToken",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tok_res.status, StatusCode::OK, "{}", tok_res.body);
    let app_tok = tok_res.body["token"].as_str().unwrap().to_string();

    // Household creates two original records.
    let r1 = hub
        .call(
            "POST",
            "/v1/notes?id=n1",
            Some(&admin),
            &[],
            Some(json!({"title": "Original One"})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
    let r2 = hub
        .call(
            "POST",
            "/v1/notes?id=n2",
            Some(&admin),
            &[],
            Some(json!({"title": "Original Two", "tag": "keep"})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);

    // App modifies n1 (changing title, adding tag & ext), deletes n2, and creates n3.
    let upd = hub
        .call(
            "PATCH",
            "/v1/notes/n1",
            Some(&app_tok),
            &[],
            Some(json!({
                "title": "Overwritten by app",
                "tag": "added-by-app",
                "ext": {"note_helper": {"score": 99}}
            })),
        )
        .await;
    assert_eq!(upd.status, StatusCode::OK, "{}", upd.body);
    let del = hub
        .call("DELETE", "/v1/notes/n2", Some(&app_tok), &[], None)
        .await;
    assert_eq!(del.status, StatusCode::OK, "{}", del.body);
    let crt = hub
        .call(
            "POST",
            "/v1/notes?id=n3",
            Some(&app_tok),
            &[],
            Some(json!({"title": "Created by app"})),
        )
        .await;
    assert_eq!(crt.status, StatusCode::OK, "{}", crt.body);

    // Non-admin (member) and app token are forbidden (403).
    let member_try = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&member),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(member_try.status, StatusCode::FORBIDDEN, "{}", member_try.body);
    let app_try = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&app_tok),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(app_try.status, StatusCode::FORBIDDEN, "{}", app_try.body);

    // Malformed `since` returns 400.
    let bad_since = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"since": "yesterday", "dry_run": true})),
        )
        .await;
    assert_eq!(bad_since.status, StatusCode::BAD_REQUEST, "{}", bad_since.body);

    // Dry-run previews affected records without mutating DB.
    let dry = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"dry_run": true})),
        )
        .await;
    assert_eq!(dry.status, StatusCode::OK, "{}", dry.body);
    assert_eq!(dry.body["dry_run"], true);
    assert_eq!(dry.body["restored"], 2);
    assert_eq!(dry.body["deleted"], 1);
    let dry_records: Vec<&str> = dry.body["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(dry_records.contains(&"notes/n1"));
    assert!(dry_records.contains(&"notes/n2"));
    assert!(dry_records.contains(&"notes/n3"));

    // Confirm nothing changed during dry-run.
    let n1_still = hub.call("GET", "/v1/notes/n1", Some(&admin), &[], None).await;
    assert_eq!(n1_still.body["title"], "Overwritten by app");
    let n2_still = hub.call("GET", "/v1/notes/n2", Some(&admin), &[], None).await;
    assert!(n2_still.body["delete_time"].is_string());
    let n3_still = hub.call("GET", "/v1/notes/n3", Some(&admin), &[], None).await;
    assert!(n3_still.body.get("delete_time").is_none());

    // Execute undo with empty body (defaults to dry_run: false).
    let exec = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(exec.status, StatusCode::OK, "{}", exec.body);
    assert_eq!(exec.body["dry_run"], false);
    assert_eq!(exec.body["restored"], 2);
    assert_eq!(exec.body["deleted"], 1);

    // Verify n1 restored to exact pre-app state.
    let n1 = hub.call("GET", "/v1/notes/n1", Some(&admin), &[], None).await;
    assert_eq!(n1.status, StatusCode::OK);
    assert_eq!(n1.body["title"], "Original One");
    assert!(n1.body.get("tag").is_none(), "tag should be removed: {}", n1.body);
    assert!(n1.body.get("ext").is_none(), "ext should be removed: {}", n1.body);

    // Verify n2 undeleted and restored to exact pre-app state.
    let n2 = hub.call("GET", "/v1/notes/n2", Some(&admin), &[], None).await;
    assert_eq!(n2.status, StatusCode::OK);
    assert!(n2.body.get("delete_time").is_none());
    assert_eq!(n2.body["title"], "Original Two");
    assert_eq!(n2.body["tag"], "keep");

    // Verify n3 soft-deleted.
    let n3 = hub.call("GET", "/v1/notes/n3", Some(&admin), &[], None).await;
    assert_eq!(n3.status, StatusCode::OK);
    assert!(n3.body["delete_time"].is_string());

    // Verify undo mutations were recorded in `changes` (revisions) under admin actor.
    for id in ["n1", "n2", "n3"] {
        let revs = hub
            .call(
                "GET",
                &format!("/v1/notes/{id}/revisions"),
                Some(&admin),
                &[],
                None,
            )
            .await;
        assert_eq!(revs.status, StatusCode::OK, "{}", revs.body);
        assert_eq!(revs.body["results"][0]["actor"], "people/alex");
    }

    // Future `since` window matches nothing.
    let future = hub
        .call(
            "POST",
            "/v1/apps/note-helper:undoChanges",
            Some(&admin),
            &[],
            Some(json!({"since": "2099-01-01T00:00:00Z", "dry_run": true})),
        )
        .await;
    assert_eq!(future.status, StatusCode::OK, "{}", future.body);
    assert_eq!(future.body["restored"], 0);
    assert_eq!(future.body["deleted"], 0);
}

#[tokio::test]
async fn upgrade_preview_reports_added_permissions_and_collections() {
    let (hub, admin) = TestHub::set_up().await;

    let v1_bundle = bundle(
        "planner",
        "1.0.0",
        json!({
            "display_name": "Planner",
            "schema_version": 1,
            "collections": [{
                "name": "meals",
                "type_name": "meal",
                "id_prefix": "ml",
                "fields": [{"name": "title", "kind": "string", "required": true}]
            }],
            "permissions": ["meals:write"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>v1</h1>")],
    );
    let inst = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(v1_bundle))
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Upgrade adds a new collection `recipes` and new permissions `recipes:write`, `people:read`.
    let v2_bundle = bundle(
        "planner",
        "1.1.0",
        json!({
            "display_name": "Planner",
            "schema_version": 2,
            "collections": [
                {
                    "name": "meals",
                    "type_name": "meal",
                    "id_prefix": "ml",
                    "fields": [{"name": "title", "kind": "string", "required": true}]
                },
                {
                    "name": "recipes",
                    "type_name": "recipe",
                    "id_prefix": "rp",
                    "fields": [{"name": "title", "kind": "string", "required": true}]
                }
            ],
            "permissions": ["meals:write", "recipes:write", "people:read"],
            "pages": {"entry": "index.html"}
        }),
        &[("index.html", "<h1>v2</h1>")],
    );
    let prev = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(v2_bundle),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["current_version"], "1.0.0");
    assert_eq!(prev.body["new_scopes"], json!(["recipes:write", "people:read"]));
    assert_eq!(prev.body["added_collections"], json!(["people", "recipes"]));
    let review = prev.body["review"].as_array().unwrap();
    assert!(
        review.iter().any(|n| n["level"] == "warning"
            && n["message"].as_str().unwrap_or("").contains("new permissions")),
        "expected upgrade new permissions warning: {review:?}"
    );
    assert!(
        review.iter().any(|n| n["level"] == "warning"
            && n["message"]
                .as_str()
                .unwrap_or("")
                .contains("additional collections")),
        "expected upgrade additional collections warning: {review:?}"
    );
}

fn build_test_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut tar = Vec::new();
    for &(path, data) in entries {
        let mut header = [0u8; 512];
        let pb = path.as_bytes();
        assert!(pb.len() <= 100);
        header[..pb.len()].copy_from_slice(pb);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cksum.as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    tar.extend(std::iter::repeat_n(0u8, 1024));
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&tar).unwrap();
    enc.finish().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_mock_remote_preview_install_tampered_rejection_updates_and_advisories() {
    use axum::extract::{Path as AxumPath, State as AxumState};
    use axum::routing::get;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    let commit_v1 = "9c3f1a8e4b2d0194f7a6c5e3b1d2a4f8c9e0b1a2";
    let commit_tampered = "1111111111111111111111111111111111111111";

    let recipes_manifest = serde_json::to_vec_pretty(&json!({
        "manifest_version": 1,
        "id": "family-recipes",
        "display_name": "Family Recipes",
        "version": "1.0.0",
        "description": "Collect and share favorite family recipes.",
        "schema_version": 1,
        "collections": [{
            "name": "recipes",
            "type_name": "recipe",
            "id_prefix": "rp",
            "description": "Household recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "ingredients", "kind": "string"}
            ]
        }],
        "permissions": ["recipes:write"],
        "pages": {"entry": "index.html"}
    }))
    .unwrap();
    let recipes_html = b"<!doctype html><h1>Family Recipes</h1>".to_vec();
    let mut recipes_files = BTreeMap::new();
    recipes_files.insert("manifest.json".to_string(), recipes_manifest.clone());
    recipes_files.insert("index.html".to_string(), recipes_html.clone());
    let recipes_sha = homestead_core::steward::bundle_sha256(&recipes_files);

    let recipes_tarball = build_test_tar_gz(&[
        ("homestead-recipes-v1/manifest.json", &recipes_manifest),
        ("homestead-recipes-v1/index.html", &recipes_html),
    ]);
    let tampered_tarball = build_test_tar_gz(&[
        ("tampered-repo/manifest.json", &recipes_manifest),
        ("tampered-repo/index.html", b"<h1>TAMPERED</h1>"),
    ]);

    let initial_index = json!({
        "apps": [
            {
                "id": "family-recipes",
                "kind": "bundle",
                "display_name": "Family Recipes",
                "summary": "Collect and share favorite family recipes.",
                "author": "alice",
                "category": "kitchen",
                "tags": ["recipes", "cooking"],
                "version": "1.0.0",
                "source": {
                    "github": "alice/homestead-recipes",
                    "commit": commit_v1,
                    "path": "."
                },
                "bundle_sha256": recipes_sha,
                "permissions": ["recipes:write"],
                "collections": ["recipes"],
                "homepage": "https://github.com/alice/homestead-recipes"
            },
            {
                "id": "tampered-app",
                "kind": "bundle",
                "display_name": "Tampered App",
                "summary": "Archive does not match its declared SHA-256.",
                "author": "mallory",
                "category": "kitchen",
                "tags": [],
                "version": "1.0.0",
                "source": {
                    "github": "alice/homestead-recipes",
                    "commit": commit_tampered,
                    "path": "."
                },
                "bundle_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "permissions": ["recipes:write"],
                "collections": ["recipes"]
            },
            {
                "id": "chorely",
                "kind": "native",
                "display_name": "Chorely",
                "summary": "Phone chore tracker.",
                "author": "bob",
                "category": "family",
                "tags": ["chores"],
                "collections": ["chores"],
                "links": {
                    "ios": "https://apps.apple.com/example/chorely",
                    "homepage": "https://github.com/bob/chorely"
                }
            }
        ],
        "advisories": []
    });

    #[derive(Clone)]
    struct MockState {
        index: Arc<Mutex<Value>>,
        tarballs: Arc<BTreeMap<String, Vec<u8>>>,
    }
    let mut tarballs = BTreeMap::new();
    tarballs.insert(format!("{commit_v1}.tar.gz"), recipes_tarball);
    tarballs.insert(format!("{commit_tampered}.tar.gz"), tampered_tarball);
    let mock_state = MockState {
        index: Arc::new(Mutex::new(initial_index)),
        tarballs: Arc::new(tarballs),
    };
    let index_handle = mock_state.index.clone();

    let mock_router = axum::Router::new()
        .route(
            "/raw/{owner}/{repo}/main/registry/index.json",
            get(|AxumState(st): AxumState<MockState>| async move {
                let body = st.index.lock().unwrap().to_string();
                (StatusCode::OK, body)
            }),
        )
        .route(
            "/archive/{owner}/{repo}/{file}",
            get(
                |AxumState(st): AxumState<MockState>,
                 AxumPath((_owner, _repo, file)): AxumPath<(String, String, String)>| async move {
                    match st.tarballs.get(&file) {
                        Some(bytes) => (StatusCode::OK, bytes.clone()),
                        None => (StatusCode::NOT_FOUND, Vec::new()),
                    }
                },
            ),
        )
        .with_state(mock_state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_base = format!("http://127.0.0.1:{}", mock_addr.port());
    tokio::spawn(async move {
        axum::serve(listener, mock_router).await.unwrap();
    });

    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store.put_setting("registry_api_base", &mock_base).unwrap();
    let hub_core = Hub::new(
        store,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub = TestHub(homestead_apps::router(hub_core));

    // Add a non-admin member to verify 403 enforcement on all registry endpoints.
    let maya = hub.person(&admin, "maya", "member").await;
    for (method, path, body) in [
        ("GET", "/v1/registry", None),
        ("POST", "/v1/registry/family-recipes:preview", Some(json!({}))),
        ("POST", "/v1/registry/family-recipes:install", Some(json!({}))),
        ("GET", "/v1/homestead/registry-settings", None),
        (
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(json!({"sources": ["myhomestead/homestead"]})),
        ),
    ] {
        let r = hub.call(method, path, Some(&maya), &[], body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}: {}", r.body);
    }

    // Registry settings GET/PATCH validates owner/repo strings.
    let settings = hub
        .call("GET", "/v1/homestead/registry-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(settings.status, StatusCode::OK);
    assert_eq!(settings.body["sources"], json!(["myhomestead/homestead"]));

    let bad = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["../evil/repo"]})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);

    let updated = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["alice/homestead-recipes"]})),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["sources"], json!(["alice/homestead-recipes"]));

    // Pre-register an overlapping `dishes` collection so preview returns overlap_suggestions.
    let reg_coll = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "dishes",
                "type_name": "dish",
                "id_prefix": "ds",
                "description": "Family recipes and dishes",
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "ingredients", "kind": "string"}
                ]
            })),
        )
        .await;
    assert_eq!(reg_coll.status, StatusCode::OK, "{}", reg_coll.body);

    // GET /v1/registry fetches from the mock server.
    let reg = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);
    assert_eq!(reg.body["offline"], false);
    assert_eq!(reg.body["apps"].as_array().unwrap().len(), 3);

    // Native apps cannot be previewed/installed as bundles.
    let native_prev = hub
        .call(
            "POST",
            "/v1/registry/chorely:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(native_prev.status, StatusCode::BAD_REQUEST, "{}", native_prev.body);

    // Tampered archive is rejected on both :preview and :install with 400.
    let tampered_prev = hub
        .call(
            "POST",
            "/v1/registry/tampered-app:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tampered_prev.status, StatusCode::BAD_REQUEST, "{}", tampered_prev.body);
    assert!(
        tampered_prev.body["detail"]
            .as_str()
            .unwrap_or("")
            .contains("bundle_sha256 mismatch"),
        "{}",
        tampered_prev.body
    );
    let tampered_inst = hub
        .call(
            "POST",
            "/v1/registry/tampered-app:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(tampered_inst.status, StatusCode::BAD_REQUEST, "{}", tampered_inst.body);

    // Valid bundle :preview returns permissions, review, overlap_suggestions, and registry_entry.
    let prev = hub
        .call(
            "POST",
            "/v1/registry/family-recipes:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["app"], "apps/family-recipes");
    assert_eq!(prev.body["version"], "1.0.0");
    assert_eq!(prev.body["registry_entry"]["bundle_sha256"], recipes_sha);

    // Valid bundle :install succeeds (keeping its own `recipes` collection).
    let inst = hub
        .call(
            "POST",
            "/v1/registry/family-recipes:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);
    assert_eq!(inst.body["id"], "family-recipes");
    assert_eq!(inst.body["version"], "1.0.0");

    // Store a family record in `recipes` to verify advisories NEVER delete user data.
    let created_rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({"title": "Grandma Chili", "ingredients": "beans, tomatoes"})),
        )
        .await;
    assert_eq!(created_rec.status, StatusCode::OK, "{}", created_rec.body);
    let recipe_path = created_rec.body["path"].as_str().unwrap().to_string();

    // Mock server now publishes v1.1.0 and an advisory for <1.1.0.
    {
        let mut idx = index_handle.lock().unwrap();
        idx["apps"][0]["version"] = json!("1.1.0");
        idx["advisories"] = json!([{
            "app_id": "family-recipes",
            "versions": ["<1.1.0"],
            "severity": "warning",
            "summary": "Version 1.0.0 has a bug when scaling fractions; update to 1.1.0."
        }]);
    }
    // Updating registry-settings clears the 15-minute cache immediately.
    let refresh = hub
        .call(
            "PATCH",
            "/v1/homestead/registry-settings",
            Some(&admin),
            &[],
            Some(json!({"sources": ["alice/homestead-recipes"]})),
        )
        .await;
    assert_eq!(refresh.status, StatusCode::OK);

    let reg2 = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg2.status, StatusCode::OK, "{}", reg2.body);
    let recipes_entry = reg2.body["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "family-recipes")
        .unwrap();
    assert_eq!(recipes_entry["installed_version"], "1.0.0");
    assert_eq!(recipes_entry["update_available"], true);
    assert_eq!(
        recipes_entry["advisory"]["summary"],
        "Version 1.0.0 has a bug when scaling fractions; update to 1.1.0."
    );

    // User's recipe record is completely untouched by the advisory and app was NOT auto-updated.
    let still_there = hub
        .call("GET", &format!("/v1/{recipe_path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(still_there.status, StatusCode::OK, "{}", still_there.body);
    assert_eq!(still_there.body["title"], "Grandma Chili");
    let app_still_v1 = hub
        .call("GET", "/v1/apps/family-recipes", Some(&admin), &[], None)
        .await;
    assert_eq!(app_still_v1.body["version"], "1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_offline_fallback_serves_builtin_examples_when_unreachable() {
    // Bind and immediately drop a local port so connections fail fast.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);

    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    store
        .put_setting("registry_api_base", &format!("http://127.0.0.1:{dead_port}"))
        .unwrap();
    let hub_core = Hub::new(
        store,
        Config {
            origin: ORIGIN.into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let hub = TestHub(homestead_apps::router(hub_core));

    let reg = hub.call("GET", "/v1/registry", Some(&admin), &[], None).await;
    assert_eq!(reg.status, StatusCode::OK, "{}", reg.body);
    assert_eq!(reg.body["offline"], true);
    let ids: Vec<&str> = reg.body["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"grocery-list"), "{ids:?}");
    assert!(ids.contains(&"receipts"), "{ids:?}");

    // Even offline, built-in in-repo apps preview and install cleanly with verified SHA-256.
    let prev = hub
        .call(
            "POST",
            "/v1/registry/grocery-list:preview",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.body);
    assert_eq!(prev.body["app"], "apps/grocery-list");

    let inst = hub
        .call(
            "POST",
            "/v1/registry/grocery-list:install",
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);
    assert_eq!(inst.body["id"], "grocery-list");
}

#[tokio::test]
async fn backup_settings_suggested_folders_leaf_dir_creation_and_keep_validation() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Auth boundaries on backup-settings.
    assert_eq!(
        hub.call("GET", "/v1/homestead/backup-settings", None, &[], None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.call("GET", "/v1/homestead/backup-settings", Some(&maya), &[], None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // GET /v1/homestead/backup-settings returns suggested_folders array.
    let res = hub
        .call("GET", "/v1/homestead/backup-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(
        res.body["suggested_folders"].is_array(),
        "suggested_folders must be an array: {}",
        res.body
    );

    // PATCH with non-existent leaf dir whose parent exists creates the leaf dir.
    let parent = std::env::temp_dir().join(format!(
        "homestead-cloud-parent-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&parent).unwrap();
    let leaf = parent.join("Homestead Backups");
    assert!(!leaf.exists());

    let patched = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({
                "folder": leaf.to_string_lossy(),
                "enabled": true,
                "keep": 7
            })),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    assert!(leaf.is_dir(), "leaf directory must be created on save");
    assert_eq!(patched.body["folder"], leaf.to_string_lossy().as_ref());
    assert_eq!(patched.body["keep"], 7);
    assert!(patched.body["suggested_folders"].is_array());

    // Relative paths and paths with missing parent are still rejected with 400.
    let rel = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": "relative/Homestead Backups"})),
        )
        .await;
    assert_eq!(rel.status, StatusCode::BAD_REQUEST, "{}", rel.body);

    let missing_grandparent = parent.join("does-not-exist").join("Homestead Backups");
    let bad_parent = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": missing_grandparent.to_string_lossy()})),
        )
        .await;
    assert_eq!(bad_parent.status, StatusCode::BAD_REQUEST, "{}", bad_parent.body);

    // Negative, zero, out-of-range, and non-integer `keep` values must be rejected with 400.
    for bad_keep in [
        json!(-1),
        json!(0),
        json!(366),
        json!(1.5),
        json!("14"),
        json!(true),
    ] {
        let r = hub
            .call(
                "PATCH",
                "/v1/homestead/backup-settings",
                Some(&admin),
                &[],
                Some(json!({"keep": bad_keep})),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "keep={bad_keep} must return 400, got {}: {}",
            r.status,
            r.body
        );
    }

    let _ = std::fs::remove_dir_all(&parent);
}

#[tokio::test]
async fn verify_backup_endpoint_handles_missing_valid_wrong_key_corrupted_and_auth() {
    let (hub, admin) = TestHub::set_up().await;
    let maya = hub.person(&admin, "maya", "member").await;

    // Auth boundaries: 401 unauthenticated, 403 non-admin.
    assert_eq!(
        hub.call("POST", "/v1/homestead:verifyBackup", None, &[], Some(json!({})))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        hub.call("POST", "/v1/homestead:verifyBackup", Some(&maya), &[], Some(json!({})))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // Point backups at an isolated empty temp directory.
    let backup_dir = std::env::temp_dir().join(format!(
        "homestead-verify-test-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&backup_dir).unwrap();
    let set_dir = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"folder": backup_dir.to_string_lossy(), "enabled": true})),
        )
        .await;
    assert_eq!(set_dir.status, StatusCode::OK, "{}", set_dir.body);

    // 1. Missing backup returns 200 OK with ok=false (never 500).
    let missing = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], None)
        .await;
    assert_eq!(missing.status, StatusCode::OK, "{}", missing.body);
    assert_eq!(missing.body["ok"], false);
    assert_eq!(missing.body["backup_name"], "");
    assert_eq!(missing.body["size_bytes"], 0);
    assert_eq!(missing.body["decrypted_ok"], false);

    // 2. Create recovery key and take a real backup.
    let key = hub
        .call("POST", "/v1/homestead:createRecoveryKey", Some(&admin), &[], Some(json!({})))
        .await
        .body["recovery_key"]
        .as_str()
        .unwrap()
        .to_string();
    let made = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let backup_name = made.body["name"].as_str().unwrap().to_string();

    // Add a person AFTER the backup so we can prove :verifyBackup never touches live DB.
    let _post_backup = hub.person(&admin, "june", "member").await;

    // 3. Header-only verify (no recovery_key): ok=true, decrypted_ok=false.
    let header_only = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(header_only.status, StatusCode::OK, "{}", header_only.body);
    assert_eq!(header_only.body["ok"], true);
    assert_eq!(header_only.body["backup_name"], backup_name);
    assert!(header_only.body["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(header_only.body["decrypted_ok"], false);

    // 4. Full verify with right recovery_key: ok=true, decrypted_ok=true, live DB untouched.
    let full = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(full.status, StatusCode::OK, "{}", full.body);
    assert_eq!(full.body["ok"], true);
    assert_eq!(full.body["backup_name"], backup_name);
    assert!(full.body["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(full.body["decrypted_ok"], true);

    // Confirm post-backup person `june` still exists in live DB.
    let june_res = hub
        .call("GET", "/v1/people/june", Some(&admin), &[], None)
        .await;
    assert_eq!(june_res.status, StatusCode::OK, "{}", june_res.body);

    // 5. Wrong recovery_key returns 200 OK with ok=false, decrypted_ok=false.
    let wrong = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH"})),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::OK, "{}", wrong.body);
    assert_eq!(wrong.body["ok"], false);
    assert_eq!(wrong.body["backup_name"], backup_name);
    assert_eq!(wrong.body["decrypted_ok"], false);

    // 6. Truncated ciphertext fails full verification cleanly (200 OK, ok=false).
    let backup_path = backup_dir.join(&backup_name);
    let original = std::fs::read(&backup_path).unwrap();
    let truncated = &original[..original.len().saturating_sub(32)];
    std::fs::write(&backup_path, truncated).unwrap();

    let trunc_res = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(trunc_res.status, StatusCode::OK, "{}", trunc_res.body);
    assert_eq!(trunc_res.body["ok"], false);
    assert_eq!(trunc_res.body["decrypted_ok"], false);

    // 7. Corrupted header fails even header-only verification cleanly (200 OK, ok=false).
    std::fs::write(&backup_path, b"NOT-A-VALID-BACKUP-FILE").unwrap();
    let corrupt_res = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(corrupt_res.status, StatusCode::OK, "{}", corrupt_res.body);
    assert_eq!(corrupt_res.body["ok"], false);
    assert_eq!(corrupt_res.body["backup_name"], backup_name);
    assert_eq!(corrupt_res.body["decrypted_ok"], false);

    let _ = std::fs::remove_dir_all(&backup_dir);
}

#[tokio::test]
async fn homestead_personalization_validation_persistence_and_dynamic_pwa_branding() {
    let dir = std::env::temp_dir().join(format!(
        "homestead-personalization-test-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("homestead.db");

    let store = Store::open(&db_path).unwrap();
    let hub = TestHub(homestead_apps::router(
        Hub::new(
            store,
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    ));
    let admin = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": SETUP_CODE,
                "homestead_name": "Maple Home",
                "admin_id": "alex",
                "display_name": "Alex"
            })),
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Defaults exposed publicly on GET /v1/homestead.
    let initial = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(initial.status, StatusCode::OK, "{}", initial.body);
    assert_eq!(initial.body["emblem"], "🏡");
    assert_eq!(initial.body["accent_color"], "#2f6f4e");

    // 2. Auth enforcement on PATCH /v1/homestead (401 unauth, 403 non-admin member).
    let unauth = hub
        .call(
            "PATCH",
            "/v1/homestead",
            None,
            &[],
            Some(json!({"emblem": "🌲"})),
        )
        .await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let june = hub.person(&admin, "june", "member").await;
    let member_patch = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&june),
            &[],
            Some(json!({"emblem": "🌲"})),
        )
        .await;
    assert_eq!(member_patch.status, StatusCode::FORBIDDEN);

    // 3. Valid update (including uppercase hex normalization).
    let updated = hub
        .call(
            "PATCH",
            "/v1/homestead",
            Some(&admin),
            &[],
            Some(json!({
                "display_name": "Sunny Hollow",
                "emblem": "☀️",
                "accent_color": "#B85437"
            })),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    assert_eq!(updated.body["display_name"], "Sunny Hollow");
    assert_eq!(updated.body["emblem"], "☀️");
    assert_eq!(updated.body["accent_color"], "#b85437");

    // 4. Reject invalid hex, non-curated emblems, injection payloads, and non-strings (400).
    for bad in [
        json!({"accent_color": "#ff00ff"}),
        json!({"accent_color": "red"}),
        json!({"accent_color": "\"><script>alert(1)</script>"}),
        json!({"accent_color": 123}),
        json!({"emblem": "<svg onload=alert(1)>"}),
        json!({"emblem": ""}),
        json!({"emblem": "🚀"}),
        json!({"emblem": 42}),
        // Partial invalid payload must not overwrite valid fields either.
        json!({"display_name": "Should Not Persist", "accent_color": "#000000"}),
    ] {
        let r = hub
            .call("PATCH", "/v1/homestead", Some(&admin), &[], Some(bad.clone()))
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad}, got {} {}",
            r.status,
            r.body
        );
    }
    let unchanged = hub.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(unchanged.body["display_name"], "Sunny Hollow");
    assert_eq!(unchanged.body["emblem"], "☀️");
    assert_eq!(unchanged.body["accent_color"], "#b85437");

    // 5. Dynamic /manifest.webmanifest, /icon.svg, and /i/{invite} reflect saved branding.
    let manifest_res = raw(
        &hub,
        Request::builder()
            .uri("/manifest.webmanifest")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(manifest_res.status(), StatusCode::OK);
    let manifest: Value = serde_json::from_slice(
        &axum::body::to_bytes(manifest_res.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["name"], "Sunny Hollow");
    assert_eq!(manifest["theme_color"], "#b85437");

    let icon_res = raw(
        &hub,
        Request::builder()
            .uri("/icon.svg")
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(icon_res.status(), StatusCode::OK);
    let icon = String::from_utf8(
        axum::body::to_bytes(icon_res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(icon.contains("fill=\"#b85437\""), "{icon}");
    assert!(icon.contains(">S<"), "{icon}");

    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(inv.status, StatusCode::OK, "{}", inv.body);
    let inv_id = inv.body["id"].as_str().unwrap().to_string();

    let landing_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/i/{inv_id}"))
            .header("host", "localhost:8787")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(landing_res.status(), StatusCode::OK);
    let landing_html = String::from_utf8(
        axum::body::to_bytes(landing_res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(landing_html.contains("background: #b85437"), "{landing_html}");
    assert!(landing_html.contains("☀️ Sunny Hollow"), "{landing_html}");

    // 6. Persists across store reopen.
    drop(hub);
    let reopened_store = Store::open(&db_path).unwrap();
    let reopened_hub = std::sync::Arc::new(
        Hub::new(
            reopened_store,
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let reopened = TestHub(homestead_apps::router_shared(reopened_hub.clone()));
    let after_reopen = reopened.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(after_reopen.status, StatusCode::OK);
    assert_eq!(after_reopen.body["display_name"], "Sunny Hollow");
    assert_eq!(after_reopen.body["emblem"], "☀️");
    assert_eq!(after_reopen.body["accent_color"], "#b85437");

    // 7. Defense-in-depth fallback if DB settings are tampered directly.
    reopened_hub
        .store
        .put_setting("homestead_accent_color", "\"><script>alert(1)</script>")
        .unwrap();
    reopened_hub
        .store
        .put_setting("homestead_emblem", "<img src=x onerror=alert(1)>")
        .unwrap();

    let safe_meta = reopened.call("GET", "/v1/homestead", None, &[], None).await;
    assert_eq!(safe_meta.body["emblem"], "🏡");
    assert_eq!(safe_meta.body["accent_color"], "#2f6f4e");

    let safe_icon = String::from_utf8(
        axum::body::to_bytes(
            raw(
                &reopened,
                Request::builder()
                    .uri("/icon.svg")
                    .header("host", "localhost:8787")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(safe_icon.contains("fill=\"#2f6f4e\""), "{safe_icon}");
    assert!(!safe_icon.contains("<script>"), "{safe_icon}");

    let safe_landing = String::from_utf8(
        axum::body::to_bytes(
            raw(
                &reopened,
                Request::builder()
                    .uri(format!("/i/{inv_id}"))
                    .header("host", "localhost:8787")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(safe_landing.contains("background: #2f6f4e"), "{safe_landing}");
    assert!(safe_landing.contains("🏡 Sunny Hollow"), "{safe_landing}");
    assert!(!safe_landing.contains("<img"), "{safe_landing}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn onboarding_events_tracks_sessions_claimed_invites_revocations_and_auth() {
    let (hub, admin) = TestHub::set_up().await;

    // 1. Auth enforcement: 401 unauthenticated, 403 non-admin member.
    assert_eq!(
        hub.call("GET", "/v1/homestead/onboarding-events", None, &[], None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // Baseline before adding a family member.
    let baseline = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(baseline.status, StatusCode::OK, "{}", baseline.body);
    let base_count = baseline.body["session_count"].as_u64().unwrap();
    assert!(base_count >= 1);

    // Create a family member and an invite.
    let create_person = hub
        .call(
            "POST",
            "/v1/people?id=june",
            Some(&admin),
            &[],
            Some(json!({"display_name": "June", "role": "member"})),
        )
        .await;
    assert_eq!(create_person.status, StatusCode::OK, "{}", create_person.body);

    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/june"})),
        )
        .await;
    assert_eq!(inv.status, StatusCode::OK, "{}", inv.body);
    let inv_id = inv.body["id"].as_str().unwrap().to_string();
    let inv_secret = inv.body["secret"].as_str().unwrap().to_string();

    // Claim invite -> creates a new device session.
    let claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{inv_id}:claim"),
            None,
            &[],
            Some(json!({"secret": inv_secret, "device_name": "June's iPhone"})),
        )
        .await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    let june_token = claim.body["token"].as_str().unwrap().to_string();

    // Member is forbidden from calling onboarding-events.
    assert_eq!(
        hub.call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&june_token),
            &[],
            None,
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // Admin sees incremented session_count, new device session, and claimed invite details.
    let after = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
    assert_eq!(after.body["session_count"].as_u64().unwrap(), base_count + 1);
    let june_sess = after.body["recent_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["principal"] == "people/june" && s["invite"] == inv_id)
        .expect("expected June's claimed device session in recent_sessions");
    assert_eq!(june_sess["kind"], "device");
    assert_eq!(june_sess["display_name"], "June's iPhone");
    let june_dev_id = june_sess["id"].as_str().unwrap().to_string();

    let tracked_inv = after.body["invites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == inv_id)
        .expect("expected invite in onboarding-events");
    assert_eq!(tracked_inv["claimed_devices"], 1);
    assert_eq!(tracked_inv["claimed_by"], "people/june");
    assert!(tracked_inv["claim_time"].as_str().is_some_and(|s| !s.is_empty()));

    // Revoking the device removes it from active session_count / recent_sessions.
    let revoke = hub
        .call(
            "DELETE",
            &format!("/v1/people/june/devices/{june_dev_id}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(revoke.status, StatusCode::OK, "{}", revoke.body);

    let after_revoke = hub
        .call(
            "GET",
            "/v1/homestead/onboarding-events",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(after_revoke.status, StatusCode::OK);
    assert_eq!(after_revoke.body["session_count"].as_u64().unwrap(), base_count);
    assert!(after_revoke.body["recent_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["id"] != june_dev_id));
}

/// Starts a lightweight local HTTP server on `127.0.0.1:0` that serves a fixed
/// queue of `(status_code, content_type, body)` responses and records raw requests.
fn spawn_mock_ai_server(
    replies: Vec<(u16, &'static str, String)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let req_clone = requests.clone();
    std::thread::spawn(move || {
        for (status, ctype, body) in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut tmp) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            req_clone
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf).to_string());
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://127.0.0.1:{port}"), requests)
}

async fn set_up_shared_hub() -> (TestHub, std::sync::Arc<Hub>, String) {
    let shared = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: ORIGIN.into(),
                setup_code: Some(SETUP_CODE.into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let hub = TestHub(homestead_apps::router_shared(shared.clone()));
    let r = hub
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({"setup_code": SETUP_CODE, "homestead_name": "Ellis Homestead", "admin_id": "alex", "display_name": "Alex"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let token = r.body["token"].as_str().unwrap().to_string();
    (hub, shared, token)
}

#[tokio::test]
async fn ai_settings_models_test_and_app_policy_http_endpoints() {
    use base64::Engine;
    let (hub, shared, admin) = set_up_shared_hub().await;

    // Member is forbidden from all admin AI endpoints.
    hub.call(
        "POST",
        "/v1/people?id=sam",
        Some(&admin),
        &[],
        Some(json!({"display_name": "Sam", "role": "member"})),
    )
    .await;
    let inv = hub
        .call(
            "POST",
            "/v1/invites",
            Some(&admin),
            &[],
            Some(json!({"person": "people/sam"})),
        )
        .await;
    let claim = hub
        .call(
            "POST",
            &format!("/v1/invites/{}:claim", inv.body["id"].as_str().unwrap()),
            None,
            &[],
            Some(json!({"secret": inv.body["secret"], "device_name": "Phone"})),
        )
        .await;
    let member_tok = claim.body["token"].as_str().unwrap().to_string();

    for (method, path) in [
        ("GET", "/v1/homestead/ai-settings"),
        ("GET", "/v1/homestead/ai-models"),
        ("POST", "/v1/homestead/ai-settings:test"),
    ] {
        let r = hub
            .call(method, path, Some(&member_tok), &[], Some(json!({})))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}");
    }

    // Collection named "ai" is reserved, and invalid AI scopes are rejected.
    let bad_coll = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "ai",
                "fields": [{"name": "prompt", "kind": "string"}]
            })),
        )
        .await;
    assert_eq!(bad_coll.status, StatusCode::BAD_REQUEST, "{}", bad_coll.body);

    for bad_scope in ["ai:read", "ai:write", "ai:extend", "ai:*"] {
        let r = hub
            .call(
                "POST",
                "/v1/apps",
                Some(&admin),
                &[],
                Some(json!({"display_name": "Bad", "scopes": [bad_scope]})),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "scope {bad_scope} must be rejected"
        );
    }

    // Mock Ollama (1 tag probe + 1 test call) & mock LM Studio (1 models probe) & mock Anthropic (1 test call).
    let (ollama_url, ollama_reqs) = spawn_mock_ai_server(vec![
        (
            200,
            "application/json",
            json!({
                "models": [
                    {"name": "llama3.2:latest", "details": {"families": ["llama"]}},
                    {"name": "llava:latest", "details": {"families": ["llama", "clip"]}}
                ]
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "OK"}}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 1}
            })
            .to_string(),
        ),
    ]);
    let (lmstudio_url, _) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({"data": [{"id": "qwen2.5-vl-7b"}]}).to_string(),
    )]);
    let (anthropic_url, anthropic_reqs) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({
            "content": [{"type": "text", "text": "OK"}],
            "usage": {"input_tokens": 6, "output_tokens": 2}
        })
        .to_string(),
    )]);

    shared
        .store
        .put_setting("ai_probe_ollama_url", &ollama_url)
        .unwrap();
    shared
        .store
        .put_setting("ai_probe_lm_studio_url", &lmstudio_url)
        .unwrap();

    // GET /v1/homestead/ai-models detects Ollama + LM Studio and tags vision models.
    let models = hub
        .call("GET", "/v1/homestead/ai-models", Some(&admin), &[], None)
        .await;
    assert_eq!(models.status, StatusCode::OK, "{}", models.body);
    let providers = models.body["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2);
    let ollama = providers.iter().find(|p| p["kind"] == "ollama").unwrap();
    let ollama_models = ollama["models"].as_array().unwrap();
    assert!(ollama_models
        .iter()
        .any(|m| m["name"] == "llama3.2:latest" && m["vision"] == false));
    assert!(ollama_models
        .iter()
        .any(|m| m["name"] == "llava:latest" && m["vision"] == true));
    let lms = providers.iter().find(|p| p["kind"] == "lm_studio").unwrap();
    assert_eq!(lms["models"][0]["name"], "qwen2.5-vl-7b");
    assert_eq!(lms["models"][0]["vision"], true);

    // PATCH /v1/homestead/ai-settings rejects public internet URL in local_provider.
    let bad_local = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": {"kind": "ollama", "base_url": "https://api.example.com"}
            })),
        )
        .await;
    assert_eq!(
        bad_local.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_local.body
    );

    // Configure hybrid AI (local Ollama fast + cloud Anthropic smart) and redact API key.
    let patched = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "hybrid",
                "local_provider": {"kind": "ollama", "base_url": ollama_url},
                "cloud_provider": {
                    "kind": "anthropic",
                    "base_url": anthropic_url,
                    "api_key": "sk-ant-secret-key-xyz"
                },
                "tiers": {
                    "fast": {"provider": "local", "model": "llama3.2:latest"},
                    "smart": {"provider": "cloud", "model": "claude-sonnet-4-5"},
                    "vision": {"provider": "off", "model": ""}
                }
            })),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    assert_eq!(patched.body["mode"], "hybrid");
    assert_eq!(patched.body["cloud_provider"]["has_api_key"], true);
    assert!(!patched.body.to_string().contains("sk-ant-secret-key-xyz"));

    let fetched = hub
        .call("GET", "/v1/homestead/ai-settings", Some(&admin), &[], None)
        .await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(fetched.body["cloud_provider"]["has_api_key"], true);
    assert!(!fetched.body.to_string().contains("sk-ant-secret-key-xyz"));

    // POST /v1/homestead/ai-settings:test works for both local fast and cloud smart tiers.
    let test_fast = hub
        .call(
            "POST",
            "/v1/homestead/ai-settings:test",
            Some(&admin),
            &[],
            Some(json!({"tier": "fast"})),
        )
        .await;
    assert_eq!(test_fast.status, StatusCode::OK, "{}", test_fast.body);
    assert_eq!(test_fast.body["ok"], true);
    assert_eq!(test_fast.body["provider_kind"], "local");
    assert_eq!(ollama_reqs.lock().unwrap().len(), 2);

    let test_smart = hub
        .call(
            "POST",
            "/v1/homestead/ai-settings:test",
            Some(&admin),
            &[],
            Some(json!({"tier": "smart"})),
        )
        .await;
    assert_eq!(test_smart.status, StatusCode::OK, "{}", test_smart.body);
    assert_eq!(test_smart.body["ok"], true);
    assert_eq!(test_smart.body["provider_kind"], "cloud");
    {
        let ant_captured = anthropic_reqs.lock().unwrap();
        assert_eq!(ant_captured.len(), 1);
        assert!(ant_captured[0].to_lowercase().contains("x-api-key: sk-ant-secret-key-xyz"));
    }

    // Bundled app with ai.default_local_only = true seeds app_ai_policies automatically.
    let manifest = json!({
        "manifest_version": 1,
        "id": "receipt-ai",
        "display_name": "Receipt AI",
        "version": "1.0.0",
        "permissions": ["blobs:read", "ai:use", "ai:vision"],
        "ai": {
            "required": false,
            "tiers": ["fast", "vision"],
            "default_local_only": true,
            "reason": "Reads scanned receipts on this computer."
        },
        "pages": {"entry": "index.html"}
    });
    let files = json!({
        "manifest.json": base64::engine::general_purpose::STANDARD.encode(manifest.to_string()),
        "index.html": base64::engine::general_purpose::STANDARD.encode("<!doctype html><h1>Hi</h1>")
    });
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(json!({"files": files})),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["ai"]["default_local_only"], true);
    assert_eq!(
        preview.body["ai"]["reason"],
        "Reads scanned receipts on this computer."
    );
    let perms = preview.body["permissions"].as_array().unwrap();
    assert!(perms
        .iter()
        .any(|p| p.as_str().unwrap().contains("Use your Homestead's AI model")));
    assert!(perms
        .iter()
        .any(|p| p.as_str().unwrap().contains("look at files you share")));

    let installed = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(json!({"files": files})),
        )
        .await;
    assert_eq!(installed.status, StatusCode::OK, "{}", installed.body);

    let pol = hub
        .call(
            "GET",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(pol.status, StatusCode::OK, "{}", pol.body);
    assert_eq!(pol.body["local_only"], true);
    assert_eq!(pol.body["usage_today"]["call_count"], 0);

    // PATCH /v1/apps/{id}/ai-policy updates limits and rejects 0.
    let bad_pol = hub
        .call(
            "PATCH",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            Some(json!({"daily_call_limit": 0})),
        )
        .await;
    assert_eq!(bad_pol.status, StatusCode::BAD_REQUEST);

    let upd_pol = hub
        .call(
            "PATCH",
            "/v1/apps/receipt-ai/ai-policy",
            Some(&admin),
            &[],
            Some(json!({"local_only": false, "daily_call_limit": 25, "daily_token_limit": 50000})),
        )
        .await;
    assert_eq!(upd_pol.status, StatusCode::OK, "{}", upd_pol.body);
    assert_eq!(upd_pol.body["local_only"], false);
    assert_eq!(upd_pol.body["daily_call_limit"], 25);
    assert_eq!(upd_pol.body["daily_token_limit"], 50000);

    // Unknown app returns 404.
    let missing_pol = hub
        .call(
            "GET",
            "/v1/apps/does-not-exist/ai-policy",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(missing_pol.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ai_service_tier_routing_blobs_scopes_quotas_audit_and_steward() {
    use base64::Engine;
    use homestead_core::Principal;
    use homestead_apps::ai::{AiContext, AiError, AiRequest, AiService};

    let (hub, shared, admin) = set_up_shared_hub().await;

    // Mock Ollama serves 2 app fast calls + 1 Steward duplicate merge wording call.
    let (ollama_url, _ollama_reqs) = spawn_mock_ai_server(vec![
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "Local fast answer 1"}}],
                "usage": {"prompt_tokens": 12, "completion_tokens": 4}
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "Local fast answer 2"}}],
                "usage": {"prompt_tokens": 15, "completion_tokens": 5}
            })
            .to_string(),
        ),
        (
            200,
            "application/json",
            json!({
                "choices": [{"message": {"content": "These two Trader Joe's receipts look like the same trip."}}],
                "usage": {"prompt_tokens": 40, "completion_tokens": 12}
            })
            .to_string(),
        ),
    ]);
    // Mock Anthropic serves 1 vision call with base64 PNG image.
    let (anthropic_url, anthropic_reqs) = spawn_mock_ai_server(vec![(
        200,
        "application/json",
        json!({
            "content": [{"type": "text", "text": "{\"merchant\":\"Trader Joe's\",\"total\":42.5}"}],
            "usage": {"input_tokens": 120, "output_tokens": 18}
        })
        .to_string(),
    )]);

    let patch = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "hybrid",
                "local_provider": {"kind": "ollama", "base_url": ollama_url},
                "cloud_provider": {
                    "kind": "anthropic",
                    "base_url": anthropic_url,
                    "api_key": "sk-ant-integration-secret"
                },
                "tiers": {
                    "fast": {"provider": "local", "model": "llama3.2"},
                    "smart": {"provider": "cloud", "model": "claude-sonnet-4-5"},
                    "vision": {"provider": "cloud", "model": "claude-sonnet-4-5"}
                }
            })),
        )
        .await;
    assert_eq!(patch.status, StatusCode::OK, "{}", patch.body);

    // Upload a tiny PNG blob and an unsupported text/plain blob.
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        .unwrap();
    let png_blob = shared
        .store
        .put_blob(&png_bytes, "image/png", "household", "people/alex")
        .unwrap();
    let txt_blob = shared
        .store
        .put_blob(b"hello text", "text/plain", "household", "people/alex")
        .unwrap();

    // 1. Scope checks: wildcard *:* must NEVER grant ai:use!
    let wildcard_app = Principal::App {
        id: "wild-app".into(),
        scopes: vec!["*:*".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
        cel_constraint: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&wildcard_app, false),
        &AiRequest {
            prompt: "hi".into(),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    // 2. Vision blob checks: needs ai:use + ai:vision + blobs:read.
    let no_vision_app = Principal::App {
        id: "text-only-app".into(),
        scopes: vec!["ai:use".into(), "blobs:read".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
        cel_constraint: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&no_vision_app, false),
        &AiRequest {
            prompt: "read receipt".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    let no_blobs_app = Principal::App {
        id: "vision-no-blobs".into(),
        scopes: vec!["ai:use".into(), "ai:vision".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
        cel_constraint: None,
    };
    let err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&no_blobs_app, false),
        &AiRequest {
            prompt: "read receipt".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, AiError::PermissionDenied(_)));

    // 3. Valid vision app: rejects unsupported MIME, succeeds with PNG via mock Anthropic.
    let vision_app = Principal::App {
        id: "scanner-app".into(),
        scopes: vec!["ai:use".into(), "ai:vision".into(), "blobs:read".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
        cel_constraint: None,
    };
    let bad_mime = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&vision_app, false),
        &AiRequest {
            prompt: "read file".into(),
            tier: Some("vision".into()),
            blobs: vec![txt_blob.path.clone()],
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(bad_mime, AiError::InvalidRequest(_)));

    let vision_res = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&vision_app, false),
        &AiRequest {
            prompt: "Extract merchant and total from this secret-prompt-marker".into(),
            tier: Some("vision".into()),
            blobs: vec![png_blob.path.clone()],
            schema: Some(json!({
                "type": "object",
                "required": ["merchant", "total"],
                "properties": {
                    "merchant": {"type": "string"},
                    "total": {"type": "number"}
                }
            })),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(vision_res.provider_kind, "cloud");
    assert_eq!(vision_res.data.as_ref().unwrap()["merchant"], "Trader Joe's");
    assert_eq!(vision_res.data.as_ref().unwrap()["total"], 42.5);
    assert!(anthropic_reqs.lock().unwrap()[0].contains("\"type\":\"image\""));

    // 4. Local-only lock + daily quota cap (2 calls/day) on a local-locked app.
    shared
        .store
        .set_app_ai_policy("local-app", Some(true), Some(Some(2)), None)
        .unwrap();
    let local_app = Principal::App {
        id: "local-app".into(),
        scopes: vec!["ai:use".into()],
        extensions: vec![],
        granted: vec![],
        person: None,
        cel_constraint: None,
    };
    // Cloud smart tier is strictly blocked (does NOT consume quota).
    let blocked = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "use cloud".into(),
            tier: Some("smart".into()),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(blocked, AiError::LocalOnlyBlocked(_)));
    assert_eq!(blocked.code(), "local_only_required");

    // 2 local fast calls succeed, 3rd hits quota_exceeded (429).
    let ok1 = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 1".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(ok1.provider_kind, "local");
    let ok2 = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 2".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap();
    assert_eq!(ok2.provider_kind, "local");
    let q_err = AiService::generate(
        &shared.store,
        &AiContext::for_principal(&local_app, false),
        &AiRequest {
            prompt: "call 3".into(),
            tier: Some("fast".into()),
            ..AiRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(q_err, AiError::QuotaExceeded(_)));
    assert_eq!(q_err.code(), "quota_exceeded");

    // 5. Dual audit logs recorded in both access_log (collection="ai") and ai_access_log (no prompts!).
    let access = hub
        .call("GET", "/v1/access-log?days=7", Some(&admin), &[], None)
        .await;
    assert_eq!(access.status, StatusCode::OK);
    let access_rows = access.body["results"].as_array().unwrap();
    assert!(access_rows
        .iter()
        .any(|r| r["principal"] == "apps/local-app" && r["collection"] == "ai"));
    let ai_logs = shared.store.ai_access_log(None, 7).unwrap();
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/local-app" && l.outcome == "local_only_blocked"));
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/local-app" && l.outcome == "quota_exceeded"));
    assert!(ai_logs
        .iter()
        .any(|l| l.actor == "apps/scanner-app" && l.blob_count == 1 && l.outcome == "ok"));
    let serialized_logs = serde_json::to_string(&ai_logs).unwrap();
    assert!(!serialized_logs.contains("secret-prompt-marker"));
    assert!(!serialized_logs.contains("sk-ant-integration-secret"));

    // 6. Steward duplicate merge wording routes through shared AiService (fast tier).
    let reg_receipts = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "receipts",
                "type_name": "receipt",
                "id_prefix": "rc",
                "fields": [
                    {"name": "merchant", "kind": "string", "required": true},
                    {"name": "total", "kind": "money", "required": true},
                    {"name": "purchase_time", "kind": "timestamp", "required": true}
                ]
            })),
        )
        .await;
    assert_eq!(reg_receipts.status, StatusCode::OK, "{}", reg_receipts.body);
    for _ in 0..2 {
        let r = hub
            .call(
                "POST",
                "/v1/receipts",
                Some(&admin),
                &[],
                Some(json!({
                    "merchant": "Trader Joe's",
                    "total": {"amount": 42.5, "currency_code": "USD"},
                    "purchase_time": "2026-11-20T18:00:00Z"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ai_http_capabilities_generate_sse_streaming_and_disconnect_cancellation() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let disconnected = Arc::new(AtomicBool::new(false));
    let disc_server = disconnected.clone();

    // Mock local OpenAI-compatible server handling:
    // - non-streaming JSON
    // - SSE streaming ("hold" prompt sends 1 chunk then holds open until client TCP EOF!)
    let mock_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = mock_listener.accept() {
            let disc = disc_server.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if buf.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let raw = String::from_utf8_lossy(&buf).to_string();
                let body_str = header_end
                    .map(|end| String::from_utf8_lossy(&buf[end..]).to_string())
                    .unwrap_or_default();
                let req_json: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
                let is_stream = req_json["stream"].as_bool().unwrap_or(false);
                if is_stream && raw.contains("HOLD_OPEN_CANCEL") {
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let chunk1 = "data: {\"choices\":[{\"delta\":{\"content\":\"chunk-1\"}}]}\n\n";
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(chunk1.as_bytes());
                    let _ = stream.flush();
                    // Wait for TCP EOF / disconnect from hub when client aborts.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut drain = [0u8; 64];
                    match stream.read(&mut drain) {
                        Ok(0) | Err(_) => {
                            disc.store(true, Ordering::Release);
                        }
                        Ok(_) => {}
                    }
                } else if is_stream {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"family!\"}}],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":5}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                } else {
                    let content = if raw.contains("SCHEMA_REQ") {
                        r#"{"summary":"Dinner at 6","priority":"high"}"#
                    } else {
                        "Plain JSON reply"
                    };
                    let body = json!({
                        "choices": [{ "message": { "content": content } }],
                        "usage": { "prompt_tokens": 12, "completion_tokens": 6 }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
        }
    });

    // Spin up a real Axum TCP listener so we can test real SSE framing AND real TCP disconnect!
    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap()
        .token;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: format!("http://localhost:{port}"),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_apps::router_shared(hub.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let base = format!("http://127.0.0.1:{port}");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .build();

    // Configure local AI (fast + vision) + cloud AI (smart) for hybrid testing.
    agent
        .patch(&format!("{base}/v1/homestead/ai-settings"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({
            "mode": "hybrid",
            "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
            "cloud_provider": { "kind": "openai", "base_url": format!("http://127.0.0.1:{mock_port}"), "api_key": "sk-test-key" },
            "tiers": {
                "fast": { "provider": "local", "model": "llama3.2" },
                "smart": { "provider": "cloud", "model": "gpt-4o" },
                "vision": { "provider": "local", "model": "llava" }
            }
        }))
        .unwrap();

    // Install two apps: one without ai:use and one with ai:use + ai:vision + blobs:read.
    let no_ai_manifest = json!({
        "manifest_version": 1, "id": "plain-app", "display_name": "Plain", "version": "1.0.0",
        "permissions": ["people:read"], "pages": {"entry": "index.html"}
    });
    let ai_manifest = json!({
        "manifest_version": 1, "id": "smart-app", "display_name": "Smart", "version": "1.0.0",
        "permissions": ["ai:use", "ai:vision", "blobs:read"],
        "ai": { "required": false, "tiers": ["fast", "smart", "vision"], "default_local_only": true },
        "pages": {"entry": "index.html"}
    });
    let encode_b64 =
        |s: &str| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s);
    for (m, _) in [(&no_ai_manifest, "plain-app"), (&ai_manifest, "smart-app")] {
        let files = json!({
            "manifest.json": encode_b64(&m.to_string()),
            "index.html": encode_b64("<!doctype html><html><body>ok</body></html>"),
        });
        agent
            .post(&format!("{base}/v1/apps:install"))
            .set("authorization", &format!("Bearer {admin}"))
            .send_json(json!({ "files": files }))
            .unwrap();
    }
    let plain_tok = agent
        .post(&format!("{base}/v1/apps/plain-app:issueToken"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({}))
        .unwrap()
        .into_json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let smart_tok = agent
        .post(&format!("{base}/v1/apps/smart-app:issueToken"))
        .set("authorization", &format!("Bearer {admin}"))
        .send_json(json!({}))
        .unwrap()
        .into_json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. App without ai:use gets 403 on GET /v1/ai/capabilities.
    let err = agent
        .get(&format!("{base}/v1/ai/capabilities"))
        .set("authorization", &format!("Bearer {plain_tok}"))
        .call()
        .unwrap_err();
    assert!(matches!(err, ureq::Error::Status(403, _)));

    // 2. smart-app (default_local_only: true) sees local fast+vision true, cloud smart false.
    let caps: Value = agent
        .get(&format!("{base}/v1/ai/capabilities"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(caps["available"], true);
    assert_eq!(caps["local_only"], true);
    assert_eq!(caps["tiers"]["fast"], true);
    assert_eq!(caps["tiers"]["smart"], false);
    assert_eq!(caps["tiers"]["vision"], true);

    // 3. Pre-stream local_only violation on stream: true returns 403 problem+json (NOT SSE!).
    let blocked = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({ "prompt": "try cloud", "tier": "smart", "stream": true }))
        .unwrap_err();
    match blocked {
        ureq::Error::Status(403, resp) => {
            assert!(resp.content_type().contains("problem+json"));
            let v: Value = resp.into_json().unwrap();
            assert_eq!(v["code"], "local_only_required");
        }
        other => panic!("expected 403 local_only_required, got {other:?}"),
    }

    // 4. Non-streaming JSON generation with structured schema succeeds.
    let gen: Value = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({
            "prompt": "SCHEMA_REQ",
            "tier": "fast",
            "schema": {
                "type": "object",
                "required": ["summary", "priority"],
                "properties": {
                    "summary": { "type": "string" },
                    "priority": { "type": "string", "enum": ["low", "high"] }
                }
            }
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(gen["data"]["summary"], "Dinner at 6");
    assert_eq!(gen["data"]["priority"], "high");
    assert_eq!(gen["provider_kind"], "local");

    // 5. Streaming SSE emits event: delta and event: done.
    let sse_resp = agent
        .post(&format!("{base}/v1/ai:generate"))
        .set("authorization", &format!("Bearer {smart_tok}"))
        .send_json(json!({ "prompt": "Say hello", "tier": "fast", "stream": true }))
        .unwrap();
    assert!(sse_resp.content_type().contains("text/event-stream"));
    let sse_text = sse_resp.into_string().unwrap();
    assert!(sse_text.contains("event: delta"), "{sse_text}");
    assert!(sse_text.contains("Hello "), "{sse_text}");
    assert!(sse_text.contains("family!"), "{sse_text}");
    assert!(sse_text.contains("event: done"), "{sse_text}");
    assert!(sse_text.contains("Hello family!"), "{sse_text}");

    // 6. Real TCP disconnect mid-stream cancels upstream provider socket promptly!
    let mut client = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    let payload = json!({ "prompt": "HOLD_OPEN_CANCEL", "tier": "fast", "stream": true }).to_string();
    let req = format!(
        "POST /v1/ai:generate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {smart_tok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    client.write_all(req.as_bytes()).unwrap();
    client.flush().unwrap();
    let mut reader = BufReader::new(client);
    let mut line = String::new();
    let mut saw_chunk1 = false;
    for _ in 0..30 {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if line.contains("chunk-1") {
            saw_chunk1 = true;
            break;
        }
    }
    assert!(saw_chunk1, "client should have received first SSE delta");
    // Drop client TCP connection immediately!
    drop(reader);

    // Wait up to 2s for mock upstream server to observe TCP disconnect.
    let mut observed = false;
    for _ in 0..40 {
        if disconnected.load(Ordering::Acquire) {
            observed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        observed,
        "upstream mock provider should see TCP disconnect promptly after SSE client aborts"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_ai_stub_and_live_five_call_cap_with_blob_isolation() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_srv = hit_count.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let n = hit_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(k) = stream.read(&mut tmp) {
                if k == 0 {
                    break;
                }
                req_buf.extend_from_slice(&tmp[..k]);
                if header_end.is_none() {
                    if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let hdrs = String::from_utf8_lossy(&req_buf[..pos]);
                        for line in hdrs.lines() {
                            if let Some((name, val)) = line.split_once(':') {
                                if name.eq_ignore_ascii_case("content-length") {
                                    content_len = val.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(hend) = header_end {
                    if req_buf.len() >= hend + content_len {
                        break;
                    }
                }
            }
            let body = json!({
                "choices": [{ "message": { "content": format!("live-reply-{n}") } }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 3 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });

    let (hub, admin) = TestHub::set_up().await;
    // Configure local AI on the parent hub.
    let r = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
                "tiers": {
                    "fast": { "provider": "local", "model": "llama3.2" },
                    "vision": { "provider": "local", "model": "llava" }
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Upload a real household blob on the parent hub — live sandbox MUST NOT be able to read it!
    let tiny_png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let real_blob_res = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/png")
            .body(Body::from(tiny_png))
            .unwrap(),
    )
    .await;
    assert_eq!(real_blob_res.status(), StatusCode::OK);
    let real_blob_bytes = real_blob_res.into_body().collect().await.unwrap().to_bytes();
    let real_blob_json: Value = serde_json::from_slice(&real_blob_bytes).unwrap();
    let real_blob_path = real_blob_json["path"].as_str().unwrap().to_string();

    // 1. Invalid ai_mode returns 400.
    let bad = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "ai_mode": "invalid" })),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);

    // 2. Default sandbox uses ai_mode: "stub" (zero network I/O, deterministic schema stubs).
    let sb_stub = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": false, "sample_data": false })),
        )
        .await;
    assert_eq!(sb_stub.status, StatusCode::OK, "{}", sb_stub.body);
    assert_eq!(sb_stub.body["ai_mode"], "stub");
    let stub_id = sb_stub.body["id"].as_str().unwrap();
    let stub_tok = sb_stub.body["token"].as_str().unwrap();

    let stub_gen = hub
        .call(
            "POST",
            &format!("/sandboxes/{stub_id}/v1/ai:generate"),
            Some(stub_tok),
            &[],
            Some(json!({
                "prompt": "classify",
                "schema": {
                    "type": "object",
                    "required": ["label"],
                    "properties": { "label": { "type": "string", "enum": ["Produce", "Dairy"] } }
                }
            })),
        )
        .await;
    assert_eq!(stub_gen.status, StatusCode::OK, "{}", stub_gen.body);
    assert_eq!(stub_gen.body["provider_kind"], "sandbox_stub");
    assert_eq!(stub_gen.body["data"]["label"], "Produce");
    assert_eq!(hit_count.load(Ordering::SeqCst), 0, "stub mode must make zero network calls");

    // Stub mode also supports stream: true SSE!
    let stub_sse = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri(format!("/sandboxes/{stub_id}/v1/ai:generate"))
            .header("authorization", format!("Bearer {stub_tok}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "prompt": "stream stub", "stream": true }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(stub_sse.status(), StatusCode::OK);
    let stub_sse_bytes = stub_sse.into_body().collect().await.unwrap().to_bytes();
    let stub_sse_text = String::from_utf8(stub_sse_bytes.to_vec()).unwrap();
    assert!(stub_sse_text.contains("event: delta"), "{stub_sse_text}");
    assert!(stub_sse_text.contains("sandbox_stub"), "{stub_sse_text}");
    assert!(stub_sse_text.contains("event: done"), "{stub_sse_text}");

    // 3. Opt-in live sandbox delegates to parent's mock provider, isolates blobs, and caps at 5 calls!
    let sb_live = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": false, "sample_data": false, "ai_mode": "live" })),
        )
        .await;
    assert_eq!(sb_live.status, StatusCode::OK, "{}", sb_live.body);
    assert_eq!(sb_live.body["ai_mode"], "live");
    let live_id = sb_live.body["id"].as_str().unwrap();
    let live_tok = sb_live.body["token"].as_str().unwrap();

    // Real parent household blob MUST NOT be readable from the live sandbox!
    let cross_blob = hub
        .call(
            "POST",
            &format!("/sandboxes/{live_id}/v1/ai:generate"),
            Some(live_tok),
            &[],
            Some(json!({ "prompt": "peek real blob", "tier": "vision", "blobs": [real_blob_path] })),
        )
        .await;
    assert_eq!(
        cross_blob.status,
        StatusCode::BAD_REQUEST,
        "live sandbox must not access parent hub blobs: {}",
        cross_blob.body
    );

    // Calls 1..=5 succeed against parent's mock provider; 6th returns 429 quota_exceeded!
    for i in 1..=5 {
        let res = hub
            .call(
                "POST",
                &format!("/sandboxes/{live_id}/v1/ai:generate"),
                Some(live_tok),
                &[],
                Some(json!({ "prompt": format!("live call {i}"), "tier": "fast" })),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "call {i}: {}", res.body);
        assert_eq!(res.body["provider_kind"], "local");
        assert_eq!(res.body["text"], format!("live-reply-{i}"));
    }
    let sixth = hub
        .call(
            "POST",
            &format!("/sandboxes/{live_id}/v1/ai:generate"),
            Some(live_tok),
            &[],
            Some(json!({ "prompt": "live call 6", "tier": "fast" })),
        )
        .await;
    assert_eq!(sixth.status, StatusCode::TOO_MANY_REQUESTS, "{}", sixth.body);
    assert_eq!(sixth.body["code"], "quota_exceeded");
    assert_eq!(hit_count.load(Ordering::SeqCst), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grocery_list_example_degrades_gracefully_with_ai_off_and_categorizes_with_mock_ai() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let (hub, admin) = TestHub::set_up().await;
    // Install grocery-list from examples/ while AI is OFF.
    let inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("grocery-list")),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Verify dynamic TypeScript definitions expose PageAiClient & HandlerAiAPI at all 3 URLs.
    let ts_api = raw(
        &hub,
        Request::builder()
            .method("GET")
            .uri("/v1/types:typescript")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(ts_api.status(), StatusCode::OK);
    let ts_api_bytes = ts_api.into_body().collect().await.unwrap().to_bytes();
    let ts_api_text = String::from_utf8(ts_api_bytes.to_vec()).unwrap();
    assert!(ts_api_text.contains("export interface PageAiClient"));
    assert!(ts_api_text.contains("export interface HandlerAiAPI"));
    for dts_path in ["/_homestead/sdk.d.ts", "/_homestead/homestead.d.ts"] {
        let r = raw(
            &hub,
            Request::builder()
                .method("GET")
                .uri(dts_path)
                .header("host", "grocery-list.apps.localhost:8787")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK, "{dts_path}");
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.contains("export interface PageAiClient"));
        assert!(body.contains("export interface HandlerAiAPI"));
    }

    // 1. With AI OFF: adding a grocery item triggers categorize.js which degrades gracefully (zero errors).
    let milk = hub
        .call(
            "POST",
            "/v1/grocery_items",
            Some(&admin),
            &[],
            Some(json!({ "item": "Whole Milk", "checked": false })),
        )
        .await;
    assert_eq!(milk.status, StatusCode::OK, "{}", milk.body);
    let mut off_succeeded = false;
    for _ in 0..40 {
        let runs = hub
            .call("GET", "/v1/apps/grocery-list/runs", Some(&admin), &[], None)
            .await;
        if let Some(arr) = runs.body["results"].as_array() {
            if let Some(r) = arr.iter().find(|r| r["handler"] == "categorize") {
                assert_eq!(r["status"], "succeeded", "AI-off run must not fail: {r}");
                assert_eq!(r["result"]["skipped"], "ai_unavailable");
                off_succeeded = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(off_succeeded, "expected grocery-list categorize run with AI off");

    // 2. Configure mock local AI returning {"label":"Produce","confidence":0.94}.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = json!({
                "choices": [{ "message": { "content": r#"{"label":"Produce","confidence":0.94}"# } }],
                "usage": { "prompt_tokens": 15, "completion_tokens": 9 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    let cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
                "tiers": { "fast": { "provider": "local", "model": "llama3.2" } }
            })),
        )
        .await;
    assert_eq!(cfg.status, StatusCode::OK, "{}", cfg.body);

    // Creating a grocery item without an aisle automatically gets categorized to "Produce"!
    let bananas = hub
        .call(
            "POST",
            "/v1/grocery_items",
            Some(&admin),
            &[],
            Some(json!({ "item": "Organic Bananas", "checked": false })),
        )
        .await;
    assert_eq!(bananas.status, StatusCode::OK, "{}", bananas.body);
    let banana_path = bananas.body["path"].as_str().unwrap().to_string();

    let mut categorized = false;
    for _ in 0..60 {
        let rec = hub
            .call("GET", &format!("/v1/{banana_path}"), Some(&admin), &[], None)
            .await;
        if rec.body["aisle"] == "Produce" {
            categorized = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        categorized,
        "expected grocery-list categorize handler to set aisle = Produce via mock AI"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_live_ai_preserves_and_enforces_parent_local_only_policy() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let cloud_hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = cloud_hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = json!({
                "choices": [{ "message": { "content": "CLOUD_OK" } }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 2 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let (hub, admin) = TestHub::set_up().await;

    // Configure parent Homestead with cloud AI provider.
    let cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "cloud",
                "cloud_provider": {
                    "kind": "openai_compat",
                    "base_url": format!("http://127.0.0.1:{mock_port}"),
                    "api_key": "sk-test-sandbox-local-only"
                },
                "tiers": {
                    "fast": { "provider": "cloud", "model": "gpt-4o-mini" }
                }
            })),
        )
        .await;
    assert_eq!(cfg.status, StatusCode::OK, "{}", cfg.body);

    // Install `ai-probe` with `ai:use` and lock it to `local_only: true` on parent Homestead.
    let app = bundle(
        "ai-probe",
        "1.0.0",
        json!({
            "permissions": ["ai:use"],
            "ai": { "required": false, "tiers": ["fast"] }
        }),
        &[],
    );
    install(&hub, &admin, app).await;

    let lock = hub
        .call(
            "PATCH",
            "/v1/apps/ai-probe/ai-policy",
            Some(&admin),
            &[],
            Some(json!({ "local_only": true, "daily_call_limit": 7 })),
        )
        .await;
    assert_eq!(lock.status, StatusCode::OK, "{}", lock.body);
    assert_eq!(lock.body["local_only"], true);
    assert_eq!(lock.body["daily_call_limit"], 7);

    let parent_app_tok = hub
        .call("POST", "/v1/apps/ai-probe:issueToken", Some(&admin), &[], None)
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();
    let parent_blocked = hub
        .call(
            "POST",
            "/v1/ai:generate",
            Some(&parent_app_tok),
            &[],
            Some(json!({ "prompt": "hello", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        parent_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        parent_blocked.body
    );
    assert_eq!(parent_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);

    // Create a live-AI sandbox copying installed apps.
    let sb = hub
        .call(
            "POST",
            "/v1/sandboxes",
            Some(&admin),
            &[],
            Some(json!({ "copy_apps": true, "sample_data": false, "ai_mode": "live" })),
        )
        .await;
    assert_eq!(sb.status, StatusCode::OK, "{}", sb.body);
    let sb_id = sb.body["id"].as_str().unwrap();
    let sb_admin_tok = sb.body["token"].as_str().unwrap();

    // Sandbox must copy parent `app_ai_policy` (`local_only: true`, `daily_call_limit: 7`).
    let sb_pol = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe/ai-policy"),
            Some(sb_admin_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_pol.status, StatusCode::OK, "{}", sb_pol.body);
    assert_eq!(sb_pol.body["local_only"], true);
    assert_eq!(sb_pol.body["daily_call_limit"], 7);

    // Issue sandbox app token and verify `ai:generate` is blocked with 403 local_only_required and 0 cloud requests.
    let sb_app_tok = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe:issueToken"),
            Some(sb_admin_tok),
            &[],
            None,
        )
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_string();

    let sb_caps = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/ai/capabilities"),
            Some(&sb_app_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_caps.status, StatusCode::OK, "{}", sb_caps.body);
    assert_eq!(sb_caps.body["local_only"], true);
    assert_eq!(sb_caps.body["available"], false);

    let sb_blocked = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/ai:generate"),
            Some(&sb_app_tok),
            &[],
            Some(json!({ "prompt": "leak to cloud", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        sb_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        sb_blocked.body
    );
    assert_eq!(sb_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);

    // Defense-in-depth: even if sandbox admin patches sandbox policy to `local_only: false`,
    // parent's `local_only: true` lock still blocks live cloud AI calls with 403 local_only_required!
    let unlock_sb = hub
        .call(
            "PATCH",
            &format!("/sandboxes/{sb_id}/v1/apps/ai-probe/ai-policy"),
            Some(sb_admin_tok),
            &[],
            Some(json!({ "local_only": false })),
        )
        .await;
    assert_eq!(unlock_sb.status, StatusCode::OK, "{}", unlock_sb.body);
    assert_eq!(unlock_sb.body["local_only"], false);

    let sb_caps_after = hub
        .call(
            "GET",
            &format!("/sandboxes/{sb_id}/v1/ai/capabilities"),
            Some(&sb_app_tok),
            &[],
            None,
        )
        .await;
    assert_eq!(sb_caps_after.status, StatusCode::OK, "{}", sb_caps_after.body);
    assert_eq!(sb_caps_after.body["local_only"], true);
    assert_eq!(sb_caps_after.body["available"], false);

    let sb_still_blocked = hub
        .call(
            "POST",
            &format!("/sandboxes/{sb_id}/v1/ai:generate"),
            Some(&sb_app_tok),
            &[],
            Some(json!({ "prompt": "bypass via sandbox patch", "tier": "fast" })),
        )
        .await;
    assert_eq!(
        sb_still_blocked.status,
        StatusCode::FORBIDDEN,
        "{}",
        sb_still_blocked.body
    );
    assert_eq!(sb_still_blocked.body["code"], "local_only_required");
    assert_eq!(cloud_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn device_pairing_six_digit_approve_claim_deny_and_single_use() {
    let (hub, admin) = TestHub::set_up().await;
    let sam = hub.person(&admin, "sam", "member").await;

    // 1. Phone requests a 6-digit pairing code (unauthenticated).
    let start = hub
        .call(
            "POST",
            "/v1/device-pairings",
            None,
            &[("user-agent", "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)")],
            Some(json!({})),
        )
        .await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.body);
    let id = start.body["id"].as_str().unwrap().to_string();
    let code = start.body["code"].as_str().unwrap().to_string();
    let poll_secret = start.body["poll_secret"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 7);
    assert_eq!(&code[3..4], "-");
    assert_eq!(start.body["device_name"], "iPhone");
    assert_eq!(start.body["network"], "Home Wi-Fi");

    // 2. Non-admin member cannot list or approve pairings.
    let member_list = hub
        .call("GET", "/v1/device-pairings", Some(&sam), &[], None)
        .await;
    assert_eq!(member_list.status, StatusCode::FORBIDDEN);
    let member_approve = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&sam),
            &[],
            Some(json!({ "person": "people/sam" })),
        )
        .await;
    assert_eq!(member_approve.status, StatusCode::FORBIDDEN);

    // 3. Admin lists pending pairings and never sees code or poll_secret (number matching).
    let list = hub
        .call("GET", "/v1/device-pairings", Some(&admin), &[], None)
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    let items = list.body["results"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], id);
    assert!(items[0].get("code").is_none());
    assert!(items[0].get("poll_secret").is_none());

    // 4. Wrong poll_secret is rejected; valid poll_secret sees pending.
    let bad_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": "wrong-secret" })),
        )
        .await;
    assert_eq!(bad_claim.status, StatusCode::FORBIDDEN);

    let pending_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": poll_secret })),
        )
        .await;
    assert_eq!(pending_claim.status, StatusCode::OK, "{}", pending_claim.body);
    assert_eq!(pending_claim.body["state"], "pending");

    // 5. Admin must enter the matching 6-digit code from the waiting device.
    let missing_code = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam" })),
        )
        .await;
    assert_eq!(missing_code.status, StatusCode::BAD_REQUEST, "{}", missing_code.body);

    let wrong_code_val = if code == "000-000" { "111-111" } else { "000-000" };
    let wrong_code = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam", "code": wrong_code_val })),
        )
        .await;
    assert_eq!(wrong_code.status, StatusCode::FORBIDDEN, "{}", wrong_code.body);

    // Admin approves for people/sam with the real code; phone claims once with cookie + usable token.
    let approve = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:approve"),
            Some(&admin),
            &[],
            Some(json!({ "person": "people/sam", "code": code })),
        )
        .await;
    assert_eq!(approve.status, StatusCode::OK, "{}", approve.body);
    assert_eq!(approve.body["state"], "approved");

    let claim_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/device-pairings/{id}:claim"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "poll_secret": poll_secret, "set_cookie": true }).to_string(),
        ))
        .unwrap();
    let claim_res = hub.0.clone().oneshot(claim_req).await.unwrap();
    assert_eq!(claim_res.status(), StatusCode::OK);
    let set_cookie = claim_res
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(set_cookie.contains("hs_session="), "cookie={set_cookie}");
    let claim_bytes = claim_res.into_body().collect().await.unwrap().to_bytes();
    let claim_body: Value = serde_json::from_slice(&claim_bytes).unwrap();
    assert_eq!(claim_body["state"], "approved");
    let new_token = claim_body["session"]["token"].as_str().unwrap();

    let me = hub
        .call("GET", "/v1/sessions/current", Some(new_token), &[], None)
        .await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.body["principal"], "people/sam");

    // 6. Single-use: claiming again returns 404.
    let replay = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": poll_secret })),
        )
        .await;
    assert_eq!(replay.status, StatusCode::NOT_FOUND);

    // 7. Deny path clears the pairing cleanly.
    let start2 = hub
        .call("POST", "/v1/device-pairings", None, &[], Some(json!({ "device_name": "Tablet" })))
        .await;
    let id2 = start2.body["id"].as_str().unwrap().to_string();
    let sec2 = start2.body["poll_secret"].as_str().unwrap().to_string();
    let deny = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:deny"),
            Some(&admin),
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(deny.status, StatusCode::OK, "{}", deny.body);
    let denied_claim = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": sec2 })),
        )
        .await;
    assert_eq!(denied_claim.status, StatusCode::OK, "{}", denied_claim.body);
    assert_eq!(denied_claim.body["state"], "denied");
    let gone = hub
        .call(
            "POST",
            &format!("/v1/device-pairings/{id2}:claim"),
            None,
            &[],
            Some(json!({ "poll_secret": sec2 })),
        )
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn app_origin_for_host_rejects_spoofed_local_and_userinfo_hosts() {
    let dir = std::env::temp_dir().join(format!(
        "hs-origin-guard-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("home.db").to_string_lossy().into_owned();
    let store = Store::open(&db).unwrap();
    store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "https://ellis.example.com".into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let mdns = homestead_apps::lan::mdns_host(&hub);

    // Matching this Homestead's own mDNS host (with valid port) rewrites to local app origin.
    assert_eq!(
        hub.app_origin_for_host("chores", Some(&format!("{mdns}:8787"))),
        format!("http://chores--{mdns}:8787")
    );
    // Arbitrary *.local host must NOT steer redirects.
    assert_eq!(
        hub.app_origin_for_host("chores", Some("evil.local:8787")),
        "https://chores.apps.ellis.example.com"
    );
    // Userinfo / non-numeric port injection must NOT steer redirects.
    assert_eq!(
        hub.app_origin_for_host("chores", Some(&format!("{mdns}:@evil.com"))),
        "https://chores.apps.ellis.example.com"
    );
    // Even matching mDNS host is ignored when the request came through the front door.
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        format!("{mdns}:8787").parse().unwrap(),
    );
    headers.insert("x-homestead-via-front-door", "1".parse().unwrap());
    assert_eq!(
        hub.app_origin_for_headers("chores", &headers),
        "https://chores.apps.ellis.example.com"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn documents_and_receipts_work_alone_and_together() {
    let (hub, admin) = TestHub::set_up().await;

    // 1. Install `receipts` alone — works with zero warnings even without `documents`.
    let preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(example("receipts")),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    let warnings: Vec<&Value> = preview.body["review"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["level"] == "warning")
        .collect();
    assert!(warnings.is_empty(), "receipts warnings: {warnings:?}");

    let inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("receipts")),
        )
        .await;
    assert_eq!(inst.status, StatusCode::OK, "{}", inst.body);

    // Manual HSA receipt works standalone.
    let manual = hub
        .call(
            "POST",
            "/v1/hsa_receipts",
            Some(&admin),
            &[],
            Some(json!({
                "merchant": "CVS Pharmacy",
                "service_date": "2026-05-01T12:00:00Z",
                "amount": 42.50,
                "category": "Rx",
                "status": "Stored"
            })),
        )
        .await;
    assert_eq!(manual.status, StatusCode::OK, "{}", manual.body);

    // sync-documents degrades gracefully when `documents` is not installed yet.
    let sync_before = hub
        .call(
            "POST",
            "/v1/apps/receipts:runHandler",
            Some(&admin),
            &[],
            Some(json!({"handler": "sync-documents"})),
        )
        .await;
    assert_eq!(sync_before.status, StatusCode::OK, "{}", sync_before.body);
    assert_eq!(sync_before.body["status"], "succeeded", "{}", sync_before.body);
    assert_eq!(sync_before.body["result"]["available"], false);

    // 2. Now install `documents` alongside `receipts` — zero warnings, zero overlap conflicts.
    let doc_preview = hub
        .call(
            "POST",
            "/v1/apps:previewInstall",
            Some(&admin),
            &[],
            Some(example("documents")),
        )
        .await;
    assert_eq!(doc_preview.status, StatusCode::OK, "{}", doc_preview.body);
    let doc_warnings: Vec<&Value> = doc_preview.body["review"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["level"] == "warning")
        .collect();
    assert!(doc_warnings.is_empty(), "documents warnings: {doc_warnings:?}");

    let doc_inst = hub
        .call(
            "POST",
            "/v1/apps:install",
            Some(&admin),
            &[],
            Some(example("documents")),
        )
        .await;
    assert_eq!(doc_inst.status, StatusCode::OK, "{}", doc_inst.body);

    // Upload a dummy blob for the document file reference.
    let blob_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/pdf")
        .body(Body::from(b"%PDF-1.4 dummy receipt".to_vec()))
        .unwrap();
    let blob_res = raw(&hub, blob_req).await;
    assert_eq!(blob_res.status(), StatusCode::OK);
    let blob_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(blob_res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let blob_path = blob_json["path"].as_str().unwrap().to_string();

    // 3. Creating a medical-receipt document automatically triggers `receipts/from-document`.
    let med_doc = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Valley Dental Visit",
                "file": blob_path,
                "mime_type": "application/pdf",
                "doc_type": "medical-receipt",
                "parse_status": "parsed",
                "merchant_or_org": "Valley Dental",
                "document_date": "2026-06-15T12:00:00Z",
                "amount": 185.00,
                "category": "Dental"
            })),
        )
        .await;
    assert_eq!(med_doc.status, StatusCode::OK, "{}", med_doc.body);
    let med_doc_path = med_doc.body["path"].as_str().unwrap().to_string();

    // Wait for `receipts/from-document` trigger to stamp ext.receipts.linked_resource.
    let mut linked = Value::Null;
    for _ in 0..60 {
        let g = hub
            .call("GET", &format!("/v1/{med_doc_path}"), Some(&admin), &[], None)
            .await;
        linked = g.body["ext"]["receipts"]["linked_resource"].clone();
        if linked.is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let linked_path = linked
        .as_str()
        .expect("from-document should link hsa_receipts record");
    assert!(
        linked_path.starts_with("hsa_receipts/"),
        "expected hsa_receipts/..., got {linked_path}"
    );

    let mirrored = hub
        .call("GET", &format!("/v1/{linked_path}"), Some(&admin), &[], None)
        .await;
    assert_eq!(mirrored.status, StatusCode::OK, "{}", mirrored.body);
    assert_eq!(mirrored.body["merchant"], "Valley Dental");
    assert_eq!(mirrored.body["category"], "Dental");
    assert_eq!(mirrored.body["amount"], 185.0);
    assert_eq!(mirrored.body["source_document"], med_doc_path);
    assert_eq!(mirrored.body["receipt_file"], blob_path);

    // 4. Creating a charitable-donation-receipt document automatically mirrors into charitable_receipts.
    let char_doc = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Red Cross Donation",
                "file": blob_path,
                "mime_type": "application/pdf",
                "doc_type": "charitable-donation-receipt",
                "parse_status": "parsed",
                "merchant_or_org": "American Red Cross",
                "document_date": "2026-07-04T12:00:00Z",
                "amount": 300.00,
                "tax_year": 2026,
                "organization_ein": "53-0196605",
                "goods_or_services": "No goods or services were provided."
            })),
        )
        .await;
    assert_eq!(char_doc.status, StatusCode::OK, "{}", char_doc.body);
    let char_doc_path = char_doc.body["path"].as_str().unwrap().to_string();

    let mut char_linked = Value::Null;
    for _ in 0..60 {
        let g = hub
            .call("GET", &format!("/v1/{char_doc_path}"), Some(&admin), &[], None)
            .await;
        char_linked = g.body["ext"]["receipts"]["linked_resource"].clone();
        if char_linked.is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let char_linked_path = char_linked
        .as_str()
        .expect("from-document should link charitable_receipts record");
    assert!(
        char_linked_path.starts_with("charitable_receipts/"),
        "expected charitable_receipts/..., got {char_linked_path}"
    );

    let char_mirrored = hub
        .call(
            "GET",
            &format!("/v1/{char_linked_path}"),
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(char_mirrored.status, StatusCode::OK, "{}", char_mirrored.body);
    assert_eq!(char_mirrored.body["organization"], "American Red Cross");
    assert_eq!(char_mirrored.body["amount"], 300.0);
    assert_eq!(char_mirrored.body["gift_type"], "Cash");
    assert_eq!(char_mirrored.body["source"], "Self");
    assert_eq!(char_mirrored.body["source_document"], char_doc_path);
}

#[tokio::test]
async fn people_and_recipes_examples_install_and_work() {
    let (hub, admin) = TestHub::set_up().await;

    // Install People example and exercise contacts, households, and relationships.
    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "people"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "people");

    let c1 = hub
        .call(
            "POST",
            "/v1/contacts",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Sam Rivera",
                "aliases": ["Sammy"],
                "email": "sam@example.com",
                "favorite": true
            })),
        )
        .await;
    assert_eq!(c1.status, StatusCode::OK, "{}", c1.body);
    let c1_path = c1.body["path"].as_str().unwrap().to_string();

    let c2 = hub
        .call(
            "POST",
            "/v1/contacts",
            Some(&admin),
            &[],
            Some(json!({"name": "Alex Rivera"})),
        )
        .await;
    assert_eq!(c2.status, StatusCode::OK, "{}", c2.body);
    let c2_path = c2.body["path"].as_str().unwrap().to_string();

    let hh = hub
        .call(
            "POST",
            "/v1/households",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Rivera Home",
                "members": [c1_path, c2_path],
                "line1": "123 Maple St",
                "city": "Portland",
                "state": "OR",
                "wifi_network": "RiveraGuest"
            })),
        )
        .await;
    assert_eq!(hh.status, StatusCode::OK, "{}", hh.body);

    let rel = hub
        .call(
            "POST",
            "/v1/person_relationships",
            Some(&admin),
            &[],
            Some(json!({
                "person_a": c1_path,
                "person_b": c2_path,
                "kind": "partner"
            })),
        )
        .await;
    assert_eq!(rel.status, StatusCode::OK, "{}", rel.body);

    // Install Recipes example and exercise recipes, cookbooks, logs, and extract handler.
    let r = hub
        .call(
            "POST",
            "/v1/apps:installExample",
            Some(&admin),
            &[],
            Some(json!({"id": "recipes"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["id"], "recipes");

    let rec = hub
        .call(
            "POST",
            "/v1/recipes",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Garlic Butter Pasta",
                "prep_time": "10 mins",
                "cook_time": "15 mins",
                "servings": "4 servings",
                "tags": ["weeknight", "pasta"],
                "parsed_ingredients": [
                    {"item": "spaghetti", "qty": 1, "unit": "lb", "raw": "1 lb spaghetti"},
                    {"item": "butter", "qty": 3, "unit": "tbsp", "raw": "3 tbsp butter"}
                ],
                "steps": ["Boil pasta.", "Toss with garlic butter."]
            })),
        )
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let rec_path = rec.body["path"].as_str().unwrap().to_string();

    let cb = hub
        .call(
            "POST",
            "/v1/cookbooks",
            Some(&admin),
            &[],
            Some(json!({
                "name": "Weeknight Dinners",
                "recipes": [rec_path]
            })),
        )
        .await;
    assert_eq!(cb.status, StatusCode::OK, "{}", cb.body);

    let log = hub
        .call(
            "POST",
            "/v1/recipe_logs",
            Some(&admin),
            &[],
            Some(json!({
                "recipe": rec_path,
                "date": "2026-11-24T18:00:00Z",
                "rating": 5,
                "success": true,
                "notes": "Great quick dinner"
            })),
        )
        .await;
    assert_eq!(log.status, StatusCode::OK, "{}", log.body);

    // Running extract handler when AI is off should succeed with graceful skip.
    let run = hub
        .call(
            "POST",
            "/v1/apps/recipes:runHandler",
            Some(&admin),
            &[],
            Some(json!({
                "handler": "extract",
                "input": {"text": "Toast\n1 slice bread\n1. Toast bread."}
            })),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    assert_eq!(run.body["status"], "succeeded", "{}", run.body);
    assert_eq!(run.body["result"]["skipped"], "ai_unavailable", "{}", run.body);
}

#[tokio::test]
async fn blob_range_streaming_head_and_etag() {
    let (hub, admin) = TestHub::set_up().await;

    let payload: Vec<u8> = (0u8..=99).collect();
    let up_bin = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "video/mp4")
            .body(Body::from(payload.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up_bin.status(), StatusCode::OK);
    let bin_json: Value = serde_json::from_slice(&up_bin.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let bin_path = bin_json["path"].as_str().unwrap().to_string();

    // Full download returns ETag + Accept-Ranges; If-None-Match returns 304 Not Modified.
    let get_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(get_res.status(), StatusCode::OK);
    assert_eq!(get_res.headers().get("accept-ranges").unwrap(), "bytes");
    let etag = get_res.headers().get("etag").unwrap().to_str().unwrap().to_string();
    assert_eq!(get_res.into_body().collect().await.unwrap().to_bytes().as_ref(), payload.as_slice());

    let not_mod = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("if-none-match", &etag)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // HEAD probe
    let head_res = raw(
        &hub,
        Request::builder()
            .method("HEAD")
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(head_res.status(), StatusCode::OK);
    assert_eq!(head_res.headers().get("accept-ranges").unwrap(), "bytes");
    assert_eq!(head_res.headers().get("content-length").unwrap(), "100");
    assert!(head_res.into_body().collect().await.unwrap().to_bytes().is_empty());

    // Range: bytes=10-29 -> 20 bytes
    let r1 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=10-29")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r1.headers().get("content-range").unwrap(), "bytes 10-29/100");
    assert_eq!(r1.headers().get("content-length").unwrap(), "20");
    assert_eq!(r1.into_body().collect().await.unwrap().to_bytes().as_ref(), &payload[10..30]);

    // Suffix range: bytes=-15 -> last 15 bytes
    let r2 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=-15")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r2.headers().get("content-range").unwrap(), "bytes 85-99/100");
    assert_eq!(r2.into_body().collect().await.unwrap().to_bytes().as_ref(), &payload[85..100]);

    // Out of bounds range -> 416
    let r3 = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/{bin_path}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .header("range", "bytes=200-250")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r3.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(r3.headers().get("content-range").unwrap(), "bytes */100");
}

#[tokio::test]
async fn deduplicated_backup_repo_db_only_gc_verify_portable_download_and_restore_from_folder() {
    let (hub, admin) = TestHub::set_up().await;
    let rec = hub
        .call("POST", "/v1/homestead:createRecoveryKey", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(rec.status, StatusCode::OK, "{}", rec.body);
    let key = rec.body["recovery_key"].as_str().unwrap().to_string();

    let backup_dir = std::env::temp_dir().join(format!(
        "homestead-dedup-hub-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&backup_dir).unwrap();

    // Point backups at isolated directory and confirm default blob_mode is "deduplicated".
    let set = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({
                "folder": backup_dir.to_string_lossy(),
                "enabled": true,
                "keep": 2
            })),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    assert_eq!(set.body["blob_mode"], "deduplicated");

    // Upload two blobs (1.2 MB and 200 KB).
    let pic1 = vec![0x42u8; 1200 * 1024];
    let pic2 = vec![0x77u8; 200 * 1024];
    let up1 = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/jpeg")
            .body(Body::from(pic1.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up1.status(), StatusCode::OK);
    let b1: Value = serde_json::from_slice(&up1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let up2 = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "image/jpeg")
            .body(Body::from(pic2.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(up2.status(), StatusCode::OK);
    let b2: Value = serde_json::from_slice(&up2.into_body().collect().await.unwrap().to_bytes()).unwrap();

    // Backup 1: encrypts both blobs once.
    let bk1 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk1.status, StatusCode::OK, "{}", bk1.body);
    assert_eq!(bk1.body["format"], 2);
    assert_eq!(bk1.body["blob_mode"], "deduplicated");
    assert_eq!(bk1.body["new_blobs"], 2);
    assert_eq!(bk1.body["reused_blobs"], 0);
    assert!(bk1.body["snapshot_bytes"].as_u64().unwrap() < 900 * 1024);

    // Backup 2: reuses both blobs (0 new_blobs!).
    let bk2 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk2.status, StatusCode::OK, "{}", bk2.body);
    assert_eq!(bk2.body["new_blobs"], 0);
    assert_eq!(bk2.body["reused_blobs"], 2);
    let snap2_name = bk2.body["name"].as_str().unwrap().to_string();

    // GET /v1/backups includes repo stats.
    let listed = hub.call("GET", "/v1/backups", Some(&admin), &[], None).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["repo"]["blob_count"], 2);
    assert_eq!(listed.body["repo"]["snapshot_count"], 2);

    // Verify latest backup (both header-only and full with recovery key).
    let vh = hub
        .call("POST", "/v1/homestead:verifyBackup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(vh.status, StatusCode::OK, "{}", vh.body);
    assert_eq!(vh.body["ok"], true);
    assert_eq!(vh.body["format"], 2);

    let vf = hub
        .call(
            "POST",
            "/v1/homestead:verifyBackup",
            Some(&admin),
            &[],
            Some(json!({"recovery_key": key})),
        )
        .await;
    assert_eq!(vf.status, StatusCode::OK, "{}", vf.body);
    assert_eq!(vf.body["ok"], true);
    assert_eq!(vf.body["decrypted_ok"], true);
    assert_eq!(vf.body["files"], 2);

    // Download mode=snapshot (tiny V2 file) vs default mode=portable (self-contained V1 stream).
    let raw_snap = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap2_name}:download?mode=snapshot"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(raw_snap.status(), StatusCode::OK);
    let snap_bytes = raw_snap.into_body().collect().await.unwrap().to_bytes();

    let port_res = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap2_name}:download"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(port_res.status(), StatusCode::OK);
    let port_bytes = port_res.into_body().collect().await.unwrap().to_bytes();
    assert!(port_bytes.starts_with(b"HSBK1\n"));
    assert!(port_bytes.len() > snap_bytes.len() + 1000 * 1024);

    // Restore directly from backup folder into a fresh hub via POST /v1/homestead:restoreFromFolder!
    let fresh = TestHub::new();
    let rf = raw(
        &fresh,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restoreFromFolder")
            .header("content-type", "application/json")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(json!({"folder": backup_dir.to_string_lossy()}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(rf.status(), StatusCode::OK);
    let dl1 = raw(
        &fresh,
        Request::builder()
            .uri(format!("/v1/{}:download", b1["path"].as_str().unwrap()))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(dl1.status(), StatusCode::OK);
    assert_eq!(dl1.into_body().collect().await.unwrap().to_bytes().as_ref(), pic1.as_slice());

    // Delete blob 2, set keep=1, take backup 3 -> GC reclaims blob 2!
    let del = hub
        .call("DELETE", &format!("/v1/{}", b2["path"].as_str().unwrap()), Some(&admin), &[], None)
        .await;
    assert_eq!(del.status, StatusCode::OK, "{}", del.body);
    let k1 = hub
        .call("PATCH", "/v1/homestead/backup-settings", Some(&admin), &[], Some(json!({"keep": 1})))
        .await;
    assert_eq!(k1.status, StatusCode::OK, "{}", k1.body);
    let bk3 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk3.status, StatusCode::OK, "{}", bk3.body);
    assert_eq!(bk3.body["gc"]["aborted"], false);
    assert_eq!(bk3.body["gc"]["removed_blobs"], 1);
    assert_eq!(bk3.body["repo"]["blob_count"], 1);

    // Switch to db_only mode -> snapshot has 0 files and restores cleanly via :restore!
    let dbo = hub
        .call(
            "PATCH",
            "/v1/homestead/backup-settings",
            Some(&admin),
            &[],
            Some(json!({"blob_mode": "db_only", "keep": 1})),
        )
        .await;
    assert_eq!(dbo.status, StatusCode::OK, "{}", dbo.body);
    assert_eq!(dbo.body["blob_mode"], "db_only");

    let bk4 = hub
        .call("POST", "/v1/homestead:backup", Some(&admin), &[], Some(json!({})))
        .await;
    assert_eq!(bk4.status, StatusCode::OK, "{}", bk4.body);
    assert_eq!(bk4.body["blob_mode"], "db_only");
    assert_eq!(bk4.body["files"], 0);
    assert_eq!(bk4.body["repo"]["blob_count"], 0);
    let snap4_name = bk4.body["name"].as_str().unwrap().to_string();

    let db_only_bytes = raw(
        &hub,
        Request::builder()
            .uri(format!("/v1/backups/{snap4_name}:download?mode=snapshot"))
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .into_body()
    .collect()
    .await
    .unwrap()
    .to_bytes();

    let fresh_db = TestHub::new();
    let r_db = raw(
        &fresh_db,
        Request::builder()
            .method("POST")
            .uri("/v1/homestead:restore")
            .header("x-setup-code", SETUP_CODE)
            .header("x-recovery-key", &key)
            .body(Body::from(db_only_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(r_db.status(), StatusCode::OK);

    let _ = std::fs::remove_dir_all(&backup_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn documents_hybrid_semantic_search() {
    use axum::{routing::post as axum_post, Json as AxumJson, Router};

    let (hub, admin) = TestHub::set_up().await;

    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    let upload_txt = |name: &'static str, body: &'static str| {
        Request::builder()
            .method("POST")
            .uri(format!("/v1/blobs?filename={name}"))
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "text/plain")
            .body(Body::from(body))
            .unwrap()
    };
    let r1 = raw(&hub, upload_txt("page1.txt", "First page of claim")).await;
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: Value = serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let b1_path = b1["path"].as_str().unwrap().to_string();

    let r2 = raw(&hub, upload_txt("page2.txt", "Second page of claim")).await;
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: Value = serde_json::from_slice(&r2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let b2_path = b2["path"].as_str().unwrap().to_string();

    // Hybrid semantic search against a local mock OpenAI-compatible /v1/embeddings server.
    let embed_app = Router::new().route(
        "/v1/embeddings",
        axum_post(|AxumJson(payload): AxumJson<Value>| async move {
            let input = payload["input"].as_str().unwrap_or("").to_lowercase();
            // Map "car"/"auto"/"vehicle" to axis 0, "roof"/"home"/"house" to axis 1.
            let v0 = if input.contains("car") || input.contains("auto") || input.contains("geico") {
                1.0_f32
            } else {
                0.0_f32
            };
            let v1 = if input.contains("roof") || input.contains("home") || input.contains("house") {
                1.0_f32
            } else {
                0.0_f32
            };
            AxumJson(json!({
                "data": [{ "embedding": [v0, v1, 0.01] }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let embed_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, embed_app).await.unwrap();
    });

    // Enable local embed tier pointing at the mock server.
    let ai_cfg = hub
        .call(
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "local",
                "local_provider": {
                    "kind": "openai_compat",
                    "base_url": format!("http://127.0.0.1:{}", embed_addr.port())
                },
                "tiers": {
                    "embed": { "provider": "local", "model": "mock-embed" }
                }
            })),
        )
        .await;
    assert_eq!(ai_cfg.status, StatusCode::OK, "{}", ai_cfg.body);

    // Create two documents where "car" never literally appears in the auto policy text.
    let d_auto = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Geico Policy Declarations",
                "file": b1_path,
                "doc_type": "insurance",
                "extracted_text": "Auto coverage summary for sedan."
            })),
        )
        .await;
    assert_eq!(d_auto.status, StatusCode::OK, "{}", d_auto.body);

    let d_home = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "Roofing Warranty",
                "file": b2_path,
                "doc_type": "warranty",
                "extracted_text": "25-year architectural shingle roof warranty."
            })),
        )
        .await;
    assert_eq!(d_home.status, StatusCode::OK, "{}", d_home.body);

    // Querying "car" has 0 FTS keyword matches, so hybrid search finds Geico via semantic vector!
    let sem = hub
        .call(
            "GET",
            "/v1/documents?search=car&search_mode=auto",
            Some(&admin),
            &[],
            None,
        )
        .await;
    assert_eq!(sem.status, StatusCode::OK, "{}", sem.body);
    let results = sem.body["results"].as_array().unwrap();
    assert!(!results.is_empty(), "expected semantic match for 'car': {}", sem.body);
    assert_eq!(results[0]["title"], "Geico Policy Declarations");
}

#[tokio::test]
async fn documents_guest_packet_isolation() {
    let (hub, admin) = TestHub::set_up().await;

    let inst_app = hub
        .call("POST", "/v1/apps:install", Some(&admin), &[], Some(example("documents")))
        .await;
    assert_eq!(inst_app.status, StatusCode::OK, "{}", inst_app.body);

    let up = raw(
        &hub,
        Request::builder()
            .method("POST")
            .uri("/v1/blobs?filename=vanguard-1099.txt")
            .header("authorization", format!("Bearer {admin}"))
            .header("content-type", "text/plain")
            .body(Body::from("Vanguard Form 1099-DIV Tax Year 2025"))
            .unwrap(),
    )
    .await;
    assert_eq!(up.status(), StatusCode::OK);
    let blob_path = serde_json::from_slice::<Value>(&up.into_body().collect().await.unwrap().to_bytes())
        .unwrap()["path"]
        .as_str()
        .unwrap()
        .to_string();

    let tax25 = hub
        .call(
            "POST",
            "/v1/documents",
            Some(&admin),
            &[],
            Some(json!({
                "title": "2025 1099-DIV Vanguard",
                "file": blob_path,
                "doc_type": "tax-form",
                "merchant_or_org": "Vanguard",
                "tax_year": 2025,
                "document_date": "2026-02-10T12:00:00Z",
                "parse_status": "parsed"
            })),
        )
        .await;
    assert_eq!(tax25.status, StatusCode::OK, "{}", tax25.body);

    // Publish a Guest Packet surface from the Documents app page and verify guest isolation.
    let cpa_token = hub.person(&admin, "cpa", "guest").await;
    let docs_page = page_token(&hub, "documents", &admin).await;
    let pub_res = hub
        .call(
            "POST",
            "/v1/apps/documents:publishSurface",
            Some(&docs_page),
            &[],
            Some(json!({
                "surface": "packet",
                "people": ["people/cpa"],
                "files": [blob_path],
                "data": {
                    "title": "CPA Tax Packet",
                    "documents": [{
                        "title": "2025 1099-DIV Vanguard",
                        "doc_type": "tax-form",
                        "file": blob_path,
                        "file_name": "vanguard-1099.txt"
                    }]
                }
            })),
        )
        .await;
    assert_eq!(pub_res.status, StatusCode::OK, "{}", pub_res.body);
    assert!(pub_res.body["open_link"].is_string(), "{}", pub_res.body);
    // Guest cannot list the household documents collection directly.
    let guest_list = hub
        .call("GET", "/v1/documents", Some(&cpa_token), &[], None)
        .await;
    assert_eq!(guest_list.status, StatusCode::FORBIDDEN, "{}", guest_list.body);
}

#[tokio::test]
async fn aep_client_openapi_batch_get_and_cors() {
    let (hub, admin) = TestHub::set_up().await;

    // Register a custom dynamic collection with a typed reference to `people` and `blobs`.
    let created_type = hub
        .call(
            "POST",
            "/v1/types",
            Some(&admin),
            &[],
            Some(json!({
                "name": "recipes",
                "type_name": "recipe",
                "id_prefix": "rp",
                "description": "Household recipes",
                "fields": [
                    { "name": "title", "kind": "string", "required": true },
                    { "name": "servings", "kind": "number" },
                    { "name": "meal_type", "kind": "enum", "values": ["breakfast", "dinner"] },
                    { "name": "author", "kind": "reference", "collection": "people" },
                    { "name": "photo", "kind": "reference", "collection": "blobs" }
                ]
            })),
        )
        .await;
    assert_eq!(created_type.status, StatusCode::OK, "{}", created_type.body);

    // 1. Live AEP OpenAPI 3.1 endpoint requires auth and emits x-aep-resource metadata.
    let unauth_spec = hub.call("GET", "/v1/openapi.json", None, &[], None).await;
    assert_eq!(unauth_spec.status, StatusCode::UNAUTHORIZED);

    let spec = hub
        .call("GET", "/v1/openapi.json", Some(&admin), &[], None)
        .await;
    assert_eq!(spec.status, StatusCode::OK, "{}", spec.body);
    assert_eq!(spec.body["openapi"], "3.1.0");
    let recipe_schema = &spec.body["components"]["schemas"]["Recipe"];
    assert_eq!(recipe_schema["x-aep-resource"]["singular"], "recipe");
    assert_eq!(recipe_schema["x-aep-resource"]["plural"], "recipes");
    assert_eq!(
        recipe_schema["x-aep-resource"]["patterns"][0],
        "recipes/{recipe_id}"
    );
    assert_eq!(
        recipe_schema["properties"]["author"]["x-aep-resource-reference"]["type"],
        "homestead.local/people"
    );
    assert!(spec.body["paths"]["/v1/recipes"]["get"].is_object());
    assert!(spec.body["paths"]["/v1/recipes:batchGet"]["post"].is_object());
    assert!(spec.body["paths"]["/v1/recipes/{recipe_id}:undelete"]["post"].is_object());
    assert!(spec.body["paths"]["/v1/recipes/{recipe_id}/revisions"]["get"].is_object());

    // 2. AEP-231 batchGet preserves input order, accepts paths & IDs, and fails closed on missing.
    let r1 = hub
        .call(
            "POST",
            "/v1/recipes?id=rp-first",
            Some(&admin),
            &[],
            Some(json!({ "title": "Shakshuka", "servings": 4, "meal_type": "dinner" })),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
    let r2 = hub
        .call(
            "POST",
            "/v1/recipes?id=rp-second",
            Some(&admin),
            &[],
            Some(json!({ "title": "Pancakes", "servings": 2, "meal_type": "breakfast" })),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);

    let batch = hub
        .call(
            "POST",
            "/v1/recipes:batchGet",
            Some(&admin),
            &[],
            Some(json!({ "paths": ["recipes/rp-second", "rp-first"] })),
        )
        .await;
    assert_eq!(batch.status, StatusCode::OK, "{}", batch.body);
    let results = batch.body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["path"], "recipes/rp-second");
    assert_eq!(results[1]["path"], "recipes/rp-first");

    // Cross-collection path rejected with 400.
    let wrong_coll = hub
        .call(
            "POST",
            "/v1/recipes:batchGet",
            Some(&admin),
            &[],
            Some(json!({ "paths": ["people/alex"] })),
        )
        .await;
    assert_eq!(wrong_coll.status, StatusCode::BAD_REQUEST);

    // Missing path fails atomically with 404.
    let missing = hub
        .call(
            "POST",
            "/v1/recipes:batchGet",
            Some(&admin),
            &[],
            Some(json!({ "paths": ["recipes/rp-first", "recipes/rp-nope"] })),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // 3. Bearer-only CORS allows loopback dev origins & rejects unapproved external origins.
    let preflight = raw(
        &hub,
        Request::builder()
            .method("OPTIONS")
            .uri("/v1/recipes")
            .header("origin", "http://localhost:5173")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "http://localhost:5173"
    );
    assert!(preflight
        .headers()
        .get("access-control-allow-credentials")
        .is_none());

    let cors_get = raw(
        &hub,
        Request::builder()
            .method("GET")
            .uri("/v1/recipes/rp-first")
            .header("origin", "http://127.0.0.1:3000")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(cors_get.status(), StatusCode::OK);
    assert_eq!(
        cors_get
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "http://127.0.0.1:3000"
    );
    assert_eq!(
        cors_get
            .headers()
            .get("access-control-expose-headers")
            .unwrap(),
        "ETag, Location"
    );

    let untrusted = raw(
        &hub,
        Request::builder()
            .method("GET")
            .uri("/v1/recipes/rp-first")
            .header("origin", "https://evil.example")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(untrusted.status(), StatusCode::OK);
    assert!(untrusted
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

#[tokio::test]
async fn homestead_builds_cleanly_via_homebase_library_api_without_edition() {
    let hb = homestead_apps::build(
        homestead_apps::HomebaseConfig::in_memory("http://localhost:8787")
            .with_setup_code("builder-setup-123"),
    )
    .unwrap();
    let app = TestHub(hb.router());

    // Capabilities reflect Homestead platform capabilities without any Edition enum.
    let caps = app.call("GET", "/v1/capabilities", None, &[], None).await;
    assert_eq!(caps.status, StatusCode::OK);
    assert_eq!(caps.body["edition"], "homestead");
    assert_eq!(caps.body["features"]["apps"], true);
    assert_eq!(caps.body["features"]["registry"], true);
    assert_eq!(caps.body["features"]["surfaces"], true);
    assert_eq!(caps.body["features"]["sandboxes"], true);

    // Household default signup mode is invite_only (while standalone Homebase defaults to open).
    let auth_cfg = app.call("GET", "/v1/auth/config", None, &[], None).await;
    assert_eq!(auth_cfg.status, StatusCode::OK);
    assert_eq!(auth_cfg.body["signup_mode"], "invite_only");

    // Completing setup and listing types exposes Homestead's built-in `people` collection.
    let setup = app
        .call(
            "POST",
            "/v1/homestead:setup",
            None,
            &[],
            Some(json!({
                "setup_code": "builder-setup-123",
                "homestead_name": "Builder Home",
                "admin_id": "alex",
                "display_name": "Alex"
            })),
        )
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
    let admin = setup.body["token"].as_str().unwrap().to_string();

    let types = app.call("GET", "/v1/types", Some(&admin), &[], None).await;
    assert_eq!(types.status, StatusCode::OK);
    let names: Vec<&str> = types.body["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert_eq!(names, vec!["people"]);
}



